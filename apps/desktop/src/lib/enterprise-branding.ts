import type { ResolvedTheme } from "./theme";
import type { BrandingAssetSlot, EnterpriseBrandingProfile } from "./types";

const BRANDING_CACHE_PREFIX = "botseat.enterpriseBranding.v1:";

export interface EnterpriseBrandingChromePayload {
  enterpriseId: string;
  revision: number;
  brandName: string;
  shortName: string;
  appIconUrl: string | null;
  appIconSha256: string | null;
  trayIconUrl: string | null;
  trayIconSha256: string | null;
  botDockMascotUrl: string | null;
  botDockMascotSha256: string | null;
  enableRuntimeAppIcon: boolean;
  enableRuntimeTrayIcon: boolean;
  enableBotDockBranding: boolean;
}

export function isValidHexColor(raw: unknown): raw is string {
  return typeof raw === "string" && /^#[0-9a-fA-F]{6}$/.test(raw.trim());
}

export function safeHttpUrl(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      return parsed.toString();
    }
  } catch {
    return null;
  }
  return null;
}

export function resolveDesktopBrandAssetUrl(
  serverUrl: string | null | undefined,
  branding: EnterpriseBrandingProfile | null | undefined,
  slot: BrandingAssetSlot,
  fallbackSlot?: BrandingAssetSlot,
): string | null {
  if (!branding?.enabled) return null;
  const raw = branding.assets?.[slot]?.url || (fallbackSlot ? branding.assets?.[fallbackSlot]?.url : null);
  if (!raw) return null;
  const trimmed = raw.trim();
  if (/^https?:\/\//i.test(trimmed)) {
    return safeHttpUrl(trimmed);
  }
  if (!serverUrl) return trimmed.startsWith("/") ? trimmed : null;
  try {
    const resolved = new URL(trimmed, serverUrl);
    if (resolved.protocol === "http:" || resolved.protocol === "https:") {
      return resolved.toString();
    }
  } catch {
    return null;
  }
  return null;
}

export function resolveDesktopBrandAssetRef(
  branding: EnterpriseBrandingProfile | null | undefined,
  slot: BrandingAssetSlot,
  fallbackSlot?: BrandingAssetSlot,
) {
  if (!branding?.enabled) return null;
  return branding.assets?.[slot] ?? (fallbackSlot ? branding.assets?.[fallbackSlot] ?? null : null);
}

export function readCachedEnterpriseBranding(
  enterpriseId: string | null | undefined,
): EnterpriseBrandingProfile | null {
  if (!enterpriseId || typeof window === "undefined") return null;
  try {
    const raw = window.localStorage.getItem(`${BRANDING_CACHE_PREFIX}${enterpriseId}`);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as EnterpriseBrandingProfile;
    if (!parsed || typeof parsed !== "object" || !parsed.enabled) return null;
    return parsed;
  } catch {
    return null;
  }
}

export function writeCachedEnterpriseBranding(
  enterpriseId: string | null | undefined,
  branding: EnterpriseBrandingProfile | null | undefined,
): void {
  if (!enterpriseId || typeof window === "undefined") return;
  try {
    const key = `${BRANDING_CACHE_PREFIX}${enterpriseId}`;
    if (!branding || !branding.enabled) {
      window.localStorage.removeItem(key);
    } else {
      window.localStorage.setItem(key, JSON.stringify(branding));
    }
  } catch {
    // Ignore quota or storage restriction errors
  }
}

function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.replace("#", "");
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

function mixRgb(a: [number, number, number], b: [number, number, number], t: number): [number, number, number] {
  return [
    Math.round(a[0] + (b[0] - a[0]) * t),
    Math.round(a[1] + (b[1] - a[1]) * t),
    Math.round(a[2] + (b[2] - a[2]) * t),
  ];
}

function rgbToHex([r, g, b]: [number, number, number]): string {
  return (
    "#" +
    [r, g, b]
      .map((v) => Math.max(0, Math.min(255, v)).toString(16).padStart(2, "0"))
      .join("")
  );
}

function relativeLuminance([r, g, b]: [number, number, number]): number {
  const ch = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b);
}

