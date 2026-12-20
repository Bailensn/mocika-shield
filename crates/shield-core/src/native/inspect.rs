//! 原生 APK 签名检查与证书指纹：使用 apksig-rs 验签，不依赖 JVM。
//!
//! 语义与既有 Java 链路保持一致：
//! - 只有 apksig 明确判定“未通过验签”时才映射为 `is_signed = false`；
//! - APK 结构损坏、缺少有效的 AndroidManifest.xml 等解析错误仍作为错误返回；
//! - 证书指纹只接受单签名 APK，返回签名证书 DER 的 SHA-256 大写十六进制。

use crate::apk_inspect::{inspect_archive, ApkCheckOutcome};
use crate::diagnostic::{Diagnostic, FailureCode, ToolName};
use anyhow::Result;
use apksig::apk_verifier::{Builder as ApkVerifierBuilder, Result as VerifyResult};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(crate) fn check_apk(path: &Path) -> Result<ApkCheckOutcome> {
    // 先做与既有检查相同的 ZIP 事实读取：文件不存在、空文件、损坏 ZIP 的错误文本保持稳定。
    let (already_protected, native_abis) = inspect_archive(path)?;
    let result = verify(path, "APK 验签失败")?;
    Ok(ApkCheckOutcome {
        already_protected,
        is_signed: result.is_verified(),
        native_abis,
    })
}

pub(crate) fn extract_apk_cert_fingerprint(path: &Path) -> Result<String> {
    let result = verify(path, "APK 签名验证失败")?;
    if !result.is_verified() {
        return Err(verification_failure(
            "APK 签名验证失败：APK 未签名或签名无效",
        ));
    }
    let certificates = result.get_signer_certificates();
    match certificates {
        [certificate] => Ok(certificate_sha256_hex(certificate)),
        [] => anyhow::bail!("APK 已通过验签，但未返回可识别的签名证书"),
        _ => anyhow::bail!(
            "检测到 {} 个 APK 内容签名证书；当前 DEXB v5 仅支持单签名 APK",
            certificates.len()
        ),
    }
}

/// 证书 DER 的 SHA-256 大写十六进制，与 `apksigner --print-certs` 的证书摘要格式一致。
pub(crate) fn certificate_sha256_hex(der: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let digest = Sha256::digest(der);
    let bytes = digest.as_slice();
    let mut fingerprint = String::with_capacity(64);
    for &byte in bytes {
        fingerprint.push(HEX[(byte >> 4) as usize] as char);
        fingerprint.push(HEX[(byte & 0x0f) as usize] as char);
    }
    fingerprint
}

/// 执行 apksig 验签；不设置 minSdk，让验证器读取 APK Manifest，与桌面 apksigner 默认行为一致。
fn verify(path: &Path, action: &str) -> Result<VerifyResult> {
    let verifier = ApkVerifierBuilder::from_file(path).build();
    match verifier.verify() {
        Ok(result) => Ok(result),
        Err(error) => {
            let detail = error.0;
            let message = if detail.contains("Failed to open APK") {
                format!("{action}：找不到或无法读取 APK 文件（{detail}）")
            } else {
                format!("{action}：APK 结构损坏或缺少有效的 AndroidManifest.xml（{detail}）")
            };
            Err(verification_failure(message))
        }
    }
}

fn verification_failure(message: impl Into<String>) -> anyhow::Error {
    let mut diagnostic = Diagnostic::new(FailureCode::ToolProcessFailed);
    diagnostic.tool = Some(ToolName::Apksigner);
    diagnostic.attach(anyhow::Error::msg(message.into()))
}

#[cfg(test)]
mod tests {
    use super::{certificate_sha256_hex, check_apk, extract_apk_cert_fingerprint};

    #[test]
    fn 证书指纹使用大写十六进制() {
        assert_eq!(
            certificate_sha256_hex(b"abc"),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );
    }

    #[test]
    fn 空文件检查返回明确的_apk_错误() {
        let root = tempfile::tempdir().unwrap();
        let apk = root.path().join("empty.apk");
        std::fs::write(&apk, []).unwrap();
        let error = check_apk(&apk).unwrap_err();
        assert!(error.to_string().starts_with("文件为空，不是有效 APK"));
    }

    #[test]
    fn 不存在的_apk_检查提示找不到文件() {
        let root = tempfile::tempdir().unwrap();
        let error = check_apk(&root.path().join("missing.apk")).unwrap_err();
        assert!(error.to_string().starts_with("找不到 APK 文件"));
    }

    #[test]
    fn 空文件提取指纹返回中文验签错误() {
        let root = tempfile::tempdir().unwrap();
        let apk = root.path().join("empty.apk");
        std::fs::write(&apk, []).unwrap();
        let error = extract_apk_cert_fingerprint(&apk).unwrap_err();
        assert!(error.to_string().starts_with("APK 签名验证失败"));
    }

    #[test]
    fn 不存在的_apk_提取指纹返回中文错误() {
        let root = tempfile::tempdir().unwrap();
        let apk = root.path().join("missing.apk");
        let error = extract_apk_cert_fingerprint(&apk).unwrap_err();
        assert!(error.to_string().contains("找不到或无法读取 APK 文件"));
    }
}
