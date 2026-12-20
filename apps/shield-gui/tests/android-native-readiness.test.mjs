import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { readFileSync } from "node:fs";
import { URL } from "node:url";
import test from "node:test";
import ts from "typescript";

// 与现有 Node 测试共用执行方式：转译纯 TS 模块，不引入测试框架或启动桌面程序。
function moduleUrl(source) {
  const code = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2020 },
  }).outputText;
  return `data:text/javascript;base64,${Buffer.from(code).toString("base64")}`;
}

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const translations = moduleUrl(`${read("../src/lib/i18n.ts")}\nexport { dict };`);
const { dict, t, tf } = await import(translations);
const javaSource = read("../src/lib/java.ts").replace('from "@/lib/i18n"', `from "${translations}"`);
const { getJavaStatusText, getProtectJavaError, getSignJavaError, getAliasJavaError } = await import(moduleUrl(javaSource));
const { effectiveProtectRuntimeMode, isAndroidPlatform, isLocalAbsolutePath, resolvePickedFileKind } = await import("../src/lib/platform.ts");
const { androidSignedOutputPath, resolveAndroidSignOutput } = await import("../src/lib/path.ts");
const { applySafeAreaCssVars, clearSafeAreaCssVars, normalizeSafeAreaInsets, SAFE_AREA_CSS_VARS } = await import("../src/lib/safe-area.ts");

const androidBuild = {
  platform: "android",
  native_tools: true,
  exports_dir: "/data/user/0/dev.mocika.shield/files/exports",
  apktool_version: "",
  apksigner_version: "",
  java_version: "",
  java_ready: false,
  keytool_ready: false,
  java_major: null,
  min_java_major: 17,
};

const desktopBuild = {
  platform: "desktop",
  native_tools: false,
  exports_dir: null,
  apktool_version: "3.0.1",
  apksigner_version: "0.9",
  java_version: "1.8.0",
  java_ready: true,
  keytool_ready: false,
  java_major: 8,
  min_java_major: 8,
};

test("中英文 i18n 键集合保持一致，Android 新文案两段均有", () => {
  assert.deepEqual(Object.keys(dict.zh).sort(), Object.keys(dict.en).sort());
  const keys = [
    "openNavMenu",
    "tapSelectApk",
    "fileImportFailed",
    "platform",
    "androidWebView",
    "nativeTools",
    "nativeToolsReadyDetail",
    "androidAboutHint",
    "androidUpdateUnavailable",
    "appExportDirectory",
    "exportDirectoryUnavailable",
    "androidExportHint",
    "androidSignOutputHint",
    "saveApk",
    "savingApk",
    "exportApkSaved",
    "exportApkCancelled",
    "exportApkFailed",
    "refreshRuntimeInfo",
    "refreshingRuntimeInfo",
    "androidStandardRuntimeHint",
  ];
  for (const key of keys) {
    assert.ok(dict.zh[key], `缺少中文文案：${key}`);
    assert.ok(dict.en[key], `缺少英文文案：${key}`);
  }
  for (const locale of ["zh", "en"]) {
    assert.match(tf(locale, "exportApkSaved", { location: "Download/app.apk" }), /Download\/app\.apk/);
    // Android 上不再出现 4.4 工控兼容模式说明，避免误导用户以为可以选择。
    assert.doesNotMatch(t(locale, "androidStandardRuntimeHint"), /4\.4/);
    assert.doesNotMatch(t(locale, "androidAboutHint"), /4\.4/);
  }
});

