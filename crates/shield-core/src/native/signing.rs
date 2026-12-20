//! 原生 APK 签名：复用现有对齐、暂存与发布语义，使用 apksig-rs 与原生 keystore。
//!
//! 与既有无适配 Java 签名链路保持同一行为约定：
//! - 首次进度回调 `Prepare` 先于任何校验与文件操作，便于调用方取消；
//! - 先复制输入到临时目录并执行内置对齐，再在输出目录内暂存签名产物；
//! - 签名后重新验签并核对证书，失败时不替换原产物；
//! - V4 的 `.idsig` 与 APK 一并提交或回滚；
//! - 不设置 minSdk，由 apksig 从 APK Manifest 自动读取。

use crate::diagnostic::{Diagnostic, FailureCode, ToolName};
use crate::native::keystore::read_signing_material;
use crate::signing::{Artifacts, SignOptions, SigningProgressStep};
use crate::zipalign::align_apk;
use anyhow::{Context, Result};
use apksig::apk_signer::ApkSignerBuilder;
use apksig::apk_verifier::Builder as ApkVerifierBuilder;
use std::path::Path;

pub(crate) fn sign_apk_with_progress(
    opts: &SignOptions,
    mut on_progress: impl FnMut(SigningProgressStep) -> std::result::Result<(), String>,
) -> Result<()> {
    // 保留与 Java 链路相同的取消语义：准备回调拒绝后不读取任何材料。
    on_progress(SigningProgressStep::Prepare).map_err(anyhow::Error::msg)?;
    validate_options(opts)?;

    let input = opts.apk_path.clone();
    let final_output = opts
        .output_path
        .clone()
        .unwrap_or_else(|| opts.apk_path.clone());

    on_progress(SigningProgressStep::Align).map_err(anyhow::Error::msg)?;
    let workspace = tempfile::TempDir::new().context("创建签名临时目录失败")?;
    let aligned = workspace.path().join("aligned.apk");
    std::fs::copy(&input, &aligned)
        .with_context(|| format!("复制待签名 APK 到临时目录失败: {}", input.display()))?;
    align_apk(&aligned)
        .context("内置 APK 对齐失败")
        .map_err(|error| {
            Diagnostic::from_error(&error)
                .or_code(FailureCode::AlignmentFailed)
                .attach(error)
        })?;

    let artifacts = Artifacts::new(&final_output, opts.signing_versions.v4)?;
    let staged_apk = artifacts.staged_apk();
    let staged_v4 = artifacts.staged_v4();

    on_progress(SigningProgressStep::Sign).map_err(anyhow::Error::msg)?;
    let (private_key, certificate_chain) = read_signing_material(
        &opts.keystore_path,
        &opts.key_alias,
        &opts.keystore_password,
        &opts.key_password,
        Some(opts.keystore_type.as_str()),
    )?;
    let expected_certificate = certificate_chain
        .first()
        .cloned()
        .ok_or_else(|| signing_failure("读取到的签名证书链为空，无法签名"))?;

    let signer_config = apksig::apk_signer::SignerConfigBuilder::from_private_key(
        opts.key_alias.clone(),
        private_key,
        certificate_chain,
        false,
    )
    .map_err(|error| signing_failure(format!("准备签名配置失败：{error}")))?
    .build();

    let versions = &opts.signing_versions;
    let mut builder = ApkSignerBuilder::new(vec![signer_config])
        .map_err(|error| signing_failure(format!("初始化 APK 签名器失败：{error}")))?
        .set_input_apk_file(aligned)
        .set_output_apk_file(staged_apk.clone())
        .set_v1_signing_enabled(versions.v1)
        .map_err(|error| signing_failure(format!("设置 V1 签名开关失败：{error}")))?
        .set_v2_signing_enabled(versions.v2)
        .map_err(|error| signing_failure(format!("设置 V2 签名开关失败：{error}")))?
        .set_v3_signing_enabled(versions.v3)
        .map_err(|error| signing_failure(format!("设置 V3 签名开关失败：{error}")))?;
    if versions.v4 {
        builder = builder
            .set_v4_signing_enabled(true)
            .map_err(|error| signing_failure(format!("启用 V4 签名失败：{error}")))?
            .set_v4_signature_output_file(staged_v4.clone());
    }
    let mut signer = builder
        .build()
        .map_err(|error| signing_failure(format!("构建 APK 签名器失败：{error}")))?;
    signer
        .sign()
        .map_err(|error| signing_failure(format!("APK 签名失败：{error}")))?;

    verify_signed_apk(&staged_apk, versions.v4, &staged_v4, &expected_certificate)?;
    artifacts.validate()?;

    on_progress(SigningProgressStep::Commit).map_err(anyhow::Error::msg)?;
    artifacts.publish()?;
    Ok(())
}

