export type AppearanceMode = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";
export type AccentColor = "black" | "blue" | "purple" | "green";
export type GlassBackend = "liquid-glass" | "visual-effect" | "mica" | "css-fallback";
export type Locale = "zh-CN" | "en-US";

export interface ThemeState {
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  locale: Locale;
}

export const DEFAULT_THEME_STATE: ThemeState = {
  appearance: "light",
  accent: "black",
  glassDisabled: false,
  glassBackend: "liquid-glass",
  locale: "zh-CN",
};

export function resolveTheme(appearance: AppearanceMode): ResolvedTheme {
  if (appearance !== "system") {
    return appearance;
  }
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  return "light";
}

export function applyThemeToDocument(state: ThemeState): ResolvedTheme {
  const resolved = resolveTheme(state.appearance);
  if (typeof document !== "undefined") {
    const root = document.documentElement;
    root.lang = state.locale;
    root.dataset.theme = resolved;
    root.dataset.accent = state.accent;
    root.dataset.glassDisabled = state.glassDisabled ? "true" : "false";
    root.dataset.glassBackend = state.glassDisabled ? "css-fallback" : state.glassBackend;
  }
  return resolved;
}

/**
 * Syncs `data-window-inactive` on the document root so infinite status pulse
 * animations pause automatically when the window is blurred or hidden,
 * keeping idle GPU usage near zero (especially on Windows WebView2 & RDP).
 */
export function installWindowActivityObserver(): () => void {
  if (typeof document === "undefined" || typeof window === "undefined") {
    return () => {};
  }

  const root = document.documentElement;
  const setInactive = (inactive: boolean) => {
    root.dataset.windowInactive = inactive ? "true" : "false";
  };

  const handleVisibility = () => {
    setInactive(document.hidden);
  };
  const handleBlur = () => setInactive(true);
  const handleFocus = () => setInactive(document.hidden);

  setInactive(document.hidden || (typeof document.hasFocus === "function" && !document.hasFocus()));

  document.addEventListener("visibilitychange", handleVisibility);
  window.addEventListener("blur", handleBlur);
  window.addEventListener("focus", handleFocus);

  return () => {
    document.removeEventListener("visibilitychange", handleVisibility);
    window.removeEventListener("blur", handleBlur);
    window.removeEventListener("focus", handleFocus);
  };
}
