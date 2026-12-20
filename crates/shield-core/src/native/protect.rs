//! 原生加固流程：不依赖 JVM 完成解包、清单改写、DEX 打包、壳注入、重打包与对齐。
//!
//! 产物先写入输出目录同卷暂存目录，全部校验通过后再以 rename 原子写回；失败或取消不覆盖旧输出。

use colored::Colorize;
use rand::RngCore;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Arc};

use crate::diagnostic::{Diagnostic, FailureCode};
use crate::protect::{
    abi_filter::remove_excluded,
    class_identity::validate_class_identity,
    dex::process_dex,
    native_alias::verify_in_apk,
    runtime::{inject_runtime, read_runtime_selection},
};
use crate::protect_api::{
    check_cancel, check_input, diagnosed, emit_progress, missing_tool, native_library_packaging,
    preflight, validate_apk_eligibility, validate_output_certificate,
};
use crate::utils::{find_runtime_resources, human_size, is_json_mode, print_step, print_success};
use crate::zipalign::align_apk_with_native_packaging;
use crate::{ProgressEvent, ProgressStep, ProtectOptions, ShieldError};

use super::archive::{rebuild_apk, unpack_apk};
use super::manifest::{
    add_cache_identity, add_memory_payload_metrics, modify_manifest,
    read_native_lib_packaging_policy,
};

