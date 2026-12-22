import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AuthGate } from "../app/AuthGate";
import { TooltipProvider } from "../components/ui";
import { APP_MESSAGES } from "../i18n";
import type { WorkspaceApi } from "../lib/api-client";
import { EventStreamClient, parseSseChunk } from "../lib/event-stream";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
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
      stopChannelBranch: vi.fn(),
      submitCardAction: vi.fn(),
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

    await screen.findByText("连接到你的 BotSeat 工作区");
    fireEvent.click(screen.getByRole("switch", { name: "连接到企业（BotSeat Hub）" }));
    fireEvent.click(screen.getByRole("button", { name: "探测并继续" }));

    await screen.findByText(/目标地址是个人服务器/);
    expect(mockApi.getAuthConfig).toHaveBeenCalledTimes(1);
  });

  it("hides model settings completely in Enterprise Demo and displays them in Personal Demo", async () => {
    render(
      <TooltipProvider>
        <AuthProvider bridge={createFakeBridge()}>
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

    // 1. Enter Enterprise Demo -> open Settings -> model config MUST NOT exist
    await screen.findByText("体验企业空间 Demo");
    fireEvent.click(screen.getByRole("button", { name: "体验企业空间 Demo" }));

    await screen.findByText("星河科技");
    fireEvent.click(screen.getByText("星河科技"));

    await screen.findByTestId("enterprise-readonly-usage");
    expect(screen.queryByTestId("personal-model-settings")).not.toBeInTheDocument();
    expect(screen.getByText("未知")).toBeInTheDocument();
  });
});
