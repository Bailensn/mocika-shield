//! 原生加固的 Manifest 语义：直接读写二进制 AndroidManifest.xml，保持与文本链路一致。
//!
//! 不反编译资源；仅按既有保留字段规则改写 `application` 属性并追加 `meta-data`。

use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

use crate::native::axml::{AxmlDocument, MetaDataValue, ATTR_APP_COMPONENT_FACTORY, ATTR_NAME};
use crate::protect::cache_identity::CacheIdentity;
use crate::protect::manifest::NativeLibPackagingPolicy;
use crate::protect::manifest_keys::ManifestKeys;
use crate::EnvironmentPolicy;

fn manifest_path(apk_dir: &Path) -> std::path::PathBuf {
    apk_dir.join("AndroidManifest.xml")
}

fn read_document(apk_dir: &Path) -> Result<AxmlDocument> {
    let path = manifest_path(apk_dir);
    let bytes = fs::read(&path).context("读取 AndroidManifest.xml 失败")?;
    AxmlDocument::parse(&bytes).context("解析二进制 AndroidManifest.xml 失败")
}

fn write_document(apk_dir: &Path, document: &AxmlDocument) -> Result<()> {
    let bytes = document
        .to_bytes()
        .context("序列化二进制 AndroidManifest.xml 失败")?;
    fs::write(manifest_path(apk_dir), bytes).context("写入 AndroidManifest.xml 失败")
}

/// 读取 `application` 的 `extractNativeLibs` 三态；无法识别时保留原打包策略。
pub(crate) fn read_native_lib_packaging_policy(apk_dir: &Path) -> Result<NativeLibPackagingPolicy> {
    let document = read_document(apk_dir)?;
    Ok(match document.read_extract_native_libs()? {
        Some(true) => NativeLibPackagingPolicy::Enabled,
        Some(false) => NativeLibPackagingPolicy::Disabled,
        None => NativeLibPackagingPolicy::Unspecified,
    })
}

fn reserved_keys(keys: &ManifestKeys) -> [&'static str; 7] {
    [
        keys.application,
        keys.policy,
        keys.factory,
        keys.cache_schema,
        keys.cache_count,
        keys.cache_root,
        keys.payload_bytes,
    ]
}

/// 与文本链路相同语义：检查保留字段、替换 application／组件工厂并写入原始值与策略。
pub(crate) fn modify_manifest(
    apk_dir: &Path,
    stub_app: &str,
    stub_component_factory: Option<&str>,
    environment_policy: EnvironmentPolicy,
    keys: &ManifestKeys,
) -> Result<()> {
    let mut document = read_document(apk_dir)?;
    document.ensure_reserved_meta_available(&reserved_keys(keys))?;

    // 原始 minSdk 只用于诊断记录；解析失败由后续清单处理或安全失败拦截。
    if let Ok(Some(min_sdk)) = document.read_min_sdk_version() {
        log::info!("原始 APK minSdkVersion: {min_sdk}");
    }
    let original_application = document
        .read_application_name()?
        .unwrap_or_else(|| "android.app.Application".to_string());
    log::info!("检测到原始 Application: {original_application}");
    // 仅在需要替换组件工厂时读取原值；普通路径直接移除工厂，不因异常类型阻断移除。
    let original_factory = if stub_component_factory.is_some() {
        document.read_application_component_factory()?
    } else {
        None
    };

    document.set_application_string_attribute("name", ATTR_NAME, stub_app)?;
    match stub_component_factory {
        Some(factory) => {
            document.set_application_string_attribute(
                "appComponentFactory",
                ATTR_APP_COMPONENT_FACTORY,
                factory,
            )?;
        }
        None => {
            document
                .remove_application_attribute("appComponentFactory", ATTR_APP_COMPONENT_FACTORY)?;
        }
    }

    let mut entries = vec![(keys.application, original_application.as_str())];
    if let Some(original) = original_factory.as_deref() {
        entries.push((keys.factory, original));
    }
    entries.push((keys.policy, environment_policy.as_str()));
    document.append_meta_data(&entries)?;
    write_document(apk_dir, &document)
}

