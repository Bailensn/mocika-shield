//! 原生 keystore 读取、证书指纹、签名材料与自签证书生成：不依赖 JVM。
//!
//! 兼容性说明：
//! - JKS 容器自行实现读写：alias 使用 Java `DataOutputStream.writeUTF` 的 modified UTF-8
//!   （表情等补充平面字符写成 CESU-8 代理对）；store 摘要与私钥保护使用 UTF-16BE 字符字节。
//!   不能直接使用 `jks::KeyStore::{load,store}`：它把密码按 `[0, UTF-8 字节]` 变换且按标准
//!   UTF-8 读写 alias，无法与 keytool 处理中文密码、中文/表情别名时保持一致。
//! - 私钥加解密复用 `jks::keyprotector`，传入与 Java 一致的 UTF-16BE 密码变换。
//! - PKCS12 读取与写入使用 `p12-keystore`；其 `BmpString` 实现不支持补充平面字符，
//!   因此原生新建 PKCS12 时拒绝非 BMP alias，读取含表情 alias 的既有 PKCS12 时由库回退。
//! - 任何错误信息、诊断与日志均不得包含密码明文。

use crate::diagnostic::{Diagnostic, FailureCode, ToolName};
use crate::keytool::CreateKeystoreOptions;
use crate::native::inspect::certificate_sha256_hex;
use anyhow::Result;
use apksig::key_config::PrivateKey as SigningKey;
use pkcs8::{DecodePrivateKey, EncodePrivateKey};
use rand_core::{OsRng, RngCore};
use rcgen::string::{Ia5String, PrintableString};
use rcgen::{
    CertificateParams, DistinguishedName, DnType, DnValue, IsCa, KeyPair as RcgenKeyPair,
    KeyUsagePurpose, SerialNumber,
};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use time::{Duration as TimeDuration, OffsetDateTime};

const JKS_MAGIC: u32 = 0xFEED_FEED;
const JKS_WHITENER: &[u8] = b"Mighty Aphrodite";
const JKS_MAX_ENTRIES: u32 = 65_536;
const JKS_MAX_CHAIN_LENGTH: usize = 4_096;
const MIN_PASSWORD_CHARS: usize = 6;
const MAX_ALIAS_LEN: usize = 4_096;
const MAX_DNAME_ATTRIBUTES: usize = 64;
const MAX_DNAME_VALUE_LEN: usize = 4_096;

// ---------------------------------------------------------------------------------------------
// 错误与诊断
// ---------------------------------------------------------------------------------------------

fn keytool_error(code: FailureCode, message: impl Into<String>) -> anyhow::Error {
    let mut diagnostic = Diagnostic::new(code);
    diagnostic.tool = Some(ToolName::Keytool);
    diagnostic.attach(anyhow::Error::msg(message.into()))
}

fn format_error(detail: Option<&str>) -> anyhow::Error {
    let message = match detail {
        Some(detail) if !detail.trim().is_empty() => {
            format!("证书格式可能不是当前选择的 JKS/PKCS12，或文件已经损坏（解析失败：{detail}）")
        }
        _ => "证书格式可能不是当前选择的 JKS/PKCS12，或文件已经损坏".to_string(),
    };
    keytool_error(FailureCode::KeystoreFormatInvalid, message)
}

fn password_error() -> anyhow::Error {
    keytool_error(FailureCode::KeystorePasswordInvalid, "Keystore 密码不正确")
}

fn key_password_error() -> anyhow::Error {
    keytool_error(
        FailureCode::KeystorePasswordInvalid,
        "Key 密码不正确；如果 Key 密码与 Keystore 密码相同，可在证书配置中留空 Key 密码",
    )
}

fn alias_not_found_error() -> anyhow::Error {
    keytool_error(
        FailureCode::KeyAliasNotFound,
        "证书 Alias 不存在，请在证书页重新识别 Alias 或重新导入证书",
    )
}

fn missing_certificate_error() -> anyhow::Error {
    keytool_error(
        FailureCode::ToolProcessFailed,
        "所选条目没有证书，无法读取签名指纹",
    )
}

fn not_private_key_error() -> anyhow::Error {
    keytool_error(
        FailureCode::ToolProcessFailed,
        "所选 Alias 不是可用的私钥条目，无法用于签名",
    )
}

fn invalid_option_error(message: impl Into<String>) -> anyhow::Error {
    keytool_error(FailureCode::Unknown, message)
}

fn password_requirement_error() -> anyhow::Error {
    keytool_error(
        FailureCode::KeystorePasswordInvalid,
        "证书密码不符合 keytool 要求，Keystore 密码和 Key 密码至少需要 6 个字符",
    )
}

fn dname_error(message: impl Into<String>) -> anyhow::Error {
    invalid_option_error(message)
}

// ---------------------------------------------------------------------------------------------
// 文件与格式识别
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreFormat {
    Jks,
    Pkcs12,
}

fn detect_store_format(bytes: &[u8]) -> Result<StoreFormat> {
    if bytes.len() >= 4 && u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) == JKS_MAGIC
    {
        Ok(StoreFormat::Jks)
    } else if bytes.first() == Some(&0x30) {
        Ok(StoreFormat::Pkcs12)
    } else {
        Err(format_error(None))
    }
}

fn keystore_read_error(error: &std::io::Error) -> anyhow::Error {
    match error.kind() {
        std::io::ErrorKind::NotFound => keytool_error(
            FailureCode::FileNotFound,
            "找不到 Keystore 文件，请确认文件仍在原路径",
        ),
        std::io::ErrorKind::PermissionDenied => {
            keytool_error(FailureCode::PermissionDenied, "没有权限读取 Keystore 文件")
        }
        _ => keytool_error(
            Diagnostic::from_io(error).code,
            format!("无法读取 Keystore 文件：{error}"),
        ),
    }
}

fn read_keystore_bytes(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).map_err(|error| keystore_read_error(&error))?;
    if !metadata.is_file() {
        return Err(keytool_error(
            FailureCode::KeystoreFormatInvalid,
            "Keystore 必须是普通文件",
        ));
    }
    fs::read(path).map_err(|error| keystore_read_error(&error))
}

// ---------------------------------------------------------------------------------------------
// JKS：modified UTF-8、UTF-16BE 摘要与容器读写
// ---------------------------------------------------------------------------------------------

/// Java JKS 的密码字节：把字符串按 UTF-16BE 展开，包含代理对（表情）的两个码元。
fn jks_password_bytes(password: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(password);
    let mut bytes = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    bytes
}

fn encode_modified_utf8(value: &str) -> Vec<u8> {
    let mut encoded = Vec::with_capacity(value.len());
    for unit in value.encode_utf16() {
        if (1..=0x007f).contains(&unit) {
            encoded.push(unit as u8);
        } else if unit <= 0x07ff {
            encoded.push(0xc0 | ((unit >> 6) as u8));
            encoded.push(0x80 | ((unit & 0x3f) as u8));
        } else {
            encoded.push(0xe0 | ((unit >> 12) as u8));
            encoded.push(0x80 | (((unit >> 6) & 0x3f) as u8));
            encoded.push(0x80 | ((unit & 0x3f) as u8));
        }
    }
    encoded
}

