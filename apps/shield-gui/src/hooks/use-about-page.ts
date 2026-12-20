import { useCallback, useEffect, useState } from "react";
import { t, type Locale } from "@/lib/i18n";
import { notifyError, notifySuccess } from "@/lib/notify";
import { api, type UpdateCheckResult } from "@/lib/tauri";

type AppInfo = {
  version: string;
  git_hash: string;
  build_date: string;
};

const defaultAppInfo: AppInfo = {
  version: "1.5.0",
  git_hash: "dev",
  build_date: "unknown",
};

export function useAboutPage({
  locale,
  isAndroid = false,
  setUpdateInfo,
}: {
  locale: Locale;
  isAndroid?: boolean;
  setUpdateInfo: (result: UpdateCheckResult | null) => void;
}) {
  const [appInfo, setAppInfo] = useState<AppInfo>(defaultAppInfo);
  const [checking, setChecking] = useState(false);
  const [copyingDiagnostic, setCopyingDiagnostic] = useState(false);
  const [message, setMessage] = useState("");

  useEffect(() => {
    api.getAppInfo().then(setAppInfo).catch(() => undefined);
  }, []);

  const checkUpdate = useCallback(async () => {
    setChecking(true);
    setMessage("");
    try {
      const result = await api.checkUpdate(true);
      if (result.has_update && result.latest_version) {
        setUpdateInfo(result);
        setMessage(`${t(locale, "updateAvailable")} v${result.latest_version}`);
      } else if (isAndroid) {
        // Android 后端固定返回无更新；明确说明暂未接入更新通道，避免误导为已是最新桌面版。
        setMessage(t(locale, "androidUpdateUnavailable"));
      } else {
        setMessage(t(locale, "upToDate"));
      }
    } catch {
      setMessage(t(locale, "updateFailed"));
    } finally {
      setChecking(false);
    }
  }, [isAndroid, locale, setUpdateInfo]);

  const copyDiagnosticInfo = useCallback(async () => {
    setCopyingDiagnostic(true);
    try {
      const text = await api.getDiagnosticInfo();
      await navigator.clipboard.writeText(text);
      notifySuccess(t(locale, "diagnosticCopied"));
    } catch {
      notifyError(t(locale, "diagnosticCopyFailed"));
    } finally {
      setCopyingDiagnostic(false);
    }
  }, [locale]);

  return {
    appInfo,
    checking,
    copyingDiagnostic,
    message,
    checkUpdate,
    copyDiagnosticInfo,
  };
}
