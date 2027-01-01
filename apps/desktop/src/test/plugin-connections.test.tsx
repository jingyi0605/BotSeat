import { act, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { AuthBlock } from "../features/plugins/AuthBlock";
import { ConnectionPanel } from "../features/plugins/ConnectionPanel";
import { DeviceLinkBlock } from "../features/plugins/DeviceLinkBlock";
import { NotificationBlock } from "../features/plugins/NotificationBlock";
import { SetupForm } from "../features/plugins/SetupForm";
import { useConnections } from "../features/plugins/useConnections";
import { PluginsView } from "../features/workspace/PluginsView";
import {
  HttpWorkspaceApi,
  normalizePluginConnection,
  normalizePluginConnectionConfiguration,
  normalizePluginConnectionStatus,
  normalizePluginDeviceLink,
  normalizePluginManagement,
  normalizePluginNotificationSubscription,
} from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { HostBridge, PluginOAuthCallbackEvent } from "../lib/host-bridge";
import type { PluginConnection, PluginItem } from "../lib/types";

describe("Spec 010.1 Task 1.2 — Plugin Connection API & Normalization", () => {
  it("normalizes snake_case and camelCase connection payloads with missing-field fallbacks", () => {
    const conn = normalizePluginConnection({
      id: "conn-1",
      plugin_key: "bark-notify",
      account_label: "My iPhone",
      status: "unknown_future_state",
      last_error: "timeout",
      config: { values: { BARK_SERVER_URL: "https://api.day.app/push" } },
      secrets: { BARK_DEVICE_KEY: { configured: true } },
      device_link_state: {
        sessionId: "dl-1",
        qrCodeDataUrl: "data:image/png;base64,iVBORw0KGgo=",
        sessionExpiresAt: "2026-12-23T05:00:00Z",
        challengeGeneration: 2,
      },
    });
    expect(conn.id).toBe("conn-1");
    expect(conn.pluginKey).toBe("bark-notify");
    expect(conn.accountLabel).toBe("My iPhone");
    expect(conn.status).toBe("disconnected");
    expect(conn.lastError).toBe("timeout");
    expect(conn.values).toEqual({ BARK_SERVER_URL: "https://api.day.app/push" });
    expect(conn.secretsConfigured).toEqual({ BARK_DEVICE_KEY: true });
    expect(conn.deviceLink).toEqual({
      status: undefined,
      sessionId: "dl-1",
      challengeGeneration: 2,
      qrCodeDataUrl: "data:image/png;base64,iVBORw0KGgo=",
      pairingUrl: null,
      expiresAt: "2026-12-23T05:00:00Z",
      instructions: null,
    });

    const emptyConn = normalizePluginConnection(null, "fallback-id");
    expect(emptyConn.id).toBe("fallback-id");
    expect(emptyConn.status).toBe("disconnected");
    expect(emptyConn.values).toEqual({});
    expect(emptyConn.secretsConfigured).toEqual({});
    expect(emptyConn.deviceLink).toBeNull();

    const dl = normalizePluginDeviceLink({
      sessionId: "dl-2",
      qrCodeDataUrl: "javascript:alert(1)",
      pairingUrl: "javascript:alert(1)",
    });
    expect(dl?.qrCodeDataUrl).toBeNull();
    expect(dl?.pairingUrl).toBeNull();

    const cfg = normalizePluginConnectionConfiguration(
      {
        connectionId: "conn-1",
        pluginKey: "github",
        status: "ready",
        values: { ORG: "botseat" },
        secrets: { GITHUB_TOKEN: { configured: true }, SECRET_PLAIN: "should_not_echo" },
      },
      "conn-1",
    );
    expect(cfg.secretsConfigured).toEqual({ GITHUB_TOKEN: true });
    expect(JSON.stringify(cfg)).not.toContain("should_not_echo");

    const mgmt = normalizePluginManagement({
      installations: [
        {
          id: "inst-1",
          plugin_key: "github",
          version: "1.0.0",
          manifest: {
            key: "github",
            version: "1.0.0",
            connections: [
              {
                id: "github",
                transport: "http",
                auth: "token",
                setup: {
                  fields: [{ name: "GITHUB_TOKEN", label: "PAT", required: true, secret: true }],
                },
              },
            ],
          },
        },
      ],
      connections: [{ id: "c-1", plugin_key: "github", account_label: "Main", status: "ready" }],
    });
    expect(mgmt.installations).toHaveLength(1);
    expect(mgmt.installations[0].manifest.connectors[0].setupFields[0].secret).toBe(true);
    expect(mgmt.connections[0].status).toBe("ready");

    const statusItem = normalizePluginConnectionStatus({
      id: "c-1",
      pluginKey: "wechat",
      accountLabel: "WX",
      status: "needs_auth",
      lastError: null,
      deviceLinkState: { sessionId: "s-1" },
    });
    expect(statusItem.deviceLink?.sessionId).toBe("s-1");

    const defaultSub = normalizePluginNotificationSubscription(undefined);
    expect(defaultSub.enabled).toBe(false);
    expect(defaultSub.categories).toEqual(["action", "result"]);
    expect(defaultSub.messageLevel).toBe("final_only");
  });

  it("chunks batch status queries at 50 IDs in HttpWorkspaceApi", async () => {
    const fetchMock = vi.fn().mockImplementation((url: string) =>
      Promise.resolve(
        new Response(
          JSON.stringify({
            connections: url
              .split("id=")[1]
              .split("%2C")
              .map((id) => ({ id, pluginKey: "github", accountLabel: id, status: "ready" })),
          }),
          { status: 200, headers: { "Content-Type": "application/json" } },
        ),
      ),
    );
    const api = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => null,
      fetchImpl: fetchMock as unknown as typeof fetch,
    });
    const ids = Array.from({ length: 55 }, (_, i) => `conn-${i + 1}`);
    const statuses = await api.getPluginConnectionStatuses(ids);
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(statuses).toHaveLength(55);
  });

  it("supports end-to-end connection lifecycle, secrets keep/replace/clear, and notifications in DemoWorkspaceApi", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("bark-notify", true);
    const mgmt = await api.getPluginManagement();
    const conn = mgmt.connections.find((c) => c.pluginKey === "bark-notify");
    expect(conn).toBeDefined();

    const saved = await api.savePluginConnectionConfiguration(conn!.id, {
      values: { BARK_SERVER_URL: "https://api.day.app/push" },
      secrets: { BARK_DEVICE_KEY: { mode: "replace", value: "super-secret-bark-key" } },
    });
    expect(saved.secretsConfigured.BARK_DEVICE_KEY).toBe(true);
    expect(JSON.stringify(saved)).not.toContain("super-secret-bark-key");

    const kept = await api.savePluginConnectionConfiguration(conn!.id, {
      values: { BARK_SERVER_URL: "https://bark.example.com/push" },
      secrets: { BARK_DEVICE_KEY: { mode: "keep" } },
    });
    expect(kept.secretsConfigured.BARK_DEVICE_KEY).toBe(true);

    const connected = await api.connectPluginConnection(conn!.id);
    expect(connected.status).toBe("ready");
    const notifResult = await api.testPluginNotification(conn!.id);
    expect(notifResult.sent).toBe(true);

    const cleared = await api.savePluginConnectionConfiguration(conn!.id, {
      values: { BARK_SERVER_URL: "https://bark.example.com/push" },
      secrets: { BARK_DEVICE_KEY: { mode: "clear" } },
    });
    expect(cleared.secretsConfigured.BARK_DEVICE_KEY).toBeUndefined();
  });
});

