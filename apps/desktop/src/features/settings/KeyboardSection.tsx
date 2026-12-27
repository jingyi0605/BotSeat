import { useEffect, useState } from "react";
import { ShieldAlert } from "lucide-react";
import { Badge, Banner, Button, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import {
  formatDesktopError,
  type HostBridge,
  type ScreenBotShortcutStatusView,
} from "../../lib/host-bridge";
import {
  DEFAULT_IN_APP_SHORTCUTS,
  detectShortcutPlatform,
  formatBindingForDisplay,
  formatKeyboardEventToBinding,
  type KeyboardShortcutsView,
} from "../../lib/shortcuts";
import type { Locale } from "../../lib/theme";
import { SectionLabel, SettingsGroup, SettingsRow } from "./SettingsUi";

const SHORTCUT_LABEL_KEYS: Record<string, AppMessageKey> = {
  globalSearch: "shortcutGlobalSearch",
  toggleSidebar: "shortcutToggleSidebar",
  toggleInspector: "shortcutToggleInspector",
  quickCapture: "captureTitle",
  newChat: "shortcutNewChat",
  openSettings: "shortcutOpenSettings",
  stopActiveBranch: "shortcutStopActiveBranch",
  dictation: "shortcutDictation",
  prevBot: "shortcutPrevBot",
  nextBot: "shortcutNextBot",
};

export interface KeyboardSectionProps {
  bridge: HostBridge;
  locale: Locale;
  shortcuts: KeyboardShortcutsView | null;
  screenbotStatus: ScreenBotShortcutStatusView | null;
  onShortcutsUpdate: (next: KeyboardShortcutsView) => void;
  onScreenbotStatusUpdate: (next: ScreenBotShortcutStatusView) => void;
  onRecordingChange?: (recording: boolean) => void;
}

export function KeyboardSection({
  bridge,
  locale,
  shortcuts,
  screenbotStatus,
  onShortcutsUpdate,
  onScreenbotStatusUpdate,
  onRecordingChange,
}: KeyboardSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [recordingAction, setRecordingAction] = useState<string | null>(null);
  const [shortcutError, setShortcutError] = useState<string | null>(null);
  const fnDictationOn = shortcuts?.bindings.dictation === "Fn";

  const platform = detectShortcutPlatform();
  const isMac = platform === "macos";
  const watchFn = isMac && Boolean(screenbotStatus?.watchFn);
  const defaultScreenbotKey = isMac ? "DoubleCommand" : "Ctrl+Shift+2";

  useEffect(() => {
    if (!recordingAction) return;
    const onKeyDown = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        setRecordingAction(null);
        onRecordingChange?.(false);
        void bridge.setShortcutRecording(false);
        return;
      }
      const combo = formatKeyboardEventToBinding(event, platform);
      if (!combo) return;
      if (recordingAction === "screenbot" && bridge.setScreenBotShortcut) {
        void bridge
          .setScreenBotShortcut(
            { kind: "accelerator", accelerator: combo },
            watchFn,
          )
          .then(async (nextStatus) => {
            onScreenbotStatusUpdate(nextStatus);
            const nextShortcuts = await bridge.setShortcut("screenbot", nextStatus.displayLabel);
            onShortcutsUpdate(nextShortcuts);
            setShortcutError(null);
            setRecordingAction(null);
            onRecordingChange?.(false);
            void bridge.setShortcutRecording(false);
          })
          .catch((err) => {
            setShortcutError(formatDesktopError(err, t("settingsShortcutErrorHeading")));
          });
        return;
      }
      void bridge
        .setShortcut(recordingAction, combo)
        .then((next) => {
          onShortcutsUpdate(next);
          setShortcutError(null);
          setRecordingAction(null);
          onRecordingChange?.(false);
          void bridge.setShortcutRecording(false);
        })
        .catch((err) => {
          setShortcutError(err instanceof Error ? err.message : String(err));
        });
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [
    recordingAction,
    bridge,
    onShortcutsUpdate,
    onScreenbotStatusUpdate,
    onRecordingChange,
    platform,
    watchFn,
  ]);

  if (!shortcuts) return null;

  const screenbotKey = screenbotStatus?.displayLabel ?? shortcuts.screenbotShortcut;
  const unsupportedChord = !isMac && (screenbotStatus
    ? screenbotStatus.shortcut.kind === "chord"
    : screenbotKey.startsWith("Double"));
  const screenbotLabel = unsupportedChord
    ? t("settingsShortcutUnbound")
    : formatBindingForDisplay(screenbotKey, platform);
  const screenbotModeLabel = screenbotStatus?.mode && !unsupportedChord
    ? isMac && screenbotStatus.mode === "tap"
      ? t("screenbotModeTap")
      : isMac && screenbotStatus.mode === "poll"
        ? t("screenbotModePoll")
        : t("screenbotModeShortcut")
    : null;
  const screenbotShortcutTip = screenbotModeLabel
    ? `${t("settingsShortcutScreenbotHint")}\n${screenbotModeLabel}`
    : t("settingsShortcutScreenbotHint");

  return (
    <div data-testid="settings-keyboard-panel">
      {shortcutError ? (
        <div className="mb-4">
          <Banner
            tone="danger"
            heading={t("settingsShortcutErrorHeading")}
            icon={<ShieldAlert strokeWidth={1.75} />}
          >
            {shortcutError}
          </Banner>
        </div>
      ) : null}

      {/* ScreenBot Global Shortcut */}
      <SectionLabel>{t("settingsKeyboardScreenbotSection")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          stackControl
          title={t("settingsShortcutScreenbotTitle")}
          tip={screenbotShortcutTip}
          control={
            <div className="flex flex-wrap items-center gap-2">
              <kbd className="bs-kbd">
                {recordingAction === "screenbot" ? t("settingsShortcutRecording") : screenbotLabel}
              </kbd>
              <Button
                variant={recordingAction === "screenbot" ? "primary" : "secondary"}
                size="xs"
                onClick={() => {
                  setShortcutError(null);
                  const next = recordingAction === "screenbot" ? null : "screenbot";
                  setRecordingAction(next);
                  onRecordingChange?.(Boolean(next));
                  void bridge.setShortcutRecording(Boolean(next));
                }}
              >
                {recordingAction === "screenbot" ? t("cancel") : t("settingsShortcutRecordBtn")}
              </Button>
              <Button
                variant="ghost"
                size="xs"
                onClick={() => {
                  setShortcutError(null);
                  const defaultPayload = isMac
                    ? ({ kind: "chord", modifier: "command" } as const)
                    : ({ kind: "accelerator", accelerator: defaultScreenbotKey } as const);
                  if (bridge.setScreenBotShortcut) {
                    void bridge
                      .setScreenBotShortcut(defaultPayload, watchFn)
                      .then(async (nextStatus) => {
                        onScreenbotStatusUpdate(nextStatus);
                        const nextShortcuts = await bridge.setShortcut(
                          "screenbot",
                          defaultScreenbotKey,
                        );
                        onShortcutsUpdate(nextShortcuts);
                      })
                      .catch((err) =>
                        setShortcutError(
                          formatDesktopError(err, t("settingsShortcutErrorHeading")),
                        ),
                      );
                    return;
                  }
                  void bridge
                    .setShortcut("screenbot", defaultScreenbotKey)
                    .then(onShortcutsUpdate)
                    .catch((err) =>
                      setShortcutError(
                        formatDesktopError(err, t("settingsShortcutErrorHeading")),
                      ),
                    );
                }}
              >
                {t("settingsShortcutReset")}
              </Button>
              <Button
                variant="secondary"
                size="xs"
                onClick={() => {
                  setShortcutError(null);
                  void bridge.triggerScreenBotCapture?.().catch((err) =>
                    setShortcutError(formatDesktopError(err, t("screenbotDeliveryFailed"))),
                  );
                }}
              >
                {t("screenbotTriggerTestBtn")}
              </Button>
            </div>
          }
        />

        {isMac && screenbotStatus ? (
          <>
            <div className="border-t border-[var(--border-hairline)] py-3">
              <div className="flex flex-wrap gap-1.5">
                {(
                  [
                    [{ kind: "chord", modifier: "command" }, t("screenbotShortcutChordCmd")],
                    [{ kind: "chord", modifier: "option" }, t("screenbotShortcutChordOpt")],
                    [{ kind: "chord", modifier: "shift" }, t("screenbotShortcutChordShift")],
                    [{ kind: "chord", modifier: "control" }, t("screenbotShortcutChordCtrl")],
                    [
                      { kind: "accelerator", accelerator: "Ctrl+Shift+2" },
                      t("screenbotShortcutWinDefault"),
                    ],
                  ] as const
                ).map(([preset, label]) => (
                  <Button
                    key={label}
                    size="xs"
                    variant={
                      (preset.kind === "chord" &&
                        screenbotStatus.shortcut.kind === "chord" &&
                        screenbotStatus.shortcut.modifier === preset.modifier) ||
                      (preset.kind === "accelerator" &&
                        screenbotStatus.shortcut.kind === "accelerator" &&
                        screenbotStatus.shortcut.accelerator === preset.accelerator)
                        ? "primary"
                        : "secondary"
                    }
                    onClick={() => {
                      setShortcutError(null);
                      void bridge
                        .setScreenBotShortcut?.({ ...preset }, screenbotStatus.watchFn)
                        .then((next) => {
                          if (next) onScreenbotStatusUpdate(next);
                        })
                        .catch((err) =>
                          setShortcutError(
                            formatDesktopError(err, t("settingsShortcutErrorHeading")),
                          ),
                        );
                    }}
                  >
                    {label}
                  </Button>
                ))}
              </div>
            </div>

            <SettingsRow
              title={t("screenbotWatchFnLabel")}
              tip={t("screenbotWatchFnDesc")}
              control={
                <Switch
                  checked={screenbotStatus.watchFn}
                  ariaLabel={t("screenbotWatchFnLabel")}
                  onCheckedChange={(checked) => {
                    setShortcutError(null);
                    void bridge
                      .setScreenBotShortcut?.(screenbotStatus.shortcut, checked)
                      .then((next) => {
                        if (next) onScreenbotStatusUpdate(next);
                      })
                      .catch((err) =>
                        setShortcutError(
                          formatDesktopError(err, t("settingsShortcutErrorHeading")),
                        ),
                      );
                  }}
                />
              }
            />

            <SettingsRow
              title={t("screenbotInputMonitoringTitle")}
              tip={
                screenbotStatus.inputMonitoringGranted
                  ? t("screenbotInputMonitoringGranted")
                  : t("screenbotInputMonitoringNeeded")
              }
              control={
                screenbotStatus.inputMonitoringGranted ? (
                  <Badge tone="success" size="sm" dot>
                    {t("settingsMicAccessAllowed")}
                  </Badge>
                ) : (
                  <Button
                    size="xs"
                    variant="secondary"
                    onClick={() => {
                      void bridge.requestInputMonitoring?.(false).then((granted) => {
                        onScreenbotStatusUpdate({
                          ...screenbotStatus,
                          inputMonitoringGranted: granted,
                          mode: granted ? "tap" : screenbotStatus.mode,
                        });
                      });
                    }}
                  >
                    {t("screenbotInputMonitoringBtn")}
                  </Button>
                )
              }
            />
          </>
        ) : null}
      </SettingsGroup>

      {/* In-App Shortcuts */}
      <SectionLabel>{t("settingsKeyboardInAppSection")}</SectionLabel>
      <SettingsGroup>
        {Object.keys(DEFAULT_IN_APP_SHORTCUTS).map((action) => {
          const isRecording = recordingAction === action;
          const label = SHORTCUT_LABEL_KEYS[action] ? t(SHORTCUT_LABEL_KEYS[action]) : action;
          const raw = shortcuts.bindings[action];
          const binding = !isMac && raw === "Fn" ? "" : formatBindingForDisplay(raw, platform);
          return (
            <SettingsRow
              key={action}
              title={label}
              control={
                <div className="flex items-center gap-2">
                  <kbd className="bs-kbd">
                    {isRecording ? t("settingsShortcutRecording") : binding || t("settingsShortcutUnbound")}
                  </kbd>
                  <Button
                    variant={isRecording ? "primary" : "secondary"}
                    size="xs"
                    onClick={() => {
                      setShortcutError(null);
                      const next = isRecording ? null : action;
                      setRecordingAction(next);
                      onRecordingChange?.(Boolean(next));
                      void bridge.setShortcutRecording(Boolean(next));
                    }}
                  >
                    {isRecording ? t("cancel") : t("settingsShortcutRecordBtn")}
                  </Button>
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() => {
                      setShortcutError(null);
                      void bridge
                        .setShortcut(action, DEFAULT_IN_APP_SHORTCUTS[action])
                        .then(onShortcutsUpdate)
                        .catch((err) =>
                          setShortcutError(err instanceof Error ? err.message : String(err)),
                        );
                    }}
                  >
                    {t("settingsShortcutReset")}
                  </Button>
                </div>
              }
            />
          );
        })}

        {isMac ? (
          <SettingsRow
            title={t("settingsKeyboardFnDictationTitle")}
            description={
              <>
                {fnDictationOn ? t("settingsFnDictationOnDesc") : t("settingsKeyboardFnDictationDesc")}
                {"\n"}
                {t("settingsFnDictationGlobeHint")}
              </>
            }
            control={
              <div className="flex items-center gap-2" data-testid="fn-dictation">
                {fnDictationOn ? (
                  <Badge tone="success" size="sm" dot>
                    {t("settingsFnDictationOn")}
                  </Badge>
                ) : null}
                <Button
                  variant="secondary"
                  size="xs"
                  onClick={() => {
                    setShortcutError(null);
                    void bridge
                      .setShortcut(
                        "dictation",
                        fnDictationOn ? DEFAULT_IN_APP_SHORTCUTS.dictation : "Fn",
                      )
                      .then(onShortcutsUpdate)
                      .catch((err) =>
                        setShortcutError(err instanceof Error ? err.message : String(err)),
                      );
                  }}
                >
                  {fnDictationOn ? t("settingsFnDictationUseShortcut") : t("settingsFnDictationUseFn")}
                </Button>
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => void bridge.openSystemSettings?.("keyboard").catch(() => undefined)}
                >
                  {t("settingsFnDictationKeyboardSettings")}
                </Button>
              </div>
            }
          />
        ) : null}
      </SettingsGroup>
    </div>
  );
}
