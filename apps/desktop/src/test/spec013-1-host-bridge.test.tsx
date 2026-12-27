import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { BrowserNetworkSection } from "../features/settings/BrowserNetworkSection";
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

  it("submits manual bridge address in ServerSection and reloads machines", async () => {
    const registerManualMachine = vi.fn().mockResolvedValue({
      machineId: "22222222-2222-2222-2222-222222222222",
      label: "Lab Mac",
      deviceKind: "desktop",
      transport: "bridge",
      bridgeUrl: "http://192.168.1.50:9100",
      connected: true,
      enabled: true,
      lastSeenAt: new Date().toISOString(),
    });
    const listMachines = vi
      .fn()
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([
        {
          machineId: "22222222-2222-2222-2222-222222222222",
          label: "Lab Mac",
          deviceKind: "desktop",
          transport: "bridge",
          bridgeUrl: "http://192.168.1.50:9100",
          connected: true,
          enabled: true,
          lastSeenAt: new Date().toISOString(),
        },
      ]);

    const api = {
      listMachines,
      registerManualMachine,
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

    // Manual bridge registration is a secondary "Add manually" action under Devices.
    fireEvent.click(screen.getByRole("button", { name: "手动添加" }));
    const input = screen.getByLabelText("电脑桥接地址") as HTMLInputElement;
    expect(input.disabled).toBe(false);
    fireEvent.change(input, { target: { value: "http://192.168.1.50:9100" } });
    fireEvent.submit(input.closest("form")!);

    await waitFor(() =>
      expect(registerManualMachine).toHaveBeenCalledWith("http://192.168.1.50:9100"),
    );
    await waitFor(() => expect(screen.getByText("Lab Mac")).toBeTruthy());
    expect(screen.getByText("已添加。")).toBeTruthy();
  });
});
