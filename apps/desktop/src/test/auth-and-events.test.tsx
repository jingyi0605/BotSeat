import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { App } from "../app/App";
import { AuthGate } from "../app/AuthGate";
import { TooltipProvider } from "../components/ui";
import { APP_MESSAGES } from "../i18n";
import { BotSeatApiError, HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { EventStreamClient, parseSseChunk } from "../lib/event-stream";
import { buildAuthScope, DEFAULT_HOST_PREFS, hostBridge, rememberSpace, type HostBridge } from "../lib/host-bridge";
import { writePersonalSpaceName } from "../lib/space-names";
import {
  readCachedWorkspaceSnapshot,
  writeCachedWorkspaceSnapshot,
} from "../lib/workspace-cache";
import type { ClientBootstrapSnapshot, WireProductEvent } from "../lib/types";
import { AuthProvider, isEmployeeInstanceUnassignedError } from "../stores/auth";
import {
  applyEventsToSnapshot,
  isVisibleActiveRun,
  reconcileActiveRunsForChannel,
  resolveBotDirectChannelId,
  shouldRefreshWorkspaceForEvents,
  WorkspaceProvider,
} from "../stores/workspace";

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

function stubWorkspaceStorageAndStream() {
  const stream = vi.spyOn(EventStreamClient.prototype, "start").mockImplementation(() => {});
  const storage = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
    removeItem: (key: string) => storage.delete(key),
  });
  onTestFinished(() => {
    stream.mockRestore();
    vi.unstubAllGlobals();
  });
}