fn decode_modified_utf8(bytes: &[u8]) -> std::result::Result<String, String> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let first = bytes[index];
        match first {
            0x00..=0x7f => {
                units.push(u16::from(first));
                index += 1;
            }
            0xc0..=0xdf => {
                let second = *bytes
                    .get(index + 1)
                    .ok_or_else(|| "JKS 字符串被截断".to_string())?;
                if second & 0xc0 != 0x80 {
                    return Err("JKS 字符串包含无效 modified UTF-8".to_string());
                }
                units.push((u16::from(first & 0x1f) << 6) | u16::from(second & 0x3f));
                index += 2;
            }
            0xe0..=0xef => {
                let second = *bytes
                    .get(index + 1)
                    .ok_or_else(|| "JKS 字符串被截断".to_string())?;
                let third = *bytes
                    .get(index + 2)
                    .ok_or_else(|| "JKS 字符串被截断".to_string())?;
                if second & 0xc0 != 0x80 || third & 0xc0 != 0x80 {
                    return Err("JKS 字符串包含无效 modified UTF-8".to_string());
                }
                units.push(
                    (u16::from(first & 0x0f) << 12)
                        | (u16::from(second & 0x3f) << 6)
                        | u16::from(third & 0x3f),
                );
                index += 3;
            }
            0xf0..=0xf7 => {
                // 兼容非 Java 写入的标准 UTF-8 四字节序列（如旧 jks crate 产物）。
                let second = *bytes
                    .get(index + 1)
                    .ok_or_else(|| "JKS 字符串被截断".to_string())?;
                let third = *bytes
                    .get(index + 2)
                    .ok_or_else(|| "JKS 字符串被截断".to_string())?;
                let fourth = *bytes
                    .get(index + 3)
                    .ok_or_else(|| "JKS 字符串被截断".to_string())?;
                if second & 0xc0 != 0x80 || third & 0xc0 != 0x80 || fourth & 0xc0 != 0x80 {
                    return Err("JKS 字符串包含无效 UTF-8".to_string());
                }
                let code_point = (u32::from(first & 0x07) << 18)
                    | (u32::from(second & 0x3f) << 12)
                    | (u32::from(third & 0x3f) << 6)
                    | u32::from(fourth & 0x3f);
                let character = char::from_u32(code_point)
                    .ok_or_else(|| "JKS 字符串包含无效 Unicode".to_string())?;
                let mut buffer = [0u16; 2];
                units.extend_from_slice(character.encode_utf16(&mut buffer));
                index += 4;
            }
            _ => return Err("JKS 字符串包含无效 modified UTF-8".to_string()),
        }
    }
    String::from_utf16(&units).map_err(|_| "JKS 字符串包含不成对的 UTF-16 代理项".to_string())
}

fn write_jks_utf(output: &mut Vec<u8>, value: &str) -> Result<()> {
    let encoded = encode_modified_utf8(value);
    let length = u16::try_from(encoded.len()).map_err(|_| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("写入 JKS 字符串过长：{} 字节", encoded.len()),
        )
    })?;
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(&encoded);
    Ok(())
}

fn write_jks_bytes(output: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let length = u32::try_from(bytes.len()).map_err(|_| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("写入 JKS 字段过长：{} 字节", bytes.len()),
        )
    })?;
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(bytes);
    Ok(())
}

struct JksReader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> JksReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(length)
            .ok_or_else(|| format_error(Some("JKS 长度溢出")))?;
        if end > self.data.len() {
            return Err(format_error(Some("JKS 文件被截断")));
        }
        let bytes = &self.data[self.position..end];
        self.position = end;
        Ok(bytes)
    }

    fn read_u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_u64(&mut self) -> Result<u64> {
        let bytes = self.take(8)?;
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        Ok(u64::from_be_bytes(raw))
    }

    fn read_utf(&mut self) -> Result<String> {
        let length = {
            let bytes = self.take(2)?;
            usize::from(u16::from_be_bytes([bytes[0], bytes[1]]))
        };
        let bytes = self.take(length)?;
        decode_modified_utf8(bytes).map_err(|detail| format_error(Some(detail.as_str())))
    }
}

#[derive(Debug)]
enum JksEntry {
    PrivateKey {
        alias: String,
        /// 保留 keytool 写入的创建时间；当前只读路径不消费，但读取时完整保留。
        #[allow(dead_code)]
        creation_time_ms: u64,
        encrypted_key: Vec<u8>,
        certificate_chain: Vec<Vec<u8>>,
    },
    TrustedCertificate {
        alias: String,
        /// 保留 keytool 写入的创建时间；当前只读路径不消费，但读取时完整保留。
        #[allow(dead_code)]
        creation_time_ms: u64,
        certificate: Vec<u8>,
    },
}

impl JksEntry {
    fn alias(&self) -> &str {
        match self {
            Self::PrivateKey { alias, .. } | Self::TrustedCertificate { alias, .. } => {
                alias.as_str()
            }
        }
    }

    fn leaf_certificate(&self) -> Option<&[u8]> {
        match self {
            Self::PrivateKey {
                certificate_chain, ..
            } => certificate_chain.first().map(Vec::as_slice),
            Self::TrustedCertificate { certificate, .. } => Some(certificate.as_slice()),
        }
    }
}

#[derive(Debug)]
struct LoadedJks {
    entries: Vec<JksEntry>,
}

impl LoadedJks {
    fn find(&self, requested: &str) -> Option<&JksEntry> {
        self.entries
            .iter()
            .find(|entry| entry.alias() == requested)
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|entry| aliases_equal(entry.alias(), requested))
            })
    }
}

fn aliases_equal(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right) || left.to_lowercase() == right.to_lowercase()
}