for (const locale of ["zh", "en"]) {
  test(`${locale}：原生工具链就绪时不再要求 Java/keytool，状态显示为原生工具`, () => {
    const status = getJavaStatusText(locale, androidBuild);
    assert.match(status, locale === "zh" ? /原生工具/ : /Native tools/);
    assert.equal(getProtectJavaError(locale, androidBuild, false), "");
    assert.equal(getProtectJavaError(locale, androidBuild, true), "");
    assert.equal(getSignJavaError(locale, androidBuild), "");
    assert.equal(getAliasJavaError(locale, androidBuild), "");
    // 环境探测尚未完成时仍拦截，避免在工具链未确认前启动任务。
    assert.notEqual(getProtectJavaError(locale, null, true), "");
    assert.notEqual(getSignJavaError(locale, null), "");
  });

  test(`${locale}：桌面构建保持原有 Java/keytool 判定`, () => {
    assert.match(getJavaStatusText(locale, desktopBuild), /Java|keytool/);
    assert.equal(getProtectJavaError(locale, desktopBuild, false), "");
    assert.equal(getSignJavaError(locale, desktopBuild), "");
    assert.match(getProtectJavaError(locale, desktopBuild, true), /keytool/);
    assert.match(getAliasJavaError(locale, desktopBuild), /keytool/);
    const noJava = { ...desktopBuild, java_ready: false, java_major: null };
    assert.notEqual(getProtectJavaError(locale, noJava, false), "");
  });
}

test("平台判定优先 BuildInfo，选择器导入类型按过滤器区分", () => {
  assert.equal(isAndroidPlatform(androidBuild), true);
  assert.equal(isAndroidPlatform(desktopBuild), false);
  assert.equal(resolvePickedFileKind("APK", ["apk"]), "apk");
  assert.equal(resolvePickedFileKind("Keystore", ["jks", "keystore", "p12", "pfx", "bks"]), "keystore");
  assert.equal(resolvePickedFileKind("APK", ["apk"], "keystore"), "keystore");
});

test("Android 强制标准运行时，忽略旧配置里的 4.4 兼容模式；桌面保留双模式", () => {
  assert.equal(effectiveProtectRuntimeMode(true, "android_api19"), "standard");
  assert.equal(effectiveProtectRuntimeMode(true, "standard"), "standard");
  assert.equal(effectiveProtectRuntimeMode(false, "android_api19"), "android_api19");
  assert.equal(effectiveProtectRuntimeMode(false, "standard"), "standard");
});

test("安全区数据归一化与 CSS 变量写入/清理", () => {
  assert.deepEqual(normalizeSafeAreaInsets({ top: 24, right: 0, bottom: 16, left: 0 }), { top: 24, right: 0, bottom: 16, left: 0 });
  assert.deepEqual(normalizeSafeAreaInsets({ top: 24.126, right: 1, bottom: 2, left: 3 }), { top: 24.13, right: 1, bottom: 2, left: 3 });
  for (const bad of [
    null,
    undefined,
    {},
    { top: 24, right: 0, bottom: 16 },
    { top: -1, right: 0, bottom: 0, left: 0 },
    { top: Number.NaN, right: 0, bottom: 0, left: 0 },
    { top: "x", right: 0, bottom: 0, left: 0 },
  ]) {
    assert.equal(normalizeSafeAreaInsets(bad), null);
  }

  const values = {};
  const root = {
    style: {
      setProperty(name, value) { values[name] = value; },
      removeProperty(name) { delete values[name]; },
    },
  };
  applySafeAreaCssVars({ top: 24, right: 1, bottom: 16, left: 2 }, root);
  assert.deepEqual(values, {
    [SAFE_AREA_CSS_VARS.top]: "24px",
    [SAFE_AREA_CSS_VARS.right]: "1px",
    [SAFE_AREA_CSS_VARS.bottom]: "16px",
    [SAFE_AREA_CSS_VARS.left]: "2px",
  });
  clearSafeAreaCssVars(root);
  assert.deepEqual(values, {});
});