function contrastRatio(l1: number, l2: number): number {
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function ensureReadableAccent(hex: string, resolvedTheme: ResolvedTheme): string {
  let rgb = hexToRgb(hex);
  const surfaceLum = resolvedTheme === "dark" ? 0.015 : 0.96;
  const target: [number, number, number] = resolvedTheme === "dark" ? [255, 255, 255] : [17, 18, 20];
  for (let step = 0; step < 8; step++) {
    if (contrastRatio(relativeLuminance(rgb), surfaceLum) >= 3.2) {
      break;
    }
    rgb = mixRgb(rgb, target, 0.22);
  }
  return rgbToHex(rgb);
}

let defaultFaviconHref: string | null = null;

function setDocumentFavicon(href: string | null) {
  if (typeof document === "undefined") return;
  let link = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (defaultFaviconHref === null && link) {
    defaultFaviconHref = link.getAttribute("href") ?? "";
  }
  if (!href) {
    if (link && defaultFaviconHref !== null) {
      link.setAttribute("href", defaultFaviconHref);
    }
    return;
  }
  if (!link) {
    link = document.createElement("link");
    link.rel = "icon";
    document.head.appendChild(link);
  }
  link.setAttribute("href", href);
}

const OVERRIDDEN_ACCENT_VARS = [
  "--accent",
  "--accent-hover",
  "--accent-fg",
  "--accent-soft",
  "--accent-text",
] as const;

/**
 * Applies enterprise branding custom Hex accent color, document title, and favicon.
 * When `branding` is null/disabled, cleanly strips all inline overrides so personal space
 * immediately returns to BotSeat defaults.
 */
export function applyDesktopBrandingToDocument(params: {
  branding: EnterpriseBrandingProfile | null | undefined;
  resolvedTheme: ResolvedTheme;
  serverUrl?: string | null;
  fallbackTitle?: string;
}): void {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  const { branding, resolvedTheme, serverUrl, fallbackTitle = "BotSeat" } = params;

  if (!branding?.enabled) {
    for (const v of OVERRIDDEN_ACCENT_VARS) {
      root.style.removeProperty(v);
    }
    delete root.dataset.enterpriseBranded;
    document.title = fallbackTitle;
    setDocumentFavicon(null);
    return;
  }

  root.dataset.enterpriseBranded = "true";
  const displayName = branding.identity.brandName.trim() || fallbackTitle;
  document.title = displayName;

  const faviconUrl = resolveDesktopBrandAssetUrl(serverUrl, branding, "favicon", "appIconLight");
  setDocumentFavicon(faviconUrl);

  const rawAccent = branding.theme.accentColor?.trim() || "";
  if (isValidHexColor(rawAccent)) {
    const safeAccent = ensureReadableAccent(rawAccent, resolvedTheme);
    const rgb = hexToRgb(safeAccent);
    const hoverRgb = mixRgb(rgb, resolvedTheme === "dark" ? [255, 255, 255] : [0, 0, 0], 0.14);
    const lum = relativeLuminance(rgb);
    const fg = contrastRatio(lum, 1) >= contrastRatio(lum, 0) ? "#ffffff" : "#111214";
    root.style.setProperty("--accent", safeAccent);
    root.style.setProperty("--accent-hover", rgbToHex(hoverRgb));
    root.style.setProperty("--accent-fg", fg);
    root.style.setProperty("--accent-soft", `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${resolvedTheme === "dark" ? 0.2 : 0.12})`);
    root.style.setProperty("--accent-text", safeAccent);
  } else {
    for (const v of OVERRIDDEN_ACCENT_VARS) {
      root.style.removeProperty(v);
    }
    if (rawAccent === "black" || rawAccent === "blue" || rawAccent === "purple" || rawAccent === "green") {
      root.dataset.accent = rawAccent;
    }
  }
}

export function formatWatermarkText(
  template: string | null | undefined,
  vars: { displayName?: string | null; email?: string | null; enterpriseName?: string | null },
): string {
  const base = (template || "{displayName} · {email}").trim() || "{displayName}";
  return base
    .replaceAll("{displayName}", vars.displayName?.trim() || "")
    .replaceAll("{email}", vars.email?.trim() || "")
    .replaceAll("{enterpriseName}", vars.enterpriseName?.trim() || "")
    .replace(/^\s*·\s*|\s*·\s*$/g, "")
    .trim();
}
