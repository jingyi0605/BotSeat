import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { KeyboardSection } from "../features/settings/KeyboardSection";
import { translate } from "../i18n";
import type { HostBridge, ScreenBotShortcutStatusView } from "../lib/host-bridge";
import { DEFAULT_IN_APP_SHORTCUTS, type KeyboardShortcutsView } from "../lib/shortcuts";

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    getShortcuts: vi.fn(),
    setShortcut: vi.fn(async (_action, binding) => ({
      bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
      screenbotShortcut: binding ?? "DoubleCommand",
      recording: false,
    })),
    setShortcutRecording: vi.fn(async () => ({
      bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
      screenbotShortcut: "DoubleCommand",
      recording: false,
    })),
    setScreenBotShortcut: vi.fn(async (shortcut, watchFn) => ({
      shortcut,
      displayLabel:
        shortcut.kind === "chord"
          ? `Double${shortcut.modifier[0].toUpperCase()}${shortcut.modifier.slice(1)}`
          : shortcut.accelerator,
      mode: "tap",
      inputMonitoringGranted: true,
      watchFn,
      fnWatching: watchFn,
      screenRecordingGranted: true,
    })),
    requestInputMonitoring: vi.fn(async () => true),
    triggerScreenBotCapture: vi.fn(async () => {}),
    ...overrides,
  } as unknown as HostBridge;
}

const baseShortcuts: KeyboardShortcutsView = {
  bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
  screenbotShortcut: "DoubleCommand",
  recording: false,
};

const baseStatus: ScreenBotShortcutStatusView = {
  shortcut: { kind: "chord", modifier: "command" },
  displayLabel: "DoubleCommand",
  mode: "tap",
  inputMonitoringGranted: true,
  watchFn: false,
  fnWatching: false,
  screenRecordingGranted: true,
};

