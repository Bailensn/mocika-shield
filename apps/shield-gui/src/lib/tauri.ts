import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import {
  isAndroidUserAgent,
  isLocalAbsolutePath,
  resolvePickedFileKind,
  type PickedFileKind,
  type RuntimePlatform,
} from "@/lib/platform";

export type SignConfig = {
  keystore_path?: string | null;
  key_alias?: string | null;
  auto_sign_enabled: boolean;
  ks_type?: string | null;
  sign_v1: boolean;
  sign_v2: boolean;
  sign_v3: boolean;
  sign_v4: boolean;
};

export type ThemeMode = "system" | "light" | "dark";

export type AppConfig = {
  locale: "zh" | "en" | string;
  theme_mode: ThemeMode | string;
  telemetry_enabled: boolean;
  protect_defaults?: ProtectDefaults;
};

export type ProtectDefaults = {
  runtime_mode: "standard" | "android_api19";
  environment_policy: "compatible" | "strict";
  sign_after_protect: boolean | null;
  certificate_id: string | null;
  output_directory_mode: "source" | "fixed";
  fixed_output_directory: string;
};

export type CertificateRecord = {
  id: string;
  name: string;
  source_type: "managed" | "external" | string;
  keystore_path: string;
  key_alias: string;
  ks_type: "JKS" | "PKCS12" | string;
  sign_v1: boolean;
  sign_v2: boolean;
  sign_v3: boolean;
  sign_v4: boolean;
  auto_sign_enabled: boolean;
  note: string;
  is_default: boolean;
  created_at: number;
  updated_at: number;
  last_verified_at?: number | null;
  last_verify_status: "unknown" | "success" | "failed" | string;
  last_verify_message?: string | null;
};

export type CertificateUpsertInput = {
  id?: string | null;
  name: string;
  source_type: "managed" | "external" | string;
  keystore_path: string;
  keystore_password: string;
  key_alias: string;
  key_password: string;
  ks_type?: "JKS" | "PKCS12" | string | null;
  sign_v1: boolean;
  sign_v2: boolean;
  sign_v3: boolean;
  sign_v4: boolean;
  auto_sign_enabled: boolean;
  note: string;
  set_as_default: boolean;
  copy_keystore_to_managed: boolean;
  managed_file_name?: string | null;
};

export type CertificateValidationInput = {
  keystore_path: string;
  keystore_password: string;
  key_alias: string;
  ks_type?: "JKS" | "PKCS12" | string | null;
};

export type CertificateValidationResult = {
  valid: boolean;
  aliases: string[];
  resolved_alias?: string | null;
  message?: string | null;
};

export type CreateManagedCertificateInput = {
  name: string;
  file_name: string;
  key_alias: string;
  keystore_password: string;
  key_password: string;
  ks_type?: "JKS" | "PKCS12" | string | null;
  sign_v1: boolean;
  sign_v2: boolean;
  sign_v3: boolean;
  sign_v4: boolean;
  auto_sign_enabled: boolean;
  note: string;
  set_as_default: boolean;
  dname: string;
  validity_days: number;
  key_size: number;
};

export type ApkCheckResult = {
  verdict: "ready" | "warning" | "blocked";
  checks: ApkPreflightCheck[];
  facts: ApkPreflightFacts;
  error_code?: "inspection_failed" | "certificate_unreadable" | string | null;
  error?: string | null;
};

export type ApkPreflightCheck = {
  code: string;
  severity: "ready" | "warning" | "blocked";
  detail?: string | null;
};

export type ApkPreflightFacts = {
  apk_size: number;
  dex_count: number;
  dex_total_size: number;
  native_library_count: number;
  compressed_native_library_count: number;
  native_abis: string[];
  min_sdk?: number | null;
  target_sdk?: number | null;
  extract_native_libs?: boolean | null;
  split_name?: string | null;
  uses_http_legacy?: boolean;
};

export type CertCompareResult = {
  matches: boolean;
  apk_fingerprint?: string | null;
  ks_fingerprint?: string | null;
  error?: string | null;
};

