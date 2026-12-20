//! Android 原生 Compose 界面的 JNI 桥接。
//!
//! 仅 Android 构建编译；Kotlin 侧通过 `NativeBridge` 调用本模块暴露的 JSON 接口，
//! 复用 `shield-core`（原生工具链）与 `shield-services`（配置、证书库）的既有能力，
//! 不启动 Tauri 运行时与 WebView。

use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jstring};
use jni::JNIEnv;
use serde::Deserialize;
use serde_json::{json, Value};
use shield_core::{EnvironmentPolicy, KeystoreType, ProtectOptions, SignOptions, SigningVersions};
use shield_services::certificates::{
    create_managed_certificate, save_certificate_profile, CertificateRecord, CertificateStoreState,
    CertificateSummary, CertificateUpsertInput, CreateManagedCertificateInput,
};
use shield_services::paths::ApplicationPaths;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

struct AndroidState {
    data_dir: PathBuf,
    exports_dir: PathBuf,
    resources_path: PathBuf,
    certs: CertificateStoreState,
}

static STATE: OnceLock<AndroidState> = OnceLock::new();

fn state() -> Result<&'static AndroidState, String> {
    STATE
        .get()
        .ok_or_else(|| "应用原生组件尚未初始化".to_string())
}

fn read_arg(env: &mut JNIEnv, value: &JString) -> Result<String, String> {
    env.get_string(value)
        .map(|text| text.into())
        .map_err(|err| format!("读取调用参数失败: {err}"))
}