async function openAccountMenu() {
  fireEvent.keyDown(await screen.findByTestId("sidebar-account-trigger", {}, { timeout: 4000 }), { key: "Enter" });
  return screen.findByRole("menuitem", { name: "设置" });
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

    // Bot created, updated, archived, and channel mutations stay real-time
    const rosterEvents: WireProductEvent[] = [
      {
        sequence: "13",
        topic: "bot.created",
        entityId: "bot-2",
        payload: {
          botId: "bot-2",
          channelId: "chan-2",
          name: "青禾",
          title: "AI 伙伴",
          status: "active",
        },
        createdAt: "2026-12-22T00:02:00Z",
      },
      {
        sequence: "14",
        topic: "bot.updated",
        entityId: "bot-2",
        payload: {
          botId: "bot-2",
          name: "青禾 Pro",
          status: "running",
        },
        createdAt: "2026-12-22T00:02:05Z",
      },
    ];
    expect(shouldRefreshWorkspaceForEvents(rosterEvents)).toBe(true);
    const afterCreate = applyEventsToSnapshot(merged, rosterEvents);
    expect(afterCreate.bots).toHaveLength(2);
    expect(afterCreate.bots[1].id).toBe("bot-2");
    expect(afterCreate.bots[1].name).toBe("青禾 Pro");
    expect(afterCreate.bots[1].status).toBe("running");
    expect(afterCreate.channels.some((c) => c.id === "chan-2")).toBe(true);

    const afterArchive = applyEventsToSnapshot(afterCreate, [
      {
        sequence: "15",
        topic: "bot.archived",
        entityId: "bot-2",
        payload: { botId: "bot-2" },
        createdAt: "2026-12-22T00:02:10Z",
      },
    ]);
    expect(afterArchive.bots).toHaveLength(1);
    expect(afterArchive.bots[0].id).toBe("bot-1");
  });

  it("incrementally syncs activeRuns from run lifecycle events and channel activity polling", () => {
    const base: ClientBootstrapSnapshot = {
      cursor: "20",
      workspace: { userId: "u-1", username: "owner", locationEnabled: false },
      bots: [
        {
          id: "bot-1",
          name: "小灶",
          title: "美食烹饪伙伴",
          description: null,
          status: "active",
          spaceType: "personal",
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          notifyLevel: "every_message",
          updatedAt: "2026-12-23T02:00:00Z",
        },
      ],
      channels: [
        {
          id: "chan-1",
          kind: "bot_dm",
          name: "小灶",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-23T02:00:00Z",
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

    const startEvent: WireProductEvent = {
      sequence: "21",
      topic: "bot.state.updated",
      entityId: "bot-1",
      payload: {
        botId: "bot-1",
        run: {
          id: "run-1",
          botId: "bot-1",
          channelId: "chan-1",
          origin: "user",
          status: "running",
          backgroundWorkPending: false,
          startedAt: "2026-12-23T02:01:00Z",
          createdAt: "2026-12-23T02:01:00Z",
        },
      },
      createdAt: "2026-12-23T02:01:00Z",
    };

    // Pure run-state update applies incrementally without forcing a full bootstrap refetch
    expect(shouldRefreshWorkspaceForEvents([startEvent])).toBe(false);
    const afterStart = applyEventsToSnapshot(base, [startEvent]);
    expect(afterStart.bots[0].status).toBe("active");
    expect(afterStart.activeRuns).toHaveLength(1);
    expect(afterStart.activeRuns[0]).toMatchObject({
      id: "run-1",
      botId: "bot-1",
      channelId: "chan-1",
      status: "running",
    });

    const completeEvent: WireProductEvent = {
      sequence: "22",
      topic: "bot.state.updated",
      entityId: "bot-1",
      payload: {
        botId: "bot-1",
        run: {
          id: "run-1",
          botId: "bot-1",
          channelId: "chan-1",
          origin: "user",
          status: "completed",
          backgroundWorkPending: false,
          startedAt: "2026-12-23T02:01:00Z",
          createdAt: "2026-12-23T02:01:00Z",
        },
      },
      createdAt: "2026-12-23T02:01:30Z",
    };
    const afterComplete = applyEventsToSnapshot(afterStart, [completeEvent]);
    expect(afterComplete.activeRuns).toHaveLength(0);

    // run.cancelled & request.stopped also clear matching runs immediately
    const afterCancel = applyEventsToSnapshot(afterStart, [
      {
        sequence: "23",
        topic: "run.cancelled",
        entityId: "run-1",
        payload: { runId: "run-1", botId: "bot-1" },
        createdAt: "2026-12-23T02:01:31Z",
      },
    ]);
    expect(afterCancel.activeRuns).toHaveLength(0);

    // Silent background maintenance runs are excluded from the visible working badge
    expect(isVisibleActiveRun({ status: "running", origin: "user" })).toBe(true);
    expect(isVisibleActiveRun({ status: "running", origin: "curation" })).toBe(false);
    expect(isVisibleActiveRun({ status: "running", origin: "voice_digest_silent" })).toBe(false);

    // Channel activity poll reconciliation clears stale runs for that channel while keeping others
    const mixedRuns = [
      ...afterStart.activeRuns,
      {
        id: "run-other",
        botId: "bot-2",
        channelId: "chan-other",
        origin: "group",
        status: "running",
        backgroundWorkPending: false,
        startedAt: "2026-12-23T02:01:00Z",
        createdAt: "2026-12-23T02:01:00Z",
      },
    ];
    const unchanged = reconcileActiveRunsForChannel(mixedRuns, "chan-1", [
      {
        runId: "run-1",
        botId: "bot-1",
        channelId: "chan-1",
        origin: "user",
        status: "running",
        createdAt: "2026-12-23T02:01:00Z",
      },
    ]);
    expect(unchanged).toBe(mixedRuns);

    const cleared = reconcileActiveRunsForChannel(mixedRuns, "chan-1", []);
    expect(cleared.map((r) => r.id)).toEqual(["run-other"]);

    // runtime.recovered refreshes workspace snapshot
    expect(
      shouldRefreshWorkspaceForEvents([
        {
          sequence: "24",
          topic: "runtime.recovered",
          payload: { recoveredOrphanedRuns: 1 },
          createdAt: "2026-12-23T02:02:00Z",
        },
      ]),
    ).toBe(true);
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

  it("cancels ReadableStream and aborts fetch signal on snapshot.required and stop() so WKWebView never leaks SSE sockets", async () => {
    const encoder = new TextEncoder();
    const snapshotFrame =
      'id: 500\nevent: product\ndata: {"sequence":"500","topic":"snapshot.required","payload":{"reason":"cursor_ahead"},"createdAt":"2026-12-31T00:00:00Z"}\n\n';

    const cancelledStreams: number[] = [];
    const abortedSignals: number[] = [];
    let streamIdx = 0;
    let client: EventStreamClient | null = null;

    const fakeFetch = vi.fn(async (_input: RequestInfo | URL, init?: RequestInit) => {
      const idx = ++streamIdx;
      init?.signal?.addEventListener("abort", () => abortedSignals.push(idx), { once: true });
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          if (idx === 1) {
            // Keep stream 1 open (just like real SSE) after emitting snapshot.required
            controller.enqueue(encoder.encode(snapshotFrame));
          } else {
            controller.enqueue(encoder.encode(": connected\n\n"));
          }
        },
        cancel() {
          cancelledStreams.push(idx);
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    });

    let snapshotSeen = false;
    client = new EventStreamClient({
      baseUrl: "http://127.0.0.1:8787",
      initialCursor: "999",
      getToken: () => "tok-leak-check",
      fetchImpl: fakeFetch as unknown as typeof fetch,
      callbacks: {
        onEvents: () => {},
        onSnapshotRequired: async () => {
          snapshotSeen = true;
          // Stream 1 must already be cancelled & aborted before bootstrap runs
          expect(cancelledStreams).toContain(1);
          expect(abortedSignals).toContain(1);
          return "0";
        },
        onTransportChange: (t) => {
          if (t === "sse" && streamIdx === 2) {
            client?.stop();
          }
        },
      },
    });

    client.start();
    await waitFor(() => expect(snapshotSeen).toBe(true));
    await waitFor(() => expect(streamIdx).toBe(2));
    await waitFor(() => expect(cancelledStreams).toEqual([1, 2]));
    expect(abortedSignals).toEqual([1, 2]);
  });

  it("keeps probing SSE directly across transient 5xx/network outages instead of falling into 25s long-poll waits", async () => {
    const encoder = new TextEncoder();
    const requestedUrls: string[] = [];
    const transports: string[] = [];
    let attempt = 0;
    let client: EventStreamClient | null = null;

    const fakeFetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      requestedUrls.push(url);
      attempt += 1;
      if (attempt <= 3) {
        throw new Error("ECONNREFUSED");
      }
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(encoder.encode(": connected\n\n"));
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    });

    client = new EventStreamClient({
      baseUrl: "http://127.0.0.1:8787",
      initialCursor: "10",
      getToken: () => "tok-fast",
      fetchImpl: fakeFetch as unknown as typeof fetch,
      initialBackoffMs: 10,
      maxBackoffMs: 20,
      callbacks: {
        onEvents: () => {},
        onSnapshotRequired: async () => "10",
        onTransportChange: (t) => {
          transports.push(t);
          if (t === "sse") {
            client?.stop();
          }
        },
      },
    });

    client.start();
    await waitFor(() => expect(transports).toContain("sse"));
    expect(requestedUrls.length).toBe(4);
    expect(requestedUrls.every((u) => u.includes("/api/v0/events?after="))).toBe(true);
    expect(requestedUrls.some((u) => u.includes("/api/v0/events/poll"))).toBe(false);
  });

  it("uses waitMs=0 on initial long-poll recovery probe when SSE is unsupported and interrupts stalled attempts on nudgeReconnect", async () => {
    const pollUrls: string[] = [];
    const transports: string[] = [];
    let sseCalls = 0;
    let pollCalls = 0;
    let client: EventStreamClient | null = null;

    const fakeFetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/api/v0/events?")) {
        sseCalls += 1;
        return new Response("not implemented", { status: 501 });
      }
      pollUrls.push(url);
      pollCalls += 1;
      if (pollCalls === 1) {
        // Simulate a hung attempt that gets aborted by nudgeReconnect()
        return await new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
        });
      }
      if (pollCalls >= 3) {
        client?.stop();
      }
      return new Response(JSON.stringify({ events: [] }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    client = new EventStreamClient({
      baseUrl: "http://127.0.0.1:8787",
      initialCursor: "10",
      getToken: () => "tok-poll",
      fetchImpl: fakeFetch as unknown as typeof fetch,
      pollWaitMs: 25_000,
      initialBackoffMs: 5,
      maxBackoffMs: 10,
      connectTimeoutMs: 5_000,
      callbacks: {
        onEvents: () => {},
        onSnapshotRequired: async () => "10",
        onTransportChange: (t) => transports.push(t),
      },
    });

    client.start();
    await waitFor(() => expect(pollCalls).toBe(1));
    expect(sseCalls).toBe(2);
    expect(pollUrls[0]).toContain("waitMs=0");

    // Nudge aborts the stalled attempt and resets back to probing cleanly
    client.nudgeReconnect();
    await waitFor(() => expect(transports).toContain("poll"));
    // First successful recovery poll uses waitMs=0, subsequent steady-state poll uses 25000
    expect(pollUrls.some((u) => u.includes("waitMs=0"))).toBe(true);
    expect(pollUrls.some((u) => u.includes("waitMs=25000"))).toBe(true);
    client.stop();
  });

  it.each(["personal", "enterprise"] as const)("detects a %s space from the server address alone", async (spaceKind) => {
    const mockApi = new DemoWorkspaceApi(spaceKind);
    const config = await mockApi.getAuthConfig();
    vi.spyOn(mockApi, "getAuthConfig").mockResolvedValue({ ...config, mode: "required" });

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
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("服务器地址"), { target: { value: "https://botseat.example.com" } });
    fireEvent.click(screen.getByRole("button", { name: "继续" }));

    expect(await screen.findByLabelText("用户名")).toBeVisible();
    expect(screen.getByText(spaceKind === "enterprise" ? "企业空间 · 星河科技" : "个人空间")).toBeVisible();
    expect(mockApi.getAuthConfig).toHaveBeenCalledTimes(1);
  });

  it("cycles the entry theme and follows system changes only in Auto", async ({ onTestFinished }) => {
    const media = Object.assign(new EventTarget(), { matches: true });
    vi.stubGlobal("matchMedia", () => media);
    const desktop = vi.spyOn(hostBridge, "isDesktop", "get").mockReturnValue(true);
    const nativeTheme = vi.spyOn(hostBridge, "setNativeTheme").mockResolvedValue();
    const hosted = vi.spyOn(hostBridge, "isHostedWeb", "get").mockReturnValue(false);
    const read = vi.spyOn(hostBridge, "readPrefs").mockResolvedValue({
      ...DEFAULT_HOST_PREFS, theme: "dark", locale: "en-US",
    });
    const write = vi.spyOn(hostBridge, "writePrefs").mockResolvedValue(DEFAULT_HOST_PREFS);
    onTestFinished(() => {
      vi.unstubAllGlobals();
      desktop.mockRestore();
      nativeTheme.mockRestore();
      hosted.mockRestore();
      read.mockRestore();
      write.mockRestore();
    });

    render(<App />);
    const root = document.documentElement;
    const toggle = (await screen.findAllByRole("button", { name: "Dark theme · Switch to Light" }))[0];
    fireEvent.click(toggle);
    expect(root.dataset.theme).toBe("light");
    expect(toggle).toHaveAccessibleName("Light theme · Switch to Auto");
    fireEvent.click(toggle);
    expect(write).toHaveBeenLastCalledWith({ theme: "system" });
    expect(toggle).toHaveAccessibleName("Auto theme · Switch to Dark");
    expect(root.dataset.theme).toBe("dark");
    nativeTheme.mockClear();
    media.matches = false;
    media.dispatchEvent(new Event("change"));
    expect(root.dataset.theme).toBe("light");
    expect(nativeTheme).toHaveBeenCalledExactlyOnceWith("system");
    fireEvent.click(toggle);
    expect(write).toHaveBeenLastCalledWith({ theme: "dark" });
    media.dispatchEvent(new Event("change"));
    expect(root.dataset.theme).toBe("dark");
    expect(nativeTheme).toHaveBeenLastCalledWith("dark");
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
    await openAccountMenu();
    expect(screen.queryByRole("menuitem", { name: /组件画廊|刷新快照|决策收件箱|资料空间/ })).toBeNull();
    expect(screen.getByRole("menuitem", { name: "退出登录" })).toBeVisible();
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
      await openAccountMenu();
      expect(screen.getByText("切换空间")).toBeVisible();
      expect(screen.getByRole("menuitem", { name: from, current: true })).toBeInTheDocument();
      fireEvent.click(screen.getByRole("menuitem", { name: to, current: false }));
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    };
    const checkSettings = async (enterprise: boolean) => {
      fireEvent.click(await openAccountMenu());
      const dialog = await screen.findByTestId("settings-floating-modal");
      if (enterprise) {
        fireEvent.click(await screen.findByTestId("settings-tab-usage"));
        await screen.findByTestId("enterprise-readonly-usage");
        expect(screen.queryByTestId("settings-tab-model")).toBeNull();
      } else {
        fireEvent.click(await screen.findByTestId("settings-tab-model"));
        await screen.findByTestId("personal-model-editor");
        expect(screen.queryByTestId("enterprise-readonly-usage")).toBeNull();
      }
      fireEvent.keyDown(dialog, { key: "Escape" });
      await waitFor(() => expect(dialog).not.toBeInTheDocument());
    };

    await screen.findByText("jackson");
    expect(screen.queryByRole("radiogroup", { name: "Demo 模式" })).not.toBeInTheDocument();
    await checkSettings(false);
    await switchSpace("个人空间", "企业空间");
    await screen.findByText("星河科技");
    await checkSettings(true);
    await switchSpace("企业空间", "个人空间");
    await screen.findByText("jackson");
    await checkSettings(false);
    expect(writeLastProfile).not.toHaveBeenCalled();
  });

  it("verifies saved desktop spaces before switching and isolates credentials in both directions", async () => {
    const home = "https://home.test";
    const hub = "https://hub.test";
    const personal = new DemoWorkspaceApi("personal");
    const enterprise = new DemoWorkspaceApi("enterprise");
    await personal.selectInferenceModel({ providerId: "demo", modelId: "demo-chat" });
    const hubConfig = await enterprise.getAuthConfig();
    const homeSpace = { serverUrl: home, spaceKind: "personal" as const };
    const hubSpace = { serverUrl: hub, ...hubConfig.space };
    const bridge = createFakeBridge({
      readLastProfile: () => ({ ...homeSpace, connectToEnterprise: false, mode: "live" }),
      writeLastProfile: vi.fn(),
    });
    stubWorkspaceStorageAndStream();
    rememberSpace({ ...hubSpace, connectToEnterprise: true, mode: "live" });
    writePersonalSpaceName(home, "书房", (await personal.getClientBootstrap()).workspace.userId);
    await bridge.writeAuthToken(buildAuthScope(homeSpace), "home-token");
    await bridge.writeAuthToken(buildAuthScope(hubSpace), "hub-token");
    const homeConfig = await personal.getAuthConfig();
    vi.spyOn(personal, "getAuthConfig").mockResolvedValue({ ...homeConfig, mode: "required" });
    vi.spyOn(enterprise, "getAuthConfig").mockRejectedValueOnce(new Error("offline"));
    vi.spyOn(enterprise, "getClientBootstrap").mockRejectedValueOnce(
      new BotSeatApiError({ code: "unauthorized", status: 401, message: "Expired" }),
    );
    const clients: { url: string; getToken: () => string | null; unauthorized: () => void }[] = [];
    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={(url, getToken, unauthorized) => {
          clients.push({ url, getToken, unauthorized });
          return url === hub ? enterprise : personal;
        }}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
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

    await openAccountMenu();
    const homeClient = clients.at(-1)!;
    expect(homeClient.getToken()).toBe("home-token");
    expect(screen.getByRole("menuitem", { name: /书房/, current: true })).toBeVisible();
    const target = screen.getByRole("menuitem", { name: /星河科技/, current: false });
    fireEvent.click(target);
    expect(await screen.findByRole("alert")).toHaveTextContent("无法验证该空间");
    expect(clients.at(-1)!.getToken()).toBeNull();
    fireEvent.click(target);
    expect(await screen.findByRole("alert")).toHaveTextContent("登录已过期");
    expect(await bridge.readAuthToken(buildAuthScope(hubSpace))).toBeNull();
    expect(await bridge.readAuthToken(buildAuthScope(homeSpace))).toBe("home-token");
    expect(screen.getByRole("menuitem", { name: /书房/, current: true })).toBeVisible();

    await bridge.writeAuthToken(buildAuthScope(hubSpace), "renewed-token");
    fireEvent.click(target);
    await waitFor(() => expect(target).not.toBeInTheDocument());
    await openAccountMenu();
    expect(screen.getByRole("menuitem", { name: /星河科技/, current: true })).toBeVisible();
    expect(clients.at(-1)!.getToken()).toBe("renewed-token");
    expect(homeClient.getToken()).toBe("home-token");
    act(() => homeClient.unauthorized());
    expect(screen.getByTestId("sidebar-enterprise-collab")).toBeVisible();
    const back = screen.getByRole("menuitem", { name: /书房/, current: false });
    fireEvent.click(back);
    await waitFor(() => expect(back).not.toBeInTheDocument());
    await openAccountMenu();
    expect(screen.getByRole("menuitem", { name: /书房/, current: true })).toBeVisible();
    expect(screen.queryByTestId("sidebar-enterprise-collab")).toBeNull();
    expect(bridge.writeLastProfile).toHaveBeenLastCalledWith(expect.objectContaining(homeSpace));
    expect(localStorage.getItem("botseat:saved-spaces")).not.toContain("token");
  });

  it("removes a disconnected saved space after confirmation and clears only its credential", async () => {
    const home = "https://home.test";
    const hub = "https://hub.test";
    const personal = new DemoWorkspaceApi("personal");
    const enterprise = new DemoWorkspaceApi("enterprise");
    await personal.selectInferenceModel({ providerId: "demo", modelId: "demo-chat" });
    const hubConfig = await enterprise.getAuthConfig();
    const homeSpace = { serverUrl: home, spaceKind: "personal" as const };
    const hubSpace = { serverUrl: hub, ...hubConfig.space };
    const bridge = createFakeBridge({
      readLastProfile: () => ({ ...homeSpace, connectToEnterprise: false, mode: "live" }),
      writeLastProfile: vi.fn(),
    });
    stubWorkspaceStorageAndStream();
    rememberSpace({ ...hubSpace, connectToEnterprise: true, mode: "live" });
    await bridge.writeAuthToken(buildAuthScope(homeSpace), "home-token");
    await bridge.writeAuthToken(buildAuthScope(hubSpace), "hub-token");
    const homeConfig = await personal.getAuthConfig();
    vi.spyOn(personal, "getAuthConfig").mockResolvedValue({ ...homeConfig, mode: "required" });
    const hubAuthConfig = vi.spyOn(enterprise, "getAuthConfig");
    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={(url) => (url === hub ? enterprise : personal)}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN" appearance="light" accent="black" glassDisabled={false}
              glassBackend="css-fallback" desktopHost
              onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()}
              onChangeAccent={vi.fn()} onToggleGlassDisabled={vi.fn()}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );

    await openAccountMenu();
    const currentRow = screen.getByRole("menuitem", { current: true, name: /home\.test/ });
    expect(within(currentRow).queryByTestId("account-space-remove")).toBeNull();
    const hubRow = screen.getByRole("menuitem", { name: /星河科技/, current: false });
    fireEvent.click(within(hubRow).getByRole("button", { name: "删除空间记录: 星河科技" }));
    const dialog = await screen.findByRole("dialog", { name: "删除空间记录？" });
    expect(within(dialog).getByText(hub)).toBeVisible();
    expect(hubAuthConfig).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(localStorage.getItem("botseat:saved-spaces")).toContain(hub);
    expect(await bridge.readAuthToken(buildAuthScope(hubSpace))).toBe("hub-token");

    await openAccountMenu();
    const row = screen.getByRole("menuitem", { name: /星河科技/, current: false });
    fireEvent.click(within(row).getByRole("button", { name: "删除空间记录: 星河科技" }));
    fireEvent.click(within(await screen.findByRole("dialog")).getByTestId("account-space-remove-confirm"));
    await waitFor(async () => expect(await bridge.readAuthToken(buildAuthScope(hubSpace))).toBeNull());
    expect(localStorage.getItem("botseat:saved-spaces")).not.toContain(hub);
    expect(await bridge.readAuthToken(buildAuthScope(homeSpace))).toBe("home-token");
    expect(hubAuthConfig).not.toHaveBeenCalled();
    await openAccountMenu();
    expect(screen.queryByRole("menuitem", { name: /星河科技/ })).toBeNull();
    expect(screen.getByRole("menuitem", { current: true, name: /home\.test/ })).toBeVisible();
  });

  it.each(["desktop", "hosted"])("ignores workspace 401s during account-menu logout on %s", async (host) => {
    stubWorkspaceStorageAndStream();
    const bridge = createFakeBridge({ isHostedWeb: host === "hosted", isDesktop: host === "desktop" });
    const api = new DemoWorkspaceApi("personal");
    await api.selectInferenceModel({ providerId: "demo", modelId: "demo-chat" });
    const config = await api.getAuthConfig();
    vi.spyOn(api, "getAuthConfig").mockResolvedValue({ ...config, mode: "required" });
    const clearToken = vi.spyOn(bridge, "clearAuthToken");
    let workspace401: () => void;
    let revoke: () => void;
    const revoked = new Promise<void>((resolve) => { revoke = resolve; });
    vi.spyOn(api, "getProfile").mockImplementation(async () => {
      await revoked;
      workspace401();
      throw new BotSeatApiError({ code: "unauthorized", status: 401, message: "Expired" });
    });
    const logout = vi.spyOn(api, "signOut").mockImplementation(async () => {
      // Revoking the token can reject a pending request before sign-out returns.
      revoke();
    });
    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={(_, getToken, onUnauthorized) => {
          if (getToken()) workspace401 = onUnauthorized;
          return api;
        }}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN" appearance="light" accent="black" glassDisabled={false}
              glassBackend="css-fallback" desktopHost={bridge.isDesktop}
              onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()}
              onChangeAccent={vi.fn()} onToggleGlassDisabled={vi.fn()}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );
    if (bridge.isDesktop) {
      fireEvent.click(await screen.findByRole("button", { name: /连接现有服务/ }));
      fireEvent.click(screen.getByRole("button", { name: "继续" }));
    }
    const submit = async (password: string) => {
      fireEvent.change(await screen.findByLabelText("用户名"), { target: { value: "alice" } });
      fireEvent.change(screen.getByLabelText("密码"), { target: { value: password } });
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "登录" }));
      });
    };
    await submit("pass1234");
    await openAccountMenu();
    expect(api.getProfile).toHaveBeenCalled();
    fireEvent.click(screen.getByRole("menuitem", { name: "退出登录" }));
    expect(await screen.findByLabelText("用户名")).toHaveValue("");
    expect(logout).toHaveBeenCalledTimes(1);
    expect(clearToken).toHaveBeenCalledTimes(2);
    act(() => workspace401());
    expect(screen.queryByText(APP_MESSAGES["zh-CN"].invalidCredentials)).toBeNull();

    vi.spyOn(api, "login").mockRejectedValueOnce(
      new BotSeatApiError({ code: "unauthorized", status: 401, message: "Rejected" }),
    );
    await submit("wrong-password");
    expect(await screen.findByText(APP_MESSAGES["zh-CN"].invalidCredentials)).toBeVisible();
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
      cancelRun: vi.fn(),
      stopChannelRound: vi.fn(),
      stopChannelBranch: vi.fn(),
      answerQuestion: vi.fn(),
      dismissQuestion: vi.fn(),
      submitUserForm: vi.fn(),
      actOnExternalDraft: vi.fn(),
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
      setScreenTakeover: vi.fn(),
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

  it("auto-logs into the last saved personal space on desktop startup", async () => {
    const serverUrl = "http://127.0.0.1:5175";
    const sessionScope = buildAuthScope({
      spaceKind: "personal",
      serverUrl,
      userId: "session",
    });
    const keyring = new Map<string, string>([[sessionScope, "saved-personal-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
        authMode: "required",
        user: { id: "u-1", username: "alice" },
      }),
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

    const bootstrap: ClientBootstrapSnapshot = {
      cursor: "42",
      workspace: { userId: "u-1", username: "alice", locationEnabled: false },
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

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        space: { spaceKind: "personal" as const },
      })),
      getClientBootstrap: vi.fn(async () => bootstrap),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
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
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      getChannelDetail: vi.fn(async () => ({ channelId: "chan-1", messages: [] })),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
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

    await screen.findByTestId("workspace-viewport");
    expect(screen.queryByText("开始使用")).not.toBeInTheDocument();
    expect(screen.getAllByText("Atlas").length).toBeGreaterThan(0);
    expect(keyring.get(sessionScope)).toBe("saved-personal-token");
  });

  it("keeps personal token on startup outage and automatically loads workspace when server recovers", async () => {
    const serverUrl = "http://127.0.0.1:5175";
    const sessionScope = buildAuthScope({
      spaceKind: "personal",
      serverUrl,
      userId: "session",
    });
    const keyring = new Map<string, string>([[sessionScope, "offline-personal-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
        authMode: "required",
        user: { id: "u-2", username: "bob" },
      }),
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

    let serverOnline = false;
    const bootstrap: ClientBootstrapSnapshot = {
      cursor: "7",
      workspace: { userId: "u-2", username: "bob", locationEnabled: false },
      bots: [
        {
          id: "bot-recover",
          name: "RecoveredBot",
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
          id: "chan-recover",
          kind: "direct",
          name: "RecoveredBot",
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

    const mockApi = {
      getAuthConfig: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "network_unreachable",
            message: "Server temporarily offline",
            status: 0,
          });
        }
        return {
          mode: "required" as const,
          serverKind: "personal" as const,
          space: { spaceKind: "personal" as const },
        };
      }),
      getClientBootstrap: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_503",
            message: "Service unavailable (503)",
            status: 503,
          });
        }
        return bootstrap;
      }),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      getChannelDetail: vi.fn(async () => ({ channelId: "chan-recover", messages: [] })),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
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

    // Offline startup keeps the token and stays in workspace with the top disconnect banner
    // instead of jumping to a full-screen reconnecting page or welcome screen.
    await screen.findByTestId("workspace-viewport");
    await screen.findByText("与服务器的连接已断开");
    expect(screen.queryByTestId("workspace-connecting")).not.toBeInTheDocument();
    expect(keyring.get(sessionScope)).toBe("offline-personal-token");
    expect(screen.queryByText("开始使用")).not.toBeInTheDocument();

    // Server comes back online -> network online wakeup loads workspace data automatically
    serverOnline = true;
    act(() => {
      window.dispatchEvent(new Event("online"));
    });

    await waitFor(() => {
      expect(screen.getAllByText("RecoveredBot").length).toBeGreaterThan(0);
    });
  });

  it("fails closed when enterprise Hub is offline at startup and auto-loads workspace after Hub recovers", async () => {
    const hubUrl = "https://hub.enterprise.example";
    const sessionScope = buildAuthScope({
      spaceKind: "enterprise",
      serverUrl: hubUrl,
      enterpriseId: "ent-42",
      userId: "session",
    });
    const keyring = new Map<string, string>([[sessionScope, "saved-enterprise-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl: hubUrl,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId: "ent-42",
        enterpriseName: "星河科技",
        mode: "live",
        authMode: "required",
        user: { id: "eu-1", username: "zhoumingyuan" },
      }),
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

    let hubOnline = false;
    const bootstrap: ClientBootstrapSnapshot = {
      cursor: "15",
      workspace: { userId: "eu-1", username: "zhoumingyuan", locationEnabled: false },
      bots: [
        {
          id: "ent-bot-1",
          name: "星河助理",
          status: "idle",
          spaceType: "enterprise",
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          notifyLevel: "all",
          updatedAt: "2026-12-22T00:00:00Z",
        },
      ],
      channels: [
        {
          id: "ent-chan-1",
          kind: "direct",
          name: "星河助理",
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
      capabilities: { instance: [], modelSettingsHidden: true },
      spaceContext: {
        spaceType: "enterprise",
        serverKind: "enterprise",
        enterpriseId: "ent-42",
        enterpriseName: "星河科技",
        policyState: "active",
      },
    };

    const mockApi = {
      getAuthConfig: vi.fn(async () => {
        if (!hubOnline) {
          throw new BotSeatApiError({
            code: "network_unreachable",
            message: "Hub unreachable",
            status: 0,
          });
        }
        return {
          mode: "required" as const,
          serverKind: "enterprise" as const,
          space: {
            spaceKind: "enterprise" as const,
            enterpriseId: "ent-42",
            enterpriseName: "星河科技",
          },
        };
      }),
      getClientBootstrap: vi.fn(async () => bootstrap),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getChannelDetail: vi.fn(async () => ({ channelId: "ent-chan-1", messages: [] })),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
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

    // Enterprise Hub offline fails closed and retains stored token
    await screen.findByTestId("enterprise-paused-offline-gate");
    expect(keyring.get(sessionScope)).toBe("saved-enterprise-token");
    expect(screen.queryByTestId("workspace-viewport")).not.toBeInTheDocument();

    // Hub recovers -> online wakeup automatically restores the enterprise workspace
    hubOnline = true;
    act(() => {
      window.dispatchEvent(new Event("online"));
    });

    await screen.findByTestId("workspace-viewport");
    expect(screen.getAllByText("星河助理").length).toBeGreaterThan(0);
  });

  it("lands cleanly on welcome when signed out and opens credentials directly when saved token is rejected with 401", async () => {
    const serverUrl = "http://127.0.0.1:5175";
    const sessionScope = buildAuthScope({
      spaceKind: "personal",
      serverUrl,
      userId: "session",
    });

    // Case 1: signed out (no saved token) -> lands cleanly on welcome with last server hint
    const signedOutBridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
      }),
    });
    const signedOutApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        space: { spaceKind: "personal" as const },
      })),
    } as unknown as WorkspaceApi;

    const first = render(
      <TooltipProvider>
        <AuthProvider bridge={signedOutBridge} createHttpApi={() => signedOutApi}>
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
    expect(screen.getByText(/127\.0\.0\.1:5175/)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    first.unmount();

    // Case 2: saved token rejected with 401 -> clears token and opens credentials directly
    const keyring = new Map<string, string>([[sessionScope, "expired-token"]]);
    const expiredBridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
      }),
      async readAuthToken(scope) {
        return keyring.get(scope) ?? null;
      },
      async clearAuthToken(scope) {
        keyring.delete(scope);
      },
    });
    const expiredApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        space: { spaceKind: "personal" as const },
      })),
      getClientBootstrap: vi.fn(async () => {
        throw new BotSeatApiError({
          code: "unauthorized",
          message: "Unauthorized",
          status: 401,
        });
      }),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={expiredBridge} createHttpApi={() => expiredApi}>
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

    await screen.findByLabelText("用户名");
    expect(screen.getByRole("button", { name: "登录" })).toBeInTheDocument();
    await waitFor(() => expect(keyring.size).toBe(0));
  });

  it("re-syncs workspace snapshot and reloads active chat after a mid-session stream disconnect recovers", async () => {
    const serverUrl = "http://127.0.0.1:5175";
    const sessionScope = buildAuthScope({
      spaceKind: "personal",
      serverUrl,
      userId: "session",
    });
    const keyring = new Map<string, string>([[sessionScope, "live-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
        authMode: "required",
        user: { id: "u-3", username: "carol" },
      }),
      async readAuthToken(scope) {
        return keyring.get(scope) ?? null;
      },
    });

    let bootstrapCalls = 0;
    const makeSnap = (botName: string, cursor: string): ClientBootstrapSnapshot => ({
      cursor,
      workspace: { userId: "u-3", username: "carol", locationEnabled: false },
      bots: [
        {
          id: "bot-sync",
          name: botName,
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
          id: "chan-sync",
          kind: "direct",
          name: botName,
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
    });

    const getClientBootstrap = vi.fn(async () => {
      bootstrapCalls += 1;
      return makeSnap(bootstrapCalls >= 3 ? "AfterReconnectBot" : "InitialBot", String(bootstrapCalls));
    });
    const getChannelDetail = vi.fn(async () => ({ channelId: "chan-sync", messages: [] }));

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        space: { spaceKind: "personal" as const },
      })),
      getClientBootstrap,
      getChannelUnread: vi.fn(async () => bootstrapCalls >= 3 ? {} : {
        "chan-sync": { count: 4, throughSequence: "8", throughNotificationSequence: "7" },
      }),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      getChannelDetail,
    } as unknown as WorkspaceApi;

    let sseAttempt = 0;
    const streamHolder: { close: (() => void) | null } = { close: null };
    const origFetch = globalThis.fetch;
    const fetchSpy = vi.fn(async () => {
      sseAttempt += 1;
      if (sseAttempt === 1) {
        return new Response(null, { status: 503 });
      }
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(new TextEncoder().encode(": connected\n\n"));
          streamHolder.close = () => controller.close();
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    });
    globalThis.fetch = fetchSpy as unknown as typeof fetch;

    try {
      const view = render(
        <TooltipProvider>
          <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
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

      await screen.findByTestId("workspace-viewport");
      await screen.findByText("与服务器的连接已断开");
      expect(screen.getByText("正在自动重连")).toBeInTheDocument();
      const bannerSlot = screen.getByTestId("workspace-banner-slot");
      expect(bannerSlot).toHaveClass("bs-workspace-banner-slot");
      expect(bannerSlot).toHaveAttribute("data-chat-floating", "true");
      expect(bannerSlot).toHaveAttribute("data-desktop-host", "true");
      expect(bannerSlot.querySelector('.bs-banner[data-variant="capsule"]')).not.toBeNull();

      await waitFor(() => {
        expect(view.container.querySelector(".bs-avatar-unread")).toHaveTextContent("4");
      });

      // Nudge immediate reconnect once network recovers
      act(() => {
        window.dispatchEvent(new Event("online"));
      });

      await waitFor(() => {
        expect(screen.queryByText("与服务器的连接已断开")).not.toBeInTheDocument();
        expect(view.container.querySelector(".bs-avatar-unread")).toBeNull();
        expect(screen.getAllByText("AfterReconnectBot").length).toBeGreaterThan(0);
      });
      expect(getChannelDetail.mock.calls.length).toBeGreaterThanOrEqual(2);
      streamHolder.close?.();
      view.unmount();
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  it("resets an ahead cursor back to the authoritative bootstrap cursor on snapshot.required (cursor_ahead) without looping", async () => {
    const serverUrl = "http://127.0.0.1:5175";
    const sessionScope = buildAuthScope({
      spaceKind: "personal",
      serverUrl,
      userId: "session",
    });
    const keyring = new Map<string, string>([[sessionScope, "live-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
        authMode: "required",
        user: { id: "u-ahead", username: "dana" },
      }),
      async readAuthToken(scope) {
        return keyring.get(scope) ?? null;
      },
    });

    let bootstrapCalls = 0;
    const makeSnap = (cursor: string): ClientBootstrapSnapshot => ({
      cursor,
      workspace: { userId: "u-ahead", username: "dana", locationEnabled: false },
      bots: [
        {
          id: "bot-ahead",
          name: "AheadBot",
          status: "idle",
          spaceType: "personal",
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          notifyLevel: "all",
          updatedAt: "2026-12-31T00:00:00Z",
        },
      ],
      channels: [
        {
          id: "chan-ahead",
          kind: "direct",
          name: "AheadBot",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-31T00:00:00Z",
        },
      ],
      latestMessages: [],
      activeRuns: [],
      channelRounds: [],
      subagents: [],
      runtime: {},
      capabilities: { instance: [], modelSettingsHidden: false },
      spaceContext: { spaceType: "personal", serverKind: "personal", policyState: "active" },
    });

    // Call 1 (verifySession) + Call 2 (initial bootstrap) return cursor "500";
    // Call 3 (snapshot.required recovery after DB reset) returns authoritative lower cursor "12".
    const getClientBootstrap = vi.fn(async () => {
      bootstrapCalls += 1;
      return makeSnap(bootstrapCalls >= 3 ? "12" : "500");
    });

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "personal" as const,
        space: { spaceKind: "personal" as const },
      })),
      getClientBootstrap,
      getChannelUnread: vi.fn(async () => ({})),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      getChannelDetail: vi.fn(async () => ({ channelId: "chan-ahead", messages: [] })),
    } as unknown as WorkspaceApi;

    const seenAfterParams: string[] = [];
    const streamHolder: { close: (() => void) | null } = { close: null };
    const origFetch = globalThis.fetch;
    const fetchSpy = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      const after = new URL(url).searchParams.get("after") ?? "";
      seenAfterParams.push(after);
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          if (seenAfterParams.length === 1) {
            controller.enqueue(
              new TextEncoder().encode(
                'id: 12\nevent: product\ndata: {"sequence":"12","topic":"snapshot.required","payload":{"reason":"cursor_ahead","latestAvailable":"12"},"createdAt":"2026-12-31T00:00:00Z"}\n\n',
              ),
            );
          } else {
            controller.enqueue(new TextEncoder().encode(": connected\n\n"));
            streamHolder.close = () => controller.close();
          }
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    });
    globalThis.fetch = fetchSpy as unknown as typeof fetch;

    try {
      const view = render(
        <TooltipProvider>
          <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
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

      await screen.findByTestId("workspace-viewport");
      await waitFor(() => expect(seenAfterParams.length).toBeGreaterThanOrEqual(2));
      // First stream used stale cursor "500"; recovery MUST reset to authoritative "12" (never stay at "500").
      expect(seenAfterParams[0]).toBe("500");
      expect(seenAfterParams[1]).toBe("12");
      expect(seenAfterParams).toHaveLength(2);
      streamHolder.close?.();
      view.unmount();
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  it("keeps cached bots and chat messages visible with only the top warning banner when reloading offline after login", async () => {
    const serverUrl = "http://127.0.0.1:8793";
    const sessionScope = buildAuthScope({
      spaceKind: "personal",
      serverUrl,
      userId: "session",
    });
    const keyring = new Map<string, string>([[sessionScope, "cached-offline-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: false,
        spaceKind: "personal",
        mode: "live",
        authMode: "required",
        user: { id: "u-cache", username: "jackson" },
      }),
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

    let serverOnline = true;
    const bootstrap: ClientBootstrapSnapshot = {
      cursor: "42",
      workspace: { userId: "u-cache", username: "jackson", locationEnabled: false },
      bots: [
        {
          id: "bot-snow",
          name: "雪兔",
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
          id: "chan-snow",
          name: "雪兔",
          kind: "direct",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-22T00:00:00Z",
        },
      ],
      latestMessages: [
        {
          id: "msg-cached-1",
          sequence: "42",
          channelId: "chan-snow",
          senderKind: "bot",
          senderBotId: "bot-snow",
          status: "completed",
          content: "你好，我是已缓存的历史消息",
          createdAt: "2026-12-22T00:00:00Z",
        },
      ],
      activeRuns: [],
      channelRounds: [],
      subagents: [],
      runtime: {},
      capabilities: { instance: [], modelSettingsHidden: false },
      spaceContext: { spaceType: "personal", serverKind: "personal", policyState: "active" },
    };

    const mockApi = {
      getAuthConfig: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return { mode: "required" as const, serverKind: "personal" as const, space: { spaceKind: "personal" as const } };
      }),
      getClientBootstrap: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return bootstrap;
      }),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      getChannelDetail: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return {
          channelId: "chan-snow",
          messages: [
            {
              id: "msg-cached-1",
              sequence: "42",
              channelId: "chan-snow",
              senderKind: "bot" as const,
              senderBotId: "bot-snow",
              senderName: "雪兔",
              status: "completed" as const,
              content: "离线时仍可查看的完整对话内容",
              createdAt: "2026-12-22T00:00:00Z",
            },
          ],
        };
      }),
    } as unknown as WorkspaceApi;

    const origFetch = globalThis.fetch;
    globalThis.fetch = vi.fn(async () => {
      throw new Error("stream offline");
    }) as unknown as typeof fetch;

    try {
      const renderApp = () =>
        render(
          <TooltipProvider>
            <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
              <WorkspaceProvider>
                <AuthGate
                  locale="zh-CN"
                  appearance="dark"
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

      // 1) Initial online session populates workspace & message cache
      const firstMount = renderApp();
      await screen.findByTestId("workspace-viewport");
      await screen.findByText("离线时仍可查看的完整对话内容");
      firstMount.unmount();

      // 2) Server goes offline (500) and app reloads: must stay in workspace with cached messages + top banner
      serverOnline = false;
      const offlineReload = renderApp();
      await screen.findByTestId("workspace-viewport");
      await screen.findByText("与服务器的连接已断开");
      expect(screen.queryByTestId("workspace-connecting")).not.toBeInTheDocument();
      expect(screen.getAllByText("雪兔").length).toBeGreaterThan(0);
      expect(screen.getByText("离线时仍可查看的完整对话内容")).toBeInTheDocument();
      offlineReload.unmount();
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  it("keeps Hosted Web personal workspace + cached messages with top warning banner when reloading during backend 500 outage", async () => {
    const origin = window.location.origin;
    let storedToken: string | null = "hosted-web-personal-token";
    let savedProfile: ReturnType<HostBridge["readLastProfile"]> = {
      serverUrl: origin,
      connectToEnterprise: false,
      spaceKind: "personal",
      mode: "live",
      authMode: "required",
      user: { id: "u-web-cache", username: "webuser" },
    };

    const bridge = createFakeBridge({
      isDesktop: false,
      isHostedWeb: true,
      readLastProfile: () => savedProfile,
      writeLastProfile: (profile) => {
        savedProfile = profile;
      },
      async readAuthToken() {
        return storedToken;
      },
      async writeAuthToken(_scope, token) {
        storedToken = token;
      },
      async clearAuthToken() {
        storedToken = null;
      },
    });

    let serverOnline = true;
    const makeBootstrap = (botName: string, cursor: string): ClientBootstrapSnapshot => ({
      cursor,
      workspace: { userId: "u-web-cache", username: "webuser", locationEnabled: false },
      bots: [
        {
          id: "bot-web-snow",
          name: botName,
          status: "idle",
          spaceType: "personal",
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          notifyLevel: "all",
          updatedAt: "2026-12-23T00:00:00Z",
        },
      ],
      channels: [
        {
          id: "chan-web-snow",
          name: botName,
          kind: "direct",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-23T00:00:00Z",
        },
      ],
      latestMessages: [],
      activeRuns: [],
      channelRounds: [],
      subagents: [],
      runtime: {},
      capabilities: { instance: [], modelSettingsHidden: false },
      spaceContext: { spaceType: "personal", serverKind: "personal", policyState: "active" },
    });

    let bootstrapVersion = 1;
    const mockApi = {
      getAuthConfig: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return {
          mode: "required" as const,
          serverKind: "personal" as const,
          space: { spaceKind: "personal" as const },
        };
      }),
      getClientBootstrap: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return makeBootstrap(bootstrapVersion === 1 ? "网页雪兔" : "恢复后的雪兔", String(bootstrapVersion));
      }),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getInferenceSettings: vi.fn(async () => ({
        inference: { providerId: "deepseek-api", modelId: "deepseek-chat", reasoning: "medium" },
        providers: [],
        models: [],
        modelProviderId: "deepseek-api",
      })),
      getChannelDetail: vi.fn(async () => {
        if (!serverOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return {
          channelId: "chan-web-snow",
          messages: [
            {
              id: "msg-web-cached-1",
              sequence: "1",
              channelId: "chan-web-snow",
              senderKind: "bot" as const,
              senderBotId: "bot-web-snow",
              senderName: "网页雪兔",
              status: "completed" as const,
              content: "网页端断联刷新后仍可见的本地缓存消息",
              createdAt: "2026-12-23T00:00:00Z",
            },
          ],
        };
      }),
    } as unknown as WorkspaceApi;

    const origFetch = globalThis.fetch;
    globalThis.fetch = vi.fn(async () => {
      if (!serverOnline) {
        return new Response(null, { status: 500 });
      }
      const stream = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(new TextEncoder().encode(": connected\n\n"));
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { "Content-Type": "text/event-stream" },
      });
    }) as unknown as typeof fetch;

    try {
      const renderWebApp = () =>
        render(
          <TooltipProvider>
            <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
              <WorkspaceProvider>
                <AuthGate
                  locale="zh-CN"
                  appearance="light"
                  accent="black"
                  glassDisabled={false}
                  glassBackend="css-fallback"
                  desktopHost={false}
                  onChangeLocale={() => {}}
                  onChangeAppearance={() => {}}
                  onChangeAccent={() => {}}
                  onToggleGlassDisabled={() => {}}
                />
              </WorkspaceProvider>
            </AuthProvider>
          </TooltipProvider>,
        );

      // 1) Online session populates Hosted Web workspace & message cache
      const firstMount = renderWebApp();
      await screen.findByTestId("workspace-viewport");
      await screen.findByText("网页端断联刷新后仍可见的本地缓存消息");
      await openAccountMenu();
      expect(screen.queryByText("切换空间")).toBeNull();
      expect(screen.queryByRole("menuitem", { name: "切换服务器" })).toBeNull();
      firstMount.unmount();

      // 2) Backend returns 500 and page reloads: stays in workspace with cached data + top banner (never SignInFlow)
      serverOnline = false;
      const offlineReload = renderWebApp();
      await screen.findByTestId("workspace-viewport");
      await screen.findByText("与服务器的连接已断开");
      expect(screen.queryByText("连接现有服务")).not.toBeInTheDocument();
      expect(screen.getAllByText("网页雪兔").length).toBeGreaterThan(0);
      expect(screen.getByText("网页端断联刷新后仍可见的本地缓存消息")).toBeInTheDocument();
      expect(storedToken).toBe("hosted-web-personal-token");

      // 3) Backend recovers -> online wakeup syncs latest snapshot and clears disconnect banner
      bootstrapVersion = 2;
      serverOnline = true;
      act(() => {
        window.dispatchEvent(new Event("online"));
      });
      await waitFor(() => {
        expect(screen.queryByText("与服务器的连接已断开")).not.toBeInTheDocument();
        expect(screen.getAllByText("恢复后的雪兔").length).toBeGreaterThan(0);
      });
      offlineReload.unmount();
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  it("keeps Hosted Web enterprise space fail-closed on offline reload and auto-recovers when Hub returns", async () => {
    const origin = window.location.origin;
    let storedToken: string | null = "hosted-web-enterprise-token";
    const bridge = createFakeBridge({
      isDesktop: false,
      isHostedWeb: true,
      readLastProfile: () => ({
        serverUrl: origin,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId: "ent-web-1",
        enterpriseName: "星河企业版",
        mode: "live",
        authMode: "required",
        user: { id: "eu-web-1", username: "zhou" },
      }),
      async readAuthToken() {
        return storedToken;
      },
      async writeAuthToken(_scope, token) {
        storedToken = token;
      },
      async clearAuthToken() {
        storedToken = null;
      },
    });

    let hubOnline = false;
    const bootstrap: ClientBootstrapSnapshot = {
      cursor: "9",
      workspace: { userId: "eu-web-1", username: "zhou", locationEnabled: false },
      bots: [
        {
          id: "ent-web-bot-1",
          name: "星河网页助理",
          status: "idle",
          spaceType: "enterprise",
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          notifyLevel: "all",
          updatedAt: "2026-12-23T00:00:00Z",
        },
      ],
      channels: [
        {
          id: "ent-web-chan-1",
          name: "星河网页助理",
          kind: "direct",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-23T00:00:00Z",
        },
      ],
      latestMessages: [],
      activeRuns: [],
      channelRounds: [],
      subagents: [],
      runtime: {},
      capabilities: { instance: [], modelSettingsHidden: true },
      spaceContext: {
        spaceType: "enterprise",
        serverKind: "enterprise",
        enterpriseId: "ent-web-1",
        enterpriseName: "星河企业版",
        policyState: "active",
      },
    };

    const mockApi = {
      getAuthConfig: vi.fn(async () => {
        if (!hubOnline) {
          throw new BotSeatApiError({
            code: "http_500",
            message: "Request failed (500)",
            status: 500,
          });
        }
        return {
          mode: "required" as const,
          serverKind: "enterprise" as const,
          space: {
            spaceKind: "enterprise" as const,
            enterpriseId: "ent-web-1",
            enterpriseName: "星河企业版",
          },
        };
      }),
      getClientBootstrap: vi.fn(async () => bootstrap),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getChannelDetail: vi.fn(async () => ({ channelId: "ent-web-chan-1", messages: [] })),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
              desktopHost={false}
              onChangeLocale={() => {}}
              onChangeAppearance={() => {}}
              onChangeAccent={() => {}}
              onToggleGlassDisabled={() => {}}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );

    // Must fail closed on Enterprise paused gate (never enter workspace or show "Switch server")
    await screen.findByTestId("enterprise-paused-offline-gate");
    expect(screen.queryByTestId("workspace-viewport")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "切换其他服务器" })).not.toBeInTheDocument();
    expect(storedToken).toBe("hosted-web-enterprise-token");

    // Hub recovers -> online wakeup automatically restores workspace
    hubOnline = true;
    act(() => {
      window.dispatchEvent(new Event("online"));
    });
    await screen.findByTestId("workspace-viewport");
    expect(screen.getAllByText("星河网页助理").length).toBeGreaterThan(0);
  });
});

