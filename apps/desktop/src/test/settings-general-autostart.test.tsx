import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { GeneralSection } from "../features/settings/GeneralSection";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

function renderGeneral(bridgeOverrides: Partial<HostBridge>, isHostedWeb = false) {
  const bridge = {
    isDesktop: !isHostedWeb,
    isHostedWeb,
    readPrefs: async () => DEFAULT_HOST_PREFS,
    writePrefs: async (patch: object) => ({ ...DEFAULT_HOST_PREFS, ...patch }),
    ...bridgeOverrides,
  } as unknown as HostBridge;
  render(
    <TooltipProvider>
      <GeneralSection
        api={new DemoWorkspaceApi("personal")}
        bridge={bridge}
        locale="zh-CN"
        appearance="light"
        accent="black"
        glassDisabled={false}
        glassBackend="liquid-glass"
        isEnterprise={false}
        isHostedWeb={isHostedWeb}
        // A remote server: the desktop preference must not depend on a local deployment.
        serverUrl="https://botseat.example.com"
        accountName="demo"
        accountDetail="个人"
        settings={null}
        onSettingsChange={() => {}}
        onChangeLocale={() => {}}
        onChangeAppearance={() => {}}
        onChangeAccent={() => {}}
        onToggleGlassDisabled={() => {}}
        onNavigateTab={() => {}}
      />
    </TooltipProvider>,
  );
  return bridge;
}

describe("Settings → General: start the BotSeat client at login", () => {
  it("lives on General for any server and saves both switches", async () => {
    const desktopAutostartSet = vi
      .fn()
      .mockResolvedValueOnce({ enabled: true, minimizedToTray: false, supported: true })
      .mockResolvedValueOnce({ enabled: true, minimizedToTray: true, supported: true });
    renderGeneral({
      desktopAutostartGet: vi
        .fn()
        .mockResolvedValue({ enabled: false, minimizedToTray: false, supported: true }),
      desktopAutostartSet,
    });

    const toggle = await screen.findByRole("switch", { name: "登录系统后自动启动 BotSeat 客户端" });
    expect(screen.queryByRole("switch", { name: "打开时最小化到托盘" })).toBeNull();
    fireEvent.click(toggle);
    await waitFor(() => expect(desktopAutostartSet).toHaveBeenCalledWith(true, false));
    const min = await screen.findByRole("switch", { name: "打开时最小化到托盘" });
    fireEvent.click(min);
    await waitFor(() => expect(desktopAutostartSet).toHaveBeenLastCalledWith(true, true));
  });

  it("shows a save failure inline", async () => {
    renderGeneral({
      desktopAutostartGet: vi
        .fn()
        .mockResolvedValue({ enabled: false, minimizedToTray: false, supported: true }),
      desktopAutostartSet: vi.fn().mockRejectedValue(new Error("launch agent denied")),
    });
    fireEvent.click(await screen.findByRole("switch", { name: "登录系统后自动启动 BotSeat 客户端" }));
    expect(await screen.findByText(/launch agent denied/)).toBeTruthy();
  });

  it("is not offered on hosted web or unsupported hosts", async () => {
    const get = vi
      .fn()
      .mockResolvedValue({ enabled: false, minimizedToTray: false, supported: true });
    renderGeneral({ desktopAutostartGet: get }, true);
    await screen.findAllByText("系统与麦克风");
    expect(get).not.toHaveBeenCalled();
    expect(screen.queryByRole("switch", { name: "登录系统后自动启动 BotSeat 客户端" })).toBeNull();
  });
});
