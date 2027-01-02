import type { ReactElement, ReactNode } from "react";
import { fireEvent, render as rtlRender, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ServerSection } from "../features/settings/ServerSection";
import { HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { HostBridge } from "../lib/host-bridge";
import type { SettingsWorkspaceSnapshot } from "../lib/types";

function render(ui: ReactElement) {
  return rtlRender(ui, {
    wrapper: ({ children }: { children: ReactNode }) => (
      <TooltipProvider>{children}</TooltipProvider>
    ),
  });
}

const webBridge = { isDesktop: false, isHostedWeb: true } as unknown as HostBridge;

function renderServer(
  api: WorkspaceApi,
  settings: SettingsWorkspaceSnapshot | null = null,
  initialPanel?: string,
) {
  return render(
    <ServerSection
      api={api}
      bridge={webBridge}
      locale="en-US"
      isEnterprise={false}
      isHostedWeb
      serverUrl="https://botseat.example.test"
      initialPanel={initialPanel}
      settings={settings}
      onSettingsChange={() => {}}
      onNavigateTab={() => {}}
    />,
  );
}

describe("Settings → Server", () => {
  it("edits, tests and clears one base URL for tasks and plugins", async () => {
    const api = new DemoWorkspaceApi("personal");
    const pluginRead = vi.spyOn(api, "getPluginWebhookBaseUrl");
    const test = vi.spyOn(api, "checkAutomationWebhookPublicUrl");
    const save = vi.spyOn(api, "putAutomationWebhookPublicUrl");
    renderServer(api);
    const section = within(screen.getByTestId("settings-server-webhooks"));
    expect(await section.findByText("https://hooks.demo.botseat.local")).toBeTruthy();
    expect(section.queryByTestId("plugin-webhook")).toBeNull();
    expect(pluginRead).not.toHaveBeenCalled();
    fireEvent.click(section.getByRole("button", { name: "Edit" }));
    const input = section.getByRole("textbox", { name: "Webhook base URL" });
    const address = "https://example.test/hooks";
    fireEvent.change(input, { target: { value: address } });
    fireEvent.click(section.getByRole("button", { name: "Test" }));
    expect(await section.findByText("Reachable (demo)")).toBeTruthy();
    expect(test).toHaveBeenCalledWith(address);
    expect(save).not.toHaveBeenCalled();
    fireEvent.click(section.getByRole("button", { name: "Save" }));
    expect(await section.findByText(address)).toBeTruthy();
    expect(save).toHaveBeenCalledTimes(1);
    expect((await api.getPluginWebhookBaseUrl()).baseUrl).toBe(address);
    fireEvent.click(section.getByRole("button", { name: "Clear" }));
    expect(await section.findByText("Not set")).toBeTruthy();
    expect((await api.getPluginWebhookBaseUrl()).baseUrl).toBeNull();
  });

  it("preserves distinct legacy addresses until the user saves the shared URL", async () => {
    const api = new DemoWorkspaceApi("personal");
    const save = vi.spyOn(api, "putAutomationWebhookPublicUrl");
    vi.spyOn(api, "getAutomationWebhookPublicUrl").mockResolvedValue({
      publicUrl: "https://tasks.example",
      pluginWebhookBaseUrl: "https://plugins.example",
      valid: true,
    });
    renderServer(api, null, "plugin-webhook-base-url");
    const section = within(screen.getByTestId("settings-server-webhooks"));
    expect(await section.findByDisplayValue("https://tasks.example")).toBeTruthy();
    expect(section.getByText(/plugins.example/)).toBeTruthy();
    expect(save).not.toHaveBeenCalled();
    fireEvent.click(section.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(section.queryByText(/plugins.example/)).toBeNull());
    expect(save).toHaveBeenCalledWith("https://tasks.example");
  });

  it("shows the environment fallback and reports the server probe result", async () => {
    const fetchImpl = vi.fn(async (url: RequestInfo | URL) => {
      const path = new URL(String(url)).pathname;
      if (path.endsWith("/automation-webhook-public-url")) {
        return Response.json({
          publicUrl: null,
          effectivePublicUrl: "https://env.example",
          source: "environment",
        });
      }
      if (path.endsWith("/automation-webhook-public-url/check")) {
        return Response.json({ reachable: false });
      }
      return Response.json({});
    });
    const api = new HttpWorkspaceApi({
      baseUrl: "https://example.test",
      getToken: () => null,
      fetchImpl,
    });
    renderServer(api);
    const section = within(screen.getByTestId("settings-server-webhooks"));
    expect(await section.findByText("https://env.example (from BOTSEAT_PUBLIC_URL)")).toBeTruthy();
    fireEvent.click(section.getByRole("button", { name: "Edit" }));
    expect(section.queryByRole("button", { name: "Clear" })).toBeNull();
    fireEvent.click(section.getByRole("button", { name: "Test" }));
    expect(await section.findByText("Unreachable")).toBeTruthy();
  });

  it("shows webhook save failures instead of swallowing them", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getAutomationWebhookPublicUrl").mockResolvedValue({
      publicUrl: null,
      valid: false,
      source: null,
    });
    vi.spyOn(api, "putAutomationWebhookPublicUrl").mockRejectedValue(new Error("server said no"));
    renderServer(api);

    const row = await screen.findByTestId("automation-webhook");
    await waitFor(() => expect(within(row).getByText("Not set")).toBeTruthy());
    // Only status is visible until the editor is opened.
    expect(within(row).queryByRole("textbox")).toBeNull();
    fireEvent.click(within(row).getByTestId("automation-webhook-toggle"));
    const editor = within(row).getByTestId("automation-webhook-editor");
    fireEvent.change(within(editor).getByRole("textbox"), {
      target: { value: "https://hooks.example.test" },
    });
    fireEvent.click(within(editor).getByRole("button", { name: "Save" }));
    expect(await within(editor).findByText("Couldn't save: server said no")).toBeTruthy();
  });

  it("reports a failed sandbox change next to the selector", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "updateServerRuntime").mockRejectedValue(new Error("runtime locked"));
    renderServer(api, {
      serverRuntime: { sandboxMode: "none" },
    } as unknown as SettingsWorkspaceSnapshot);

    fireEvent.click(screen.getByRole("combobox", { name: "Task sandbox" }));
    fireEvent.click(await screen.findByRole("option", { name: "System sandbox" }));
    await waitFor(() =>
      expect(api.updateServerRuntime).toHaveBeenCalledWith({ sandboxMode: "os-sandbox" }),
    );
    expect(await screen.findByText("Couldn't change the sandbox: runtime locked")).toBeTruthy();
  });

  it("labels devices in plain language and confirms before removing one", async () => {
    const api = new DemoWorkspaceApi("personal");
    const remove = vi.spyOn(api, "deleteMachine");
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(await within(devices).findByText("MacBook Pro (Demo)")).toBeTruthy();
    expect(within(devices).getByText("Desktop")).toBeTruthy();
    expect(within(devices).queryByText("relay")).toBeNull();

    fireEvent.click(within(devices).getByRole("button", { name: "Remove device" }));
    const dialog = await screen.findByRole("dialog");
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith("mach-local-1"));
    await waitFor(() => expect(within(devices).queryByText("MacBook Pro (Demo)")).toBeNull());
  });

  it("explains a device list failure and offers a retry", async () => {
    const api = new DemoWorkspaceApi("personal");
    const list = vi
      .spyOn(api, "listMachines")
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue([]);
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(await within(devices).findByText("Couldn't load the device list.")).toBeTruthy();
    fireEvent.click(within(devices).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(list).toHaveBeenCalledTimes(2));
  });

  it("does not expose manual bridge address registration under Devices", async () => {
    const api = new DemoWorkspaceApi("personal");
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(await within(devices).findByText("MacBook Pro (Demo)")).toBeTruthy();
    expect(within(devices).queryByTestId("settings-server-manual-add")).toBeNull();
    expect(within(devices).queryByRole("button", { name: "Add manually" })).toBeNull();
    expect(within(devices).queryByLabelText("Computer bridge address")).toBeNull();
  });

  it("merges device cleanup actions into a single cleanup menu button", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "listMachines").mockResolvedValue([
      {
        machineId: "mach-online",
        label: "Main Mac",
        deviceKind: "desktop",
        transport: "relay",
        connected: true,
        enabled: true,
        lastSeenAt: new Date().toISOString(),
      },
      {
        machineId: "mach-offline",
        label: "Old Mac",
        deviceKind: "desktop",
        transport: "relay",
        connected: false,
        enabled: true,
        lastSeenAt: new Date().toISOString(),
      },
    ]);
    const cleanup = vi.spyOn(api, "cleanupMachines").mockResolvedValue(undefined);
    renderServer(api);

    const devices = screen.getByTestId("settings-server-devices");
    expect(await within(devices).findByText("Old Mac")).toBeTruthy();

    // Only one top-level cleanup trigger button is rendered.
    const trigger = within(devices).getByRole("button", { name: "Clean up devices" });
    expect(within(devices).queryByRole("button", { name: "Remove duplicates" })).toBeNull();
    expect(within(devices).queryByRole("button", { name: "Remove offline" })).toBeNull();

    // Open menu via keyboard (Radix DropdownMenu opens reliably on ArrowDown/Enter in jsdom)
    fireEvent.keyDown(trigger, { key: "Enter" });
    const removeDuplicates = await screen.findByRole("menuitem", { name: "Remove duplicates" });
    expect(screen.getByRole("menuitem", { name: "Remove offline" })).toBeTruthy();
    fireEvent.click(removeDuplicates);
    await waitFor(() => expect(cleanup).toHaveBeenCalledWith("duplicates"));
  });

  it("has no Advanced section and no server-level virtual computer resolution", async () => {
    const api = new DemoWorkspaceApi("personal");
    const display = vi.spyOn(api, "getComputerDisplay");
    renderServer(api);
    await screen.findByText("MacBook Pro (Demo)");
    expect(screen.queryByTestId("settings-server-advanced")).toBeNull();
    expect(screen.queryByText("Advanced")).toBeNull();
    expect(screen.queryByText(/resolution|Box/i)).toBeNull();
    expect(display).not.toHaveBeenCalled();
  });

  it("opens the OutcomeGo import against the current server and signs out after replacing", async () => {
    const api = new DemoWorkspaceApi("personal");
    const prepare = vi.fn().mockResolvedValue({ ticket: "b".repeat(32) });
    const stopBot = vi.fn().mockResolvedValue(undefined);
    Object.assign(api, {
      prepareOutcomeGoReplace: prepare,
      getBusyBots: vi.fn().mockResolvedValue({ bots: [{ botId: "bot-1", name: "Busy", runIds: ["r"] }] }),
      stopBot,
    });
    const localMigrateStart = vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "",
      stderr: "",
      json: { result: { username: "alice", migrationSummary: {
        tablesImported: 1, totalRecords: 1, assetsImported: 0, reencryptedFields: 0,
        providersImported: 0, workspaceFilesCopied: 0, agentDataFilesCopied: 0,
        ownerUsername: "alice", warnings: [], reauthNotice: [],
      } } },
    });
    const bridge = {
      isDesktop: true,
      isHostedWeb: false,
      localDeployEngines: vi.fn().mockResolvedValue({ cliAvailable: true }),
      localMigrateDiscoverLocal: vi.fn().mockResolvedValue({
        ok: true, exitCode: 0, stdout: "", stderr: "",
        json: { instances: [{ id: "og", sourceKind: "local", label: "outcomego", installDir: "/srv/og",
          composeProject: "outcomego", running: true, runningServices: [], volumes: [],
          hasPostgresVolume: true, hasEnvSecrets: true }], warnings: [] },
      }),
      localMigrateStart,
      subscribeLocalDeployProgress: () => () => {},
    } as unknown as HostBridge;
    const onSignOut = vi.fn();
    render(
      <ServerSection
        api={api}
        bridge={bridge}
        locale="en-US"
        isEnterprise={false}
        isHostedWeb={false}
        serverUrl="http://10.255.0.45:18787"
        settings={null}
        onSettingsChange={() => {}}
        onNavigateTab={() => {}}
        onSignOut={onSignOut}
      />,
    );
    fireEvent.click(await screen.findByTestId("settings-server-import-outcomego"));
    await screen.findByTestId("migrate-instance-outcomego");
    fireEvent.change(screen.getByTestId("migrate-replace-confirm"), { target: { value: "REPLACE" } });
    fireEvent.click(screen.getByRole("button", { name: "Delete and import" }));
    await screen.findByTestId("migrate-complete-card");
    expect(stopBot).toHaveBeenCalledWith("bot-1");
    expect(stopBot.mock.invocationCallOrder[0]).toBeLessThan(prepare.mock.invocationCallOrder[0]);
    expect(prepare).toHaveBeenCalledWith({ copyWorkspace: true });
    expect(localMigrateStart).toHaveBeenCalledWith(
      expect.objectContaining({ targetUrl: "http://10.255.0.45:18787", uploadTicket: "b".repeat(32) }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Sign in with original account" }));
    expect(onSignOut).toHaveBeenCalledTimes(1);
  });

  it("hides the OutcomeGo import outside the desktop app and in enterprise spaces", async () => {
    const api = new DemoWorkspaceApi("personal");
    Object.assign(api, { prepareOutcomeGoReplace: vi.fn() });
    renderServer(api);
    await screen.findByTestId("settings-server-webhooks");
    expect(screen.queryByTestId("settings-server-import-outcomego")).toBeNull();
  });

  it("displays the owning bot on centralized automation webhook cards without duplicating routine names", async () => {
    const api = new DemoWorkspaceApi("personal");
    Object.assign(api, {
      listAutomationWebhooks: vi.fn().mockResolvedValue([
        {
          id: "wh-1",
          sourceKind: "generic",
          name: "Webhook Alert",
          routineId: "rt-1",
          routineName: "Webhook Alert",
          botId: "bot-1",
          botName: "Mail Assistant",
          channelId: null,
          channelName: null,
          callbackUrl: "https://hooks.example.test/api/v0/automation-hooks/wh-1",
          configuration: {},
          status: "connected",
          hasSigningSecret: true,
          enabled: true,
        },
        {
          id: "wh-2",
          sourceKind: "github",
          name: "PR Watcher",
          routineId: "rt-2",
          routineName: "Code Review Routine",
          botId: "bot-2",
          botName: null,
          channelId: null,
          channelName: null,
          callbackUrl: "https://hooks.example.test/api/v0/automation-hooks/wh-2",
          configuration: {},
          status: "connected",
          hasSigningSecret: true,
          enabled: true,
        },
      ]),
      listRoutines: vi.fn().mockResolvedValue({
        routines: [
          {
            id: "rt-1",
            name: "Webhook Alert",
            botId: "bot-1",
            botName: "Mail Assistant",
            triggerKind: "event",
            scheduleExpr: "Webhook",
            enabled: true,
            lastRunAt: "—",
            history: [],
          },
          {
            id: "rt-2",
            name: "Code Review Routine",
            botId: "bot-2",
            botName: "Dev Bot",
            triggerKind: "event",
            scheduleExpr: "GitHub",
            enabled: true,
            lastRunAt: "—",
            history: [],
          },
        ],
        calendar: null,
      }),
      createAutomationWebhook: vi.fn(),
      updateAutomationWebhook: vi.fn(),
      deleteAutomationWebhook: vi.fn(),
    });

    renderServer(api);
    fireEvent.click(await screen.findByTestId("automation-webhooks-manage-toggle"));

    const item1 = await screen.findByTestId("automation-webhook-item-wh-1");
    expect(within(item1).getByTestId("automation-webhook-bot-wh-1").textContent).toBe("Mail Assistant");
    expect(within(item1).getByText("Generic Webhook")).toBeTruthy();
    // Same name as routineName must not be duplicated on a second line.
    expect(within(item1).getAllByText("Webhook Alert")).toHaveLength(1);

    const item2 = await screen.findByTestId("automation-webhook-item-wh-2");
    // Falls back to listRoutines botName when server response omits botName.
    expect(within(item2).getByTestId("automation-webhook-bot-wh-2").textContent).toBe("Dev Bot");
    expect(within(item2).getByText("Routine: Code Review Routine")).toBeTruthy();
    expect(within(item2).getByText("GitHub")).toBeTruthy();
    expect(screen.getByText("2 subscription(s)")).toBeTruthy();
  });

  it("refreshes automation webhook URLs and notifies editors immediately when Webhook base URL changes", async () => {
    const api = new DemoWorkspaceApi("personal");
    let currentOrigin = "https://old-hooks.example.test";
    const listWebhooks = vi.fn(async () => [
      {
        id: "wh-live",
        sourceKind: "generic",
        name: "Mail Alert",
        routineId: "rt-1",
        routineName: "Mail Alert",
        botId: "bot-1",
        botName: "Mail Assistant",
        channelId: null,
        channelName: null,
        callbackUrl: `${currentOrigin}/api/v0/automation-hooks/wh-live`,
        configuration: {},
        status: "connected",
        hasSigningSecret: true,
        enabled: true,
      },
    ]);
    vi.spyOn(api, "getAutomationWebhookPublicUrl").mockImplementation(async () => ({
      publicUrl: currentOrigin,
      effectivePublicUrl: currentOrigin,
      valid: true,
    }));
    vi.spyOn(api, "putAutomationWebhookPublicUrl").mockImplementation(async (nextUrl) => {
      currentOrigin = nextUrl;
      return {
        publicUrl: currentOrigin,
        effectivePublicUrl: currentOrigin,
        valid: true,
      };
    });
    Object.assign(api, {
      listAutomationWebhooks: listWebhooks,
      listRoutines: vi.fn().mockResolvedValue({ routines: [], calendar: null }),
    });

    const eventFired = vi.fn();
    window.addEventListener("botseat:webhook-public-url-changed", eventFired);
    try {
      renderServer(api);
      fireEvent.click(await screen.findByTestId("automation-webhooks-manage-toggle"));
      expect(
        await screen.findByText("https://old-hooks.example.test/api/v0/automation-hooks/wh-live"),
      ).toBeTruthy();

      fireEvent.click(screen.getByTestId("automation-webhook-toggle"));
      fireEvent.change(screen.getByRole("textbox", { name: "Webhook base URL" }), {
        target: { value: "https://new-hooks.example.test" },
      });
      fireEvent.click(within(screen.getByTestId("automation-webhook-editor")).getByRole("button", { name: "Save" }));

      expect(
        await screen.findByText("https://new-hooks.example.test/api/v0/automation-hooks/wh-live"),
      ).toBeTruthy();
      expect(eventFired).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener("botseat:webhook-public-url-changed", eventFired);
    }
  });
});
