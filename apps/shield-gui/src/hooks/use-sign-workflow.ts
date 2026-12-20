import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useApplicationSharing } from "@/hooks/use-application-sharing";
import { androidSignedOutputPath, isApk, resolveAndroidSignOutput, signedOutputPath } from "@/lib/path";
import { t, type Locale } from "@/lib/i18n";
import { getSignJavaError } from "@/lib/java";
import { notifyError, notifySuccess } from "@/lib/notify";
import { isAndroidPlatform } from "@/lib/platform";
import {
  api,
  onTauriEvent,
  openFileDialog,
  type BuildInfo,
  type CertificateRecord,
  type DragDropPayload,
  type TaskSnapshot,
} from "@/lib/tauri";

export type SignState = "idle" | "signing" | "done" | "failed";

export function useSignWorkflow({
  active,
  locale,
  certificate,
  buildInfo,
}: {
  active: boolean;
  locale: Locale;
  certificate: CertificateRecord | null;
  buildInfo: BuildInfo | null;
}) {
  const [apkPath, setApkPath] = useState("");
  const [outputPath, setOutputPath] = useState("");
  const [outputEdited, setOutputEdited] = useState(false);
  const [state, setState] = useState<SignState>("idle");
  const [error, setError] = useState("");
  const [dragActive, setDragActive] = useState(false);
  const [currentStep, setCurrentStep] = useState("");
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [finishedAt, setFinishedAt] = useState<number | null>(null);
  const [taskCertificate, setTaskCertificate] = useState<CertificateRecord | null>(null);
  const taskId = useRef<string | null>(null);
  const taskLocked = useRef(false);
  const sharing = useApplicationSharing(apkPath);

  const activeCertificate = taskCertificate ?? certificate;
  // Android 默认输出到应用导出目录，桌面保持原 signedOutputPath 行为。
  const androidPlatform = isAndroidPlatform(buildInfo);
  const androidExportsDir = androidPlatform ? (buildInfo?.exports_dir ?? "").trim() : "";
  const exportsDirectoryMissing = androidPlatform && !androidExportsDir;
  const buildDefaultOutput = useCallback((apk: string) => {
    if (!apk) return "";
    if (!androidPlatform) return signedOutputPath(apk);
    return androidExportsDir ? androidSignedOutputPath(apk, androidExportsDir) : "";
  }, [androidExportsDir, androidPlatform]);

  const applySelectedApk = useCallback((path: string) => {
    setApkPath(path);
    setOutputPath(buildDefaultOutput(path));
    setOutputEdited(false);
    setState("idle");
    setError("");
  }, [buildDefaultOutput]);

  // APK 变更或 BuildInfo 晚到时补算默认输出；用户手动编辑后不再覆盖。
  useEffect(() => {
    if (!apkPath || outputEdited || taskLocked.current) return;
    setOutputPath(buildDefaultOutput(apkPath));
  }, [apkPath, buildDefaultOutput, outputEdited]);

  useEffect(() => {
    const unlisten = onTauriEvent<TaskSnapshot>("task-state", (payload) => {
      if (payload.kind !== "sign" || payload.task_id !== taskId.current) return;
      setCurrentStep(payload.current_step);
      setStartedAt(payload.started_at_ms);
      setFinishedAt(payload.finished_at_ms ?? null);
      if (payload.status === "failed") setState("failed");
    });
    return () => { void unlisten.then((fn) => fn()); };
  }, []);

  useEffect(() => {
    if (!active) { setDragActive(false); return; }
    const unlisten = Promise.all([
      onTauriEvent<DragDropPayload>("tauri://drag-drop", (payload) => {
        const first = payload.paths?.[0];
        setDragActive(false);
        if (taskLocked.current) return;
        if (first && isApk(first)) {
          applySelectedApk(first);
        } else if (first) {
          const message = t(locale, "onlyApk");
          setError(message);
          notifyError(message);
        }
      }),
      onTauriEvent<void>("tauri://drag-enter", () => setDragActive(true)),
      onTauriEvent<void>("tauri://drag-leave", () => setDragActive(false)),
    ]);
    return () => {
      void unlisten.then((items) => items.forEach((fn) => fn()));
    };
  }, [active, applySelectedApk, locale]);

  const browseApk = useCallback(async () => {
    if (taskLocked.current) return;
    try {
      const path = await openFileDialog("APK", ["apk"]);
      if (path) {
        applySelectedApk(path);
      }
    } catch (err) {
      // Android 导入失败或桌面选择器异常时明确提示，避免点击后无响应。
      const message = `${t(locale, "fileImportFailed")}：${String(err)}`;
      setError(message);
      notifyError(message);
    }
  }, [applySelectedApk, locale]);

  const updateOutputPath = useCallback((path: string) => {
    if (!taskLocked.current) {
      setOutputEdited(true);
      setOutputPath(path);
    }
  }, []);

  // Android：相对文件名落到导出目录、空值回退默认名；桌面保持用户输入的原始路径。
  const androidOutput = useMemo(
    () => (androidPlatform ? resolveAndroidSignOutput(outputPath, apkPath, androidExportsDir) : null),
    [androidExportsDir, androidPlatform, apkPath, outputPath],
  );
  const resolvedOutputPath = androidOutput ? androidOutput.path : outputPath;
  const outputError = (() => {
    if (!androidPlatform || !apkPath || !androidOutput) return "";
    if (androidOutput.error === "missing_dir") return t(locale, "exportDirectoryUnavailable");
    if (androidOutput.error === "invalid") return t(locale, "outputFilenameInvalid");
    return "";
  })();

  const sign = useCallback(async () => {
    if (!apkPath || !certificate || taskLocked.current || sharing.isPending()) {
      return;
    }
    // Android 必须在开始前确认实际输出路径，避免承诺写不到用户可见位置的结果。
    if (outputError || (androidPlatform && !resolvedOutputPath)) {
      const message = outputError || t(locale, "exportDirectoryUnavailable");
      setError(message);
      notifyError(message);
      return;
    }
    const sharingChoice = sharing.freeze();
    if (sharingChoice === undefined) return;
    try {
      setTaskCertificate(certificate);
      taskLocked.current = true;
      const javaError = getSignJavaError(locale, buildInfo);
      if (javaError) {
        setError(javaError);
        notifyError(javaError);
        setState("failed");
        return;
      }

      setState("signing");
      setError("");
      setCurrentStep("PrepareSign");
      setStartedAt(Date.now());
      setFinishedAt(null);
      taskId.current = crypto.randomUUID();
      await api.signApk({
        taskId: taskId.current,
        apkPath,
        outputPath: resolvedOutputPath || null,
        apksignerPath: null,
        certificateId: certificate.id,
        sharing: sharingChoice,
      });
      await api.deleteFile(`${resolvedOutputPath}.idsig`).catch(() => undefined);
      setState("done");
      notifySuccess(t(locale, "signDone"));
    } catch (err) {
      const message = String(err);
      setError(message);
      notifyError(message);
      setState("failed");
    }
  }, [androidPlatform, apkPath, buildInfo, certificate, locale, outputError, resolvedOutputPath, sharing]);

  const reset = useCallback(() => {
    setApkPath("");
    setOutputPath("");
    setOutputEdited(false);
    setState("idle");
    setError("");
    setCurrentStep("");
    setStartedAt(null);
    setFinishedAt(null);
    setTaskCertificate(null);
    taskId.current = null;
    taskLocked.current = false;
  }, []);

  const enabledVersions = useMemo(
    () =>
      activeCertificate
        ? [
            activeCertificate.sign_v1 && "V1",
            activeCertificate.sign_v2 && "V2",
            activeCertificate.sign_v3 && "V3",
            activeCertificate.sign_v4 && "V4",
          ]
            .filter(Boolean)
            .join(" / ")
        : "",
    [activeCertificate],
  );

  return {
    sharing,
    apkPath,
    outputPath,
    resolvedOutputPath,
    outputError,
    exportsDirectoryMissing,
    isAndroid: androidPlatform,
    setOutputPath: updateOutputPath,
    state,
    error,
    dragActive,
    currentStep,
    startedAt,
    finishedAt,
    enabledVersions,
    taskLocked: taskCertificate !== null || state === "failed",
    hasApk: Boolean(apkPath),
    browseApk,
    sign,
    reset,
  };
}
