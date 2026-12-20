//! APK 归档解包与重打包：保留原条目顺序、压缩策略与属性，替换清单与 DEX 并注入新条目。
//!
//! 不调用 aapt2／apktool，不反编译资源；未修改条目按原字节、原压缩方式与原顺序写回。

use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

const MAX_ENTRY_NAME_BYTES: usize = 1024;

#[derive(Debug, Clone)]
struct OriginalEntry {
    /// 规范化相对路径；目录条目不带结尾斜杠。
    name: String,
    is_dir: bool,
    zip_index: usize,
    compression: CompressionMethod,
    unix_mode: Option<u32>,
    last_modified: Option<DateTime>,
    uncompressed_size: u64,
    compressed_size: u64,
}

/// 解包结果：保留原始条目顺序与属性，供重打包时按原样写回。
#[derive(Debug)]
pub(crate) struct UnpackedApk {
    entries: Vec<OriginalEntry>,
    comment: Vec<u8>,
    zip64_comment: Option<Vec<u8>>,
}

/// 解包 APK 到空目录 `apk_dir`；旧 v1 签名文件会被跳过，异常路径或重复条目直接拒绝。
pub(crate) fn unpack_apk(input: &Path, apk_dir: &Path) -> Result<UnpackedApk> {
    ensure_empty_directory(apk_dir)?;
    let input_file = fs::File::open(input)
        .with_context(|| format!("打开待解包 APK 失败: {}", input.display()))?;
    let mut archive = ZipArchive::new(input_file)
        .with_context(|| format!("解析待解包 APK 失败: {}", input.display()))?;
    let central_names = scan_central_directory_names(input, &archive)?;
    let mut unique_names = HashSet::new();
    for name in &central_names {
        if !unique_names.insert(name.as_slice()) {
            bail!(
                "APK 中央目录存在重复条目: {}",
                String::from_utf8_lossy(name)
            );
        }
    }
    if central_names.len() != archive.len() {
        bail!("APK 中央目录存在重复条目名，无法安全解包与重打包");
    }

    let mut local_file = fs::File::open(input)
        .with_context(|| format!("重新打开待解包 APK 失败: {}", input.display()))?;
    let mut entries = Vec::new();
    let mut seen: HashMap<String, bool> = HashMap::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .with_context(|| format!("读取 APK 条目失败: index={index}"))?;
        if entry.name_raw() != central_names[index].as_slice() {
            bail!("APK 中央目录条目顺序或名称不一致: index={index}");
        }
        let name = std::str::from_utf8(entry.name_raw())
            .context("APK 条目名称不是有效 UTF-8，无法安全重打包")?
            .to_string();
        if entry.enclosed_name().is_none() {
            bail!("APK 条目名称存在路径穿越风险: {name}");
        }
        if entry.encrypted() {
            bail!("APK 包含加密条目，无法安全解包: {name}");
        }
        if entry.is_symlink() {
            bail!("APK 包含符号链接条目，无法安全解包: {name}");
        }
        let is_dir = entry.is_dir();
        let normalized = normalize_entry_name(&name, is_dir)?;
        if seen.insert(normalized.clone(), is_dir).is_some() {
            bail!("APK 存在重复条目或路径冲突: {name}");
        }
        match entry.compression() {
            CompressionMethod::Stored | CompressionMethod::Deflated => {}
            other => bail!("APK 条目使用了不支持的压缩方式 {other:?}: {name}"),
        }
        validate_local_header(&mut local_file, &entry, &name)?;
        if !is_dir && is_legacy_signature_entry(&name) {
            continue;
        }
        entries.push(OriginalEntry {
            name: normalized,
            is_dir,
            zip_index: index,
            compression: entry.compression(),
            unix_mode: entry.unix_mode(),
            last_modified: entry.last_modified(),
            uncompressed_size: entry.size(),
            compressed_size: entry.compressed_size(),
        });
    }
    validate_ancestor_conflicts(&seen)?;
    if !entries
        .iter()
        .any(|entry| !entry.is_dir && entry.name == "AndroidManifest.xml")
    {
        bail!("APK 缺少 AndroidManifest.xml，无法加固");
    }

    for entry in &entries {
        let destination = apk_dir.join(&entry.name);
        let mut zip_entry = archive
            .by_index(entry.zip_index)
            .with_context(|| format!("读取 APK 条目失败: {}", entry.name))?;
        if entry.is_dir {
            fs::create_dir_all(&destination)
                .with_context(|| format!("创建解包目录失败: {}", entry.name))?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建解包目录失败: {}", entry.name))?;
        }
        let mut output = fs::File::create(&destination)
            .with_context(|| format!("创建解包文件失败: {}", entry.name))?;
        let expected = zip_entry.size();
        let copied = io::copy(&mut zip_entry, &mut output)
            .with_context(|| format!("解包条目数据失败: {}", entry.name))?;
        if copied != expected {
            bail!("APK 条目声明长度与实际内容不一致: {}", entry.name);
        }
    }

    Ok(UnpackedApk {
        entries,
        comment: archive.comment().to_vec(),
        zip64_comment: archive.zip64_comment().map(|comment| comment.to_vec()),
    })
}