export type UpdateCheckResult = {
  has_update: boolean;
  latest_version?: string | null;
  release_url?: string | null;
  update_level?: "patch" | "minor" | "major" | string | null;
};

export type AppInfo = {
  version: string;
  git_hash: string;
  build_date: string;
};

export type BuildInfo = {
  apktool_version: string;
  apksigner_version: string;
  java_version: string;
  java_ready: boolean;
  keytool_ready: boolean;
  java_major?: number | null;
  min_java_major: number;
  /** 运行平台：Android 使用系统 WebView 与原生工具链，桌面保持 Java 链路。 */
  platform: RuntimePlatform;
  /** 原生工具链（纯 Rust）是否已编入并可用；Android 构建应为 true。 */
  native_tools: boolean;
  /** Android 应用导出目录（绝对路径）；缺失或不可用时为 null。桌面通常为 null。 */
  exports_dir: string | null;
};

/** 导出 APK 的结果；取消时 cancelled 为 true，成功时尽量回填 name / location。 */
export type ExportApkResult = {
  cancelled: boolean;
  name?: string;
  location?: string;
};

/** Android 原生返回的安全区（CSS px）；桌面不调用该命令。 */
export type SafeAreaInsets = {
  top: number;
  right: number;
  bottom: number;
  left: number;
};

export type TaskKind = "protect" | "sign";
export type TaskStatus = "running" | "succeeded" | "failed" | "cancelled";

export type TaskLog = {
  timestamp_ms: number;
  step: string;
  level: "info" | "error";
  message: string;
};

export type TaskSnapshot = {
  task_id: string;
  kind: TaskKind;
  status: TaskStatus;
  current_step: string;
  input_path: string;
  output_path: string;
  started_at_ms: number;
  finished_at_ms?: number | null;
  logs: TaskLog[];
  error?: string | null;
};

export type DragDropPayload = {
  paths?: string[];
};

export type { SharingChoice, SharingInspection } from "./application-sharing-state";
import type { SharingChoice, SharingInspection } from "./application-sharing-state";

// 记录最近一次 BuildInfo 平台：文件选择器封装可能在 BuildInfo 返回前就触发，
// 此时用 UA 兜底；一旦拿到后端平台信息，以它为准。
let runtimePlatform: RuntimePlatform | null = null;

function isAndroidRuntime() {
  if (runtimePlatform) {
    return runtimePlatform === "android";
  }
  return isAndroidUserAgent();
}