fn validate_options(opts: &SignOptions) -> Result<()> {
    let versions = &opts.signing_versions;
    anyhow::ensure!(
        !versions.v4 || versions.v2 || versions.v3,
        "V4 签名需要同时启用 V2 或 V3"
    );
    anyhow::ensure!(
        versions.v1 || versions.v2 || versions.v3 || versions.v4,
        "至少需要启用一种签名方案（V1、V2、V3 或 V4）"
    );
    anyhow::ensure!(!opts.key_alias.trim().is_empty(), "签名 Alias 不能为空");
    Ok(())
}

/// 签名后复验：要求 apksig 判定通过、V4 附件（如启用）有效，且签名证书与所选证书一致。
fn verify_signed_apk(
    apk: &Path,
    v4: bool,
    staged_v4: &Path,
    expected_certificate: &[u8],
) -> Result<()> {
    let mut builder = ApkVerifierBuilder::from_file(apk);
    if v4 {
        let v4_bytes = std::fs::read(staged_v4)
            .map_err(|error| signing_failure(format!("读取 V4 签名附件失败：{error}")))?;
        builder = builder.set_v4_signature_file(Some(v4_bytes));
    }
    let result = builder
        .build()
        .verify()
        .map_err(|error| signing_failure(format!("签名结果验签失败：{}", error.0)))?;
    if !result.is_verified() {
        let details: Vec<String> = result
            .get_all_errors()
            .into_iter()
            .take(3)
            .map(|issue| issue.to_text())
            .collect();
        let detail = if details.is_empty() {
            "未返回具体原因".to_string()
        } else {
            details.join("；")
        };
        return Err(signing_failure(format!("签名结果未通过验证：{detail}")));
    }
    if v4 && !result.is_verified_using_v4_scheme() {
        return Err(signing_failure("签名结果未包含有效的 V4 签名（.idsig）"));
    }
    let certificates = result.get_signer_certificates();
    if certificates.len() != 1 || certificates[0].as_slice() != expected_certificate {
        return Err(signing_failure(
            "签名结果证书与所选签名证书不一致，未替换任何原产物",
        ));
    }
    Ok(())
}