/// 原生加固入口；步骤顺序与进度事件与既有 Java 链路一致。
pub(crate) fn protect_apk(
    opts: &ProtectOptions,
    on_progress: impl Fn(ProgressEvent) + Send + 'static,
    cancel: Arc<AtomicBool>,
) -> std::result::Result<(), ShieldError> {
    check_cancel(&cancel)?;
    let input = absolute_path(&opts.input)?;
    let output = absolute_path(&opts.output)?;
    check_input(&input)?;
    ensure_distinct_paths(&input, &output)?;
    let output_dir = output_parent(&output)?;

    let runtime_resources = match &opts.resources_path {
        Some(path) if path.exists() => path.clone(),
        Some(path) => {
            return Err(ShieldError::from(anyhow::anyhow!(
                "配置的 resources.zip 路径不存在: {}",
                path.display()
            )))
        }
        None => find_runtime_resources().map_err(missing_tool)?,
    };
    // 原生路径不接受内存 DEX 候选资源；显式资源路径同样按非候选校验。
    let runtime_selection =
        read_runtime_selection(&runtime_resources, opts.environment_policy, false)
            .map_err(ShieldError::from)?;
    if runtime_selection.memory_dex {
        return Err(ShieldError::from(anyhow::anyhow!(
            "原生加固链不支持内存 DEX 候选资源，请使用标准壳资源"
        )));
    }

    if !is_json_mode() {
        println!("{}", "========================================".cyan());
        println!("{}", "Mocika Shield - APK Protection".cyan().bold());
        println!("{}", "========================================".cyan());
        println!("输入APK: {:?}", input);
        println!("输出APK: {:?}", output);
        println!("{}", "========================================".cyan());
    }

    emit_progress(&on_progress, &cancel, ProgressStep::CheckTools, "检查工具")?;
    print_step("检查工具");
    let apk_check = crate::check_apk(&input, None).map_err(ShieldError::from)?;
    validate_apk_eligibility(&apk_check).map_err(preflight)?;
    runtime_selection
        .profile
        .validate_native_abis(&apk_check.native_abis, &opts.excluded_abis)
        .map_err(preflight)?;
    let signature = crate::extract_apk_cert_fingerprint(&input, None).map_err(ShieldError::from)?;
    validate_output_certificate(&signature, opts.expected_output_cert_fingerprint.as_deref())
        .map_err(preflight)?;
    print_success("原生加固链就绪（无需 JVM）");
    print_success(&format!(
        "原始 APK 当前签名证书 SHA-256: {}...",
        signature.get(..16).unwrap_or(signature.as_str())
    ));

    emit_progress(&on_progress, &cancel, ProgressStep::Unpack, "解包APK")?;
    print_step("解包APK");
    let work_dir = tempfile::Builder::new()
        .prefix(".mocika-native-protect-")
        .tempdir_in(output_dir)
        .map_err(|error| diagnosed(anyhow::Error::from(error), FailureCode::ApkRepackFailed))?;
    let apk_dir = work_dir.path().join("apk");
    let unpacked = unpack_apk(&input, &apk_dir)
        .map_err(|error| diagnosed(error, FailureCode::ApkRepackFailed))?;
    print_success("解包完成");
    remove_excluded(&apk_dir, &opts.excluded_abis).map_err(ShieldError::from)?;
    if !opts.excluded_abis.is_empty() {
        let message = format!("已从输出排除 ABI：{}", opts.excluded_abis.join("、"));
        emit_progress(&on_progress, &cancel, ProgressStep::Unpack, &message)?;
        print_success(&message);
    }

    let native_lib_policy = read_native_lib_packaging_policy(&apk_dir)
        .map_err(|error| diagnosed(error, FailureCode::ManifestRebuildFailed))?;

    emit_progress(
        &on_progress,
        &cancel,
        ProgressStep::ModifyManifest,
        "修改AndroidManifest.xml",
    )?;
    print_step("修改AndroidManifest.xml");
    modify_manifest(
        &apk_dir,
        &runtime_selection.stub_application,
        runtime_selection.stub_component_factory.as_deref(),
        opts.environment_policy,
        runtime_selection.manifest_keys,
    )
    .map_err(|error| diagnosed(error, FailureCode::ManifestRebuildFailed))?;
    print_success("Manifest修改完成");

    emit_progress(
        &on_progress,
        &cancel,
        ProgressStep::ProcessDex,
        "处理DEX文件",
    )?;
    print_step("处理DEX文件");
    let mut ikm = [0u8; 32];
    rand::rng().fill_bytes(&mut ikm);
    validate_class_identity(&apk_dir, &runtime_resources).map_err(preflight)?;
    let cache_identity = process_dex(&apk_dir, &signature, &ikm).map_err(ShieldError::from)?;
    add_cache_identity(&apk_dir, &cache_identity, runtime_selection.manifest_keys)
        .map_err(|error| diagnosed(error, FailureCode::ManifestRebuildFailed))?;
    if runtime_selection.memory_dex {
        add_memory_payload_metrics(&apk_dir, &cache_identity, runtime_selection.manifest_keys)
            .map_err(|error| diagnosed(error, FailureCode::ManifestRebuildFailed))?;
    }

    emit_progress(
        &on_progress,
        &cancel,
        ProgressStep::InjectRuntime,
        "注入Runtime库",
    )?;
    print_step("注入Runtime库");
    let injected_runtime =
        inject_runtime(&apk_dir, &runtime_resources, &input, &opts.excluded_abis)
            .map_err(|error| diagnosed(error, FailureCode::RuntimeInjectionFailed))?;
    print_success("Runtime库注入完成");

    emit_progress(&on_progress, &cancel, ProgressStep::Repack, "重打包APK")?;
    print_step("重打包APK");
    let candidate = work_dir.path().join("candidate.apk");
    rebuild_apk(&apk_dir, &unpacked, &opts.excluded_abis, &candidate)
        .map_err(|error| diagnosed(error, FailureCode::ApkRepackFailed))?;
    let input_size = fs::metadata(&input)
        .map_err(anyhow::Error::from)
        .map_err(ShieldError::from)?
        .len();
    let output_size = fs::metadata(&candidate)
        .map_err(anyhow::Error::from)
        .map_err(ShieldError::from)?
        .len();
    let ratio = 100.0 * output_size as f64 / input_size as f64;
    print_success(&format!(
        "APK重打包完成: {} -> {} ({:.1}%)",
        human_size(input_size),
        human_size(output_size),
        ratio
    ));

    emit_progress(&on_progress, &cancel, ProgressStep::AlignApk, "对齐APK数据")?;
    print_step("对齐APK数据");
    align_apk_with_native_packaging(&candidate, native_library_packaging(native_lib_policy))
        .map_err(|error| diagnosed(error, FailureCode::AlignmentFailed))?;
    verify_in_apk(&candidate, &injected_runtime)
        .map_err(|error| diagnosed(error, FailureCode::RuntimeInjectionFailed))?;
    print_success("APK数据对齐完成");

    check_cancel(&cancel)?;
    fs::rename(&candidate, &output).map_err(|error| {
        ShieldError::from(Diagnostic::from_io(&error).attach(anyhow::anyhow!(
            "加固产物写回输出失败；未替换已有输出或输入。"
        )))
    })?;
    Ok(())
}

fn absolute_path(path: &Path) -> std::result::Result<PathBuf, ShieldError> {
    std::path::absolute(path)
        .map(|resolved| crate::utils::strip_unc_prefix(&resolved))
        .map_err(|error| ShieldError::from(anyhow::Error::from(error)))
}

fn ensure_distinct_paths(input: &Path, output: &Path) -> std::result::Result<(), ShieldError> {
    let same = input == output
        || input
            .canonicalize()
            .ok()
            .is_some_and(|input| output.canonicalize().is_ok_and(|output| input == output));
    if same {
        return Err(ShieldError::ConfigError(
            "加固不能将输入 APK 自身作为输出，未启动流程或覆盖原包".to_string(),
        ));
    }
    Ok(())
}