fn ensure_empty_directory(apk_dir: &Path) -> Result<()> {
    if apk_dir.exists() {
        let mut entries = fs::read_dir(apk_dir)
            .with_context(|| format!("读取解包目标目录失败: {}", apk_dir.display()))?;
        if entries.next().is_some() {
            bail!("解包目标目录必须为空: {}", apk_dir.display());
        }
        return Ok(());
    }
    fs::create_dir_all(apk_dir).with_context(|| format!("创建解包目录失败: {}", apk_dir.display()))
}

fn normalize_entry_name(name: &str, is_dir: bool) -> Result<String> {
    if name.is_empty() || name.len() > MAX_ENTRY_NAME_BYTES {
        bail!("APK 条目名称长度非法");
    }
    if name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        bail!("APK 条目名称不是安全的相对路径: {name}");
    }
    if name.chars().any(char::is_control) {
        bail!("APK 条目名称包含控制字符: {name}");
    }
    let stripped = if is_dir {
        name.strip_suffix('/')
            .with_context(|| format!("APK 目录条目缺少结尾斜杠: {name}"))?
    } else {
        name
    };
    if stripped.is_empty() {
        bail!("APK 条目名称无效: {name}");
    }
    let mut normalized = String::with_capacity(stripped.len());
    for part in stripped.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            bail!("APK 条目路径包含非法段，拒绝解包: {name}");
        }
        if !normalized.is_empty() {
            normalized.push('/');
        }
        normalized.push_str(part);
    }
    Ok(normalized)
}

fn validate_ancestor_conflicts(seen: &HashMap<String, bool>) -> Result<()> {
    for name in seen.keys() {
        let mut prefix = name.as_str();
        while let Some((parent, _)) = prefix.rsplit_once('/') {
            if seen.get(parent) == Some(&false) {
                bail!("APK 条目路径与文件冲突: {name}");
            }
            prefix = parent;
        }
    }
    Ok(())
}

fn is_legacy_signature_entry(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let Some(rest) = upper.strip_prefix("META-INF/") else {
        return false;
    };
    if rest.contains('/') {
        return false;
    }
    rest == "MANIFEST.MF"
        || rest.ends_with(".SF")
        || rest.ends_with(".RSA")
        || rest.ends_with(".DSA")
        || rest.ends_with(".EC")
}

fn is_root_dex(name: &str) -> bool {
    !name.contains('/')
        && Path::new(name).extension().and_then(|value| value.to_str()) == Some("dex")
}

fn is_excluded_abi_path(name: &str, excluded_abis: &[String]) -> bool {
    let mut parts = name.split('/');
    if parts.next() != Some("lib") {
        return false;
    }
    let Some(abi) = parts.next() else {
        return false;
    };
    excluded_abis.iter().any(|excluded| excluded == abi)
}

