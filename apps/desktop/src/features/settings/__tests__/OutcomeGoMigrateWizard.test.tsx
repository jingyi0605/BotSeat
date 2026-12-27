import { describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { OutcomeGoMigrateWizard } from "../OutcomeGoMigrateWizard";
import type { HostBridge } from "../../../lib/host-bridge";

function createMockBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    localDeployEngines: vi.fn().mockResolvedValue({
      cliAvailable: true,
      cliPath: "/usr/local/bin/botseat",
      cpuCores: 8,
      totalMemoryBytes: 16 * 1024 * 1024 * 1024,
      freeDiskBytes: 100 * 1024 * 1024 * 1024,
      defaultPortAvailable: true,
      defaultInstallDir: "/Users/test/.botseat-v2",
      drives: [],
      hasPendingResume: false,
      externalEngine: null,
      managedEngine: null,
    }),
    localMigrateDiscoverLocal: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "",
      stderr: "",
      json: {
        schemaVersion: 1,
        instances: [
          {
            id: "local:botseat:/Users/test/.botseat",
            sourceKind: "local",
            label: "botseat (/Users/test/.botseat)",
            installDir: "/Users/test/.botseat",
            composeProject: "botseat",
            version: "0.9.5",
            running: true,
            runningServices: ["postgres", "server"],
            volumes: ["botseat_botseat_postgres", "botseat_botseat_assets"],
            hasPostgresVolume: true,
            hasEnvSecrets: true,
          },
        ],
        warnings: [],
      },
    }),
    localMigrateDiscoverSsh: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "",
      stderr: "",
      json: {
        schemaVersion: 1,
        instances: [
          {
            id: "ssh:10.0.0.8:outcomego:/srv/og",
            sourceKind: "ssh",
            label: "outcomego @ 10.0.0.8 (/srv/og)",
            installDir: "/srv/og",
            composeProject: "outcomego",
            version: "0.9.6",
            running: true,
            runningServices: ["postgres"],
            volumes: ["outcomego_botseat_postgres", "outcomego_botseat_assets"],
            hasPostgresVolume: true,
            hasEnvSecrets: true,
            sshHost: "10.0.0.8",
          },
        ],
        warnings: [],
      },
    }),
    localMigrateStart: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "",
      stderr: "",
      json: {
        type: "result",
        result: {
          url: "http://127.0.0.1:8787",
          username: "jackson",
          migrated: true,
          migrationSummary: {
            tablesImported: 42,
            totalRecords: 1200,
            assetsImported: 18,
            reencryptedFields: 5,
            providersImported: 3,
            workspaceFilesCopied: 64,
            agentDataFilesCopied: 12,
            ownerUsername: "jackson",
            warnings: [],
            reauthNotice: ["whatsapp (Personal)"],
          },
        },
      },
    }),
    subscribeLocalDeployProgress: vi.fn().mockReturnValue(() => {}),
    ...overrides,
  } as unknown as HostBridge;
}

