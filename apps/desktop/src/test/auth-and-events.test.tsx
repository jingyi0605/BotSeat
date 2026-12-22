import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AuthGate } from "../app/AuthGate";
import { TooltipProvider } from "../components/ui";
import { APP_MESSAGES } from "../i18n";
import { HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import { EventStreamClient, parseSseChunk } from "../lib/event-stream";
import { DEFAULT_HOST_PREFS, hostBridge, type HostBridge } from "../lib/host-bridge";
import type { ClientBootstrapSnapshot, WireProductEvent } from "../lib/types";
import { AuthProvider } from "../stores/auth";
import { applyEventsToSnapshot, WorkspaceProvider } from "../stores/workspace";

function createFakeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  const tokens = new Map<string, string>();
  return {
    isDesktop: true,
    isHostedWeb: false,
    async readAuthToken(scope) {
      return tokens.get(scope) ?? null;
    },
    async writeAuthToken(scope, token) {
      tokens.set(scope, token);
    },
    async clearAuthToken(scope) {
      tokens.delete(scope);
    },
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
      return {
        bindings: { globalSearch: "CmdOrCtrl+K" },
        screenbotShortcut: "DoubleCommand",
        recording: false,
      };
    },
    async setShortcut() {
      return {
        bindings: { globalSearch: "CmdOrCtrl+K" },
        screenbotShortcut: "DoubleCommand",
        recording: false,
      };
    },
    async setShortcutRecording(recording) {
      return {
        bindings: { globalSearch: "CmdOrCtrl+K" },
        screenbotShortcut: "DoubleCommand",
        recording,
      };
    },
    async showNotification() {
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
    ...overrides,
  };
}

