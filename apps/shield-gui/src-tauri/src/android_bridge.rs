//! Android 壳层桥接：向系统查询真实安全区，供前端 CSS 变量使用。
//!
//! Android 15+ 强制 edge-to-edge 后，系统 WebView 的 `env(safe-area-inset-*)` 可能只报告刘海，
//! 不报告状态栏／导航栏。这里通过轻量 Kotlin 插件读取 `WindowInsets`，由前端写入
//! `--safe-area-inset-*`，避免顶部栏被状态栏遮挡。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct SafeAreaInsets {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

#[cfg(target_os = "android")]
mod android_impl {
    use super::SafeAreaInsets;
    use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
    use tauri::{Manager, Wry};

    pub(crate) struct AndroidBridge(pub(crate) PluginHandle<Wry>);

    pub(crate) fn init() -> TauriPlugin<Wry> {
        Builder::<Wry, ()>::new("shield-android")
            .setup(|app, api| {
                let handle = api
                    .register_android_plugin("dev.mocika.shield", "ShieldAndroidPlugin")
                    .map_err(|err| format!("注册 Android 插件失败: {err}"))?;
                app.manage(AndroidBridge(handle));
                Ok(())
            })
            .build()
    }

    pub(crate) async fn insets(app: &tauri::AppHandle<Wry>) -> Result<SafeAreaInsets, String> {
        let handle = {
            let bridge = app.state::<AndroidBridge>();
            bridge.0.clone()
        };
        tokio::task::spawn_blocking(move || {
            handle.run_mobile_plugin::<SafeAreaInsets>("getSafeAreaInsets", ())
        })
        .await
        .map_err(|err| format!("读取安全区失败: {err}"))?
        .map_err(|err| format!("读取安全区失败: {err}"))
    }
}

#[cfg(target_os = "android")]
pub(crate) use android_impl::init;

/// 非 Android 平台不启用壳层桥接；前端只在 Android 上调用该命令。
pub(crate) async fn get_insets(
    app: &tauri::AppHandle,
) -> Result<SafeAreaInsets, String> {
    #[cfg(target_os = "android")]
    {
        android_impl::insets(app).await
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(SafeAreaInsets::default())
    }
}