describe("OutcomeGoMigrateWizard", () => {
  it("auto-discovers local OutcomeGo instances and completes migration with original login handoff", async () => {
    const bridge = createMockBridge();
    const onMigratedConnect = vi.fn();

    render(
      <OutcomeGoMigrateWizard
        locale="zh-CN"
        bridge={bridge}
        embedded
        onMigratedConnect={onMigratedConnect}
      />,
    );

    const card = await screen.findByTestId("migrate-instance-botseat");
    expect(card).toBeInTheDocument();
    expect(bridge.localMigrateDiscoverLocal).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "开始迁移" }));

    await waitFor(() => {
      expect(screen.getByTestId("migrate-complete-card")).toBeInTheDocument();
    });
    expect(bridge.localMigrateStart).toHaveBeenCalledWith(
      expect.objectContaining({
        sourceKind: "local",
        sourceComposeProject: "botseat",
        sourceInstallDir: "/Users/test/.botseat",
      }),
    );
    // Metrics render as compact tiles.
    expect(screen.getByText("1,200")).toBeInTheDocument();
    // Re-auth details stay folded until requested.
    expect(screen.queryByText(/whatsapp \(Personal\)/)).not.toBeInTheDocument();
    const reauthToggle = screen.getByRole("button", { name: /1 个通道需重新授权/ });
    expect(reauthToggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(reauthToggle);
    expect(reauthToggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText(/whatsapp \(Personal\)/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "使用原账号登录" }));
    expect(onMigratedConnect).toHaveBeenCalledWith("http://127.0.0.1:8787", "jackson");
  });

  it.each([undefined, "https://target.example"])("keeps SSH credentials separate from the target %s", async (targetUrl) => {
    const bridge = createMockBridge();

    const onMigratedConnect = vi.fn();
    render(<OutcomeGoMigrateWizard locale="en-US" bridge={bridge} embedded
      targetUrl={targetUrl} requireCode={!!targetUrl} onMigratedConnect={onMigratedConnect} />);
    if (targetUrl) {
      expect(screen.getByText(/target.example/)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /Advanced/ })).toBeNull();
      fireEvent.change(screen.getByLabelText("One-time setup code"), { target: { value: "temporary-code" } });
    }

    await screen.findByTestId("migrate-instance-botseat");

    fireEvent.click(screen.getByRole("radio", { name: "SSH" }));
    fireEvent.change(screen.getByLabelText("Host"), {
      target: { value: "10.0.0.8" },
    });
    fireEvent.change(screen.getByLabelText("Username"), {
      target: { value: "ubuntu" },
    });
    fireEvent.click(screen.getByRole("radio", { name: "Password" }));
    fireEvent.change(screen.getByLabelText("SSH password"), {
      target: { value: "super-secret-ssh" },
    });

    fireEvent.click(screen.getByRole("button", { name: "Connect & scan" }));

    const remoteCard = await screen.findByTestId("migrate-instance-outcomego");
    expect(remoteCard).toBeInTheDocument();
    expect(bridge.localMigrateDiscoverSsh).toHaveBeenCalledWith(
      expect.objectContaining({
        host: "10.0.0.8",
        port: 22,
        username: "ubuntu",
        auth: { kind: "password", password: "super-secret-ssh" },
      }),
    );

    fireEvent.click(screen.getByRole("button", { name: "Start migration" }));
    await waitFor(() => {
      expect(screen.getByTestId("migrate-complete-card")).toBeInTheDocument();
    });
    if (targetUrl) {
      const request = vi.mocked(bridge.localMigrateStart!).mock.calls[0][0];
      expect(request).toMatchObject({ targetUrl, setupCode: "temporary-code" });
      expect(request).not.toHaveProperty("installDir");
      expect(request).not.toHaveProperty("engine");
      fireEvent.click(screen.getByRole("button", { name: "Sign in with original account" }));
      expect(onMigratedConnect).toHaveBeenCalledWith(targetUrl, "jackson");
    }
    expect(bridge.localMigrateStart).toHaveBeenCalledWith(
      expect.objectContaining({
        sourceKind: "ssh",
        sourceComposeProject: "outcomego",
        ssh: expect.objectContaining({ host: "10.0.0.8", username: "ubuntu" }),
      }),
    );
  });

  it("keeps key notes folded behind help toggles", async () => {
    const bridge = createMockBridge();

    render(<OutcomeGoMigrateWizard locale="zh-CN" bridge={bridge} embedded />);
    await screen.findByTestId("migrate-instance-botseat");

    // Overview notes are collapsed by default and expand on demand.
    expect(screen.queryByText(/不会删除源端 OutcomeGo 的任何数据/)).not.toBeInTheDocument();
    const overview = screen.getByRole("button", { name: "迁移说明" });
    fireEvent.click(overview);
    expect(overview).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("region", { name: "迁移说明" })).toHaveTextContent(
      "不会删除源端 OutcomeGo 的任何数据",
    );
    fireEvent.click(overview);
    expect(screen.queryByRole("region", { name: "迁移说明" })).not.toBeInTheDocument();

    // Option help toggles its own hint without flipping the switch.
    const pauseSwitch = screen.getByRole("switch", { name: "暂停源端服务" });
    expect(pauseSwitch).toHaveAttribute("aria-checked", "true");
    fireEvent.click(screen.getByRole("button", { name: "暂停源端服务 · 查看说明" }));
    expect(screen.getByText(/保证导出数据一致/)).toBeInTheDocument();
    expect(pauseSwitch).toHaveAttribute("aria-checked", "true");

    // Custom directory input only appears when requested.
    expect(screen.queryByLabelText("安装目录")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "指定目录" }));
    fireEvent.change(screen.getByLabelText("安装目录"), {
      target: { value: "/srv/outcomego" },
    });
    fireEvent.click(screen.getByRole("button", { name: "扫描" }));
    await waitFor(() => {
      expect(bridge.localMigrateDiscoverLocal).toHaveBeenLastCalledWith("/srv/outcomego");
    });
  });

  it("discards late SSH scans and clears the selected source on connection changes", async () => {
    const bridge = createMockBridge();
    const scan = vi.mocked(bridge.localMigrateDiscoverSsh!);
    let release!: () => void;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    const response = await scan({ host: "old", username: "ubuntu", port: 22, auth: { kind: "agent" } });
    scan.mockImplementationOnce(async () => { await pending; return response; });
    render(<OutcomeGoMigrateWizard locale="en-US" bridge={bridge} embedded />);
    await screen.findByTestId("migrate-instance-botseat");
    fireEvent.click(screen.getByRole("radio", { name: "SSH" }));
    const host = screen.getByLabelText("Host");
    fireEvent.change(host, { target: { value: "old" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect & scan" }));
    fireEvent.change(host, { target: { value: "10.0.0.8" } });
    await act(async () => { release(); await pending; });
    expect(screen.queryByTestId("migrate-instance-outcomego")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Connect & scan" }));
    await screen.findByTestId("migrate-instance-outcomego");
    fireEvent.change(host, { target: { value: "another" } });
    expect(screen.getByRole("button", { name: "Start migration" })).toBeDisabled();
  });

  it.each([true, false])("keeps stopped services visible after migration (success %s)", async (ok) => {
    const bridge = createMockBridge();
    let finish!: () => void;
    const pending = new Promise<void>((resolve) => { finish = resolve; });
    vi.mocked(bridge.localMigrateStart!).mockImplementationOnce(async () => {
      await pending;
      return { ok, exitCode: ok ? 0 : 1, stdout: "", stderr: ok ? "" : "failed", json: null };
    });
    render(<OutcomeGoMigrateWizard locale="en-US" bridge={bridge} embedded />);
    await screen.findByTestId("migrate-instance-botseat");
    fireEvent.click(screen.getByRole("button", { name: "Start migration" }));
    const progress = vi.mocked(bridge.subscribeLocalDeployProgress!).mock.calls[0][0];
    act(() => {
      progress({ kind: "stage", stage: "source_stopped", message: "worker server" });
      progress({ kind: "stage", stage: "source_stopped", message: "postgres" });
      progress({ kind: "stage", stage: "import_db", message: "Importing" });
    });
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    await act(async () => { finish(); await pending; });
    if (ok) await screen.findByTestId("migrate-complete-card");
    else await screen.findByText("Migration stopped");
    expect(screen.getByText(/worker, server, postgres.*Restart them manually/)).toBeInTheDocument();
  });

  it("hides the source form and shows stage progress while migrating", async () => {
    let finish: (value: unknown) => void = () => {};
    const bridge = createMockBridge({
      localMigrateStart: vi.fn().mockReturnValue(
        new Promise((resolve) => {
          finish = resolve;
        }),
      ),
      localDeployCancel: vi.fn().mockResolvedValue(undefined),
    } as Partial<HostBridge>);

    render(<OutcomeGoMigrateWizard locale="en-US" bridge={bridge} embedded />);
    await screen.findByTestId("migrate-instance-botseat");
    fireEvent.click(screen.getByRole("button", { name: "Start migration" }));

    const stages = await screen.findByTestId("migrate-stages");
    expect(stages.querySelector('[data-stage-id="source_prepare"]')).toHaveAttribute(
      "data-stage-state",
      "current",
    );
    expect(screen.queryByTestId("migrate-instance-list")).not.toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(bridge.localDeployCancel).toHaveBeenCalled();

    finish({ ok: false, exitCode: 1, stdout: "", stderr: "cancelled", json: null });
    await screen.findByText("Migration stopped");
    expect(stages.isConnected).toBe(true);
    expect(screen.getByTestId("migrate-instance-list")).toBeInTheDocument();
  });

  it("replace mode requires typed confirmation and sends the owner ticket to the current server", async () => {
    const bridge = createMockBridge();
    const prepareReplace = vi.fn().mockResolvedValue("a".repeat(32));
    const onMigratedConnect = vi.fn();
    render(
      <OutcomeGoMigrateWizard
        locale="zh-CN"
        bridge={bridge}
        embedded
        targetUrl="http://10.255.0.45:18787"
        prepareReplace={prepareReplace}
        onMigratedConnect={onMigratedConnect}
      />,
    );
    await screen.findByTestId("migrate-instance-botseat");
    expect(screen.getByTestId("migrate-replace-warning")).toBeInTheDocument();
    expect(screen.queryByLabelText(/初始化码/)).not.toBeInTheDocument();
    const start = screen.getByRole("button", { name: "清除并导入" });
    expect(start).toBeDisabled();
    fireEvent.change(screen.getByTestId("migrate-replace-confirm"), { target: { value: "替" } });
    expect(start).toBeDisabled();
    fireEvent.change(screen.getByTestId("migrate-replace-confirm"), { target: { value: "替换" } });
    expect(start).toBeEnabled();
    fireEvent.click(start);

    await screen.findByTestId("migrate-complete-card");
    expect(prepareReplace).toHaveBeenCalledWith(true);
    const request = vi.mocked(bridge.localMigrateStart!).mock.calls[0][0];
    expect(request).toMatchObject({
      targetUrl: "http://10.255.0.45:18787",
      uploadTicket: "a".repeat(32),
      setupCode: undefined,
    });
    expect(request).not.toHaveProperty("installDir");
    fireEvent.click(screen.getByRole("button", { name: "使用原账号登录" }));
    expect(onMigratedConnect).toHaveBeenCalledWith("http://10.255.0.45:18787", "jackson");
  });

  it("replace mode surfaces a refused owner ticket without starting the migration", async () => {
    const bridge = createMockBridge();
    const prepareReplace = vi.fn().mockRejectedValue(new Error("owner_required"));
    render(
      <OutcomeGoMigrateWizard
        locale="en-US"
        bridge={bridge}
        embedded
        targetUrl="https://seat.example"
        prepareReplace={prepareReplace}
      />,
    );
    await screen.findByTestId("migrate-instance-botseat");
    fireEvent.change(screen.getByTestId("migrate-replace-confirm"), { target: { value: "REPLACE" } });
    fireEvent.click(screen.getByRole("button", { name: "Delete and import" }));
    await screen.findByText(/owner_required/);
    expect(bridge.localMigrateStart).not.toHaveBeenCalled();
  });
});
