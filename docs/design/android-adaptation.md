# Android 应用适配

> 状态：已实现并验证（2026-12-20）。Android 原生 Compose 界面 + 纯 Rust 原生工具链；桌面 React GUI 保持不变。
> 目标：在 Android 设备上直接完成 APK 预检、加固、签名与证书管理，使用 Android 原生界面，不依赖 JDK／Android SDK，不启动 WebView。

## 1. 产品形态

Android 版本与桌面 GUI 共用同一仓库、同一套 Rust 原生工具链，但界面形态不同：

- 桌面 GUI：`apps/shield-gui`（Tauri v2 + React），继续使用 Java／apktool／apksigner／keytool 链路。
- Android 应用：同一仓库内新增原生 Android 入口（`apps/shield-gui/src-tauri/gen/android`），界面使用 **Jetpack Compose + Material 3**；后端通过 JNI 调用 `shield-core` 的 `native-tools` 与 `shield-services` 的证书库，不依赖 JVM。
- 应用标识：桌面保持 `dev.mocika.shield-gui`；Android 使用独立标识 `dev.mocika.shield`，由 `tauri.android.conf.json` 覆盖。
- Android 应用最低支持 Android 9（API 28）；不为更低版本 Android 做应用运行适配。Android 端只使用标准运行时，不提供“兼容 Android 4.4”目标模式；桌面与 CLI 原有兼容能力保持不变。
- 早期曾评估复用系统 WebView 加载 React 界面；按产品要求，最终 Android 界面改为 Compose 原生实现。Tauri Android Gradle 脚手架仅作为 Rust 交叉编译、JNI 库打包与资源注入的构建外壳，Tauri 运行时与系统 WebView 不会在 Android 上启动；桌面 React GUI 不受影响。

## 2. 为什么 Android 不使用 JVM 工具链

Android 设备默认没有可用 JDK，无法直接运行 `apktool.jar`、`apksigner.jar` 与 `keytool`。可选方案：

| 方案 | 结论 |
|------|------|
| 内置桌面 JRE | APK 体积与运行环境成本高，Android 私有目录执行限制多，不是本次方向 |
| 依赖 Termux／外部环境 | 不是可独立安装的应用能力，不采用 |
| 纯 Rust 原生路径 | 体积小、无额外运行时，符合本地离线工具定位；作为 Android 默认链路 |

原生路径只替换 Java 依赖环节，DEX 加密、壳资源注入、Native 别名、ZIP 对齐等继续复用 `shield-core` 现有纯 Rust 实现。桌面与 CLI 的 Java 链路保持不变，不因 Android 适配改变既有行为。

## 3. 原生工具链职责

Android 端（以及显式启用 `native-tools` 的测试构建）由 `shield-core` 的原生模块提供：

| 模块 | 职责 |
|------|------|
| AXML 读写 | 直接改写二进制 `AndroidManifest.xml`：设置 `application` 名称／`appComponentFactory`，追加保留字段 `meta-data`；保留原命名空间、资源映射和未知块 |
| 归档重打包 | 解包原 APK 条目、替换清单与 DEX、注入壳库、移除旧签名文件、按原压缩策略重建 ZIP，再交给现有对齐器处理 16 KB 对齐与 `extractNativeLibs` 策略 |
| 预检与证书指纹 | 使用纯 Rust 验签库读取 APK 签名证书与签名状态，复用现有 ZIP 预检事实 |
| 签名 | 使用纯 Rust 的 AOSP apksig 移植库完成 V1／V2／V3（以及可选 V4）签名，沿用现有暂存、回滚与输出语义 |
| 证书 | 读取 JKS／PKCS12、列出 Alias、读取证书 SHA-256 指纹；新建证书时生成 RSA 密钥与自签证书并写入 JKS／PKCS12 |

元数据类型契约：运行时通过 `Bundle.getInt` 读取 `rt.cache.schema` 与 `rt.cache.count`，因此原生 AXML 必须把它们写成整数类型（`TYPE_INT_DEC`），不能与普通文本元数据一样写成字符串；`rt.cache.root`、`rt.policy`、`rt.app`、`rt.factory`、`rt.payload.bytes` 仍为字符串。文本清单经 aapt2 编译时也会把纯数字 `android:value` 编译为整数，原生路径需保持同一类型语义。

不迁移的能力：apktool 的资源反编译／重编译。原生路径不反编译资源，只复制未修改资源条目；清单与资源表仍保持原 APK 的二进制结构。若输入存在原生路径不能安全处理的异常结构，明确失败并给出原因，不静默产出保护强度不同的 APK。

### 3.1 JKS／PKCS12 兼容边界

