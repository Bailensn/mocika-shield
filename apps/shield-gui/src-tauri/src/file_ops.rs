#[cfg(not(target_os = "android"))]
use crate::app_paths::parent_dir_string;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub(crate) struct ExportApkResult {
    pub cancelled: bool,
    pub name: Option<String>,
    pub location: Option<String>,
}

pub(crate) fn show_in_folder(path: String) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let _ = path;
        return Err("Android 请使用“保存 APK”导出到文件管理器".to_string());
    }
    #[cfg(not(target_os = "android"))]
    {
        let dir = parent_dir_string(&path);
        #[cfg(target_os = "linux")]
        std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        std::process::Command::new("open")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "windows")]
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
        let _ = dir;
        Ok(())
    }
}

pub(crate) fn check_file_exists(path: String) -> bool {
    PathBuf::from(path).exists()
}

pub(crate) fn delete_file(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    ensure_deletable_file(&p)?;
    if p.exists() {
        std::fs::remove_file(&p).map_err(|e| format!("删除文件失败: {e}"))?;
    }
    Ok(())
}

pub(crate) fn open_url(app: &tauri::AppHandle, url: String) -> Result<(), String> {
    ensure_allowed_url(&url)?;
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(|e| format!("打开链接失败: {e}"))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        #[cfg(target_os = "linux")]
        std::process::Command::new("xdg-open")
            .arg(&url)
            .spawn()
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        std::process::Command::new("open")
            .arg(&url)
            .spawn()
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "windows")]
        shield_core::utils::no_window_command("cmd")
            .args(["/c", "start", "", &url])
            .spawn()
            .map_err(|e| e.to_string())?;
        let _ = url;
        Ok(())
    }
}

/// Android 系统文件选择器返回 `content://`，复制到应用私有目录后再进入既有路径语义。
pub(crate) fn import_picked_file(
    app: &tauri::AppHandle,
    uri: &str,
    kind: &str,
) -> Result<String, String> {
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, kind);
        Ok(uri.to_string())
    }
    #[cfg(target_os = "android")]
    {
        let is_content = uri.starts_with("content://");
        let is_file = uri.starts_with("file://");
        if !is_content && !is_file {
            return Ok(uri.to_string());
        }
        if kind != "apk" && kind != "keystore" {
            return Err("不支持的文件类型".to_string());
        }
        use tauri::Manager;
        use tauri_plugin_fs::{FilePath, FsExt, OpenOptions};

        let raw_name = if is_content {
            app.path().file_name(uri).unwrap_or_default()
        } else {
            uri.parse::<FilePath>()
                .ok()
                .and_then(|mut path| match &mut path {
                    FilePath::Path(value) => value.file_name().map(|name| name.to_string_lossy().to_string()),
                    FilePath::Url(url) => url
                        .to_file_path()
                        .ok()
                        .and_then(|value| value.file_name().map(|name| name.to_string_lossy().to_string())),
                })
                .unwrap_or_default()
        };
        let name = sanitize_import_name(&raw_name, kind);
        let base = app
            .path()
            .app_data_dir()
            .map_err(|err| format!("无法定位应用数据目录: {err}"))?;
        let dest = if kind == "apk" {
            base.join("work")
                .join("imports")
                .join(uuid::Uuid::new_v4().to_string())
                .join(&name)
        } else {
            let directory = base.join("data").join("imports").join("keystores");
            std::fs::create_dir_all(&directory).map_err(|err| format!("创建导入目录失败: {err}"))?;
            unique_destination(&directory, &name)
        };
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|err| format!("创建导入目录失败: {err}"))?;
        }

        let source_path: FilePath = uri
            .parse()
            .map_err(|err| format!("所选文件地址无效: {err}"))?;
        let mut source = match source_path {
            FilePath::Path(path) => std::fs::File::open(path)
                .map_err(|err| format!("无法读取所选文件: {err}"))?,
            FilePath::Url(url) if url.scheme() == "file" => {
                let path = url
                    .to_file_path()
                    .map_err(|_| "所选文件地址无效".to_string())?;
                std::fs::File::open(path).map_err(|err| format!("无法读取所选文件: {err}"))?
            }
            FilePath::Url(url) => {
                let mut options = OpenOptions::new();
                options.read(true);
                app.fs()
                    .open(FilePath::Url(url), options)
                    .map_err(|err| format!("无法读取所选文件: {err}"))?
            }
        };

        let mut temp_name = dest.as_os_str().to_owned();
        temp_name.push(".part");
        let temp = PathBuf::from(temp_name);
        let copied = (|| -> std::io::Result<()> {
            let mut output = std::fs::File::create(&temp)?;
            std::io::copy(&mut source, &mut output)?;
            output.sync_all()?;
            drop(output);
            std::fs::rename(&temp, &dest)
        })();
        if let Err(err) = copied {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("复制所选文件失败: {err}"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
        }
        Ok(dest.to_string_lossy().to_string())
    }
}