describe("Spec 010.1 Stage 2 — useConnections, SetupForm & LifecycleBar", () => {
  it("merges batch status polling into one 2-second timer and stops when leaving needs_auth or unmounting", async () => {
    vi.useFakeTimers();
    try {
      const api = new DemoWorkspaceApi("personal");
      await api.togglePluginInstall("notion", true);
      const mgmt = await api.getPluginManagement();
      const firstConn = mgmt.connections.find((c) => c.pluginKey === "notion")!;
      const secondConn = await api.createPluginConnectionAccount(firstConn.id, "Work Notion");
      await api.startPluginOAuth(firstConn.id, {
        authorizationEndpoint: "https://api.notion.com/v1/oauth/authorize",
        clientId: "cid-1",
        redirectUri: "http://127.0.0.1/cb",
      });

      const statusSpy = vi.spyOn(api, "getPluginConnectionStatuses");

      const { result, unmount } = renderHook(() =>
        useConnections({ api, pluginKey: "notion", active: true }),
      );

      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(result.current.connections).toHaveLength(2);
      expect(vi.getTimerCount()).toBe(1);
      expect(statusSpy).toHaveBeenCalledTimes(0);

      // Advance 2 seconds -> single merged call containing both connection IDs
      const firstRef = result.current.connections[0];
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
      expect(statusSpy).toHaveBeenCalledTimes(1);
      expect(statusSpy.mock.calls[0][0]).toEqual([firstConn.id, secondConn.id]);
      // Unchanged status preserves object reference (P0-5)
      expect(result.current.connections[0]).toBe(firstRef);

      // Transition connection to ready -> polling must stop
      await api.completePluginOAuthCallback(firstConn.id, { state: "s", code: "c" });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
      expect(statusSpy).toHaveBeenCalledTimes(2);
      expect(result.current.connections.every((c) => c.status !== "needs_auth")).toBe(true);
      expect(vi.getTimerCount()).toBe(0);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(6000);
      });
      expect(statusSpy).toHaveBeenCalledTimes(2);
      unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("serializes concurrent operations on the same connection in FIFO order", async () => {
    const api = new DemoWorkspaceApi("personal");
    const { result } = renderHook(() =>
      useConnections({ api, pluginKey: "github", active: true }),
    );
    await waitFor(() => expect(result.current.loading).toBe(false));

    const order: string[] = [];
    let resolveFirst!: () => void;
    const firstGate = new Promise<void>((r) => {
      resolveFirst = r;
    });

    let p1!: Promise<void>;
    let p2!: Promise<void>;
    act(() => {
      p1 = result.current.run("conn-github-1", async () => {
        order.push("start-1");
        await firstGate;
        order.push("end-1");
      });
      p2 = result.current.run("conn-github-1", async () => {
        order.push("start-2");
        order.push("end-2");
      });
    });

    await waitFor(() => expect(order).toEqual(["start-1"]));
    await act(async () => {
      resolveFirst();
      await Promise.all([p1, p2]);
    });
    expect(order).toEqual(["start-1", "end-1", "start-2", "end-2"]);
  });

  it("validates required & format rules and submits secret keep/replace/clear without echoing plaintext", async () => {
    const onSave = vi.fn().mockResolvedValue(undefined);
    const fields = [
      {
        name: "SERVER_URL",
        label: "Server URL",
        required: true,
        secret: false,
        default: "https://default.example.com",
        format: "url",
      },
      {
        name: "OWNER_EMAIL",
        label: "Owner Email",
        required: false,
        secret: false,
        format: "email",
      },
      {
        name: "API_TOKEN",
        label: "API Token",
        required: true,
        secret: true,
      },
    ];

    const { rerender } = render(
      <SetupForm
        connectionId="c-1"
        fields={fields}
        values={{}}
        secretsConfigured={{ API_TOKEN: true }}
        locale="zh-CN"
        onSave={onSave}
      />,
    );

    const urlInput = screen.getByLabelText(/Server URL/) as HTMLInputElement;
    const emailInput = screen.getByLabelText(/Owner Email/) as HTMLInputElement;
    const tokenInput = screen.getByLabelText(/API Token/) as HTMLInputElement;
    expect(urlInput.value).toBe("https://default.example.com");
    expect(tokenInput.type).toBe("password");
    expect(tokenInput.value).toBe("");
    expect(screen.getByText("已配置")).toBeInTheDocument();

    fireEvent.change(urlInput, { target: { value: "not-a-url" } });
    fireEvent.change(emailInput, { target: { value: "bad-email" } });
    fireEvent.click(screen.getByRole("button", { name: "保存配置" }));
    expect(onSave).not.toHaveBeenCalled();
    expect(screen.getAllByRole("alert")).toHaveLength(2);

    fireEvent.change(urlInput, { target: { value: "https://api.example.com" } });
    fireEvent.change(emailInput, { target: { value: "ops@example.com" } });
    fireEvent.click(screen.getByRole("button", { name: "保存配置" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(1));
    expect(onSave).toHaveBeenLastCalledWith({
      values: { SERVER_URL: "https://api.example.com", OWNER_EMAIL: "ops@example.com" },
      secrets: { API_TOKEN: { mode: "keep" } },
    });

    fireEvent.change(tokenInput, { target: { value: "tok_live_secret_999" } });
    fireEvent.click(screen.getByRole("button", { name: "保存配置" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(2));
    expect(onSave).toHaveBeenLastCalledWith({
      values: { SERVER_URL: "https://api.example.com", OWNER_EMAIL: "ops@example.com" },
      secrets: { API_TOKEN: { mode: "replace", value: "tok_live_secret_999" } },
    });
    expect(tokenInput.value).toBe("");

    rerender(
      <SetupForm
        connectionId="c-1"
        fields={[{ name: "OPT_SECRET", label: "Optional Secret", required: false, secret: true }]}
        values={{}}
        secretsConfigured={{ OPT_SECRET: true }}
        locale="zh-CN"
        onSave={onSave}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "清除" }));
    fireEvent.click(screen.getByRole("button", { name: "保存配置" }));
    await waitFor(() => expect(onSave).toHaveBeenCalledTimes(3));
    expect(onSave).toHaveBeenLastCalledWith({
      values: {},
      secrets: { OPT_SECRET: { mode: "clear" } },
    });

    const failingSave = vi.fn().mockRejectedValue(new Error("rejected bad_secret_xyz"));
    rerender(
      <SetupForm
        connectionId="c-2"
        fields={[
          { name: "HOST", label: "Host", required: true, secret: false },
          { name: "KEY", label: "Key", required: true, secret: true },
        ]}
        values={{}}
        secretsConfigured={{}}
        locale="zh-CN"
        onSave={failingSave}
      />,
    );
    fireEvent.change(screen.getByLabelText(/Host/), { target: { value: "https://keep.me" } });
    fireEvent.change(screen.getByLabelText(/Key/), { target: { value: "bad_secret_xyz" } });
    fireEvent.click(screen.getByRole("button", { name: "保存配置" }));
    await screen.findByText(/\[REDACTED\]/);
    expect((screen.getByLabelText(/Host/) as HTMLInputElement).value).toBe("https://keep.me");
    expect(screen.queryByText(/bad_secret_xyz/)).not.toBeInTheDocument();

    // P1: TELEGRAM_PROXY_URL without url format restriction accepts socks5:// proxies
    const tgSave = vi.fn().mockResolvedValue(undefined);
    rerender(
      <SetupForm
        connectionId="c-tg"
        fields={[
          { name: "TELEGRAM_CHAT_ID", label: "Chat ID", required: true, secret: false },
          {
            name: "TELEGRAM_PROXY_URL",
            label: "Optional Proxy URL",
            required: false,
            secret: false,
            format: null,
          },
        ]}
        values={{}}
        secretsConfigured={{}}
        locale="zh-CN"
        onSave={tgSave}
      />,
    );
    fireEvent.change(screen.getByLabelText(/Chat ID/), { target: { value: "123456" } });
    fireEvent.change(screen.getByLabelText(/Optional Proxy URL/), {
      target: { value: "socks5://127.0.0.1:1080" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存配置" }));
    await waitFor(() => expect(tgSave).toHaveBeenCalledTimes(1));
    expect(tgSave).toHaveBeenLastCalledWith({
      values: { TELEGRAM_CHAT_ID: "123456", TELEGRAM_PROXY_URL: "socks5://127.0.0.1:1080" },
      secrets: {},
    });
  });

  it("keeps saved notice visible and removes configured badge when clearing sole secret inside ConnectionPanel (P0-3 & P0-4)", async () => {
    const api = new DemoWorkspaceApi("personal");
    const baseMgmt = await api.getPluginManagement();
    // Override manifest for github so GITHUB_TOKEN is optional, allowing clearing the sole secret
    vi.spyOn(api, "getPluginManagement").mockResolvedValue({
      ...baseMgmt,
      installations: baseMgmt.installations.map((inst) =>
        inst.pluginKey === "github"
          ? {
              ...inst,
              manifest: {
                ...inst.manifest,
                connectors: [
                  {
                    ...inst.manifest.connectors[0],
                    setupFields: [
                      { name: "GITHUB_ORG", label: "Organization", required: false, secret: false },
                      { name: "GITHUB_TOKEN", label: "Fine-Grained PAT", required: false, secret: true },
                    ],
                  },
                ],
              },
            }
          : inst,
      ),
    });

    const githubPlugin: PluginItem = {
      id: "github",
      name: "GitHub Issues & PR",
      source: "marketplace",
      description: "GitHub",
      installed: true,
      connected: true,
      authKind: "api_key",
      version: "1.9.2",
      connectionStatus: "ready",
    };

    render(<ConnectionPanel api={api} plugin={githubPlugin} locale="zh-CN" />);
    // Level 1 shows only the concise instance record row (no inline SetupForm)
    await screen.findByTestId("plugin-connection-row-conn-github-1");
    expect(screen.queryByRole("button", { name: "保存配置" })).toBeNull();

    // Click into Level 2 detail page
    fireEvent.click(screen.getByTestId("plugin-connection-open-conn-github-1"));
    const card = await screen.findByTestId("plugin-connection-card-conn-github-1");
    expect(within(card).getByText("已配置")).toBeInTheDocument();

    // Clear sole secret + save -> floating toast shows saved notice AND "已配置" badge disappears!
    fireEvent.change(within(card).getByLabelText(/Organization/), { target: { value: "botseat" } });
    fireEvent.click(within(card).getByRole("button", { name: "清除" }));
    fireEvent.click(within(card).getByRole("button", { name: "保存配置" }));

    const savedToast = await screen.findByTestId("plugin-toast");
    expect(within(savedToast).getByText("配置已保存")).toBeInTheDocument();
    expect(within(card).queryByText("配置已保存")).not.toBeInTheDocument();
    await waitFor(() => expect(within(card).queryByText("已配置")).toBeNull());
  });

  it("renders lifecycle actions, merges test connection status, shows skills-only copy, and enforces enterprise read-only mode (P2-9 & P2-10)", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const onChanged = vi.fn();
    const githubPlugin: PluginItem = {
      id: "github",
      name: "GitHub Issues & PR",
      source: "marketplace",
      description: "GitHub",
      installed: true,
      connected: true,
      authKind: "api_key",
      version: "1.9.2",
      connectionStatus: "ready",
    };

    const { rerender } = render(
      <ConnectionPanel api={api} plugin={githubPlugin} locale="zh-CN" onChanged={onChanged} />,
    );

    // Level 1 displays instance record with status badge only
    const row = await screen.findByTestId("plugin-connection-row-conn-github-1");
    expect(within(row).getByText("已连接")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "断开" })).toBeNull();

    // Enter Level 2 detail page
    fireEvent.click(screen.getByTestId("plugin-connection-open-conn-github-1"));
    const card = await screen.findByTestId("plugin-connection-card-conn-github-1");
    expect(within(card).getByText("已连接")).toBeInTheDocument();

    // Two-step disconnect confirmation -> shows floating info toast
    fireEvent.click(within(card).getByRole("button", { name: "断开" }));
    fireEvent.click(within(card).getByRole("button", { name: "确认断开" }));
    await within(card).findByText("未连接");
    const disconnectToast = await screen.findByTestId("plugin-toast");
    expect(within(disconnectToast).getByText("已断开连接")).toBeInTheDocument();
    expect(within(card).queryByText("已断开连接")).not.toBeInTheDocument();

    // Rename account -> replaces previous toast with floating success toast ("账号名称已更新")
    fireEvent.click(within(card).getByRole("button", { name: "重命名账号" }));
    fireEvent.change(within(card).getByLabelText("重命名账号"), { target: { value: "团队 GitHub" } });
    fireEvent.click(within(card).getByRole("button", { name: "保存名称" }));
    await waitFor(() =>
      expect(within(screen.getByTestId("plugin-toast")).getByText("账号名称已更新")).toBeInTheDocument(),
    );
    expect(within(card).queryByText("账号名称已更新")).not.toBeInTheDocument();

    // P2-9: test connection returning a ready connection merges status and triggers onChanged
    vi.spyOn(api, "testPluginConnection").mockResolvedValueOnce({
      ok: true,
      message: "Connection test succeeded",
      connection: {
        id: "conn-github-1",
        pluginKey: "github",
        accountLabel: "团队 GitHub",
        status: "ready",
        lastError: null,
        values: {},
        secretsConfigured: { GITHUB_TOKEN: true },
        deviceLink: null,
      },
    });
    const prevChangedCalls = onChanged.mock.calls.length;
    fireEvent.click(within(card).getByRole("button", { name: "测试连接" }));
    await waitFor(() =>
      expect(
        within(screen.getByTestId("plugin-toast")).getByText("Connection test succeeded"),
      ).toBeInTheDocument(),
    );
    expect(within(card).queryByText("Connection test succeeded")).not.toBeInTheDocument();
    await within(card).findByText("已连接");
    expect(onChanged.mock.calls.length).toBeGreaterThan(prevChangedCalls);

    // Back to Level 1 instance list
    fireEvent.click(screen.getByTestId("plugin-connection-back-btn"));
    await screen.findByTestId("plugin-connection-row-conn-github-1");

    // Enterprise-locked plugin hides setup form and lifecycle buttons on both levels
    const lockedPlugin: PluginItem = {
      id: "plg-erp-openapi",
      name: "星河 ERP",
      source: "enterprise_private",
      description: "ERP",
      installed: true,
      connected: true,
      authKind: "api_key",
      enterpriseLocked: true,
      version: "3.1.0",
      connectionStatus: "ready",
    };
    rerender(<ConnectionPanel api={api} plugin={lockedPlugin} locale="zh-CN" />);
    await screen.findByTestId("plugin-connection-row-conn-erp-1");
    expect(screen.getByText(/由企业 Hub 统一管理/)).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("plugin-connection-open-conn-erp-1"));
    const lockedCard = await screen.findByTestId("plugin-connection-card-conn-erp-1");
    expect(within(lockedCard).queryByRole("button", { name: "断开" })).toBeNull();
    expect(within(lockedCard).queryByRole("button", { name: "保存配置" })).toBeNull();

    // P2-10: Skills-only plugin (connectors: []) shows skills-only copy instead of empty connections
    vi.spyOn(api, "getPluginManagement").mockResolvedValueOnce({
      installations: [
        {
          id: "inst-dws",
          pluginKey: "dingtalk-workspace",
          version: "1.0.0",
          status: "installed",
          manifest: {
            key: "dingtalk-workspace",
            version: "1.0.0",
            setupFields: [],
            connectors: [],
          },
        },
      ],
      connections: [],
    });
    rerender(
      <ConnectionPanel
        api={api}
        plugin={{
          id: "dingtalk-workspace",
          name: "钉钉个人工作区",
          source: "marketplace",
          description: "Skills only",
          installed: true,
          connected: false,
          authKind: "none",
          version: "1.0.0",
        }}
        locale="zh-CN"
      />,
    );
    await screen.findByText("该插件仅提供技能，无需连接");
  });
});

describe("Spec 010.1 Stage 3 — DeviceLink, OAuth, Notifications, Multi-Account & Entry Guidance", () => {
  it("runs a single unified 2s timer for QR pairing, preserves rotated QR, handles expiry and cancel (P0-5)", async () => {
    vi.useFakeTimers();
    try {
      const api = new DemoWorkspaceApi("personal");
      await api.togglePluginInstall("wechat", true);

      const qr1 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
      const qr2 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAAC";
      const qr3 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAMAAAAD";

      let pollCount = 0;
      const statusSpy = vi.spyOn(api, "getPluginConnectionStatuses");
      vi.spyOn(api, "pollPluginDeviceLink").mockImplementation(async (_id, req) => {
        if (req.action === "start") {
          return {
            status: "pending",
            deviceLink: {
              sessionId: pollCount === 0 ? "sid-1" : "sid-2",
              qrCodeDataUrl: pollCount === 0 ? qr1 : qr3,
              challengeGeneration: 1,
            },
          };
        }
        pollCount += 1;
        if (pollCount === 1) {
          return {
            status: "pending",
            deviceLink: { sessionId: "sid-1", qrCodeDataUrl: qr2, challengeGeneration: 2 },
          };
        }
        if (pollCount === 2) {
          return { status: "expired", deviceLink: null };
        }
        return { status: "ready", deviceLink: null };
      });
      const cancelSpy = vi.spyOn(api, "cancelPluginDeviceLink");

      const wechatPlugin: PluginItem = {
        id: "wechat",
        name: "微信 iLink 桥接",
        source: "marketplace",
        description: "WeChat",
        installed: true,
        connected: false,
        authKind: "qr",
        version: "1.3.0",
        connectionStatus: "disconnected",
      };

      render(<ConnectionPanel api={api} plugin={wechatPlugin} locale="zh-CN" />);
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      // Open Level 2 detail page for the WeChat account instance
      fireEvent.click(screen.getByRole("button", { name: /配置 微信 iLink 桥接/ }));

      // Start QR session -> exactly 1 timer active (no duplicate timer!)
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "获取配对二维码" }));
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(vi.getTimerCount()).toBe(1);
      expect((screen.getByAltText("扫码配对") as HTMLImageElement).src).toBe(qr1);

      // Tick #1 -> rotated QR replaces image and is NOT overwritten by /status
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
      expect(vi.getTimerCount()).toBe(1);
      expect(statusSpy).not.toHaveBeenCalled();
      expect((screen.getByAltText("扫码配对") as HTMLImageElement).src).toBe(qr2);

      // Tick #2 -> expired auto-restarts new QR
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
      expect((screen.getByAltText("扫码配对") as HTMLImageElement).src).toBe(qr3);

      // Tick #3 -> ready stops polling timer completely and shows floating success toast
      const pollsBeforeReady = pollCount;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
      const qrSuccessToast = screen.getByTestId("plugin-toast");
      expect(within(qrSuccessToast).getByText("扫码配对成功，连接已就绪")).toBeInTheDocument();
      // Polling must not fire again; only the 4s toast auto-dismiss timer remains and clears cleanly
      await act(async () => {
        await vi.advanceTimersByTimeAsync(4000);
      });
      expect(pollCount).toBe(pollsBeforeReady + 1);
      expect(screen.queryByTestId("plugin-toast")).toBeNull();
      expect(vi.getTimerCount()).toBe(0);

      // Cancel flow on DeviceLinkBlock directly
      const mgmt = await api.getPluginManagement();
      const conn = mgmt.connections.find((c) => c.pluginKey === "wechat")!;
      render(
        <DeviceLinkBlock
          api={api}
          connection={{
            ...conn,
            status: "needs_auth",
            deviceLink: { sessionId: "sid-cancel", qrCodeDataUrl: qr1 },
          }}
          hasDeviceLink
          locale="zh-CN"
          run={(_id, fn) => fn()}
          onConnectionUpdated={vi.fn()}
          onRefresh={vi.fn().mockResolvedValue(undefined)}
        />,
      );
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "取消配对" }));
        await Promise.resolve();
      });
      expect(cancelSpy).toHaveBeenCalledWith(conn.id);
    } finally {
      vi.useRealTimers();
    }
  });

  it("supports DSH-WEB one-time LAN login pairing and clears password immediately on submit", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("dsh-web", true);
    const mgmt = await api.getPluginManagement();
    const conn = mgmt.connections.find((c) => c.pluginKey === "dsh-web")!;
    const onUpdated = vi.fn();
    const onRefresh = vi.fn().mockResolvedValue(undefined);

    render(
      <DeviceLinkBlock
        api={api}
        connection={conn}
        hasDeviceLink={false}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
        onRefresh={onRefresh}
      />,
    );

    const urlInput = screen.getByLabelText("DSH 局域网地址") as HTMLInputElement;
    const usernameInput = screen.getByLabelText("局域网用户名") as HTMLInputElement;
    const passwordInput = screen.getByLabelText("局域网密码") as HTMLInputElement;
    fireEvent.change(urlInput, { target: { value: "http://192.168.1.25:13080" } });
    fireEvent.change(usernameInput, { target: { value: "owner" } });
    fireEvent.change(passwordInput, { target: { value: "lan-pass-secret-88" } });
    fireEvent.click(screen.getByRole("button", { name: "配对并测试连接" }));

    const dshToast = await screen.findByTestId("plugin-toast");
    expect(
      within(dshToast).getByText("MCP 已连接，Webhook 送达验证通过。"),
    ).toBeInTheDocument();
    expect(passwordInput.value).toBe("");
    expect(onUpdated).toHaveBeenCalledWith(
      expect.objectContaining({
        status: "ready",
        values: expect.objectContaining({ MCP_URL: "http://192.168.1.25:13080/mcp" }),
        secretsConfigured: expect.objectContaining({
          API_TOKEN: true,
          WEBHOOK_SECRET: true,
        }),
      }),
    );
    expect(onRefresh).toHaveBeenCalled();
  });

  it("supports zero-config one-click dynamic OAuth for Notion (desktop loopback, web postMessage with iss, cancel, manual fallback) and keeps clientId validation for manual OAuth apps", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("notion", true);
    const mgmt = await api.getPluginManagement();
    const conn = mgmt.connections.find((c) => c.pluginKey === "notion")!;
    const connector = mgmt.installations.find((i) => i.pluginKey === "notion")!.manifest.connectors[0];

    let oauthListener: ((ev: PluginOAuthCallbackEvent) => void) | null = null;
    const openExternalUrl = vi.fn().mockResolvedValue(undefined);
    const tauriState = "tauri_generated_state_0123456789abcdef";
    const mockBridge = {
      isDesktop: true,
      isHostedWeb: false,
      pluginOAuthStart: vi.fn().mockResolvedValue({
        flowId: "flow-1",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:41234/callback",
        state: tauriState,
        expiresInSecs: 300,
      }),
      pluginOAuthCancel: vi.fn().mockResolvedValue(true),
      subscribePluginOAuthResult: vi.fn((cb: (ev: PluginOAuthCallbackEvent) => void) => {
        oauthListener = cb;
        return () => {
          oauthListener = null;
        };
      }),
      openExternalUrl,
    } as unknown as HostBridge;

    const startSpy = vi.spyOn(api, "startPluginOAuth");
    const callbackSpy = vi.spyOn(api, "completePluginOAuthCallback");
    const onUpdated = vi.fn();

    const { rerender } = render(
      <AuthBlock
        api={api}
        bridge={mockBridge}
        connection={conn}
        connector={connector}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
      />,
    );

    // Dynamic OAuth (Notion): shows auto-registration hint and starts directly on click with NO clientId input
    expect(screen.getByText(/无需手动创建密钥或填写 Client ID/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "回调方式设置" }));
    expect(screen.queryByLabelText("Client ID")).toBeNull();
    expect(screen.queryByLabelText("授权端点 URL")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
    await screen.findByText("等待在浏览器中完成授权...");
    expect(startSpy).toHaveBeenCalledWith(
      conn.id,
      expect.objectContaining({
        state: tauriState,
        redirectUri: "http://127.0.0.1:41234/callback",
        oauthCallbackMode: "desktop",
        force: false,
      }),
    );
    expect(startSpy.mock.calls[0][1]).not.toHaveProperty("clientId");
    expect(startSpy.mock.calls[0][1]).not.toHaveProperty("authorizationEndpoint");
    expect(openExternalUrl).toHaveBeenCalledTimes(1);

    // Cancel OAuth passes state + redirectUri
    const cancelSpy = vi.spyOn(api, "cancelPluginOAuth");
    fireEvent.click(screen.getByRole("button", { name: "取消授权" }));
    await waitFor(() =>
      expect(cancelSpy).toHaveBeenCalledWith(conn.id, {
        state: tauriState,
        redirectUri: "http://127.0.0.1:41234/callback",
      }),
    );

    // Re-start and simulate desktop callback completion with matching state
    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
    await screen.findByText("等待在浏览器中完成授权...");
    act(() => {
      oauthListener?.({
        flowId: "flow-1",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:41234/callback",
        status: "completed",
        ok: true,
        code: "oauth-code-123",
        state: tauriState,
      });
    });
    const oauthToast = await screen.findByTestId("plugin-toast");
    expect(within(oauthToast).getByText("授权完成，连接已就绪")).toBeInTheDocument();
    expect(callbackSpy).toHaveBeenCalledWith(conn.id, {
      state: tauriState,
      code: "oauth-code-123",
      redirectUri: "http://127.0.0.1:41234/callback",
      oauthCallbackMode: "desktop",
    });

    // P2-2: Desktop pluginOAuthStart succeeds then server startPluginOAuth fails -> cancels Tauri flow
    const pluginOAuthCancelSpy = mockBridge.pluginOAuthCancel as ReturnType<typeof vi.fn>;
    pluginOAuthCancelSpy.mockClear();
    startSpy.mockRejectedValueOnce(new Error("server oauth start failed"));
    rerender(
      <AuthBlock
        api={api}
        bridge={mockBridge}
        connection={{ ...conn, status: "disconnected" }}
        connector={connector}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
    await screen.findByText("server oauth start failed");
    expect(pluginOAuthCancelSpy).toHaveBeenCalledWith("flow-1");

    // P0: Web mode opens popup WITHOUT noopener/noreferrer so window.opener stays intact for postMessage
    const openSpy = vi.spyOn(window, "open").mockReturnValue(null);
    try {
      const webOpenExternal = vi.fn().mockResolvedValue(undefined);
      const webBridge = {
        isDesktop: false,
        isHostedWeb: true,
        openExternalUrl: webOpenExternal,
      } as unknown as HostBridge;
      rerender(
        <AuthBlock
          api={api}
          bridge={webBridge}
          connection={{ ...conn, status: "disconnected" }}
          connector={connector}
          locale="zh-CN"
          run={(_id, fn) => fn()}
          onConnectionUpdated={onUpdated}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
      await screen.findByText("等待在浏览器中完成授权...");
      expect(webOpenExternal).not.toHaveBeenCalled();
      expect(openSpy).toHaveBeenCalledTimes(1);
      const [popupUrl, popupTarget, popupFeatures] = openSpy.mock.calls[0];
      expect(String(popupUrl)).toContain("https://mcp.notion.com/authorize");
      expect(popupTarget).toBe("_blank");
      expect(String(popupFeatures ?? "")).not.toMatch(/noopener|noreferrer/i);

      const webResult = await startSpy.mock.results[startSpy.mock.results.length - 1].value;
      act(() => {
        window.dispatchEvent(
          new MessageEvent("message", {
            origin: window.location.origin,
            data: {
              type: "botseat:plugin-oauth-callback",
              state: webResult.state,
              code: "web-popup-code",
              iss: "https://mcp.notion.com",
            },
          }),
        );
      });
      await waitFor(() =>
        expect(callbackSpy).toHaveBeenCalledWith(conn.id, {
          state: webResult.state,
          code: "web-popup-code",
          iss: "https://mcp.notion.com",
        }),
      );
    } finally {
      openSpy.mockRestore();
    }

    // Manual auth fallback
    const manualSpy = vi.spyOn(api, "submitPluginManualAuth");
    fireEvent.click(screen.getByRole("button", { name: /无法自动回调/ }));
    const manualInput = screen.getByLabelText(/回调链接/) as HTMLInputElement;
    fireEvent.change(manualInput, {
      target: { value: "https://cb.example/callback?state=s1&code=c1" },
    });
    fireEvent.click(screen.getByRole("button", { name: "提交授权" }));
    await waitFor(() =>
      expect(manualSpy).toHaveBeenCalledWith(conn.id, {
        callbackUrl: "https://cb.example/callback?state=s1&code=c1",
      }),
    );
    await waitFor(() => expect(screen.queryByLabelText(/回调链接/)).toBeNull());

    // External needs_auth (e.g. token expired or page refresh without local active flow)
    // must still show the primary Authorize button (never dead-end the user)
    rerender(
      <AuthBlock
        api={api}
        bridge={mockBridge}
        connection={{ ...conn, status: "needs_auth" }}
        connector={connector}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
      />,
    );
    expect(screen.getByRole("button", { name: "前往浏览器授权" })).toBeInTheDocument();
    expect(screen.queryByText("等待在浏览器中完成授权...")).toBeNull();

    // Manual OAuth connector (e.g. Google Calendar) still requires explicit Client ID
    const manualConnector = {
      ...connector,
      id: "calendar",
      transport: "builtin" as const,
      oauth: { registration: "manual" as const },
      endpoint: "botseat://google-calendar",
    };
    const startCallsBeforeManual = startSpy.mock.calls.length;
    rerender(
      <AuthBlock
        api={api}
        bridge={mockBridge}
        connection={{ ...conn, pluginKey: "google-calendar", status: "disconnected" }}
        connector={manualConnector}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
    expect(startSpy.mock.calls.length).toBe(startCallsBeforeManual);
    expect(screen.getByText(/填写有效的 OAuth Client ID/)).toBeInTheDocument();
    expect(screen.getByLabelText("Client ID")).toBeInTheDocument();
  });

  it("supports oauthCallbackMode=desktop loopback port, botseat:// deep-link callback, and access_denied cancellation (Spec 012 C3)", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("notion", true);
    const mgmt = await api.getPluginManagement();
    const conn = mgmt.connections.find((c) => c.pluginKey === "notion")!;
    const connector = mgmt.installations.find((i) => i.pluginKey === "notion")!.manifest.connectors[0];

    let oauthListener: ((ev: PluginOAuthCallbackEvent) => void) | null = null;
    let deepLinkListener:
      | ((route: {
          route: string;
          code?: string | null;
          state?: string | null;
          error?: string | null;
          iss?: string | null;
        }) => void)
      | null = null;
    const dlState = "deeplink_state_token_0123456789abcdef";
    const denyState = "deny_state_token_0123456789abcdef";
    const pluginOAuthStart = vi
      .fn()
      .mockResolvedValueOnce({
        flowId: "flow-dl",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:43210/callback",
        state: dlState,
        expiresInSecs: 300,
      })
      .mockResolvedValueOnce({
        flowId: "flow-deny",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:43210/callback",
        state: denyState,
        expiresInSecs: 300,
      });

    const mockBridge = {
      isDesktop: true,
      isHostedWeb: false,
      pluginOAuthStart,
      pluginOAuthCancel: vi.fn().mockResolvedValue(true),
      subscribePluginOAuthResult: vi.fn((cb: (ev: PluginOAuthCallbackEvent) => void) => {
        oauthListener = cb;
        return () => {
          oauthListener = null;
        };
      }),
      subscribeDeepLink: vi.fn(
        (
          cb: (route: {
            route: string;
            code?: string | null;
            state?: string | null;
            error?: string | null;
            iss?: string | null;
          }) => void,
        ) => {
          deepLinkListener = cb;
          return () => {
            deepLinkListener = null;
          };
        },
      ),
      openExternalUrl: vi.fn().mockResolvedValue(undefined),
    } as unknown as HostBridge;

    const callbackSpy = vi.spyOn(api, "completePluginOAuthCallback");
    const onUpdated = vi.fn();

    render(
      <AuthBlock
        api={api}
        bridge={mockBridge}
        connection={{ ...conn, oauthCallbackMode: "desktop", oauthLoopbackPort: 43210 }}
        connector={connector}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "回调方式设置" }));
    expect((screen.getByLabelText("OAuth 回调模式") as HTMLSelectElement).value).toBe("desktop");
    expect((screen.getByLabelText(/桌面端回环端口/) as HTMLInputElement).value).toBe("43210");

    // Start OAuth and complete via deep-link fallback (`botseat://app/v1/oauth/callback`)
    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
    await screen.findByText("等待在浏览器中完成授权...");
    expect(pluginOAuthStart).toHaveBeenCalledWith("personal", conn.id, true, undefined, 43210);

    act(() => {
      deepLinkListener?.({
        route: "oAuthCallback",
        state: dlState,
        code: "dl-code-777",
        iss: "https://provider.example",
      });
    });
    await waitFor(() =>
      expect(callbackSpy).toHaveBeenCalledWith(conn.id, {
        state: dlState,
        code: "dl-code-777",
        redirectUri: "http://127.0.0.1:43210/callback",
        oauthCallbackMode: "desktop",
        iss: "https://provider.example",
      }),
    );

    // Start again and simulate provider denial (`access_denied`) via loopback listener
    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));
    await screen.findByText("等待在浏览器中完成授权...");
    act(() => {
      oauthListener?.({
        flowId: "flow-deny",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:43210/callback",
        status: "denied",
        ok: false,
        state: denyState,
        error: "access_denied",
        errorDescription: "User declined",
      });
    });
    await waitFor(() =>
      expect(callbackSpy).toHaveBeenCalledWith(conn.id, {
        state: denyState,
        error: "access_denied",
        errorDescription: "User declined",
        redirectUri: "http://127.0.0.1:43210/callback",
        oauthCallbackMode: "desktop",
        iss: undefined,
      }),
    );
  });

  it("cancels pending server OAuth on desktop timeout and persists oauthCallbackMode/oauthLoopbackPort changes", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("notion", true);
    const mgmt = await api.getPluginManagement();
    const conn = mgmt.connections.find((c) => c.pluginKey === "notion")!;
    const connector = mgmt.installations.find((i) => i.pluginKey === "notion")!.manifest.connectors[0];

    let oauthListener: ((ev: PluginOAuthCallbackEvent) => void) | null = null;
    const timeoutState = "timeout_state_token_0123456789ab";
    const mockBridge = {
      isDesktop: true,
      isHostedWeb: false,
      pluginOAuthStart: vi.fn().mockResolvedValue({
        flowId: "flow-timeout",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:43215/callback",
        state: timeoutState,
        expiresInSecs: 300,
      }),
      pluginOAuthCancel: vi.fn().mockResolvedValue(true),
      subscribePluginOAuthResult: vi.fn((cb: (ev: PluginOAuthCallbackEvent) => void) => {
        oauthListener = cb;
        return () => {
          oauthListener = null;
        };
      }),
      openExternalUrl: vi.fn().mockResolvedValue(undefined),
    } as unknown as HostBridge;

    const saveConfigSpy = vi.spyOn(api, "savePluginConnectionConfiguration");
    const cancelSpy = vi.spyOn(api, "cancelPluginOAuth");
    const onUpdated = vi.fn();

    render(
      <AuthBlock
        api={api}
        bridge={mockBridge}
        connection={conn}
        connector={connector}
        locale="zh-CN"
        run={(_id, fn) => fn()}
        onConnectionUpdated={onUpdated}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "回调方式设置" }));

    // Changing callback mode persists immediately via PUT /configuration
    fireEvent.change(screen.getByLabelText("OAuth 回调模式"), { target: { value: "desktop" } });
    await waitFor(() =>
      expect(saveConfigSpy).toHaveBeenCalledWith(conn.id, {
        values: conn.values,
        secrets: {},
        oauthCallbackMode: "desktop",
        oauthLoopbackPort: 0,
      }),
    );

    // Changing loopback port and starting OAuth persists port before startPluginOAuth
    saveConfigSpy.mockClear();
    fireEvent.change(screen.getByLabelText(/桌面端回环端口/), { target: { value: "43215" } });
    fireEvent.click(screen.getByRole("button", { name: "前往浏览器授权" }));

    await screen.findByText("等待在浏览器中完成授权...");
    expect(saveConfigSpy).toHaveBeenCalledWith(conn.id, {
      values: conn.values,
      secrets: {},
      oauthCallbackMode: "desktop",
      oauthLoopbackPort: 43215,
    });
    const persisted = await api.getPluginConnectionConfiguration(conn.id);
    expect(persisted.oauthCallbackMode).toBe("desktop");
    expect(persisted.oauthLoopbackPort).toBe(43215);

    // Desktop loopback timeout must cancel the pending server OAuth session best-effort
    act(() => {
      oauthListener?.({
        flowId: "flow-timeout",
        connectionId: conn.id,
        scope: "personal",
        redirectUri: "http://127.0.0.1:43215/callback",
        status: "timeout",
        ok: false,
        state: null,
        error: "oauth_timeout",
        errorDescription: "OAuth authorization timed out",
      });
    });

    await waitFor(() =>
      expect(cancelSpy).toHaveBeenCalledWith(conn.id, {
        state: timeoutState,
        redirectUri: "http://127.0.0.1:43215/callback",
      }),
    );
    await waitFor(() => expect(screen.queryByText("等待在浏览器中完成授权...")).toBeNull());
  });

  it("disables test notification until configured, toggles subscription, hides test for non-notify bots, and has zero act warnings (P1-7c & P2-11)", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("bark-notify", true);
    const mgmt = await api.getPluginManagement();
    const conn = mgmt.connections.find((c) => c.pluginKey === "bark-notify")!;

    const { rerender } = render(
      <NotificationBlock
        api={api}
        connectionId={conn.id}
        configured={false}
        supportsTest
        locale="zh-CN"
        run={(_id, fn) => fn()}
      />,
    );

    // Wait for initial subscription fetch to settle cleanly (no act warnings!)
    await waitFor(() =>
      expect(screen.getByRole("switch", { name: "启用外发通知推送" })).not.toBeDisabled(),
    );

    const testBtn = screen.getByRole("button", { name: "发送测试通知" });
    expect(testBtn).toBeDisabled();
    expect(screen.getByText(/请先完成上方必填配置并保存/)).toBeInTheDocument();

    await api.savePluginConnectionConfiguration(conn.id, {
      values: { BARK_SERVER_URL: "https://api.day.app/push" },
      secrets: { BARK_DEVICE_KEY: { mode: "replace", value: "bark_key_ok" } },
    });
    rerender(
      <NotificationBlock
        api={api}
        connectionId={conn.id}
        configured={true}
        supportsTest
        locale="zh-CN"
        run={(_id, fn) => fn()}
      />,
    );

    const toggle = screen.getByRole("switch", { name: "启用外发通知推送" });
    fireEvent.click(toggle);
    const notifSavedToast = await screen.findByTestId("plugin-toast");
    expect(within(notifSavedToast).getByText("通知订阅设置已更新")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "发送测试通知" }));
    await waitFor(() =>
      expect(within(screen.getByTestId("plugin-toast")).getByText(/测试通知已发送/)).toBeInTheDocument(),
    );

    // P1-7(c): Non-`*-notify` plugins (e.g. feishu-bot) hide unsupported test notification button
    rerender(
      <NotificationBlock
        api={api}
        connectionId={conn.id}
        configured={true}
        supportsTest={false}
        locale="zh-CN"
        run={(_id, fn) => fn()}
      />,
    );
    expect(screen.queryByRole("button", { name: "发送测试通知" })).toBeNull();
  });

  it("supports multi-account add/delete preserving install state, auto-opens setup after install, and keeps zero-config ready", async () => {
    const api = new DemoWorkspaceApi("personal");

    render(
      <TooltipProvider>
        <PluginsView api={api} isEnterprise={false} enterprisePaused={false} />
      </TooltipProvider>,
    );

    // 1. Install zero-config plugin (OpenStreetMap) -> ready directly, does NOT force detail panel open
    fireEvent.click(await screen.findByRole("button", { name: /地图出行/ }));
    const osmCard = await screen.findByRole("button", { name: "OpenStreetMap 地图" });
    fireEvent.click(within(osmCard).getByRole("button", { name: "安装" }));
    await waitFor(() => expect(within(osmCard).getByText("已连接")).toBeInTheDocument());
    expect(screen.queryByTestId("plugin-detail-panel")).toBeNull();

    // 2. Install plugin requiring setup (Email) -> auto-opens detail panel & ConnectionPanel
    fireEvent.click(screen.getByRole("button", { name: /办公协作/ }));
    const emailCard = await screen.findByRole("button", { name: "邮箱（IMAP/SMTP）" });
    fireEvent.click(within(emailCard).getByRole("button", { name: "安装" }));
    const detailPanel = await screen.findByTestId("plugin-detail-panel");
    const connPanel = await within(detailPanel).findByTestId("plugin-connection-panel");

    // 3. Add a second account on Level 1 (instance records list)
    fireEvent.click(within(connPanel).getByRole("button", { name: "添加账号" }));
    fireEvent.change(within(connPanel).getByPlaceholderText(/工作邮箱/), {
      target: { value: "工作邮箱" },
    });
    fireEvent.click(within(connPanel).getByRole("button", { name: "创建账号" }));
    const workAccountBtn = await within(connPanel).findByText("工作邮箱");

    // 3b. Click into Level 2 detail page for "工作邮箱" and return to Level 1 via topbar back button
    fireEvent.click(workAccountBtn);
    await within(detailPanel).findByTestId("plugin-connection-detail-page");
    fireEvent.click(within(detailPanel).getByTestId("plugin-detail-back-to-plugin"));
    const connPanelAfterBack = await within(detailPanel).findByTestId("plugin-connection-panel");

    // 4. Delete both accounts -> plugin remains installed (uninstall button still shown)
    const deleteButtons1 = within(connPanelAfterBack).getAllByRole("button", { name: "删除账号" });
    fireEvent.click(deleteButtons1[0]);
    fireEvent.click(within(connPanelAfterBack).getByRole("button", { name: "确认删除" }));
    await waitFor(() =>
      expect(within(connPanelAfterBack).getAllByRole("button", { name: "删除账号" })).toHaveLength(1),
    );

    fireEvent.click(within(connPanelAfterBack).getByRole("button", { name: "删除账号" }));
    fireEvent.click(within(connPanelAfterBack).getByRole("button", { name: "确认删除" }));
    await within(connPanelAfterBack).findByText("暂无连接记录");
    expect(within(detailPanel).getByRole("button", { name: "卸载" })).toBeInTheDocument();

    // 5. "Needs attention" entry in Installed view opens detail & focuses setup
    const mgmt = await api.getPluginManagement();
    const ghConn: PluginConnection | undefined = mgmt.connections.find((c) => c.pluginKey === "github");
    expect(ghConn).toBeDefined();
    await api.startPluginOAuth(ghConn!.id, {
      authorizationEndpoint: "https://example.com/oauth",
      clientId: "demo-cid",
      redirectUri: "http://127.0.0.1/cb",
    });

    // Close the Email configuration modal before navigating back in Plugin Center
    fireEvent.click(within(detailPanel).getByRole("button", { name: "返回" }));
    await waitFor(() => expect(screen.queryByTestId("plugin-detail-panel")).toBeNull());

    fireEvent.click(screen.getByRole("button", { name: /已安装/ }));
    const attentionGroup = await screen.findByTestId("plugins-installed-attention");
    fireEvent.click(within(attentionGroup).getByText("GitHub Issues & PR"));
    await screen.findByTestId("plugin-connection-panel");
  });
});