enum JksWriteEntry {
    PrivateKey {
        alias: String,
        creation_time_ms: u64,
        encrypted_key: Vec<u8>,
        certificate_chain: Vec<Vec<u8>>,
    },
    /// 受信任证书条目写入能力由测试与后续导入写回使用；新建证书只写私钥条目。
    #[allow(dead_code)]
    TrustedCertificate {
        alias: String,
        creation_time_ms: u64,
        certificate: Vec<u8>,
    },
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

fn load_jks(bytes: &[u8], store_password: &str) -> Result<LoadedJks> {
    let mut reader = JksReader::new(bytes);
    let magic = reader.read_u32()?;
    if magic != JKS_MAGIC {
        return Err(format_error(Some("JKS magic 不匹配")));
    }
    let version = reader.read_u32()?;
    if version != 1 && version != 2 {
        return Err(format_error(Some(
            format!("未知 JKS 版本 {version}").as_str(),
        )));
    }
    let count = reader.read_u32()?;
    if count > JKS_MAX_ENTRIES {
        return Err(format_error(Some(
            format!("JKS 条目数异常：{count}").as_str(),
        )));
    }
    let mut entries = Vec::new();
    for _ in 0..count {
        let tag = reader.read_u32()?;
        let alias = reader.read_utf()?;
        let creation_time_ms = reader.read_u64()?;
        match tag {
            1 => {
                let key_length = reader.read_u32()? as usize;
                let encrypted_key = reader.take(key_length)?.to_vec();
                let chain_length = reader.read_u32()? as usize;
                if chain_length > JKS_MAX_CHAIN_LENGTH {
                    return Err(format_error(Some(
                        format!("JKS 证书链长度异常：{chain_length}").as_str(),
                    )));
                }
                let mut certificate_chain = Vec::with_capacity(chain_length);
                for _ in 0..chain_length {
                    if version == 2 {
                        let _certificate_type = reader.read_utf()?;
                    }
                    let certificate_length = reader.read_u32()? as usize;
                    certificate_chain.push(reader.take(certificate_length)?.to_vec());
                }
                entries.push(JksEntry::PrivateKey {
                    alias,
                    creation_time_ms,
                    encrypted_key,
                    certificate_chain,
                });
            }
            2 => {
                if version == 2 {
                    let _certificate_type = reader.read_utf()?;
                }
                let certificate_length = reader.read_u32()? as usize;
                let certificate = reader.take(certificate_length)?.to_vec();
                entries.push(JksEntry::TrustedCertificate {
                    alias,
                    creation_time_ms,
                    certificate,
                });
            }
            other => {
                return Err(format_error(Some(
                    format!("未知 JKS 条目类型 {other}").as_str(),
                )));
            }
        }
    }
    let digest_offset = reader.position;
    if bytes.len() != digest_offset + 20 {
        return Err(format_error(Some("JKS 文件长度与条目结构不一致")));
    }
    let mut hasher = Sha1::new();
    hasher.update(jks_password_bytes(store_password.as_bytes()));
    hasher.update(JKS_WHITENER);
    hasher.update(&bytes[..digest_offset]);
    let computed = hasher.finalize();
    if computed.as_slice() != &bytes[digest_offset..] {
        return Err(password_error());
    }
    Ok(LoadedJks { entries })
}

fn encode_jks(entries: Vec<JksWriteEntry>, store_password: &str) -> Result<Vec<u8>> {
    let count = u32::try_from(entries.len())
        .map_err(|_| keytool_error(FailureCode::ToolProcessFailed, "写入 JKS 条目数量过多"))?;
    let mut body = Vec::new();
    body.extend_from_slice(&JKS_MAGIC.to_be_bytes());
    body.extend_from_slice(&2u32.to_be_bytes());
    body.extend_from_slice(&count.to_be_bytes());
    for entry in entries {
        match entry {
            JksWriteEntry::PrivateKey {
                alias,
                creation_time_ms,
                encrypted_key,
                certificate_chain,
            } => {
                body.extend_from_slice(&1u32.to_be_bytes());
                write_jks_utf(&mut body, &alias)?;
                body.extend_from_slice(&creation_time_ms.to_be_bytes());
                write_jks_bytes(&mut body, &encrypted_key)?;
                let chain_length = u32::try_from(certificate_chain.len()).map_err(|_| {
                    keytool_error(FailureCode::ToolProcessFailed, "写入 JKS 证书链过长")
                })?;
                body.extend_from_slice(&chain_length.to_be_bytes());
                for certificate in &certificate_chain {
                    write_jks_utf(&mut body, "X.509")?;
                    write_jks_bytes(&mut body, certificate)?;
                }
            }
            JksWriteEntry::TrustedCertificate {
                alias,
                creation_time_ms,
                certificate,
            } => {
                body.extend_from_slice(&2u32.to_be_bytes());
                write_jks_utf(&mut body, &alias)?;
                body.extend_from_slice(&creation_time_ms.to_be_bytes());
                write_jks_utf(&mut body, "X.509")?;
                write_jks_bytes(&mut body, &certificate)?;
            }
        }
    }
    let mut hasher = Sha1::new();
    hasher.update(jks_password_bytes(store_password.as_bytes()));
    hasher.update(JKS_WHITENER);
    hasher.update(&body);
    let digest = hasher.finalize();
    body.extend_from_slice(digest.as_slice());
    Ok(body)
}

// ---------------------------------------------------------------------------------------------
// PKCS12：使用 p12-keystore，错误映射为有限分类
// ---------------------------------------------------------------------------------------------

fn pkcs12_load_error(error: p12_keystore::error::Error) -> anyhow::Error {
    match error {
        p12_keystore::error::Error::MacError(_) | p12_keystore::error::Error::UnpadError => {
            password_error()
        }
        other => {
            let detail = other.to_string();
            format_error(Some(detail.as_str()))
        }
    }
}

fn load_pkcs12(bytes: &[u8], store_password: &str) -> Result<p12_keystore::KeyStore> {
    p12_keystore::KeyStore::from_pkcs12(
        bytes,
        store_password,
        p12_keystore::Pkcs12ImportPolicy::Strict,
    )
    .map_err(pkcs12_load_error)
}

fn pkcs12_find_entry<'a>(
    store: &'a p12_keystore::KeyStore,
    requested: &str,
) -> Option<(&'a String, &'a p12_keystore::KeyStoreEntry)> {
    store
        .entries()
        .find(|(alias, _)| alias.as_str() == requested)
        .or_else(|| {
            store
                .entries()
                .find(|(alias, _)| aliases_equal(alias.as_str(), requested))
        })
}

fn pkcs12_leaf_certificate(entry: &p12_keystore::KeyStoreEntry) -> Option<&[u8]> {
    match entry {
        p12_keystore::KeyStoreEntry::PrivateKeyChain(chain) => chain
            .certs()
            .first()
            .map(|certificate| certificate.as_der()),
        p12_keystore::KeyStoreEntry::Certificate(certificate) => Some(certificate.as_der()),
        p12_keystore::KeyStoreEntry::Secret(_) => None,
    }
}

fn encode_pkcs12(
    alias: &str,
    private_key_der: &[u8],
    certificate_der: &[u8],
    store_password: &str,
) -> Result<Vec<u8>> {
    let key = p12_keystore::PrivateKey::from_der(private_key_der).map_err(|error| {
        keytool_error(
            FailureCode::KeystoreFormatInvalid,
            format!("写入 PKCS12 失败：私钥不是有效的 PKCS#8 DER（{error}）"),
        )
    })?;
    let certificate = p12_keystore::Certificate::from_der(certificate_der).map_err(|error| {
        keytool_error(
            FailureCode::KeystoreFormatInvalid,
            format!("写入 PKCS12 失败：证书不是有效的 X.509 DER（{error}）"),
        )
    })?;
    let chain = p12_keystore::PrivateKeyChain::new(alias.to_string(), key, vec![certificate]);
    let mut store = p12_keystore::KeyStore::new();
    store.add_entry(alias, p12_keystore::KeyStoreEntry::PrivateKeyChain(chain));
    store.writer(store_password).write().map_err(|error| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("写入 PKCS12 证书失败：{error}"),
        )
    })
}

// ---------------------------------------------------------------------------------------------
// 统一加载与公开操作
// ---------------------------------------------------------------------------------------------

enum LoadedKeystore {
    Jks(LoadedJks),
    Pkcs12(p12_keystore::KeyStore),
}

fn load_keystore(path: &Path, store_password: &str) -> Result<LoadedKeystore> {
    let bytes = read_keystore_bytes(path)?;
    match detect_store_format(&bytes)? {
        StoreFormat::Jks => Ok(LoadedKeystore::Jks(load_jks(&bytes, store_password)?)),
        StoreFormat::Pkcs12 => Ok(LoadedKeystore::Pkcs12(load_pkcs12(&bytes, store_password)?)),
    }
}

/// 列出全部条目 alias（私钥、受信任证书与密钥条目，与 `keytool -list` 语义一致）。
pub(crate) fn query_aliases(
    path: &Path,
    password: &str,
    _kind: Option<&str>,
) -> Result<Vec<String>> {
    let aliases = match load_keystore(path, password)? {
        LoadedKeystore::Jks(store) => store
            .entries
            .iter()
            .map(|entry| entry.alias().to_string())
            .collect::<Vec<_>>(),
        LoadedKeystore::Pkcs12(store) => store
            .entries()
            .map(|(alias, _)| alias.to_string())
            .collect::<Vec<_>>(),
    };
    if aliases.is_empty() {
        return Err(keytool_error(
            FailureCode::KeyAliasNotFound,
            "未在 keystore 中找到任何 alias",
        ));
    }
    Ok(aliases)
}

/// 读取指定 alias 叶子证书的 SHA-256 大写十六进制；alias 大小写不敏感。
pub(crate) fn extract_fingerprint(
    path: &Path,
    alias: &str,
    password: &str,
    _kind: Option<&str>,
) -> Result<String> {
    match load_keystore(path, password)? {
        LoadedKeystore::Jks(store) => {
            let entry = store.find(alias).ok_or_else(alias_not_found_error)?;
            let certificate = entry
                .leaf_certificate()
                .ok_or_else(missing_certificate_error)?;
            Ok(certificate_sha256_hex(certificate))
        }
        LoadedKeystore::Pkcs12(store) => {
            let (_, entry) = pkcs12_find_entry(&store, alias).ok_or_else(alias_not_found_error)?;
            let certificate =
                pkcs12_leaf_certificate(entry).ok_or_else(missing_certificate_error)?;
            Ok(certificate_sha256_hex(certificate))
        }
    }
}

