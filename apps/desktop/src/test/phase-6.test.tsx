import { useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import indexHtmlRaw from "../../index.html?raw";
import mobileCssRaw from "../styles/mobile.css?raw";
import tokensCssRaw from "../styles/tokens.css?raw";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { Modal } from "../components/ui/Dialog";
import { TooltipProvider } from "../components/ui/Tooltip";
import { getVisibleSettingsTabs } from "../features/settings/SettingsView";
import { isHostedWebMode } from "../lib/glass";
import { resolveRuntimeApiBaseUrl } from "../lib/runtime-url";
import { installScrollbarHoverObserver } from "../lib/scrollbar-hover";
import { generateUuidV4, installCryptoRandomUuidPolyfill } from "../lib/uuid-polyfill";
import { syncMobileViewportMetrics } from "../lib/viewport";
import {
  clearWebAuthToken,
  readWebAuthToken,
  subscribeCrossTabWebSignOut,
  WEB_AUTH_TOKEN_KEY,
  writeWebAuthToken,
} from "../lib/web-auth-storage";
import { AuthProvider, useAuth } from "../stores/auth";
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
    expect(hostedPersonalTabs).toContain("model");
    expect(hostedPersonalTabs).toContain("cloud-computers");

    const hostedEnterpriseTabs = getVisibleSettingsTabs({
      isEnterprise: true,
      isHostedWeb: true,
    });
    expect(hostedEnterpriseTabs).not.toContain("model");
    expect(hostedEnterpriseTabs).not.toContain("providers");
    expect(hostedEnterpriseTabs).not.toContain("keyboard");
    expect(hostedEnterpriseTabs).not.toContain("server");
    expect(hostedEnterpriseTabs).not.toContain("tools");
    expect(hostedEnterpriseTabs).not.toContain("cloud-computers");
    expect(hostedEnterpriseTabs).toContain("usage");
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

      // Without an active soft keyboard (e.g. desktop window resize), stay on CSS `100dvh`
      // so `.bs-app-viewport` never lags behind a frozen pixel height.
      Object.defineProperty(window, "visualViewport", {
        value: { height: 844, offsetTop: 0, scale: 1 },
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

      // Re-open drawer, verify floating footer + safe-area bottom clearance + touch targets + auto-close on nav click
      fireEvent.click(screen.getByRole("button", { name: "Expand sidebar" }));
      const sidebar = screen.getByTestId("workspace-sidebar");
      expect(sidebar.className).toContain("relative");
      expect(sidebar.className).not.toContain("pb-2.5");
      const sidebarNav = sidebar.querySelector("nav");
      expect(sidebarNav?.className).toContain("pb-[calc(57px+env(safe-area-inset-bottom,0px))]");
      expect(sidebar.querySelector(".bs-sidebar-footer")).not.toBeNull();

      // Sidebar action buttons mount real bs-touch-target class
      const sidebarButtons = sidebar.querySelectorAll("button");
      expect(sidebarButtons.length).toBeGreaterThan(0);
      for (const btn of Array.from(sidebarButtons)) {
        expect(btn.className).toContain("bs-touch-target");
      }

      // Clicking a navigation action (Goals) on mobile (<768px) automatically closes the slide-over drawer
      fireEvent.click(screen.getByRole("button", { name: "Goals" }));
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

  it("defaults right inspector to collapsed on desktop and smoothly toggles both sidebars", async () => {
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      configurable: true,
      value: vi.fn().mockImplementation((query: string) => ({
        matches: false,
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
      const { container, unmount } = render(
        <TooltipProvider>
          <AuthProvider>
            <WorkspaceProvider>
              <WorkspaceShell
                locale="en-US"
                appearance="dark"
                accent="black"
                glassDisabled={false}
                glassBackend="liquid-glass"
                desktopHost
                onChangeLocale={vi.fn()}
                onChangeAppearance={vi.fn()}
                onChangeAccent={vi.fn()}
                onToggleGlassDisabled={vi.fn()}
              />
            </WorkspaceProvider>
          </AuthProvider>
        </TooltipProvider>,
      );

      // Right sidebar defaults to collapsed on desktop; left sidebar starts expanded
      expect(screen.queryByTestId("workspace-inspector")).toBeNull();
      const leftSidebar = screen.getByTestId("workspace-sidebar");
      expect(leftSidebar.getAttribute("data-state")).toBe("open");

      // Footer account trigger opens the account menu directly
      const accountTrigger = screen.getByTestId("sidebar-account-trigger");
      expect(accountTrigger.getAttribute("aria-haspopup")).toBe("menu");

      // Chat view removes top title bar and renders only the floating Liquid Glass bot capsule
      expect(container.querySelector("header.bs-workspace-header")).toBeNull();
      // Without a bot conversation there is no capsule (it appears for 1:1 bot chats)
      expect(screen.queryByTestId("chat-bot-pill")).toBeNull();

      // Sidebar toggle sits anchored right of macOS traffic lights
      const toggleAnchor = container.querySelector(".bs-sidebar-toggle-anchor");
      expect(toggleAnchor?.getAttribute("data-desktop-host")).toBe("true");
      expect(toggleAnchor?.getAttribute("data-floating")).toBeNull();

      // No brand row; top utility bar keeps Search / Goals / Add without My Bots/Channels split
      expect(screen.queryByText("Outcome")).toBeNull();
      expect(screen.getByRole("button", { name: "Search chats, bots, or files" })).toBeTruthy();
      expect(screen.getByRole("button", { name: "Goals" })).toBeTruthy();
      expect(screen.getByRole("button", { name: "New" })).toBeTruthy();
      expect(screen.queryByText("My Bots")).toBeNull();
      expect(screen.queryByText("Channels")).toBeNull();

      // Collapse left sidebar -> transitions to closed and unmounts cleanly while toggle floats in glass capsule
      fireEvent.click(screen.getByRole("button", { name: "Collapse sidebar" }));
      expect(leftSidebar.getAttribute("data-state")).toBe("closed");
      expect(toggleAnchor?.getAttribute("data-floating")).toBe("true");
      await waitFor(() => {
        expect(screen.queryByTestId("workspace-sidebar")).toBeNull();
      });

      // Expand left sidebar -> mounts and transitions back to open
      fireEvent.click(screen.getByRole("button", { name: "Expand sidebar" }));
      await waitFor(() => {
        expect(screen.getByTestId("workspace-sidebar").getAttribute("data-state")).toBe("open");
      });

      // Clicking "Connect apps" expands the pill and navigates to Plugins
      const connectAppsBtn = screen.getByTestId("sidebar-connect-apps");
      const sidebarFooter = connectAppsBtn.closest(".bs-sidebar-footer")!;
      expect(connectAppsBtn.getAttribute("data-expanded")).toBeNull();
      expect(sidebarFooter.getAttribute("data-connect-expanded")).toBeNull();
      // Hover expands the pill and hides account text in lockstep
      fireEvent.pointerEnter(connectAppsBtn, { pointerType: "mouse" });
      expect(connectAppsBtn.getAttribute("data-expanded")).toBe("true");
      expect(sidebarFooter.getAttribute("data-connect-expanded")).toBe("true");
      fireEvent.pointerLeave(connectAppsBtn, { pointerType: "mouse" });
      expect(connectAppsBtn.getAttribute("data-expanded")).toBeNull();
      expect(sidebarFooter.getAttribute("data-connect-expanded")).toBeNull();
      fireEvent.click(connectAppsBtn);
      expect(connectAppsBtn.getAttribute("data-expanded")).toBe("true");

      unmount();
    } finally {
      Object.defineProperty(window, "matchMedia", {
        writable: true,
        configurable: true,
        value: origMatchMedia,
      });
    }
  });

  it("unifies 1:1 bot conversations without duplicate channel entries and supports pinning into the pinned grid", async () => {
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      configurable: true,
      value: vi.fn().mockImplementation((query: string) => ({
        matches: false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    });

    function AutoDemoBootstrap() {
      const { session, enterDemoMode } = useAuth();
      useEffect(() => {
        if (!session) void enterDemoMode("personal");
      }, [session, enterDemoMode]);
      return null;
    }

    try {
      const { unmount } = render(
        <TooltipProvider>
          <AuthProvider>
            <AutoDemoBootstrap />
            <WorkspaceProvider>
              <WorkspaceShell
                locale="zh-CN"
                appearance="dark"
                accent="black"
                glassDisabled={false}
                glassBackend="liquid-glass"
                desktopHost
                onChangeLocale={vi.fn()}
                onChangeAppearance={vi.fn()}
                onChangeAccent={vi.fn()}
                onToggleGlassDisabled={vi.fn()}
              />
            </WorkspaceProvider>
          </AuthProvider>
        </TooltipProvider>,
      );

      // Wait for demo bootstrap snapshot to populate the unified bot roster
      const botList = await screen.findByTestId("sidebar-bot-list");
      // Each bot appears exactly ONCE (no separate Channels duplicate for direct bot_dm)
      expect(botList.querySelectorAll("button.bs-bot-row").length).toBeGreaterThanOrEqual(4);
      const atlasMentions = Array.from(botList.querySelectorAll("button.bs-bot-row")).filter((el) =>
        el.textContent?.includes("项目管家 Atlas"),
      );
      expect(atlasMentions.length).toBe(1);

      // Open the first bot: its glass capsule opens the inspector (computer + Activity/Library tabs)
      fireEvent.click(botList.querySelector("button.bs-bot-row") as HTMLButtonElement);
      fireEvent.click(await screen.findByTestId("chat-bot-pill"));
      await waitFor(() => {
        expect(screen.getByTestId("workspace-inspector").getAttribute("data-state")).toBe("open");
      });
      expect(screen.queryByTestId("chat-bot-pill")).toBeNull();
      expect(screen.getByTestId("vnc-takeover-panel")).toBeTruthy();
      expect(screen.getByRole("radio", { name: "活动" })).toBeTruthy();
      expect(screen.getByRole("radio", { name: "资料库" })).toBeTruthy();
      // Activity tab: the bot's scheduled tasks first, the run log folded behind a disclosure row.
      const routines = await screen.findByTestId("inspector-routines");
      expect(await within(routines).findByText("新合同上传自动触发法务初筛")).toBeTruthy();
      expect(within(routines).getByText("事件触发 · 已暂停")).toBeTruthy();
      const runLogToggle = screen.getByTestId("inspector-run-log-toggle");
      expect(runLogToggle.getAttribute("aria-expanded")).toBe("false");
      expect(screen.queryByTestId("bot-activity-log")).toBeNull();
      fireEvent.click(runLogToggle);
      expect(runLogToggle.getAttribute("aria-expanded")).toBe("true");
      expect(await screen.findByTestId("bot-activity-log")).toBeTruthy();
      // Opening the log folds the scheduled tasks away; the layout above the tabs is untouched.
      expect(screen.queryByTestId("inspector-routines")).toBeNull();
      expect(screen.getByTestId("vnc-takeover-panel")).toBeTruthy();
      fireEvent.click(runLogToggle);
      expect(screen.queryByTestId("bot-activity-log")).toBeNull();
      expect(await screen.findByTestId("inspector-routines")).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "关闭" }));
      await waitFor(() => {
        expect(screen.queryByTestId("workspace-inspector")).toBeNull();
      });
      expect(screen.getByTestId("chat-bot-pill")).toBeTruthy();

      // Pin the first bot -> appears in sidebar-pinned-grid and leaves sidebar-bot-list
      const pinButtons = screen.getAllByRole("button", { name: "置顶" });
      fireEvent.click(pinButtons[0]!);
      const pinnedGrid = await screen.findByTestId("sidebar-pinned-grid");
      expect(pinnedGrid.querySelectorAll("button.bs-pinned-tile").length).toBe(1);

      // Unpin -> returns cleanly to the unified list and hides pinned grid
      fireEvent.click(screen.getByRole("button", { name: "取消置顶" }));
      await waitFor(() => {
        expect(screen.queryByTestId("sidebar-pinned-grid")).toBeNull();
      });

      unmount();
    } finally {
      Object.defineProperty(window, "matchMedia", {
        writable: true,
        configurable: true,
        value: origMatchMedia,
      });
    }
  });

  it("renders floating overlay scrollbars that thicken on stationary hover and auto-hide after 3s idle", () => {
    vi.useFakeTimers();
    const cleanup = installScrollbarHoverObserver({ dwellMs: 140, idleHideMs: 3000, fadeOutMs: 300 });
    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    Object.defineProperty(scroller, "scrollHeight", { value: 800, configurable: true });
    Object.defineProperty(scroller, "clientHeight", { value: 300, configurable: true });
    scroller.getBoundingClientRect = () =>
      ({ left: 0, top: 0, right: 200, bottom: 300, width: 200, height: 300 } as DOMRect);
    document.body.appendChild(scroller);

    const makePointer = (type: string, clientX: number, clientY: number) => {
      const ev = new Event(type, { bubbles: true }) as PointerEvent;
      Object.defineProperty(ev, "clientX", { value: clientX });
      Object.defineProperty(ev, "clientY", { value: clientY });
      return ev;
    };

    try {
      // Scrolling shows a floating overlay scrollbar (0px layout footprint) in thin mode
      scroller.dispatchEvent(new Event("scroll"));
      const bar = document.querySelector<HTMLElement>(".bs-overlay-scrollbar[data-axis='y']");
      expect(bar).not.toBeNull();
      expect(bar?.dataset.visible).toBe("true");
      expect(bar?.dataset.engaged).toBeUndefined();

      // Still visible before 3s idle, then smoothly fades out at 3s and unmounts after fade
      vi.advanceTimersByTime(2900);
      expect(bar?.dataset.visible).toBe("true");
      vi.advanceTimersByTime(120);
      expect(bar?.dataset.visible).toBe("false");
      vi.advanceTimersByTime(320);
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();

      // Sweeping across scrollbar edge without resting does not engage or flash
      scroller.dispatchEvent(makePointer("pointermove", 196, 100));
      vi.advanceTimersByTime(80);
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();
      scroller.dispatchEvent(makePointer("pointermove", 197, 120));
      vi.advanceTimersByTime(80);
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();

      // Resting on scrollbar edge for dwell duration snaps overlay bar into engaged thicker state
      vi.advanceTimersByTime(70);
      const engagedBar = document.querySelector<HTMLElement>(".bs-overlay-scrollbar[data-axis='y']");
      expect(engagedBar?.dataset.visible).toBe("true");
      expect(engagedBar?.dataset.engaged).toBe("true");

      // While pointer stays on edge, it does not auto-hide even past 3s
      vi.advanceTimersByTime(4000);
      expect(engagedBar?.dataset.visible).toBe("true");

      // Leaving scrollbar edge disengages back to thin hairline and auto-hides after 3s idle
      scroller.dispatchEvent(makePointer("pointermove", 120, 120));
      expect(engagedBar?.dataset.engaged).toBeUndefined();
      vi.advanceTimersByTime(3000);
      expect(engagedBar?.dataset.visible).toBe("false");
      vi.advanceTimersByTime(320);
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();
    } finally {
      cleanup();
      scroller.remove();
      vi.useRealTimers();
    }
  });

  it("removes overlay scrollbars immediately when their container closes or unmounts", async () => {
    const cleanup = installScrollbarHoverObserver({ dwellMs: 140, idleHideMs: 3000, fadeOutMs: 300 });
    const makeScroller = () => {
      const scroller = document.createElement("div");
      scroller.style.overflowY = "auto";
      Object.defineProperty(scroller, "scrollHeight", { value: 800, configurable: true });
      Object.defineProperty(scroller, "clientHeight", { value: 300, configurable: true });
      scroller.getBoundingClientRect = () =>
        ({ left: 0, top: 0, right: 200, bottom: 300, width: 200, height: 300 } as DOMRect);
      return scroller;
    };
    const nextFrame = () => new Promise((resolve) => window.requestAnimationFrame(() => resolve(null)));
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.dataset.state = "open";
    dialog.getBoundingClientRect = () =>
      ({ left: 0, top: 0, right: 400, bottom: 400, width: 400, height: 400 } as DOMRect);
    const dialogScroller = makeScroller();
    dialog.appendChild(dialogScroller);
    const panelScroller = makeScroller();
    document.body.append(dialog, panelScroller);

    try {
      // Dialog entering its exit animation (Radix data-state="closed") drops its bar at once
      dialogScroller.dispatchEvent(new Event("scroll"));
      expect(document.querySelector(".bs-overlay-scrollbar")).not.toBeNull();
      dialog.dataset.state = "closed";
      await nextFrame();
      await nextFrame();
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();

      // Scrolling a closing container never resurrects its bar
      dialogScroller.dispatchEvent(new Event("scroll"));
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();

      // Unmounted container drops its bar without waiting for the 3s idle timer
      panelScroller.dispatchEvent(new Event("scroll"));
      expect(document.querySelector(".bs-overlay-scrollbar")).not.toBeNull();
      panelScroller.remove();
      await nextFrame();
      await nextFrame();
      expect(document.querySelector(".bs-overlay-scrollbar")).toBeNull();
    } finally {
      cleanup();
      dialog.remove();
      panelScroller.remove();
    }
  });
});