describe("Online market — empty search result", () => {
  it("settles on the empty state without refetching in a loop", async () => {
    const api = new DemoWorkspaceApi("personal");
    const spy = vi.spyOn(api, "getOnlineDirectory");

    render(
      <TooltipProvider>
        <PluginsView api={api} isEnterprise={false} enterprisePaused={false} initialView="explore" />
      </TooltipProvider>,
    );

    // Initial (empty-query) load.
    await waitFor(() => expect(spy).toHaveBeenCalledTimes(1));

    const input = await screen.findByLabelText(/搜索想用的应用/);
    fireEvent.change(input, { target: { value: "zzz-no-such-app" } });
    fireEvent.keyDown(input, { key: "Enter" });

    await screen.findByText(/没有找到匹配的在线应用/);
    const callsAfterSearch = spy.mock.calls.length;
    expect(callsAfterSearch).toBe(2);

    // Give any runaway effect time to fire again; the call count must stay put.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 150));
    });
    expect(spy).toHaveBeenCalledTimes(callsAfterSearch);
    expect(screen.getByText(/没有找到匹配的在线应用/)).toBeInTheDocument();
  });
});

describe("WeChat external messaging binding settings (MessagingBlock)", () => {
  it("renders bot selector, auto-wake toggle, and 24h keep-alive reminder in WeChat detail view", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("wechat", true);
    const saveSpy = vi.spyOn(api, "savePluginMessagingBinding");
    const deleteSpy = vi.spyOn(api, "deletePluginMessagingBinding");

    const wechatPlugin: PluginItem = {
      id: "wechat",
      name: "微信 iLink",
      source: "marketplace",
      description: "WeChat",
      installed: true,
      connected: true,
      authKind: "qr",
      version: "1.0.0",
      connectionStatus: "ready",
    };
    const bots = [
      {
        id: "bot-dodo",
        name: "哆哆",
        status: "active",
        spaceType: "personal" as const,
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "all",
        updatedAt: "2026-12-30T00:00:00Z",
      },
      {
        id: "bot-rd",
        name: "研发总监",
        status: "active",
        spaceType: "personal" as const,
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "all",
        updatedAt: "2026-12-30T00:00:00Z",
      },
    ];

    render(<ConnectionPanel api={api} plugin={wechatPlugin} bots={bots} locale="zh-CN" />);
    const openBtn = await screen.findByRole("button", { name: /配置 微信 iLink/ });
    fireEvent.click(openBtn);

    const msgBlock = await screen.findByTestId(/messaging-block-/);
    expect(within(msgBlock).getByText("机器人对话与自动唤醒")).toBeInTheDocument();
    expect(within(msgBlock).getByText("每日保活提醒")).toBeInTheDocument();

    // Pick Bot "哆哆" and enable 24h daily keep-alive reminder at 21:15
    const botSelect = within(msgBlock).getByLabelText("指定接收消息的机器人");
    fireEvent.click(botSelect);
    fireEvent.click(await screen.findByRole("option", { name: "哆哆" }));

    const reminderSwitch = within(msgBlock).getByRole("switch", { name: "每日保活提醒" });
    fireEvent.click(reminderSwitch);
    const timeInput = within(msgBlock).getByLabelText("提醒时间");
    fireEvent.change(timeInput, { target: { value: "21:15" } });

    const saveBtn = within(msgBlock).getByRole("button", { name: "保存绑定设置" });
    fireEvent.click(saveBtn);

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledWith(
        expect.any(String),
        expect.objectContaining({
          botId: "bot-dodo",
          enabled: true,
          replyWindowHours: 24,
          reminderEnabled: true,
          reminderTime: "21:15",
        }),
      );
    });

    // Diagnostics & unbind button appear after saving
    expect(await within(msgBlock).findByText("最近收信")).toBeInTheDocument();
    const unbindBtn = within(msgBlock).getByRole("button", { name: "解除绑定" });
    fireEvent.click(unbindBtn);
    await waitFor(() => {
      expect(deleteSpy).toHaveBeenCalledTimes(1);
    });
  });

  it("renders external source badge on user messages and delivery status on AI replies", async () => {
    const {
      ExternalDeliveryStatus,
      ExternalSourceBadge,
      externalDeliveryOf,
      externalSourceOf,
    } = await import("../features/chat/ExternalMessageMeta");

    expect(externalSourceOf({ external: { platform: "wechat" } })).toBe("wechat");
    expect(externalSourceOf({})).toBeNull();

    const sentState = externalDeliveryOf({
      externalDelivery: { id: "d1", platform: "wechat", status: "delivered", error: null },
    });
    expect(sentState).toEqual({ id: "d1", platform: "wechat", status: "sent", code: null });

    const failedState = externalDeliveryOf({
      externalDelivery: {
        id: "d2",
        platform: "wechat",
        status: "failed",
        error: "wechat_session_expired",
      },
    });
    const uncertainState = externalDeliveryOf({
      externalDelivery: { id: "d3", platform: "wechat", status: "uncertain", code: null },
    });

    const { container } = render(
      <div>
        <ExternalSourceBadge platform="wechat" locale="zh-CN" />
        {sentState && <ExternalDeliveryStatus state={sentState} locale="zh-CN" />}
        {failedState && <ExternalDeliveryStatus state={failedState} locale="zh-CN" />}
        {uncertainState && <ExternalDeliveryStatus state={uncertainState} locale="zh-CN" />}
      </div>,
    );

    expect(container.querySelector('[data-external-source="wechat"]')?.textContent).toContain(
      "来自 微信",
    );
    expect(container.querySelector('[data-external-delivery="sent"]')?.textContent).toContain(
      "已发送至微信",
    );
    expect(container.querySelector('[data-external-delivery="failed"]')?.textContent).toContain(
      "账号登录态已过期",
    );
    expect(container.querySelector('[data-external-delivery="uncertain"]')?.textContent).toContain(
      "不会重复发送",
    );
  });

  it("syncs WeChat plugin header badge to ready after QR polling completes and reconciles stale plugin summary", async () => {
    vi.useFakeTimers();
    try {
      const api = new DemoWorkspaceApi("personal");
      await api.togglePluginInstall("wechat", true);
      const mgmt = await api.getPluginManagement();
      const wechatConn = mgmt.connections.find((c) => c.pluginKey === "wechat")!;

      const qr1 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
      let qrReady = false;
      vi.spyOn(api, "pollPluginDeviceLink").mockImplementation(async (_id, req) => {
        if (req.action === "start") {
          return {
            status: "pending",
            deviceLink: { sessionId: "sid-wx-sync", qrCodeDataUrl: qr1, challengeGeneration: 1 },
          };
        }
        qrReady = true;
        return { status: "ready", deviceLink: null };
      });
      const origGetCfg = api.getPluginConnectionConfiguration.bind(api);
      vi.spyOn(api, "getPluginConnectionConfiguration").mockImplementation(async (id) => {
        const cfg = await origGetCfg(id);
        if (id === wechatConn.id && qrReady) {
          return {
            ...cfg,
            status: "ready",
            values: {
              ...cfg.values,
              WECHAT_ILINK_BASE_URL: "https://ilinkai.weixin.qq.com",
              WECHAT_ILINK_BOT_ID: "72c5ce9eb40c@im.bot",
            },
          };
        }
        return cfg;
      });
      const origGetCenter = api.getPluginCenter.bind(api);
      const centerSpy = vi.spyOn(api, "getPluginCenter").mockImplementation(async () => {
        const center = await origGetCenter();
        return {
          ...center,
          plugins: center.plugins.map((p) =>
            p.id === "wechat"
              ? {
                  ...p,
                  connectionStatus: qrReady ? "ready" : "needs_auth",
                  connected: qrReady,
                }
              : p,
          ),
        };
      });

      render(
        <TooltipProvider>
          <PluginsView api={api} locale="zh-CN" initialView="installed" isEnterprise={false} enterprisePaused={false} />
        </TooltipProvider>,
      );

      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      // Open WeChat plugin detail panel (header initially shows "待授权")
      const wechatRow = screen.getByRole("button", { name: /微信 iLink/ });
      fireEvent.click(wechatRow);
      await act(async () => {
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      // Enter Level 2 account detail and start QR pairing
      fireEvent.click(screen.getByTestId(`plugin-connection-open-${wechatConn.id}`));
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "获取配对二维码" }));
        await Promise.resolve();
        await Promise.resolve();
      });

      const reloadsBeforePoll = centerSpy.mock.calls.length;

      // QR poll completes -> must trigger parent reload (`onChanged`) and hydrate bot ID
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
        await Promise.resolve();
        await Promise.resolve();
        await Promise.resolve();
      });

      expect(centerSpy.mock.calls.length).toBeGreaterThan(reloadsBeforePoll);

      // Return to Level 1 plugin overview: both header badge and account row show "已连接"
      fireEvent.click(screen.getByTestId("plugin-detail-back-to-plugin"));
      const detailPanel = screen.getByTestId("plugin-detail-panel");
      expect(within(detailPanel).queryByText("待授权")).toBeNull();
      expect(within(detailPanel).getAllByText("已连接").length).toBeGreaterThanOrEqual(2);
      expect(within(detailPanel).getByText(/72c5ce9eb40c@im\.bot/)).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("reconciles stale plugin header status when ConnectionPanel loads a live ready WeChat account", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.togglePluginInstall("wechat", true);
    const mgmt = await api.getPluginManagement();
    const wechatConn = mgmt.connections.find((c) => c.pluginKey === "wechat")!;

    // Simulate stale `/api/v0/plugins` snapshot reporting `needs_auth` while live management/config is `ready`
    const origGetCenter = api.getPluginCenter.bind(api);
    vi.spyOn(api, "getPluginCenter").mockImplementation(async () => {
      const center = await origGetCenter();
      return {
        ...center,
        plugins: center.plugins.map((p) =>
          p.id === "wechat" ? { ...p, connectionStatus: "needs_auth", connected: false } : p,
        ),
      };
    });
    const origGetMgmt = api.getPluginManagement.bind(api);
    vi.spyOn(api, "getPluginManagement").mockImplementation(async () => {
      const snap = await origGetMgmt();
      return {
        ...snap,
        connections: snap.connections.map((c) =>
          c.id === wechatConn.id ? { ...c, status: "ready" } : c,
        ),
      };
    });
    const origGetCfg = api.getPluginConnectionConfiguration.bind(api);
    vi.spyOn(api, "getPluginConnectionConfiguration").mockImplementation(async (id) => {
      const cfg = await origGetCfg(id);
      if (id === wechatConn.id) {
        return {
          ...cfg,
          status: "ready",
          values: {
            WECHAT_ILINK_BASE_URL: "https://ilinkai.weixin.qq.com",
            WECHAT_ILINK_BOT_ID: "72c5ce9eb40c@im.bot",
          },
        };
      }
      return cfg;
    });

    render(
      <TooltipProvider>
        <PluginsView api={api} locale="zh-CN" initialView="installed" isEnterprise={false} enterprisePaused={false} />
      </TooltipProvider>,
    );

    const wechatRow = await screen.findByRole("button", { name: /微信 iLink/ });
    fireEvent.click(wechatRow);

    const detailPanel = await screen.findByTestId("plugin-detail-panel");
    await waitFor(() => {
      expect(within(detailPanel).queryByText("待授权")).toBeNull();
      expect(within(detailPanel).getAllByText("已连接").length).toBeGreaterThanOrEqual(2);
    });
  });
});