fn output_parent(output: &Path) -> std::result::Result<&Path, ShieldError> {
    let parent = output.parent().ok_or_else(|| {
        ShieldError::ConfigError(format!("输出路径缺少父目录: {}", output.display()))
    })?;
    if !parent.is_dir() {
        return Err(ShieldError::ConfigError(format!(
            "输出目录不存在或不是目录: {}",
            parent.display()
        )));
    }
    if output.is_dir() {
        return Err(ShieldError::ConfigError(format!(
            "输出路径是目录，无法写入 APK: {}",
            output.display()
        )));
    }
    Ok(parent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::axml::test_support::meta_pairs_from_bytes;
    use crate::native::axml::AxmlDocument;
    use crate::EnvironmentPolicy;
    use std::env;
    use std::io::Read as _;
    use std::sync::Mutex;

    fn default_options(input: &Path, output: &Path, resources: Option<PathBuf>) -> ProtectOptions {
        ProtectOptions {
            excluded_abis: Vec::new(),
            input: input.to_path_buf(),
            output: output.to_path_buf(),
            apktool_path: None,
            resources_path: resources,
            apksigner_path: None,
            expected_output_cert_fingerprint: None,
            environment_policy: EnvironmentPolicy::Compatible,
        }
    }

    #[test]
    fn 输入输出相同时拒绝且不启动流程() {
        let dir = tempfile::tempdir().unwrap();
        let apk = dir.path().join("same.apk");
        fs::write(&apk, b"not-a-real-apk").unwrap();
        let error = protect_apk(
            &default_options(&apk, &apk, None),
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(matches!(error, ShieldError::ConfigError(_)));
        assert_eq!(fs::read(&apk).unwrap(), b"not-a-real-apk");
    }

    #[test]
    fn 输出目录不存在或为目录时提前拒绝() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.apk");
        fs::write(&input, b"placeholder").unwrap();

        let missing_parent = dir.path().join("missing/output.apk");
        let error = protect_apk(
            &default_options(&input, &missing_parent, None),
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(matches!(error, ShieldError::ConfigError(_)));

        let output_directory = dir.path().join("output-dir");
        fs::create_dir(&output_directory).unwrap();
        let error = protect_apk(
            &default_options(&input, &output_directory, None),
            |_| {},
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert!(matches!(error, ShieldError::ConfigError(_)));
    }

    #[test]
    #[ignore = "需 run-native-protect-e2e.sh 构建的夹具与真实壳资源"]
    fn e2e_native_protect_fixture() {
        let input = PathBuf::from(
            env::var_os("SHIELD_NATIVE_E2E_INPUT").expect("缺少 SHIELD_NATIVE_E2E_INPUT"),
        );
        let output = PathBuf::from(
            env::var_os("SHIELD_NATIVE_E2E_OUTPUT").expect("缺少 SHIELD_NATIVE_E2E_OUTPUT"),
        );
        let resources = PathBuf::from(
            env::var_os("SHIELD_NATIVE_E2E_RESOURCES").expect("缺少 SHIELD_NATIVE_E2E_RESOURCES"),
        );
        let stub_application = env::var("SHIELD_NATIVE_E2E_STUB_APPLICATION")
            .expect("缺少 SHIELD_NATIVE_E2E_STUB_APPLICATION");
        let original_application = env::var("SHIELD_NATIVE_E2E_ORIGINAL_APPLICATION")
            .expect("缺少 SHIELD_NATIVE_E2E_ORIGINAL_APPLICATION");
        let app_key =
            env::var("SHIELD_NATIVE_E2E_APP_KEY").expect("缺少 SHIELD_NATIVE_E2E_APP_KEY");
        let policy_key =
            env::var("SHIELD_NATIVE_E2E_POLICY_KEY").expect("缺少 SHIELD_NATIVE_E2E_POLICY_KEY");
        let cache_schema_key = env::var("SHIELD_NATIVE_E2E_CACHE_SCHEMA_KEY")
            .expect("缺少 SHIELD_NATIVE_E2E_CACHE_SCHEMA_KEY");
        let cache_count_key = env::var("SHIELD_NATIVE_E2E_CACHE_COUNT_KEY")
            .expect("缺少 SHIELD_NATIVE_E2E_CACHE_COUNT_KEY");
        let cache_root_key = env::var("SHIELD_NATIVE_E2E_CACHE_ROOT_KEY")
            .expect("缺少 SHIELD_NATIVE_E2E_CACHE_ROOT_KEY");
        let expected_policy =
            env::var("SHIELD_NATIVE_E2E_POLICY").unwrap_or_else(|_| "compatible".to_string());
        let expected_fingerprint =
            env::var("SHIELD_NATIVE_E2E_FINGERPRINT").expect("缺少 SHIELD_NATIVE_E2E_FINGERPRINT");
        let expected_extract = match env::var("SHIELD_NATIVE_E2E_EXTRACT")
            .unwrap_or_else(|_| "absent".to_string())
            .as_str()
        {
            "false" => Some(false),
            "true" => Some(true),
            "absent" => None,
            other => panic!("未知 SHIELD_NATIVE_E2E_EXTRACT: {other}"),
        };

        let mut opts = default_options(&input, &output, Some(resources));
        opts.expected_output_cert_fingerprint = Some(expected_fingerprint);
        opts.environment_policy = if expected_policy == "strict" {
            EnvironmentPolicy::Strict
        } else {
            EnvironmentPolicy::Compatible
        };
        let before = fs::read(&input).unwrap();
        let steps = Arc::new(Mutex::new(Vec::new()));
        let capture = steps.clone();
        protect_apk(
            &opts,
            move |event| capture.lock().unwrap().push(event.step),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(fs::read(&input).unwrap(), before, "输入 APK 不得被修改");
        assert_eq!(
            *steps.lock().unwrap(),
            vec![
                ProgressStep::CheckTools,
                ProgressStep::Unpack,
                ProgressStep::ModifyManifest,
                ProgressStep::ProcessDex,
                ProgressStep::InjectRuntime,
                ProgressStep::Repack,
                ProgressStep::AlignApk,
            ]
        );
        assert!(output.is_file(), "未生成加固输出");

        let file = fs::File::open(&output).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut manifest_bytes = Vec::new();
        archive
            .by_name("AndroidManifest.xml")
            .unwrap()
            .read_to_end(&mut manifest_bytes)
            .unwrap();
        let manifest = AxmlDocument::parse(&manifest_bytes).unwrap();
        assert_eq!(
            manifest.read_application_name().unwrap().as_deref(),
            Some(stub_application.as_str()),
            "application 名称未替换为壳 Application"
        );
        assert_eq!(
            manifest.read_application_component_factory().unwrap(),
            None,
            "普通路径应移除 appComponentFactory"
        );
        assert_eq!(
            manifest.read_extract_native_libs().unwrap(),
            expected_extract,
            "extractNativeLibs 策略被意外修改"
        );
        let pairs = meta_pairs_from_bytes(&manifest_bytes);
        assert_eq!(pairs.len(), 5, "保留字段与缓存身份数量不符: {pairs:?}");
        assert_eq!(pairs[0].0, app_key, "ORIGINAL_APPLICATION 字段名不符");
        assert_eq!(
            pairs[0].1, original_application,
            "ORIGINAL_APPLICATION 字段值不符"
        );
        assert_eq!(pairs[1].0, policy_key, "环境策略字段名不符");
        assert_eq!(pairs[1].1, expected_policy, "环境策略字段值不符");
        assert_eq!(pairs[2].0, cache_schema_key);
        assert_eq!(pairs[2].1, "1");
        assert_eq!(pairs[3].0, cache_count_key);
        assert_eq!(pairs[3].1, "1");
        assert_eq!(pairs[4].0, cache_root_key);
        assert_eq!(pairs[4].1.len(), 64);
        assert!(pairs[4]
            .1
            .chars()
            .all(|character| character.is_ascii_hexdigit()));

        // 阶段取消：回调在 ModifyManifest 时置位，后续阶段检查取消并保持既有输出不变。
        let cancelled_output = output.with_extension("cancelled.apk");
        fs::write(&cancelled_output, b"existing-output").unwrap();
        let mut cancel_opts =
            default_options(&input, &cancelled_output, opts.resources_path.clone());
        cancel_opts.expected_output_cert_fingerprint =
            opts.expected_output_cert_fingerprint.clone();
        cancel_opts.environment_policy = opts.environment_policy;
        let flag = Arc::new(AtomicBool::new(false));
        let trigger = flag.clone();
        let result = protect_apk(
            &cancel_opts,
            move |event| {
                if event.step == ProgressStep::ModifyManifest {
                    trigger.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
            flag,
        );
        assert!(matches!(result, Err(ShieldError::Cancelled)));
        assert_eq!(
            fs::read(&cancelled_output).unwrap(),
            b"existing-output",
            "取消后不得覆盖既有输出"
        );
        assert_eq!(
            fs::read(&input).unwrap(),
            before,
            "取消后输入 APK 不得被修改"
        );
    }
}