/// 读取签名所需私钥与证书链（leaf first）。
///
/// JKS 使用 key password；空白字符串回退 store password。PKCS12 仅使用 store password，
/// 忽略单独传入的 key password。
pub(crate) fn read_signing_material(
    path: &Path,
    alias: &str,
    store_password: &str,
    key_password: &str,
    _kind: Option<&str>,
) -> Result<(SigningKey, Vec<Vec<u8>>)> {
    match load_keystore(path, store_password)? {
        LoadedKeystore::Jks(store) => {
            let entry = store.find(alias).ok_or_else(alias_not_found_error)?;
            match entry {
                JksEntry::PrivateKey {
                    encrypted_key,
                    certificate_chain,
                    ..
                } => {
                    if certificate_chain.is_empty() {
                        return Err(keytool_error(
                            FailureCode::KeystoreFormatInvalid,
                            "所选 Alias 的证书链为空，无法用于签名",
                        ));
                    }
                    let effective_key_password = if key_password.trim().is_empty() {
                        store_password
                    } else {
                        key_password
                    };
                    let private_key_der = jks::keyprotector::decrypt(
                        encrypted_key,
                        effective_key_password.as_bytes(),
                        jks_password_bytes,
                    )
                    .map_err(jks_key_decrypt_error)?;
                    let signing_key = parse_signing_key(&private_key_der)?;
                    Ok((signing_key, certificate_chain.clone()))
                }
                JksEntry::TrustedCertificate { .. } => Err(not_private_key_error()),
            }
        }
        LoadedKeystore::Pkcs12(store) => {
            let (_, entry) = pkcs12_find_entry(&store, alias).ok_or_else(alias_not_found_error)?;
            match entry {
                p12_keystore::KeyStoreEntry::PrivateKeyChain(chain) => {
                    let certificates: Vec<Vec<u8>> = chain
                        .certs()
                        .iter()
                        .map(|certificate| certificate.as_der().to_vec())
                        .collect();
                    if certificates.is_empty() {
                        return Err(keytool_error(
                            FailureCode::KeystoreFormatInvalid,
                            "所选 Alias 的证书链为空，无法用于签名",
                        ));
                    }
                    let signing_key = parse_signing_key(chain.key().as_der())?;
                    Ok((signing_key, certificates))
                }
                p12_keystore::KeyStoreEntry::Certificate(_)
                | p12_keystore::KeyStoreEntry::Secret(_) => Err(not_private_key_error()),
            }
        }
    }
}

fn jks_key_decrypt_error(error: jks::KeyStoreError) -> anyhow::Error {
    match error {
        jks::KeyStoreError::InvalidDigest => key_password_error(),
        other => {
            let detail = format!("JKS 私钥解密失败：{other}");
            format_error(Some(detail.as_str()))
        }
    }
}

fn jks_key_encrypt_error(error: jks::KeyStoreError) -> anyhow::Error {
    keytool_error(
        FailureCode::ToolProcessFailed,
        format!("写入 JKS 证书失败：加密私钥失败（{error}）"),
    )
}

fn parse_signing_key(der: &[u8]) -> Result<SigningKey> {
    if let Ok(key) = rsa::RsaPrivateKey::from_pkcs8_der(der) {
        return Ok(SigningKey::Rsa(Box::new(key)));
    }
    if let Ok(key) = p256::ecdsa::SigningKey::from_pkcs8_der(der) {
        return Ok(SigningKey::EcP256(Box::new(key)));
    }
    if let Ok(key) = p384::ecdsa::SigningKey::from_pkcs8_der(der) {
        return Ok(SigningKey::EcP384(Box::new(key)));
    }
    Err(keytool_error(
        FailureCode::ToolProcessFailed,
        "不支持的私钥算法或私钥数据损坏：原生签名目前支持 RSA、EC P-256 与 EC P-384",
    ))
}

// ---------------------------------------------------------------------------------------------
// 新建证书
// ---------------------------------------------------------------------------------------------

fn parse_generation_kind(kind: &str) -> Result<StoreFormat> {
    match kind.trim().to_ascii_uppercase().as_str() {
        "JKS" => Ok(StoreFormat::Jks),
        "PKCS12" | "P12" => Ok(StoreFormat::Pkcs12),
        _ => Err(keytool_error(
            FailureCode::KeystoreFormatInvalid,
            "不支持的 Keystore 类型；原生新建仅支持 JKS 或 PKCS12",
        )),
    }
}

fn validate_generation_options(
    options: &CreateKeystoreOptions<'_>,
    format: StoreFormat,
) -> Result<String> {
    for value in [
        options.alias,
        options.dname,
        options.keystore_password,
        options.key_password,
    ] {
        if value.contains('\0') {
            return Err(invalid_option_error("证书参数包含非法空字符"));
        }
    }
    let actual_alias = options.alias.to_lowercase();
    if options.alias.trim().is_empty() || actual_alias.trim().is_empty() {
        return Err(invalid_option_error("证书 Alias 不能为空"));
    }
    if options.alias.len() > MAX_ALIAS_LEN || actual_alias.len() > MAX_ALIAS_LEN {
        return Err(invalid_option_error("证书 Alias 过长"));
    }
    if options.keystore_password.trim().chars().count() < MIN_PASSWORD_CHARS {
        return Err(password_requirement_error());
    }
    if !options.key_password.trim().is_empty()
        && options.key_password.trim().chars().count() < MIN_PASSWORD_CHARS
    {
        return Err(password_requirement_error());
    }
    if format == StoreFormat::Pkcs12 && !options.keystore_password.is_ascii() {
        return Err(keytool_error(
            FailureCode::KeystorePasswordInvalid,
            "PKCS12 密码仅支持 ASCII 字符，请改用 ASCII 密码或选择 JKS",
        ));
    }
    if format == StoreFormat::Pkcs12
        && actual_alias
            .chars()
            .any(|character| character as u32 >= 0xffff)
    {
        return Err(invalid_option_error(
            "PKCS12 别名包含表情等补充平面字符，当前不支持；请改用 JKS 或使用 BMP 字符",
        ));
    }
    if options.validity_days == 0 {
        return Err(invalid_option_error("有效期必须大于 0 天"));
    }
    if !matches!(options.key_size, 2048 | 4096) {
        return Err(invalid_option_error("密钥位数建议使用 2048 或 4096"));
    }
    if options.dname.trim().is_empty() {
        return Err(invalid_option_error("请输入证书主题信息"));
    }
    Ok(actual_alias)
}

fn ensure_target_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(keytool_error(
            FailureCode::ToolProcessFailed,
            "暂存证书目标已存在，未覆盖原件",
        )),
        Err(error) => Err(keytool_error(
            Diagnostic::from_io(&error).code,
            format!("无法检查证书目标：{error}"),
        )),
    }
}

fn write_target_error(error: &std::io::Error) -> anyhow::Error {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => keytool_error(
            FailureCode::ToolProcessFailed,
            "暂存证书目标已存在，未覆盖原件",
        ),
        std::io::ErrorKind::NotFound => {
            keytool_error(FailureCode::FileNotFound, "证书保存目录不存在或不可访问")
        }
        std::io::ErrorKind::PermissionDenied => keytool_error(
            FailureCode::PermissionDenied,
            "没有权限写入证书文件，请检查应用数据目录权限",
        ),
        _ => keytool_error(
            Diagnostic::from_io(error).code,
            format!("写入证书文件失败：{error}"),
        ),
    }
}

