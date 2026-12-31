import { useMemo } from "react";
import { formatWatermarkText } from "../../lib/enterprise-branding";
import type { EnterpriseBrandingProfile } from "../../lib/types";

export interface BrandingWatermarkProps {
  branding: EnterpriseBrandingProfile | null | undefined;
  displayName?: string | null;
  email?: string | null;
  enterpriseName?: string | null;
}

/**
 * Non-interactive tiled diagonal watermark overlay rendered exclusively in
 * Enterprise Spaces when enabled by the enterprise administrator (Spec 018 P1).
 */
export function BrandingWatermark({
  branding,
  displayName,
  email,
  enterpriseName,
}: BrandingWatermarkProps) {
  const enabled = Boolean(branding?.enabled && branding.watermark?.enabled);
  const text = useMemo(
    () =>
      enabled
        ? formatWatermarkText(branding?.watermark.template, {
            displayName,
            email,
            enterpriseName: branding?.identity.brandName || enterpriseName,
          })
        : "",
    [enabled, branding, displayName, email, enterpriseName],
  );

  const svgDataUrl = useMemo(() => {
    if (!enabled || !text) return null;
    const opacity = Math.max(0.03, Math.min(0.2, branding?.watermark.opacity ?? 0.08));
    const angle = Math.max(-60, Math.min(60, branding?.watermark.angle ?? -24));
    const escaped = text
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;");
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200"><text x="50%" y="50%" dominant-baseline="middle" text-anchor="middle" fill="rgba(128,136,152,${opacity})" font-family="-apple-system,BlinkMacSystemFont,PingFang SC,sans-serif" font-size="13" font-weight="600" transform="rotate(${angle} 160 100)">${escaped}</text></svg>`;
    return `url("data:image/svg+xml;utf8,${encodeURIComponent(svg)}")`;
  }, [enabled, text, branding?.watermark.opacity, branding?.watermark.angle]);

  if (!svgDataUrl) return null;

  return (
    <div
      data-testid="enterprise-branding-watermark"
      aria-hidden="true"
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 90,
        pointerEvents: "none",
        userSelect: "none",
        backgroundImage: svgDataUrl,
        backgroundRepeat: "repeat",
      }}
    />
  );
}
