import { SidebarTrigger } from "@/components/ui/sidebar";
import { logoSvg } from "@/components/app/branding";
import { t, type Locale } from "@/lib/i18n";

/** 移动端顶部栏：仅在 < md 显示，提供打开侧边栏 Sheet 的入口与当前页标题/品牌。 */
export function AppMobileHeader({ locale, title }: { locale: Locale; title: string }) {
  return (
    <header className="flex shrink-0 items-center gap-3 border-b border-border/70 bg-background/95 px-3 py-2.5 md:hidden">
      <SidebarTrigger
        className="h-10 w-10 shrink-0 rounded-xl border border-border/70 bg-muted/40 text-foreground hover:bg-muted"
        aria-label={t(locale, "openNavMenu")}
        title={t(locale, "openNavMenu")}
      />
      <img src={logoSvg} alt="Mocika Shield" className="h-8 w-8 shrink-0 rounded-[10px]" />
      <div className="min-w-0 flex-1">
        <div className="truncate text-[15px] font-semibold leading-5">{title}</div>
        <div className="truncate text-[11px] leading-4 text-muted-foreground">Mocika Shield</div>
      </div>
    </header>
  );
}
