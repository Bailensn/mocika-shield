import type { BuildInfo } from "@/lib/tauri";

/** 文件选择器导入类型，与后端 command import_picked_file 的 kind 参数保持一致。 */
export type PickedFileKind = "apk" | "keystore";

export type RuntimePlatform = "android" | "desktop";

/** 加固目标系统模式；Android 应用最低支持 SDK 28，不再提供 4.4 工控兼容模式。 */
export type ProtectRuntimeMode = "standard" | "android_api19";

/** Android 上强制标准运行时（忽略旧配置里的 android_api19）；桌面保留用户选择。 */
export function effectiveProtectRuntimeMode(androidPlatform: boolean, configured: ProtectRuntimeMode): ProtectRuntimeMode {
  return androidPlatform ? "standard" : configured;
}

/** BuildInfo 尚未返回时用 UA 兜底判断 Android，避免首屏闪现仅桌面适用的 Java 状态。 */
export function isAndroidUserAgent() {
  return typeof navigator !== "undefined" && navigator.userAgent.includes("Android");
}

/** 页面与 hook 统一的平台判定：BuildInfo 优先，未加载时退回 UA。 */
export function isAndroidPlatform(buildInfo: BuildInfo | null | undefined): boolean {
  if (buildInfo) {
    return buildInfo.platform === "android";
  }
  return isAndroidUserAgent();
}

/** 判断字符串是否已经是以 /、盘符或 UNC 开头的本机绝对路径。 */
export function isLocalAbsolutePath(path: string) {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\");
}

/** 根据文件选择器的过滤器判断导入类型：APK 走 "apk"，其余 keystore 走 "keystore"。 */
export function resolvePickedFileKind(
  filterName: string,
  extensions: string[],
  explicit?: PickedFileKind,
): PickedFileKind {
  if (explicit) {
    return explicit;
  }
  const normalized = extensions.map((ext) => ext.toLowerCase().replace(/^\./, ""));
  if (normalized.includes("apk") || filterName.toLowerCase().includes("apk")) {
    return "apk";
  }
  return "keystore";
}
