import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AssetActions } from "../features/preview/AssetActions";
import assetActionsRaw from "../features/preview/AssetActions.tsx?raw";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import { ContainerLogsDialog } from "../features/settings/ContainerLogsDialog";
import containerLogsRaw from "../features/settings/ContainerLogsDialog.tsx?raw";
import { LocalDeployWizard, resolveDeployStageIndex } from "../features/settings/LocalDeployWizard";
import localDeployRaw from "../features/settings/LocalDeployWizard.tsx?raw";
import { LocalServicesPanel } from "../features/settings/LocalServicesPanel";
import localServicesRaw from "../features/settings/LocalServicesPanel.tsx?raw";
import { ProxySection } from "../features/settings/ProxySection";
import proxySectionRaw from "../features/settings/ProxySection.tsx?raw";
import { RemoteAccessSection } from "../features/settings/RemoteAccessSection";
import remoteAccessRaw from "../features/settings/RemoteAccessSection.tsx?raw";
import { ResourcesSection } from "../features/settings/ResourcesSection";
import resourcesSectionRaw from "../features/settings/ResourcesSection.tsx?raw";
import { UpdatesSection } from "../features/settings/UpdatesSection";
import updatesSectionRaw from "../features/settings/UpdatesSection.tsx?raw";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, hostBridge, type HostBridge } from "../lib/host-bridge";

function createMockBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    ...hostBridge,
    isDesktop: true,
    isHostedWeb: false,
    readPrefs: vi.fn().mockResolvedValue({ ...DEFAULT_HOST_PREFS }),
    writePrefs: vi.fn().mockResolvedValue({ ...DEFAULT_HOST_PREFS }),
    localDeployStatus: vi.fn().mockResolvedValue({
      cliAvailable: true,
      cliPath: "/Users/test/.local/bin/botseat",
      installed: true,
      apiPort: 8787,
      sandboxProvider: "docker",
      engine: "auto",
      installDir: "/Users/test/.botseat",
      drives: [{ path: "/Users/test/.botseat", label: "Default", filesystem: "APFS", recommended: true }],
      busy: false,
      expectedCoreServices: ["worker", "computer"],
      hasPendingResume: false,
    }),
    localDeployEngines: vi.fn().mockResolvedValue({
      cliAvailable: true,
      cliPath: "/Users/test/.local/bin/botseat",
      cpuCores: 8,
      totalMemoryBytes: 16 * 1024 * 1024 * 1024,
      freeDiskBytes: 120 * 1024 * 1024 * 1024,
      defaultPortAvailable: true,
      defaultInstallDir: "/Users/test/.botseat",
      drives: [{ path: "/Users/test/.botseat", label: "Default", filesystem: "APFS", recommended: true }],
      hasPendingResume: false,
      externalEngine: { state: "ready" },
      managedEngine: null,
    }),
    localDeployEnsureCli: vi.fn().mockResolvedValue("/Users/test/.local/bin/botseat"),
    localDeployCliReconcileStatus: vi.fn().mockResolvedValue({
      cliAvailable: true,
      installedVersion: "0.1.0",
      expectedVersion: "0.1.0",
      needsReconcile: false,
    }),
    localDeployReconcileCli: vi.fn().mockResolvedValue("/Users/test/.local/bin/botseat"),
    localDeployStart: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: '{"ok":true}',
      stderr: "",
      json: { ok: true },
    }),
    localDeployCancel: vi.fn().mockResolvedValue(true),
    subscribeLocalDeployProgress: vi.fn().mockReturnValue(() => {}),
    localServerStatus: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: {
        schemaVersion: 1,
        stack: {
          state: "running",
          expectedServices: ["worker", "computer", "voice-local"],
          healthReady: true,
        },
      },
    }),
    localServerContainers: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: {
        schemaVersion: 1,
        engineRunning: true,
        totalDiskUsageBytes: 2 * 1024 * 1024 * 1024,
        containers: [
          {
            service: "worker",
            state: "running",
            health: "healthy",
            cpuPercent: 12.4,
            memoryUsageBytes: 256 * 1024 * 1024,
          },
          {
            service: "computer",
            state: "running",
            health: "healthy",
            cpuPercent: 8.1,
            memoryUsageBytes: 512 * 1024 * 1024,
          },
          {
            service: "voice-local",
            state: "running",
            health: "healthy",
            cpuPercent: 1.5,
            memoryUsageBytes: 128 * 1024 * 1024,
          },
        ],
      },
    }),
    localServerLifecycle: vi.fn().mockResolvedValue({ ok: true, exitCode: 0, stdout: "", stderr: "" }),
    localServerRestartService: vi.fn().mockResolvedValue({ ok: true, exitCode: 0, stdout: "", stderr: "" }),
    localServerLogs: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "",
      stderr: "",
      json: {
        schemaVersion: 1,
        service: "worker",
        lines: ["[INFO] worker started", "[WARN] retryable check"],
        truncated: true,
      },
    }),
    localServerResourcesGet: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: {
        schemaVersion: 1,
        computerMemoryBytes: 4 * 1024 * 1024 * 1024,
        desktopMemoryBytes: 3 * 1024 * 1024 * 1024,
        computerCpu: 2,
        workerConcurrency: 4,
        engineMemoryBytes: 8 * 1024 * 1024 * 1024,
        engineCpuCores: 4,
        wslConfigManaged: true,
      },
    }),
    localServerResourcesSet: vi.fn().mockResolvedValue({ ok: true, exitCode: 0, stdout: "{}", stderr: "" }),
    localServerProxyGet: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: {
        schemaVersion: 1,
        mode: "manual",
        protocol: "http",
        host: "127.0.0.1",
        port: 7890,
        hasPassword: true,
        noProxy: "127.0.0.1,localhost",
        applyToContainers: true,
        applyToDockerDaemon: true,
      },
    }),
    localServerProxySet: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: { hasPassword: true },
    }),
    localServerProxyTest: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: {
        schemaVersion: 1,
        ok: true,
        probes: [
          { name: "proxy-tcp", ok: true, detail: "Connected to 127.0.0.1:7890" },
          { name: "model-api", ok: true, detail: "200 OK" },
          { name: "github", ok: true, detail: "200 OK" },
          { name: "registry", ok: true, detail: "200 OK" },
        ],
      },
    }),
    detectSystemProxy: vi.fn().mockResolvedValue({
      enabled: true,
      protocol: "http",
      host: "127.0.0.1",
      port: 7890,
      noProxy: "127.0.0.1,localhost",
      source: "macos-scutil",
    }),
    localServerAutostartGet: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: { enabled: false, serviceSupported: false },
    }),
    localServerAutostartSet: vi.fn().mockResolvedValue({ ok: true, exitCode: 0, stdout: "{}", stderr: "" }),
    desktopAutostartGet: vi.fn().mockResolvedValue({ enabled: true, minimizedToTray: true, supported: true }),
    desktopAutostartSet: vi.fn().mockResolvedValue({ enabled: true, minimizedToTray: false, supported: true }),
    backgroundPrefsGet: vi.fn().mockResolvedValue({ stopServiceOnQuit: false }),
    backgroundPrefsSet: vi.fn().mockResolvedValue({ stopServiceOnQuit: true }),
    localServerUninstall: vi.fn().mockResolvedValue({ ok: true, exitCode: 0, stdout: "{}", stderr: "" }),
    localServerExportDiagnostics: vi.fn().mockResolvedValue("=== Diagnostics ===\n[REDACTED]"),
    desktopUpdateStatus: vi.fn().mockResolvedValue({
      currentVersion: "0.1.0",
      track: "stable",
      configured: true,
      endpoint: "https://releases.botseat.dev/desktop/stable/latest.json",
      downloadedVersion: null,
    }),
    desktopUpdateSetTrack: vi.fn().mockImplementation(async (t) => t),
    desktopUpdateCheck: vi.fn().mockResolvedValue({
      currentVersion: "0.1.0",
      track: "stable",
      available: true,
      version: "0.2.0",
      pubDate: "2026-12-22",
      notes: "## Highlights\n- Liquid Glass improvements",
      notesTruncated: true,
      failureKind: null,
      errorMessage: null,
    }),
    desktopUpdateDownload: vi.fn().mockResolvedValue("0.2.0"),
    desktopUpdateInstall: vi.fn().mockResolvedValue(true),
    subscribeDesktopUpdateChanged: vi.fn().mockReturnValue(() => {}),
    tailscaleStatus: vi.fn().mockResolvedValue({
      ok: false,
      exitCode: 2,
      stdout: "",
      stderr: "",
      json: {
        schemaVersion: 1,
        online: true,
        dnsName: "mac.tailnet.ts.net",
        httpsCertEnabled: true,
        httpsPort: 443,
        publicUrl: "https://mac.tailnet.ts.net",
        ownership: "none",
        funnelDetected: false,
        healthy: true,
      },
    }),
    tailscaleEnable: vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: {
        schemaVersion: 1,
        online: true,
        dnsName: "mac.tailnet.ts.net",
        httpsCertEnabled: true,
        httpsPort: 443,
        publicUrl: "https://mac.tailnet.ts.net",
        ownership: "botseat",
        funnelDetected: false,
        healthy: true,
      },
    }),
    tailscaleDisable: vi.fn().mockResolvedValue({ ok: true, exitCode: 0, stdout: "{}", stderr: "" }),
    fetchLinkFavicon: vi.fn().mockResolvedValue({
      host: "docs.example.com",
      mimeType: "image/png",
      cachePath: "/tmp/cache/icon.png",
      fromCache: false,
      byteSize: 128,
    }),
    assetApplications: vi.fn().mockResolvedValue([]),
    openAsset: vi.fn().mockResolvedValue({ path: "/tmp/open-asset/report.pdf", mode: "default" }),
    ...overrides,
  };
}