- JKS 容器由原生代码自行读写：Alias 使用 Java modified UTF-8（表情按 CESU-8 代理对），Store 摘要与私钥保护使用 UTF-16BE 密码变换；支持中文／表情 Alias 与中文／表情密码，可与 JDK 21 `keytool` 互操作。
- PKCS12 读取与写入使用 `p12-keystore`：不支持非 ASCII 密码与表情等补充平面 Alias；新建时明确拒绝并提示改用 JKS。读取含表情 Alias 的既有 PKCS12 时，库会回退使用证书 Subject 作为 Alias。PKCS12 只使用 Keystore 密码，忽略单独的 Key 密码。
- 证书类型按文件魔数自动识别；新建时严格使用所选类型。证书 Alias 保存前统一转为小写，查找不区分大小写。

## 4. Android 界面与流程

Jetpack Compose 界面包含四个页签：

| 页签 | 能力 |
|------|------|
| 加固 | 选择已签名 APK → 预检（签名状态、ABI、证书指纹）→ 选择兼容／严格环境策略 → 可选自动签名 → 执行原生加固 → 保存或安装产物 |
| 签名 | 选择任意 APK 与已保存证书 → 原生对齐、签名、复验 → 保存或安装产物 |
| 证书 | 新建 JKS／PKCS12 自签证书、导入既有 Keystore、设为默认、校验并读取 SHA-256 指纹、删除 |
| 关于 | 版本、界面形态、原生工具链、最低系统、导出／数据目录与安全提示 |

加固流程：

```text
系统文件选择器选择 APK（复制到应用私有目录）
  → 原生预检：ZIP、签名状态、Native ABI、证书 SHA-256
  → 读取壳资源（标准 resources.zip）
  → 原生加固：解包 → 改写 AXML → 校验壳类 → 打包 DEX → 注入壳库 → 重打包 → 对齐
  → 可选自动签名：校验证书指纹与原 APK 一致 → 原生签名并复验
  → 输出到应用导出目录 → 用户通过系统保存对话框另存，或直接调用系统安装器
```

Android 版不提供批量队列、应用分享、遥测或在线更新入口；这些能力仍保留在桌面版。Android 上不显示 Java／apktool／apksigner 状态，原生工具链就绪即视为可操作。

### 4.1 JNI 桥接

Kotlin 侧 `dev.mocika.shield.NativeBridge` 加载 `libmocika_shield_lib.so`，通过 JSON 字符串调用 Rust `android_jni.rs` 暴露的接口：

- `nativeInit`／`nativeAppInfo`：初始化应用目录、证书库、`TMPDIR`、壳资源路径；返回版本与导出目录。
- `nativeCheckApk`：原生预检与证书指纹。
- `nativeProtectApk`：原生加固；传入可选证书 ID 时校验指纹并自动签名。
- `nativeSignApk`：读取已保存证书并签名。
- `nativeListCertificates`／`nativeCreateCertificate`／`nativeImportCertificate`／`nativeDeleteCertificate`／`nativeSetDefaultCertificate`／`nativeVerifyCertificate`：证书管理。

`NativeBridge` 类名与方法名参与 JNI 符号解析，ProGuard 规则中显式保留。桌面构建不编译 `android_jni.rs`，桌面默认也不启用 `native-tools`。

### 4.2 界面细节

- 使用 Material 3 的 `Scaffold` + 顶部栏 + 底部导航栏，自动处理 state bar／navigation bar／刘海安全区；不再依赖 WebView 的 `env(safe-area-inset-*)`。
- 主题跟随系统深浅色；界面文案为中文。
- 长任务在 IO 线程执行，执行期间显示进度指示并禁止重复提交；失败信息以中文展示在页面内与 Snackbar。
- 证书创建／导入对话框包含密码输入、类型、Alias、DN、密钥位数、有效期与设为默认选项；密码仅在内存中传给 Rust，不写入日志或前端持久化状态。

## 5. Android 文件与路径

Android 端没有桌面路径语义，采用以下策略：

- 证书库：`<应用数据>/data/shield.db`；托管证书：`<应用数据>/data/keystores/`。
- 输入 APK：系统文件选择器返回 `content://`，复制到 `<应用数据>/work/imports/<uuid>/` 后进入原生流程。
- 导入 Keystore：复制到 `<应用数据>/data/imports/keystores/`，作为稳定引用保存；外部路径不会长期依赖临时 URI。
- 输出：写入 `<应用数据>/exports/`；完成后通过系统保存对话框写入用户选择的位置，或通过 FileProvider 交给系统安装器。
- 壳资源：标准 `resources.zip` 随 APK 打包，首次启动复制到 `<应用缓存>/resources/resources.zip` 供原生加固链读取；不打包 `resources-api19.zip`。
- 临时目录：原生初始化时把 `TMPDIR` 指向 `<应用缓存>/tmp`。
- 安装：申请 `REQUEST_INSTALL_PACKAGES`，首次使用引导用户到系统“安装未知应用”授权页；产物仅通过 `FileProvider` 临时授权给系统安装器。
- 升级／卸载：证书与配置保存在应用私有目录，卸载会清除；若要长期保留签名证书，应在创建／导入后自行备份 Keystore 并记住密码。

