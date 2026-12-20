import { useCallback, useEffect, useState } from "react";
import { t, tf, type Locale } from "@/lib/i18n";
import { notifyError, notifySuccess, notifyWarning } from "@/lib/notify";
import { basename } from "@/lib/path";
import { api } from "@/lib/tauri";

/**
 * 完成态“保存 APK”的统一逻辑：Android 调系统保存对话框写出一份用户可访问的副本。
 * 成功提示保存位置，取消轻提示，失败提示错误并保留文案供页面展示。
 */
export function useApkExport(locale: Locale, sourcePath: string) {
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState("");
  const [exportedTo, setExportedTo] = useState("");

  useEffect(() => {
    setExportError("");
    setExportedTo("");
  }, [sourcePath]);

  const exportApk = useCallback(async () => {
    if (!sourcePath || exporting) return;
    setExporting(true);
    setExportError("");
    setExportedTo("");
    try {
      const result = await api.exportApk(sourcePath);
      if (result.cancelled) {
        notifyWarning(t(locale, "exportApkCancelled"));
        return;
      }
      // Android 保存对话框返回的 content URI 可能无法还原可读路径，此时退回文件名。
      const destination = result.location?.trim() || result.name?.trim() || basename(sourcePath);
      setExportedTo(destination);
      notifySuccess(tf(locale, "exportApkSaved", { location: destination }));
    } catch (err) {
      const message = tf(locale, "exportApkFailed", { error: String(err) });
      setExportError(message);
      notifyError(message);
    } finally {
      setExporting(false);
    }
  }, [exporting, locale, sourcePath]);

  return { exporting, exportError, exportedTo, exportApk };
}
