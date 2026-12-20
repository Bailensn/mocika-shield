//! 纯 Rust 原生工具链：为 Android 端与原生回归提供不依赖 JVM 的 APK 检查、加固、签名与证书能力。
//!
//! 仅在启用 `native-tools` feature 时编译；桌面与 CLI 默认构建继续使用既有 Java 工具链路。
//! 模块边界：
//! - `axml`：二进制 AndroidManifest.xml 的解析与定点改写
//! - `manifest`：加固所需的 Manifest 语义（保留字段校验、application／meta-data 修改）
//! - `archive`：APK 条目解包、重打包与原压缩策略保留
//! - `protect`：原生加固流程编排
//! - `inspect`：原生预检与 APK 签名证书指纹
//! - `keystore`：JKS／PKCS12 读取、证书生成与指纹
//! - `signing`：原生 APK 签名

pub(crate) mod archive;
pub(crate) mod axml;
pub(crate) mod inspect;
pub(crate) mod keystore;
pub(crate) mod manifest;
pub(crate) mod protect;
pub(crate) mod signing;
