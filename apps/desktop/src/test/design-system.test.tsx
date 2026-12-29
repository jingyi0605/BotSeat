import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { DesignShowcase } from "../app/DesignShowcase";
import { SHOWCASE_MESSAGES } from "../i18n/showcase";
import {
  applyGlassCapabilitiesToDocument,
  getGlassCapabilities,
  isHostedWebMode,
  isTauriDesktop,
  setNativeGlassEnabled,
} from "../lib/glass";
import { applyThemeToDocument, installWindowActivityObserver, type AccentColor } from "../lib/theme";
import componentsCss from "../styles/components.css?raw";
import glassCss from "../styles/glass.css?raw";
import tokensCss from "../styles/tokens.css?raw";

const UI_PRIMITIVE_SOURCES = import.meta.glob<string>("../components/ui/*.tsx", {
  query: "?raw",
  import: "default",
  eager: true,
});

describe("BotSeat Design System (Phase 0.2)", () => {
  it("enforces zero hardcoded hex color literals in reusable UI primitives", () => {
    const entries = Object.entries(UI_PRIMITIVE_SOURCES);
    expect(entries.length).toBeGreaterThanOrEqual(6);
    for (const [file, content] of entries) {
      expect(content, `${file} must consume semantic CSS tokens`).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    }
  });
  it("keeps zh-CN and en-US showcase dictionaries 100% key-symmetric", () => {
    const zhKeys = Object.keys(SHOWCASE_MESSAGES["zh-CN"]).sort();
    const enKeys = Object.keys(SHOWCASE_MESSAGES["en-US"]).sort();
    expect(zhKeys).toEqual(enKeys);
  });

  it("applies all 8 theme combinations (2 appearances x 4 accents) and solid fallback to documentElement", () => {
    const accents: AccentColor[] = ["black", "blue", "purple", "green"];
    for (const appearance of ["light", "dark"] as const) {
      for (const accent of accents) {
        const resolved = applyThemeToDocument({
          appearance,
          accent,
          glassDisabled: false,
          glassBackend: "liquid-glass",
          locale: "zh-CN",
        });
        expect(resolved).toBe(appearance);
        expect(document.documentElement.dataset.theme).toBe(appearance);
        expect(document.documentElement.dataset.accent).toBe(accent);
        expect(document.documentElement.dataset.glassDisabled).toBe("false");
        expect(document.documentElement.dataset.glassBackend).toBe("liquid-glass");
      }
    }

    applyThemeToDocument({
      appearance: "dark",
      accent: "blue",
      glassDisabled: true,
      glassBackend: "liquid-glass",
      locale: "en-US",
    });
    expect(document.documentElement.dataset.glassDisabled).toBe("true");
    expect(document.documentElement.dataset.glassBackend).toBe("css-fallback");
    expect(document.documentElement.lang).toBe("en-US");
  });

  it("renders interactive DesignShowcase across theme, accent, glass fallback, locale, approval card and ops tabs", () => {
    render(<DesignShowcase />);

    // Default Ceramic Light + Black + zh-CN
    expect(screen.getByText("BotSeat 设计系统与组件画廊")).toBeInTheDocument();
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(document.documentElement.dataset.accent).toBe("black");

    // Switch to Obsidian Dark + Purple + Solid Fallback + English
    fireEvent.click(screen.getByRole("radio", { name: "Obsidian 深色" }));
    expect(document.documentElement.dataset.theme).toBe("dark");

    fireEvent.click(screen.getByRole("radio", { name: "鸢尾紫" }));
    expect(document.documentElement.dataset.accent).toBe("purple");

    fireEvent.click(screen.getByRole("radio", { name: "实色降级" }));
    expect(document.documentElement.dataset.glassDisabled).toBe("true");

    fireEvent.click(screen.getByRole("radio", { name: "EN" }));
    expect(screen.getByText("BotSeat Design System & Component Showcase")).toBeInTheDocument();

    // Interactive Risk Approval Card
    fireEvent.click(screen.getByRole("button", { name: "Allow Once" }));
    expect(screen.getByText("Approved once — sending external message")).toBeInTheDocument();

    // Switch to Tokens tab & Components/Ops tab
    fireEvent.click(screen.getByRole("radio", { name: "Tokens & Typography" }));
    expect(screen.getByText("Surface, Chat & Status Tokens")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("radio", { name: "Components & Ops" }));
    expect(screen.getByText("Unknown")).toBeInTheDocument();
    expect(screen.getByText("Multi-Sandbox Deployment Modes (Spec 003 / 007)")).toBeInTheDocument();
  });

  it("enforces Windows & cross-platform GPU performance guards", () => {
    // No permanent will-change on static controls
    expect(componentsCss).not.toMatch(/will-change\s*:/);

    // Full-screen modal backdrop must not trigger 100%-viewport backdrop-filter blur
    const overlayBlock = componentsCss.match(/\.bs-dialog-overlay\s*\{[^}]*\}/)?.[0] ?? "";
    expect(overlayBlock).not.toMatch(/backdrop-filter/);

    // Modal body must use auto flex-basis inside `height: fit-content` column flex dialogs
    // so WebKit does not collapse modal bodies to padding-only height, while header/footer
    // stay non-shrinking when the body overflows `max-height`.
    const dialogBodyBlock = componentsCss.match(/\.bs-dialog-body\s*\{[^}]*\}/)?.[0] ?? "";
    expect(dialogBodyBlock).toMatch(/flex\s*:\s*1\s+1\s+auto/);
    expect(dialogBodyBlock).toMatch(/min-height\s*:\s*0/);
    expect(dialogBodyBlock).toMatch(/overflow-y\s*:\s*auto/);
    const dialogFooterBlock = componentsCss.match(/\.bs-dialog-footer\s*\{[^}]*\}/)?.[0] ?? "";
    expect(dialogFooterBlock).toMatch(/flex-shrink\s*:\s*0/);

    // Base / Windows sidebar footer progressive blur layers must not combine
    // backdrop-filter with mask-image (Chromium/WebView2 on Windows drops
    // backdrop-filter when masked); feathered masks are scoped to macOS WebKit.
    const baseBlurBlocks =
      componentsCss.match(
        /(?:^|\n)\s*\.bs-sidebar-footer-blur-layer(?::nth-child\(\d+\))?\s*\{[^}]*\}/g,
      ) ?? [];
    expect(baseBlurBlocks.length).toBeGreaterThanOrEqual(6);
    expect(baseBlurBlocks.some((block) => /backdrop-filter/.test(block))).toBe(true);
    for (const block of baseBlurBlocks) {
      expect(block).not.toMatch(/mask-image/);
    }
    expect(componentsCss).not.toMatch(
      /\[data-platform="windows"\][^{]*\.bs-sidebar-footer-blur-layer[^{]*\{[^}]*mask-image/,
    );
    expect(componentsCss).toMatch(
      /\[data-platform="macos"\][^{]*\.bs-sidebar-footer-blur-layer:nth-child\(1\)\s*\{[^}]*mask-image/,
    );
    expect(componentsCss).toContain(".bs-sidebar-nav");

    // Windows platform tightens in-page blur radii and exposes native Mica through the workspace sidebar
    expect(tokensCss).toContain('[data-platform="windows"]');
    expect(glassCss).toContain('[data-platform="windows"][data-glass-backend="mica"]');
    expect(glassCss).toContain(
      '[data-platform="windows"][data-glass-disabled="false"][data-glass-backend="mica"] .bs-workspace-viewport',
    );
    expect(glassCss).toContain('[data-window-inactive="true"] .bs-status-pulse::after');
  });

  it("pauses idle animations by toggling data-window-inactive on blur/focus", () => {
    const cleanup = installWindowActivityObserver();
    fireEvent.blur(window);
    expect(document.documentElement.dataset.windowInactive).toBe("true");
    fireEvent.focus(window);
    expect(document.documentElement.dataset.windowInactive).toBe("false");
    cleanup();
  });

  it("gracefully falls back in Hosted Web mode and syncs GlassCapabilities onto documentElement", async () => {
    expect(isTauriDesktop()).toBe(false);
    expect(isHostedWebMode()).toBe(true);

    const caps = await getGlassCapabilities();
    expect(caps.backend).toBe("css-fallback");
    expect(caps.platform).toBe("web");

    const disabledCaps = await setNativeGlassEnabled(false);
    expect(disabledCaps.nativeGlassDisabled).toBe(true);

    applyGlassCapabilitiesToDocument({
      backend: "mica",
      platform: "windows",
      osMajorVersion: 11,
      reduceTransparency: false,
      nativeGlassDisabled: false,
      supportsLiquidGlass: false,
    });
    expect(document.documentElement.dataset.platform).toBe("windows");
    expect(document.documentElement.dataset.glassBackend).toBe("mica");
    expect(document.documentElement.dataset.glassDisabled).toBe("false");
  });
});