/// 读取中央目录中的原始条目名称，用于发现 zip 库去重后隐藏的重复名称。
fn scan_central_directory_names(
    path: &Path,
    archive: &ZipArchive<fs::File>,
) -> Result<Vec<Vec<u8>>> {
    let mut file = fs::File::open(path)
        .with_context(|| format!("重新打开 APK 校验中央目录失败: {}", path.display()))?;
    let file_length = file.metadata().context("读取 APK 长度失败")?.len();
    let mut offset = archive.central_directory_start();
    let mut names = Vec::new();
    loop {
        let readable = match offset.checked_add(4) {
            Some(end) => end <= file_length,
            None => false,
        };
        if !readable {
            bail!("APK 中央目录结构不完整");
        }
        file.seek(SeekFrom::Start(offset))
            .context("定位 APK 中央目录失败")?;
        let mut signature = [0u8; 4];
        file.read_exact(&mut signature)
            .context("读取 APK 中央目录签名失败")?;
        match &signature {
            b"PK\x01\x02" => {
                let mut header = [0u8; 46];
                file.seek(SeekFrom::Start(offset))
                    .context("定位 APK 中央目录条目失败")?;
                file.read_exact(&mut header)
                    .context("读取 APK 中央目录条目失败")?;
                let name_length = u64::from(u16::from_le_bytes([header[28], header[29]]));
                let extra_length = u64::from(u16::from_le_bytes([header[30], header[31]]));
                let comment_length = u64::from(u16::from_le_bytes([header[32], header[33]]));
                let mut name = vec![0u8; name_length as usize];
                file.read_exact(&mut name)
                    .context("读取 APK 中央目录条目名称失败")?;
                names.push(name);
                offset = offset
                    .checked_add(46)
                    .and_then(|value| value.checked_add(name_length))
                    .and_then(|value| value.checked_add(extra_length))
                    .and_then(|value| value.checked_add(comment_length))
                    .context("APK 中央目录偏移溢出")?;
            }
            b"PK\x05\x06" | b"PK\x06\x06" | b"PK\x06\x07" => break,
            _ => bail!("APK 中央目录结构无效"),
        }
    }
    Ok(names)
}

fn validate_local_header(
    file: &mut fs::File,
    entry: &zip::read::ZipFile<'_>,
    name: &str,
) -> Result<()> {
    file.seek(SeekFrom::Start(entry.header_start()))
        .with_context(|| format!("定位本地条目头失败: {name}"))?;
    let mut header = [0u8; 30];
    file.read_exact(&mut header)
        .with_context(|| format!("读取本地条目头失败: {name}"))?;
    if &header[..4] != b"PK\x03\x04" {
        bail!("APK 本地条目头签名无效: {name}");
    }
    let method = u16::from_le_bytes([header[8], header[9]]);
    let expected_method: u16 = match entry.compression() {
        CompressionMethod::Stored => 0,
        CompressionMethod::Deflated => 8,
        other => bail!("APK 条目使用了不支持的压缩方式 {other:?}: {name}"),
    };
    if method != expected_method {
        bail!("APK 本地条目头与中央目录压缩方式不一致: {name}");
    }
    let name_length = usize::from(u16::from_le_bytes([header[26], header[27]]));
    let mut local_name = vec![0u8; name_length];
    file.read_exact(&mut local_name)
        .with_context(|| format!("读取本地条目名称失败: {name}"))?;
    if local_name.as_slice() != entry.name_raw() {
        bail!("APK 本地条目名称与中央目录不一致: {name}");
    }
    Ok(())
}

