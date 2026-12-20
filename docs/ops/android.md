# Android 应用指南

Android 版是独立安装的原生应用：界面使用 Jetpack Compose，后端使用纯 Rust 原生工具链与证书库，不需要 Java、keytool 或 Android SDK。

![Android Compose 加固页](../assets/screenshots/android-compose.png)

## 1. 下载与安装

Android 工作流按设备架构分别产出两个 APK：

| 文件 | 适用设备 |
|------|----------|
| `Mocika-Shield-arm64-v8a.apk` | 绝大多数现代 Android 手机／平板（64 位 ARM） |
| `Mocika-Shield-x86_64.apk` | x86_64 模拟器、部分 x86_64 平板／设备 |

- 最低支持 Android 9（API 28）；应用本身不为更低版本 Android 做适配。
- 从对应工作流运行页面下载 `android-apk-arm64` 或 `android-apk-x86_64` 产物。
- 首次安装需允许浏览器／文件管理器“安装未知应用”；应用内安装产物时也会引导开启该权限。
- 当前 CI 发布签名使用每次构建临时生成的密钥，只适合测试／体验；不同 CI 构建的 APK 签名不同，覆盖安装旧版会提示签名不一致，需先卸载旧版（会清除应用内证书数据，请先备份 Keystore）。后续升级必须使用相同签名密钥，正式发布请配置固定的发布 Keystore。

## 2. 首次使用

1. 打开 **证书** 页：
   - 已有发布用 Keystore：选择“导入 Keystore”，填写类型、Alias、Keystore 密码和 Key 密码（JKS 可留空复用 Keystore 密码）。
   - 没有证书：选择“新建证书”，填写名称、Alias、密码、主题 DN、RSA 位数与有效期。默认签名方案为 V1／V2／V3，V4 关闭。
2. 打开 **加固** 页：
   - 点击“选择 APK”，通过系统文件选择器选取一份**已签名且未加固**的 APK；应用会把它复制到私有目录并执行预检。
   - 选择运行环境策略：兼容模式（推荐）仅执行原有反调试检查；严格模式额外拦截 Root／调试等环境。
   - 如需加固后直接得到可安装包，开启“加固后自动签名”并选择与原 APK 签名证书一致的证书；否则关闭自动签名，之后到 **签名** 页补签。
   - 点击“开始加固”。完成后可“保存 APK”（通过系统保存对话框，通常可选下载目录）或“安装 APK”（调用系统安装器）。
3. 如只临时签名一个已有包，直接使用 **签名** 页即可。

产物默认写入应用导出目录：

- 加固：`<导出目录>/<原文件名>_protected.apk`
- 加固并自动签名：`<导出目录>/<原文件名>_protected_signed.apk`
- 独立签名：`<导出目录>/<原文件名>_signed.apk`

## 3. 自动签名与证书绑定

- 加固产物与原 APK 的签名证书绑定；**换证书重签会导致应用无法启动**。
- 开启自动签名时，应用会读取所选证书的 SHA-256 指纹并与原 APK 校验；不一致时在加固开始前拒绝，并提示选择与原 APK 相同的证书。
- 自动签名失败时，加固产物（未签名）仍会保留在导出目录并显示路径；可到“签名”页选择该产物补签。
- Android 版不提供 .idsig 保存；签名默认启用 V1／V2／V3。

## 4. 证书与格式兼容边界

- 证书与密码保存在应用私有数据库 `<数据目录>/data/shield.db`，托管证书在 `<数据目录>/data/keystores/`；密码使用既有加密格式落盘，不会显示在日志或页面摘要中。
- 导入的 Keystore 会复制到 `<数据目录>/data/imports/keystores/` 并记录稳定路径；删除外部导入证书记录时不会删除已复制的文件。
- 从系统文件选择器导入的 APK 会复制到 `<数据目录>/work/imports/`；原始内容 URI 不长期保存。
- **JKS**：支持中文／表情 Alias 与密码，与 JDK 21 `keytool` 互操作。
- **PKCS12**：仅支持 ASCII 密码；Alias 不支持表情等补充平面字符（新建时会拒绝并建议改用 JKS）；读取含表情 Alias 的既有 PKCS12 时会回退到证书 Subject 作为 Alias。PKCS12 只使用 Keystore 密码。
- Alias 保存前统一小写，查找不区分大小写；若导入时留空 Alias，且文件中只有一个可用 Alias，会自动识别。

## 5. 数据位置与卸载

- 应用标识：`dev.mocika.shield`。
- 证书库、托管证书、导入文件与导出产物都在应用私有目录；**卸载应用会清除全部数据**。请自行备份 Keystore 并记住密码。
- 应用不申请全盘存储权限；仅通过系统文件选择器读写用户选择的位置。
- 应用申请 `REQUEST_INSTALL_PACKAGES` 仅用于启动系统安装器安装加固／签名产物。

## 6. 从源码构建

