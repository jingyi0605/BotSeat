import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { readAppearance, saveAppearance } from "../lib/account-preferences";
import { openMicrophone } from "../lib/live-voice-audio";
import { selectMicrophone, setMicrophoneScope } from "../lib/microphone";
import { readPersonalSpaceName, writePersonalSpaceName } from "../lib/space-names";

describe("account preferences", () => {
  beforeEach(() => {
    const data = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => data.get(k) ?? null,
      setItem: (k: string, v: string) => data.set(k, v),
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  it("restores device settings and cached names only for their account", () => {
    const home = "https://home.test";
    const local = { theme: "dark", locale: "en-US", disableNativeGlass: true } as const;
    saveAppearance("alice", local);
    expect(readAppearance("alice")).toEqual(local);
    expect(readAppearance("bob")).toEqual({ theme: "system", locale: "zh-CN", disableNativeGlass: false });
    writePersonalSpaceName(home, "House", "alice");
    expect(readPersonalSpaceName(home, "alice")).toBe("House");
    expect(readPersonalSpaceName(home, "bob")).toBe("");
  });

  it("restores the chosen microphone when returning to an account", async () => {
    const stream = {};
    const getUserMedia = vi.fn().mockResolvedValue(stream);
    vi.stubGlobal("navigator", { mediaDevices: { getUserMedia } });
    setMicrophoneScope("alice", true);
    selectMicrophone("usb-mic");
    setMicrophoneScope("bob", true);
    selectMicrophone("headset");
    setMicrophoneScope("alice", true);
    expect(await openMicrophone()).toEqual({ stream, usedFallback: false });
    expect(getUserMedia.mock.calls[0][0].audio.deviceId).toEqual({ exact: "usb-mic" });
  });

  it("falls back for an unplugged device and respects denied access", async () => {
    const getUserMedia = vi.fn().mockRejectedValueOnce(new DOMException("missing", "OverconstrainedError"))
      .mockResolvedValueOnce({}).mockRejectedValueOnce(new DOMException("denied", "NotAllowedError"));
    vi.stubGlobal("navigator", { mediaDevices: { getUserMedia } });
    setMicrophoneScope("alice", true);
    selectMicrophone("usb-mic");
    expect((await openMicrophone()).usedFallback).toBe(true);
    expect(getUserMedia.mock.calls[0][0].audio.deviceId).toEqual({ exact: "usb-mic" });
    expect(getUserMedia.mock.calls[1][0].audio).toBe(true);
    setMicrophoneScope("bob", true);
    selectMicrophone("headset");
    await expect(openMicrophone()).rejects.toThrow("denied");
    expect(getUserMedia.mock.calls[2][0].audio.deviceId).toEqual({ exact: "headset" });
    expect(getUserMedia).toHaveBeenCalledTimes(3);
  });
});