fn write_new_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut open_options = fs::OpenOptions::new();
    open_options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_options.mode(0o600);
    }
    let mut file = open_options
        .open(path)
        .map_err(|error| write_target_error(&error))?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if let Err(error) = result {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(keytool_error(
            Diagnostic::from_io(&error).code,
            format!("写入证书文件失败，已清理未完成的文件：{error}"),
        ));
    }
    Ok(())
}

pub(crate) fn generate_keystore(path: &Path, options: &CreateKeystoreOptions<'_>) -> Result<()> {
    let format = parse_generation_kind(options.kind)?;
    let actual_alias = validate_generation_options(options, format)?;
    let distinguished_name = parse_dname(options.dname)?;
    ensure_target_absent(path)?;
    let (private_key_der, certificate_der) =
        generate_rsa_material(options.key_size, options.validity_days, distinguished_name)?;
    let encoded = match format {
        StoreFormat::Jks => {
            let effective_key_password = if options.key_password.trim().is_empty() {
                options.keystore_password
            } else {
                options.key_password
            };
            let mut rng = jks::common::SystemRandom;
            let encrypted_key = jks::keyprotector::encrypt(
                &mut rng,
                &private_key_der,
                effective_key_password.as_bytes(),
                jks_password_bytes,
            )
            .map_err(jks_key_encrypt_error)?;
            let entry = JksWriteEntry::PrivateKey {
                alias: actual_alias,
                creation_time_ms: current_time_ms(),
                encrypted_key,
                certificate_chain: vec![certificate_der],
            };
            encode_jks(vec![entry], options.keystore_password)?
        }
        StoreFormat::Pkcs12 => encode_pkcs12(
            &actual_alias,
            &private_key_der,
            &certificate_der,
            options.keystore_password,
        )?,
    };
    write_new_private_file(path, &encoded)
}

fn generate_rsa_material(
    key_size: u32,
    validity_days: u32,
    distinguished_name: DistinguishedName,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut rng = OsRng;
    let private_key = rsa::RsaPrivateKey::new(&mut rng, key_size as usize).map_err(|error| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("生成 RSA 私钥失败：{error}"),
        )
    })?;
    let pkcs8 = private_key.to_pkcs8_der().map_err(|error| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("编码 RSA 私钥失败：{error}"),
        )
    })?;
    let private_key_der = pkcs8.as_bytes().to_vec();
    let key_pair = RcgenKeyPair::try_from(private_key_der.as_slice()).map_err(|error| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("加载生成的 RSA 私钥失败：{error}"),
        )
    })?;
    let now = OffsetDateTime::now_utc();
    let not_after = now
        .checked_add(TimeDuration::days(i64::from(validity_days)))
        .ok_or_else(|| keytool_error(FailureCode::Unknown, "有效期超出支持范围"))?;
    let mut serial = [0u8; 16];
    rng.fill_bytes(&mut serial);
    serial[0] &= 0x7f;
    serial[0] |= 0x01;
    let mut params = CertificateParams::default();
    params.distinguished_name = distinguished_name;
    params.not_before = now;
    params.not_after = not_after;
    params.serial_number = Some(SerialNumber::from_slice(&serial));
    params.is_ca = IsCa::ExplicitNoCa;
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    let certificate = params.self_signed(&key_pair).map_err(|error| {
        keytool_error(
            FailureCode::ToolProcessFailed,
            format!("生成自签证书失败：{error}"),
        )
    })?;
    Ok((private_key_der, certificate.der().to_vec()))
}

// ---------------------------------------------------------------------------------------------
// 主题（dname）解析
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DnValueKind {
    Text,
    Email,
    Domain,
}

struct DnAttributeSpec {
    key: &'static str,
    oid: &'static [u64],
    standard: Option<DnType>,
    kind: DnValueKind,
}

fn dn_attribute_spec(name: &str) -> Option<DnAttributeSpec> {
    let normalized = name.trim().to_ascii_uppercase();
    let (key, oid, standard, kind): (&'static str, &'static [u64], Option<DnType>, DnValueKind) =
        match normalized.as_str() {
            "CN" => (
                "CN",
                &[2, 5, 4, 3],
                Some(DnType::CommonName),
                DnValueKind::Text,
            ),
            "OU" => (
                "OU",
                &[2, 5, 4, 11],
                Some(DnType::OrganizationalUnitName),
                DnValueKind::Text,
            ),
            "O" => (
                "O",
                &[2, 5, 4, 10],
                Some(DnType::OrganizationName),
                DnValueKind::Text,
            ),
            "L" => (
                "L",
                &[2, 5, 4, 7],
                Some(DnType::LocalityName),
                DnValueKind::Text,
            ),
            "ST" | "S" => (
                "ST",
                &[2, 5, 4, 8],
                Some(DnType::StateOrProvinceName),
                DnValueKind::Text,
            ),
            "C" => (
                "C",
                &[2, 5, 4, 6],
                Some(DnType::CountryName),
                DnValueKind::Text,
            ),
            "UID" => (
                "UID",
                &[0, 9, 2342, 19200300, 100, 1, 1],
                None,
                DnValueKind::Text,
            ),
            "DC" => (
                "DC",
                &[0, 9, 2342, 19200300, 100, 1, 25],
                None,
                DnValueKind::Domain,
            ),
            "E" | "EMAIL" | "EMAILADDRESS" => (
                "EMAILADDRESS",
                &[1, 2, 840, 113549, 1, 9, 1],
                None,
                DnValueKind::Email,
            ),
            _ => return None,
        };
    Some(DnAttributeSpec {
        key,
        oid,
        standard,
        kind,
    })
}

fn split_dname_attribute(segment: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    for (index, character) in segment.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '=' => return Some((&segment[..index], &segment[index + 1..])),
            _ => {}
        }
    }
    None
}

fn parse_dname_value(raw: &str) -> Option<String> {
    let raw_characters: Vec<char> = raw.chars().collect();
    let mut characters: Vec<(char, bool)> = Vec::with_capacity(raw_characters.len());
    let mut index = 0usize;
    while index < raw_characters.len() {
        let character = raw_characters[index];
        index += 1;
        if character == '\\' {
            let escaped = *raw_characters.get(index)?;
            index += 1;
            characters.push((escaped, true));
        } else {
            characters.push((character, false));
        }
    }
    let start = characters
        .iter()
        .position(|(character, escaped)| *escaped || !character.is_whitespace())
        .unwrap_or(characters.len());
    let end = characters
        .iter()
        .rposition(|(character, escaped)| *escaped || !character.is_whitespace())
        .map_or(start, |index| index + 1);
    Some(
        characters[start..end]
            .iter()
            .map(|(character, _)| *character)
            .collect(),
    )
}

fn dn_value_for(kind: DnValueKind, value: &str) -> Result<DnValue> {
    match kind {
        DnValueKind::Email => {
            let email = Ia5String::try_from(value)
                .map_err(|_| dname_error("证书主题信息格式不正确：EMAIL 值必须是 ASCII 字符"))?;
            Ok(DnValue::Ia5String(email))
        }
        DnValueKind::Domain => {
            let domain = Ia5String::try_from(value)
                .map_err(|_| dname_error("证书主题信息格式不正确：DC 值必须是 ASCII 字符"))?;
            Ok(DnValue::Ia5String(domain))
        }
        DnValueKind::Text => match PrintableString::try_from(value) {
            Ok(printable) => Ok(DnValue::PrintableString(printable)),
            Err(_) => Ok(DnValue::Utf8String(value.to_string())),
        },
    }
}

