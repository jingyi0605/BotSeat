import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { BrowserNetworkSection } from "../features/settings/BrowserNetworkSection";
import { CloudComputersSection } from "../features/settings/CloudComputersSection";
import { ServerSection } from "../features/settings/ServerSection";
import { hostBridge, type HostBridge } from "../lib/host-bridge";
import type { WorkspaceApi } from "../lib/api-client";
import { TooltipProvider } from "../components/ui";

describe("Spec 013.1 desktop host bridge settings UI", () => {
  it("enables and toggles 'Share this computer's connection' in BrowserNetworkSection", async () => {
    const typedBridge = hostBridge as Required<HostBridge>;
    const isDesktopSpy = vi.spyOn(typedBridge, "isDesktop", "get").mockReturnValue(true);
    const getStatusSpy = vi
      .spyOn(typedBridge, "getBrowserNetworkSharingStatus")
      .mockResolvedValue({
        supported: true,
        connected: true,
        sharingAllowed: false,
        providing: false,
        serverUrl: "http://127.0.0.1:8787",
        deploymentId: "11111111-1111-1111-1111-111111111111",
        activeStreams: 0,
        lastError: null,
      });
    const setSharingSpy = vi.spyOn(typedBridge, "setBrowserNetworkSharing").mockResolvedValue({
      supported: true,
      connected: true,
      sharingAllowed: true,
      providing: true,
      serverUrl: "http://127.0.0.1:8787",
      deploymentId: "11111111-1111-1111-1111-111111111111",
      activeStreams: 0,
      lastError: null,
    });
    const subSpy = vi.spyOn(typedBridge, "subscribeHostBridgeStatus").mockReturnValue(() => {});

    const api = {
      getBrowserNetworkSettings: vi.fn().mockResolvedValue({
        mode: "ranked",
        machineId: null,
        sourceOrder: ["server"],
        revision: 1,
        devices: [],
        runtime: { state: "server", activeMachineId: null, routeEpoch: "ep-1" },
      }),
      probeBrowserNetworkEgress: vi.fn().mockResolvedValue({ ip: "1.2.3.4", location: "US" }),
    } as unknown as WorkspaceApi;

    render(<BrowserNetworkSection api={api} locale="zh-CN" isHostedWeb={false} />);

    const checkbox = (await screen.findByLabelText("共享此电脑的网络连接")) as HTMLInputElement;
    await waitFor(() => expect(checkbox.disabled).toBe(false));
    expect(checkbox.checked).toBe(false);

    fireEvent.click(checkbox);
    await waitFor(() => expect(setSharingSpy).toHaveBeenCalledWith(true));
    await waitFor(() => expect(checkbox.checked).toBe(true));

    isDesktopSpy.mockRestore();
    getStatusSpy.mockRestore();
    setSharingSpy.mockRestore();
    subSpy.mockRestore();
  });

  it("renders enrolled relay devices in ServerSection without manual bridge add UI", async () => {
    const listMachines = vi.fn().mockResolvedValue([
      {
        machineId: "22222222-2222-2222-2222-222222222222",
        label: "Lab Mac",
        deviceKind: "desktop",
        transport: "relay",
        connected: true,
        enabled: true,
        lastSeenAt: new Date().toISOString(),
      },
    ]);

    const api = {
      listMachines,
    } as unknown as WorkspaceApi;

    const fakeBridge = {
      isDesktop: false,
      isHostedWeb: true,
    } as unknown as HostBridge;

    render(
      <TooltipProvider>
        <ServerSection
          api={api}
          bridge={fakeBridge}
          locale="zh-CN"
          isEnterprise={false}
          isHostedWeb={true}
          serverUrl="http://127.0.0.1:8787"
          settings={null}
          onSettingsChange={() => {}}
          onNavigateTab={() => {}}
        />
      </TooltipProvider>,
    );

    await waitFor(() => expect(screen.getByText("Lab Mac")).toBeTruthy());
    expect(screen.queryByRole("button", { name: "手动添加" })).toBeNull();
    expect(screen.queryByLabelText("电脑桥接地址")).toBeNull();
  });

  it("disables screen control switch and shows Linux-only hint when screenSupported is false on Linux", async () => {
    const typedBridge = hostBridge as Required<HostBridge>;
    const platformSpy = vi.spyOn(navigator, "platform", "get").mockReturnValue("Linux x86_64");
    const isDesktopSpy = vi.spyOn(typedBridge, "isDesktop", "get").mockReturnValue(true);
    const statusSpy = vi.spyOn(typedBridge, "getHostBridgeStatus").mockResolvedValue({
      machineId: "33333333-3333-3333-3333-333333333333",
      label: "Linux Workstation",
      configured: true,
      connected: true,
      spaceKind: "personal",
      error: null,
      screenSupported: false,
      screenEnabled: false,
      screenSessionState: "idle",
      screenPermissions: { screenRecording: false, accessibility: false },
      browserNetwork: {
        supported: true,
        connected: true,
        sharingAllowed: false,
        providing: false,
        serverUrl: "http://127.0.0.1:8787",
        deploymentId: null,
        activeStreams: 0,
        lastError: null,
      },
    });
    const subSpy = vi.spyOn(typedBridge, "subscribeHostBridgeStatus").mockReturnValue(() => {});

    const api = {
      listExecutionEnvironments: vi.fn().mockResolvedValue({ computers: [] }),
      getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
    } as unknown as WorkspaceApi;

    try {
      render(
        <TooltipProvider>
          <CloudComputersSection
            api={api}
            locale="zh-CN"
            isEnterprise={false}
            isHostedWeb={false}
            settings={null}
          />
        </TooltipProvider>,
      );

      const toggle = await screen.findByRole("switch", {
        name: "允许机器人控制这台电脑屏幕",
      });
      await waitFor(() => expect((toggle as HTMLButtonElement).disabled).toBe(true));
      expect(
        screen.getByText("当前桌面会话暂不支持本机屏幕控制，请切换至 X11 会话使用。"),
      ).toBeTruthy();
      expect(screen.getByTestId("local-computer-platform-badge")).toHaveTextContent("Linux");
      // Linux client must never show macOS-only permissions or Messages UI
      expect(screen.queryByRole("button", { name: "屏幕录制权限" })).toBeNull();
      expect(screen.queryByRole("button", { name: "辅助功能权限" })).toBeNull();
      expect(screen.queryByRole("switch", { name: "启用信息集成（Messages）" })).toBeNull();
    } finally {
      platformSpy.mockRestore();
      isDesktopSpy.mockRestore();
      statusSpy.mockRestore();
      subSpy.mockRestore();
    }
  });

  it("separates host bridge toggle from live screen control and hides macOS/Linux settings on Windows", async () => {
    const typedBridge = hostBridge as Required<HostBridge>;
    const platformSpy = vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    const isDesktopSpy = vi.spyOn(typedBridge, "isDesktop", "get").mockReturnValue(true);
    const machineId = "44444444-4444-4444-4444-444444444444";
    const statusSpy = vi.spyOn(typedBridge, "getHostBridgeStatus").mockResolvedValue({
      machineId,
      label: "Win11 Desk",
      configured: true,
      connected: true,
      spaceKind: "personal",
      error: null,
      screenSupported: true,
      screenEnabled: true,
      screenSessionState: "idle",
      screenPermissions: { screenRecording: true, accessibility: true },
      messagesSupported: false,
      browserNetwork: {
        supported: true,
        connected: true,
        sharingAllowed: false,
        providing: false,
        serverUrl: "http://127.0.0.1:8787",
        deploymentId: null,
        activeStreams: 0,
        lastError: null,
      },
    });
    const subSpy = vi.spyOn(typedBridge, "subscribeHostBridgeStatus").mockReturnValue(() => {});

    const patchMachine = vi.fn().mockResolvedValue({
      machineId,
      label: "Win11 Desk",
      deviceKind: "desktop",
      transport: "relay",
      connected: false,
      enabled: false,
      lastSeenAt: new Date().toISOString(),
    });
    const api = {
      listExecutionEnvironments: vi.fn().mockResolvedValue({ computers: [] }),
      getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
      listMachines: vi.fn().mockResolvedValue([
        {
          machineId,
          label: "Win11 Desk",
          deviceKind: "desktop",
          transport: "relay",
          connected: true,
          enabled: true,
          lastSeenAt: new Date().toISOString(),
        },
      ]),
      patchMachine,
    } as unknown as WorkspaceApi;

    try {
      render(
        <TooltipProvider>
          <CloudComputersSection
            api={api}
            locale="zh-CN"
            isEnterprise={false}
            isHostedWeb={false}
            settings={null}
          />
        </TooltipProvider>,
      );

      expect(screen.getByTestId("local-computer-bridge-section")).toBeTruthy();
      expect(screen.getByTestId("local-computer-screen-section")).toBeTruthy();
      expect(screen.getByTestId("local-computer-capabilities-section")).toBeTruthy();
      expect(screen.getByTestId("local-computer-platform-badge")).toHaveTextContent("Windows");

      // Windows client must strictly hide macOS & Linux settings/copy
      expect(screen.queryByRole("button", { name: "屏幕录制权限" })).toBeNull();
      expect(screen.queryByRole("button", { name: "辅助功能权限" })).toBeNull();
      expect(screen.queryByRole("switch", { name: "启用信息集成（Messages）" })).toBeNull();
      expect(screen.queryByText(/X11|Wayland|macOS/i)).toBeNull();

      const bridgeSwitch = await screen.findByRole("switch", { name: "启用本机桥接连接" });
      await waitFor(() => expect(bridgeSwitch.getAttribute("aria-checked")).toBe("true"));

      // Disabling host bridge calls patchMachine and disables live screen control with linked guidance
      fireEvent.click(bridgeSwitch);
      await waitFor(() => expect(patchMachine).toHaveBeenCalledWith(machineId, false));
      const screenSwitch = screen.getByRole("switch", {
        name: "允许机器人控制这台电脑屏幕",
      }) as HTMLButtonElement;
      await waitFor(() => expect(screenSwitch.disabled).toBe(true));
      expect(
        screen.getByText(/本机桥接已停用，请先在上方「本机连接（电脑桥接）」中重新开启/),
      ).toBeTruthy();
    } finally {
      platformSpy.mockRestore();
      isDesktopSpy.mockRestore();
      statusSpy.mockRestore();
      subSpy.mockRestore();
    }
  });

  it("shows macOS-only permissions and Messages inside local capabilities without Windows/Linux copy", async () => {
    const typedBridge = hostBridge as Required<HostBridge>;
    const platformSpy = vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    const isDesktopSpy = vi.spyOn(typedBridge, "isDesktop", "get").mockReturnValue(true);
    const machineId = "55555555-5555-5555-5555-555555555555";
    const statusSpy = vi.spyOn(typedBridge, "getHostBridgeStatus").mockResolvedValue({
      machineId,
      label: "Studio Mac",
      configured: true,
      connected: true,
      spaceKind: "personal",
      error: null,
      screenSupported: true,
      screenEnabled: false,
      screenSessionState: "idle",
      screenPermissions: { screenRecording: true, accessibility: false },
      messagesSupported: true,
      messagesEnabled: false,
      browserNetwork: {
        supported: true,
        connected: true,
        sharingAllowed: false,
        providing: false,
        serverUrl: "http://127.0.0.1:8787",
        deploymentId: null,
        activeStreams: 0,
        lastError: null,
      },
    });
    const subSpy = vi.spyOn(typedBridge, "subscribeHostBridgeStatus").mockReturnValue(() => {});

    const api = {
      listExecutionEnvironments: vi.fn().mockResolvedValue({ computers: [] }),
      getExecutionEnvironmentsTelemetry: vi.fn().mockResolvedValue({ items: [] }),
      listMachines: vi.fn().mockResolvedValue([]),
      patchMachine: vi.fn(),
    } as unknown as WorkspaceApi;

    try {
      render(
        <TooltipProvider>
          <CloudComputersSection
            api={api}
            locale="zh-CN"
            isEnterprise={false}
            isHostedWeb={false}
            settings={null}
          />
        </TooltipProvider>,
      );

      expect(screen.getByTestId("local-computer-platform-badge")).toHaveTextContent("macOS");
      expect(await screen.findByRole("button", { name: "屏幕录制权限" })).toBeTruthy();
      expect(screen.getByRole("button", { name: "辅助功能权限" })).toBeTruthy();
      expect(screen.getByRole("switch", { name: "启用信息集成（Messages）" })).toBeTruthy();
      expect(screen.queryByText(/X11|Wayland|Windows/i)).toBeNull();
    } finally {
      platformSpy.mockRestore();
      isDesktopSpy.mockRestore();
      statusSpy.mockRestore();
      subSpy.mockRestore();
    }
  });
});