describe("Spec 012 Task 2.1 — HostBridge, EventStream, Auth & Enterprise Guard", () => {
  it("keeps production zh-CN and en-US dictionaries 100% key-symmetric", () => {
    const zhKeys = Object.keys(APP_MESSAGES["zh-CN"]).sort();
    const enKeys = Object.keys(APP_MESSAGES["en-US"]).sort();
    expect(zhKeys).toEqual(enKeys);
  });

  it("parses chunked SSE frames and ignores comment keepalives", () => {
    const first = parseSseChunk("", ': connected\n\nid: 12\nevent: product\ndata: {"sequence":"12"');
    expect(first.frames).toHaveLength(0);
    expect(first.remainder).toContain("id: 12");

    const second = parseSseChunk(
      first.remainder,
      ',"topic":"bot.updated","payload":{},"createdAt":"2026-12-22T00:00:00Z"}\n\n: keepalive\n\n',
    );
    expect(second.frames).toHaveLength(1);
    expect(second.frames[0].id).toBe("12");
    expect(second.frames[0].event).toBe("product");
    expect(JSON.parse(second.frames[0].data).topic).toBe("bot.updated");
    expect(second.remainder).toBe("");
  });

  it("merges incremental events monotonically into bootstrap snapshot", () => {
    const base: ClientBootstrapSnapshot = {
      cursor: "10",
      workspace: { userId: "u1", username: "alice", locationEnabled: false },
      bots: [
        {
          id: "bot-1",
          name: "Atlas",
          status: "idle",
          spaceType: "personal",
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          notifyLevel: "all",
          updatedAt: "2026-12-22T00:00:00Z",
        },
      ],
      channels: [
        {
          id: "chan-1",
          kind: "direct",
          name: "Atlas",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-22T00:00:00Z",
        },
      ],
      latestMessages: [],
      activeRuns: [],
      channelRounds: [],
      subagents: [],
      runtime: {},
      capabilities: { instance: [], modelSettingsHidden: false },
      spaceContext: { spaceType: "personal", serverKind: "personal", policyState: "active" },
    };

    const events: WireProductEvent[] = [
      {
        sequence: "11",
        topic: "bot.status_changed",
        entityId: "bot-1",
        payload: { botId: "bot-1", status: "running" },
        createdAt: "2026-12-22T00:01:00Z",
      },
      {
        sequence: "12",
        topic: "channel.message.created",
        entityId: "chan-1",
        payload: { id: "m-1", channelId: "chan-1", content: "Hello from SSE", senderKind: "bot" },
        createdAt: "2026-12-22T00:01:05Z",
      },
    ];

    const merged = applyEventsToSnapshot(base, events);
    expect(merged.cursor).toBe("12");
    expect(merged.bots[0].status).toBe("running");
    expect(merged.latestMessages[0].content).toBe("Hello from SSE");
  });

  it("recovers cleanly on snapshot.required event in EventStreamClient", async () => {
    const encoder = new TextEncoder();
    const ssePayload =
      'id: 500\nevent: product\ndata: {"sequence":"500","topic":"snapshot.required","payload":{"reason":"cursor_expired"},"createdAt":"2026-12-22T00:00:00Z"}\n\n';

    let callCount = 0;
    const onSnapshotRequired = vi.fn(async (_reason: string) => "500");
    let client: EventStreamClient | null = null;

    const fakeFetch = vi.fn(async () => {
      callCount += 1;
      if (callCount > 1) {
        client?.stop();
      }
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(encoder.encode(ssePayload));
          controller.close();
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    });

    client = new EventStreamClient({
      baseUrl: "http://127.0.0.1:8787",
      initialCursor: "1",
      getToken: () => "tok-123",
      fetchImpl: fakeFetch as unknown as typeof fetch,
      callbacks: {
        onEvents: () => {},
        onSnapshotRequired: async (reason) => {
          const next = await onSnapshotRequired(reason);
          client?.stop();
          return next;
        },
      },
    });

    client.start();
    await waitFor(() => expect(onSnapshotRequired).toHaveBeenCalledWith("cursor_expired"));
  });

  it("blocks space mismatch when enterprise checkbox does not match probed personal server", async () => {
    const mockApi: WorkspaceApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        space: { spaceKind: "personal" as const },
      })),
      login: vi.fn(),
      signOut: vi.fn(),
      getClientBootstrap: vi.fn(),
      getActivityPanel: vi.fn(),
      search: vi.fn(),
      pollEvents: vi.fn(),
      getChannelDetail: vi.fn(),
      sendChannelMessage: vi.fn(),
      uploadAsset: vi.fn(),
      downloadAsset: vi.fn(),
      transcribeAudio: vi.fn(),
      stopChannelBranch: vi.fn(),
      submitCardAction: vi.fn(),
      submitChannelSecret: vi.fn(),
      listOutcomes: vi.fn(),
      createOutcomeIntake: vi.fn(),
      approveOutcomeContract: vi.fn(),
      updateOutcomeDueDate: vi.fn(),
      toggleOutcomeAutoAccept: vi.fn(),
      updateHumanAction: vi.fn(),
      preApproveEvidence: vi.fn(),
      decideOutcomeAcceptance: vi.fn(),
      listDecisions: vi.fn(),
      resolveDecision: vi.fn(),
      withdrawDecision: vi.fn(),
      listRoutines: vi.fn(),
      toggleRoutine: vi.fn(),
      testRunRoutine: vi.fn(),
      listLibrary: vi.fn(),
      updateLibraryItem: vi.fn(),
      getPluginCenter: vi.fn(),
      togglePluginInstall: vi.fn(),
      importCustomConnector: vi.fn(),
      updateLazyToolPolicy: vi.fn(),
      updateLazyThreshold: vi.fn(),
      getSettingsWorkspace: vi.fn(),
      saveModelProvider: vi.fn(),
      testModelProvider: vi.fn(),
      updateServerRuntime: vi.fn(),
      updateWebProvider: vi.fn(),
      updateNotificationPrefs: vi.fn(),
      issueVncTicket: vi.fn(),
      setVncControlMode: vi.fn(),
      startLiveVoice: vi.fn(),
      interruptLiveVoice: vi.fn(),
      toggleLiveVoiceCascadeHud: vi.fn(),
      stopLiveVoice: vi.fn(),
      listInferencePresets: vi.fn(async () => []),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      connectInferenceProvider: vi.fn(),
      startProviderAuth: vi.fn(),
      getProviderAuth: vi.fn(),
      respondProviderAuth: vi.fn(),
      cancelProviderAuth: vi.fn(),
      selectInferenceModel: vi.fn(),
      testInference: vi.fn(),
      createBot: vi.fn(),
    };

    render(
      <TooltipProvider>
        <AuthProvider bridge={createFakeBridge()} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="liquid-glass"
              desktopHost
              onChangeLocale={() => {}}
              onChangeAppearance={() => {}}
              onChangeAccent={() => {}}
              onToggleGlassDisabled={() => {}}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );

    await screen.findByText("开始使用");
    fireEvent.click(screen.getByRole("button", { name: /连接现有服务/ }));
    const enterprise = screen.getByRole("switch", { name: "连接到企业" });
    expect(screen.queryByText(/支持本机、局域网|自动识别空间类型/)).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("连接到企业"));
    expect(enterprise).toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "继续" }));

    await screen.findByText(/目标地址是个人服务器/);
    expect(mockApi.getAuthConfig).toHaveBeenCalledTimes(1);
  });

  it("keeps the component gallery out of the entry header and workspace menu", async ({ onTestFinished }) => {
    const hosted = vi.spyOn(hostBridge, "isHostedWeb", "get").mockReturnValue(false);
    const saveProfile = vi.spyOn(hostBridge, "writeLastProfile").mockImplementation(() => {});
    onTestFinished(() => {
      hosted.mockRestore();
      saveProfile.mockRestore();
    });

    render(<App />);
    const demo = await screen.findByRole("button", { name: "体验" });
    expect(screen.queryByRole("button", { name: /组件画廊/ })).not.toBeInTheDocument();

    fireEvent.click(demo);
    const settings = await screen.findByRole("button", { name: "设置" });
    fireEvent.keyDown(settings, { key: "Enter" });
    await screen.findByRole("menuitem", { name: "刷新快照" });
    expect(screen.queryByRole("menuitem", { name: /组件画廊/ })).not.toBeInTheDocument();
  });

  it("switches demo spaces from one entry without changing the saved live profile", async () => {
    const writeLastProfile = vi.fn();
    render(
      <TooltipProvider>
        <AuthProvider bridge={createFakeBridge({ writeLastProfile })}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="liquid-glass"
              desktopHost
              onChangeLocale={() => {}}
              onChangeAppearance={() => {}}
              onChangeAccent={() => {}}
              onToggleGlassDisabled={() => {}}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );

    const demo = await screen.findByRole("button", { name: "体验" });
    expect(screen.getAllByRole("button", { name: /体验/ })).toHaveLength(1);
    expect(screen.getAllByText("BotSeat")).toHaveLength(1);
    fireEvent.click(demo);

    const switchSpace = async (from: string, to: string) => {
      fireEvent.keyDown(screen.getByRole("button", { name: "设置" }), { key: "Enter" });
      await screen.findByText("切换空间");
      expect(screen.getByRole("menuitem", { name: from, current: true })).toBeInTheDocument();
      fireEvent.click(screen.getByRole("menuitem", { name: to, current: false }));
    };

    fireEvent.click(await screen.findByText("jackson"));
    expect(screen.queryByRole("radiogroup", { name: "Demo 模式" })).not.toBeInTheDocument();
    await screen.findByTestId("personal-model-settings");

    await switchSpace("个人空间", "企业空间");
    fireEvent.click(await screen.findByText("星河科技"));
    await screen.findByTestId("enterprise-readonly-usage");
    expect(screen.queryByTestId("personal-model-settings")).not.toBeInTheDocument();
    expect(screen.getByText("未知")).toBeInTheDocument();

    await switchSpace("企业空间", "个人空间");
    fireEvent.click(await screen.findByText("jackson"));
    await screen.findByTestId("personal-model-settings");
    expect(screen.queryByTestId("enterprise-readonly-usage")).not.toBeInTheDocument();
    expect(writeLastProfile).not.toHaveBeenCalled();
  });

  it("rechecks a hosted server before setup and handles a concurrent owner creation", async () => {
    const config = { mode: "required", serverKind: "personal", space: { spaceKind: "personal" } };
    const fetchImpl = vi.fn()
      .mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce(Response.json({ ...config, ownerSetup: "remote" }))
      .mockResolvedValueOnce(Response.json({ ...config, ownerSetup: "local" }))
      .mockResolvedValueOnce(Response.json({ error: { code: "owner_already_exists" } }, { status: 409 }));
    const api = new HttpWorkspaceApi({ baseUrl: window.location.origin, getToken: () => null, fetchImpl });
    render(
      <TooltipProvider>
        <AuthProvider bridge={createFakeBridge({ isHostedWeb: true, isDesktop: false })} createHttpApi={() => api}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN" appearance="light" accent="black" glassDisabled={false}
              glassBackend="css-fallback" desktopHost={false}
              onChangeLocale={() => {}} onChangeAppearance={() => {}}
              onChangeAccent={() => {}} onToggleGlassDisabled={() => {}}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );
    const retry = await screen.findByRole("button", { name: "重试" });
    expect(screen.queryByLabelText("密码")).not.toBeInTheDocument();
    fireEvent.click(retry);
    await screen.findByText(/请在运行服务的电脑上/);
    expect(screen.queryByLabelText("密码")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    fireEvent.change(await screen.findByLabelText("用户名"), { target: { value: "alice" } });
    fireEvent.change(screen.getByLabelText("密码"), { target: { value: "pass1234" } });
    const confirmation = screen.getByLabelText("确认密码");
    expect(confirmation).toBeRequired();
    fireEvent.change(confirmation, { target: { value: "pass1234 " } });
    fireEvent.click(screen.getByRole("button", { name: "创建并继续" }));
    expect(screen.getByText("两次输入的密码不一致")).toBeInTheDocument();
    expect(confirmation).toHaveFocus();
    expect(fetchImpl).toHaveBeenCalledTimes(3);
    fireEvent.change(confirmation, { target: { value: "pass1234" } });
    expect(screen.queryByText("两次输入的密码不一致")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "创建并继续" }));
    await screen.findByText("管理员账号已创建，请登录。");
    expect(fetchImpl).toHaveBeenLastCalledWith(
      window.location.origin + "/api/auth/setup", expect.objectContaining({ method: "POST" }),
    );
    expect(screen.getByRole("button", { name: "登录" })).toBeInTheDocument();
  });

  it.each(["login", "setup"] as const)("starts onboarding after %s and clears keyring scopes on 401", async (action) => {
    const keyring = new Map<string, string>();
    const bridge = createFakeBridge({
      async readAuthToken(scope) {
        return keyring.get(scope) ?? null;
      },
      async writeAuthToken(scope, token) {
        keyring.set(scope, token);
      },
      async clearAuthToken(scope) {
        keyring.delete(scope);
      },
    });

    const holder: { trigger401: (() => void) | null } = { trigger401: null };
    const mockApi: WorkspaceApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        ownerSetup: action === "setup" ? "local" as const : undefined,
        space: { spaceKind: "personal" as const },
      })),
      login: vi.fn(async (username: string) => ({
        ok: true,
        token: "live-secret-token-42",
        user: { id: "user-uuid-999", username },
      })),
      signOut: vi.fn(async () => {}),
      getClientBootstrap: vi.fn(async () => ({
        cursor: "1",
        workspace: { userId: "user-uuid-999", username: "alice", locationEnabled: false },
        bots: [],
        channels: [],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: false },
        spaceContext: { spaceType: "personal" as const, serverKind: "personal" as const, policyState: "active" },
      })),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      search: vi.fn(async (query: string) => ({ query, hits: [] })),
      pollEvents: vi.fn(async () => []),
      getChannelDetail: vi.fn(async () => ({ channelId: "c1", messages: [] })),
      sendChannelMessage: vi.fn(),
      uploadAsset: vi.fn(),
      downloadAsset: vi.fn(),
      transcribeAudio: vi.fn(),
      stopChannelBranch: vi.fn(),
      submitCardAction: vi.fn(),
      submitChannelSecret: vi.fn(),
      listOutcomes: vi.fn(async () => []),
      createOutcomeIntake: vi.fn(),
      approveOutcomeContract: vi.fn(),
      updateOutcomeDueDate: vi.fn(),
      toggleOutcomeAutoAccept: vi.fn(),
      updateHumanAction: vi.fn(),
      preApproveEvidence: vi.fn(),
      decideOutcomeAcceptance: vi.fn(),
      listDecisions: vi.fn(async () => []),
      resolveDecision: vi.fn(),
      withdrawDecision: vi.fn(),
      listRoutines: vi.fn(),
      toggleRoutine: vi.fn(),
      testRunRoutine: vi.fn(),
      listLibrary: vi.fn(async () => []),
      updateLibraryItem: vi.fn(),
      getPluginCenter: vi.fn(),
      togglePluginInstall: vi.fn(),
      importCustomConnector: vi.fn(),
      updateLazyToolPolicy: vi.fn(),
      updateLazyThreshold: vi.fn(),
      getSettingsWorkspace: vi.fn(async () => ({
        modelProviders: [],
        tokenUsage: { status: "ready" as const, periodLabel: "2026-12" },
        voiceNotes: { enabled: true, autoTranscribe: true, language: "zh-CN" },
        serverRuntime: {
          sandboxMode: "none" as const,
          cloudDesktopResolution: "1440x900" as const,
          remoteAccessMode: "local" as const,
          instanceVersion: "v0.12.0",
          desktopVersion: "v0.1.0",
          updateTrack: "stable" as const,
        },
        webProviders: [],
        notifications: { enabled: true, throttleSeconds: 5, soundEnabled: true, onlyWhenUnfocused: true },
        localComputer: { deviceName: "TestMac", screenControlAuthorized: false },
      })),
      saveModelProvider: vi.fn(),
      testModelProvider: vi.fn(),
      updateServerRuntime: vi.fn(),
      updateWebProvider: vi.fn(),
      updateNotificationPrefs: vi.fn(),
      issueVncTicket: vi.fn(),
      setVncControlMode: vi.fn(),
      startLiveVoice: vi.fn(),
      interruptLiveVoice: vi.fn(),
      toggleLiveVoiceCascadeHud: vi.fn(),
      stopLiveVoice: vi.fn(),
      listInferencePresets: vi.fn(async () => []),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      connectInferenceProvider: vi.fn(),
      startProviderAuth: vi.fn(),
      getProviderAuth: vi.fn(),
      respondProviderAuth: vi.fn(),
      cancelProviderAuth: vi.fn(),
      selectInferenceModel: vi.fn(),
      testInference: vi.fn(),
      createBot: vi.fn(),
    };

    render(
      <TooltipProvider>
        <AuthProvider
          bridge={bridge}
          createHttpApi={(_url, _getToken, onUnauthorized) => {
            holder.trigger401 = onUnauthorized;
            return mockApi;
          }}
        >
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="liquid-glass"
              desktopHost
              onChangeLocale={() => {}}
              onChangeAppearance={() => {}}
              onChangeAccent={() => {}}
              onToggleGlassDisabled={() => {}}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );

    await screen.findByText("开始使用");
    fireEvent.click(screen.getByRole("button", { name: /连接现有服务/ }));
    fireEvent.click(screen.getByRole("button", { name: "继续" }));
    await screen.findByLabelText("用户名");

    if (action === "setup") {
      expect(screen.getByRole("heading", { name: "创建管理员账号" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "登录" })).not.toBeInTheDocument();
    }
    fireEvent.change(screen.getByLabelText("用户名"), { target: { value: "alice" } });
    fireEvent.change(screen.getByLabelText("密码"), { target: { value: "pass1234" } });
    if (action === "setup") {
      fireEvent.change(screen.getByLabelText("确认密码"), { target: { value: "pass1234" } });
    } else {
      expect(screen.queryByLabelText("确认密码")).not.toBeInTheDocument();
    }
    fireEvent.click(screen.getByRole("button", { name: action === "setup" ? "创建并继续" : "登录" }));
    expect(mockApi.login).toHaveBeenCalledWith("alice", "pass1234", action);

    await waitFor(() => expect(keyring.size).toBe(1));
    // Fresh personal space without bots opens the first-run setup before the workspace
    await screen.findByTestId("onboarding-flow");

    // Simulate server 401 (password rotated / token revoked)
    act(() => holder.trigger401?.());

    await waitFor(() => expect(keyring.size).toBe(0));
  });
});
