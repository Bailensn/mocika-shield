import type { SafeAreaInsets } from "@/lib/tauri";

/** 原生安全区写入的 CSS 变量名；样式层 `--app-safe-*` 会优先使用这些值，再回退 env()。 */
export const SAFE_AREA_CSS_VARS = {
  top: "--safe-area-inset-top",
  right: "--safe-area-inset-right",
  bottom: "--safe-area-inset-bottom",
  left: "--safe-area-inset-left",
} as const;

const SIDES = ["top", "right", "bottom", "left"] as const;

/**
 * 校验原生返回值：四个方向都必须是有限的非负数，否则返回 null 让样式继续使用 env() 回退。
 * 避免命令未实现、返回脏数据或字段缺失时把安全区错误地写成 0 或 NaN。
 */
export function normalizeSafeAreaInsets(value: Partial<SafeAreaInsets> | null | undefined): SafeAreaInsets | null {
  if (!value || typeof value !== "object") {
    return null;
  }
  const result = {} as SafeAreaInsets;
  for (const side of SIDES) {
    const raw = Number(value[side]);
    if (!Number.isFinite(raw) || raw < 0) {
      return null;
    }
    result[side] = Math.round(raw * 100) / 100;
  }
  return result;
}

/** 把安全区写入根元素 CSS 变量（单位 px），供 styles.css 的安全区契约统一消费。 */
export function applySafeAreaCssVars(
  insets: SafeAreaInsets,
  root: Pick<HTMLElement, "style"> | null = typeof document !== "undefined" ? document.documentElement : null,
) {
  if (!root) {
    return;
  }
  for (const side of SIDES) {
    root.style.setProperty(SAFE_AREA_CSS_VARS[side], `${insets[side]}px`);
  }
}

/** 清理根元素上的原生安全区变量，回退到 env()。 */
export function clearSafeAreaCssVars(
  root: Pick<HTMLElement, "style"> | null = typeof document !== "undefined" ? document.documentElement : null,
) {
  if (!root) {
    return;
  }
  for (const side of SIDES) {
    root.style.removeProperty(SAFE_AREA_CSS_VARS[side]);
  }
}
