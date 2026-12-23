import { DEFAULT_CHART_PALETTE, type ChartThemePalette } from "./richSpec";

function readVar(styles: CSSStyleDeclaration | null, name: string, fallback: string): string {
  const val = styles?.getPropertyValue(name).trim();
  return val && val.length > 0 ? val : fallback;
}

/**
 * Detect pure monochrome/near-gray colors (such as the default `black` UI accent `#171717`
 * or `#f5f5f5`) so charts never render dull black-and-white bars or series.
 */
function isAchromaticColor(color: string): boolean {
  const trimmed = color.trim().toLowerCase();
  let r: number;
  let g: number;
  let b: number;

  const hex = trimmed.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/);
  if (hex) {
    const digits = hex[1]!;
    if (digits.length === 3) {
      r = parseInt(digits[0]! + digits[0]!, 16);
      g = parseInt(digits[1]! + digits[1]!, 16);
      b = parseInt(digits[2]! + digits[2]!, 16);
    } else {
      r = parseInt(digits.slice(0, 2), 16);
      g = parseInt(digits.slice(2, 4), 16);
      b = parseInt(digits.slice(4, 6), 16);
    }
    return Math.max(r, g, b) - Math.min(r, g, b) < 20;
  }

  const rgb = trimmed.match(/^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/);
  if (rgb) {
    r = Number(rgb[1]);
    g = Number(rgb[2]);
    b = Number(rgb[3]);
    return Math.max(r, g, b) - Math.min(r, g, b) < 20;
  }

  return false;
}

/**
 * Read active theme and accent colors directly from semantic CSS tokens.
 * Re-read on every theme/accent change and passed into `buildEChartsOption`,
 * avoiding ECharts registered themes or `setTheme()`.
 *
 * When the active UI accent is monochrome (`black`), charts automatically promote to a vivid
 * chromatic primary and 8-color palette so data visualizations stay bright and readable.
 */
export function readChartThemePalette(target?: HTMLElement | null): ChartThemePalette {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return DEFAULT_CHART_PALETTE;
  }
  const el = target ?? document.documentElement;
  const styles = window.getComputedStyle(el);
  const isDark = document.documentElement.dataset.theme === "dark";
  const accentName = document.documentElement.dataset.accent;

  const rawAccent = readVar(styles, "--accent", DEFAULT_CHART_PALETTE.accent);
  const vividDefaultAccent = isDark ? "#60A5FA" : "#2563EB";
  const accent =
    !accentName || accentName === "black" || isAchromaticColor(rawAccent)
      ? vividDefaultAccent
      : rawAccent;

  const neutral = readVar(styles, "--chart-neutral", isDark ? "#475569" : "#CBD5E1");
  const textPrimary = readVar(styles, "--text-primary", DEFAULT_CHART_PALETTE.textPrimary);
  const textSecondary = readVar(styles, "--text-secondary", DEFAULT_CHART_PALETTE.textSecondary);
  const borderHairline = readVar(styles, "--border-hairline", DEFAULT_CHART_PALETTE.borderHairline);
  const surfaceCard = readVar(styles, "--bg-surface-card", DEFAULT_CHART_PALETTE.surfaceCard);
  const statusSuccess = readVar(styles, "--status-success-dot", DEFAULT_CHART_PALETTE.statusSuccess);
  const statusWarning = readVar(styles, "--status-warning-dot", DEFAULT_CHART_PALETTE.statusWarning);
  const statusDanger = readVar(styles, "--status-danger-dot", DEFAULT_CHART_PALETTE.statusDanger);
  const statusInfo = readVar(styles, "--status-info-dot", DEFAULT_CHART_PALETTE.statusInfo);

  const baseCandidates = isDark
    ? [
        accent,
        "#60A5FA",
        "#34D399",
        "#FBBF24",
        "#A78BFA",
        "#F472B6",
        "#22D3EE",
        "#FB923C",
      ]
    : [
        accent,
        "#2563EB",
        "#10B981",
        "#F59E0B",
        "#8B5CF6",
        "#EC4899",
        "#06B6D4",
        "#F97316",
      ];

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
