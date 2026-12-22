import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import indexHtmlRaw from "../../index.html?raw";
import mobileCssRaw from "../styles/mobile.css?raw";
import tokensCssRaw from "../styles/tokens.css?raw";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { Modal } from "../components/ui/Dialog";
import { TooltipProvider } from "../components/ui/Tooltip";
import { LiveVoicePanel } from "../features/screen-voice/LiveVoicePanel";
import { getVisibleSettingsTabs } from "../features/settings/SettingsView";
import { isHostedWebMode } from "../lib/glass";
import { isInsecureHttpContext, resolveRuntimeApiBaseUrl } from "../lib/runtime-url";
import { generateUuidV4, installCryptoRandomUuidPolyfill } from "../lib/uuid-polyfill";
import { syncMobileViewportMetrics } from "../lib/viewport";
import {
  clearWebAuthToken,
  readWebAuthToken,
  subscribeCrossTabWebSignOut,
  WEB_AUTH_TOKEN_KEY,
  writeWebAuthToken,
} from "../lib/web-auth-storage";
import { AuthProvider } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";

describe("Phase 6 — Hosted Web Mode, Non-Secure HTTP Compatibility & Mobile 100dvh", () => {
  it("locks Hosted Web API base to window.location.origin and filters desktop-only settings", () => {
    expect(isHostedWebMode()).toBe(true);
    expect(resolveRuntimeApiBaseUrl("https://other.example.com")).toBe(window.location.origin);

    const hostedPersonalTabs = getVisibleSettingsTabs({
      isEnterprise: false,
      isHostedWeb: true,
    });
    expect(hostedPersonalTabs).not.toContain("keyboard");
    expect(hostedPersonalTabs).not.toContain("computer");
    expect(hostedPersonalTabs).toContain("model");

    const hostedEnterpriseTabs = getVisibleSettingsTabs({
      isEnterprise: true,
      isHostedWeb: true,
    });
    expect(hostedEnterpriseTabs).not.toContain("model");
    expect(hostedEnterpriseTabs).not.toContain("keyboard");
    expect(hostedEnterpriseTabs).not.toContain("computer");
  });

  it("provides RFC 4122 v4 UUID polyfill when crypto.randomUUID is missing on plain LAN HTTP", () => {
    const uuid = generateUuidV4();
    expect(uuid).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i,
    );

    const origDesc = Object.getOwnPropertyDescriptor(globalThis.crypto, "randomUUID");
    try {
      Object.defineProperty(globalThis.crypto, "randomUUID", {
        value: undefined,
        configurable: true,
        writable: true,
      });
      expect(installCryptoRandomUuidPolyfill()).toBe(true);
      const polyfilled = globalThis.crypto.randomUUID();
      expect(polyfilled).toMatch(
        /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i,
      );
    } finally {
      if (origDesc) {
        Object.defineProperty(globalThis.crypto, "randomUUID", origDesc);
      }
    }
  });

  it("persists web tokens and synchronizes cross-tab sign-out via storage event", () => {
    clearWebAuthToken();
    writeWebAuthToken("web-token-abc");
    expect(readWebAuthToken()).toBe("web-token-abc");

    const onSignOut = vi.fn();
    const unsub = subscribeCrossTabWebSignOut(onSignOut);
    try {
      const ev = new Event("storage") as StorageEvent;
      Object.defineProperty(ev, "key", { value: WEB_AUTH_TOKEN_KEY });
      Object.defineProperty(ev, "newValue", { value: null });
      window.dispatchEvent(ev);
      expect(onSignOut).toHaveBeenCalledTimes(1);
      expect(readWebAuthToken()).toBeNull();
    } finally {
      unsub();
      clearWebAuthToken();
    }
  });

  it("shows HTTPS guidance banner in LiveVoicePanel under insecure HTTP context", () => {
    const origSecure = Object.getOwnPropertyDescriptor(window, "isSecureContext");
    try {
      Object.defineProperty(window, "isSecureContext", {
        value: false,
        configurable: true,
      });
      expect(isInsecureHttpContext()).toBe(true);
      render(
        <LiveVoicePanel
          api={null}
          channelId="ch-1"
          locale="en-US"
          enterprisePaused={false}
        />,
      );
      expect(screen.getByText(/Microphone unavailable over plain HTTP/i)).toBeTruthy();
    } finally {
      if (origSecure) {
        Object.defineProperty(window, "isSecureContext", origSecure);
      }
    }
  });

  it("tracks soft-keyboard inset via visualViewport while ignoring pinch-zoom", () => {
    expect(indexHtmlRaw).toContain("viewport-fit=cover");
    expect(indexHtmlRaw).toContain("interactive-widget=resizes-content");
    expect(tokensCssRaw).toContain("--z-backdrop: 25;");
    // `.bs-app-viewport` shrinks via `--app-vh` alone and must NOT double-subtract `--keyboard-inset`
    const viewportBlock = mobileCssRaw.match(/\.bs-app-viewport\s*\{[^}]*\}/)?.[0] ?? "";
    expect(viewportBlock).toContain("var(--app-vh, 100dvh)");
    expect(viewportBlock).not.toContain("--keyboard-inset");
    const fullscreenBlock =
      mobileCssRaw.match(/\.bs-mobile-fullscreen-modal\s*\{[^}]*\}/)?.[0] ?? "";
    expect(fullscreenBlock).toContain("env(safe-area-inset-top");
    expect(fullscreenBlock).toContain("env(safe-area-inset-bottom");

    const origInnerHeight = Object.getOwnPropertyDescriptor(window, "innerHeight");
    const origVv = Object.getOwnPropertyDescriptor(window, "visualViewport");
    try {
      Object.defineProperty(window, "innerHeight", { value: 844, configurable: true });
      Object.defineProperty(window, "visualViewport", {
        value: { height: 500, offsetTop: 0, scale: 1 },
        configurable: true,
      });
      syncMobileViewportMetrics();
      expect(document.documentElement.style.getPropertyValue("--app-vh")).toBe("500px");
      expect(document.documentElement.style.getPropertyValue("--keyboard-inset")).toBe("344px");

      // Pinch zoom (scale > 1) must NOT be misclassified as keyboard height
      Object.defineProperty(window, "visualViewport", {
        value: { height: 420, offsetTop: 0, scale: 1.5 },
        configurable: true,
      });
      syncMobileViewportMetrics();
      expect(document.documentElement.style.getPropertyValue("--app-vh")).toBe("100dvh");
      expect(document.documentElement.style.getPropertyValue("--keyboard-inset")).toBe("0px");
    } finally {
      if (origInnerHeight) Object.defineProperty(window, "innerHeight", origInnerHeight);
      if (origVv) {
        Object.defineProperty(window, "visualViewport", origVv);
      } else {
        delete (window as unknown as Record<string, unknown>).visualViewport;
      }
    }
  });

  it("mounts real touch-target classes, scrim backdrop, mobile drawer auto-close, and fullscreen modal", async () => {
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      configurable: true,
      value: vi.fn().mockImplementation((query: string) => ({
        matches: query === "(max-width: 767px)" || query === "(max-width: 1023px)",
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    });

    try {
      const { unmount } = render(
        <TooltipProvider>
          <AuthProvider>
            <WorkspaceProvider>
              <WorkspaceShell
                locale="en-US"
                appearance="light"
                accent="black"
                glassDisabled={false}
                glassBackend="css-fallback"
                desktopHost={false}
                onChangeLocale={vi.fn()}
                onChangeAppearance={vi.fn()}
                onChangeAccent={vi.fn()}
                onToggleGlassDisabled={vi.fn()}
              />
            </WorkspaceProvider>
          </AuthProvider>
        </TooltipProvider>,
      );

      // Mobile starts with both sidebar and right inspector collapsed so main canvas is unobstructed
      expect(screen.queryByTestId("workspace-sidebar")).toBeNull();
      expect(screen.queryByTestId("inspector-mobile-drawer")).toBeNull();
      const expandBtn = screen.getByRole("button", { name: "Expand sidebar" });
      expect(expandBtn.className).toContain("bs-touch-target");
      fireEvent.click(expandBtn);

      // Drawer backdrop uses --z-backdrop + --bg-scrim + localized close label
      const backdrop = screen.getByTestId("mobile-sidebar-backdrop");
      expect(backdrop.className).toContain("z-[var(--z-backdrop)]");
      expect(backdrop.className).toContain("bg-[var(--bg-scrim)]");
      expect(backdrop.getAttribute("aria-label")).toBe("Close sidebar");

      // Clicking backdrop closes drawer cleanly
      fireEvent.click(backdrop);
      await waitFor(() => {
        expect(screen.queryByTestId("workspace-sidebar")).toBeNull();
      });

      // Re-open drawer, verify safe-area bottom + touch targets + auto-close on nav click
      fireEvent.click(screen.getByRole("button", { name: "Expand sidebar" }));
      const sidebar = screen.getByTestId("workspace-sidebar");
      expect(sidebar.className).toContain("pb-[max(10px,env(safe-area-inset-bottom))]");
      expect(sidebar.className).not.toContain("pb-2.5");

      // Primary nav buttons mount real bs-touch-target class
      const navButtons = sidebar.querySelectorAll("nav button");
      expect(navButtons.length).toBeGreaterThan(0);
      for (const btn of Array.from(navButtons)) {
        expect(btn.className).toContain("bs-touch-target");
      }

      // Clicking a nav item on mobile (<768px) automatically closes the slide-over drawer
      fireEvent.click(navButtons[1]!);
      await waitFor(() => {
        expect(screen.queryByTestId("workspace-sidebar")).toBeNull();
      });

      unmount();

      // Preview modal mounts bs-mobile-fullscreen-modal; compact confirmation dialog does not
      const { rerender } = render(
        <Modal open onOpenChange={vi.fn()} title="Preview" fullScreenOnMobile>
          <div>Body</div>
        </Modal>,
      );
      expect(screen.getByRole("dialog").className).toContain("bs-mobile-fullscreen-modal");

      rerender(
        <Modal open onOpenChange={vi.fn()} title="Confirm">
          <div>Small confirm</div>
        </Modal>,
      );
      expect(screen.getByRole("dialog").className).not.toContain("bs-mobile-fullscreen-modal");
    } finally {
      Object.defineProperty(window, "matchMedia", {
        writable: true,
        configurable: true,
        value: origMatchMedia,
      });
    }
  });
});