describe("Phase 5 — Real Spec 003 CLI Contract, Local Services, Updater & FP-100 UI", () => {
  it("runs LocalDeployWizard preflight, offers verified CLI download, submits deploy, and clears password", async () => {
    const bridge = createMockBridge({
      localDeployEngines: vi.fn().mockResolvedValue({
        cliAvailable: false,
        cliPath: "/Users/test/.local/bin/botseat",
        cpuCores: 8,
        defaultPortAvailable: true,
        defaultInstallDir: "/Users/test/.botseat",
        drives: [],
        hasPendingResume: true,
        externalEngine: null,
        managedEngine: null,
      }),
    });
    const onConnect = vi.fn();

    render(<LocalDeployWizard locale="en-US" bridge={bridge} onDeployedConnect={onConnect} />);

    await waitFor(() => {
      expect(screen.getByTestId("local-deploy-preflight")).toBeTruthy();
      expect(screen.getByRole("button", { name: /Verify & Download botseat CLI/i })).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Verify & Download botseat CLI/i }));
    await waitFor(() => {
      expect(bridge.localDeployEnsureCli).toHaveBeenCalled();
    });

    fireEvent.click(screen.getByRole("button", { name: "e2b" }));
    const pwdInput = screen.getByLabelText(/Initial Owner Password/i) as HTMLInputElement;
    fireEvent.change(pwdInput, { target: { value: "SuperStrongPass99!" } });
    fireEvent.click(screen.getByRole("button", { name: /Start Local Deploy/i }));

    await waitFor(() => {
      expect(bridge.localDeployStart).toHaveBeenCalledWith(
        expect.objectContaining({
          sandboxProvider: "e2b",
          ownerPassword: "SuperStrongPass99!",
        }),
      );
      expect(onConnect).toHaveBeenCalledWith(
        "http://127.0.0.1:8787",
        expect.objectContaining({ username: "owner", password: "SuperStrongPass99!" }),
      );
    });
    expect(pwdInput.value).toBe("");
  });

  it("defaults LocalDeployWizard to container-free native install when cloud computer is not enabled", async () => {
    const bridge = createMockBridge();
    render(<LocalDeployWizard locale="en-US" bridge={bridge} />);

    const pwdInput = screen.getByLabelText(/Initial Owner Password/i) as HTMLInputElement;
    fireEvent.change(pwdInput, { target: { value: "NativeStrongPass1!" } });
    fireEvent.click(screen.getByRole("button", { name: /Start Local Deploy/i }));

    await waitFor(() => {
      expect(bridge.localDeployStart).toHaveBeenCalledWith(
        expect.objectContaining({
          engine: "native",
          sandboxProvider: "os-sandbox",
          ownerPassword: "NativeStrongPass1!",
        }),
      );
    });
  });

  it("renders live container metrics, blocks voice-local in Enterprise, disables external Docker autostart, and confirms purge", async () => {
    const bridge = createMockBridge();

    const { rerender } = render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={bridge}
      />,
    );

    await waitFor(() => {
      expect(bridge.localServerContainers).toHaveBeenCalled();
      expect(screen.getByTestId("local-service-row-worker")).toBeTruthy();
      expect(screen.getByText(/CPU 12.4%/)).toBeTruthy();
      expect(screen.getByTestId("local-service-row-voice-local")).toBeTruthy();
      expect(screen.getByText(/Managed by external Docker/i)).toBeTruthy();
    });

    // Clicking full purge opens confirmation modal instead of deleting immediately
    fireEvent.click(screen.getByRole("button", { name: /Full Purge/i }));
    expect(bridge.localServerUninstall).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: /Confirm Full Purge/i }));
    await waitFor(() => {
      expect(bridge.localServerUninstall).toHaveBeenCalledWith("http://127.0.0.1:8787", true);
    });

    // Enterprise space must NEVER mount voice-local row
    rerender(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={true}
        locale="en-US"
        bridge={bridge}
      />,
    );
    expect(screen.queryByTestId("local-service-row-voice-local")).toBeNull();
  });

  it("submits real Spec 003 resources flags and real LocalProxyUpdate schema with 4 probes", async () => {
    const bridge = createMockBridge();

    render(<ResourcesSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);
    await waitFor(() => {
      expect(bridge.localServerResourcesGet).toHaveBeenCalled();
    });
    fireEvent.click(screen.getByRole("button", { name: /Performance/i }));
    fireEvent.click(screen.getByRole("button", { name: /Apply Resource Limits/i }));
    await waitFor(() => {
      expect(bridge.localServerResourcesSet).toHaveBeenCalledWith(
        "http://127.0.0.1:8787",
        expect.objectContaining({
          computerMemory: "8g",
          desktopMemory: "6g",
          workerConcurrency: 8,
        }),
      );
    });

    render(<ProxySection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByText(/Password saved/i)).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: /Test Connectivity/i }));
    await waitFor(() => {
      expect(bridge.localServerProxyTest).toHaveBeenCalledWith(
        "http://127.0.0.1:8787",
        expect.objectContaining({
          mode: "manual",
          host: "127.0.0.1",
          password: undefined,
          clearPassword: false,
        }),
      );
      expect(screen.getByTestId("proxy-probe-results")).toBeTruthy();
      expect(screen.getByText("proxy-tcp")).toBeTruthy();
    });
  });

  it("parses CLI JSON container logs with 100/200/500 tiers and keyword filtering", async () => {
    const bridge = createMockBridge();
    render(
      <ContainerLogsDialog
        open={true}
        onOpenChange={() => {}}
        serverUrl="http://127.0.0.1:8787"
        service="worker"
        isEnterprise={false}
        locale="en-US"
        bridge={bridge}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("container-logs-output").textContent).toContain(
        "[INFO] worker started",
      );
      expect(screen.getByTestId("container-logs-output").textContent).not.toContain("schemaVersion");
    });

    fireEvent.change(screen.getByPlaceholderText(/Filter log lines/i), {
      target: { value: "WARN" },
    });
    expect(screen.getByTestId("container-logs-output").textContent).not.toContain("worker started");
    expect(screen.getByTestId("container-logs-output").textContent).toContain("retryable check");
  });

  it("parses real TailscaleStatusSnapshot even on non-zero exit and enables private Serve", async () => {
    const bridge = createMockBridge();
    render(<RemoteAccessSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByText("mac.tailnet.ts.net")).toBeTruthy();
      expect(screen.getByText("https://mac.tailnet.ts.net")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: /Enable Private HTTPS/i }));
    await waitFor(() => {
      expect(bridge.tailscaleEnable).toHaveBeenCalledWith("http://127.0.0.1:8787", 443);
    });
  });

  it("shows the connected host, keeps checks channel-specific and exposes manual updates", async () => {
    const api = new DemoWorkspaceApi("personal");
    const version = await api.getSystemVersion();
    vi.spyOn(api, "getSystemVersion").mockResolvedValue({ ...version, releaseVersion: "v0.1.0" });
    const bridge = createMockBridge({
      desktopUpdateCheck: vi.fn().mockResolvedValue({
        currentVersion: "0.1.0",
        track: "stable",
        available: false,
        notesTruncated: false,
      }),
    });
    render(
      <UpdatesSection
        api={api}
        locale="zh-CN"
        isHostedWeb={false}
        isEnterprise={false}
        serverUrl="https://example.test:8787/api?source=desktop"
        bridge={bridge}
      />,
    );

    const match = await screen.findByText("你的服务器与桌面端 0.1.0 匹配。");
    expect(screen.getByText("example.test:8787")).toBeVisible();
    expect(screen.getByText("服务器 0.1.0")).toBeVisible();
    expect(screen.getByText("桌面应用 0.1.0")).toBeVisible();
    expect(screen.getByText("尚未检查更新")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "检查更新" }));
    expect(await screen.findByText("已是最新版本")).toBeVisible();
    fireEvent.click(screen.getByRole("radio", { name: "开发版" }));
    expect(bridge.desktopUpdateSetTrack).toHaveBeenCalledWith("beta");
    expect(screen.queryByText("已是最新版本")).toBeNull();
    await waitFor(() => expect(screen.getByRole("button", { name: "检查更新" })).toBeEnabled());
    expect(screen.getByRole("radio", { name: "开发版" })).toBeChecked();

    fireEvent.click(match);
    fireEvent.click(screen.getByRole("button", { name: "触发服务端更新" }));
    expect(await screen.findByTestId("server-update-progress")).toBeVisible();
  });

  it("keeps required server actions visible and never reports a failed check as current", async () => {
    const api = new DemoWorkspaceApi("personal");
    const version = await api.getSystemVersion();
    vi.spyOn(api, "getSystemVersion").mockResolvedValue({ ...version, releaseVersion: "0.0.9" });
    vi.spyOn(api, "getSystemUpdate").mockResolvedValue({
      ...await api.getSystemUpdate(),
      status: "error",
      message: "Server update interrupted",
    });
    const bridge = createMockBridge({
      desktopUpdateCheck: vi.fn().mockResolvedValue({
        currentVersion: "0.1.0",
        track: "stable",
        available: false,
        notesTruncated: false,
        failureKind: "service-unavailable",
      }),
    });
    render(
      <UpdatesSection
        api={api}
        locale="en-US"
        isHostedWeb={false}
        isEnterprise={false}
        bridge={bridge}
      />,
    );

    expect(await screen.findByText("Update available: 0.1.0")).toBeVisible();
    expect(screen.getByRole("button", { name: "Update server" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Check for Updates" }));
    expect(await screen.findByText(/Update service unreachable/)).toBeVisible();
    expect(screen.getByText("Server update interrupted").closest('[role="alert"]')).toBeVisible();
    const updates = screen.getByTestId("settings-updates-panel");
    expect(updates.querySelector(".bs-settings-group .bs-banner")).toBeNull();
    expect(screen.queryByText("Up to date")).toBeNull();
  });

  it("shows only the read-only connected server in enterprise web settings", async () => {
    render(
      <UpdatesSection
        api={new DemoWorkspaceApi("enterprise")}
        locale="en-US"
        isHostedWeb
        isEnterprise
        serverUrl="https://hub.example.test"
      />,
    );
    expect(await screen.findByText("Update agent online")).toBeVisible();
    expect(screen.getByText("Enterprise Read-Only")).toBeVisible();
    expect(screen.queryByText("BotSeat updates")).toBeNull();
    expect(screen.queryByRole("radiogroup")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("renders updates markdown release notes, external open-with/reveal actions, and desktop link favicons", async () => {
    const bridge = createMockBridge();
    render(
      <UpdatesSection
        locale="en-US"
        isHostedWeb={false}
        isEnterprise={false}
        serverInstanceVersion="v0.1.0"
        bridge={bridge}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Check for Updates/i }));
    await waitFor(() => {
      expect(screen.getByText(/0\.2\.0/)).toBeTruthy();
      expect(screen.getByRole("button", { name: /Download & Verify Update/i })).toBeTruthy();
    });
    const updates = screen.getByTestId("settings-updates-panel");
    expect(updates.querySelectorAll(".bs-settings-group")).toHaveLength(2);
    expect(updates.querySelector(".bs-card, .bs-settings-group .bs-settings-group")).toBeNull();
    const notes = screen.getByText("Highlights").closest(".bs-markdown");
    expect(notes).toBeVisible();
    expect(notes?.closest('[class*="rounded-"]')).toBeNull();

    const bytes = new Uint8Array([0x25, 0x50, 0x44, 0x46]);
    render(<AssetActions fileName="report.pdf" bytes={bytes} locale="en-US" bridge={bridge} />);
    fireEvent.keyDown(screen.getByRole("button", { name: /Open With/i }), { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: /Choose another application/i }));
    await waitFor(() => {
      expect(bridge.openAsset).toHaveBeenCalledWith(
        expect.objectContaining({ fileName: "report.pdf", mode: "open_with" }),
      );
    });

    render(
      <RichMarkdown
        content="Read docs at https://docs.example.com/guide/start"
        locale="en-US"
        appearance="light"
        bridge={bridge}
      />,
    );
    await waitFor(() => {
      expect(bridge.fetchLinkFavicon).toHaveBeenCalledWith(
        "https://docs.example.com/guide/start",
      );
      expect(screen.getByTestId("link-favicon-chips")).toBeTruthy();
    });
  });

  it("progresses through real CLI NDJSON stages, displays host RAM/disk/container engine preflight, and reconciles CLI version", async () => {
    // 1. Verify all real CLI NDJSON stages + legacy aliases map monotonically
    const cliStages = ["detect", "engine", "release", "configure", "database", "pull", "start", "health", "owner"];
    cliStages.forEach((st, idx) => {
      expect(resolveDeployStageIndex(st)).toBe(idx);
    });
    expect(resolveDeployStageIndex("preflight")).toBe(0);
    expect(resolveDeployStageIndex("config")).toBe(3);
    expect(resolveDeployStageIndex("images")).toBe(5);
    expect(resolveDeployStageIndex("stack")).toBe(6);

    // 2. Live NDJSON stage progression + RAM/disk/container engine preflight probe
    let emitProgress: ((ev: { kind: string; stage?: string; message: string }) => void) | null = null;
    const bridge = createMockBridge({
      subscribeLocalDeployProgress: vi.fn((cb) => {
        emitProgress = cb;
        return () => {};
      }),
    });
    render(<LocalDeployWizard locale="en-US" bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId("preflight-ram-badge")).toHaveTextContent("16 GB RAM");
      expect(screen.getByTestId("preflight-disk-badge")).toHaveTextContent("120 GB");
      expect(screen.getByTestId("preflight-engine-badge")).toHaveTextContent(/Docker.*Engine Ready/i);
      expect(bridge.localDeployEngines).toHaveBeenCalledWith(8787, false);
    });

    // Switching to Docker sandbox / engine re-probes with includeContainerEngines = true
    fireEvent.click(screen.getByRole("button", { name: "docker" }));
    await waitFor(() => {
      expect(bridge.localDeployEngines).toHaveBeenCalledWith(8787, true);
    });

    // Emit real CLI NDJSON stage progression (`release` -> `pull` -> `health`)
    await waitFor(() => expect(emitProgress).not.toBeNull());
    const fireStage = (stage: string) => {
      emitProgress?.({ kind: "stage", stage, message: `Stage ${stage}` });
    };
    fireStage("configure");
    await waitFor(() => {
      const stagesEl = screen.getByTestId("local-deploy-stages");
      expect(stagesEl.querySelector('[data-stage-id="detect"]')?.getAttribute("data-stage-state")).toBe("done");
      expect(stagesEl.querySelector('[data-stage-id="release"]')?.getAttribute("data-stage-state")).toBe("done");
      expect(stagesEl.querySelector('[data-stage-id="configure"]')?.getAttribute("data-stage-state")).toBe("current");
      expect(stagesEl.querySelector('[data-stage-id="pull"]')?.getAttribute("data-stage-state")).toBe("pending");
    });

    fireStage("pull");
    await waitFor(() => {
      const stagesEl = screen.getByTestId("local-deploy-stages");
      expect(stagesEl.querySelector('[data-stage-id="configure"]')?.getAttribute("data-stage-state")).toBe("done");
      expect(stagesEl.querySelector('[data-stage-id="pull"]')?.getAttribute("data-stage-state")).toBe("current");
    });

    // 3. Post-update CLI version reconciliation offer in UpdatesSection
    const reconcileBridge = createMockBridge({
      localDeployCliReconcileStatus: vi
        .fn()
        .mockResolvedValueOnce({
          cliAvailable: true,
          installedVersion: "0.1.0",
          expectedVersion: "0.2.0",
          needsReconcile: true,
        })
        .mockResolvedValueOnce({
          cliAvailable: true,
          installedVersion: "0.2.0",
          expectedVersion: "0.2.0",
          needsReconcile: false,
        }),
    });
    render(
      <UpdatesSection
        locale="en-US"
        isHostedWeb={false}
        isEnterprise={false}
        serverInstanceVersion="v0.2.0"
        bridge={reconcileBridge}
      />,
    );
    const syncBtn = await screen.findByRole("button", { name: /Verify & Sync CLI/i });
    fireEvent.click(syncBtn);
    await waitFor(() => {
      expect(reconcileBridge.localDeployReconcileCli).toHaveBeenCalledTimes(1);
    });
  });

  it("contains zero hardcoded CJK characters or hex colors in all Phase 5 UI files", () => {
    const phase5Files: Array<[string, string]> = [
      ["LocalDeployWizard.tsx", localDeployRaw],
      ["LocalServicesPanel.tsx", localServicesRaw],
      ["ContainerLogsDialog.tsx", containerLogsRaw],
      ["ResourcesSection.tsx", resourcesSectionRaw],
      ["ProxySection.tsx", proxySectionRaw],
      ["UpdatesSection.tsx", updatesSectionRaw],
      ["RemoteAccessSection.tsx", remoteAccessRaw],
      ["AssetActions.tsx", assetActionsRaw],
    ];
    for (const [name, content] of phase5Files) {
      expect(content, `${name} must not contain hardcoded CJK`).not.toMatch(/[\u4E00-\u9FFF]/);
      expect(content, `${name} must not contain hardcoded hex colors`).not.toMatch(
        /#[0-9a-fA-F]{3,8}\b/,
      );
    }
  });
});
