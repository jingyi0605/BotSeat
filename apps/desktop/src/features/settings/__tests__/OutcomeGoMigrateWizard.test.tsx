import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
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

  it("supports remote SSH discovery and migration with password authentication", async () => {
    const bridge = createMockBridge();

    render(<OutcomeGoMigrateWizard locale="en-US" bridge={bridge} embedded />);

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
});