test("Android 安全区桥接：仅 Android 调用命令，事件驱动刷新且失败静默", () => {
  const tauri = read("../src/lib/tauri.ts");
  assert.match(tauri, /getSafeAreaInsets: \(\) => invoke<SafeAreaInsets>\("get_safe_area_insets"\)/);
  const hook = read("../src/hooks/use-android-safe-area-insets.ts");
  assert.match(hook, /if \(!isAndroid\) \{\s*return;/);
  assert.match(hook, /api\.getSafeAreaInsets\(\)/);
  assert.match(hook, /normalizeSafeAreaInsets\(raw\)/);
  assert.match(hook, /applySafeAreaCssVars\(insets\)/);
  assert.match(hook, /addEventListener\("resize"/);
  assert.match(hook, /addEventListener\("orientationchange"/);
  assert.match(hook, /addEventListener\("focus"/);
  assert.match(hook, /addEventListener\("visibilitychange"/);
  assert.match(hook, /catch \{/);
  const app = read("../src/App.tsx");
  assert.match(app, /useAndroidSafeAreaInsets\(isAndroid\)/);
  const css = read("../src/styles.css");
  assert.match(css, /--app-safe-top: var\(--safe-area-inset-top, env\(safe-area-inset-top, 0px\)\)/);
});

test("Android URI 与本地路径区分，避免对本机路径重复导入", () => {
  assert.equal(isLocalAbsolutePath("/data/user/0/dev.mocika.shield/files/exports/a.apk"), true);
  assert.equal(isLocalAbsolutePath("C:\\Users\\demo\\a.apk"), true);
  assert.equal(isLocalAbsolutePath("content://com.android.providers.downloads.documents/document/1"), false);
  assert.equal(isLocalAbsolutePath("file:///storage/emulated/0/Download/a.apk"), false);
});

test("Android 签名输出：默认落到导出目录，相对名解析到导出目录，绝对路径原样保留", () => {
  const exportsDir = "/data/user/0/dev.mocika.shield/files/exports";
  const apk = "/data/user/0/dev.mocika.shield/files/work/imports/uuid/app.apk";
  assert.equal(androidSignedOutputPath(apk, exportsDir), `${exportsDir}/app_signed.apk`);
  assert.equal(androidSignedOutputPath(apk, ""), "");

  assert.deepEqual(resolveAndroidSignOutput("", apk, exportsDir), { path: `${exportsDir}/app_signed.apk`, error: null });
  assert.deepEqual(resolveAndroidSignOutput("  release  ", apk, exportsDir), { path: `${exportsDir}/release.apk`, error: null });
  assert.deepEqual(resolveAndroidSignOutput("release.APK", apk, exportsDir), { path: `${exportsDir}/release.APK`, error: null });
  assert.deepEqual(resolveAndroidSignOutput("/tmp/custom.apk", apk, exportsDir), { path: "/tmp/custom.apk", error: null });
  assert.deepEqual(resolveAndroidSignOutput("sub/release.apk", apk, exportsDir), { path: "", error: "invalid" });
  assert.deepEqual(resolveAndroidSignOutput("../release.apk", apk, exportsDir), { path: "", error: "invalid" });
  assert.deepEqual(resolveAndroidSignOutput("release", apk, ""), { path: "", error: "missing_dir" });
});

test("加固/签名/证书调用点统一通过 openFileDialog 封装并处理导入失败", () => {
  const tauri = read("../src/lib/tauri.ts");
  assert.match(tauri, /platform: RuntimePlatform/);
  assert.match(tauri, /native_tools: boolean/);
  assert.match(tauri, /exports_dir: string \| null/);
  assert.match(tauri, /invoke<string>\("import_picked_file", \{ uri, kind \}\)/);
  assert.match(tauri, /invoke<ExportApkResult>\("export_apk", \{ path \}\)/);
  assert.match(tauri, /if \(!isAndroidRuntime\(\) \|\| isLocalAbsolutePath\(picked\)\)/);
  assert.match(tauri, /api\.importPickedFile\(picked, resolvePickedFileKind\(filterName, extensions, kind\)\)/);

  const protectHook = read("../src/hooks/use-protect-workflow.ts");
  assert.match(protectHook, /openFileDialog\("APK", \["apk"\]\)/);
  assert.match(protectHook, /fileImportFailed/);
  assert.match(protectHook, /isAndroidPlatform\(buildInfo\)/);
  assert.match(protectHook, /buildInfo\?\.exports_dir/);
  assert.match(protectHook, /exportsDirectoryMissing/);
  assert.match(protectHook, /!androidPlatform && outputDirectoryMode === "fixed" && !fixedOutputDirectory/);
  assert.match(protectHook, /const intermediateOutput = joinPath\(outputDirectory, protectedOutputFilename\(input, false\)\)/);
  // Android 强制标准运行时：旧配置 android_api19 不得进入预检与加固请求。
  assert.match(protectHook, /effectiveProtectRuntimeMode\(androidPlatform, runtimeMode\)/);
  assert.match(protectHook, /api\.checkApk\(path, effectiveRuntimeMode, autoSignCertificateId\)/);
  assert.match(protectHook, /unsignedOutput,\s*effectiveRuntimeMode,/);
  assert.match(protectHook, /runtimeMode: effectiveRuntimeMode/);

  const signHook = read("../src/hooks/use-sign-workflow.ts");
  assert.match(signHook, /resolveAndroidSignOutput\(outputPath, apkPath, androidExportsDir\)/);
  assert.match(signHook, /outputPath: resolvedOutputPath \|\| null/);
  assert.match(signHook, /deleteFile\(`\$\{resolvedOutputPath\}\.idsig`\)/);
  assert.match(signHook, /fileImportFailed/);

  const certPage = read("../src/pages/certificates-page.tsx");
  assert.match(certPage, /openFileDialog\("Keystore", \["jks", "keystore", "p12", "pfx", "bks"\], undefined, "keystore"\)/);
  assert.match(certPage, /fileImportFailed/);
});

test("加固页 Android 固定导出目录且完成态保存 APK；桌面保留在文件夹中显示", () => {
  const page = read("../src/pages/protect-page.tsx");
  assert.match(page, /appExportDirectory/);
  assert.match(page, /!isAndroid && !locked/);
  assert.match(page, /saveApk/);
  assert.match(page, /exportApk/);
  assert.match(page, /api\.showInFolder\(workflow\.output\)/);
  assert.match(page, /workflow\.exportsDirectoryMissing/);
  assert.match(page, /min-h-full px-4 py-5 sm:px-6 sm:py-7 lg:px-10 lg:py-9/);
  assert.doesNotMatch(page, /px-10 py-9/);
  // 4.4 引导文案只允许在桌面出现；Android 不展示该 guidance。
  assert.match(page, /!isAndroid && minSdk !== null/);
  assert.doesNotMatch(page, /"runtimeAndroid44/);

  const panel = read("../src/components/app/protect-configuration-panel.tsx");
  assert.match(panel, /isAndroid \?/);
  assert.match(panel, /appExportDirectory/);
  assert.match(panel, /sourceDirectory/);
  assert.match(panel, /fixedDirectory/);
  assert.match(panel, /app-sheet-safe/);
  // Android 分支不出现 4.4 选项或相关文案；桌面分支保留原双模式设置。
  const androidBranches = [...panel.matchAll(/isAndroid \? \(([\s\S]*?)\) : \(/g)].map((match) => match[1]);
  assert.ok(androidBranches.length >= 2, "应同时存在目标系统与保存位置的 Android 分支");
  for (const branch of androidBranches) {
    assert.doesNotMatch(branch, /runtimeAndroid44|android_api19/);
  }
  assert.match(androidBranches[0], /androidStandardRuntimeHint/);
  assert.match(androidBranches[1], /exportDirectoryUnavailable/);
  assert.match(panel, /<option value="android_api19">\{t\(locale, "runtimeAndroid44"\)\}<\/option>/);
  assert.match(panel, /guidance=\{isAndroid \? undefined : runtimeModeGuidance\}/);
});

test("签名页 Android 保存 APK 且提示相对名落点；桌面仍为在文件夹中显示", () => {
  const page = read("../src/pages/sign-page.tsx");
  assert.match(page, /saveApk/);
  assert.match(page, /api\.showInFolder\(resolvedOutputPath\)/);
  assert.match(page, /androidSignOutputHint/);
  assert.match(page, /outputError/);
  assert.match(page, /min-h-full px-4 py-5 sm:px-6 sm:py-7 lg:px-10 lg:py-9/);
  assert.doesNotMatch(page, /px-10 py-9/);
});

test("关于页 Android 展示平台与原生工具，隐藏 Java/apktool/apksigner 缺失状态", () => {
  const card = read("../src/components/app/about-info-card.tsx");
  assert.match(card, /isAndroidPlatform\(buildInfo\)/);
  assert.match(card, /androidWebView/);
  assert.match(card, /nativeToolsReadyDetail|getJavaStatusText/);
  assert.match(card, /androidAboutHint/);
  const androidBranch = card.slice(card.indexOf("isAndroid ? ("), card.indexOf(") : (", card.indexOf("isAndroid ? (")));
  assert.doesNotMatch(androidBranch, /apktool|apksigner/);
  const hook = read("../src/hooks/use-about-page.ts");
  assert.match(hook, /androidUpdateUnavailable/);
  const page = read("../src/pages/about-page.tsx");
  assert.match(page, /px-4 py-6 sm:items-center sm:px-8 sm:py-12/);
});

test("移动端顶部栏提供菜单入口、自动收起侧边栏并启用安全区", () => {
  const app = read("../src/App.tsx");
  assert.match(app, /<AppMobileHeader locale=\{locale\} title=\{pageTitles\[page\]\} \/>/);
  assert.match(app, /app-viewport app-safe-area/);
  assert.match(app, /if \(sidebarIsMobile\) \{\s*setOpenMobile\(false\);/);
  assert.match(app, /position=\{isMobile \? "top-center" : "top-right"\}/);

  const header = read("../src/components/app/mobile-header.tsx");
  assert.match(header, /<SidebarTrigger/);
  assert.match(header, /md:hidden/);
  assert.match(header, /openNavMenu/);

  const html = read("../index.html");
  assert.match(html, /viewport-fit=cover/);

  const css = read("../src/styles.css");
  assert.match(css, /--safe-area-inset-top/);
  assert.match(css, /env\(safe-area-inset-top, 0px\)/);
  assert.match(css, /\.app-overlay/);
  assert.match(css, /\.app-modal-shell/);
  assert.match(css, /\.app-fixed-bottom-right/);
  assert.match(css, /\.app-sheet-safe/);
});

test("窄屏页面 padding、弹框滚动与错误报告悬浮层适配", () => {
  const certPage = read("../src/pages/certificates-page.tsx");
  assert.match(certPage, /min-h-full px-4 py-5 sm:px-6 sm:py-7 lg:px-8 lg:py-8/);
  assert.match(certPage, /app-modal-shell/);
  assert.match(certPage, /overflow-y-auto overscroll-contain/);
  assert.match(certPage, /sm:grid-cols-\[minmax\(0,1fr\)_108px\]/);
  assert.match(certPage, /sm:grid-cols-\[minmax\(0,1fr\)_132px\]/);

  const settings = read("../src/pages/settings-page.tsx");
  assert.match(settings, /px-4 py-6 sm:px-6 sm:py-8 lg:px-8 lg:py-10/);

  const errorDialog = read("../src/components/app/error-report-dialog.tsx");
  assert.match(errorDialog, /app-fixed-bottom-right/);
  assert.doesNotMatch(errorDialog, /fixed inset-0/);
  assert.match(errorDialog, /overflow-y-auto overscroll-contain/);

  const common = read("../src/components/app/common.tsx");
  assert.match(common, /min-w-\[12rem\] flex-1/);
  assert.match(common, /whitespace-pre-wrap break-words/);
  assert.match(common, /w-full rounded-\[14px\]/);
});
