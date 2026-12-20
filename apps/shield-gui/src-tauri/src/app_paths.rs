use std::path::{Path, PathBuf};
use tauri::Manager;

pub(crate) fn application_paths(
    app: &tauri::AppHandle,
) -> Result<shield_services::paths::ApplicationPaths, String> {
    #[cfg(target_os = "android")]
    {
        // Android 没有桌面 XDG 目录；使用应用私有数据目录下的 config／data 子目录。
        let base = app
            .path()
            .app_data_dir()
            .map_err(|_| "无法定位应用数据目录".to_string())?;
        let base = strip_unc_prefix(base);
        return shield_services::paths::ApplicationPaths::from_directories(
            base.join("config"),
            base.join("data"),
        )
        .map_err(str::to_owned);
    }
    #[cfg(not(target_os = "android"))]
    {
        let actual = shield_services::paths::ApplicationPaths::from_directories(
            app.path()
                .app_config_dir()
                .map_err(|_| "无法定位应用配置目录".to_string())?,
            app.path()
                .app_data_dir()
                .map_err(|_| "无法定位应用数据目录".to_string())?,
        )
        .map_err(str::to_owned)?;
        let shared =
            shield_services::paths::ApplicationPaths::current_user().map_err(str::to_owned)?;
        if actual != shared {
            return Err("共享应用目录与桌面配置不一致，请检查应用标识".into());
        }
        Ok(shared)
    }
}

pub(crate) fn strip_unc_prefix(path: PathBuf) -> PathBuf {
    dunce::simplified(&path).to_path_buf()
}

fn resource_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().resource_dir().ok().map(strip_unc_prefix)
}

fn appimage_resource_dir() -> Option<PathBuf> {
    let appdir = std::env::var("APPDIR").ok()?;
    Some(PathBuf::from(appdir).join("usr/lib/MocikaShield"))
}

pub(crate) fn find_apktool_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        let _ = app;
        return None;
    }
    #[cfg(not(target_os = "android"))]
    for base in resource_dir(app).into_iter().chain(appimage_resource_dir()) {
        let p = base.join("tools/apktool.jar");
        if p.exists() {
            return Some(p);
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let dev = project_root_path().join("tools/apktool_3.0.1.jar");
        if dev.exists() {
            return Some(dev);
        }
        None
    }
}

pub(crate) fn find_resources_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    find_named_resources_path(app, "resources.zip")
}

pub(crate) fn find_named_resources_path(
    app: &tauri::AppHandle,
    file_name: &str,
) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        return copy_android_resource(app, file_name);
    }
    #[cfg(not(target_os = "android"))]
    {
        for base in resource_dir(app).into_iter().chain(appimage_resource_dir()) {
            let p = base.join("resources").join(file_name);
            if p.exists() {
                return Some(p);
            }
        }
        let dev = project_root_path()
            .join("shield-stub/build/outputs/resources")
            .join(file_name);
        if dev.exists() {
            return Some(dev);
        }
        None
    }
}

/// Android 上 Tauri 资源位于 APK assets；首次使用时按应用版本复制到私有缓存，供原生工具读取。
#[cfg(target_os = "android")]
fn copy_android_resource(app: &tauri::AppHandle, file_name: &str) -> Option<PathBuf> {
    use tauri_plugin_fs::FsExt;

    let base = app.path().app_data_dir().ok()?;
    let cache_dir = base
        .join("cache")
        .join("resources")
        .join(app.package_info().version.to_string());
    let target = cache_dir.join(file_name);
    if target.is_file() {
        return Some(target);
    }
    let resource_dir = app.path().resource_dir().ok()?;
    let asset = resource_dir.join("resources").join(file_name);
    let bytes = match app.fs().read(asset) {
        Ok(bytes) => bytes,
        Err(error) => {
            log::error!("读取 Android 资源 {file_name} 失败: {error}");
            return None;
        }
    };
    if let Err(error) = std::fs::create_dir_all(&cache_dir) {
        log::error!("创建 Android 资源缓存目录失败: {error}");
        return None;
    }
    let temp = cache_dir.join(format!("{file_name}.part"));
    if let Err(error) = std::fs::write(&temp, &bytes).and_then(|_| std::fs::rename(&temp, &target)) {
        let _ = std::fs::remove_file(&temp);
        log::error!("写入 Android 资源缓存 {file_name} 失败: {error}");
        return None;
    }
    Some(target)
}

pub(crate) fn find_apksigner_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        let _ = app;
        return None;
    }
    #[cfg(not(target_os = "android"))]
    {
        for base in resource_dir(app).into_iter().chain(appimage_resource_dir()) {
            let p = base.join("tools/apksigner.jar");
            if p.exists() {
                return Some(p);
            }
        }
        let dev = project_root_path().join("tools/apksigner.jar");
        if dev.exists() {
            return Some(dev);
        }
        None
    }
}

pub(crate) fn project_root_path() -> PathBuf {
    let current = strip_unc_prefix(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let mut path = current.clone();
    loop {
        if path.join("shield-stub").exists() && path.join("apps").exists() {
            return path;
        }
        if !path.pop() {
            break;
        }
    }
    current
}

pub(crate) fn parent_dir_string(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}