describe("resolveBotDirectChannelId regression (bot_dm vs agent_dm)", () => {
  const baseBot = {
    id: "01a2a0b0-37b3-718f-8c37-aa61d252198c",
    name: "铁力",
    status: "active",
    spaceType: "personal" as const,
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    notifyLevel: "every_message",
    updatedAt: "2026-12-23T03:00:18Z",
  };

  const makeSnapshot = (bots: ClientBootstrapSnapshot["bots"]): ClientBootstrapSnapshot => ({
    cursor: "108",
    workspace: { userId: "u-1", username: "jackson", locationEnabled: false },
    bots,
    channels: [
      {
        id: "01a2a0b0-37e9-71d0-af18-2e8caad259f8",
        kind: "bot_dm",
        name: "铁力",
        groupMode: "relay",
        notificationsMuted: false,
        hiddenFromSidebar: false,
        updatedAt: "2026-12-23T02:17:12Z",
      },
      {
        id: "01a2a0b0-3861-76f5-b41d-434c16e75f5b",
        kind: "agent_dm",
        name: "Agent DM",
        groupMode: "relay",
        notificationsMuted: false,
        hiddenFromSidebar: false,
        updatedAt: "2026-12-23T02:17:13Z",
      },
    ],
    latestMessages: [
      {
        id: "msg-user-latest",
        sequence: "59",
        channelId: "01a2a0b0-37e9-71d0-af18-2e8caad259f8",
        senderKind: "user",
        senderBotId: null,
        status: "completed",
        content: "我想要大力水手的",
        createdAt: "2026-12-23T03:00:22Z",
      },
      {
        id: "msg-a2a-latest",
        sequence: "39",
        channelId: "01a2a0b0-3861-76f5-b41d-434c16e75f5b",
        senderKind: "agent",
        senderBotId: baseBot.id,
        status: "completed",
        content: "收到，雪兔。",
        createdAt: "2026-12-23T02:17:15Z",
      },
    ],
    activeRuns: [
      {
        id: "run-a2a",
        botId: baseBot.id,
        channelId: "01a2a0b0-3861-76f5-b41d-434c16e75f5b",
        origin: "a2a",
        status: "running",
        backgroundWorkPending: false,
        startedAt: "2026-12-23T02:17:13Z",
        createdAt: "2026-12-23T02:17:13Z",
      },
    ],
    channelRounds: [],
    subagents: [],
    runtime: { status: "ready" },
    capabilities: { instance: [], modelSettingsHidden: false },
    spaceContext: { spaceType: "personal", serverKind: "personal", policyState: "normal" },
  });

  it("uses server-authoritative dmChannelId directly when provided", () => {
    const bot = { ...baseBot, dmChannelId: "01a2a0b0-37e9-71d0-af18-2e8caad259f8" };
    const snap = makeSnapshot([bot]);
    expect(resolveBotDirectChannelId(bot, snap)).toBe("01a2a0b0-37e9-71d0-af18-2e8caad259f8");
  });

  it("never falls back to agent_dm when bot_dm latest message is from the user", () => {
    const snap = makeSnapshot([baseBot]);
    expect(resolveBotDirectChannelId(baseBot, snap)).toBe("01a2a0b0-37e9-71d0-af18-2e8caad259f8");
  });

  it("ignores agent_dm channel.message.created events and strips agent_dm from cached snapshots", () => {
    const snap = makeSnapshot([{ ...baseBot, dmChannelId: "01a2a0b0-37e9-71d0-af18-2e8caad259f8" }]);
    const scope = "test-agent-dm-cache-strip";
    writeCachedWorkspaceSnapshot(scope, snap);
    const hydrated = readCachedWorkspaceSnapshot(scope);
    expect(hydrated?.channels.some((c) => c.kind === "agent_dm")).toBe(false);
    expect(
      hydrated?.latestMessages.some((m) => m.channelId === "01a2a0b0-3861-76f5-b41d-434c16e75f5b"),
    ).toBe(false);

    const afterEvent = applyEventsToSnapshot(hydrated!, [
      {
        sequence: "109",
        topic: "channel.message.created",
        entityId: "01a2a0b0-3861-76f5-b41d-434c16e75f5b",
        payload: {
          channelId: "01a2a0b0-3861-76f5-b41d-434c16e75f5b",
          messageId: "msg-a2a-new",
          kind: "agent_dm",
          content: "should not enter latestMessages",
        },
        createdAt: "2026-12-23T06:00:00Z",
      },
    ]);
    expect(
      afterEvent.latestMessages.some((m) => m.channelId === "01a2a0b0-3861-76f5-b41d-434c16e75f5b"),
    ).toBe(false);
  });
});

