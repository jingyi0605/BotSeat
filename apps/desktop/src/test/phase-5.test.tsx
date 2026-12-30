import { act, fireEvent, render as rtlRender, screen, waitFor, within } from "@testing-library/react";
import type { ReactElement, ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import { AssetActions } from "../features/preview/AssetActions";
import assetActionsRaw from "../features/preview/AssetActions.tsx?raw";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import { ContainerLogsDialog } from "../features/settings/ContainerLogsDialog";
import containerLogsRaw from "../features/settings/ContainerLogsDialog.tsx?raw";
import {
  LocalDeployWizard,
  resolveDeployStageIndex,
} from "../features/settings/LocalDeployWizard";
import { resolveLocalDeployTarget } from "../lib/local-deploy";
import localDeployRaw from "../features/settings/LocalDeployWizard.tsx?raw";
import { LocalServicesPanel } from "../features/settings/LocalServicesPanel";
import localServicesRaw from "../features/settings/LocalServicesPanel.tsx?raw";
import { ProxySection } from "../features/settings/ProxySection";
import proxySectionRaw from "../features/settings/ProxySection.tsx?raw";
import { RemoteAccessSection } from "../features/settings/RemoteAccessSection";
import remoteAccessRaw from "../features/settings/RemoteAccessSection.tsx?raw";
import { ResourcesSection } from "../features/settings/ResourcesSection";
import { ServerSection } from "../features/settings/ServerSection";
import resourcesSectionRaw from "../features/settings/ResourcesSection.tsx?raw";
import { UpdatesSection } from "../features/settings/UpdatesSection";
import updatesSectionRaw from "../features/settings/UpdatesSection.tsx?raw";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, hostBridge, type HostBridge } from "../lib/host-bridge";
import { TooltipProvider } from "../components/ui";