fn parse_dname(input: &str) -> Result<DistinguishedName> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(invalid_option_error("请输入证书主题信息"));
    }
    let mut segments = Vec::new();
    let mut current = String::new();
    let trimmed_characters: Vec<char> = trimmed.chars().collect();
    let mut index = 0usize;
    while index < trimmed_characters.len() {
        let character = trimmed_characters[index];
        index += 1;
        match character {
            '\\' => {
                current.push('\\');
                let Some(escaped) = trimmed_characters.get(index).copied() else {
                    return Err(dname_error("证书主题信息格式不正确：转义符后缺少字符"));
                };
                index += 1;
                current.push(escaped);
            }
            ',' => segments.push(std::mem::take(&mut current)),
            _ => current.push(character),
        }
    }
    segments.push(current);
    if segments.len() > MAX_DNAME_ATTRIBUTES {
        return Err(dname_error(format!(
            "证书主题信息格式不正确：主题字段过多（最多 {MAX_DNAME_ATTRIBUTES} 个）"
        )));
    }
    let mut distinguished_name = DistinguishedName::new();
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for segment in segments {
        if segment.trim().is_empty() {
            return Err(dname_error("证书主题信息格式不正确：存在空的主题字段"));
        }
        let (raw_name, raw_value) = split_dname_attribute(&segment).ok_or_else(|| {
            dname_error("证书主题信息格式不正确：缺少 '='（应类似 CN=名称,O=组织,C=CN）")
        })?;
        let name = raw_name.trim();
        if name.is_empty() {
            return Err(dname_error("证书主题信息格式不正确：字段名为空"));
        }
        let spec = dn_attribute_spec(name).ok_or_else(|| {
            dname_error(format!(
                "证书主题信息格式不正确：不支持的字段 {name}（支持 CN、OU、O、L、ST、C 等）"
            ))
        })?;
        let value = parse_dname_value(raw_value).ok_or_else(|| {
            dname_error(format!(
                "证书主题信息格式不正确：字段 {} 的转义序列不完整",
                spec.key
            ))
        })?;
        if value.is_empty() {
            return Err(dname_error(format!(
                "证书主题信息格式不正确：字段 {} 的值不能为空",
                spec.key
            )));
        }
        if value.len() > MAX_DNAME_VALUE_LEN {
            return Err(dname_error(format!(
                "证书主题信息格式不正确：字段 {} 的值过长",
                spec.key
            )));
        }
        let occurrence = counts.entry(spec.key).or_insert(0);
        let dn_type = match *occurrence {
            0 => spec
                .standard
                .clone()
                .unwrap_or_else(|| DnType::CustomDnType(spec.oid.to_vec())),
            1 if spec.standard.is_some() => DnType::CustomDnType(spec.oid.to_vec()),
            1 => {
                return Err(dname_error(format!(
                    "证书主题信息格式不正确：字段 {} 不能重复出现",
                    spec.key
                )));
            }
            _ => {
                return Err(dname_error(format!(
                    "证书主题信息格式不正确：字段 {} 重复次数过多（最多两次）",
                    spec.key
                )));
            }
        };
        *occurrence += 1;
        distinguished_name.push(dn_type, dn_value_for(spec.kind, &value)?);
    }
    Ok(distinguished_name)
}

