import { act, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { GeneralSection } from "../features/settings/GeneralSection";
import { useMicrophonePermission } from "../features/settings/useMicrophonePermission";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import { openMicrophone } from "../lib/live-voice-audio";

function setupMac() {
  const invoke = vi.fn();
  const query = vi.fn().mockResolvedValue({ state: "denied" });
  const getUserMedia = vi.fn();
  vi.stubGlobal("__TAURI_INTERNALS__", {
    invoke: (command: string, args: unknown) => invoke(command, args),
  });
  vi.stubGlobal("navigator", {
    platform: "MacIntel",
    permissions: { query },
    mediaDevices: {
      enumerateDevices: vi.fn().mockRejectedValue(new Error("Device unavailable")),
      getUserMedia,
    },
  });
  return { invoke, query, getUserMedia };
}

afterEach(() => vi.unstubAllGlobals());

describe("microphone permission", () => {
  it("shows macOS authorization independently of WebKit and device enumeration", async () => {
    const { invoke, query, getUserMedia } = setupMac();
    invoke
      .mockResolvedValueOnce("prompt")
      .mockResolvedValueOnce("granted")
      .mockResolvedValueOnce("denied");
    const bridge = {
      readPrefs: async () => DEFAULT_HOST_PREFS,
      openSystemSettings: vi.fn().mockResolvedValue(undefined),
    } as unknown as HostBridge;
    render(
      <TooltipProvider>
        <GeneralSection
          api={null}
          bridge={bridge}
          locale="en-US"
          appearance="light"
          accent="black"
          glassDisabled={false}
          glassBackend="liquid-glass"
          isEnterprise={false}
          isHostedWeb={false}
          serverUrl="https://botseat.example.com"
          accountName="demo"
          accountDetail="Personal"
          settings={null}
          onSettingsChange={vi.fn()}
          onChangeLocale={vi.fn()}
          onChangeAppearance={vi.fn()}
          onChangeAccent={vi.fn()}
          onToggleGlassDisabled={vi.fn()}
          onNavigateTab={vi.fn()}
        />
      </TooltipProvider>,
    );
    await screen.findByText("Not requested");
    expect(invoke.mock.calls).toEqual([["system_microphone_permission", { request: false }]]);
    fireEvent.click(screen.getByRole("button", { name: "Enable microphone" }));
    await screen.findByText("Allowed");
    expect(invoke).toHaveBeenLastCalledWith("system_microphone_permission", { request: true });
    fireEvent.focus(window);
    await screen.findByText("Blocked");
    expect(invoke).toHaveBeenLastCalledWith("system_microphone_permission", { request: false });
    expect(screen.queryByRole("button", { name: "Enable microphone" })).toBeNull();
    expect(query).not.toHaveBeenCalled();
    expect(getUserMedia).not.toHaveBeenCalled();
  });

  it("ignores a stale status read when the system dialog returns focus", async () => {
    const { invoke } = setupMac();
    let finishRead!: (state: string) => void;
    invoke.mockResolvedValueOnce("prompt").mockResolvedValueOnce("granted")
      .mockReturnValueOnce(new Promise<string>((resolve) => { finishRead = resolve; }));
    const { result } = renderHook(() => useMicrophonePermission(true));
    await act(async () => {
      const request = result.current.request();
      fireEvent.focus(window);
      await request;
    });
    await act(async () => finishRead("prompt"));
    expect(result.current.level).toBe("granted");
  });

  it("requests native access before capture and respects denial and cancellation", async () => {
    const { invoke, getUserMedia } = setupMac();
    invoke.mockResolvedValueOnce("denied").mockResolvedValue("granted");
    await expect(openMicrophone()).rejects.toMatchObject({ name: "NotAllowedError" });
    expect(invoke).toHaveBeenCalledWith("system_microphone_permission", { request: true });
    const controller = new AbortController();
    const pending = openMicrophone({ signal: controller.signal });
    controller.abort();
    await expect(pending).rejects.toMatchObject({ name: "AbortError" });
    expect(getUserMedia).not.toHaveBeenCalled();
    getUserMedia.mockResolvedValue({});
    await openMicrophone();
    expect(getUserMedia).toHaveBeenCalledTimes(1);
  });

  it("keeps browser capture on hosted macOS and distinguishes hardware errors from denial", async () => {
    const stop = vi.fn();
    const getUserMedia = vi.fn()
      .mockRejectedValueOnce(new DOMException("Missing device", "NotFoundError"))
      .mockRejectedValueOnce(new DOMException("Blocked", "NotAllowedError"))
      .mockResolvedValueOnce({ getTracks: () => [{ stop }] });
    vi.stubGlobal("navigator", { platform: "MacIntel", mediaDevices: { getUserMedia } });
    const { result } = renderHook(() => useMicrophonePermission(true));
    await act(() => result.current.request());
    expect(result.current.level).toBe("unknown");
    await act(() => result.current.request());
    expect(result.current.level).toBe("denied");
    await act(() => result.current.request());
    expect(result.current.level).toBe("granted");
    expect(stop).toHaveBeenCalledOnce();
  });
});