// Settings rows use tooltips for technical details; the app provides TooltipProvider at the root.
function render(ui: ReactElement) {
  return rtlRender(ui, {
    wrapper: ({ children }: { children: ReactNode }) => (
      <TooltipProvider>{children}</TooltipProvider>
    ),
  });
}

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
    desktopUpdateReleaseNotes: vi.fn().mockResolvedValue({
      version: "0.2.0",
      notes: "## Highlights\n- Liquid Glass improvements",
      url: "https://github.com/jingyi0605/BotSeat/releases/tag/v0.2.0",
    }),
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
  it.each([
    ["en-US", "Initialize the installation environment"],
    ["zh-CN", "初始化安装环境"],
  ] as const)("offers one setup action on a fresh embedded install in %s", async (locale, name) => {
    const bridge = createMockBridge();
    vi.mocked(bridge.localDeployEngines!).mockResolvedValueOnce({
      cliAvailable: false,
      cliPath: "",
      cpuCores: 8,
      defaultPortAvailable: true,
      defaultInstallDir: "/Users/test/.botseat",
      drives: [],
      hasPendingResume: false,
    });
    render(<LocalDeployWizard embedded locale={locale} bridge={bridge} />);

    const initialize = await screen.findByRole("button", { name });
    expect(screen.queryByText(/botseat CLI/i)).not.toBeInTheDocument();
    let finish!: (path: string) => void;
    vi.mocked(bridge.localDeployEnsureCli!).mockReturnValueOnce(
      new Promise<string>((resolve) => { finish = resolve; }),
    );
    const [emit] = vi.mocked(bridge.subscribeLocalDeployProgress!).mock.calls[0];
    const report = (percent: number | null) => act(() => emit({
      kind: "download",
      stage: "cli-download",
      message: "Downloaded 12345 bytes",
      percent,
    }));
    fireEvent.click(initialize);
    const progress = screen.getByRole("progressbar", { name });
    expect(progress).toHaveTextContent(/^0%$/);
    report(42.7);
    report(null);
    expect(progress).toHaveTextContent(/^42%$/);
    expect(progress).toHaveAttribute("aria-valuenow", "42");
    expect(screen.queryByTestId("local-deploy-stages")).not.toBeInTheDocument();
    expect(screen.queryByText(/cli-download|Downloaded .* bytes/)).not.toBeInTheDocument();
    report(100);
    expect(progress).toHaveTextContent(/^99%$/);
    await act(async () => finish("/Users/test/.local/bin/botseat"));
    report(100);
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    expect(screen.queryByTestId("local-deploy-stages")).not.toBeInTheDocument();
    expect(screen.queryByText(/cli-download|Downloaded .* bytes/)).not.toBeInTheDocument();
    expect(bridge.localDeployEnsureCli).toHaveBeenCalledTimes(1);
    expect(bridge.localDeployEngines).toHaveBeenCalledTimes(2);
    expect(bridge.localDeployStart).not.toHaveBeenCalled();
  });

  it("offers a retry without exposing initialization errors", async () => {
    const bridge = createMockBridge();
    vi.mocked(bridge.localDeployEngines!).mockResolvedValueOnce({
      cliAvailable: false,
      cliPath: "",
      cpuCores: 8,
      defaultPortAvailable: true,
      defaultInstallDir: "",
      drives: [],
      hasPendingResume: false,
    });
    vi.mocked(bridge.localDeployEnsureCli!).mockRejectedValueOnce(new Error("ASSET_VERIFICATION_FAILED"));
    render(<LocalDeployWizard embedded locale="en-US" bridge={bridge} />);
    const name = "Initialize the installation environment";
    fireEvent.click(await screen.findByRole("button", { name }));
    const error = await screen.findByText(/Couldn’t initialize the installation environment/);
    expect(screen.queryByText(/ASSET_VERIFICATION_FAILED/)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name }));
    await waitFor(() => expect(screen.queryByRole("progressbar")).not.toBeInTheDocument());
    expect(error).not.toBeInTheDocument();
    expect(bridge.localDeployEnsureCli).toHaveBeenCalledTimes(2);
  });

  it("submits local deployment and clears the password", async () => {
    const bridge = createMockBridge();
    const onConnect = vi.fn();
    render(<LocalDeployWizard locale="en-US" bridge={bridge} onDeployedConnect={onConnect} />);
    await screen.findByTestId("local-deploy-preflight");

    fireEvent.click(screen.getByRole("radio", { name: "Professional work" }));
    fireEvent.click(screen.getByRole("radio", { name: "Cloud container" }));
    const pwdInput = screen.getByLabelText(/Initial Owner Password/i) as HTMLInputElement;
    fireEvent.change(pwdInput, { target: { value: "SuperStrongPass99!" } });
    fireEvent.click(screen.getByRole("button", { name: /Start Local Deploy/i }));

    await waitFor(() => {
      expect(bridge.localDeployStart).toHaveBeenCalledWith(
        expect.objectContaining({
          engine: "native",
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

  it("maps every work mode to a backend-supported engine and sandbox without a no-sandbox target", () => {
    expect(resolveLocalDeployTarget("lightweight", "e2b", "auto")).toEqual({
      scenario: "lightweight", workMode: "lightweight", cloudProvider: null, engine: "native", sandboxProvider: "os-sandbox",
    });
    for (const containerEngine of ["auto", "external", "managed"] as const) {
      expect(resolveLocalDeployTarget("docker", "e2b", containerEngine)).toMatchObject({
        scenario: "professional", engine: containerEngine, sandboxProvider: "docker",
      });
    }
    expect(resolveLocalDeployTarget("macos-container", "e2b", "managed")).toMatchObject({
      scenario: "professional", engine: "native", sandboxProvider: "local-vm", cloudProvider: null,
    });
    for (const provider of ["e2b", "daytona", "boat", "wuying"] as const) {
      expect(resolveLocalDeployTarget("cloud", provider, "external")).toMatchObject({
        scenario: "professional", engine: "native", sandboxProvider: provider, cloudProvider: provider,
      });
    }
    expect(localDeployRaw).not.toMatch(/settingsServerSandboxNone|"none"/);
  });

  it.each([
    ["en-US", "Work scenario", "Lightweight work", "Professional work", "Dedicated bot computer", "Cloud container", "Cloud provider"],
    ["zh-CN", "使用场景", "轻量工作", "专业工作", "机器人专属电脑", "云容器", "云服务商"],
  ] as const)(
    "groups sandbox choices by work scenario in %s and reports the selection",
    async (locale, scenarioName, light, pro, computerName, cloud, providerName) => {
      const bridge = createMockBridge();
      const onWorkModeChange = vi.fn();
      render(
        <LocalDeployWizard
          embedded
          locale={locale}
          bridge={bridge}
          platform="macos"
          onWorkModeChange={onWorkModeChange}
        />,
      );
      const scenario = await screen.findByRole("radiogroup", { name: scenarioName });
      expect(within(scenario).getAllByRole("radio").map((r) => r.textContent)).toEqual([light, pro]);
      expect(within(scenario).getByRole("radio", { name: light })).toHaveAttribute("aria-checked", "true");
      expect(screen.getByTestId("local-deploy-mode-desc").textContent).not.toBe("");
      expect(screen.queryByRole("radiogroup", { name: computerName })).toBeNull();
      expect(onWorkModeChange).toHaveBeenLastCalledWith(
        expect.objectContaining({ scenario: "lightweight", engine: "native", sandboxProvider: "os-sandbox" }),
      );

      fireEvent.click(within(scenario).getByRole("radio", { name: pro }));
      const computers = screen.getByRole("radiogroup", { name: computerName });
      expect(within(computers).getAllByRole("radio")).toHaveLength(3);
      expect(within(computers).getAllByRole("radio")[0]).toHaveAttribute("aria-checked", "true");
      expect(onWorkModeChange).toHaveBeenLastCalledWith(
        expect.objectContaining({ scenario: "professional", workMode: "docker", engine: "auto", sandboxProvider: "docker" }),
      );
      const dockerDesc = screen.getByTestId("local-deploy-mode-desc").textContent;

      expect(screen.queryByRole("radiogroup", { name: providerName })).toBeNull();
      fireEvent.click(within(computers).getByRole("radio", { name: cloud }));
      expect(screen.getByTestId("local-deploy-mode-desc").textContent).not.toBe(dockerDesc);
      const providers = screen.getByRole("radiogroup", { name: providerName });
      fireEvent.click(within(providers).getByRole("radio", { name: "Daytona" }));
      expect(onWorkModeChange).toHaveBeenLastCalledWith({
        scenario: "professional", workMode: "cloud", cloudProvider: "daytona", engine: "native", sandboxProvider: "daytona",
      });
      // The raw sandbox list and the no-sandbox option are gone, even under "Advanced".
      fireEvent.click(screen.getByRole("button", { expanded: false }));
      expect(screen.queryByRole("button", { name: /^(none|docker|local-vm|e2b)$/ })).toBeNull();
      expect(screen.queryByText(/No sandbox|不使用沙箱/)).toBeNull();
    },
  );

  it("offers the macOS container on macOS only", async () => {
    const bridge = createMockBridge();
    const { unmount } = render(<LocalDeployWizard locale="en-US" bridge={bridge} platform="windows" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Professional work" }));
    const computers = screen.getByRole("radiogroup", { name: "Dedicated bot computer" });
    expect(within(computers).getAllByRole("radio").map((r) => r.textContent)).toEqual([
      "Docker",
      "Cloud container",
    ]);
    fireEvent.click(screen.getByRole("radio", { name: "Managed by BotSeat" }));
    expect(screen.getByText(/WSL2/)).not.toHaveTextContent(/macOS|Lima/);
    unmount();
    render(<LocalDeployWizard locale="en-US" bridge={bridge} platform="macos" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Professional work" }));
    expect(screen.getByRole("radio", { name: "macOS container" })).toBeInTheDocument();
  });

  it.each([
    ["Docker with the managed engine", ["Docker"], "Managed by BotSeat", { engine: "managed", sandboxProvider: "docker" }],
    ["Docker with existing Docker", ["Docker"], "Existing Docker", { engine: "external", sandboxProvider: "docker" }],
    ["the macOS container", ["macOS container"], null, { engine: "native", sandboxProvider: "local-vm" }],
    ["a Wuying cloud container", ["Cloud container", "Wuying"], null, { engine: "native", sandboxProvider: "wuying" }],
  ] as const)("deploys %s with the matching CLI target", async (_label, picks, engineLabel, expected) => {
    const bridge = createMockBridge();
    render(<LocalDeployWizard locale="en-US" bridge={bridge} platform="macos" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Professional work" }));
    for (const pick of picks) fireEvent.click(screen.getByRole("radio", { name: pick }));
    const engineGroup = screen.queryByRole("radiogroup", { name: "Runtime Engine" });
    if (engineLabel) {
      expect(within(engineGroup!).getAllByRole("radio")).toHaveLength(3);
      fireEvent.click(within(engineGroup!).getByRole("radio", { name: engineLabel }));
    } else {
      // Container engines only matter for local Docker.
      expect(engineGroup).toBeNull();
    }
    fireEvent.change(screen.getByLabelText(/Initial Owner Password/i), { target: { value: "ProWorkPass123!" } });
    fireEvent.click(screen.getByRole("button", { name: /Start Local Deploy/i }));
    await waitFor(() => {
      expect(bridge.localDeployStart).toHaveBeenCalledWith(
        expect.objectContaining({ ...expected, apiPort: 8787, ownerPassword: "ProWorkPass123!" }),
      );
    });
  });

  it("returns to the lightweight sandbox and native engine when switching back", async () => {
    const bridge = createMockBridge();
    render(<LocalDeployWizard locale="en-US" bridge={bridge} platform="windows" />);
    fireEvent.click(await screen.findByRole("radio", { name: "Professional work" }));
    fireEvent.click(screen.getByRole("radio", { name: "Managed by BotSeat" }));
    await waitFor(() => expect(bridge.localDeployEngines).toHaveBeenCalledWith(8787, true));
    fireEvent.click(screen.getByRole("radio", { name: "Lightweight work" }));
    expect(screen.queryByRole("radiogroup", { name: "Runtime Engine" })).toBeNull();
    fireEvent.change(screen.getByLabelText(/Initial Owner Password/i), { target: { value: "BackToLight1!" } });
    fireEvent.click(screen.getByRole("button", { name: /Start Local Deploy/i }));
    await waitFor(() => {
      expect(bridge.localDeployStart).toHaveBeenCalledWith(
        expect.objectContaining({ engine: "native", sandboxProvider: "os-sandbox" }),
      );
    });
  });

  function openMoreMenu() {
    const moreBtn = screen.getByTestId("local-services-more");
    fireEvent.pointerDown(moreBtn, { button: 0, ctrlKey: false });
    fireEvent.keyDown(moreBtn, { key: "Enter" });
  }

  it("shows real running state, keeps components collapsed, blocks voice-local in Enterprise and confirms purge from the overflow menu", async () => {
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
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Running");
      expect(screen.getByText(/Managed by external Docker/i)).toBeTruthy();
    });
    // Disk usage from `containers --stats` is a technical metric: it lives in the info tip.
    expect(screen.getByRole("button", { name: /Using 2\.0 GB of disk/ })).toBeTruthy();
    expect(screen.queryByText(/Using 2\.0 GB of disk/)).toBeNull();
    // Technical actions are not a button wall: no inline restart-all / diagnostics / uninstall buttons.
    expect(screen.queryByRole("button", { name: /Restart service/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Export diagnostics/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Delete everything/i })).toBeNull();
    // Primary action follows the real state: running -> Stop is offered, Start is not.
    expect(screen.getByRole("button", { name: "Stop" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();

    // Components stay collapsed until the details disclosure is opened.
    expect(screen.queryByTestId("local-service-row-worker")).toBeNull();
    expect(screen.getByTestId("local-services-details-toggle")).toHaveTextContent("3 of 3 running");
    fireEvent.click(screen.getByTestId("local-services-details-toggle"));
    expect(screen.getByTestId("local-service-row-worker")).toBeTruthy();
    expect(screen.getByTestId("local-service-row-voice-local")).toBeTruthy();
    // Friendly names instead of raw monospace service ids.
    expect(screen.getByTestId("local-service-label-worker")).toHaveTextContent("Task service");

    // Full purge lives in the overflow menu and still requires confirmation.
    openMoreMenu();
    fireEvent.click(await screen.findByRole("menuitem", { name: /Delete everything/i }));
    expect(bridge.localServerUninstall).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "Delete everything" }));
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

  it("asks before removing containers and runs restart-all from the overflow menu", async () => {
    const bridge = createMockBridge();
    render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={bridge}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Running"),
    );

    openMoreMenu();
    fireEvent.click(await screen.findByRole("menuitem", { name: /Restart service/i }));
    await waitFor(() =>
      expect(bridge.localServerLifecycle).toHaveBeenCalledWith("http://127.0.0.1:8787", "restart"),
    );

    openMoreMenu();
    fireEvent.click(
      await screen.findByRole("menuitem", {
        name: /Remove service \(keep data\)/i,
      }),
    );
    expect(bridge.localServerUninstall).not.toHaveBeenCalled();
    fireEvent.click(await screen.findByRole("button", { name: "Remove service" }));
    await waitFor(() =>
      expect(bridge.localServerUninstall).toHaveBeenCalledWith("http://127.0.0.1:8787", false),
    );
  });

  it("shows a friendly state instead of raw 'unknown' and never invents services when status fails", async () => {
    const failing = vi.fn().mockRejectedValue({
      code: "CLI_TIMEOUT",
      message: "BotSeat CLI command timed out after 15s",
    });
    const bridge = createMockBridge({
      localServerStatus: failing,
      localServerContainers: failing,
    });
    render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={bridge}
      />,
    );

    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Status unavailable"),
    );
    expect(screen.queryByText(/unknown/i)).toBeNull();
    // The failure detail is kept in the tip instead of a raw banner.
    expect(screen.getByRole("button", { name: /timed out after 15s/ })).toBeTruthy();
    // Start stays reachable so the user can recover.
    expect(screen.getByRole("button", { name: "Start" })).toBeTruthy();
    fireEvent.click(screen.getByTestId("local-services-details-toggle"));
    expect(screen.getByText("No components are running.")).toBeTruthy();
    expect(screen.queryByTestId("local-service-row-caddy")).toBeNull();
    expect(screen.queryByTestId("local-service-row-worker")).toBeNull();
  });

  it("maps unexpected CLI states and stopped stacks to plain-language labels", async () => {
    const statusWith = (state: string) =>
      vi.fn().mockResolvedValue({
        ok: true,
        exitCode: 0,
        stdout: "{}",
        stderr: "",
        json: {
          schemaVersion: 1,
          stack: { state, expectedServices: ["worker"], healthReady: false },
        },
      });
    const emptyContainers = vi.fn().mockResolvedValue({
      ok: true,
      exitCode: 0,
      stdout: "{}",
      stderr: "",
      json: { schemaVersion: 1, containers: [] },
    });
    const stopped = createMockBridge({
      localServerStatus: statusWith("stopped"),
      localServerContainers: emptyContainers,
    });
    const { unmount } = render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={stopped}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Not running"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await waitFor(() =>
      expect(stopped.localServerLifecycle).toHaveBeenCalledWith("http://127.0.0.1:8787", "start"),
    );
    // Services come from the CLI's expectedServices (real data), shown as not running.
    fireEvent.click(screen.getByTestId("local-services-details-toggle"));
    expect(screen.getByTestId("local-service-row-worker")).toBeTruthy();
    unmount();

    const weird = createMockBridge({
      localServerStatus: statusWith("exploded"),
    });
    render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={weird}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Status unavailable"),
    );
    expect(screen.queryByText("exploded", { exact: true })).toBeNull();
  });

  it("reports an unreadable install state as unavailable instead of not installed", async () => {
    const bridge = createMockBridge({
      localDeployStatus: vi.fn().mockRejectedValue({
        code: "CLI_TIMEOUT",
        message: "deploy status timed out",
      }),
    });
    render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="zh-CN"
        bridge={bridge}
        onDeploy={vi.fn()}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("无法获取状态"),
    );
    expect(screen.queryByText("未安装")).toBeNull();
    expect(screen.getByRole("button", { name: /deploy status timed out/ })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => expect(bridge.localDeployStatus).toHaveBeenCalledTimes(2));
    // The overflow menu never repeats the primary button's action.
    openMoreMenu();
    expect(await screen.findByRole("menuitem", { name: /重新部署/ })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: /刷新状态/ })).toBeNull();
  });

  it("keeps a manual refresh in the menu when a managed stack's status can't be read", async () => {
    const bridge = createMockBridge({
      localServerStatus: vi.fn().mockRejectedValue({
        code: "CLI_TIMEOUT",
        message: "status timed out",
      }),
    });
    render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="zh-CN"
        bridge={bridge}
        onDeploy={vi.fn()}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("无法获取状态"),
    );
    // Managed: Start stays the primary button, so refreshing lives in the menu.
    expect(screen.getByRole("button", { name: "启动" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "重试" })).toBeNull();
    openMoreMenu();
    fireEvent.click(await screen.findByRole("menuitem", { name: /刷新状态/ }));
    await waitFor(() => expect(bridge.localServerStatus).toHaveBeenCalledTimes(2));
  });

  it("stops polling once this is clearly not a local deployment", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const bridge = createMockBridge();
      render(
        <LocalServicesPanel
          serverUrl="http://127.0.0.1:5175"
          isEnterprise={false}
          locale="en-US"
          bridge={bridge}
        />,
      );
      await waitFor(() => expect(bridge.localDeployStatus).toHaveBeenCalledTimes(1));
      await vi.advanceTimersByTimeAsync(35_000);
      expect(bridge.localDeployStatus).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("re-checks the local service when the window returns to the foreground", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const bridge = createMockBridge();
      render(
        <LocalServicesPanel
          serverUrl="http://127.0.0.1:5175"
          isEnterprise={false}
          locale="en-US"
          bridge={bridge}
        />,
      );
      await waitFor(() => expect(bridge.localDeployStatus).toHaveBeenCalledTimes(1));
      // Polling has stopped (port mismatch), but focusing the window still re-checks.
      await vi.advanceTimersByTimeAsync(15_000);
      expect(bridge.localDeployStatus).toHaveBeenCalledTimes(1);
      window.dispatchEvent(new Event("focus"));
      await waitFor(() => expect(bridge.localDeployStatus).toHaveBeenCalledTimes(2));
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps polling through a transient not-installed stack state while still installed", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const bridge = createMockBridge({
        localServerStatus: vi.fn().mockResolvedValue({
          ok: true,
          exitCode: 0,
          stdout: "",
          stderr: "",
          json: { stack: { state: "not-installed", expectedServices: [] } },
        }),
      });
      render(
        <LocalServicesPanel
          serverUrl="http://127.0.0.1:8787"
          isEnterprise={false}
          locale="en-US"
          bridge={bridge}
        />,
      );
      await waitFor(() => expect(bridge.localServerStatus).toHaveBeenCalledTimes(1));
      await vi.advanceTimersByTimeAsync(25_000);
      expect((bridge.localServerStatus as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("confirms a successful uninstall at page level and points to Switch Server", async () => {
    let installed = true;
    const deployStatus = {
      cliAvailable: true,
      cliPath: "/Users/test/.local/bin/botseat",
      apiPort: 8787,
      sandboxProvider: "docker",
      engine: "auto",
      installDir: "/Users/test/.botseat",
      drives: [],
      busy: false,
      expectedCoreServices: ["worker"],
      hasPendingResume: false,
    };
    const bridge = createMockBridge({
      localDeployStatus: vi.fn().mockImplementation(async () => ({ ...deployStatus, installed })),
      localServerUninstall: vi.fn().mockImplementation(async () => {
        installed = false;
        return { ok: true, exitCode: 0, stdout: "{}", stderr: "" };
      }),
    });
    const onSwitchServer = vi.fn();
    render(
      <ServerSection
        api={new DemoWorkspaceApi("personal")}
        bridge={bridge}
        locale="en-US"
        isEnterprise={false}
        isHostedWeb={false}
        serverUrl="http://127.0.0.1:8787"
        settings={null}
        onSettingsChange={() => {}}
        onNavigateTab={() => {}}
        onSwitchServer={onSwitchServer}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Running"),
    );
    openMoreMenu();
    fireEvent.click(
      await screen.findByRole("menuitem", { name: /Remove service \(keep data\)/i }),
    );
    fireEvent.click(await screen.findByRole("button", { name: "Remove service" }));

    const notice = await screen.findByTestId("settings-server-uninstalled");
    expect(notice).toHaveTextContent("BotSeat was removed from this computer. Your data was kept.");
    await waitFor(() => expect(screen.queryByTestId("local-services-panel")).toBeNull());
    const switchButtons = screen.getAllByRole("button", { name: "Switch Server" });
    fireEvent.click(switchButtons[switchButtons.length - 1]);
    expect(onSwitchServer).toHaveBeenCalled();
  });

  it("shows the local service section only for a BotSeat deployed on this computer", async () => {
    // Installed, and connected to its own loopback address and port: shown.
    const installed = createMockBridge();
    const shown = render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={installed}
      />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("local-services-status")).toHaveTextContent("Running"),
    );
    expect(screen.getByRole("switch", { name: "Start the local service at login" })).toBeTruthy();
    expect(screen.getByRole("switch", { name: "Stop the local service when quitting BotSeat" })).toBeTruthy();
    // The desktop-app preference moved to Settings → General.
    expect(screen.queryByRole("switch", { name: "Automatically start the BotSeat client at login" })).toBeNull();
    shown.unmount();

    // Installed, but the app is connected to another local port: hidden entirely.
    const mismatch = createMockBridge();
    const second = render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:5175"
        isEnterprise={false}
        locale="en-US"
        bridge={mismatch}
        onDeploy={vi.fn()}
      />,
    );
    await waitFor(() => expect(mismatch.localDeployStatus).toHaveBeenCalled());
    await new Promise((r) => setTimeout(r, 0));
    expect(second.container.innerHTML).toBe("");
    expect(mismatch.localServerStatus).not.toHaveBeenCalled();
    second.unmount();

    // Nothing installed on this computer: hidden (deploying lives in Switch server → sign-in).
    const notInstalled = createMockBridge({
      localDeployStatus: vi.fn().mockResolvedValue({
        cliAvailable: false,
        cliPath: "",
        installed: false,
        apiPort: 8787,
        sandboxProvider: "os-sandbox",
        engine: "native",
        installDir: "",
        drives: [],
        busy: false,
        expectedCoreServices: ["worker"],
      }),
    });
    const third = render(
      <LocalServicesPanel
        serverUrl="http://127.0.0.1:8787"
        isEnterprise={false}
        locale="en-US"
        bridge={notInstalled}
        onDeploy={vi.fn()}
      />,
    );
    await waitFor(() => expect(notInstalled.localDeployStatus).toHaveBeenCalled());
    await new Promise((r) => setTimeout(r, 0));
    expect(third.container.innerHTML).toBe("");
    third.unmount();

    // Remote server: hidden, and no local commands are run.
    const remote = createMockBridge();
    const fourth = render(
      <LocalServicesPanel
        serverUrl="https://botseat.example.com"
        isEnterprise={false}
        locale="en-US"
        bridge={remote}
      />,
    );
    expect(fourth.container.innerHTML).toBe("");
    expect(remote.localDeployStatus).not.toHaveBeenCalled();
    expect(remote.localServerStatus).not.toHaveBeenCalled();
  });

  it("leads resources with a preset segmented control and keeps raw numbers under Custom", async () => {
    const bridge = createMockBridge();

    render(<ResourcesSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);
    await waitFor(() => {
      expect(bridge.localServerResourcesGet).toHaveBeenCalled();
      // 4g / 3g / 2 CPU / 4 tasks is not one of the presets -> Custom is selected.
      expect(screen.getByRole("radio", { name: "Custom" })).toBeChecked();
    });
    // Raw concurrency input is collapsed by default.
    expect(screen.queryByLabelText(/Tasks at once/i)).toBeNull();
    expect(screen.queryByRole("button", { name: "Apply" })).toBeNull();

    fireEvent.click(screen.getByRole("radio", { name: "Performance" }));
    expect(screen.getByRole("radio", { name: "Performance" })).toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Apply" }));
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

    fireEvent.click(screen.getByTestId("resources-custom-toggle"));
    expect((screen.getByLabelText(/Tasks at once/i) as HTMLInputElement).value).toBe("8");
  });

  it("does not show placeholder quota values when resources cannot be read", async () => {
    const bridge = createMockBridge({
      localServerResourcesGet: vi.fn().mockResolvedValue({
        ok: false,
        exitCode: 1,
        stdout: "",
        stderr: "manifest missing",
      }),
    });
    render(<ResourcesSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);
    await screen.findByText("Couldn't read the current settings.");
    expect(screen.queryByRole("radiogroup")).toBeNull();
    expect(screen.queryByDisplayValue("4")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(bridge.localServerResourcesGet).toHaveBeenCalledTimes(2));
  });

  it("submits the real LocalProxyUpdate schema and shows friendly probe results", async () => {
    const bridge = createMockBridge();
    render(<ProxySection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByText(/Password saved/i)).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: /Test connection/i }));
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
      expect(screen.getByText("Proxy server")).toBeTruthy();
    });
    // Bypass list & apply-to switches live under the Advanced disclosure.
    expect(screen.queryByLabelText(/Use for the BotSeat service/i)).toBeNull();
    fireEvent.click(screen.getByTestId("proxy-advanced-toggle"));
    expect(screen.getByRole("switch", { name: /Use for the BotSeat service/i })).toBeTruthy();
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
    render(
      <RemoteAccessSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />,
    );

    await waitFor(() => expect(bridge.tailscaleStatus).toHaveBeenCalled());
    expect(screen.getByTestId("remote-access-status")).toHaveTextContent("Off");
    // Node / URL / certificate details are collapsed into the Details disclosure.
    expect(screen.queryByText("mac.tailnet.ts.net")).toBeNull();
    fireEvent.click(screen.getByTestId("remote-access-details-toggle"));
    await waitFor(() => {
      expect(screen.getByText("mac.tailnet.ts.net")).toBeTruthy();
      expect(screen.getByText("https://mac.tailnet.ts.net")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "Turn on" }));
    await waitFor(() => {
      expect(bridge.tailscaleEnable).toHaveBeenCalledWith("http://127.0.0.1:8787", 443);
    });
  });

  it("never shows remote access as Off when the route is broken or the status is unknown", async () => {
    const tailscaleJson = (json: Record<string, unknown>) =>
      vi.fn().mockResolvedValue({ ok: false, exitCode: 2, stdout: "", stderr: "", json });
    const degraded = createMockBridge({
      tailscaleStatus: tailscaleJson({
        online: true,
        dnsName: "mac.tailnet.ts.net",
        ownership: "botseat",
        healthy: false,
        issue: "Serve target is not answering",
      }),
    });
    const first = render(
      <RemoteAccessSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={degraded} />,
    );
    await waitFor(() =>
      expect(screen.getByTestId("remote-access-status")).toHaveTextContent("Needs attention"),
    );
    expect(screen.getByText("Serve target is not answering")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Turn off" })).toBeTruthy();
    first.unmount();

    let resolveStatus: (value: unknown) => void = () => {};
    const pending = createMockBridge({
      tailscaleStatus: vi.fn().mockReturnValue(new Promise((r) => (resolveStatus = r))),
    });
    const second = render(
      <RemoteAccessSection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={pending} />,
    );
    expect(screen.getByTestId("remote-access-status")).toHaveTextContent("Checking");
    resolveStatus({ ok: false, exitCode: 1, stdout: "", stderr: "tailscale not found", json: null });
    await waitFor(() =>
      expect(screen.getByTestId("remote-access-status")).toHaveTextContent("Unavailable"),
    );
    second.unmount();
  });

  it("explains that System falls back to Off when no system proxy is configured", async () => {
    const bridge = createMockBridge({
      detectSystemProxy: vi.fn().mockResolvedValue({
        enabled: false,
        protocol: "http",
        host: "",
        port: 0,
        noProxy: "",
      }),
    });
    render(<ProxySection serverUrl="http://127.0.0.1:8787" locale="en-US" bridge={bridge} />);
    fireEvent.click(await screen.findByRole("radio", { name: "System" }));
    expect(await screen.findByText(/No system proxy is set/)).toBeTruthy();
    expect(screen.getByRole("radio", { name: "Off" })).toBeChecked();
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

    expect(await screen.findByText("你的服务器与桌面端 0.1.0 匹配。")).toBeVisible();
    expect(screen.getByText("example.test:8787")).toBeVisible();
    expect(screen.getByText("服务器 0.1.0")).toBeVisible();
    expect(screen.getByText("桌面应用 0.1.0")).toBeVisible();
    expect(screen.getByText("检查是否有更新的桌面版本。")).toBeVisible();
    // A matching server offers no update action, as in OutcomeGo.
    expect(screen.queryByRole("button", { name: "更新" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "检查更新" }));
    expect(await screen.findByText("已是最新版本")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "开发版" }));
    expect(bridge.desktopUpdateSetTrack).toHaveBeenCalledWith("beta");
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "开发版" })).toHaveAttribute("aria-pressed", "true"),
    );
    expect(screen.getByText("除稳定版更新外，还会接收 beta.x 预发布版本。")).toBeVisible();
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
    vi.spyOn(api, "getBusyBots").mockResolvedValue({ bots: [] });
    const trigger = vi.spyOn(api, "triggerSystemUpdate");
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

    expect(await screen.findByText("The server update failed. Try again.")).toBeVisible();
    expect(screen.getByText("Server update interrupted")).toBeVisible();
    const update = screen.getByRole("button", { name: "Update" });
    expect(update).toBeEnabled();
    fireEvent.click(update);
    fireEvent.click(screen.getByRole("button", { name: "Click Again to Confirm: Update" }));
    await waitFor(() => expect(trigger).toHaveBeenCalledWith("0.1.0"));

    fireEvent.click(screen.getByRole("button", { name: "Check for Updates" }));
    expect(await screen.findByText("The update service is currently unreachable.")).toBeVisible();
    expect(screen.queryByText("You’re up to date")).toBeNull();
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
    expect(await screen.findByText("Connected server")).toBeVisible();
    expect(await screen.findByText("hub.example.test")).toBeVisible();
    expect(screen.queryByText("BotSeat Updates")).toBeNull();
    expect(screen.queryByText("Update channel")).toBeNull();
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
    fireEvent.click(await screen.findByRole("button", { name: /Check for Updates/i }));
    await waitFor(() => {
      expect(screen.getByText("Desktop 0.2.0 is available")).toBeTruthy();
      expect(screen.getByRole("button", { name: "Update desktop" })).toBeTruthy();
    });
    const updates = screen.getByTestId("settings-updates-panel");
    expect(updates.querySelectorAll(".bs-settings-group")).toHaveLength(2);
    expect(updates.querySelector(".bs-card, .bs-settings-group .bs-settings-group")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "View release notes" }));
    expect(await screen.findByText("Release notes")).toBeVisible();
    expect(screen.getByText("Version 0.2.0")).toBeVisible();
    const notes = (await screen.findByText("Highlights")).closest(".bs-markdown");
    expect(notes).toBeVisible();
    expect(bridge.desktopUpdateReleaseNotes).toHaveBeenCalledWith("0.2.0");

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
        content="Read docs at [Docs](https://docs.example.com/guide/start)"
        locale="en-US"
        appearance="light"
        bridge={bridge}
      />,
    );
    expect(screen.getByRole("link", { name: "Docs" })).toHaveAttribute(
      "href",
      "https://docs.example.com/guide/start",
    );
    expect(screen.queryByTestId("link-favicon-chips")).toBeNull();
    expect(bridge.fetchLinkFavicon).not.toHaveBeenCalled();
  });

  it("shows only locale-matching release notes in the release notes dialog and keeps update actions visible even when configured is false", async () => {
    const bilingualNotes = [
      "## English",
      "### Highlights",
      "- English feature bullet",
      "",
      "---",
      "",
      "## \u4e2d\u6587",
      "### \u91cd\u70b9\u53d8\u66f4",
      "- \u4e2d\u6587\u66f4\u65b0\u8981\u70b9",
      "",
      "---",
      "",
      "## Client Downloads / \u5ba2\u6237\u7aef\u4e0b\u8f7d",
      "| Platform | Download |",
    ].join("\n");

    const bridge = createMockBridge({
      desktopUpdateStatus: vi.fn().mockResolvedValue({
        currentVersion: "0.1.0-beta.4",
        track: "beta",
        configured: false,
        endpoint: null,
        downloadedVersion: null,
      }),
      desktopUpdateCheck: vi.fn().mockResolvedValue({
        currentVersion: "0.1.0-beta.4",
        track: "beta",
        available: true,
        version: "0.1.0-beta.5",
        pubDate: "2026-12-27T12:21:40Z",
        notes: bilingualNotes,
        notesTruncated: false,
      }),
      desktopUpdateReleaseNotes: vi.fn().mockResolvedValue({
        version: "0.1.0-beta.5",
        notes: bilingualNotes,
        url: "https://github.com/jingyi0605/BotSeat/releases/tag/v0.1.0-beta.5",
      }),
    });

    const { rerender } = render(
      <UpdatesSection
        locale="zh-CN"
        isHostedWeb={false}
        isEnterprise={false}
        serverInstanceVersion="0.1.0-beta.4"
        bridge={bridge}
      />,
    );
    await waitFor(() => expect(bridge.desktopUpdateStatus).toHaveBeenCalled());
    fireEvent.click(screen.getByRole("button", { name: "检查更新" }));
    await waitFor(() => {
      expect(screen.getByText("桌面端 0.1.0-beta.5 可用")).toBeTruthy();
      expect(screen.getByRole("button", { name: "更新桌面端" })).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "查看更新内容" }));
    expect(await screen.findByText("中文更新要点")).toBeInTheDocument();
    expect(screen.queryByText("English feature bullet")).toBeNull();
    expect(screen.queryByText(/Client Downloads/)).toBeNull();

    rerender(
      <UpdatesSection
        locale="en-US"
        isHostedWeb={false}
        isEnterprise={false}
        serverInstanceVersion="0.1.0-beta.4"
        bridge={bridge}
      />,
    );
    expect(await screen.findByText("English feature bullet")).toBeInTheDocument();
    expect(screen.queryByText("中文更新要点")).toBeNull();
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

    // Switching to professional work (local Docker) re-probes with includeContainerEngines = true
    fireEvent.click(screen.getByRole("radio", { name: "Professional work" }));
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