export const api = {
  inspectApplicationSharing: (path: string) => invoke<SharingInspection | null>("inspect_application_sharing", { path }),
  releaseApplicationInspection: (inspectionId: string) => invoke<void>("release_application_inspection", { inspectionId }),
  saveApplicationSharing: (inspectionId: string, enabled: boolean) => invoke<void>("save_application_sharing", { inspectionId, enabled }),
  checkApk: (path: string, runtimeMode: "standard" | "android_api19", certificateId?: string | null) =>
    invoke<ApkCheckResult>("check_apk", { path, runtimeMode, certificateId: certificateId ?? null }),
  protectApk: (taskId: string, input: string, output: string, runtimeMode: "standard" | "android_api19", environmentPolicy: "compatible" | "strict", signedOutput?: string | null, certificateId?: string | null, excludedAbis: string[] = [], sharing: SharingChoice | null = null) =>
    invoke<void>("protect_apk", {
      request: {
        taskId,
        sharing,
        input,
        output,
        signedOutput: signedOutput ?? null,
        apktoolPath: null,
        runtimeMode,
        environmentPolicy,
        excludedAbis,
        certificateId: certificateId ?? null,
      },
    }),
  cancelProtect: () => invoke<void>("cancel_protect"),
  checkFileExists: (path: string) => invoke<boolean>("check_file_exists", { path }),
  showInFolder: (path: string) => invoke<void>("show_in_folder", { path }),
  deleteFile: (path: string) => invoke<void>("delete_file", { path }),
  getAppConfig: () => invoke<AppConfig>("get_app_config"),
  saveAppConfig: (config: Partial<AppConfig>) => invoke<void>("save_app_config", { config }),
  saveProtectDefaults: (defaults: Partial<ProtectDefaults>) => invoke<void>("save_protect_defaults", { defaults }),
  listCertificates: () => invoke<CertificateRecord[]>("list_certificates"),
  saveCertificate: (input: CertificateUpsertInput) =>
    invoke<CertificateRecord>("save_certificate", { input }),
  validateCertificate: (input: CertificateValidationInput) =>
    invoke<CertificateValidationResult>("validate_certificate", { input }),
  setDefaultCertificate: (id: string) =>
    invoke<void>("set_default_certificate", { id }),
  deleteCertificate: (id: string, removeKeystoreFile: boolean) =>
    invoke<CertificateRecord[]>("delete_certificate", { id, removeKeystoreFile }),
  verifyCertificate: (id: string) =>
    invoke<CertificateRecord>("verify_certificate", { id }),
  createManagedCertificate: (input: CreateManagedCertificateInput) =>
    invoke<CertificateRecord>("create_managed_certificate_command", { input }),
	  signApk: (args: {
	    taskId: string;
	    apkPath: string;
	    outputPath?: string | null;
	    apksignerPath?: string | null;
	    certificateId: string;
	    sharing?: SharingChoice | null;
	  }) => invoke<void>("sign_apk", { request: args }),
  getLatestTask: (kind: TaskKind) => invoke<TaskSnapshot | null>("get_latest_task", { kind }),
  listKeystoreAliases: (keystorePath: string, ksPass: string, ksType: string) =>
    invoke<string[]>("list_keystore_aliases", { keystorePath, ksPass, ksType }),
	  compareCertFingerprints: (args: {
	    apkPath: string;
	    certificateId: string;
	  }) => invoke<CertCompareResult>("compare_cert_fingerprints", args),
  checkUpdate: (force: boolean) => invoke<UpdateCheckResult>("check_update", { force }),
  syncTelemetry: () => invoke<void>("sync_telemetry"),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  dismissUpdate: (version: string) => invoke<void>("dismiss_update", { version }),
  getDismissedVersion: () => invoke<string | null>("get_dismissed_version"),
  getAppInfo: () => invoke<AppInfo>("get_app_info"),
  getBuildInfo: async () => {
    const info = await invoke<BuildInfo>("get_build_info");
    if (info.platform === "android" || info.platform === "desktop") {
      runtimePlatform = info.platform;
    }
    return info;
  },
  getDiagnosticInfo: () => invoke<string>("get_diagnostic_info"),
  importPickedFile: (uri: string, kind: PickedFileKind) =>
    invoke<string>("import_picked_file", { uri, kind }),
  exportApk: (path: string) => invoke<ExportApkResult>("export_apk", { path }),
  getSafeAreaInsets: () => invoke<SafeAreaInsets>("get_safe_area_insets"),
};

/**
 * 选择单个文件。
 * 桌面端保持原有行为；Android 上系统选择器返回 content:// / file://，
 * 这里自动调用 import_picked_file 复制到应用私有目录并返回稳定本地路径。
 * 导入失败会抛出错误，由调用方提示，避免静默无响应。
 */
export async function openFileDialog(
  filterName: string,
  extensions: string[],
  defaultPath?: string,
  kind?: PickedFileKind,
) {
  const result = await open({
    multiple: false,
    defaultPath,
    filters: [{ name: filterName, extensions }],
  });
  const picked = Array.isArray(result) ? result[0] ?? null : result ?? null;
  if (!picked) {
    return null;
  }
  if (!isAndroidRuntime() || isLocalAbsolutePath(picked)) {
    return picked;
  }
  // Android 系统选择器返回的是 URI，复制到应用私有目录后再进入既有路径语义。
  return api.importPickedFile(picked, resolvePickedFileKind(filterName, extensions, kind));
}

export async function openDirectoryDialog(defaultPath?: string) {
  const result = await open({ directory: true, multiple: false, defaultPath });
  if (Array.isArray(result)) return result[0] ?? null;
  return result ?? null;
}

export function onTauriEvent<T>(event: string, handler: (payload: T) => void) {
  return listen<T>(event, (e) => handler(e.payload));
}

export type { UnlistenFn, PickedFileKind };