## 6. 构建与验证

Android 工作流 `.github/workflows/android.yml` 包含：

| 任务 | 内容 |
|------|------|
| `resources` | 构建标准壳资源 `resources.zip`（带 Gradle 依赖缓存与构建重试） |
| `native-tools` | 运行原生工具链单元测试、签名与证书 e2e、加固 e2e；用官方 `aapt2`／`apksigner`／`zipalign`／`keytool` 交叉校验 |
| `android-apk` | 使用 JDK 17、Android SDK 36、NDK `29.0.14206865`、Rust Android targets 与 `@tauri-apps/cli` 构建发布 APK（arm64 与 x86_64）；R8 压缩资源与代码，CI 临时生成发布签名密钥 |
| `android-smoke` | API 35 x86_64 模拟器安装 APK、启动主界面、确认进程与前台 Activity、截图并收集 logcat |

- Rust release 配置使用 `strip = "symbols"`、LTO、`opt-level = "z"` 与 `panic = "abort"`；debug 包未剥离调试信息，`.so` 体积很大（实测约 262 MB），release 包已缩小到 arm64 约 10.8 MB、x86_64 约 12.3 MB。分 ABI 发布 APK 约 17–18 MB；Compose 界面不启动 Tauri 运行时与 WebView，避免 WebView 相关运行时开销。
- 发布签名：当前 CI 每次生成临时 PKCS12 密钥并写入 `gen/android/keystore.properties`（不提交）；该密钥仅用于本次交付构建，后续升级需要相同签名密钥，生产发布应改为在 Secrets 中长期管理 Keystore。
- 原生工具链回归已通过：`native-tools` 任务中的单元测试、JKS／PKCS12 与签名 e2e、加固 e2e 均成功；并额外构建可启动 Smoke APK、用原生链加固并同证书重签。
- 模拟器冒烟已通过：Compose 版 x86_64 APK 可安装并启动到主界面；加固运行冒烟中，Smoke 基线包与加固包均输出 Application／Activity／第二 DEX 启动标记，首次启动与缓存命中二次启动均正常，无 `FATAL EXCEPTION`。这同时验证了缓存身份字段 `rt.cache.schema`、`rt.cache.count` 的整数类型契约，避免运行时 `Bundle.getInt` 回退为 `-1` 触发 C10。

### 6.1 本地构建（可选）

```bash
# 准备标准壳资源
make build-stub
# 构建原生工具链回归（Linux）
bash tests/scripts/run-native-sign-e2e.sh
bash tests/scripts/run-native-protect-e2e.sh
# 构建 Android 发布包（生成密钥见工作流步骤）
cd apps/shield-gui
npx tauri android build --apk --target aarch64 x86_64 --ci
```

Android 应用自身的编译、打包与模拟器验证以 CI 为准，不在手机上执行 Rust／Gradle 构建。

## 7. 兼容与安全边界

- 不改变 DEXB v5、签名绑定、壳资源协议、`extractNativeLibs` 与 16 KB 对齐规则。
- 不把 Android 原生路径描述为已替代 apktool 全量能力；异常资源／清单结构失败关闭。
- 自动签名要求所选证书指纹与原 APK 签名证书一致；不一致时预检／加固会明确拒绝，避免产出无法启动的包。
- 原生签名后再次用 apksig 验签并核对证书指纹；失败不覆盖旧产物。V4 附件（`.idsig`）由原生签名器生成，Android Compose 界面默认不启用 V4，也不提供 `.idsig` 保存入口。
- 不把证书密码、Keystore 密码写入日志、诊断信息或前端状态；Android 端只在内存与 Rust 证书库中使用密码。
- Android 应用不提供 Android 4.4 目标模式；桌面／CLI 原有的 Android 4.4 兼容能力不受影响，加固产物自身的 Android 版本兼容性由目标 APK 与所选方案决定，与应用 minSdk 独立。
- Android Compose 界面为 v1，尚未接入应用分享、遥测、更新检查、深色／语言手动切换与批量任务；这些能力仍由桌面 GUI／CLI 提供。Tauri Android 脚手架中的旧 WebView 相关代码暂未删除，但不会被 Compose 界面启动；后续可清理以进一步减小体积。