// ---------------------------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::{Diagnostic, FailureCode};
    use std::sync::OnceLock;

    fn shared_material() -> &'static (Vec<u8>, Vec<u8>) {
        static MATERIAL: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
        MATERIAL.get_or_init(|| {
            let dname = parse_dname("CN=信任测试,O=测试组织,C=CN").unwrap();
            generate_rsa_material(2048, 7, dname).unwrap()
        })
    }

    fn test_options<'a>(
        kind: &'a str,
        alias: &'a str,
        store_password: &'a str,
        key_password: &'a str,
        dname: &'a str,
    ) -> CreateKeystoreOptions<'a> {
        CreateKeystoreOptions {
            kind,
            alias,
            keystore_password: store_password,
            key_password,
            dname,
            validity_days: 7,
            key_size: 2048,
        }
    }

    fn diagnostic_code(error: &anyhow::Error) -> FailureCode {
        Diagnostic::from_error(error).code
    }

    #[test]
    fn 生成并读取_jks_中文密码与表情别名() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("中文🔒证书.jks");
        let options = test_options(
            "JKS",
            "中文🔒ReleasePOS",
            "中文仓库密码123",
            "独立密钥口令456",
            "CN=中文\\, 应用😀,OU=研发,O=测试组织,L=北京,ST=北京,C=CN",
        );
        generate_keystore(&path, &options).unwrap();
        assert!(path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        assert_eq!(
            query_aliases(&path, "中文仓库密码123", Some("JKS")).unwrap(),
            vec!["中文🔒releasepos".to_string()]
        );
        let expected =
            extract_fingerprint(&path, "中文🔒ReleasePOS", "中文仓库密码123", Some("JKS")).unwrap();
        assert_eq!(expected.len(), 64);
        assert!(expected
            .chars()
            .all(|character| character.is_ascii_digit() || ('A'..='F').contains(&character)));
        assert_eq!(
            extract_fingerprint(&path, "中文🔒releasepos", "中文仓库密码123", None).unwrap(),
            expected
        );

        let (signing_key, chain) = read_signing_material(
            &path,
            "中文🔒ReleasePOS",
            "中文仓库密码123",
            "独立密钥口令456",
            Some("JKS"),
        )
        .unwrap();
        assert!(matches!(signing_key, SigningKey::Rsa(_)));
        assert_eq!(chain.len(), 1);
        assert_eq!(certificate_sha256_hex(&chain[0]), expected);

        // 非空但错误的 key 密码必须分类为 KeystorePasswordInvalid，且不泄露任何密码。
        let error = read_signing_material(
            &path,
            "中文🔒releasepos",
            "中文仓库密码123",
            "wrong-key-password",
            Some("JKS"),
        )
        .unwrap_err();
        assert_eq!(
            diagnostic_code(&error),
            FailureCode::KeystorePasswordInvalid
        );
        let rendered = format!("{error:#}");
        assert!(!rendered.contains("中文仓库密码123"));
        assert!(!rendered.contains("独立密钥口令456"));
        assert!(!rendered.contains("wrong-key-password"));

        // 空 key 密码回退 store 密码；本夹具 key 密码独立，因此应失败为 Key 密码错误。
        let error = read_signing_material(
            &path,
            "中文🔒releasepos",
            "中文仓库密码123",
            "",
            Some("JKS"),
        )
        .unwrap_err();
        assert_eq!(
            diagnostic_code(&error),
            FailureCode::KeystorePasswordInvalid
        );

        // 错误 store 密码：摘要校验失败，不得泄露密码。
        let error = query_aliases(&path, "错误仓库密码123", Some("JKS")).unwrap_err();
        assert_eq!(
            diagnostic_code(&error),
            FailureCode::KeystorePasswordInvalid
        );
        assert!(!format!("{error:#}").contains("错误仓库密码123"));

        // 不存在的 alias。
        let error = extract_fingerprint(&path, "missing-alias", "中文仓库密码123", Some("JKS"))
            .unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::KeyAliasNotFound);
    }

    #[test]
    fn 生成并读取_pkcs12_单密码与_bmp_别名() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("release.p12");
        let options = test_options(
            "PKCS12",
            "中文ReleasePOS",
            "ascii-store-pass",
            "ignored-key-password",
            "CN=中文测试,O=Mocika,C=CN",
        );
        generate_keystore(&path, &options).unwrap();
        assert_eq!(
            query_aliases(&path, "ascii-store-pass", Some("PKCS12")).unwrap(),
            vec!["中文releasepos".to_string()]
        );
        let expected =
            extract_fingerprint(&path, "中文ReleasePOS", "ascii-store-pass", Some("PKCS12"))
                .unwrap();
        // PKCS12 忽略单独 key 密码，只使用 store 密码。
        let (signing_key, chain) = read_signing_material(
            &path,
            "中文releasepos",
            "ascii-store-pass",
            "different-key-password",
            Some("PKCS12"),
        )
        .unwrap();
        assert!(matches!(signing_key, SigningKey::Rsa(_)));
        assert_eq!(chain.len(), 1);
        assert_eq!(certificate_sha256_hex(&chain[0]), expected);

        let error = query_aliases(&path, "wrong-password", Some("PKCS12")).unwrap_err();
        assert_eq!(
            diagnostic_code(&error),
            FailureCode::KeystorePasswordInvalid
        );
        assert!(!format!("{error:#}").contains("wrong-password"));
        let error = extract_fingerprint(&path, "missing-alias", "ascii-store-pass", Some("PKCS12"))
            .unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::KeyAliasNotFound);
    }

    #[test]
    fn 读取多条目_jks_并保留受信任证书与创建时间() {
        let (private_key_der, certificate_der) = shared_material();
        let mut rng = jks::common::SystemRandom;
        let encrypted_key = jks::keyprotector::encrypt(
            &mut rng,
            private_key_der,
            b"shared-store-pass",
            jks_password_bytes,
        )
        .unwrap();
        let entries = vec![
            JksWriteEntry::PrivateKey {
                alias: "私钥条目".to_string(),
                creation_time_ms: 11,
                encrypted_key,
                certificate_chain: vec![certificate_der.to_vec()],
            },
            JksWriteEntry::TrustedCertificate {
                alias: "受信任证书".to_string(),
                creation_time_ms: 22,
                certificate: certificate_der.to_vec(),
            },
            JksWriteEntry::TrustedCertificate {
                alias: "emoji🔒trusted".to_string(),
                creation_time_ms: 33,
                certificate: certificate_der.to_vec(),
            },
        ];
        let bytes = encode_jks(entries, "shared-store-pass").unwrap();
        let loaded = load_jks(&bytes, "shared-store-pass").unwrap();
        assert_eq!(loaded.entries.len(), 3);
        match &loaded.entries[0] {
            JksEntry::PrivateKey {
                alias,
                creation_time_ms,
                certificate_chain,
                ..
            } => {
                assert_eq!(alias.as_str(), "私钥条目");
                assert_eq!(*creation_time_ms, 11);
                assert_eq!(certificate_chain.len(), 1);
                assert_eq!(certificate_chain[0].as_slice(), certificate_der.as_slice());
            }
            JksEntry::TrustedCertificate { .. } => panic!("第一个条目应为私钥条目"),
        }
        match &loaded.entries[2] {
            JksEntry::TrustedCertificate {
                alias,
                creation_time_ms,
                certificate,
            } => {
                assert_eq!(alias.as_str(), "emoji🔒trusted");
                assert_eq!(*creation_time_ms, 33);
                assert_eq!(certificate.as_slice(), certificate_der.as_slice());
            }
            JksEntry::PrivateKey { .. } => panic!("第三个条目应为受信任证书条目"),
        }

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("multi.jks");
        write_new_private_file(&path, &bytes).unwrap();
        assert_eq!(
            query_aliases(&path, "shared-store-pass", None).unwrap(),
            vec![
                "私钥条目".to_string(),
                "受信任证书".to_string(),
                "emoji🔒trusted".to_string()
            ]
        );
        let expected = certificate_sha256_hex(certificate_der);
        assert_eq!(
            extract_fingerprint(&path, "受信任证书", "shared-store-pass", None).unwrap(),
            expected
        );
        assert_eq!(
            extract_fingerprint(&path, "EMOJI🔒TRUSTED", "shared-store-pass", None).unwrap(),
            expected
        );
        let (signing_key, chain) =
            read_signing_material(&path, "私钥条目", "shared-store-pass", "", None).unwrap();
        assert!(matches!(signing_key, SigningKey::Rsa(_)));
        assert_eq!(chain, vec![certificate_der.to_vec()]);
        let error =
            read_signing_material(&path, "受信任证书", "shared-store-pass", "", None).unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::ToolProcessFailed);
    }

    #[test]
    fn 读取_pkcs12_受信任证书指纹() {
        let (_, certificate_der) = shared_material();
        let certificate = p12_keystore::Certificate::from_der(certificate_der).unwrap();
        let mut store = p12_keystore::KeyStore::new();
        store.add_entry(
            "trusted-cert",
            p12_keystore::KeyStoreEntry::Certificate(certificate),
        );
        let bytes = store
            .writer("trusted-store-pass")
            .write()
            .expect("写入 PKCS12 信任库");
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("trusted.p12");
        write_new_private_file(&path, &bytes).unwrap();
        assert_eq!(
            query_aliases(&path, "trusted-store-pass", Some("PKCS12")).unwrap(),
            vec!["trusted-cert".to_string()]
        );
        let expected = certificate_sha256_hex(certificate_der);
        assert_eq!(
            extract_fingerprint(&path, "TRUSTED-CERT", "trusted-store-pass", None).unwrap(),
            expected
        );
        let error = read_signing_material(&path, "trusted-cert", "trusted-store-pass", "", None)
            .unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::ToolProcessFailed);
    }

    #[test]
    fn 损坏_jks_与空_keystore_分类正确() {
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join("empty.jks");
        let bytes = encode_jks(Vec::new(), "empty-store-pass").unwrap();
        write_new_private_file(&empty, &bytes).unwrap();
        let error = query_aliases(&empty, "empty-store-pass", None).unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::KeyAliasNotFound);

        let truncated = root.path().join("truncated.jks");
        write_new_private_file(&truncated, &bytes[..bytes.len() - 3]).unwrap();
        let error = query_aliases(&truncated, "empty-store-pass", None).unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::KeystoreFormatInvalid);
        assert!(!format!("{error:#}").contains("empty-store-pass"));

        let garbage = root.path().join("garbage.keystore");
        fs::write(&garbage, b"not a keystore").unwrap();
        let error = query_aliases(&garbage, "garbage-password", None).unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::KeystoreFormatInvalid);
        assert!(!format!("{error:#}").contains("garbage-password"));

        let missing = root.path().join("missing.jks");
        let error = query_aliases(&missing, "missing-password", None).unwrap_err();
        assert_eq!(diagnostic_code(&error), FailureCode::FileNotFound);
        assert!(!format!("{error:#}").contains("missing-password"));
    }

    #[test]
    fn 新建证书拒绝非法参数且不覆盖已有目标() {
        let assert_invalid = |options: &CreateKeystoreOptions<'_>, expected: &str| {
            let root = tempfile::tempdir().unwrap();
            let target = root.path().join("invalid.keystore");
            let error = generate_keystore(&target, options).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "期望包含“{expected}”，实际错误：{error}"
            );
            assert!(!target.exists());
            for secret in [options.keystore_password, options.key_password] {
                if !secret.is_empty() {
                    assert!(!format!("{error:#}").contains(secret));
                }
            }
        };

        let mut options = test_options(
            "JKS",
            "release",
            "valid-store-pass",
            "",
            "CN=测试,O=组织,C=CN",
        );
        options.key_size = 1024;
        assert_invalid(&options, "密钥位数建议使用 2048 或 4096");
        options.key_size = 2048;
        options.validity_days = 0;
        assert_invalid(&options, "有效期必须大于 0 天");
        options.validity_days = 7;
        options.alias = "   ";
        assert_invalid(&options, "证书 Alias 不能为空");
        options.alias = "release";
        options.dname = "invalid subject";
        assert_invalid(&options, "证书主题信息格式不正确");
        options.dname = "CN=测试, FOO=bar";
        assert_invalid(&options, "不支持的字段 FOO");
        options.dname = "CN=测试,";
        assert_invalid(&options, "空的主题字段");
        options.dname = "CN=测试\\";
        assert_invalid(&options, "转义符后缺少字符");
        options.dname = "CN=测试,O=组织,C=CN";
        options.keystore_password = "short";
        assert_invalid(&options, "至少需要 6 个字符");
        options.keystore_password = "valid-store-pass";
        options.key_password = "short";
        assert_invalid(&options, "至少需要 6 个字符");

        let pkcs12 = test_options(
            "PKCS12",
            "release",
            "中文密码123",
            "",
            "CN=测试,O=组织,C=CN",
        );
        assert_invalid(&pkcs12, "PKCS12 密码仅支持 ASCII 字符");
        let pkcs12_emoji = test_options(
            "PKCS12",
            "中文🔒release",
            "ascii-store-pass",
            "",
            "CN=测试,O=组织,C=CN",
        );
        assert_invalid(&pkcs12_emoji, "PKCS12 别名包含表情等补充平面字符");
        let unsupported = test_options(
            "BKS",
            "release",
            "valid-store-pass",
            "",
            "CN=测试,O=组织,C=CN",
        );
        assert_invalid(&unsupported, "不支持的 Keystore 类型");

        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("existing.jks");
        fs::write(&existing, b"sentinel").unwrap();
        let options = test_options(
            "JKS",
            "release",
            "valid-store-pass",
            "",
            "CN=测试,O=组织,C=CN",
        );
        let error = generate_keystore(&existing, &options).unwrap_err();
        assert!(error.to_string().contains("目标已存在"));
        assert_eq!(fs::read(&existing).unwrap(), b"sentinel");
    }

    #[test]
    fn 主题解析支持转义与常见字段() {
        let dname =
            parse_dname("CN=中文\\, 应用😀+UID=123,OU=研发,O=测试\\+组织,L=北京,ST=北京,C=CN")
                .unwrap();
        assert_eq!(
            dname.get(&DnType::CommonName),
            Some(&DnValue::Utf8String("中文, 应用😀+UID=123".to_string()))
        );
        assert_eq!(
            dname.get(&DnType::OrganizationalUnitName),
            Some(&DnValue::Utf8String("研发".to_string()))
        );
        assert_eq!(
            dname.get(&DnType::OrganizationName),
            Some(&DnValue::Utf8String("测试+组织".to_string()))
        );
        assert_eq!(
            dname.get(&DnType::LocalityName),
            Some(&DnValue::Utf8String("北京".to_string()))
        );
        assert_eq!(
            dname.get(&DnType::StateOrProvinceName),
            Some(&DnValue::Utf8String("北京".to_string()))
        );
        assert_eq!(
            dname.get(&DnType::CountryName),
            Some(&DnValue::PrintableString(
                PrintableString::try_from("CN").unwrap()
            ))
        );

        // 同一标准字段可重复一次：第二次使用相同 OID 的自定义条目，输出 DER 仍为同一属性。
        let duplicated = parse_dname("OU=一,OU=二,O=组织").unwrap();
        let second_ou_oid: &[u64] = &[2, 5, 4, 11];
        let values: Vec<String> = duplicated
            .iter()
            .filter_map(|(dn_type, value)| match (dn_type, value) {
                (DnType::OrganizationalUnitName, DnValue::Utf8String(value)) => Some(value.clone()),
                (DnType::CustomDnType(oid), DnValue::Utf8String(value))
                    if oid.as_slice() == second_ou_oid =>
                {
                    Some(value.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(values, vec!["一".to_string(), "二".to_string()]);

        // 非标准字段重复暂不支持，必须明确失败而不是静默覆盖。
        let error = parse_dname("DC=example,DC=com").unwrap_err();
        assert!(error.to_string().contains("不能重复出现"));
        let error = parse_dname("OU=一,OU=二,OU=三").unwrap_err();
        assert!(error.to_string().contains("重复次数过多"));
        let error = parse_dname("CN=测试,FOO=bar").unwrap_err();
        assert!(error.to_string().contains("不支持的字段 FOO"));
        let error = parse_dname("CN").unwrap_err();
        assert!(error.to_string().contains("缺少 '='"));
    }

    #[test]
    #[ignore = "需 run-native-sign-e2e.sh 提供生成路径与参数，并由 keytool 交叉验证"]
    fn e2e_native_generate_keystore() {
        let kind =
            std::env::var("MOCIKA_NATIVE_GENERATE_KIND").expect("缺少 MOCIKA_NATIVE_GENERATE_KIND");
        let output = std::path::PathBuf::from(
            std::env::var("MOCIKA_NATIVE_GENERATE_OUT").expect("缺少 MOCIKA_NATIVE_GENERATE_OUT"),
        );
        let alias = std::env::var("MOCIKA_NATIVE_GENERATE_ALIAS")
            .expect("缺少 MOCIKA_NATIVE_GENERATE_ALIAS");
        let store_password = std::env::var("MOCIKA_NATIVE_GENERATE_STORE_PASS")
            .expect("缺少 MOCIKA_NATIVE_GENERATE_STORE_PASS");
        let key_password = std::env::var("MOCIKA_NATIVE_GENERATE_KEY_PASS").unwrap_or_default();
        let dname = std::env::var("MOCIKA_NATIVE_GENERATE_DNAME")
            .expect("缺少 MOCIKA_NATIVE_GENERATE_DNAME");
        let key_size = std::env::var("MOCIKA_NATIVE_GENERATE_KEY_SIZE")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(2048);
        let validity_days = std::env::var("MOCIKA_NATIVE_GENERATE_VALIDITY")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(365);
        let options = CreateKeystoreOptions {
            kind: kind.as_str(),
            alias: alias.as_str(),
            keystore_password: store_password.as_str(),
            key_password: key_password.as_str(),
            dname: dname.as_str(),
            validity_days,
            key_size,
        };
        crate::keytool::generate_keystore_draft(&output, &options).unwrap();
        assert!(output.is_file());
        let expected_alias = alias.to_lowercase();
        assert_eq!(
            crate::keytool::query_keystore_aliases(&output, &store_password, Some(kind.as_str()),)
                .unwrap(),
            vec![expected_alias.clone()]
        );
        let fingerprint = crate::keytool::extract_keystore_cert_fingerprint(
            &output,
            &expected_alias,
            &store_password,
            Some(kind.as_str()),
        )
        .unwrap();
        assert_eq!(fingerprint.len(), 64);
        // 目标已存在时不得覆盖。
        let before = fs::read(&output).unwrap();
        let error = crate::keytool::generate_keystore_draft(&output, &options).unwrap_err();
        assert!(error.to_string().contains("目标已存在"));
        assert_eq!(fs::read(&output).unwrap(), before);
        println!("原生证书生成 e2e 通过：格式={kind}，别名={expected_alias}，指纹={fingerprint}");
    }

    #[test]
    fn 修改型_utf8_编解码支持中文与表情() {
        for text in ["X.509", "release", "中文🔒release", "emoji😀", "a\u{0}b"] {
            let encoded = encode_modified_utf8(text);
            assert_eq!(decode_modified_utf8(&encoded).unwrap(), text);
        }
        // Java 的 modified UTF-8 对 U+0000 编码为 C0 80，对表情编码为两个三字节代理项。
        assert_eq!(encode_modified_utf8("\u{0}"), vec![0xc0, 0x80]);
        assert_eq!(
            encode_modified_utf8("🔒"),
            vec![0xed, 0xa0, 0xbd, 0xed, 0xb4, 0x92]
        );
        // 同时兼容标准 UTF-8 四字节（旧 jks crate 产物）。
        assert_eq!(decode_modified_utf8("🔒".as_bytes()).unwrap(), "🔒");
        assert!(decode_modified_utf8(&[0xed, 0xa0, 0xbd]).is_err());
    }
}