/// 按原顺序重建 APK：替换 classes.dex 与清单内容，跳过原根目录 DEX、旧签名与已排除 ABI。
pub(crate) fn rebuild_apk(
    apk_dir: &Path,
    unpacked: &UnpackedApk,
    excluded_abis: &[String],
    output: &Path,
) -> Result<()> {
    if !apk_dir.join("AndroidManifest.xml").is_file() {
        bail!("解包目录缺少 AndroidManifest.xml，无法重打包");
    }
    let new_classes_dex = apk_dir.join("classes.dex");
    let has_original_dex = unpacked
        .entries
        .iter()
        .any(|entry| !entry.is_dir && is_root_dex(&entry.name));
    if has_original_dex && !new_classes_dex.is_file() {
        bail!("未找到注入后的 classes.dex，无法重建 APK");
    }
    let output_file = fs::File::create(output)
        .with_context(|| format!("创建重打包 APK 文件失败: {}", output.display()))?;
    let mut writer = ZipWriter::new(io::BufWriter::new(output_file));
    writer.set_raw_comment(unpacked.comment.clone().into_boxed_slice());
    if let Some(comment) = &unpacked.zip64_comment {
        writer.set_raw_zip64_comment(Some(comment.clone().into_boxed_slice()));
    }

    let dex_metadata = unpacked
        .entries
        .iter()
        .find(|entry| !entry.is_dir && entry.name == "classes.dex")
        .or_else(|| {
            unpacked
                .entries
                .iter()
                .find(|entry| !entry.is_dir && is_root_dex(&entry.name))
        })
        .cloned();
    let mut dex_written = false;
    let mut written_files = HashSet::new();
    for entry in &unpacked.entries {
        if entry.is_dir {
            if is_excluded_abi_path(&entry.name, excluded_abis) {
                continue;
            }
            writer
                .add_directory(format!("{}/", entry.name), original_options(entry))
                .context("写入目录条目失败")?;
            continue;
        }
        if is_root_dex(&entry.name) {
            if !dex_written && new_classes_dex.is_file() {
                let options = match &dex_metadata {
                    Some(metadata) => original_options(metadata),
                    None => new_file_options(0),
                };
                write_file_entry(&mut writer, "classes.dex", &new_classes_dex, options)?;
                written_files.insert("classes.dex".to_string());
                dex_written = true;
            }
            continue;
        }
        if is_excluded_abi_path(&entry.name, excluded_abis) {
            continue;
        }
        let source = apk_dir.join(&entry.name);
        write_file_entry(&mut writer, &entry.name, &source, original_options(entry))
            .with_context(|| format!("写入原条目失败: {}", entry.name))?;
        written_files.insert(entry.name.clone());
    }
    if !dex_written && new_classes_dex.is_file() {
        let size = fs::metadata(&new_classes_dex)
            .context("读取新 classes.dex 信息失败")?
            .len();
        write_file_entry(
            &mut writer,
            "classes.dex",
            &new_classes_dex,
            new_file_options(size),
        )?;
        written_files.insert("classes.dex".to_string());
    }

    let mut new_files = collect_new_files(apk_dir, &written_files)?;
    new_files.sort();
    for name in new_files {
        if is_legacy_signature_entry(&name) || is_excluded_abi_path(&name, excluded_abis) {
            continue;
        }
        let source = apk_dir.join(&name);
        let size = fs::metadata(&source)
            .with_context(|| format!("读取新增条目信息失败: {name}"))?
            .len();
        write_file_entry(&mut writer, &name, &source, new_file_options(size))
            .with_context(|| format!("写入新增条目失败: {name}"))?;
    }

    let mut buffered = writer.finish().context("完成 APK 重打包失败")?;
    buffered.flush().context("刷新重打包 APK 失败")?;
    Ok(())
}

fn original_options(entry: &OriginalEntry) -> SimpleFileOptions {
    let last_modified = entry
        .last_modified
        .filter(DateTime::is_valid)
        .unwrap_or_else(DateTime::default_for_write);
    let mut options = SimpleFileOptions::default()
        .compression_method(entry.compression)
        .last_modified_time(last_modified);
    if entry.uncompressed_size.max(entry.compressed_size) > u64::from(u32::MAX) {
        options = options.large_file(true);
    }
    if let Some(mode) = entry.unix_mode {
        options = options.unix_permissions(mode);
    }
    options
}

fn new_file_options(size: u64) -> SimpleFileOptions {
    let mut options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    if size > u64::from(u32::MAX) {
        options = options.large_file(true);
    }
    options
}

fn write_file_entry<W: Write + Seek>(
    writer: &mut ZipWriter<W>,
    name: &str,
    source: &Path,
    options: SimpleFileOptions,
) -> Result<()> {
    let file = fs::File::open(source)
        .with_context(|| format!("打开待写入条目失败: {}", source.display()))?;
    let mut reader = io::BufReader::new(file);
    writer
        .start_file(name, options)
        .with_context(|| format!("写入条目头失败: {name}"))?;
    io::copy(&mut reader, writer).with_context(|| format!("写入条目数据失败: {name}"))?;
    Ok(())
}