Android 构建在 CI（Ubuntu）执行，不在手机上做 Rust／Gradle／APK 打包。工作流：[`.github/workflows/android.yml`](../../.github/workflows/android.yml)。

| 任务 | 作用 |
|------|------|
| `resources` | 构建标准壳资源 `resources.zip` |
| `native-tools` | 原生工具链单元测试、签名／证书 e2e、加固 e2e（官方工具交叉校验） |
| `android-apk` | 构建发布 APK（`arm64-v8a` 与 `x86_64` 分开），R8 压缩，CI 临时签名 |
| `android-smoke` | API 35 x86_64 模拟器安装、启动、截图与 logcat 检查 |

关键命令（在仓库根目录执行）：

```bash
# 原生工具链回归
bash tests/scripts/run-native-sign-e2e.sh
bash tests/scripts/run-native-protect-e2e.sh

# Android 构造（需要 JDK 17、Android SDK 36、NDK 29、Rust Android targets）
cd apps/shield-gui
npm ci
npx tauri android build --apk --split-per-abi --target aarch64 x86_64 --ci
```

- 发布签名材料由 `gen/android/keystore.properties` 提供（已在 `.gitignore` 中忽略）；CI 在构建前生成临时 PKCS12 密钥并写入该文件。
- 壳资源通过 Tauri Android 工程作为打包外壳注入 APK assets；Android 入口 `MainActivity` 为 Jetpack Compose，不启动 Tauri 运行时或 WebView。
- Rust release profile 已配置 `strip = "symbols"`、LTO、`opt-level = "z"`、`panic = "abort"`；实测 release `.so` 为 arm64 约 10.8 MB、x86_64 约 12.3 MB，debug 未剥离版本会达到数百 MB，不要交付 debug 包。
- 实测分 ABI 发布 APK 体积：arm64 约 17 MB、x86_64 约 18 MB；Gradle 输出位于 `app/build/outputs/apk/arm64/release/app-arm64-release.apk` 与 `app/build/outputs/apk/x86_64/release/app-x86_64-release.apk`。

## 7. 模拟器冒烟

`android-smoke` 任务使用 API 35 x86_64 镜像，分两部分验证：

1. **Android 应用冒烟**：安装 x86_64 应用 APK，确认进程存活、`dev.mocika.shield/.MainActivity` 位于前台、无 `FATAL EXCEPTION`，并保存截图与 logcat。
2. **加固产物运行冒烟**：`native-tools` 任务先用原生加固链保护可启动的 Smoke 测试 APK（含 Application、Activity、多 DEX 与 `extractNativeLibs=false`），同证书重签并导出基线／加固两个 APK；模拟器先安装基线确认可启动，再同签名覆盖安装加固包，分别验证首次启动与缓存命中二次启动，要求同时观察到 `MOCIKA_SMOKE_APPLICATION_OK`、`MOCIKA_SMOKE_ACTIVITY_OK`、`MOCIKA_SMOKE_SECONDARY_OK`，并检查无 `FATAL EXCEPTION`。日志与截图归入 `android-smoke-artifacts`。

模拟器只覆盖安装与启动冒烟；完整业务功能、厂商系统与升级场景仍需真机验收。

当前已验证结果：原生工具链单元测试／签名 e2e／加固 e2e 通过；加固产物运行冒烟中，Smoke 基线 APK 与加固 APK 均正常输出 Application、Activity 与第二 DEX 启动标记，二次启动（缓存命中）同样通过；Compose 应用在 API 35 x86_64 模拟器上可安装、启动并保持前台。正式发布前仍建议在真实设备上验证目标应用的业务功能。

## 8. 常见问题

| 现象 | 处理 |
|------|------|
| 安装时提示“未知来源” | 在系统设置中允许当前文件管理器／浏览器安装未知应用，或应用内按提示开启对应权限 |
| 加固后安装启动即闪退 | 确认自动签名证书与原 APK 证书一致；换证书重签会因签名绑定导致无法启动，请使用原证书重新签名。若日志出现 `SecurityException: C10` 或 `Unable to instantiate application msk.t`，说明使用了旧版原生清单写入逻辑（缓存字段被写成字符串）；请更新到修复后的应用并**重新加固**旧包 |
| 自动签名失败 | 检查所选证书 Alias、密码与类型；未签名加固产物仍在导出目录，可到“签名”页补签 |
| 新建 PKCS12 提示密码或别名不支持 | 密码改用 ASCII；Alias 改用 BMP 字符，或改用 JKS |
| 导入 Keystore 提示 Alias 不存在 | 确认 Alias 拼写，或留空让应用在唯一 Alias 时自动识别；可在桌面版先用 keytool 查看 Alias |
| 保存 APK 后找不到文件 | 保存对话框中选择的位置由系统文件管理器管理；导出目录中的原产物仍在应用私有目录，可重新保存 |
| 卸载后证书丢失 | 应用私有目录随卸载删除；请提前备份 Keystore 文件并记录密码 |

更多架构与边界见[Android 适配设计](../design/android-adaptation.md)。
