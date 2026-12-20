import { AboutInfoCard } from "@/components/app/about-info-card";
import { useAboutPage } from "@/hooks/use-about-page";
import type { Locale } from "@/lib/i18n";
import { isAndroidPlatform } from "@/lib/platform";
import { type BuildInfo, type UpdateCheckResult } from "@/lib/tauri";

export function AboutPage({
  locale,
  setUpdateInfo,
  buildInfo,
  runtimeInfoRefreshing,
  onRefreshRuntimeInfo,
}: {
  locale: Locale;
  setUpdateInfo: (result: UpdateCheckResult | null) => void;
  buildInfo: BuildInfo | null;
  runtimeInfoRefreshing: boolean;
  onRefreshRuntimeInfo: () => void;
}) {
  const isAndroid = isAndroidPlatform(buildInfo);
  const { appInfo, checking, copyingDiagnostic, message, checkUpdate, copyDiagnosticInfo } = useAboutPage({
    locale,
    isAndroid,
    setUpdateInfo,
  });

  return (
    <section className="mx-auto flex min-h-full w-full items-start justify-center px-4 py-6 sm:items-center sm:px-8 sm:py-12">
      <AboutInfoCard
        locale={locale}
        appInfo={appInfo}
        buildInfo={buildInfo}
        checking={checking}
        message={message}
        onCheckUpdate={checkUpdate}
        copyingDiagnostic={copyingDiagnostic}
        onCopyDiagnosticInfo={copyDiagnosticInfo}
        runtimeInfoRefreshing={runtimeInfoRefreshing}
        onRefreshRuntimeInfo={onRefreshRuntimeInfo}
      />
    </section>
  );
}