fn collect_new_files(apk_dir: &Path, written_files: &HashSet<String>) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in WalkDir::new(apk_dir).follow_links(false) {
        let entry = entry.context("遍历解包目录失败")?;
        let file_type = entry.file_type();
        if file_type.is_symlink() {
            bail!("解包目录出现符号链接，拒绝重打包");
        }
        if file_type.is_dir() {
            continue;
        }
        if !file_type.is_file() {
            bail!("解包目录出现非常规文件，拒绝重打包");
        }
        let relative = entry
            .path()
            .strip_prefix(apk_dir)
            .context("计算新增条目相对路径失败")?;
        let mut name = String::new();
        for component in relative.components() {
            let Component::Normal(part) = component else {
                bail!("解包目录存在非法相对路径");
            };
            let part = part.to_str().context("新增条目名称不是有效 UTF-8")?;
            if !name.is_empty() {
                name.push('/');
            }
            name.push_str(part);
        }
        if written_files.contains(&name) {
            continue;
        }
        if is_root_dex(&name) && name != "classes.dex" {
            bail!("解包目录存在未预期的根目录 DEX 文件: {name}");
        }
        files.push(name);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::axml::test_support::{element, plain_string, TestManifest};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

    fn source_time() -> DateTime {
        DateTime::from_date_and_time(2020, 1, 2, 3, 4, 4).unwrap()
    }

    fn manifest_bytes() -> Vec<u8> {
        TestManifest::new(element(
            "manifest",
            vec![plain_string("package", "dev.mocika.shield.fixture")],
            vec![element("application", vec![], vec![])],
        ))
        .encode()
    }

    fn write_source_apk(path: &Path, manifest: &[u8]) {
        let file = fs::File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        writer.set_raw_comment(b"native-protect-comment".to_vec().into_boxed_slice());
        let file_options = |method: CompressionMethod| {
            SimpleFileOptions::default()
                .compression_method(method)
                .last_modified_time(source_time())
                .unix_permissions(0o644)
        };
        let directory_options = SimpleFileOptions::default()
            .last_modified_time(source_time())
            .unix_permissions(0o755);

        writer.add_directory("assets/", directory_options).unwrap();
        writer
            .start_file(
                "AndroidManifest.xml",
                file_options(CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(manifest).unwrap();
        for (name, data) in [
            ("META-INF/MANIFEST.MF", b"manifest-digest".as_slice()),
            ("meta-inf/cert.sf", b"signature-file".as_slice()),
        ] {
            writer
                .start_file(name, file_options(CompressionMethod::Deflated))
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer
            .start_file("META-INF/CERT.RSA", file_options(CompressionMethod::Stored))
            .unwrap();
        writer.write_all(b"signature-block").unwrap();
        writer
            .start_file("resources.arsc", file_options(CompressionMethod::Stored))
            .unwrap();
        writer.write_all(b"resources-table").unwrap();
        writer
            .start_file("classes.dex", file_options(CompressionMethod::Deflated))
            .unwrap();
        writer.write_all(b"old-dex").unwrap();
        writer
            .start_file("assets/中文.txt", file_options(CompressionMethod::Deflated))
            .unwrap();
        writer.write_all(b"asset-content").unwrap();
        writer
            .start_file(
                "lib/arm64-v8a/libfoo.so",
                file_options(CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"elf-arm64").unwrap();
        writer
            .add_directory("lib/armeabi-v7a/", directory_options)
            .unwrap();
        writer
            .start_file(
                "lib/armeabi-v7a/libfoo.so",
                file_options(CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"elf-armv7").unwrap();
        writer
            .add_directory("lib/mips/", directory_options)
            .unwrap();
        writer
            .start_file(
                "lib/mips/libfoo.so",
                file_options(CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(b"elf-mips").unwrap();
        writer
            .start_file("classes2.dex", file_options(CompressionMethod::Deflated))
            .unwrap();
        writer.write_all(b"old-dex2").unwrap();
        writer
            .start_file(
                "META-INF/com/android/build/app-metadata.properties",
                file_options(CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(b"keep=1").unwrap();
        writer.finish().unwrap();
    }

    fn patch_all(source: &mut [u8], from: &[u8], to: &[u8]) {
        assert_eq!(from.len(), to.len());
        let mut replaced = 0;
        let mut position = 0;
        while position + from.len() <= source.len() {
            if &source[position..position + from.len()] == from {
                source[position..position + from.len()].copy_from_slice(to);
                replaced += 1;
                position += from.len();
            } else {
                position += 1;
            }
        }
        assert!(replaced > 0, "未找到待替换字节");
    }

    fn read_content(archive: &mut ZipArchive<fs::File>, name: &str) -> Vec<u8> {
        let mut file = archive.by_name(name).unwrap();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        content
    }

    #[test]
    fn 旧签名文件判定大小写不敏感且不误伤其他条目() {
        for name in [
            "META-INF/MANIFEST.MF",
            "meta-inf/manifest.mf",
            "META-INF/CERT.SF",
            "META-INF/CERT.RSA",
            "META-INF/CERT.DSA",
            "META-INF/CERT.EC",
            "META-INF/foo.sf",
        ] {
            assert!(is_legacy_signature_entry(name), "{name} 应视为旧签名文件");
        }
        for name in [
            "META-INF/",
            "META-INF/com/android/build/app-metadata.properties",
            "META-INF/version-control-info.textproto",
            "META-INF/services/example.SF",
            "assets/META-INF/MANIFEST.MF",
            "AndroidManifest.xml",
        ] {
            assert!(
                !is_legacy_signature_entry(name),
                "{name} 不应视为旧签名文件"
            );
        }
    }

    #[test]
    fn 解包重打包保留顺序压缩策略与旧签名剥离() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.apk");
        let manifest = manifest_bytes();
        write_source_apk(&input, &manifest);

        let apk_dir = dir.path().join("apk");
        let unpacked = unpack_apk(&input, &apk_dir).unwrap();
        assert!(apk_dir.join("AndroidManifest.xml").is_file());
        assert!(apk_dir.join("assets/中文.txt").is_file());
        assert!(!apk_dir.join("META-INF/MANIFEST.MF").exists());
        assert!(!apk_dir.join("meta-inf/cert.sf").exists());
        assert!(!apk_dir.join("META-INF/CERT.RSA").exists());
        assert!(apk_dir
            .join("META-INF/com/android/build/app-metadata.properties")
            .is_file());

        // 模拟加固流程：替换清单、移走原 DEX 并写入新 classes.dex、排除旧 ABI、注入新文件。
        let new_manifest = {
            let mut document = crate::native::axml::AxmlDocument::parse(&manifest).unwrap();
            document
                .set_application_string_attribute(
                    "name",
                    crate::native::axml::ATTR_NAME,
                    "dev.mocika.shield.StubApp",
                )
                .unwrap();
            document.to_bytes().unwrap()
        };
        fs::write(apk_dir.join("AndroidManifest.xml"), &new_manifest).unwrap();
        fs::remove_file(apk_dir.join("classes.dex")).unwrap();
        fs::remove_file(apk_dir.join("classes2.dex")).unwrap();
        fs::write(apk_dir.join("classes.dex"), b"new-encrypted-dex").unwrap();
        crate::protect::abi_filter::remove_excluded(&apk_dir, &["mips".to_string()])
            .unwrap();
        fs::write(
            apk_dir.join("lib/arm64-v8a/libmodulecorebridge.so"),
            b"stub-elf",
        )
        .unwrap();
        fs::create_dir_all(apk_dir.join("assets/new/deep")).unwrap();
        fs::write(apk_dir.join("assets/new/deep/file.bin"), b"nested").unwrap();
        fs::write(apk_dir.join("assets/arouter_routes.txt"), b"routes").unwrap();

        let output = dir.path().join("output.apk");
        let excluded = vec!["mips".to_string()];
        rebuild_apk(&apk_dir, &unpacked, &excluded, &output).unwrap();

        let mut archive = ZipArchive::new(fs::File::open(&output).unwrap()).unwrap();
        assert_eq!(archive.comment(), b"native-protect-comment");
        let names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "assets/".to_string(),
                "AndroidManifest.xml".to_string(),
                "resources.arsc".to_string(),
                "classes.dex".to_string(),
                "assets/中文.txt".to_string(),
                "lib/arm64-v8a/libfoo.so".to_string(),
                "lib/armeabi-v7a/".to_string(),
                "lib/armeabi-v7a/libfoo.so".to_string(),
                "META-INF/com/android/build/app-metadata.properties".to_string(),
                "assets/arouter_routes.txt".to_string(),
                "assets/new/deep/file.bin".to_string(),
                "lib/arm64-v8a/libmodulecorebridge.so".to_string(),
            ]
        );
        assert_eq!(
            archive
                .by_name("AndroidManifest.xml")
                .unwrap()
                .compression(),
            CompressionMethod::Deflated
        );
        assert_eq!(
            archive.by_name("resources.arsc").unwrap().compression(),
            CompressionMethod::Stored
        );
        assert_eq!(
            archive.by_name("classes.dex").unwrap().compression(),
            CompressionMethod::Deflated
        );
        assert_eq!(
            archive
                .by_name("lib/arm64-v8a/libfoo.so")
                .unwrap()
                .compression(),
            CompressionMethod::Stored
        );
        assert_eq!(
            archive
                .by_name("assets/arouter_routes.txt")
                .unwrap()
                .compression(),
            CompressionMethod::Deflated
        );
        assert!(archive.by_name("assets/").unwrap().is_dir());
        assert_eq!(
            archive
                .by_name("assets/")
                .unwrap()
                .unix_mode()
                .map(|mode| mode & 0o777),
            Some(0o755)
        );
        assert_eq!(
            archive
                .by_name("resources.arsc")
                .unwrap()
                .unix_mode()
                .map(|mode| mode & 0o777),
            Some(0o644)
        );
        assert_eq!(
            archive.by_name("resources.arsc").unwrap().last_modified(),
            Some(source_time())
        );
        assert_eq!(
            read_content(&mut archive, "AndroidManifest.xml"),
            new_manifest
        );
        assert_eq!(
            read_content(&mut archive, "resources.arsc"),
            b"resources-table"
        );
        assert_eq!(
            read_content(&mut archive, "assets/中文.txt"),
            b"asset-content"
        );
        assert_eq!(
            read_content(&mut archive, "lib/arm64-v8a/libfoo.so"),
            b"elf-arm64"
        );
        assert_eq!(
            read_content(
                &mut archive,
                "META-INF/com/android/build/app-metadata.properties"
            ),
            b"keep=1"
        );
        assert_eq!(
            read_content(&mut archive, "classes.dex"),
            b"new-encrypted-dex"
        );
        assert_eq!(
            read_content(&mut archive, "lib/arm64-v8a/libmodulecorebridge.so"),
            b"stub-elf"
        );
        assert!(!names.iter().any(|name| name.starts_with("META-INF/CERT")));
        assert!(!names.iter().any(|name| name == "classes2.dex"));
        assert!(!names.iter().any(|name| name.starts_with("lib/mips")));
        assert_eq!(
            read_content(&mut archive, "lib/armeabi-v7a/libfoo.so"),
            b"elf-armv7"
        );
    }

    #[test]
    fn 解包拒绝路径穿越与非法条目名() {
        for bad_name in [
            "../escape.txt",
            "/absolute.txt",
            "assets\\escape.txt",
            "assets/../escape.txt",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("bad.apk");
            {
                let file = fs::File::create(&input).unwrap();
                let mut writer = ZipWriter::new(file);
                let options = SimpleFileOptions::default();
                writer.start_file("AndroidManifest.xml", options).unwrap();
                writer.write_all(&manifest_bytes()).unwrap();
                writer.start_file(bad_name, options).unwrap();
                writer.write_all(b"bad").unwrap();
                writer.finish().unwrap();
            }
            let apk_dir = dir.path().join("apk");
            let error = unpack_apk(&input, &apk_dir).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains("非法")
                    || message.contains("相对路径")
                    || message.contains("路径穿越"),
                "{bad_name}: {message}"
            );
            assert!(!dir.path().join("escape.txt").exists());
            assert!(!apk_dir.join("escape.txt").exists());
        }
    }

    #[test]
    fn 解包拒绝重复条目() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("duplicate.apk");
        {
            let file = fs::File::create(&input).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            writer.start_file("AndroidManifest.xml", options).unwrap();
            writer.write_all(&manifest_bytes()).unwrap();
            writer.start_file("assets/one.bin", options).unwrap();
            writer.write_all(b"one").unwrap();
            writer.start_file("assets/two.bin", options).unwrap();
            writer.write_all(b"two").unwrap();
            writer.finish().unwrap();
        }
        let mut bytes = fs::read(&input).unwrap();
        patch_all(&mut bytes, b"assets/two.bin", b"assets/one.bin");
        fs::write(&input, bytes).unwrap();

        let apk_dir = dir.path().join("apk");
        let error = unpack_apk(&input, &apk_dir).unwrap_err();
        assert!(error.to_string().contains("重复"), "{error}");
    }

    #[test]
    fn 解包拒绝本地条目头名称不一致() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("mismatch.apk");
        {
            let file = fs::File::create(&input).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            writer.start_file("AndroidManifest.xml", options).unwrap();
            writer.write_all(&manifest_bytes()).unwrap();
            writer.start_file("resources.arsc", options).unwrap();
            writer.write_all(b"arsc").unwrap();
            writer.finish().unwrap();
        }
        let mut bytes = fs::read(&input).unwrap();
        let position = bytes
            .windows(b"resources.arsc".len())
            .position(|window| window == b"resources.arsc")
            .unwrap();
        bytes[position + b"resources.arsc".len() - 1] = b'x';
        fs::write(&input, bytes).unwrap();

        let apk_dir = dir.path().join("apk");
        let error = unpack_apk(&input, &apk_dir).unwrap_err();
        assert!(error.to_string().contains("本地条目名称"), "{error}");
    }

    #[test]
    fn 解包拒绝缺失清单与符号链接() {
        let dir = tempfile::tempdir().unwrap();
        let no_manifest = dir.path().join("no-manifest.apk");
        {
            let file = fs::File::create(&no_manifest).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            writer.start_file("classes.dex", options).unwrap();
            writer.write_all(b"dex").unwrap();
            writer.finish().unwrap();
        }
        let error = unpack_apk(&no_manifest, &dir.path().join("apk1")).unwrap_err();
        assert!(
            error.to_string().contains("缺少 AndroidManifest.xml"),
            "{error}"
        );

        let symlink_apk = dir.path().join("symlink.apk");
        {
            let file = fs::File::create(&symlink_apk).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            writer.start_file("AndroidManifest.xml", options).unwrap();
            writer.write_all(&manifest_bytes()).unwrap();
            writer
                .add_symlink("assets/link", "target", options)
                .unwrap();
            writer.finish().unwrap();
        }
        let error = unpack_apk(&symlink_apk, &dir.path().join("apk2")).unwrap_err();
        assert!(error.to_string().contains("符号链接"), "{error}");
    }

    #[test]
    fn 重打包缺少新_classes_dex_时拒绝且不产生输出() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.apk");
        {
            let file = fs::File::create(&input).unwrap();
            let mut writer = ZipWriter::new(file);
            let options = SimpleFileOptions::default();
            writer.start_file("AndroidManifest.xml", options).unwrap();
            writer.write_all(&manifest_bytes()).unwrap();
            writer.start_file("classes.dex", options).unwrap();
            writer.write_all(b"old-dex").unwrap();
            writer.finish().unwrap();
        }
        let apk_dir = dir.path().join("apk");
        let unpacked = unpack_apk(&input, &apk_dir).unwrap();
        fs::remove_file(apk_dir.join("classes.dex")).unwrap();
        let output = dir.path().join("output.apk");
        let error = rebuild_apk(&apk_dir, &unpacked, &[], &output).unwrap_err();
        assert!(error.to_string().contains("classes.dex"), "{error}");
        assert!(!output.exists());
    }
}