/// 通过系统保存对话框把应用私有导出文件写入选定位置（Android 通常为下载目录）。
pub(crate) fn export_apk(app: &tauri::AppHandle, path: &str) -> Result<ExportApkResult, String> {
    use tauri_plugin_dialog::DialogExt;
    let source = PathBuf::from(path);
    let metadata =
        std::fs::symlink_metadata(&source).map_err(|_| "待导出的 APK 不存在".to_string())?;
    if !metadata.is_file() {
        return Err("待导出的路径不是普通文件".to_string());
    }
    let allowed = source
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| matches!(value.to_ascii_lowercase().as_str(), "apk" | "idsig"))
        .unwrap_or(false);
    if !allowed {
        return Err("只允许导出 APK 或 idsig 文件".to_string());
    }
    let name = source
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("output.apk")
        .to_string();
    let selected = app
        .dialog()
        .file()
        .set_file_name(name.as_str())
        .blocking_save_file();
    let Some(selected) = selected else {
        return Ok(ExportApkResult {
            cancelled: true,
            name: None,
            location: None,
        });
    };
    let location = match &selected {
        tauri_plugin_dialog::FilePath::Path(target) => {
            Some(target.to_string_lossy().to_string())
        }
        tauri_plugin_dialog::FilePath::Url(_) => None,
    };
    match &selected {
        tauri_plugin_dialog::FilePath::Path(target) => {
            std::fs::copy(&source, target).map_err(|err| format!("保存文件失败: {err}"))?;
        }
        tauri_plugin_dialog::FilePath::Url(_) => copy_to_uri(app, &source, &selected)?,
    }
    Ok(ExportApkResult {
        cancelled: false,
        name: Some(name),
        location,
    })
}

#[cfg(target_os = "android")]
fn copy_to_uri(
    app: &tauri::AppHandle,
    source: &Path,
    target: &tauri_plugin_dialog::FilePath,
) -> Result<(), String> {
    use std::io::Write as _;
    use tauri_plugin_fs::{FilePath, FsExt, OpenOptions};
    let tauri_plugin_dialog::FilePath::Url(url) = target else {
        return Err("目标位置不是可写入的文件".to_string());
    };
    let mut options = OpenOptions::new();
    options.write(true).truncate(true).create(true);
    let mut output = app
        .fs()
        .open(FilePath::Url(url.clone()), options)
        .map_err(|err| format!("打开保存位置失败: {err}"))?;
    let mut input =
        std::fs::File::open(source).map_err(|err| format!("读取待导出文件失败: {err}"))?;
    std::io::copy(&mut input, &mut output).map_err(|err| format!("写入保存位置失败: {err}"))?;
    output
        .flush()
        .map_err(|err| format!("刷新保存文件失败: {err}"))?;
    let _ = output.sync_all();
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn copy_to_uri(
    _app: &tauri::AppHandle,
    _source: &Path,
    _target: &tauri_plugin_dialog::FilePath,
) -> Result<(), String> {
    Err("当前平台不支持通过文档 URI 保存文件".to_string())
}

fn sanitize_import_name(raw: &str, kind: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let mut cleaned: String = base
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(character, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                character
            }
        })
        .collect();
    cleaned = cleaned
        .trim_matches(|character: char| character == '.' || character.is_whitespace())
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        cleaned = if kind == "apk" {
            "input.apk".to_string()
        } else {
            "keystore.jks".to_string()
        };
    }
    // 过长的文件名截断后保留扩展名，避免超过文件系统限制。
    if cleaned.chars().count() > 120 {
        let extension = Path::new(&cleaned)
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| format!(".{value}"))
            .unwrap_or_default();
        let keep = 120usize.saturating_sub(extension.chars().count());
        cleaned = format!(
            "{}{}",
            cleaned.chars().take(keep).collect::<String>(),
            extension
        );
    }
    if kind == "apk" && !cleaned.to_ascii_lowercase().ends_with(".apk") {
        cleaned.push_str(".apk");
    }
    cleaned
}

#[cfg(target_os = "android")]
fn unique_destination(directory: &Path, name: &str) -> PathBuf {
    let candidate = directory.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("keystore");
    let extension = path.extension().and_then(|value| value.to_str());
    for index in 2..1000 {
        let file_name = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        let candidate = directory.join(file_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    directory.join(format!("{stem}-{}", uuid::Uuid::new_v4()))
}

fn ensure_deletable_file(path: &Path) -> Result<(), String> {
    if path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| matches!(value.to_ascii_lowercase().as_str(), "apk" | "idsig"))
        .unwrap_or(false)
    {
        return Ok(());
    }

    Err("只允许删除 APK 或 idsig 文件".to_string())
}

fn ensure_allowed_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://github.com/") else {
        return Err("只允许打开 GitHub HTTPS 链接".to_string());
    };

    if rest == "mocikadev/mocika-shield" || rest.starts_with("mocikadev/mocika-shield/") {
        Ok(())
    } else {
        Err("只允许打开 Mocika Shield 仓库相关链接".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 只允许删除_apk_和_idsig() {
        assert!(ensure_deletable_file(Path::new("/tmp/app.apk")).is_ok());
        assert!(ensure_deletable_file(Path::new("/tmp/app.apk.idsig")).is_ok());
        assert!(ensure_deletable_file(Path::new("/tmp/config.toml")).is_err());
    }

    #[test]
    fn 只允许打开项目_github_链接() {
        assert!(ensure_allowed_url("https://github.com/mocikadev/mocika-shield/releases").is_ok());
        assert!(ensure_allowed_url("http://github.com/mocikadev/mocika-shield").is_err());
        assert!(ensure_allowed_url("https://github.com/other/repo").is_err());
    }

    #[test]
    fn 导入文件名清洗保留扩展名且拒绝路径片段() {
        assert_eq!(sanitize_import_name("app.apk", "apk"), "app.apk");
        assert_eq!(sanitize_import_name("../../evil", "apk"), "evil.apk");
        assert_eq!(sanitize_import_name("", "apk"), "input.apk");
        assert_eq!(sanitize_import_name("", "keystore"), "keystore.jks");
        assert_eq!(sanitize_import_name("证书.p12", "keystore"), "证书.p12");
        let long = format!("{}.apk", "a".repeat(200));
        let cleaned = sanitize_import_name(&long, "apk");
        assert!(cleaned.ends_with(".apk"));
        assert!(cleaned.chars().count() <= 120);
    }
}
