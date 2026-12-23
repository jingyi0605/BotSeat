import { DEFAULT_CHART_PALETTE, type ChartThemePalette } from "./richSpec";

function readVar(styles: CSSStyleDeclaration | null, name: string, fallback: string): string {
  const val = styles?.getPropertyValue(name).trim();
  return val && val.length > 0 ? val : fallback;
}

/**
 * Read active theme and accent colors directly from semantic CSS tokens.
 * Re-read on every theme/accent change and passed into `buildEChartsOption`,
 * avoiding ECharts registered themes or `setTheme()`.
 */
export function readChartThemePalette(target?: HTMLElement | null): ChartThemePalette {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return DEFAULT_CHART_PALETTE;
  }
  const el = target ?? document.documentElement;
  const styles = window.getComputedStyle(el);
  const isDark = document.documentElement.dataset.theme === "dark";

  const accent = readVar(styles, "--accent", DEFAULT_CHART_PALETTE.accent);
  const neutral = readVar(styles, "--chart-neutral", isDark ? "#3a3d47" : "#d1d5db");
  const textPrimary = readVar(styles, "--text-primary", DEFAULT_CHART_PALETTE.textPrimary);
  const textSecondary = readVar(styles, "--text-secondary", DEFAULT_CHART_PALETTE.textSecondary);
  const borderHairline = readVar(styles, "--border-hairline", DEFAULT_CHART_PALETTE.borderHairline);
  const surfaceCard = readVar(styles, "--bg-surface-card", DEFAULT_CHART_PALETTE.surfaceCard);
  const statusSuccess = readVar(styles, "--status-success-dot", DEFAULT_CHART_PALETTE.statusSuccess);
  const statusWarning = readVar(styles, "--status-warning-dot", DEFAULT_CHART_PALETTE.statusWarning);
  const statusDanger = readVar(styles, "--status-danger-dot", DEFAULT_CHART_PALETTE.statusDanger);
  const statusInfo = readVar(styles, "--status-info-dot", DEFAULT_CHART_PALETTE.statusInfo);

  const baseCandidates = isDark
    ? [accent, statusInfo, statusSuccess, statusWarning, "#a78bfa", "#f472b6", "#22d3ee"]
    : [accent, statusInfo, statusSuccess, statusWarning, "#7b4fd1", "#db2777", "#0891b2"];

  const categorical: string[] = [];
  for (const color of baseCandidates) {
    if (!categorical.some((c) => c.toLowerCase() === color.toLowerCase())) {
      categorical.push(color);
    }
  }

  return {
    accent,
    neutral,
    categorical,
    textPrimary,
    textSecondary,
    borderHairline,
    surfaceCard,
    statusSuccess,
    statusWarning,
    statusDanger,
    statusInfo,
  };
}

/**
 * Observe `data-theme`, `data-accent`, and `data-glass-disabled` changes on `<html>`.
 */
export function observeThemeChanges(onChange: () => void): () => void {
  if (typeof document === "undefined" || typeof MutationObserver === "undefined") {
    return () => {};
  }
  const observer = new MutationObserver(() => {
    onChange();
  });
  observer.observe(document.documentElement, {
    attributes: true,
    attributeFilter: ["data-theme", "data-accent", "data-glass-disabled"],
  });
  return () => observer.disconnect();
}