describe("KeyboardSection — minimalist ScreenBot shortcut layout", () => {
  beforeEach(() => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
  });
  afterEach(() => {
    delete document.documentElement.dataset.platform;
    vi.restoreAllMocks();
  });

  it("uses Windows accelerators without offering Mac-only listeners or permissions", async () => {
    // The entry page still carries this placeholder before host initialization.
    document.documentElement.dataset.platform = "macos";
    vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    const bridge = makeBridge();
    render(
      <TooltipProvider>
        <KeyboardSection
          bridge={bridge}
          locale="en-US"
          shortcuts={{ ...baseShortcuts, screenbotShortcut: "Ctrl+Shift+2" }}
          screenbotStatus={{
            ...baseStatus,
            shortcut: { kind: "accelerator", accelerator: "Ctrl+Shift+3" },
            displayLabel: "Ctrl+Shift+3",
            mode: "shortcut",
            watchFn: true,
          }}
          onShortcutsUpdate={vi.fn()}
          onScreenbotStatusUpdate={vi.fn()}
        />
      </TooltipProvider>,
    );
    const panel = screen.getByTestId("settings-keyboard-panel");
    expect(panel).not.toHaveTextContent(/Double |Command|Option|Fn|Input Monitoring|CmdOrCtrl/);
    expect(panel).toHaveTextContent("Ctrl+K");
    expect(panel).toHaveTextContent("Ctrl+Shift+3");
    fireEvent.click(screen.getAllByRole("button", { name: "Reset" })[0]);
    await vi.waitFor(() => expect(bridge.setShortcut).toHaveBeenCalledWith("screenbot", "Ctrl+Shift+2"));
    expect(bridge.setScreenBotShortcut).toHaveBeenCalledWith(
      { kind: "accelerator", accelerator: "Ctrl+Shift+2" }, false,
    );
    fireEvent.click(screen.getAllByRole("button", { name: "Record" })[0]);
    fireEvent.keyDown(window, { key: "8", ctrlKey: true, shiftKey: true });
    await vi.waitFor(() =>
      expect(bridge.setShortcut).toHaveBeenLastCalledWith("screenbot", "Ctrl+Shift+8"),
    );
    expect(bridge.setScreenBotShortcut).toHaveBeenLastCalledWith(
      { kind: "accelerator", accelerator: "Ctrl+Shift+8" }, false,
    );
    expect(bridge.requestInputMonitoring).not.toHaveBeenCalled();
  });

  it("collapses ScreenBot shortcut descriptions into tips icons and shows details on focus", async () => {
    const bridge = makeBridge();
    render(
      <TooltipProvider delayDuration={0}>
        <KeyboardSection
          bridge={bridge}
          locale="zh-CN"
          shortcuts={baseShortcuts}
          screenbotStatus={baseStatus}
          onShortcutsUpdate={vi.fn()}
          onScreenbotStatusUpdate={vi.fn()}
        />
      </TooltipProvider>,
    );

    const panel = screen.getByTestId("settings-keyboard-panel");
    expect(panel).toHaveTextContent(translate("zh-CN", "settingsShortcutScreenbotTitle"));
    expect(panel).toHaveTextContent(translate("zh-CN", "screenbotWatchFnLabel"));
    expect(panel).toHaveTextContent(translate("zh-CN", "screenbotInputMonitoringTitle"));

    // Descriptions and listen-mode badge are not rendered inline in the card body.
    expect(screen.queryByText(translate("zh-CN", "settingsShortcutScreenbotHint"))).toBeNull();
    expect(screen.queryByText(translate("zh-CN", "screenbotModeTap"))).toBeNull();
    expect(screen.queryByText(translate("zh-CN", "screenbotWatchFnDesc"))).toBeNull();
    expect(screen.queryByText(translate("zh-CN", "screenbotInputMonitoringGranted"))).toBeNull();

    // Focusing the ScreenBot shortcut tips icon reveals both the hint and active mode.
    const expectedShortcutTip = `${translate("zh-CN", "settingsShortcutScreenbotHint")}\n${translate("zh-CN", "screenbotModeTap")}`;
    const shortcutTipButton = screen.getByRole("button", { name: expectedShortcutTip });
    act(() => {
      shortcutTipButton.focus();
    });
    const tooltip = await screen.findByRole("tooltip");
    expect(tooltip).toHaveTextContent(translate("zh-CN", "settingsShortcutScreenbotHint"));
    expect(tooltip).toHaveTextContent(translate("zh-CN", "screenbotModeTap"));

    // Focusing the Fn dictation tips icon reveals its description.
    const fnTipButton = screen.getByRole("button", {
      name: translate("zh-CN", "screenbotWatchFnDesc"),
    });
    act(() => {
      fnTipButton.focus();
    });
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      translate("zh-CN", "screenbotWatchFnDesc"),
    );

    // Focusing the Input Monitoring tips icon reveals its granted status detail.
    const monitorTipButton = screen.getByRole("button", {
      name: translate("zh-CN", "screenbotInputMonitoringGranted"),
    });
    act(() => {
      monitorTipButton.focus();
    });
    expect(await screen.findByRole("tooltip")).toHaveTextContent(
      translate("zh-CN", "screenbotInputMonitoringGranted"),
    );
  });

  it("shows concise Grant button when Input Monitoring is not granted and updates on click", async () => {
    const bridge = makeBridge();
    const onStatusUpdate = vi.fn();
    render(
      <TooltipProvider delayDuration={0}>
        <KeyboardSection
          bridge={bridge}
          locale="en-US"
          shortcuts={baseShortcuts}
          screenbotStatus={{ ...baseStatus, inputMonitoringGranted: false, mode: "poll" }}
          onShortcutsUpdate={vi.fn()}
          onScreenbotStatusUpdate={onStatusUpdate}
        />
      </TooltipProvider>,
    );

    const grantBtn = screen.getByRole("button", {
      name: translate("en-US", "screenbotInputMonitoringBtn"),
    });
    fireEvent.click(grantBtn);
    await vi.waitFor(() => {
      expect(bridge.requestInputMonitoring).toHaveBeenCalledWith(false);
      expect(onStatusUpdate).toHaveBeenCalledWith(
        expect.objectContaining({ inputMonitoringGranted: true, mode: "tap" }),
      );
    });
  });
});