describe("Enterprise unassigned employee instance gate", () => {
  it("shows dedicated unassigned-instance prompt after enterprise AD login and enters workspace once provisioned", async () => {
    let instanceAssigned = false;
    let storedToken: string | null = null;
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl: "https://hub.corp.example",
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId: "ent-ad-1",
        enterpriseName: "测试组织",
        mode: "live",
        authMode: "required",
        user: { id: "ad-user-1", username: "zhangsan", displayName: "张三" },
      }),
      writeLastProfile: vi.fn(),
      readAuthToken: vi.fn(async () => storedToken),
      writeAuthToken: vi.fn(async (_scope, tok) => {
        storedToken = tok;
      }),
      clearAuthToken: vi.fn(async () => {
        storedToken = null;
      }),
    });
    storedToken = "enterprise-ad-session-token";
    stubWorkspaceStorageAndStream();

    const bootstrap = {
      cursor: "1",
      workspace: { userId: "ad-user-1", username: "zhangsan" },
      bots: [
        {
          id: "ent-bot-1",
          name: "测试组织助理",
          status: "idle" as const,
          spaceType: "enterprise" as const,
          enterpriseLifecycle: "active" as const,
          ownershipEpoch: 1,
          notifyLevel: "all" as const,
          updatedAt: "2026-12-29T00:00:00Z",
        },
      ],
      channels: [
        {
          id: "ent-chan-1",
          name: "测试组织助理",
          kind: "direct" as const,
          groupMode: "direct" as const,
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: "2026-12-29T00:00:00Z",
        },
      ],
      latestMessages: [],
      activeRuns: [],
      channelRounds: [],
      subagents: [],
      runtime: {},
      capabilities: { instance: [], modelSettingsHidden: true },
      spaceContext: {
        spaceType: "enterprise" as const,
        serverKind: "enterprise" as const,
        enterpriseId: "ent-ad-1",
        enterpriseName: "测试组织",
        policyState: "active" as const,
      },
    };

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId: "ent-ad-1",
          enterpriseName: "测试组织",
        },
      })),
      getClientBootstrap: vi.fn(async () => {
        if (!instanceAssigned) {
          throw new BotSeatApiError({
            code: "employee_instance_unassigned",
            status: 409,
            message:
              "No enterprise employee instance is currently assigned to your account. Stay in the enterprise space and contact your administrator.",
            details: {
              hubErrorCode: "INSTANCE_UNASSIGNED",
              actionHint: "WAIT_FOR_INSTANCE_PROVISIONING",
            },
          });
        }
        return bootstrap;
      }),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      getChannelDetail: vi.fn(async () => ({ channelId: "ent-chan-1", messages: [] })),
      signOut: vi.fn(async () => {}),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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

    // Must render dedicated unassigned-instance prompt, NOT "企业空间连接已中断"
    const gate = await screen.findByTestId("enterprise-instance-unassigned-gate");
    expect(gate).toHaveTextContent("尚未分配企业员工实例");
    expect(gate).toHaveTextContent("当前账号尚未分配企业员工实例");
    expect(gate).toHaveTextContent("点击下方“重新检查”即可进入工作区");
    expect(gate).not.toHaveTextContent("自动进入工作区");
    expect(gate).toHaveTextContent("测试组织");
    expect(gate).toHaveTextContent("张三");
    expect(screen.queryByTestId("enterprise-paused-offline-gate")).not.toBeInTheDocument();
    expect(screen.queryByText("企业空间连接已中断")).not.toBeInTheDocument();
    expect(storedToken).toBe("enterprise-ad-session-token");

    // Once admin provisions an instance, clicking "重新检查" enters workspace cleanly
    instanceAssigned = true;
    fireEvent.click(screen.getByRole("button", { name: "重新检查" }));
    await screen.findByTestId("workspace-viewport", {}, { timeout: 5000 });
    expect(screen.getAllByText("测试组织助理").length).toBeGreaterThan(0);
  });

  it("handles interactive signIn unassigned 409 and rejects post-login 403/401 auth errors", async () => {
    const tokens = new Map<string, string>();
    const writeLastProfile = vi.fn();
    const bridge = createFakeBridge({
      readAuthToken: vi.fn(async (scope) => tokens.get(scope) ?? null),
      writeAuthToken: vi.fn(async (scope, token) => {
        tokens.set(scope, token);
      }),
      clearAuthToken: vi.fn(async (scope) => {
        tokens.delete(scope);
      }),
      writeLastProfile,
    });
    stubWorkspaceStorageAndStream();

    let verifyBehavior: "unassigned" | "blocked" | "revoked" = "blocked";
    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId: "ent-interactive-1",
          enterpriseName: "星河企业",
        },
      })),
      login: vi.fn(async () => ({
        token: "ent-login-token",
        user: { id: "u-ent-1", username: "lisi", displayName: "李四" },
      })),
      getClientBootstrap: vi.fn(async () => {
        if (verifyBehavior === "blocked") {
          throw new BotSeatApiError({
            code: "enterprise_member_blocked",
            status: 403,
            message: "Member account is blocked by enterprise policy",
          });
        }
        if (verifyBehavior === "revoked") {
          throw new BotSeatApiError({
            code: "session_invalid_or_revoked",
            status: 401,
            message: "Enterprise session was revoked",
          });
        }
        throw new BotSeatApiError({
          code: "employee_instance_unassigned",
          status: 409,
          message: "No enterprise employee instance is currently assigned to your account.",
          details: { hubErrorCode: "INSTANCE_UNASSIGNED" },
        });
      }),
      signOut: vi.fn(async () => {}),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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
    fireEvent.change(screen.getByLabelText("服务器地址"), {
      target: { value: "https://hub.xinghe.example" },
    });
    fireEvent.click(screen.getByRole("button", { name: "继续" }));
    await screen.findByLabelText("用户名");

    // 1) Post-login 403 enterprise_member_blocked must clear token and stay on credentials
    fireEvent.change(screen.getByLabelText("用户名"), { target: { value: "lisi" } });
    fireEvent.change(screen.getByLabelText("密码"), { target: { value: "Secret123!" } });
    fireEvent.click(screen.getByRole("button", { name: "登录" }));

    expect(await screen.findByText("Member account is blocked by enterprise policy")).toBeVisible();
    expect(tokens.size).toBe(0);
    expect(screen.queryByTestId("workspace-viewport")).not.toBeInTheDocument();
    expect(screen.queryByTestId("enterprise-instance-unassigned-gate")).not.toBeInTheDocument();

    // 2) Post-login 401 session_invalid_or_revoked must also clear token and reject sign-in
    verifyBehavior = "revoked";
    fireEvent.click(screen.getByRole("button", { name: "登录" }));
    expect(await screen.findByText("Enterprise session was revoked")).toBeVisible();
    expect(tokens.size).toBe(0);
    expect(screen.queryByTestId("workspace-viewport")).not.toBeInTheDocument();

    // 3) Post-login 409 employee_instance_unassigned enters the dedicated unassigned gate
    verifyBehavior = "unassigned";
    fireEvent.click(screen.getByRole("button", { name: "登录" }));
    const gate = await screen.findByTestId("enterprise-instance-unassigned-gate");
    expect(gate).toHaveTextContent("星河企业");
    expect(gate).toHaveTextContent("李四");
    expect(tokens.size).toBe(1);
    expect(writeLastProfile).toHaveBeenCalledWith(
      expect.objectContaining({
        serverUrl: "https://hub.xinghe.example",
        spaceKind: "enterprise",
        enterpriseId: "ent-interactive-1",
      }),
    );
  });

  it("never falls back to saved personal profile on retryRestore or mutates it on signOut after probing unassigned enterprise Hub", async () => {
    const personalProfile = {
      serverUrl: "http://127.0.0.1:8787",
      connectToEnterprise: false,
      spaceKind: "personal" as const,
      mode: "live" as const,
      authMode: "required" as const,
      user: { id: "u-personal", username: "personal-owner", displayName: "个人用户" },
    };
    const enterpriseScope = buildAuthScope({
      spaceKind: "enterprise",
      serverUrl: "https://hub.corp.example",
      enterpriseId: "ent-2",
      userId: "session",
    });
    const tokens = new Map<string, string>([[enterpriseScope, "ent-saved-token"]]);
    const writeLastProfile = vi.fn();
    const bridge = createFakeBridge({
      // Signed-out personal profile so startup lands on welcome while lastProfile remains personal
      readLastProfile: () => personalProfile,
      writeLastProfile,
      readAuthToken: vi.fn(async (scope) => tokens.get(scope) ?? null),
      writeAuthToken: vi.fn(async (scope, token) => {
        tokens.set(scope, token);
      }),
      clearAuthToken: vi.fn(async (scope) => {
        tokens.delete(scope);
      }),
    });
    stubWorkspaceStorageAndStream();

    const probedUrls: string[] = [];
    const personalBootstrap = vi.fn(async () => {
      throw new Error("personal server must not be contacted during enterprise recheck");
    });
    const enterpriseSignOut = vi.fn(async () => {});

    const createHttpApi = (baseUrl: string) => {
      probedUrls.push(baseUrl);
      if (baseUrl.startsWith("http://127.0.0.1:8787")) {
        return {
          getAuthConfig: vi.fn(async () => ({
            mode: "required" as const,
            serverKind: "personal" as const,
            space: { spaceKind: "personal" as const },
          })),
          getClientBootstrap: personalBootstrap,
          signOut: vi.fn(async () => {}),
        } as unknown as WorkspaceApi;
      }
      return {
        getAuthConfig: vi.fn(async () => ({
          mode: "required" as const,
          serverKind: "enterprise_hub" as const,
          space: {
            spaceKind: "enterprise" as const,
            enterpriseId: "ent-2",
            enterpriseName: "企业空间B",
          },
        })),
        getClientBootstrap: vi.fn(async () => {
          throw new BotSeatApiError({
            code: "employee_instance_unassigned",
            status: 409,
            message: "No enterprise employee instance is currently assigned to your account.",
            details: { hubErrorCode: "INSTANCE_UNASSIGNED" },
          });
        }),
        signOut: enterpriseSignOut,
      } as unknown as WorkspaceApi;
    };

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={createHttpApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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
    fireEvent.change(screen.getByLabelText("服务器地址"), {
      target: { value: "https://hub.corp.example" },
    });
    fireEvent.click(screen.getByRole("button", { name: "继续" }));

    const gate = await screen.findByTestId("enterprise-instance-unassigned-gate");
    expect(gate).toHaveTextContent("企业空间B");
    expect(gate).not.toHaveTextContent("个人用户");

    // Clicking "重新检查" must re-probe enterprise Hub and never touch personal server
    probedUrls.length = 0;
    fireEvent.click(screen.getByRole("button", { name: "重新检查" }));
    await waitFor(() => expect(probedUrls.some((u) => u === "https://hub.corp.example")).toBe(true));
    expect(probedUrls.some((u) => u.includes("127.0.0.1:8787"))).toBe(false);
    expect(personalBootstrap).not.toHaveBeenCalled();
    expect(screen.getByTestId("enterprise-instance-unassigned-gate")).toBeInTheDocument();

    // Clicking "退出登录" clears enterprise token and leaves unrelated personal lastProfile untouched
    fireEvent.click(screen.getByRole("button", { name: "退出登录" }));
    await screen.findByLabelText("用户名");
    expect(enterpriseSignOut).toHaveBeenCalledTimes(1);
    expect(tokens.has(enterpriseScope)).toBe(false);
    expect(writeLastProfile).not.toHaveBeenCalled();
  });

  it("clears token and pendingUser on 401 revocation during unassigned recheck and supports unassigned signOut", async () => {
    const enterpriseProfile = {
      serverUrl: "https://hub.corp.example",
      connectToEnterprise: true,
      spaceKind: "enterprise" as const,
      enterpriseId: "ent-revoke-1",
      enterpriseName: "测试企业C",
      mode: "live" as const,
      authMode: "required" as const,
      user: { id: "u-revoke-1", username: "wangwu", displayName: "王五" },
    };
    const enterpriseScope = buildAuthScope({
      spaceKind: "enterprise",
      serverUrl: "https://hub.corp.example",
      enterpriseId: "ent-revoke-1",
      userId: "session",
    });

    // Subcase A: 401 revocation on retryRestore clears stored token and transitions to credentials
    {
      const tokens = new Map<string, string>([[enterpriseScope, "ent-token-a"]]);
      const bridge = createFakeBridge({
        readLastProfile: () => enterpriseProfile,
        writeLastProfile: vi.fn(),
        readAuthToken: vi.fn(async (scope) => tokens.get(scope) ?? null),
        clearAuthToken: vi.fn(async (scope) => {
          tokens.delete(scope);
        }),
      });
      stubWorkspaceStorageAndStream();

      let revoked = false;
      const mockApi = {
        getAuthConfig: vi.fn(async () => ({
          mode: "required" as const,
          serverKind: "enterprise_hub" as const,
          space: {
            spaceKind: "enterprise" as const,
            enterpriseId: "ent-revoke-1",
            enterpriseName: "测试企业C",
          },
        })),
        getClientBootstrap: vi.fn(async () => {
          if (revoked) {
            throw new BotSeatApiError({
              code: "enterprise_session_revoked",
              status: 401,
              message: "Session revoked",
            });
          }
          throw new BotSeatApiError({
            code: "employee_instance_unassigned",
            status: 409,
            message: "No enterprise employee instance is currently assigned to your account.",
            details: { hubErrorCode: "INSTANCE_UNASSIGNED" },
          });
        }),
        signOut: vi.fn(async () => {}),
      } as unknown as WorkspaceApi;

      const { unmount } = render(
        <TooltipProvider>
          <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
            <WorkspaceProvider>
              <AuthGate
                locale="zh-CN"
                appearance="light"
                accent="black"
                glassDisabled={false}
                glassBackend="css-fallback"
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

      expect(await screen.findByTestId("enterprise-instance-unassigned-gate")).toHaveTextContent("王五");
      revoked = true;
      fireEvent.click(screen.getByRole("button", { name: "重新检查" }));
      await screen.findByLabelText("用户名");
      expect(tokens.size).toBe(0);
      unmount();
    }

    // Subcase B: clicking "退出登录" strips user/authMode from matching enterprise lastProfile
    {
      const tokens = new Map<string, string>([[enterpriseScope, "ent-token-b"]]);
      const writeLastProfile = vi.fn();
      const signOutApi = vi.fn(async () => {});
      const bridge = createFakeBridge({
        readLastProfile: () => enterpriseProfile,
        writeLastProfile,
        readAuthToken: vi.fn(async (scope) => tokens.get(scope) ?? null),
        clearAuthToken: vi.fn(async (scope) => {
          tokens.delete(scope);
        }),
      });

      const mockApi = {
        getAuthConfig: vi.fn(async () => ({
          mode: "required" as const,
          serverKind: "enterprise_hub" as const,
          space: {
            spaceKind: "enterprise" as const,
            enterpriseId: "ent-revoke-1",
            enterpriseName: "测试企业C",
          },
        })),
        getClientBootstrap: vi.fn(async () => {
          throw new BotSeatApiError({
            code: "employee_instance_unassigned",
            status: 409,
            message: "No enterprise employee instance is currently assigned to your account.",
            details: { hubErrorCode: "INSTANCE_UNASSIGNED" },
          });
        }),
        signOut: signOutApi,
      } as unknown as WorkspaceApi;

      render(
        <TooltipProvider>
          <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
            <WorkspaceProvider>
              <AuthGate
                locale="zh-CN"
                appearance="light"
                accent="black"
                glassDisabled={false}
                glassBackend="css-fallback"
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

      await screen.findByTestId("enterprise-instance-unassigned-gate");
      fireEvent.click(screen.getByRole("button", { name: "退出登录" }));
      await screen.findByLabelText("用户名");
      expect(signOutApi).toHaveBeenCalledTimes(1);
      expect(tokens.size).toBe(0);
      expect(writeLastProfile).toHaveBeenCalledWith({
        serverUrl: "https://hub.corp.example",
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId: "ent-revoke-1",
        enterpriseName: "测试企业C",
        mode: "live",
      });
    }
  });

  it("parses Hub 409 JSON payloads in EventStreamClient (SSE & poll) while preserving SseUnsupportedError, and transitions WorkspaceProvider while stopping host bridge", async () => {
    const hub409Body = JSON.stringify({
      error: {
        code: "employee_instance_unassigned",
        message: "No enterprise employee instance is currently assigned to your account.",
        details: {
          hubErrorCode: "INSTANCE_UNASSIGNED",
          actionHint: "WAIT_FOR_INSTANCE_PROVISIONING",
        },
      },
    });

    // 1) SSE 409 JSON -> BotSeatApiError recognized by isEmployeeInstanceUnassignedError
    {
      const errors: Error[] = [];
      let client: EventStreamClient | null = null;
      const fakeFetch = vi.fn(async () => new Response(hub409Body, {
        status: 409,
        headers: { "Content-Type": "application/json" },
      }));
      client = new EventStreamClient({
        baseUrl: "https://hub.corp.example",
        initialCursor: "1",
        getToken: () => "tok-sse-409",
        fetchImpl: fakeFetch as unknown as typeof fetch,
        initialBackoffMs: 10,
        maxBackoffMs: 20,
        callbacks: {
          onEvents: () => {},
          onSnapshotRequired: async () => "1",
          onConnectionError: (err) => {
            errors.push(err);
            client?.stop();
          },
        },
      });
      client.start();
      await waitFor(() => expect(errors.length).toBe(1));
      expect(errors[0]).toBeInstanceOf(BotSeatApiError);
      expect((errors[0] as BotSeatApiError).status).toBe(409);
      expect((errors[0] as BotSeatApiError).code).toBe("employee_instance_unassigned");
      expect(isEmployeeInstanceUnassignedError(errors[0])).toBe(true);
    }

    // 2) SSE 501 (SseUnsupportedError preserved -> falls back to poll) followed by poll 409 JSON
    {
      const errors: Error[] = [];
      const urls: string[] = [];
      let client: EventStreamClient | null = null;
      const fakeFetch = vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        urls.push(url);
        if (url.includes("/api/v0/events?")) {
          return new Response(JSON.stringify({ error: { code: "not_implemented", message: "no sse" } }), {
            status: 501,
            headers: { "Content-Type": "application/json" },
          });
        }
        return new Response(hub409Body, {
          status: 409,
          headers: { "Content-Type": "application/json" },
        });
      });
      client = new EventStreamClient({
        baseUrl: "https://hub.corp.example",
        initialCursor: "1",
        getToken: () => "tok-poll-409",
        fetchImpl: fakeFetch as unknown as typeof fetch,
        initialBackoffMs: 5,
        maxBackoffMs: 10,
        callbacks: {
          onEvents: () => {},
          onSnapshotRequired: async () => "1",
          onConnectionError: (err) => {
            errors.push(err);
            if (isEmployeeInstanceUnassignedError(err)) {
              client?.stop();
            }
          },
        },
      });
      client.start();
      await waitFor(() => expect(errors.some((e) => isEmployeeInstanceUnassignedError(e))).toBe(true));
      expect(urls.filter((u) => u.includes("/api/v0/events?")).length).toBe(2);
      expect(urls.some((u) => u.includes("/api/v0/events/poll"))).toBe(true);
      const pollErr = errors.find((e) => isEmployeeInstanceUnassignedError(e)) as BotSeatApiError;
      expect(pollErr).toBeInstanceOf(BotSeatApiError);
      expect(pollErr.status).toBe(409);
      expect(pollErr.code).toBe("employee_instance_unassigned");
    }

    // 3) Live WorkspaceProvider receiving SSE 409 transitions to unassigned gate and stops host bridge
    {
      const stopHostBridge = vi.fn(async () => {});
      const configureHostBridge = vi.fn(async () => null);
      const storage = new Map<string, string>();
      vi.stubGlobal("localStorage", {
        getItem: (key: string) => storage.get(key) ?? null,
        setItem: (key: string, value: string) => storage.set(key, value),
        removeItem: (key: string) => storage.delete(key),
      });
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => new Response(hub409Body, {
          status: 409,
          headers: { "Content-Type": "application/json" },
        })),
      );
      onTestFinished(() => {
        vi.unstubAllGlobals();
      });

      const bridge = createFakeBridge({
        readLastProfile: () => ({
          serverUrl: "https://hub.corp.example",
          connectToEnterprise: true,
          spaceKind: "enterprise",
          enterpriseId: "ent-live-409",
          enterpriseName: "实时撤销企业",
          mode: "live",
          authMode: "required",
          user: { id: "u-live-1", username: "zhaoliu", displayName: "赵六" },
        }),
        writeLastProfile: vi.fn(),
        readAuthToken: vi.fn(async () => "live-ent-token"),
        stopHostBridge,
        configureHostBridge,
      });

      const bootstrap = {
        cursor: "1",
        workspace: { userId: "u-live-1", username: "zhaoliu" },
        bots: [
          {
            id: "ent-bot-live",
            name: "企业助理",
            status: "idle" as const,
            spaceType: "enterprise" as const,
            enterpriseLifecycle: "active" as const,
            ownershipEpoch: 1,
            notifyLevel: "all" as const,
            updatedAt: "2026-12-29T00:00:00Z",
          },
        ],
        channels: [
          {
            id: "ent-chan-live",
            name: "企业助理",
            kind: "direct" as const,
            groupMode: "direct" as const,
            notificationsMuted: false,
            hiddenFromSidebar: false,
            updatedAt: "2026-12-29T00:00:00Z",
          },
        ],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: true },
        spaceContext: {
          spaceType: "enterprise" as const,
          serverKind: "enterprise" as const,
          enterpriseId: "ent-live-409",
          enterpriseName: "实时撤销企业",
          policyState: "active" as const,
        },
      };

      const mockApi = {
        getAuthConfig: vi.fn(async () => ({
          mode: "required" as const,
          serverKind: "enterprise_hub" as const,
          space: {
            spaceKind: "enterprise" as const,
            enterpriseId: "ent-live-409",
            enterpriseName: "实时撤销企业",
          },
        })),
        getClientBootstrap: vi.fn(async () => bootstrap),
        getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
        listOutcomes: vi.fn(async () => []),
        getSettingsWorkspace: vi.fn(async () => null),
        getChannelDetail: vi.fn(async () => ({ channelId: "ent-chan-live", messages: [] })),
        signOut: vi.fn(async () => {}),
      } as unknown as WorkspaceApi;

      render(
        <TooltipProvider>
          <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
            <WorkspaceProvider>
              <AuthGate
                locale="zh-CN"
                appearance="light"
                accent="black"
                glassDisabled={false}
                glassBackend="css-fallback"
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

      const gate = await screen.findByTestId("enterprise-instance-unassigned-gate", {}, { timeout: 5000 });
      expect(gate).toHaveTextContent("实时撤销企业");
      expect(stopHostBridge).toHaveBeenCalledTimes(1);
    }
  });

  it("re-enters onboarding when an enterprise user is assigned a brand-new employee instanceId", async () => {
    stubWorkspaceStorageAndStream();
    const serverUrl = "http://10.255.0.83:5179";
    const enterpriseId = "ent-reprovision";
    const userId = "mem-jackson";
    const sessionScope = buildAuthScope({
      spaceKind: "enterprise",
      serverUrl,
      enterpriseId,
      userId: "session",
    });
    const userAuthScope = buildAuthScope({
      spaceKind: "enterprise",
      serverUrl,
      enterpriseId,
      userId,
    });
    // Simulate a user who already completed onboarding on an old employee instance (and legacy key).
    localStorage.setItem(`botseat:onboarding-done:${userAuthScope}`, "1");
    localStorage.setItem(`botseat:onboarding-done:${userAuthScope}:instance:inst-old-1`, "1");

    const keyring = new Map<string, string>([[sessionScope, "ent-live-token"]]);
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        serverUrl,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId,
        enterpriseName: "测试组织",
        mode: "live",
        authMode: "required",
        user: { id: userId, username: "jackson" },
      }),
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

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
        },
      })),
      getClientBootstrap: vi.fn(async () => ({
        cursor: "1",
        workspace: { userId, username: "jackson", locationEnabled: false },
        bots: [],
        channels: [],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: true },
        spaceContext: {
          spaceType: "enterprise" as const,
          serverKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
          instanceId: "inst-new-2",
          policyState: "active" as const,
        },
      })),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      signOut: vi.fn(async () => {}),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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

    await screen.findByTestId("onboarding-flow", {}, { timeout: 5000 });
    expect(screen.getByText("创建第一个机器人")).toBeInTheDocument();
  });

  it("displays live enterprise instance provisioning progress and auto-enters workspace once READY", async () => {
    const enterpriseId = "ent-live-prov-1";
    const userId = "u-prov-1";
    const serverUrl = "https://hub.example.test";
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        mode: "live",
        serverUrl,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId,
        enterpriseName: "测试组织",
        authMode: "required",
        user: { id: userId, username: "jackson", displayName: "Jackson Zhang" },
      }),
      readAuthToken: vi.fn(async () => "prov-ent-token"),
    });

    let ready = false;
    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
        },
      })),
      getEnterpriseInstanceProvisionStatus: vi.fn(async () => {
        if (!ready) {
          return {
            state: "PROVISIONING",
            bound: false,
            canAutoProvision: true,
            task: {
              taskId: "tsk-prov-live-1",
              status: "RUNNING",
              title: "自动创建工作实例 · Jackson Zhang",
              targetLabel: "研发 / 研发",
              stage: "provisioning",
              progressPercent: 50,
              progressSummary: "正在实例目录「研发」对应的计算节点下发容器并等待就绪…",
              logs: [
                {
                  at: "2026-12-31T01:30:00Z",
                  level: "info",
                  stage: "prepare",
                  message: "已准备独立数据库与共享 SMB 存储卷",
                },
                {
                  at: "2026-12-31T01:30:05Z",
                  level: "info",
                  stage: "provisioning",
                  message: "正在 K3s 集群启动 Worker 与云电脑 Pod",
                },
              ],
            },
          };
        }
        return {
          state: "READY",
          bound: true,
          canAutoProvision: false,
          task: null,
        };
      }),
      getClientBootstrap: vi.fn(async () => ({
        cursor: "1",
        workspace: { userId, username: "jackson", locationEnabled: false },
        bots: [],
        channels: [],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: true },
        spaceContext: {
          spaceType: "enterprise" as const,
          serverKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
          instanceId: "inst-prov-ready-1",
          policyState: "active" as const,
        },
      })),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      signOut: vi.fn(async () => {}),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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

    const gate = await screen.findByTestId("enterprise-instance-provisioning-gate");
    expect(gate).toHaveTextContent("正在为您创建企业工作实例");
    expect(gate).toHaveTextContent("50%");
    expect(gate).toHaveTextContent("正在 K3s 集群启动 Worker 与云电脑 Pod");

    // Flip Hub status to READY and click refresh (or let polling pick it up)
    ready = true;
    fireEvent.click(screen.getByRole("button", { name: "刷新进度" }));

    await screen.findByTestId("onboarding-flow", {}, { timeout: 5000 });
    expect(screen.getByText("创建第一个机器人")).toBeInTheDocument();
  });

  it("renders a simplified starting/restoring screen when waking a hibernated enterprise instance", async () => {
    const enterpriseId = "ent-live-wake-1";
    const userId = "u-wake-1";
    const serverUrl = "https://hub.corp.example";
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        mode: "live",
        serverUrl,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId,
        enterpriseName: "测试组织",
        authMode: "required",
        user: { id: userId, username: "jackson", displayName: "Jackson Zhang" },
      }),
      readAuthToken: vi.fn(async () => "ent-session-wake"),
    });

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
        },
      })),
      getAuthSession: vi.fn(async () => ({
        user: {
          id: userId,
          username: "jackson",
          displayName: "Jackson Zhang",
          role: "member",
        },
      })),
      getEnterpriseInstanceProvisionStatus: vi.fn(async () => ({
        state: "PROVISIONING",
        bound: false,
        canAutoProvision: true,
        task: {
          taskId: "task-wake-1",
          taskType: "INSTANCE_WAKE",
          status: "RUNNING",
          title: "恢复工作实例 · Jackson Zhang",
          targetLabel: "Jackson Zhang",
          stage: "WAKING",
          progressPercent: 15,
          progressSummary: "正在启动和恢复实例…",
          logs: [
            {
              at: "2027-01-01T10:00:00Z",
              level: "info",
              stage: "WAKING",
              message: "成员「Jackson Zhang」登录触发自动启动并恢复工作实例",
            },
          ],
        },
      })),
      getClientBootstrap: vi.fn(async () => ({
        cursor: "1",
        workspace: { userId, username: "jackson", locationEnabled: false },
        bots: [],
        channels: [],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: true },
        spaceContext: {
          spaceType: "enterprise" as const,
          serverKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
          instanceId: "inst-wake-ready-1",
          policyState: "active" as const,
        },
      })),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      signOut: vi.fn(async () => {}),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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

    const gate = await screen.findByTestId("enterprise-instance-provisioning-gate");
    expect(gate).toHaveTextContent("正在启动和恢复实例");
    expect(gate).not.toHaveTextContent("正在为您创建企业工作实例");
    expect(gate).not.toHaveTextContent("实时创建动态");
    expect(gate).not.toHaveTextContent("当前进展");
  });

  it("auto-polls READY after waking a hibernated instance and enters workspace without manual refresh", async () => {
    const enterpriseId = "ent-live-wake-poll";
    const userId = "u-wake-poll";
    const serverUrl = "https://hub.corp.example";
    let ready = false;
    const bridge = createFakeBridge({
      readLastProfile: () => ({
        mode: "live",
        serverUrl,
        connectToEnterprise: true,
        spaceKind: "enterprise",
        enterpriseId,
        enterpriseName: "测试组织",
        authMode: "required",
        user: { id: userId, username: "jackson", displayName: "Jackson Zhang" },
      }),
      readAuthToken: vi.fn(async () => "ent-session-wake-poll"),
    });

    const mockApi = {
      getAuthConfig: vi.fn(async () => ({
        mode: "required" as const,
        serverKind: "enterprise_hub" as const,
        space: {
          spaceKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
        },
      })),
      getAuthSession: vi.fn(async () => {
        // Yield across a macrotask tick so any premature effect cleanup would flip `cancelled = true`
        await new Promise((resolve) => setTimeout(resolve, 25));
        return {
          user: {
            id: userId,
            username: "jackson",
            displayName: "Jackson Zhang",
            role: "member",
          },
        };
      }),
      getEnterpriseInstanceProvisionStatus: vi.fn(async () =>
        ready
          ? {
              state: "READY",
              bound: true,
              canAutoProvision: false,
              task: null,
            }
          : {
              state: "PROVISIONING",
              bound: false,
              canAutoProvision: true,
              task: {
                taskId: "task-wake-poll",
                taskType: "INSTANCE_WAKE",
                status: "RUNNING",
                title: "恢复工作实例 · Jackson Zhang",
                targetLabel: "Jackson Zhang",
                stage: "WAKING",
                progressPercent: 15,
                progressSummary: "正在启动和恢复实例…",
                logs: [],
              },
            },
      ),
      getClientBootstrap: vi.fn(async () => ({
        cursor: "1",
        workspace: { userId, username: "jackson", locationEnabled: false },
        bots: [],
        channels: [],
        latestMessages: [],
        activeRuns: [],
        channelRounds: [],
        subagents: [],
        runtime: {},
        capabilities: { instance: [], modelSettingsHidden: true },
        spaceContext: {
          spaceType: "enterprise" as const,
          serverKind: "enterprise" as const,
          enterpriseId,
          enterpriseName: "测试组织",
          instanceId: "inst-wake-ready-1",
          policyState: "active" as const,
        },
      })),
      getActivityPanel: vi.fn(async () => ({ runningCount: 0, needsMeCount: 0, items: [] })),
      listOutcomes: vi.fn(async () => []),
      getSettingsWorkspace: vi.fn(async () => null),
      signOut: vi.fn(async () => {}),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <AuthProvider bridge={bridge} createHttpApi={() => mockApi}>
          <WorkspaceProvider>
            <AuthGate
              locale="zh-CN"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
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

    const gate = await screen.findByTestId("enterprise-instance-provisioning-gate");
    expect(gate).toHaveTextContent("正在启动和恢复实例");

    // Flip Hub status to READY WITHOUT clicking "刷新进度": the 1.5s auto-poller MUST transition cleanly
    ready = true;
    await screen.findByTestId("onboarding-flow", {}, { timeout: 6000 });
    expect(screen.getByText("创建第一个机器人")).toBeInTheDocument();
  });
});
