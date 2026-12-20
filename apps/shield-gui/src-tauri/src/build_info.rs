#[cfg(not(target_os = "android"))]
use crate::app_paths::{find_apksigner_path, find_apktool_path};
use serde::Serialize;
use shield_core::utils::MIN_JAVA_MAJOR_VERSION;
#[cfg(not(target_os = "android"))]
use shield_core::utils::{java_command, probe_java_environment};
use std::fs;
use tauri::Manager;

#[derive(Serialize)]
pub(crate) struct BuildInfo {
    pub apktool_version: String,
    pub apksigner_version: String,
    pub java_version: String,
    pub java_ready: bool,
    pub keytool_ready: bool,
    pub java_major: Option<u32>,
    pub min_java_major: u32,
    /// 当前运行平台："android" 或 "desktop"；前端据此切换文件与输出语义。
    pub platform: String,
    /// 是否使用内置纯 Rust 原生工具链（Android 构建启用）。
    pub native_tools: bool,
    /// Android 应用导出目录；桌面为 None。
    pub exports_dir: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct AppInfo {
    pub version: String,
    pub git_hash: String,
    pub build_date: String,
}

pub(crate) fn get_app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        git_hash: option_env!("GIT_HASH").unwrap_or("dev").to_string(),
        build_date: option_env!("BUILD_DATE").unwrap_or("unknown").to_string(),
    }
}

pub(crate) fn get_build_info(app: tauri::AppHandle) -> BuildInfo {
    #[cfg(target_os = "android")]
    {
        let native_tools = shield_core::native_tools_enabled();
        let exports_dir = app
            .path()
            .app_data_dir()
            .ok()
            .map(|base| base.join("exports").to_string_lossy().to_string());
        return BuildInfo {
            apktool_version: if native_tools {
                "原生加固链".to_string()
            } else {
                "未启用".to_string()
            },
            apksigner_version: if native_tools {
                "apksig-rs 1.0.2".to_string()
            } else {
                "未启用".to_string()
            },
            java_version: if native_tools {
                "无需 Java（内置原生工具）".to_string()
            } else {
                "未启用原生工具".to_string()
            },
            java_ready: native_tools,
            keytool_ready: native_tools,
            java_major: None,
            min_java_major: MIN_JAVA_MAJOR_VERSION,
            platform: "android".to_string(),
            native_tools,
            exports_dir,
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        get_build_info_desktop(app)
    }
}

#[cfg(not(target_os = "android"))]
fn get_build_info_desktop(app: tauri::AppHandle) -> BuildInfo {
    let java_info = probe_java_environment();
    let java_version = java_info.version_label().to_string();
    let java_ready = java_info.java_ready();
    let java_path = java_info.java_path.clone();

    let apktool_version = find_apktool_path(&app)
        .and_then(|jar| {
            let java = java_path.as_ref()?;
            let path_str = jar.to_str()?.to_string();
            java_command(java)
                .args(["-jar", &path_str, "--version"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string()
                })
        })
        .unwrap_or_else(|| {
            if java_ready {
                "未找到".to_string()
            } else {
                format!("需要 Java {}+", MIN_JAVA_MAJOR_VERSION)
            }
        });

    let apksigner_version = find_apksigner_path(&app)
        .and_then(|jar| {
            let java = java_path.as_ref()?;
            let path_str = jar.to_str()?.to_string();
            java_command(java)
                .args(["-jar", &path_str, "--version"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string()
                })
        })
        .unwrap_or_else(|| {
            if java_ready {
                "未找到".to_string()
            } else {
                format!("需要 Java {}+", MIN_JAVA_MAJOR_VERSION)
            }
        });

    BuildInfo {
        apktool_version,
        apksigner_version,
        java_version,
        java_ready,
        keytool_ready: java_info.keytool_ready(),
        java_major: java_info.major_version,
        min_java_major: MIN_JAVA_MAJOR_VERSION,
        platform: "desktop".to_string(),
        native_tools: false,
        exports_dir: None,
    }
}

pub(crate) fn get_diagnostic_info(app: tauri::AppHandle) -> String {
    let app_info = get_app_info();
    let build_info = get_build_info(app.clone());
    let mut lines = vec![
        "Mocika Shield 诊断信息".to_string(),
        format!("版本: {}", app_info.version),
        format!("Git: {}", app_info.git_hash),
        format!("构建日期: {}", app_info.build_date),
        format!(
            "平台: {} / {}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    ];

    #[cfg(target_os = "android")]
    {
        let exports_dir_status = build_info
            .exports_dir
            .as_deref()
            .map(|value| dir_status(Some(std::path::PathBuf::from(value))))
            .unwrap_or_else(|| "无法定位".to_string());
        lines.extend([
            "运行时: Android 系统 WebView".to_string(),
            format!("原生工具链: {}", yes_no(build_info.native_tools)),
            format!("加固引擎: {}", build_info.apktool_version),
            format!("签名引擎: {}", build_info.apksigner_version),
            format!("Java 要求: 无需 Java"),
            format!("导出目录: {exports_dir_status}"),
        ]);
    }

    #[cfg(not(target_os = "android"))]
    {
        let config_dir_status = dir_status(app.path().app_config_dir().ok());
        let data_dir_status = dir_status(app.path().app_data_dir().ok());
        let apktool_status = tool_status(find_apktool_path(&app));
        let apksigner_status = tool_status(find_apksigner_path(&app));
        lines.extend([
            format!("Linux WebView: {}", crate::linux_webview::diagnostic()),
            format!("Java: {}", build_info.java_version),
            format!("Java 就绪: {}", yes_no(build_info.java_ready)),
            format!("keytool 就绪: {}", yes_no(build_info.keytool_ready)),
            format!("最低 Java 要求: {}", build_info.min_java_major),
            format!("apktool: {}", build_info.apktool_version),
            format!("apktool 文件: {apktool_status}"),
            format!("apksigner: {}", build_info.apksigner_version),
            format!("apksigner 文件: {apksigner_status}"),
            format!("配置目录: {config_dir_status}"),
            format!("数据目录: {data_dir_status}"),
        ]);
    }

    lines.push("说明: 诊断信息不包含 APK 路径、证书路径、密码或完整用户目录。".to_string());
    lines.join("\n")
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "是"
    } else {
        "否"
    }
}

fn tool_status(path: Option<std::path::PathBuf>) -> &'static str {
    if path.as_deref().is_some_and(|path| path.exists()) {
        "已找到"
    } else {
        "未找到"
    }
}

fn dir_status(path: Option<std::path::PathBuf>) -> String {
    let Some(path) = path else {
        return "无法定位".to_string();
    };

    match fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => match fs::write(path.join(".mocika-shield-diagnostic"), b"ok")
        {
            Ok(()) => {
                let _ = fs::remove_file(path.join(".mocika-shield-diagnostic"));
                "可读写".to_string()
            }
            Err(err) => format!("不可写: {err}"),
        },
        Ok(_) => "路径不是目录".to_string(),
        Err(err) => format!("不可用: {err}"),
    }
}