/// 在 `application` 末尾追加缓存身份字段；与文本链路保持同一写入顺序。
pub(crate) fn add_cache_identity(
    apk_dir: &Path,
    identity: &CacheIdentity,
    keys: &ManifestKeys,
) -> Result<()> {
    let mut document = read_document(apk_dir)?;
    document.ensure_reserved_meta_available(&[
        keys.cache_schema,
        keys.cache_count,
        keys.cache_root,
    ])?;
    let count = u32::try_from(identity.dex_count).context("DEX 数量超出元数据整数范围")?;
    // DexCache 通过 Bundle.getInt 读取 schema/count，必须写入 AXML 整数类型，否则运行时回退为 -1。
    let entries = [
        (keys.cache_schema, MetaDataValue::Integer(identity.schema)),
        (keys.cache_count, MetaDataValue::Integer(count)),
        (keys.cache_root, MetaDataValue::Text(identity.root_sha256.as_str())),
    ];
    document.append_meta_data_values(&entries)?;
    write_document(apk_dir, &document)
}

/// 内存 DEX 候选路径的载荷预算字段；原生加固当前拒绝该候选，保留实现以维持语义一致。
pub(crate) fn add_memory_payload_metrics(
    apk_dir: &Path,
    identity: &CacheIdentity,
    keys: &ManifestKeys,
) -> Result<()> {
    let mut document = read_document(apk_dir)?;
    document.ensure_reserved_meta_available(&[keys.payload_bytes])?;
    let value = format!("bytes:{}", identity.total_dex_bytes);
    document.append_meta_data(&[(keys.payload_bytes, value.as_str())])?;
    write_document(apk_dir, &document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::axml::test_support::{
        android_boolean, android_reference, android_string, element, meta_data,
        meta_pairs_from_bytes, plain_string, TestAttribute, TestElement, TestManifest,
    };
    use crate::protect::manifest_keys::{CURRENT, LEGACY};

    const ATTR_EXTRACT_NATIVE_LIBS: u32 = 0x0101_04ea;

    fn app_manifest(attributes: Vec<TestAttribute>, children: Vec<TestElement>) -> TestManifest {
        TestManifest::new(element(
            "manifest",
            vec![plain_string("package", "dev.mocika.shield.fixture")],
            vec![element("application", attributes, children)],
        ))
    }

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn install(dir: &Path, manifest: TestManifest) {
        manifest.write_to(&dir.join("AndroidManifest.xml"));
    }

    #[test]
    fn 读取_extract_native_libs_三态与字符串值() {
        let cases = vec![
            (None, NativeLibPackagingPolicy::Unspecified),
            (
                Some(android_boolean(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    false,
                )),
                NativeLibPackagingPolicy::Disabled,
            ),
            (
                Some(android_boolean(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    true,
                )),
                NativeLibPackagingPolicy::Enabled,
            ),
            (
                Some(android_string(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    "false",
                )),
                NativeLibPackagingPolicy::Disabled,
            ),
            (
                Some(android_string(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    "true",
                )),
                NativeLibPackagingPolicy::Enabled,
            ),
            (
                Some(android_string(
                    "extractNativeLibs",
                    ATTR_EXTRACT_NATIVE_LIBS,
                    "unknown",
                )),
                NativeLibPackagingPolicy::Unspecified,
            ),
        ];
        for (attribute, expected) in cases {
            let dir = temp_dir();
            let attributes = attribute.into_iter().collect::<Vec<_>>();
            install(dir.path(), app_manifest(attributes, vec![]));
            assert_eq!(
                read_native_lib_packaging_policy(dir.path()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn 修改清单替换名称移除工厂并注入原始应用与策略() {
        let dir = temp_dir();
        install(
            dir.path(),
            app_manifest(
                vec![
                    android_string("name", ATTR_NAME, "dev.demo.OldApplication"),
                    android_boolean("extractNativeLibs", ATTR_EXTRACT_NATIVE_LIBS, false),
                    android_string(
                        "appComponentFactory",
                        ATTR_APP_COMPONENT_FACTORY,
                        "androidx.core.app.CoreComponentFactory",
                    ),
                ],
                vec![],
            ),
        );
        modify_manifest(
            dir.path(),
            "dev.mocika.shield.StubApp",
            None,
            EnvironmentPolicy::Compatible,
            &LEGACY,
        )
        .unwrap();

        let bytes = fs::read(dir.path().join("AndroidManifest.xml")).unwrap();
        let document = AxmlDocument::parse(&bytes).unwrap();
        assert_eq!(
            document.read_application_name().unwrap().as_deref(),
            Some("dev.mocika.shield.StubApp")
        );
        assert_eq!(document.read_extract_native_libs().unwrap(), Some(false));
        assert_eq!(document.read_application_component_factory().unwrap(), None);
        assert_eq!(
            meta_pairs_from_bytes(&bytes),
            vec![
                (
                    LEGACY.application.to_string(),
                    "dev.demo.OldApplication".to_string()
                ),
                (LEGACY.policy.to_string(), "compatible".to_string()),
            ]
        );
        assert_eq!(
            read_native_lib_packaging_policy(dir.path()).unwrap(),
            NativeLibPackagingPolicy::Disabled
        );
    }

    #[test]
    fn 严格策略与当前协议字段正确写入() {
        let dir = temp_dir();
        install(
            dir.path(),
            app_manifest(
                vec![android_string("name", ATTR_NAME, "dev.demo.App")],
                vec![],
            ),
        );
        modify_manifest(
            dir.path(),
            "msk.StubApp",
            None,
            EnvironmentPolicy::Strict,
            &CURRENT,
        )
        .unwrap();
        let bytes = fs::read(dir.path().join("AndroidManifest.xml")).unwrap();
        assert_eq!(
            meta_pairs_from_bytes(&bytes),
            vec![
                (CURRENT.application.to_string(), "dev.demo.App".to_string()),
                (CURRENT.policy.to_string(), "strict".to_string()),
            ]
        );
    }

    #[test]
    fn 内存候选替换组件工厂并保存原值() {
        let dir = temp_dir();
        install(
            dir.path(),
            app_manifest(
                vec![
                    android_string("name", ATTR_NAME, "dev.demo.App"),
                    android_string(
                        "appComponentFactory",
                        ATTR_APP_COMPONENT_FACTORY,
                        "androidx.core.app.CoreComponentFactory",
                    ),
                ],
                vec![],
            ),
        );
        modify_manifest(
            dir.path(),
            "msk.StubApp",
            Some("msk.StubFactory"),
            EnvironmentPolicy::Compatible,
            &CURRENT,
        )
        .unwrap();
        let bytes = fs::read(dir.path().join("AndroidManifest.xml")).unwrap();
        let document = AxmlDocument::parse(&bytes).unwrap();
        assert_eq!(
            document
                .read_application_component_factory()
                .unwrap()
                .as_deref(),
            Some("msk.StubFactory")
        );
        assert_eq!(
            meta_pairs_from_bytes(&bytes),
            vec![
                (CURRENT.application.to_string(), "dev.demo.App".to_string()),
                (
                    CURRENT.factory.to_string(),
                    "androidx.core.app.CoreComponentFactory".to_string()
                ),
                (CURRENT.policy.to_string(), "compatible".to_string()),
            ]
        );

        let no_factory_dir = temp_dir();
        install(
            no_factory_dir.path(),
            app_manifest(
                vec![android_string("name", ATTR_NAME, "dev.demo.App")],
                vec![],
            ),
        );
        modify_manifest(
            no_factory_dir.path(),
            "msk.StubApp",
            Some("msk.StubFactory"),
            EnvironmentPolicy::Compatible,
            &CURRENT,
        )
        .unwrap();
        let bytes = fs::read(no_factory_dir.path().join("AndroidManifest.xml")).unwrap();
        let document = AxmlDocument::parse(&bytes).unwrap();
        assert_eq!(
            document
                .read_application_component_factory()
                .unwrap()
                .as_deref(),
            Some("msk.StubFactory")
        );
        assert_eq!(
            meta_pairs_from_bytes(&bytes),
            vec![
                (CURRENT.application.to_string(), "dev.demo.App".to_string()),
                (CURRENT.policy.to_string(), "compatible".to_string()),
            ]
        );
    }

    #[test]
    fn 保留字段占用时拒绝且不改写清单() {
        let dir = temp_dir();
        install(
            dir.path(),
            app_manifest(
                vec![android_string("name", ATTR_NAME, "dev.demo.App")],
                vec![meta_data(LEGACY.application, "occupied")],
            ),
        );
        let path = dir.path().join("AndroidManifest.xml");
        let before = fs::read(&path).unwrap();
        let error = modify_manifest(
            dir.path(),
            "dev.mocika.shield.StubApp",
            None,
            EnvironmentPolicy::Compatible,
            &LEGACY,
        )
        .unwrap_err();
        assert!(error.to_string().contains("已占用"));
        assert_eq!(fs::read(&path).unwrap(), before);

        let cache_dir = temp_dir();
        install(
            cache_dir.path(),
            app_manifest(vec![], vec![meta_data(CURRENT.cache_schema, "9")]),
        );
        let cache_path = cache_dir.path().join("AndroidManifest.xml");
        let before = fs::read(&cache_path).unwrap();
        let identity = CacheIdentity {
            schema: 1,
            dex_count: 1,
            total_dex_bytes: 16,
            root_sha256: "a".repeat(64),
        };
        let error = add_cache_identity(cache_dir.path(), &identity, &CURRENT).unwrap_err();
        assert!(error.to_string().contains("已占用"));
        assert_eq!(fs::read(&cache_path).unwrap(), before);
    }

    #[test]
    fn 追加缓存身份并保持写入顺序() {
        let dir = temp_dir();
        install(
            dir.path(),
            app_manifest(
                vec![android_string("name", ATTR_NAME, "dev.demo.App")],
                vec![],
            ),
        );
        modify_manifest(
            dir.path(),
            "dev.mocika.shield.StubApp",
            None,
            EnvironmentPolicy::Compatible,
            &CURRENT,
        )
        .unwrap();
        let identity = CacheIdentity {
            schema: 1,
            dex_count: 2,
            total_dex_bytes: 1234,
            root_sha256: "a".repeat(64),
        };
        add_cache_identity(dir.path(), &identity, &CURRENT).unwrap();
        let bytes = fs::read(dir.path().join("AndroidManifest.xml")).unwrap();
        assert_eq!(
            meta_pairs_from_bytes(&bytes),
            vec![
                (CURRENT.application.to_string(), "dev.demo.App".to_string()),
                (CURRENT.policy.to_string(), "compatible".to_string()),
                (CURRENT.cache_schema.to_string(), "1".to_string()),
                (CURRENT.cache_count.to_string(), "2".to_string()),
                (CURRENT.cache_root.to_string(), "a".repeat(64)),
            ]
        );
    }

    #[test]
    fn 内存候选写入载荷大小元数据() {
        let dir = temp_dir();
        install(dir.path(), app_manifest(vec![], vec![]));
        let identity = CacheIdentity {
            schema: 1,
            dex_count: 2,
            total_dex_bytes: 118_489_088,
            root_sha256: "b".repeat(64),
        };
        add_memory_payload_metrics(dir.path(), &identity, &CURRENT).unwrap();
        let bytes = fs::read(dir.path().join("AndroidManifest.xml")).unwrap();
        assert_eq!(
            meta_pairs_from_bytes(&bytes),
            vec![(
                CURRENT.payload_bytes.to_string(),
                "bytes:118489088".to_string()
            )]
        );
    }

    #[test]
    fn 应用名称或组件工厂非字符串时安全失败且不改写() {
        let dir = temp_dir();
        install(
            dir.path(),
            app_manifest(
                vec![android_reference("name", ATTR_NAME, 0x7f01_0001)],
                vec![],
            ),
        );
        let path = dir.path().join("AndroidManifest.xml");
        let before = fs::read(&path).unwrap();
        let error = modify_manifest(
            dir.path(),
            "dev.mocika.shield.StubApp",
            None,
            EnvironmentPolicy::Compatible,
            &CURRENT,
        )
        .unwrap_err();
        assert!(error.to_string().contains("不是字符串类型"));
        assert_eq!(fs::read(&path).unwrap(), before);

        let factory_dir = temp_dir();
        install(
            factory_dir.path(),
            app_manifest(
                vec![android_reference(
                    "appComponentFactory",
                    ATTR_APP_COMPONENT_FACTORY,
                    0x7f01_0002,
                )],
                vec![],
            ),
        );
        let factory_path = factory_dir.path().join("AndroidManifest.xml");
        let before = fs::read(&factory_path).unwrap();
        let error = modify_manifest(
            factory_dir.path(),
            "msk.StubApp",
            Some("msk.StubFactory"),
            EnvironmentPolicy::Compatible,
            &CURRENT,
        )
        .unwrap_err();
        assert!(error.to_string().contains("不是字符串类型"));
        assert_eq!(fs::read(&factory_path).unwrap(), before);
    }
}
