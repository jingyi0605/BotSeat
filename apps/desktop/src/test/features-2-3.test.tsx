import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { VncTakeoverView } from "../features/screen-voice/VncTakeoverView";
import { getVisibleSettingsTabs, SettingsModal, SettingsView } from "../features/settings/SettingsView";
import { APP_MESSAGES } from "../i18n";
import { BotSeatApiError, HttpWorkspaceApi } from "../lib/api-client";
import { detectPreferredAudioFormat } from "../lib/audio-recorder";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import { readPersonalSpaceName, writePersonalSpaceName } from "../lib/space-names";
import {
  DEFAULT_IN_APP_SHORTCUTS,
  matchesShortcutBinding,
  validateShortcutClient,
} from "../lib/shortcuts";

const ALL_FEATURE_SOURCES = import.meta.glob<string>("../features/**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

const APP_AND_UI_SOURCES = import.meta.glob<string>(
  [
    "../app/{AuthGate,SignInFlow,WorkspaceShell}.tsx",
    "../components/ui/**/*.{ts,tsx}",
  ],
  {
    query: "?raw",
    import: "default",
    eager: true,
  },
);

function createTestBridge(): HostBridge {
  const lastNotify = new Map<string, number>();
  let bindings: Record<string, string> = { ...DEFAULT_IN_APP_SHORTCUTS };
  return {
    isDesktop: true,
    isHostedWeb: false,
    async readAuthToken() {
      return null;
    },
    async writeAuthToken() {},
    async clearAuthToken() {},
    readLastProfile: () => null,
    writeLastProfile: () => {},
    async readPrefs() {
      return DEFAULT_HOST_PREFS;
    },
    async writePrefs(patch) {
      return { ...DEFAULT_HOST_PREFS, ...patch };
    },
    async getGlassCapabilities() {
      return {
        backend: "liquid-glass",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: false,
        supportsLiquidGlass: true,
      };
    },
    async setNativeGlassEnabled(enabled) {
      return {
        backend: enabled ? "liquid-glass" : "css-fallback",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: !enabled,
        supportsLiquidGlass: true,
      };
    },
    async setNativeTheme() {},
    applyGlassCapabilities() {},
    subscribeCrossTabSignOut: () => () => {},
    async getShortcuts() {
      return { bindings: { ...bindings }, screenbotShortcut: "DoubleCommand", recording: false };
    },
    async setShortcut(action, binding) {
      if (binding) {
        const res = validateShortcutClient(action, binding, bindings, "DoubleCommand", "macos");
        if (!res.ok || !res.normalized) {
          throw new Error(res.message);
        }
        bindings = { ...bindings, [action]: res.normalized };
      }
      return { bindings: { ...bindings }, screenbotShortcut: "DoubleCommand", recording: false };
    },
    async setShortcutRecording(recording) {
      return { bindings: { ...bindings }, screenbotShortcut: "DoubleCommand", recording };
    },
    async showNotification(payload) {
      const now = Date.now();
      const prev = lastNotify.get(payload.channelId);
      if (prev !== undefined && now - prev < 5000) {
        return { shown: false, suppressedReason: "throttled_5s" };
      }
      lastNotify.set(payload.channelId, now);
      return { shown: true, suppressedReason: null };
    },
    subscribeNotificationClick: () => () => {},
    async durableSendRead() {
      return null;
    },
    async durableSendWrite() {
      return 1;
    },
    async durableSendStageFile(_scope, stagingId, bytes) {
      return { stagingId, byteSize: bytes.byteLength };
    },
    async durableSendReadStaged(_scope, _stagingId) {
      return new Uint8Array();
    },
    async durableSendDiscardStaged(_scope, _stagingId) {},
    async durableSendPruneOrphans(_scope, _keepIds) {
      return 0;
    },
  };
}

describe("Spec 012 Task 2.3 — Settings Matrix, VNC Takeover, Live Voice, Shortcuts & Notifications", () => {
  it("enforces the exact Settings Visibility Matrix across Personal/Enterprise × Desktop/HostedWeb", () => {
    const personalDesktop = getVisibleSettingsTabs({ isEnterprise: false, isHostedWeb: false });
    expect(personalDesktop).toEqual([
      "general",
      "model",
      "voice",
      "cloud-computers",
      "keyboard",
      "server",
      "goals",
      "tools",
      "storage",
      "updates",
    ]);

    const enterpriseDesktop = getVisibleSettingsTabs({ isEnterprise: true, isHostedWeb: false });
    expect(enterpriseDesktop).toEqual([
      "general",
      "usage",
      "voice",
      "cloud-computers",
      "keyboard",
      "server",
      "goals",
      "tools",
      "storage",
      "updates",
    ]);

    const personalWeb = getVisibleSettingsTabs({ isEnterprise: false, isHostedWeb: true });
    expect(personalWeb).toEqual([
      "general",
      "model",
      "voice",
      "cloud-computers",
      "server",
      "goals",
      "tools",
      "storage",
      "updates",
    ]);

    const enterpriseWeb = getVisibleSettingsTabs({ isEnterprise: true, isHostedWeb: true });
    expect(enterpriseWeb).toEqual([
      "general",
      "usage",
      "voice",
      "cloud-computers",
      "server",
      "goals",
      "tools",
      "storage",
      "updates",
    ]);
  });

  it("hides enterprise model settings and exposes personal desktop controls in Settings", async () => {
    const entApi = new DemoWorkspaceApi("enterprise");
    const bridge = createTestBridge();

    const { unmount } = render(
      <TooltipProvider>
        <SettingsModal
          open
          onOpenChange={() => {}}
          api={entApi}
          bridge={bridge}
          locale="zh-CN"
          appearance="light"
          accent="black"
          glassDisabled={false}
          glassBackend="liquid-glass"
          isEnterprise
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="https://hub.xinghe.demo"
          enterpriseName="星河科技"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );

    await screen.findByTestId("settings-floating-modal");
    await screen.findByTestId("enterprise-readonly-usage");
    expect(screen.queryByTestId("settings-tab-model")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-tab-providers")).not.toBeInTheDocument();
    expect(screen.queryByTestId("personal-model-editor")).not.toBeInTheDocument();

    // Test 5s notification throttling via General > Notifications test button
    const testBtn = await screen.findByRole("button", { name: /发送测试通知/ });
    fireEvent.click(testBtn);
    await screen.findByText(/系统通知已下发/);
    fireEvent.click(testBtn);
    await screen.findByText(/已触发每会话 5 秒防打扰节流/);

    // Verify Enterprise Tool Management tab renders only read-only Tools & Permissions (no Providers tab)
    fireEvent.click(screen.getByTestId("settings-tab-tools"));
    await screen.findByTestId("settings-tools-panel");
    expect(screen.queryByTestId("settings-tools-tabs")).not.toBeInTheDocument();
    expect(screen.queryByTestId("settings-providers-panel")).not.toBeInTheDocument();
    expect(screen.queryByRole("radio", { name: "Allow" })).not.toBeInTheDocument();
    unmount();

    // Personal space includes local computer controls.
    const personalApi = new DemoWorkspaceApi("personal");
    render(
      <TooltipProvider>
        <SettingsView
          api={personalApi}
          bridge={bridge}
          locale="zh-CN"
          appearance="light"
          accent="black"
          glassDisabled={false}
          glassBackend="liquid-glass"
          isEnterprise={false}
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="http://127.0.0.1:8787"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );

    const modelTab = await screen.findByTestId("settings-tab-model");
    fireEvent.click(modelTab);
    await screen.findByTestId("personal-model-editor");
    expect(screen.getByText("OpenAI (Preset)")).toBeInTheDocument();

    // Screen control and file generation are independent of macOS system grants.
    fireEvent.click(screen.getByTestId("settings-tab-cloud-computers"));
    const computers = await screen.findByTestId("settings-computer-panel");
    const labels = APP_MESSAGES["zh-CN"];
    for (const name of [labels.settingsYourComputerScreenToggle, labels.settingsYourComputerFilesToggle]) {
      expect(within(computers).getByRole("switch", { name })).toBeInTheDocument();
    }

    // Calendar controls live in the Calendar tab's settings dialog.
    fireEvent.click(screen.getByTestId("settings-tab-goals"));
    const goals = await screen.findByTestId("settings-goals-panel");
    expect(goals).toHaveTextContent("自动采纳规则");
    expect(goals).not.toHaveTextContent(/日历|CalDAV|iCal/);

    // Tool Management merges Tool Providers and Tools & Permissions into two sub-tabs
    const toolManagementNav = screen.getByTestId("settings-tab-tools");
    expect(toolManagementNav).toHaveTextContent("工具管理");
    fireEvent.click(toolManagementNav);
    const subTabs = await screen.findByTestId("settings-tools-tabs");
    await screen.findByTestId("settings-providers-panel");
    fireEvent.click(within(subTabs).getByRole("radio", { name: "工具与权限" }));
    await screen.findByTestId("settings-tools-panel");
    fireEvent.click(within(subTabs).getByRole("radio", { name: "工具提供者" }));
    await screen.findByTestId("settings-providers-panel");
  });

  it("renames the personal space locally and persists it per server", async () => {
    writePersonalSpaceName("http://127.0.0.1:8787", "");
    const bridge = createTestBridge();
    const props = {
      api: new DemoWorkspaceApi("personal"),
      bridge,
      locale: "zh-CN" as const,
      appearance: "light" as const,
      accent: "black" as const,
      glassDisabled: false,
      glassBackend: "liquid-glass" as const,
      isEnterprise: false,
      isHostedWeb: false,
      enterprisePaused: false,
      serverUrl: "http://127.0.0.1:8787",
      accountDetail: "个人",
      onChangeLocale: () => {},
      onChangeAppearance: () => {},
      onChangeAccent: () => {},
      onToggleGlassDisabled: () => {},
    };
    const first = render(
      <TooltipProvider>
        <SettingsView {...props} />
      </TooltipProvider>,
    );
    fireEvent.click(await screen.findByTestId("settings-space-rename"));
    const input = screen.getByTestId("settings-space-name-input") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "  家里的服务器  " } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(readPersonalSpaceName("http://127.0.0.1:8787")).toBe("家里的服务器");
    expect(readPersonalSpaceName("http://10.0.0.9:8787")).toBe("");
    first.unmount();

    // A fresh mount reads the saved name back as the editing draft.
    render(
      <TooltipProvider>
        <SettingsView {...props} />
      </TooltipProvider>,
    );
    fireEvent.click(await screen.findByTestId("settings-space-rename"));
    expect((screen.getByTestId("settings-space-name-input") as HTMLInputElement).value).toBe(
      "家里的服务器",
    );
    // Clearing restores the default label.
    fireEvent.change(screen.getByTestId("settings-space-name-input"), { target: { value: "" } });
    fireEvent.click(screen.getByTestId("settings-space-name-save"));
    expect(readPersonalSpaceName("http://127.0.0.1:8787")).toBe("");
  });

  it("never crashes across any tab when connected to a real botseat-server returning root sidebar settings", async () => {
    const liveLikeApi = new DemoWorkspaceApi("personal");
    // Simulate real crates/botseat-server/src/settings/sidebar.rs `GET /api/v0/settings` shape
    liveLikeApi.getSettingsWorkspace = async () =>
      ({
        sidebar: {},
        activeAgentId: null,
        features: { outcomesEnabled: true, streamBotReplies: true },
        modelSettingsHidden: false,
      }) as unknown as Awaited<ReturnType<DemoWorkspaceApi["getSettingsWorkspace"]>>;

    const bridge = createTestBridge();
    render(
      <TooltipProvider>
        <SettingsModal
          open
          onOpenChange={() => {}}
          api={liveLikeApi}
          bridge={bridge}
          locale="zh-CN"
          appearance="dark"
          accent="black"
          glassDisabled={false}
          glassBackend="liquid-glass"
          isEnterprise={false}
          isHostedWeb={false}
          enterprisePaused={false}
          serverUrl="http://127.0.0.1:8787"
          onChangeLocale={() => {}}
          onChangeAppearance={() => {}}
          onChangeAccent={() => {}}
          onToggleGlassDisabled={() => {}}
        />
      </TooltipProvider>,
    );

    await screen.findByTestId("settings-floating-modal");
    for (const tab of [
      "general",
      "model",
      "voice",
      "cloud-computers",
      "keyboard",
      "server",
      "goals",
      "tools",
      "storage",
      "updates",
    ] as const) {
      fireEvent.click(await screen.findByTestId(`settings-tab-${tab}`));
    }
    await screen.findByTestId("settings-updates-panel");
  });

  it("blocks OS reserved shortcuts, Windows AltGr, ScreenBot conflicts, and duplicate bindings", () => {
    const macReserved = validateShortcutClient(
      "newChat",
      "Cmd+Q",
      DEFAULT_IN_APP_SHORTCUTS,
      "DoubleCommand",
      "macos",
    );
    expect(macReserved.ok).toBe(false);
    expect(macReserved.code).toBe("INVALID_INPUT");

    const winAltGr = validateShortcutClient(
      "newChat",
      "Ctrl+Alt+E",
      DEFAULT_IN_APP_SHORTCUTS,
      "Ctrl+Shift+2",
      "windows",
    );
    expect(winAltGr.ok).toBe(false);
    expect(winAltGr.message).toMatch(/AltGr/);

    const winAltGrShift = validateShortcutClient(
      "newChat",
      "Ctrl+Alt+Shift+E",
      DEFAULT_IN_APP_SHORTCUTS,
      "Ctrl+Shift+2",
      "windows",
    );
    expect(winAltGrShift.ok).toBe(false);
    expect(winAltGrShift.message).toMatch(/AltGr/);

    // Dynamic KeyboardEvent matching verifies custom bindings take effect at runtime
    const customEvt = new KeyboardEvent("keydown", { key: "n", metaKey: true, shiftKey: true });
    expect(matchesShortcutBinding(customEvt, "Cmd+Shift+N", "macos")).toBe(true);
    expect(matchesShortcutBinding(customEvt, "Cmd+K", "macos")).toBe(false);

    const screenbotConflict = validateShortcutClient(
      "newChat",
      "Ctrl+Shift+2",
      DEFAULT_IN_APP_SHORTCUTS,
      "Ctrl+Shift+2",
      "windows",
    );
    expect(screenbotConflict.ok).toBe(false);
    expect(screenbotConflict.code).toBe("SHORTCUT_CONFLICT");

    const duplicate = validateShortcutClient(
      "newChat",
      "CmdOrCtrl+K",
      DEFAULT_IN_APP_SHORTCUTS,
      "DoubleCommand",
      "macos",
    );
    expect(duplicate.ok).toBe(false);
    expect(duplicate.code).toBe("SHORTCUT_CONFLICT");

    const valid = validateShortcutClient(
      "newChat",
      "Cmd+Shift+N",
      DEFAULT_IN_APP_SHORTCUTS,
      "DoubleCommand",
      "macos",
    );
    expect(valid.ok).toBe(true);
    expect(valid.normalized).toBe("Cmd+Shift+N");
  });

  it("detects audio/webm Opus first and falls back to audio/mp4 on legacy macOS 14/15 WebKit", () => {
    const modern = detectPreferredAudioFormat((mime) => mime === "audio/webm;codecs=opus");
    expect(modern.mimeType).toBe("audio/webm;codecs=opus");
    expect(modern.codec).toBe("opus");
    expect(modern.extension).toBe("webm");

    const legacyWebKit = detectPreferredAudioFormat((mime) => mime === "audio/mp4");
    expect(legacyWebKit.mimeType).toBe("audio/mp4");
    expect(legacyWebKit.codec).toBe("aac");
    expect(legacyWebKit.extension).toBe("mp4");
    expect(legacyWebKit.fallbackReason).toBe("legacy-webkit-mp4-fallback");
  });

  it("distinguishes missing computers from connection errors when switching bots", async () => {
    const failure = (status: number, code: string) =>
      Response.json({ error: { code, message: "Raw server detail" } }, { status });
    const fetchImpl = vi.fn()
      .mockResolvedValueOnce(failure(503, "computer_not_configured"))
      .mockResolvedValueOnce(failure(404, "computer_not_assigned"))
      .mockResolvedValueOnce(failure(404, "computer_not_found"))
      .mockResolvedValueOnce(failure(503, "computer_unreachable"))
      .mockResolvedValueOnce(Response.json({ path: "/demo/desktop" }));
    const api = new HttpWorkspaceApi({ baseUrl: window.location.origin, getToken: () => null, fetchImpl });
    const panel = (id: string) => (
      <VncTakeoverView api={api} botId={id} botName={id} locale="zh-CN" enterprisePaused={false} />
    );
    const { rerender } = render(panel("empty"));
    // Nothing connects until the placeholder is clicked.
    expect(screen.queryByTestId("vnc-rfb-canvas")).toBeNull();
    expect(fetchImpl).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("vnc-load-live"));
    // Clicking keeps the preview container and caption in place with an inline loading spinner.
    expect(screen.getByTestId("vnc-preview")).toBeVisible();
    expect(screen.getByText("empty的屏幕")).toBeVisible();
    const loadingOverlay = screen.getByTestId("vnc-loading-overlay");
    expect(loadingOverlay).toBeVisible();
    expect(loadingOverlay).toHaveTextContent("正在检查专用电脑配置…");
    expect(loadingOverlay.querySelector(".bs-spinner")).not.toBeNull();
    expect(screen.queryByTestId("vnc-preview-open")).toBeNull();
    for (const [id, hint] of [
      ["empty", "尚未配置专用电脑"],
      ["unassigned", "此机器人尚未分配专用电脑"],
      ["deleted", "此机器人尚未分配专用电脑"],
    ]) {
      rerender(panel(id));
      // Switching bots returns to the placeholder without connecting.
      if (id !== "empty") {
        expect(screen.queryByTestId("vnc-rfb-canvas")).toBeNull();
        fireEvent.click(screen.getByTestId("vnc-load-live"));
      }
      expect(await screen.findByText(hint)).toBeVisible();
      expect(screen.queryByTestId("vnc-rfb-canvas")).toBeNull();
      expect(screen.queryByTestId("vnc-preview-open")).toBeNull();
      expect(screen.queryByText("VNC 画面连接已断开")).toBeNull();
      expect(screen.queryByText("Raw server detail")).toBeNull();
      expect(screen.queryByRole("button", { name: "重试" })).toBeNull();
    }
    rerender(panel("offline"));
    fireEvent.click(screen.getByTestId("vnc-load-live"));
    const placeholder = await screen.findByTestId("vnc-placeholder");
    expect(placeholder).toBeVisible();
    expect(screen.queryByText("VNC 画面连接已断开")).toBeNull();
    expect(screen.queryByText("Raw server detail")).toBeNull();
    fireEvent.click(placeholder);
    expect(await screen.findByTestId("vnc-demo-desktop")).toBeVisible();
    expect(fetchImpl).toHaveBeenCalledTimes(5);
    // Coming back to a bot that was live earlier starts on the placeholder again.
    rerender(panel("empty"));
    rerender(panel("offline"));
    expect(screen.getByTestId("vnc-load-live")).toBeVisible();
    expect(screen.queryByTestId("vnc-rfb-canvas")).toBeNull();
    expect(fetchImpl).toHaveBeenCalledTimes(5);
  });

  it("closes the viewer and releases control if the bot loses its assignment", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const takeover = vi.spyOn(api, "setScreenTakeover");
    render(
      <TooltipProvider>
        <VncTakeoverView api={api} botId="atlas" botName="Atlas" locale="en-US" enterprisePaused={false} />
      </TooltipProvider>,
    );
    fireEvent.click(screen.getByTestId("vnc-load-live"));
    await screen.findByTestId("vnc-demo-desktop");
    fireEvent.click(screen.getByTestId("vnc-preview-open"));
    const viewer = await screen.findByTestId("vnc-fullscreen");
    await within(viewer).findByTestId("vnc-demo-desktop");
    vi.spyOn(api, "issueVncTicket").mockRejectedValueOnce(
      new BotSeatApiError({ status: 404, code: "computer_not_assigned", message: "Unassigned" }),
    );
    fireEvent.click(within(viewer).getByRole("button", { name: "Take Over" }));
    expect(await screen.findByText("No dedicated computer is assigned to this bot.")).toBeVisible();
    expect(screen.queryByTestId("vnc-fullscreen")).toBeNull();
    expect(takeover).toHaveBeenLastCalledWith("atlas", expect.objectContaining({ active: false }));
  });

  it("returns control to the bot when the viewer closes or the panel unmounts while controlling", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const takeover = vi.spyOn(api, "setScreenTakeover");
    const { unmount } = render(
      <TooltipProvider>
        <VncTakeoverView
          api={api}
          botId="bot-atlas"
          botName="项目管家 Atlas"
          locale="zh-CN"
          enterprisePaused={false}
        />
      </TooltipProvider>,
    );
    fireEvent.click(screen.getByTestId("vnc-load-live"));
    await screen.findByTestId("vnc-demo-desktop");
    fireEvent.click(screen.getByRole("button", { name: "点击放大查看，可接管控制" }));
    const viewer = await screen.findByTestId("vnc-fullscreen");
    fireEvent.click(within(viewer).getByRole("button", { name: "接管控制" }));
    await within(viewer).findByText("你正在控制");

    // Escape closes the viewer and must release the lease.
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() =>
      expect(takeover).toHaveBeenLastCalledWith("bot-atlas", expect.objectContaining({ active: false })),
    );
    await waitFor(() => expect(screen.queryByTestId("vnc-fullscreen")).toBeNull());

    // Take over again, then unmount: the cleanup releases too.
    fireEvent.click(await screen.findByRole("button", { name: "点击放大查看，可接管控制" }));
    fireEvent.click(within(await screen.findByTestId("vnc-fullscreen")).getByRole("button", { name: "接管控制" }));
    await screen.findByText("你正在控制");
    takeover.mockClear();
    unmount();
    expect(takeover).toHaveBeenCalledWith("bot-atlas", expect.objectContaining({ active: false }));
  });

  it("releases a takeover that lands after the viewer was already closed", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const real = api.setScreenTakeover.bind(api);
    let resolveTakeover: (() => void) | undefined;
    const takeover = vi
      .spyOn(api, "setScreenTakeover")
      .mockImplementationOnce(
        (botId, input) =>
          new Promise((resolve) => {
            resolveTakeover = () => resolve(real(botId, input));
          }),
      );
    render(
      <TooltipProvider>
        <VncTakeoverView
          api={api}
          botId="bot-atlas"
          botName="项目管家 Atlas"
          locale="zh-CN"
          enterprisePaused={false}
        />
      </TooltipProvider>,
    );
    fireEvent.click(screen.getByTestId("vnc-load-live"));
    await screen.findByTestId("vnc-demo-desktop");
    fireEvent.click(screen.getByRole("button", { name: "点击放大查看，可接管控制" }));
    const viewer = await screen.findByTestId("vnc-fullscreen");
    fireEvent.click(within(viewer).getByRole("button", { name: "接管控制" }));
    // Escape before the server answers, then let the takeover land.
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("vnc-fullscreen")).toBeNull());
    resolveTakeover?.();
    await waitFor(() =>
      expect(takeover).toHaveBeenLastCalledWith("bot-atlas", expect.objectContaining({ active: false })),
    );
  });

  it("drives the bot computer panel Preview click -> Viewer -> Take Over -> Release", async () => {
    const api = new DemoWorkspaceApi("enterprise");

    const { unmount } = render(
      <TooltipProvider>
        <VncTakeoverView
          api={api}
          botId="bot-atlas"
          botName="项目管家 Atlas"
          locale="zh-CN"
          enterprisePaused={false}
        />
      </TooltipProvider>,
    );

    // The panel opens on a static placeholder; clicking it connects (read-only) and the demo
    // adapter renders a simulated desktop.
    expect(screen.queryByTestId("vnc-demo-desktop")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "点击查看实时画面" }));
    await screen.findByTestId("vnc-demo-desktop");
    expect(screen.getByText("项目管家 Atlas的屏幕")).toBeTruthy();
    // Inline controls are gone: take over / full screen only live in the viewer.
    expect(screen.queryByRole("button", { name: "接管控制" })).toBeNull();
    expect(screen.queryByText("仅观看")).toBeNull();

    // Keyboard activation of the preview opens the full viewer; the inline canvas unmounts.
    const preview = screen.getByRole("button", { name: "点击放大查看，可接管控制" });
    fireEvent.keyDown(preview, { key: "Enter" });
    const viewer = await screen.findByTestId("vnc-fullscreen");
    expect(screen.getByText("已在全屏窗口中查看")).toBeTruthy();
    expect(screen.getAllByTestId("vnc-demo-desktop")).toHaveLength(1);
    await within(viewer).findByText("仅观看");

    fireEvent.click(within(viewer).getByRole("button", { name: "接管控制" }));
    await within(viewer).findByText("你正在控制");

    fireEvent.click(within(viewer).getByRole("button", { name: "释放交回 Bot" }));
    await within(viewer).findByText("仅观看");

    // Leaving the viewer restores the inline preview, which a click reopens.
    fireEvent.click(within(viewer).getByRole("button", { name: "退出全屏" }));
    await waitFor(() => expect(screen.queryByTestId("vnc-fullscreen")).toBeNull());
    await screen.findByTestId("vnc-demo-desktop");
    fireEvent.click(screen.getByRole("button", { name: "点击放大查看，可接管控制" }));
    await screen.findByTestId("vnc-fullscreen");
    unmount();
  });

  it("enforces 100% zh-CN / en-US i18n key symmetry, zero hardcoded CJK in UI/features, and zero cross-feature imports", () => {
    expect(Object.keys(APP_MESSAGES["zh-CN"]).sort()).toEqual(
      Object.keys(APP_MESSAGES["en-US"]).sort(),
    );

    const stripComments = (src: string) =>
      src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    const cjkRegex = /[\u4e00-\u9fff]/;

    for (const [filePath, source] of Object.entries({
      ...ALL_FEATURE_SOURCES,
      ...APP_AND_UI_SOURCES,
    })) {
      expect(
        cjkRegex.test(stripComments(source)),
        `${filePath} must not contain hardcoded CJK text (use src/i18n instead)`,
      ).toBe(false);
    }

    const domains = ["chat", "outcomes", "workspace", "settings", "screen-voice"] as const;
    for (const [filePath, source] of Object.entries(ALL_FEATURE_SOURCES)) {
      const m = filePath.match(/^\.\.\/features\/(chat|outcomes|workspace|settings|screen-voice)\//);
      if (!m) continue;
      const current = m[1];
      for (const other of domains) {
        if (other === current) continue;
        const forbidden = new RegExp(`from\\s+["']\\.\\.\\/${other}(\\/|["'])`);
        expect(forbidden.test(source), `${filePath} must not import ../${other}`).toBe(false);
      }
    }
  });
});
