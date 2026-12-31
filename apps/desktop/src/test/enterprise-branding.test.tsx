import { describe, expect, it, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import {
  applyDesktopBrandingToDocument,
  formatWatermarkText,
  readCachedEnterpriseBranding,
  resolveDesktopBrandAssetUrl,
  writeCachedEnterpriseBranding,
} from "../lib/enterprise-branding";
import { BrandingWatermark } from "../components/brand/BrandingWatermark";
import type { EnterpriseBrandingProfile } from "../lib/types";

function sampleBranding(): EnterpriseBrandingProfile {
  return {
    schemaVersion: 1,
    enabled: true,
    revision: 4,
    identity: {
      brandName: "星河智能助手",
      shortName: "星河AI",
      slogan: "安全可控的企业工作台",
      consoleSubtitle: "星河控制面",
      copyrightText: "© 2026 星河科技",
      hidePoweredBy: true,
      hidePublicLinks: true,
    },
    login: {
      title: "登录星河工作台",
      subtitle: "请使用企业域账号",
      heroMode: "brand_card",
      showHeroChips: false,
      notice: "仅限内部员工使用",
      backgroundFit: "cover",
      backgroundOverlayOpacity: 0.4,
    },
    theme: {
      accentColor: "#1D4ED8",
      defaultAppearance: "dark",
      allowUserThemeOverride: true,
    },
    workspace: {
      welcomeTitle: "欢迎回到星河",
      welcomeSubtitle: "选择数字员工开始协作",
      supportContact: "IT 服务台 8888",
      helpCenterUrl: "https://help.xinghe.corp",
      privacyPolicyUrl: "https://xinghe.corp/privacy",
      termsOfServiceUrl: "https://xinghe.corp/terms",
    },
    watermark: {
      enabled: true,
      template: "{displayName} · {email} · {enterpriseName}",
      opacity: 0.08,
      angle: -24,
    },
    client: {
      enableRuntimeAppIcon: true,
      enableRuntimeTrayIcon: true,
      enableBotDockBranding: true,
    },
    assets: {
      appIconLight: {
        assetId: "a1",
        slot: "appIconLight",
        url: "/api/v1/public/branding/assets/a1?v=123",
        sha256: "123",
      },
      loginBackgroundLight: {
        assetId: "a2",
        slot: "loginBackgroundLight",
        url: "/api/v1/public/branding/assets/a2?v=456",
        sha256: "456",
      },
    },
  };
}

describe("Spec 018: Desktop Enterprise Branding", () => {
  beforeEach(() => {
    const store = new Map<string, string>();
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => store.set(k, String(v)),
        removeItem: (k: string) => store.delete(k),
        clear: () => store.clear(),
      },
    });
    applyDesktopBrandingToDocument({ branding: null, resolvedTheme: "light" });
  });

  it("applies custom accent, title, and favicon in Enterprise Space and cleanly resets for Personal Space", () => {
    const branding = sampleBranding();
    applyDesktopBrandingToDocument({
      branding,
      resolvedTheme: "light",
      serverUrl: "https://hub.xinghe.corp",
    });

    expect(document.documentElement.dataset.enterpriseBranded).toBe("true");
    expect(document.title).toBe("星河智能助手");
    expect(document.documentElement.style.getPropertyValue("--accent")).toBe("#1d4ed8");

    // Reset on switching back to Personal Space
    applyDesktopBrandingToDocument({ branding: null, resolvedTheme: "light" });
    expect(document.documentElement.dataset.enterpriseBranded).toBeUndefined();
    expect(document.title).toBe("BotSeat");
    expect(document.documentElement.style.getPropertyValue("--accent")).toBe("");
  });

  it("resolves Hub relative branding asset URLs and caches per enterpriseId", () => {
    const branding = sampleBranding();
    expect(
      resolveDesktopBrandAssetUrl("https://hub.xinghe.corp", branding, "loginBackgroundLight"),
    ).toBe("https://hub.xinghe.corp/api/v1/public/branding/assets/a2?v=456");

    writeCachedEnterpriseBranding("ent-1", branding);
    expect(readCachedEnterpriseBranding("ent-1")?.identity.brandName).toBe("星河智能助手");
    expect(readCachedEnterpriseBranding("ent-2")).toBeNull();

    writeCachedEnterpriseBranding("ent-1", null);
    expect(readCachedEnterpriseBranding("ent-1")).toBeNull();
  });

  it("formats watermark template and renders non-interactive watermark overlay only when enabled", () => {
    const branding = sampleBranding();
    expect(
      formatWatermarkText(branding.watermark.template, {
        displayName: "周明远",
        email: "zmy@xinghe.corp",
        enterpriseName: "星河智能助手",
      }),
    ).toBe("周明远 · zmy@xinghe.corp · 星河智能助手");

    const { rerender } = render(
      <BrandingWatermark
        branding={branding}
        displayName="周明远"
        email="zmy@xinghe.corp"
        enterpriseName="星河科技"
      />,
    );
    expect(screen.getByTestId("enterprise-branding-watermark")).toBeTruthy();

    rerender(<BrandingWatermark branding={null} displayName="周明远" />);
    expect(screen.queryByTestId("enterprise-branding-watermark")).toBeNull();
  });
});
