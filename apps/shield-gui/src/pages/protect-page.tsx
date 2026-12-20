import { useEffect, useMemo, useState } from "react";
import { Clipboard, FolderOpen, Loader2, RotateCcw, Save, Square } from "lucide-react";
import { AppButton, DropZone, SelectedApkCard, StatusMessage, TextInput } from "@/components/app/common";
import { ProtectConfigurationPanel } from "@/components/app/protect-configuration-panel";
import { ApplicationSharingCheckbox } from "@/components/app/application-sharing-checkbox";
import { PreflightSummary } from "@/components/app/preflight-summary";
import { ProtectProgressPanel } from "@/components/app/protect-progress-panel";
import { useApkExport } from "@/hooks/use-apk-export";
import { useClipboard } from "@/hooks/use-clipboard";
import { useProtectWorkflow } from "@/hooks/use-protect-workflow";
import { basename } from "@/lib/path";
import { buildProtectDiagnostic } from "@/lib/protect-diagnostic";
import { t, tf, type Locale } from "@/lib/i18n";
import { api, openDirectoryDialog, type BuildInfo, type CertificateRecord, type ProtectDefaults } from "@/lib/tauri";

export function ProtectPage({
  active,
  locale,
  certificates,
  defaultCertificate,
  certificatesLoaded,
  buildInfo,
  runtimeInfoLoaded,
  configLoaded,
  protectDefaults,
  onProtectDefaultsChange,
  onOpenCertificates,
}: {
  active: boolean;
  locale: Locale;
  certificates: CertificateRecord[];
  defaultCertificate: CertificateRecord | null;
  certificatesLoaded: boolean;
  buildInfo: BuildInfo | null;
  runtimeInfoLoaded: boolean;
  configLoaded: boolean;
  protectDefaults: ProtectDefaults;
  onProtectDefaultsChange: (patch: Partial<ProtectDefaults>) => void;
  onOpenCertificates: () => void;
}) {
  const { copiedLabel, copy } = useClipboard(locale);
  const [signAfterProtect, setSignAfterProtect] = useState(false);
  const [selectedCertificateId, setSelectedCertificateId] = useState("");

  const signingCertificate = useMemo(
    () => signAfterProtect ? certificates.find((item) => item.id === selectedCertificateId) ?? null : null,
    [certificates, selectedCertificateId, signAfterProtect],
  );
  const workflow = useProtectWorkflow({ active, locale, certificate: signingCertificate, buildInfo, defaults: protectDefaults });
  const locked = workflow.taskLocked || workflow.state === "prechecking" || workflow.state === "running";
  const isAndroid = workflow.isAndroid;
  // 完成态“保存 APK”：仅在 Android 使用系统保存对话框导出，桌面仍为在文件夹中显示。
  const { exporting, exportError, exportApk } = useApkExport(locale, workflow.output);

  useEffect(() => {
    if (!configLoaded || !certificatesLoaded || locked) return;
    setSignAfterProtect(protectDefaults.sign_after_protect ?? Boolean(defaultCertificate?.auto_sign_enabled));
  }, [configLoaded, certificatesLoaded, locked, protectDefaults.sign_after_protect, defaultCertificate?.auto_sign_enabled]);

  useEffect(() => {
    if (!configLoaded || !certificatesLoaded || locked) return;
    const preferred = protectDefaults.certificate_id;
    setSelectedCertificateId(preferred && certificates.some((item) => item.id === preferred)
      ? preferred : defaultCertificate?.id ?? certificates[0]?.id ?? "");
  }, [configLoaded, certificatesLoaded, locked, certificates, defaultCertificate?.id, protectDefaults.certificate_id]);

  function updateDefaults(patch: Partial<ProtectDefaults>) {
    onProtectDefaultsChange(patch);
  }

  function updateSignAfterProtect(value: boolean) {
    setSignAfterProtect(value);
    updateDefaults({ sign_after_protect: value });
  }

  function restoreRecommended() {
    const recommended: ProtectDefaults = {
      runtime_mode: "standard",
      environment_policy: "compatible",
      sign_after_protect: null,
      certificate_id: null,
      output_directory_mode: "source",
      fixed_output_directory: "",
    };
    setSignAfterProtect(Boolean(defaultCertificate?.auto_sign_enabled));
    onProtectDefaultsChange(recommended);
  }

  async function chooseOutputDirectory() {
    // Android 输出固定为应用导出目录，不提供目录选择。
    if (isAndroid) return;
    const path = await openDirectoryDialog(workflow.fixedOutputDirectory || workflow.outputDirectory);
    if (!path) return;
    workflow.setFixedOutputDirectory(path);
    updateDefaults({ output_directory_mode: "fixed", fixed_output_directory: path });
  }

  const filenameMessage = workflow.outputFilenameError === "empty"
    ? t(locale, "outputFilenameRequired")
    : workflow.outputFilenameError === "invalid" ? t(locale, "outputFilenameInvalid") : "";
  const startDisabled = workflow.sharing.pending || !runtimeInfoLoaded || !workflow.preflight || Boolean(workflow.precheck) || workflow.state === "prechecking"
    || workflow.preflight?.verdict === "blocked"
    || Boolean(workflow.outputFilenameError) || (signAfterProtect && !signingCertificate)
    || workflow.exportsDirectoryMissing
    || (!isAndroid && workflow.outputDirectoryMode === "fixed" && !workflow.fixedOutputDirectory);
  const copyDiagnostic = () => void copy(buildProtectDiagnostic({
    preflight: workflow.preflight,
    locale,
    runtimeMode: workflow.runtimeMode,
    environmentPolicy: workflow.environmentPolicy,
    currentStep: workflow.currentStep,
    failed: workflow.state === "failed",
  }));
  const diagnosticCopyLabel = copiedLabel === t(locale, "copied") ? copiedLabel : t(locale, "copyDiagnosticSummary");
  const minSdk = workflow.preflight?.facts.min_sdk;
  const sharingControl = <ApplicationSharingCheckbox locale={locale} operation="protect" checked={workflow.sharing.enabled} disabled={workflow.sharing.disabled || locked} onChange={workflow.sharing.change} />;
  // Android 版本不提供 Android 4.4 工控兼容模式，因此不展示与 4.4 相关的引导文案。
  const runtimeModeGuidance = !isAndroid && minSdk !== null && minSdk !== undefined
    ? workflow.runtimeMode === "standard" && minSdk <= 20
      ? tf(locale, "runtimeModeNeedsLegacyGuidance", { minSdk })
      : workflow.runtimeMode === "android_api19" && minSdk >= 21
        ? tf(locale, "runtimeModeLegacyOptionalGuidance", { minSdk })
        : undefined
    : undefined;

  return (
    <section className="min-h-full px-4 py-5 sm:px-6 sm:py-7 lg:px-10 lg:py-9">
      {!workflow.hasInput ? (
        <div className="mx-auto w-full max-w-5xl">
          <h1 className="text-[24px] font-semibold sm:text-[28px]">{t(locale, "protectTitle")}</h1>
          <div className="mt-8 sm:mt-16">
            <DropZone locale={locale} active={workflow.dragActive} title={isAndroid ? t(locale, "tapSelectApk") : t(locale, "dropApk")} subtitle={t(locale, "onlyApk")} onBrowse={workflow.browse} />
          </div>
          {runtimeInfoLoaded && workflow.exportsDirectoryMissing && <div className="mt-5"><StatusMessage kind="warning">{t(locale, "exportDirectoryUnavailable")}</StatusMessage></div>}
          {workflow.warning && <div className="mt-5"><StatusMessage kind="warning">{workflow.warning}</StatusMessage></div>}
        </div>
      ) : (
        <div className="mx-auto w-full max-w-6xl">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="min-w-0"><h1 className="text-[24px] font-semibold sm:text-[28px]">{t(locale, "protectTitle")}</h1><p className="mt-1 truncate text-sm text-muted-foreground">{basename(workflow.input)}</p></div>
            {workflow.state === "running" ? (
              <AppButton className="min-w-[136px]" variant="danger" onClick={workflow.cancel}><Square className="h-4 w-4" />{t(locale, "cancel")}</AppButton>
            ) : (workflow.state === "done" || workflow.state === "failed") && (
              <AppButton className="min-w-[136px]" variant="secondary" onClick={workflow.resetSelection}><RotateCcw className="h-4 w-4" />{t(locale, "protectAnother")}</AppButton>
            )}
          </div>

          <div className="mt-6 grid gap-5 sm:mt-8 lg:grid-cols-[minmax(0,1fr)_340px]">
            <div className="min-w-0 space-y-4">
              <SelectedApkCard locale={locale} path={workflow.input} disabled={locked} onChange={workflow.browse} />
              <div className="rounded-[14px] border bg-card p-4">
                <label className="field-label" htmlFor="protect-output-name">{t(locale, "outputFilename")}</label>
                <TextInput id="protect-output-name" className="mt-2 font-mono" value={workflow.outputFilename} disabled={locked} onChange={(event) => workflow.setOutputFilename(event.target.value)} />
                {filenameMessage && <p className="mt-2 text-xs text-destructive">{filenameMessage}</p>}
                <div className="mt-3 flex flex-wrap items-start justify-between gap-3 rounded-xl bg-muted/50 p-3">
                  <div className="min-w-0 flex-1">
                    <div className="text-xs font-medium text-muted-foreground">{isAndroid ? t(locale, "appExportDirectory") : t(locale, "saveLocation")}</div>
                    <div className="path-text mt-1">{workflow.outputDirectory || (runtimeInfoLoaded ? t(locale, "exportDirectoryUnavailable") : t(locale, "checkingEnvironment"))}</div>
                    {isAndroid && workflow.outputDirectory && <p className="mt-2 text-xs leading-5 text-muted-foreground">{t(locale, "androidExportHint")}</p>}
                  </div>
                  {!isAndroid && !locked && <AppButton size="sm" variant="secondary" className="shrink-0" onClick={() => void chooseOutputDirectory()}><FolderOpen className="h-4 w-4" />{t(locale, "change")}</AppButton>}
                </div>
              </div>
              {runtimeInfoLoaded && workflow.exportsDirectoryMissing && <StatusMessage kind="warning">{t(locale, "exportDirectoryUnavailable")}</StatusMessage>}
              <PreflightSummary locale={locale} loading={workflow.state === "prechecking"} report={workflow.preflight} onCopyDiagnostic={copyDiagnostic} copyLabel={diagnosticCopyLabel} />
              {workflow.excludedAbis.length > 0 && <StatusMessage kind="warning">{tf(locale, "excludedAbiSummary", { abis: workflow.excludedAbis.join("、") })}</StatusMessage>}
              {workflow.warning && <StatusMessage kind="warning">{workflow.warning}</StatusMessage>}
              {workflow.precheck && <StatusMessage kind="error"><b>{t(locale, "precheckFailed")}：</b>{workflow.precheck}</StatusMessage>}
              {workflow.state === "done" && (
                <StatusMessage
                  kind="success"
                  action={isAndroid ? (
                    <AppButton size="sm" variant="secondary" disabled={exporting} onClick={() => void exportApk()}>
                      {exporting ? <Loader2 className="h-4 w-4 animate-spin" /> : <Save className="h-4 w-4" />}
                      {exporting ? t(locale, "savingApk") : t(locale, "saveApk")}
                    </AppButton>
                  ) : (
                    <AppButton size="sm" variant="secondary" onClick={() => void api.showInFolder(workflow.output)}><FolderOpen className="h-4 w-4" />{t(locale, "showInFolder")}</AppButton>
                  )}
                >
                  {t(locale, "done")}
                </StatusMessage>
              )}
              {exportError && <StatusMessage kind="error">{exportError}</StatusMessage>}
              {workflow.error && <StatusMessage kind="error" action={<AppButton size="sm" variant="secondary" onClick={copyDiagnostic}><Clipboard className="h-4 w-4" />{diagnosticCopyLabel}</AppButton>}><b>{t(locale, "errorDetail")}：</b>{workflow.error}</StatusMessage>}
            </div>
            {workflow.showProgress ? (
              <div className="min-w-0 space-y-3">
              <ProtectProgressPanel locale={locale} state={workflow.state} currentStep={workflow.currentStep} steps={workflow.steps} showProgress startedAt={workflow.startedAt} finishedAt={workflow.finishedAt} />
              {sharingControl}
              </div>
            ) : (
              <ProtectConfigurationPanel
                locale={locale} disabled={locked} startDisabled={startDisabled}
                sharingControl={sharingControl}
                runtimeMode={workflow.runtimeMode} runtimeModeGuidance={runtimeModeGuidance} environmentPolicy={workflow.environmentPolicy}
                signAfterProtect={signAfterProtect} selectedCertificateId={selectedCertificateId} certificates={certificates}
                outputDirectoryMode={workflow.outputDirectoryMode} fixedOutputDirectory={workflow.fixedOutputDirectory}
                isAndroid={isAndroid} exportsDirectory={workflow.outputDirectory} exportsDirectoryMissing={workflow.exportsDirectoryMissing}
                onRuntimeModeChange={(value) => { workflow.setRuntimeMode(value); updateDefaults({ runtime_mode: value }); }}
                onEnvironmentPolicyChange={(value) => { workflow.setEnvironmentPolicy(value); updateDefaults({ environment_policy: value }); }}
                onSignAfterProtectChange={updateSignAfterProtect} onCertificateChange={(value) => { setSelectedCertificateId(value); updateDefaults({ certificate_id: value || null }); }}
                onOutputDirectoryModeChange={(value) => { workflow.setOutputDirectoryMode(value); updateDefaults({ output_directory_mode: value }); }}
                onChooseDirectory={() => void chooseOutputDirectory()} onOpenCertificates={onOpenCertificates}
                onRestoreRecommended={restoreRecommended} onStart={() => void workflow.start()}
              />
            )}
          </div>
        </div>
      )}
    </section>
  );
}