fn signing_failure(message: impl Into<String>) -> anyhow::Error {
    let mut diagnostic = Diagnostic::new(FailureCode::SigningFailed);
    diagnostic.tool = Some(ToolName::Apksigner);
    diagnostic.attach(anyhow::Error::msg(message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::{Diagnostic, FailureCode};
    use crate::signing::{KeystoreType, SigningVersions};
    use std::path::PathBuf;

    fn options(versions: SigningVersions) -> SignOptions {
        SignOptions {
            apk_path: PathBuf::from("missing-input.apk"),
            output_path: None,
            keystore_path: PathBuf::from("missing.keystore"),
            key_alias: "release".into(),
            keystore_password: "store-password".into(),
            key_password: "store-password".into(),
            apksigner_path: None,
            keystore_type: KeystoreType::Jks,
            signing_versions: versions,
        }
    }

    #[test]
    fn 首次进度回调取消时立即中止() {
        let opts = options(SigningVersions::default());
        let error = sign_apk_with_progress(&opts, |step| {
            assert_eq!(step, SigningProgressStep::Prepare);
            Err("已取消".to_string())
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "已取消");
    }

    #[test]
    fn v4_需要_v2_或_v3() {
        let opts = options(SigningVersions {
            v1: true,
            v2: false,
            v3: false,
            v4: true,
        });
        let mut steps = Vec::new();
        let error = sign_apk_with_progress(&opts, |step| {
            steps.push(step);
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("V4 签名需要同时启用 V2 或 V3"));
        assert_eq!(steps, vec![SigningProgressStep::Prepare]);
    }

    #[test]
    fn 全部签名方案关闭时拒绝() {
        let opts = options(SigningVersions {
            v1: false,
            v2: false,
            v3: false,
            v4: false,
        });
        let error = sign_apk_with_progress(&opts, |_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("至少需要启用一种签名方案"));
    }

    #[test]
    fn 空别名在读取文件前拒绝() {
        let mut opts = options(SigningVersions::default());
        opts.key_alias = "  ".into();
        let error = sign_apk_with_progress(&opts, |_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("签名 Alias 不能为空"));
    }

    fn env_required(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| {
            panic!("缺少环境变量 {name}；请通过 tests/scripts/run-native-sign-e2e.sh 运行")
        })
    }

    #[test]
    #[ignore = "需 run-native-sign-e2e.sh 提供测试 APK、keystore、预期指纹与 apksigner"]
    fn e2e_native_sign_roundtrip() {
        let apk = PathBuf::from(env_required("MOCIKA_NATIVE_SIGN_APK"));
        let keystore = PathBuf::from(env_required("MOCIKA_NATIVE_SIGN_KS"));
        let kind = env_required("MOCIKA_NATIVE_SIGN_KIND");
        let alias = env_required("MOCIKA_NATIVE_SIGN_ALIAS");
        let store_password = env_required("MOCIKA_NATIVE_SIGN_STORE_PASS");
        let key_password = std::env::var("MOCIKA_NATIVE_SIGN_KEY_PASS").unwrap_or_default();
        let output = PathBuf::from(env_required("MOCIKA_NATIVE_SIGN_OUT"));
        let v4 = env_required("MOCIKA_NATIVE_SIGN_V4") == "1";
        let expected_fingerprint = env_required("MOCIKA_NATIVE_SIGN_EXPECT_FP");

        // 独立预期来自 keytool；原生 keystore 读取结果也必须与之一致。
        let native_keystore_fingerprint = crate::extract_keystore_cert_fingerprint(
            &keystore,
            &alias,
            &store_password,
            Some(kind.as_str()),
        )
        .unwrap();
        assert_eq!(native_keystore_fingerprint, expected_fingerprint);

        let opts = SignOptions {
            apk_path: apk.clone(),
            output_path: Some(output.clone()),
            keystore_path: keystore.clone(),
            key_alias: alias.clone(),
            keystore_password: store_password.clone(),
            key_password: key_password.clone(),
            apksigner_path: None,
            keystore_type: KeystoreType::parse(&kind),
            signing_versions: SigningVersions {
                v4,
                ..SigningVersions::default()
            },
        };
        let mut steps = Vec::new();
        sign_apk_with_progress(&opts, |step| {
            steps.push(step);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            steps,
            vec![
                SigningProgressStep::Prepare,
                SigningProgressStep::Align,
                SigningProgressStep::Sign,
                SigningProgressStep::Commit
            ]
        );
        assert!(output.is_file());
        if v4 {
            let mut sidecar = output.as_os_str().to_owned();
            sidecar.push(".idsig");
            assert!(
                PathBuf::from(sidecar).is_file(),
                "V4 签名必须生成 .idsig 附件"
            );
        }
        assert!(crate::check_apk(&output, None).unwrap().is_signed);
        assert_eq!(
            crate::extract_apk_cert_fingerprint(&output, None).unwrap(),
            expected_fingerprint
        );

        let scratch = tempfile::tempdir().unwrap();

        // 原地签名：输入即输出，新产物替换旧内容。
        let in_place = scratch.path().join("in-place.apk");
        std::fs::copy(&apk, &in_place).unwrap();
        let in_place_opts = SignOptions {
            apk_path: in_place.clone(),
            output_path: None,
            keystore_path: keystore.clone(),
            key_alias: alias.clone(),
            keystore_password: store_password.clone(),
            key_password: key_password.clone(),
            apksigner_path: None,
            keystore_type: KeystoreType::parse(&kind),
            signing_versions: SigningVersions::default(),
        };
        crate::sign_apk(&in_place_opts).unwrap();
        assert!(crate::check_apk(&in_place, None).unwrap().is_signed);
        assert_eq!(
            crate::extract_apk_cert_fingerprint(&in_place, None).unwrap(),
            expected_fingerprint
        );

        // 失败不覆盖旧产物：错误密码、取消与错误 alias 均必须保留现有文件字节。
        let preserved = scratch.path().join("preserved.apk");
        std::fs::write(&preserved, b"previous-output").unwrap();

        let mut bad_password = opts.clone();
        bad_password.output_path = Some(preserved.clone());
        bad_password.keystore_password = "wrong-store-password".into();
        let error = sign_apk_with_progress(&bad_password, |_| Ok(())).unwrap_err();
        assert_eq!(
            Diagnostic::from_error(&error).code,
            FailureCode::KeystorePasswordInvalid
        );
        assert_eq!(std::fs::read(&preserved).unwrap(), b"previous-output");

        let mut cancelled = opts.clone();
        cancelled.output_path = Some(preserved.clone());
        let error = sign_apk_with_progress(&cancelled, |step| {
            if step == SigningProgressStep::Prepare {
                Err("测试取消".to_string())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "测试取消");
        assert_eq!(std::fs::read(&preserved).unwrap(), b"previous-output");

        let mut missing_alias = opts.clone();
        missing_alias.output_path = Some(preserved.clone());
        missing_alias.key_alias = "missing-alias-for-e2e".into();
        let error = sign_apk_with_progress(&missing_alias, |_| Ok(())).unwrap_err();
        assert_eq!(
            Diagnostic::from_error(&error).code,
            FailureCode::KeyAliasNotFound
        );
        assert_eq!(std::fs::read(&preserved).unwrap(), b"previous-output");

        println!(
            "原生签名 e2e 通过：格式={kind}，V4={v4}，指纹={expected_fingerprint}，输出={}",
            output.display()
        );
    }
}
