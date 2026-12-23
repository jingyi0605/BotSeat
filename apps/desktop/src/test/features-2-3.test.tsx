import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TooltipProvider } from "../components/ui";
import { LiveVoicePanel } from "../features/screen-voice/LiveVoicePanel";
import { VncTakeoverView } from "../features/screen-voice/VncTakeoverView";
import { getVisibleSettingsTabs, SettingsModal, SettingsView } from "../features/settings/SettingsView";
import { APP_MESSAGES } from "../i18n";
import { detectPreferredAudioFormat } from "../lib/audio-recorder";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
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
    expect(personalDesktop).toContain("model");
    expect(personalDesktop).toContain("keyboard");
    expect(personalDesktop).toContain("cloud-computers");
    expect(personalDesktop).toContain("goals");
    expect(personalDesktop).toContain("providers");
    expect(personalDesktop).not.toContain("usage");

    const enterpriseDesktop = getVisibleSettingsTabs({ isEnterprise: true, isHostedWeb: false });
    expect(enterpriseDesktop).not.toContain("model");
    expect(enterpriseDesktop).not.toContain("providers");
    expect(enterpriseDesktop).toContain("usage");
    expect(enterpriseDesktop).toContain("keyboard");

    const personalWeb = getVisibleSettingsTabs({ isEnterprise: false, isHostedWeb: true });
    expect(personalWeb).toContain("model");
    expect(personalWeb).not.toContain("keyboard");
    expect(personalWeb).toContain("cloud-computers");

    const enterpriseWeb = getVisibleSettingsTabs({ isEnterprise: true, isHostedWeb: true });
    expect(enterpriseWeb).not.toContain("model");
    expect(enterpriseWeb).not.toContain("providers");
    expect(enterpriseWeb).not.toContain("keyboard");
    expect(enterpriseWeb).toContain("usage");
  });

  it("renders floating SettingsModal with zero model settings in Enterprise, full migration & unimplemented badges in Personal", async () => {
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

    // Verify Enterprise Tools & Approvals tab is strictly read-only (no editable radio controls)
    fireEvent.click(screen.getByTestId("settings-tab-tools"));
    await screen.findByTestId("settings-tools-panel");
    expect(screen.queryByRole("radio", { name: "Allow" })).not.toBeInTheDocument();
    unmount();

    // Personal Space renders Model tab, Dedicated Computers (with unimplemented local host badges), Goals, Providers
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

    // Dedicated computers tab shows migrated cloud cards + annotated unimplemented local computer rows
    fireEvent.click(screen.getByTestId("settings-tab-cloud-computers"));
    await screen.findByTestId("settings-computer-panel");
    expect(screen.getAllByText("本地尚未实现").length).toBeGreaterThan(0);

    // Goals tab mounts 26 policy fields + external calendar unimplemented annotation
    fireEvent.click(screen.getByTestId("settings-tab-goals"));
    await screen.findByTestId("settings-goals-panel");
    expect(screen.getAllByText("本地尚未实现").length).toBeGreaterThan(0);

    // Providers tab mounts Search & Fetch overview
    fireEvent.click(screen.getByTestId("settings-tab-providers"));
    await screen.findByTestId("settings-providers-panel");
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
      "keyboard",
      "model",
      "voice",
      "cloud-computers",
      "goals",
      "server",
      "providers",
      "tools",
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

  it("drives VNC one-time ticket Observe -> Take Over -> Release and Live Voice + Cascade HUD", async () => {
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

    fireEvent.click(screen.getByRole("button", { name: "签发一次性 Ticket" }));
    await screen.findByText("只读观察中");

    fireEvent.click(screen.getByRole("button", { name: "接管控制" }));
    await screen.findByText("人工接管中");

    fireEvent.click(screen.getByRole("button", { name: "释放交回 Bot" }));
    await screen.findByText("只读观察中");
    unmount();

    render(
      <TooltipProvider>
        <LiveVoicePanel api={api} channelId="chan-warroom" locale="zh-CN" enterprisePaused={false} />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("radio", { name: "群聊接力语音" }));
    fireEvent.click(screen.getByRole("button", { name: "开启实时语音" }));
    await screen.findByText(/群聊实时语音已连通/);

    fireEvent.click(screen.getByRole("button", { name: "打断 Bot" }));
    await screen.findByText(/已发起语音打断/);

    fireEvent.click(screen.getByRole("switch", { name: "级联流式控屏 HUD" }));
    await screen.findByTestId("cascade-screen-hud");

    fireEvent.click(screen.getByRole("button", { name: "结束通话" }));
    await screen.findByRole("button", { name: "开启实时语音" });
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
