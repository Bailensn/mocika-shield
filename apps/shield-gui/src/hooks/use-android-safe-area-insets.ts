import { useEffect } from "react";
import { applySafeAreaCssVars, normalizeSafeAreaInsets } from "@/lib/safe-area";
import { api } from "@/lib/tauri";

/**
 * Android 安全区桥接：edge-to-edge 下系统 WebView 可能把 env(safe-area-inset-*) 报告为 0，
 * 这里在挂载、窗口尺寸/方向变化、可见性与焦点恢复时向原生查询安全区并写入 CSS 变量。
 * 桌面端不调用；原生命令不可用或返回异常时静默忽略，保留 CSS env() 回退。
 */
export function useAndroidSafeAreaInsets(isAndroid: boolean) {
  useEffect(() => {
    if (!isAndroid) {
      return;
    }
    let disposed = false;
    let request = 0;
    let timer: number | null = null;

    async function refresh() {
      const current = ++request;
      try {
        const raw = await api.getSafeAreaInsets();
        if (disposed || current !== request) {
          return;
        }
        const insets = normalizeSafeAreaInsets(raw);
        if (insets) {
          applySafeAreaCssVars(insets);
        }
      } catch {
        // 原生命令尚未就绪或被调用方拒绝时静默忽略，不影响当前 env() 回退布局。
      }
    }

    // resize / orientationchange 可能连续触发，做轻量防抖避免重复调用原生命令。
    function scheduleRefresh() {
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      timer = window.setTimeout(() => {
        timer = null;
        void refresh();
      }, 120);
    }

    function handleVisibilityChange() {
      if (document.visibilityState === "visible") {
        void refresh();
      }
    }

    void refresh();
    window.addEventListener("resize", scheduleRefresh);
    window.addEventListener("orientationchange", scheduleRefresh);
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", handleVisibilityChange);

    return () => {
      disposed = true;
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      window.removeEventListener("resize", scheduleRefresh);
      window.removeEventListener("orientationchange", scheduleRefresh);
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
    };
  }, [isAndroid]);
}