fn json_response(env: &mut JNIEnv, result: Result<Value, String>) -> jstring {
    let value = match result {
        Ok(value) => value,
        Err(error) => json!({ "ok": false, "error": error }),
    };
    match env.new_string(value.to_string()) {
        Ok(text) => text.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn initialize(data_dir: &str, cache_dir: &str, resources_path: &str) -> Result<&'static AndroidState, String> {
    if let Some(existing) = STATE.get() {
        return Ok(existing);
    }
    let data_dir = PathBuf::from(data_dir);
    let cache_dir = PathBuf::from(cache_dir);
    let paths = ApplicationPaths::from_directories(
        data_dir.join("config"),
        data_dir.join("data"),
    )
    .map_err(str::to_owned)?;
    let exports_dir = data_dir.join("exports");
    let imports_dir = data_dir.join("work/imports");
    let keystore_imports = data_dir.join("data/imports/keystores");
    let temp_dir = cache_dir.join("tmp");
    for directory in [
        &exports_dir,
        &imports_dir,
        &keystore_imports,
        &paths.keystore_dir(),
        &temp_dir,
    ] {
        fs::create_dir_all(directory)
            .map_err(|err| format!("创建应用目录失败（{}）: {err}", directory.display()))?;
    }
    // Rust 的 tempfile 与原生流程通过 TMPDIR 获取临时目录，Android 上默认位置不可写。
    std::env::set_var("TMPDIR", temp_dir.as_os_str());

    let certs = CertificateStoreState::initialize(
        paths.certificate_database(),
        paths.keystore_dir(),
    )?;
    let resources_path = PathBuf::from(resources_path);
    if !resources_path.is_file() {
        return Err(format!("壳资源不存在：{}", resources_path.display()));
    }
    let created = AndroidState {
        data_dir,
        exports_dir,
        resources_path,
        certs,
    };
    let _ = STATE.set(created);
    STATE
        .get()
        .ok_or_else(|| "应用原生组件初始化失败".to_string())
}

fn certificate_summary(record: CertificateRecord) -> CertificateSummary {
    CertificateSummary::from(record)
}

fn load_certificate(state: &AndroidState, certificate_id: &str) -> Result<CertificateRecord, String> {
    let id = certificate_id.trim();
    if id.is_empty() {
        return Err("请选择签名证书".to_string());
    }
    state
        .certs
        .get_certificate(id)?
        .ok_or_else(|| "未找到所选签名证书，请刷新证书列表".to_string())
}

fn certificate_fingerprint(record: &CertificateRecord) -> Result<String, String> {
    shield_core::extract_keystore_cert_fingerprint(
        Path::new(&record.keystore_path),
        &record.key_alias,
        &record.keystore_password,
        Some(&record.ks_type),
    )
    .map_err(|err| format!("读取证书指纹失败：{err}"))
}

fn sign_with_certificate(
    input: &Path,
    output: &Path,
    record: &CertificateRecord,
) -> Result<(), String> {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("创建签名输出目录失败：{err}"))?;
    }
    let options = SignOptions {
        apk_path: input.to_path_buf(),
        output_path: Some(output.to_path_buf()),
        keystore_path: PathBuf::from(&record.keystore_path),
        key_alias: record.key_alias.clone(),
        keystore_password: record.keystore_password.clone(),
        key_password: record.key_password.clone(),
        apksigner_path: None,
        keystore_type: KeystoreType::parse(&record.ks_type),
        signing_versions: SigningVersions {
            v1: record.sign_v1,
            v2: record.sign_v2,
            v3: record.sign_v3,
            v4: record.sign_v4,
        },
    };
    shield_core::sign_apk(&options).map_err(|err| err.to_string())
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeInit(
    mut env: JNIEnv,
    _this: JObject,
    data_dir: JString,
    cache_dir: JString,
    resources_path: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let data_dir = read_arg(&mut env, &data_dir)?;
        let cache_dir = read_arg(&mut env, &cache_dir)?;
        let resources_path = read_arg(&mut env, &resources_path)?;
        let current = initialize(&data_dir, &cache_dir, &resources_path)?;
        Ok(json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "exportsDir": current.exports_dir.to_string_lossy(),
            "dataDir": current.data_dir.to_string_lossy(),
            "nativeTools": true,
        }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeAppInfo(
    mut env: JNIEnv,
    _this: JObject,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let current = state()?;
        Ok(json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "exportsDir": current.exports_dir.to_string_lossy(),
            "dataDir": current.data_dir.to_string_lossy(),
            "resourcesPath": current.resources_path.to_string_lossy(),
            "nativeTools": shield_core::native_tools_enabled(),
        }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeCheckApk(
    mut env: JNIEnv,
    _this: JObject,
    path: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let path = PathBuf::from(read_arg(&mut env, &path)?);
        let outcome = shield_core::check_apk(&path, None).map_err(|err| err.to_string())?;
        let fingerprint = if outcome.is_signed {
            shield_core::extract_apk_cert_fingerprint(&path, None).ok()
        } else {
            None
        };
        Ok(json!({
            "ok": true,
            "signed": outcome.is_signed,
            "alreadyProtected": outcome.already_protected,
            "nativeAbis": outcome.native_abis,
            "certSha256": fingerprint,
        }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeProtectApk(
    mut env: JNIEnv,
    _this: JObject,
    input: JString,
    output: JString,
    signed_output: JString,
    policy: JString,
    certificate_id: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let input = PathBuf::from(read_arg(&mut env, &input)?);
        let output = PathBuf::from(read_arg(&mut env, &output)?);
        let signed_output = PathBuf::from(read_arg(&mut env, &signed_output)?);
        let policy = read_arg(&mut env, &policy)?;
        let certificate_id = read_arg(&mut env, &certificate_id)?;
        let current = state()?;

        let certificate = if certificate_id.trim().is_empty() {
            None
        } else {
            Some(load_certificate(current, &certificate_id)?)
        };
        let expected_fingerprint = match &certificate {
            Some(record) => Some(certificate_fingerprint(record)?),
            None => None,
        };
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("创建导出目录失败：{err}"))?;
        }
        let environment_policy = if policy.trim().eq_ignore_ascii_case("strict") {
            EnvironmentPolicy::Strict
        } else {
            EnvironmentPolicy::Compatible
        };
        let options = ProtectOptions {
            excluded_abis: Vec::new(),
            input,
            output: output.clone(),
            apktool_path: None,
            resources_path: Some(current.resources_path.clone()),
            apksigner_path: None,
            expected_output_cert_fingerprint: expected_fingerprint,
            environment_policy,
        };
        shield_core::protect_apk(&options, |_| {}, Arc::new(std::sync::atomic::AtomicBool::new(false)))
            .map_err(|err| err.to_string())?;

        let Some(record) = certificate else {
            return Ok(json!({
                "ok": true,
                "autoSigned": false,
                "output": output.to_string_lossy(),
                "finalOutput": output.to_string_lossy(),
            }));
        };
        if let Err(error) = sign_with_certificate(&output, &signed_output, &record) {
            return Ok(json!({
                "ok": false,
                "autoSigned": true,
                "error": format!("加固已完成，但自动签名失败：{error}"),
                "output": output.to_string_lossy(),
                "finalOutput": output.to_string_lossy(),
            }));
        }
        Ok(json!({
            "ok": true,
            "autoSigned": true,
            "output": output.to_string_lossy(),
            "finalOutput": signed_output.to_string_lossy(),
        }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeSignApk(
    mut env: JNIEnv,
    _this: JObject,
    input: JString,
    output: JString,
    certificate_id: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let input = PathBuf::from(read_arg(&mut env, &input)?);
        let output = PathBuf::from(read_arg(&mut env, &output)?);
        let certificate_id = read_arg(&mut env, &certificate_id)?;
        let current = state()?;
        let record = load_certificate(current, &certificate_id)?;
        sign_with_certificate(&input, &output, &record)?;
        Ok(json!({
            "ok": true,
            "output": output.to_string_lossy(),
        }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeListCertificates(
    mut env: JNIEnv,
    _this: JObject,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let current = state()?;
        let items = current.certs.list_certificates()?;
        Ok(json!({ "ok": true, "items": items }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeCreateCertificate(
    mut env: JNIEnv,
    _this: JObject,
    payload: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let payload = read_arg(&mut env, &payload)?;
        let input: CreateManagedCertificateInput =
            serde_json::from_str(&payload).map_err(|err| format!("证书参数格式无效：{err}"))?;
        let current = state()?;
        let record = create_managed_certificate(&current.certs, input)
            .map_err(|err| err.to_string())?;
        Ok(json!({ "ok": true, "item": certificate_summary(record) }))
    })();
    json_response(&mut env, result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportCertificatePayload {
    path: String,
    name: String,
    alias: String,
    keystore_password: String,
    key_password: String,
    ks_type: String,
    set_as_default: bool,
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeImportCertificate(
    mut env: JNIEnv,
    _this: JObject,
    payload: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let payload = read_arg(&mut env, &payload)?;
        let input_payload: ImportCertificatePayload =
            serde_json::from_str(&payload).map_err(|err| format!("导入证书参数格式无效：{err}"))?;
        let current = state()?;
        let input = CertificateUpsertInput {
            id: None,
            name: input_payload.name,
            source_type: "external".to_string(),
            keystore_path: input_payload.path,
            keystore_password: input_payload.keystore_password,
            key_alias: input_payload.alias,
            key_password: input_payload.key_password,
            ks_type: Some(input_payload.ks_type),
            sign_v1: true,
            sign_v2: true,
            sign_v3: true,
            sign_v4: false,
            auto_sign_enabled: true,
            note: String::new(),
            set_as_default: input_payload.set_as_default,
            copy_keystore_to_managed: false,
            managed_file_name: None,
        };
        let record = save_certificate_profile(&current.certs, input)
            .map_err(|err| err.to_string())?;
        Ok(json!({ "ok": true, "item": certificate_summary(record) }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeDeleteCertificate(
    mut env: JNIEnv,
    _this: JObject,
    certificate_id: JString,
    remove_keystore: jboolean,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let certificate_id = read_arg(&mut env, &certificate_id)?;
        let current = state()?;
        current
            .certs
            .delete_certificate(certificate_id.trim(), remove_keystore != 0)?;
        Ok(json!({ "ok": true }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeSetDefaultCertificate(
    mut env: JNIEnv,
    _this: JObject,
    certificate_id: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let certificate_id = read_arg(&mut env, &certificate_id)?;
        let current = state()?;
        current
            .certs
            .set_default_certificate(Some(certificate_id.trim()))?;
        Ok(json!({ "ok": true }))
    })();
    json_response(&mut env, result)
}

#[no_mangle]
pub extern "system" fn Java_dev_mocika_shield_NativeBridge_nativeVerifyCertificate(
    mut env: JNIEnv,
    _this: JObject,
    certificate_id: JString,
) -> jstring {
    let result = (|| -> Result<Value, String> {
        let certificate_id = read_arg(&mut env, &certificate_id)?;
        let current = state()?;
        let record = load_certificate(current, &certificate_id)?;
        let fingerprint = certificate_fingerprint(&record)?;
        Ok(json!({
            "ok": true,
            "fingerprint": fingerprint,
            "alias": record.key_alias,
        }))
    })();
    json_response(&mut env, result)
}
