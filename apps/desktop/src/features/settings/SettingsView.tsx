import { useEffect, useMemo, useState, type FormEvent } from "react";
import {
  Bell,
  Bot,
  CheckCircle2,
  Cpu,
  Download,
  Droplets,
  Globe,
  Keyboard,
  Lock,
  Mic,
  Monitor,
  Moon,
  Plus,
  RefreshCw,
  Server,
  ShieldAlert,
  Sliders,
  Square,
  Sun,
  Zap,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  Card,
  Input,
  Modal,
  SegmentedControl,
  Spinner,
  Switch,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { detectPreferredAudioFormat } from "../../lib/audio-recorder";
import {
  formatDesktopError,
  hostBridge,
  type HostBridge,
  type ScreenBotShortcutStatusView,
} from "../../lib/host-bridge";
import {
  DEFAULT_IN_APP_SHORTCUTS,
  detectShortcutPlatform,
  formatKeyboardEventToBinding,
  type KeyboardShortcutsView,
} from "../../lib/shortcuts";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../../lib/theme";
import type {
  ModelProviderItem,
  PluginCenterSnapshot,
  SandboxMode,
  SettingsWorkspaceSnapshot,
  ToolApprovalPolicy,
  ToolCatalogMode,
} from "../../lib/types";

export type SettingsTabId =
  | "general"
  | "keyboard"
  | "computer"
  | "model"
  | "usage"
  | "voice_notes"
  | "server"
  | "tools"
  | "providers"
  | "notifications"
  | "updates";

export interface SettingsViewProps {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  enterprisePaused: boolean;
  serverUrl: string;
  enterpriseName?: string | null;
  policyState?: string;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onChangeAccent: (accent: AccentColor) => void;
  onToggleGlassDisabled: (disabled: boolean) => void;
  onShortcutsChanged?: (shortcuts: KeyboardShortcutsView) => void;
  onRecordingChange?: (recording: boolean) => void;
}

const SHORTCUT_LABEL_KEYS: Record<string, AppMessageKey> = {
  globalSearch: "shortcutGlobalSearch",
  toggleSidebar: "shortcutToggleSidebar",
  toggleInspector: "shortcutToggleInspector",
  newChat: "shortcutNewChat",
  openSettings: "shortcutOpenSettings",
  stopActiveBranch: "shortcutStopActiveBranch",
  dictation: "shortcutDictation",
  prevBot: "shortcutPrevBot",
  nextBot: "shortcutNextBot",
};

const SANDBOX_MODES: SandboxMode[] = [
  "none",
  "docker",
  "local-vm",
  "e2b",
  "daytona",
  "boat",
  "wuying",
];

/**
 * Computes visible settings tabs strictly honoring Spec 012
 * `docs/ipc-and-ui-contracts.md` §3.2 Settings Visibility Matrix:
 * - Enterprise space NEVER mounts `model` tab or model provider forms.
 * - Hosted Web NEVER mounts `keyboard` or `computer` tabs.
 */
export function getVisibleSettingsTabs(params: {
  isEnterprise: boolean;
  isHostedWeb: boolean;
}): SettingsTabId[] {
  const tabs: SettingsTabId[] = ["general"];
  if (!params.isHostedWeb) {
    tabs.push("keyboard", "computer");
  }
  if (!params.isEnterprise) {
    tabs.push("model");
  }
  tabs.push("usage", "voice_notes", "server", "tools", "providers", "notifications", "updates");
  return tabs;
}

export function SettingsView({
  api,
  bridge = hostBridge,
  locale,
  appearance,
  accent,
  glassDisabled,
  glassBackend,
  isEnterprise,
  isHostedWeb,
  enterprisePaused,
  serverUrl,
  enterpriseName,
  policyState,
  onChangeLocale,
  onChangeAppearance,
  onChangeAccent,
  onToggleGlassDisabled,
  onShortcutsChanged,
  onRecordingChange,
}: SettingsViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const visibleTabs = useMemo(
    () => getVisibleSettingsTabs({ isEnterprise, isHostedWeb }),
    [isEnterprise, isHostedWeb],
  );

  const [activeTab, setActiveTab] = useState<SettingsTabId>("general");
  const [settings, setSettings] = useState<SettingsWorkspaceSnapshot | null>(null);
  const [pluginTools, setPluginTools] = useState<PluginCenterSnapshot | null>(null);
  const [shortcuts, setShortcuts] = useState<KeyboardShortcutsView | null>(null);
  const [screenbotStatus, setScreenbotStatus] = useState<ScreenBotShortcutStatusView | null>(null);
  const [recordingAction, setRecordingAction] = useState<string | null>(null);
  const [shortcutError, setShortcutError] = useState<string | null>(null);
  const [botDockEnabled, setBotDockEnabled] = useState(false);
  const [notifyFeedback, setNotifyFeedback] = useState<string | null>(null);
  const [updateCheckMessage, setUpdateCheckMessage] = useState<string | null>(null);
  const [addModelOpen, setAddModelOpen] = useState(false);
  const [newProviderName, setNewProviderName] = useState("");
  const [newProviderUrl, setNewProviderUrl] = useState("https://api.openai.com/v1");
  const [newProviderModel, setNewProviderModel] = useState("gpt-5.2");
  const [loading, setLoading] = useState(false);

  const audioFormat = useMemo(() => detectPreferredAudioFormat(), []);

  useEffect(() => {
    if (!visibleTabs.includes(activeTab)) {
      setActiveTab("general");
    }
  }, [activeTab, visibleTabs]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    const loadAll = async () => {
      try {
        const [ws, plugins, sc, sbStatus, prefs] = await Promise.all([
          api ? api.getSettingsWorkspace() : Promise.resolve(null),
          api ? api.getPluginCenter().catch(() => null) : Promise.resolve(null),
          !isHostedWeb ? bridge.getShortcuts().catch(() => null) : Promise.resolve(null),
          !isHostedWeb
            ? (bridge.getScreenBotShortcutStatus?.().catch(() => null) ?? Promise.resolve(null))
            : Promise.resolve(null),
          bridge.readPrefs().catch(() => null),
        ]);
        if (!cancelled) {
          if (ws) setSettings(ws);
          if (plugins) setPluginTools(plugins);
          if (sc) setShortcuts(sc);
          if (sbStatus) setScreenbotStatus(sbStatus);
          if (prefs && typeof prefs.botdockEnabled === "boolean") {
            setBotDockEnabled(prefs.botdockEnabled);
          }
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    };
    void loadAll();
    return () => {
      cancelled = true;
    };
  }, [api, bridge, isHostedWeb]);

  // Capture key combination while recording an in-app or ScreenBot shortcut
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
      const combo = formatKeyboardEventToBinding(event);
      if (!combo) return;
      void bridge
        .setShortcut(recordingAction, combo)
        .then((next) => {
          setShortcuts(next);
          setShortcutError(null);
          setRecordingAction(null);
          onRecordingChange?.(false);
          void bridge.setShortcutRecording(false);
          onShortcutsChanged?.(next);
        })
        .catch((err) => {
          setShortcutError(err instanceof Error ? err.message : String(err));
        });
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recordingAction, bridge, onShortcutsChanged, onRecordingChange]);

  const tabMeta: Record<SettingsTabId, { label: string; icon: typeof Sliders }> = {
    general: { label: t("settingsTabGeneral"), icon: Sliders },
    keyboard: { label: t("settingsTabKeyboard"), icon: Keyboard },
    computer: { label: t("settingsTabComputer"), icon: Monitor },
    model: { label: t("settingsTabModel"), icon: Bot },
    usage: { label: t("settingsTabUsage"), icon: Cpu },
    voice_notes: { label: t("settingsTabVoiceNotes"), icon: Mic },
    server: { label: t("settingsTabServer"), icon: Server },
    tools: { label: t("settingsTabTools"), icon: Zap },
    providers: { label: t("settingsTabProviders"), icon: Globe },
    notifications: { label: t("settingsTabNotifications"), icon: Bell },
    updates: { label: t("settingsTabUpdates"), icon: Download },
  };

  const handleAddCustomModel = async (e: FormEvent) => {
    e.preventDefault();
    if (!api || isEnterprise || !newProviderName.trim()) return;
    const next = await api.saveModelProvider({
      id: `mp-custom-${Date.now()}`,
      name: newProviderName.trim(),
      presetKey: "custom",
      baseUrl: newProviderUrl.trim(),
      defaultModel: newProviderModel.trim(),
      thinkingLevel: "medium",
      enabled: true,
      lastTestedStatus: null,
    });
    setSettings(next);
    setNewProviderName("");
    setAddModelOpen(false);
  };

  const handleToggleBotDock = (checked: boolean) => {
    setBotDockEnabled(checked);
    void bridge.writePrefs({ botdockEnabled: checked });
    void bridge.setBotDockEnabled?.(checked).catch(() => {});
  };

  const handleTestNotification = async () => {
    const result = await bridge.showNotification({
      channelId: "chan-settings-test",
      title: t("appName"),
      body: t("settingsNotificationsEnableDesc"),
      forceWhenFocused: true,
    });
    if (result.shown) {
      setNotifyFeedback(t("settingsNotifyDelivered"));
    } else if (result.suppressedReason === "throttled_5s") {
      setNotifyFeedback(t("settingsNotifyThrottled"));
    } else if (result.suppressedReason === "permission_denied") {
      setNotifyFeedback(t("settingsNotifyPermissionDenied"));
    } else if (result.suppressedReason === "unsupported") {
      setNotifyFeedback(t("settingsNotifyUnsupported"));
    } else {
      setNotifyFeedback(`${t("settingsNotifyFailedPrefix")} ${result.suppressedReason ?? "unknown"}`);
    }
  };

  if (loading && !settings) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{t("loading")}</span>
      </div>
    );
  }

  const defaultScreenbotKey =
    detectShortcutPlatform() === "macos" ? "DoubleCommand" : "Ctrl+Shift+2";

  return (
    <div className="flex-1 min-h-0 flex flex-col md:flex-row overflow-hidden">
      {/* Left Settings Section Navigation */}
      <nav
        aria-label={t("navSettings")}
        className="md:w-[210px] shrink-0 border-b md:border-b-0 md:border-r border-[var(--border-hairline)] p-3 overflow-x-auto md:overflow-y-auto flex md:flex-col gap-1"
      >
        {visibleTabs.map((tabId) => {
          const Icon = tabMeta[tabId].icon;
          const active = activeTab === tabId;
          return (
            <button
              key={tabId}
              type="button"
              data-testid={`settings-tab-${tabId}`}
              onClick={() => setActiveTab(tabId)}
              className={`shrink-0 h-8 px-2.5 rounded-[var(--radius-sm)] flex items-center gap-2 text-body-sm transition-colors cursor-pointer ${
                active
                  ? "bg-[var(--bg-surface-active)] text-[var(--text-primary)] font-medium"
                  : "text-[var(--text-secondary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)]"
              }`}
            >
              <Icon className="w-4 h-4 shrink-0" strokeWidth={1.75} />
              <span className="truncate">{tabMeta[tabId].label}</span>
            </button>
          );
        })}
      </nav>

      {/* Right Active Section Body */}
      <div className="flex-1 min-w-0 overflow-y-auto p-6">
        <div className="max-w-[740px] mx-auto space-y-5">
          {/* 1. GENERAL */}
          {activeTab === "general" && (
            <>
              <Card className="p-5 space-y-4">
                <div className="flex items-center justify-between gap-2">
                  <h2 className="text-h2 text-[var(--text-primary)]">
                    {t("settingsGeneralTitle")}
                  </h2>
                  <Badge tone={isEnterprise ? "enterprise" : "neutral"}>
                    {isEnterprise ? enterpriseName || t("enterpriseSpace") : t("personalSpace")}
                  </Badge>
                </div>

                <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                  <span className="text-body-sm text-[var(--text-secondary)]">
                    {t("appearanceLabel")}
                  </span>
                  <SegmentedControl<"light" | "dark">
                    ariaLabel={t("appearanceLabel")}
                    size="xs"
                    value={appearance === "dark" ? "dark" : "light"}
                    onChange={(val) => onChangeAppearance(val)}
                    options={[
                      { value: "light", label: t("appearanceLight"), icon: <Sun strokeWidth={1.75} /> },
                      { value: "dark", label: t("appearanceDark"), icon: <Moon strokeWidth={1.75} /> },
                    ]}
                  />
                </div>

                <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                  <span className="text-body-sm text-[var(--text-secondary)]">
                    {t("accentLabel")}
                  </span>
                  <SegmentedControl<AccentColor>
                    ariaLabel={t("accentLabel")}
                    size="xs"
                    value={accent}
                    onChange={onChangeAccent}
                    options={[
                      { value: "black", label: "Black" },
                      { value: "blue", label: "Blue" },
                      { value: "purple", label: "Purple" },
                      { value: "green", label: "Green" },
                    ]}
                  />
                </div>

                <div className="flex flex-wrap items-center justify-between gap-3 py-1">
                  <span className="text-body-sm text-[var(--text-secondary)]">
                    {t("languageLabel")}
                  </span>
                  <SegmentedControl<Locale>
                    ariaLabel={t("languageLabel")}
                    size="xs"
                    value={locale}
                    onChange={onChangeLocale}
                    options={[
                      { value: "zh-CN", label: "ZH" },
                      { value: "en-US", label: "EN" },
                    ]}
                  />
                </div>

                {!isHostedWeb && (
                  <>
                    <div className="flex flex-wrap items-center justify-between gap-3 py-1 pt-2 border-t border-[var(--border-hairline)]">
                      <span className="text-body-sm text-[var(--text-secondary)]">
                        {t("glassLiquid")} ({glassBackend})
                      </span>
                      <SegmentedControl<"liquid" | "solid">
                        ariaLabel={t("glassLiquid")}
                        size="xs"
                        value={glassDisabled ? "solid" : "liquid"}
                        onChange={(m) => onToggleGlassDisabled(m === "solid")}
                        options={[
                          { value: "liquid", label: t("glassLiquid"), icon: <Droplets strokeWidth={1.75} /> },
                          { value: "solid", label: t("glassSolid"), icon: <Square strokeWidth={1.75} /> },
                        ]}
                      />
                    </div>

                    <div className="flex items-center justify-between gap-3 py-1">
                      <div>
                        <div className="text-body-sm text-[var(--text-primary)]">
                          {t("settingsBotDockToggle")}
                        </div>
                        <div className="text-caption text-[var(--text-tertiary)]">
                          {t("settingsBotDockHint")}
                        </div>
                      </div>
                      <Switch
                        checked={botDockEnabled}
                        ariaLabel={t("settingsBotDockToggle")}
                        onCheckedChange={handleToggleBotDock}
                      />
                    </div>
                  </>
                )}
              </Card>

              {isEnterprise ? (
                <Card
                  accentStripe="enterprise"
                  className="p-5 space-y-3"
                  data-testid="enterprise-readonly-usage"
                >
                  <div className="flex items-center justify-between gap-2">
                    <h2 className="text-h2 text-[var(--text-primary)]">
                      {t("settingsEnterpriseUsageTitle")}
                    </h2>
                    <Badge tone="enterprise">{t("readOnly")}</Badge>
                  </div>
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("settingsEnterpriseUsageDesc")}
                  </p>
                  <div className="grid grid-cols-2 gap-3 pt-1">
                    <div className="p-3 rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
                      <div className="text-caption text-[var(--text-secondary)]">
                        {t("settingsTabUsage")} ({t("usageStatusSyncing")})
                      </div>
                      <div className="mt-1 text-display text-[var(--text-tertiary)]">
                        {settings?.tokenUsage.inputTokens != null
                          ? settings.tokenUsage.inputTokens.toLocaleString()
                          : t("usageUnknown")}
                      </div>
                    </div>
                    <div className="p-3 rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] border border-[var(--border-hairline)]">
                      <div className="text-caption text-[var(--text-secondary)]">
                        {t("policyStateLabel")}
                      </div>
                      <div className="mt-1 text-h2 text-[var(--text-primary)]">
                        {policyState || "active"}
                      </div>
                    </div>
                  </div>
                </Card>
              ) : (
                <Card className="p-5 flex items-center justify-between gap-3" data-testid="personal-model-settings">
                  <div className="space-y-1">
                    <h2 className="text-h2 text-[var(--text-primary)]">
                      {t("settingsModelPersonalTitle")}
                    </h2>
                    <p className="text-caption text-[var(--text-secondary)]">
                      {t("settingsModelPersonalDesc")}
                    </p>
                  </div>
                  <Button variant="secondary" size="sm" onClick={() => setActiveTab("model")}>
                    {t("settingsTabModel")}
                  </Button>
                </Card>
              )}
            </>
          )}

          {/* 2. KEYBOARD (Desktop only) */}
          {activeTab === "keyboard" && !isHostedWeb && shortcuts && (
            <Card className="p-5 space-y-4" data-testid="settings-keyboard-panel">
              <div className="space-y-1">
                <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsTabKeyboard")}</h2>
                <p className="text-caption text-[var(--text-secondary)]">
                  {t("settingsShortcutHint")}
                </p>
              </div>

              {shortcutError && (
                <Banner
                  tone="danger"
                  heading={t("settingsShortcutErrorHeading")}
                  icon={<ShieldAlert strokeWidth={1.75} />}
                >
                  {shortcutError}
                </Banner>
              )}

              <div className="divide-y divide-[var(--border-hairline)]">
                {Object.keys(DEFAULT_IN_APP_SHORTCUTS).map((action) => {
                  const isRecording = recordingAction === action;
                  const label = SHORTCUT_LABEL_KEYS[action]
                    ? t(SHORTCUT_LABEL_KEYS[action])
                    : action;
                  const binding = shortcuts.bindings[action] ?? t("settingsShortcutUnbound");
                  return (
                    <div key={action} className="py-3 flex flex-wrap items-center justify-between gap-3">
                      <span className="text-body-sm text-[var(--text-primary)]">{label}</span>
                      <div className="flex items-center gap-2">
                        <kbd className="bs-kbd">
                          {isRecording ? t("settingsShortcutRecording") : binding}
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
                              .then((res) => {
                                setShortcuts(res);
                                onShortcutsChanged?.(res);
                              })
                              .catch((err) =>
                                setShortcutError(err instanceof Error ? err.message : String(err)),
                              );
                          }}
                        >
                          {t("settingsShortcutReset")}
                        </Button>
                      </div>
                    </div>
                  );
                })}

                <div className="py-3 space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                      <div className="flex items-center gap-2">
                        <span className="text-body-sm font-medium text-[var(--text-primary)]">
                          {t("settingsShortcutScreenbotTitle")}
                        </span>
                        {screenbotStatus?.mode && (
                          <Badge tone={screenbotStatus.mode === "tap" ? "success" : "info"} size="sm">
                            {screenbotStatus.mode === "tap"
                              ? t("screenbotModeTap")
                              : screenbotStatus.mode === "poll"
                                ? t("screenbotModePoll")
                                : t("screenbotModeShortcut")}
                          </Badge>
                        )}
                      </div>
                      <div className="text-micro text-[var(--text-tertiary)]">
                        {t("settingsShortcutScreenbotHint")}
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <kbd className="bs-kbd">
                        {recordingAction === "screenbot"
                          ? t("settingsShortcutRecording")
                          : (screenbotStatus?.displayLabel ?? shortcuts.screenbotShortcut)}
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
                        {recordingAction === "screenbot"
                          ? t("cancel")
                          : t("settingsShortcutRecordBtn")}
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() => {
                          setShortcutError(null);
                          void bridge
                            .setShortcut("screenbot", defaultScreenbotKey)
                            .then((res) => {
                              setShortcuts(res);
                              onShortcutsChanged?.(res);
                            })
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
                  </div>

                  {screenbotStatus && (
                    <div className="pl-2 border-l-2 border-[var(--border-hairline)] space-y-2.5">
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
                                  if (next) setScreenbotStatus(next);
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

                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div>
                          <div className="text-caption font-medium text-[var(--text-primary)]">
                            {t("screenbotWatchFnLabel")}
                          </div>
                          <div className="text-micro text-[var(--text-tertiary)]">
                            {t("screenbotWatchFnDesc")}
                          </div>
                        </div>
                        <Switch
                          checked={screenbotStatus.watchFn}
                          ariaLabel={t("screenbotWatchFnLabel")}
                          onCheckedChange={(checked) => {
                            setShortcutError(null);
                            void bridge
                              .setScreenBotShortcut?.(screenbotStatus.shortcut, checked)
                              .then((next) => {
                                if (next) setScreenbotStatus(next);
                              })
                              .catch((err) =>
                                setShortcutError(
                                  formatDesktopError(err, t("settingsShortcutErrorHeading")),
                                ),
                              );
                          }}
                        />
                      </div>

                      <div className="flex flex-wrap items-center justify-between gap-2 text-micro text-[var(--text-tertiary)]">
                        <span>
                          {screenbotStatus.inputMonitoringGranted
                            ? t("screenbotInputMonitoringGranted")
                            : t("screenbotInputMonitoringNeeded")}
                        </span>
                        {!screenbotStatus.inputMonitoringGranted && (
                          <Button
                            size="xs"
                            variant="ghost"
                            onClick={() => {
                              void bridge.requestInputMonitoring?.(false).then((granted) => {
                                setScreenbotStatus((prev) =>
                                  prev
                                    ? {
                                        ...prev,
                                        inputMonitoringGranted: granted,
                                        mode: granted ? "tap" : prev.mode,
                                      }
                                    : prev,
                                );
                              });
                            }}
                          >
                            {t("screenbotInputMonitoringBtn")}
                          </Button>
                        )}
                      </div>
                    </div>
                  )}
                </div>
              </div>
            </Card>
          )}

          {/* 3. THIS COMPUTER (Desktop only) */}
          {activeTab === "computer" && !isHostedWeb && settings && (
            <Card className="p-5 space-y-4" data-testid="settings-computer-panel">
              <div className="space-y-1">
                <h2 className="text-h2 text-[var(--text-primary)]">
                  {t("settingsComputerTitle")}
                </h2>
                <p className="text-caption text-[var(--text-secondary)]">
                  {t("settingsComputerDesc")}
                </p>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                  <div className="text-micro text-[var(--text-tertiary)]">
                    {t("settingsComputerDeviceLabel")}
                  </div>
                  <div className="mt-1 text-body-sm font-medium text-[var(--text-primary)]">
                    {settings.localComputer.deviceName}
                  </div>
                </div>
                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex items-center justify-between">
                  <div>
                    <div className="text-micro text-[var(--text-tertiary)]">
                      {t("settingsComputerAuthLabel")}
                    </div>
                    <div className="mt-1 text-body-sm font-medium text-[var(--text-primary)]">
                      {settings.localComputer.screenControlAuthorized
                        ? t("settingsComputerAuthorized")
                        : t("settingsComputerUnauthorized")}
                    </div>
                  </div>
                  <Badge tone="neutral">Spec 013</Badge>
                </div>
              </div>
            </Card>
          )}

          {/* 4. MODEL PROVIDERS — STRICTLY PERSONAL SPACE ONLY (ZERO DOM IN ENTERPRISE) */}
          {activeTab === "model" && !isEnterprise && settings && (
            <Card className="p-5 space-y-4" data-testid="personal-model-editor">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="text-h2 text-[var(--text-primary)]">
                    {t("settingsModelPersonalTitle")}
                  </h2>
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("settingsModelSubtitle")}
                  </p>
                </div>
                <Button
                  variant="primary"
                  size="xs"
                  leftIcon={<Plus strokeWidth={1.75} />}
                  onClick={() => setAddModelOpen(true)}
                >
                  {t("settingsModelAddBtn")}
                </Button>
              </div>

              <div className="space-y-2.5">
                {settings.modelProviders.map((provider: ModelProviderItem) => (
                  <div
                    key={provider.id}
                    className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex flex-wrap items-center justify-between gap-3"
                  >
                    <div className="min-w-0 space-y-1">
                      <div className="flex items-center gap-2">
                        <span className="text-body-sm font-medium text-[var(--text-primary)]">
                          {provider.name}
                        </span>
                        <Badge tone="neutral" size="sm">
                          {provider.defaultModel}
                        </Badge>
                        <Badge tone="info" size="sm">
                          thinking: {provider.thinkingLevel}
                        </Badge>
                        {provider.lastTestedStatus === "ok" && (
                          <Badge tone="success" size="sm" dot>
                            {t("settingsModelTestOk")}
                          </Badge>
                        )}
                      </div>
                      <div className="text-micro font-mono text-[var(--text-tertiary)] truncate">
                        {provider.baseUrl}
                      </div>
                    </div>

                    <div className="flex items-center gap-2">
                      <Button
                        variant="secondary"
                        size="xs"
                        onClick={() => {
                          if (!api) return;
                          void api.testModelProvider(provider.id).then(setSettings);
                        }}
                      >
                        {t("settingsModelTestBtn")}
                      </Button>
                      <Switch
                        checked={provider.enabled}
                        ariaLabel={`${t("routinesEnableAriaPrefix")} ${provider.name}`}
                        onCheckedChange={(enabled) => {
                          if (!api) return;
                          void api
                            .saveModelProvider({ ...provider, enabled })
                            .then(setSettings);
                        }}
                      />
                    </div>
                  </div>
                ))}
              </div>
            </Card>
          )}

          {/* 5. TOKEN USAGE */}
          {activeTab === "usage" && settings && (
            <Card
              accentStripe={isEnterprise ? "enterprise" : undefined}
              className="p-5 space-y-4"
              data-testid={isEnterprise ? "enterprise-readonly-usage" : "personal-usage-panel"}
            >
              <div className="flex items-center justify-between gap-2">
                <h2 className="text-h2 text-[var(--text-primary)]">
                  {isEnterprise ? t("settingsEnterpriseUsageTitle") : t("settingsTabUsage")}
                </h2>
                <Badge tone={isEnterprise ? "enterprise" : "neutral"}>
                  {settings.tokenUsage.periodLabel}
                </Badge>
              </div>
              {isEnterprise && (
                <p className="text-caption text-[var(--text-secondary)]">
                  {t("enterpriseModelHiddenNotice")}
                </p>
              )}
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3 tabular-nums">
                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                  <div className="text-caption text-[var(--text-secondary)]">Input Tokens</div>
                  <div className="mt-1 text-h1 text-[var(--text-primary)]">
                    {settings.tokenUsage.inputTokens != null
                      ? settings.tokenUsage.inputTokens.toLocaleString()
                      : t("usageUnknown")}
                  </div>
                </div>
                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                  <div className="text-caption text-[var(--text-secondary)]">Output Tokens</div>
                  <div className="mt-1 text-h1 text-[var(--text-primary)]">
                    {settings.tokenUsage.outputTokens != null
                      ? settings.tokenUsage.outputTokens.toLocaleString()
                      : t("usageUnknown")}
                  </div>
                </div>
                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                  <div className="text-caption text-[var(--text-secondary)]">Quota / Plan</div>
                  <div className="mt-1 text-h3 text-[var(--text-primary)]">
                    {settings.tokenUsage.quotaLabel || t("usageUnknown")}
                  </div>
                </div>
              </div>
            </Card>
          )}

          {/* 6. VOICE NOTES */}
          {activeTab === "voice_notes" && settings && (
            <Card className="p-5 space-y-4" data-testid="settings-voice-notes-panel">
              <div className="flex items-center justify-between gap-2">
                <h2 className="text-h2 text-[var(--text-primary)]">
                  {t("settingsVoiceNotesTitle")}
                </h2>
                <Badge tone="success" dot>
                  {audioFormat.mimeType}
                </Badge>
              </div>
              {isEnterprise && (
                <Banner tone="info" heading={t("settingsVoiceNotesEnterpriseHeading")}>
                  {t("settingsVoiceNotesEnterpriseReadonly")}
                </Banner>
              )}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-body-sm">
                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                  <div className="text-micro text-[var(--text-tertiary)]">
                    {t("settingsVoiceNotesFormatLabel")}
                  </div>
                  <div className="mt-1 font-mono text-body-sm text-[var(--text-primary)]">
                    {audioFormat.mimeType} ({audioFormat.codec.toUpperCase()})
                  </div>
                  {audioFormat.fallbackReason && (
                    <div className="mt-1 text-micro text-[var(--text-tertiary)]">
                      Fallback: {audioFormat.fallbackReason}
                    </div>
                  )}
                </div>
                {!isEnterprise && (
                  <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                    <div className="text-micro text-[var(--text-tertiary)]">
                      {t("settingsVoiceNotesModelLabel")}
                    </div>
                    <div className="mt-1 font-mono text-body-sm text-[var(--text-primary)]">
                      {settings.voiceNotes.modelName || "whisper-large-v3-turbo"}
                    </div>
                  </div>
                )}
              </div>
            </Card>
          )}

          {/* 7. SERVER */}
          {activeTab === "server" && settings && (
            <Card className="p-5 space-y-4" data-testid="settings-server-panel">
              <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsServerTitle")}</h2>
              {isEnterprise && (
                <Banner tone="warning" heading={t("settingsServerEnterpriseHeading")}>
                  {t("settingsServerEnterpriseNote")}
                </Banner>
              )}
              <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-1">
                <div className="text-micro text-[var(--text-tertiary)]">{t("serverUrlLabel")}</div>
                <div className="font-mono text-body-sm text-[var(--text-primary)]">
                  {serverUrl || "Same-Origin"}
                </div>
              </div>

              {!isEnterprise && (
                <div className="space-y-1.5">
                  <div className="text-body-sm text-[var(--text-secondary)]">
                    {t("settingsServerSandboxLabel")}
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {SANDBOX_MODES.map((mode) => (
                      <Button
                        key={mode}
                        size="xs"
                        variant={
                          settings.serverRuntime.sandboxMode === mode ? "primary" : "secondary"
                        }
                        onClick={() => {
                          if (!api) return;
                          void api.updateServerRuntime({ sandboxMode: mode }).then(setSettings);
                        }}
                      >
                        {mode === "none" ? t("settingsServerSandboxNone") : mode}
                      </Button>
                    ))}
                  </div>
                </div>
              )}

              <div className="flex flex-wrap items-center justify-between gap-3 pt-2 border-t border-[var(--border-hairline)]">
                <span className="text-body-sm text-[var(--text-secondary)]">
                  {t("settingsServerResolutionLabel")}
                </span>
                <SegmentedControl<"1280x800" | "1440x900" | "1920x1080">
                  ariaLabel={t("settingsServerResolutionLabel")}
                  size="xs"
                  value={settings.serverRuntime.cloudDesktopResolution}
                  onChange={(cloudDesktopResolution) => {
                    if (!api || enterprisePaused) return;
                    void api.updateServerRuntime({ cloudDesktopResolution }).then(setSettings);
                  }}
                  options={[
                    { value: "1280x800", label: "1280×800" },
                    { value: "1440x900", label: "1440×900" },
                    { value: "1920x1080", label: "1920×1080" },
                  ]}
                />
              </div>
            </Card>
          )}

          {/* 8. TOOLS & APPROVALS (LazyToolCatalog — read-only in Enterprise space) */}
          {activeTab === "tools" && pluginTools && (
            <Card className="p-5 space-y-4" data-testid="settings-tools-panel">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsTabTools")}</h2>
                  <p className="text-caption text-[var(--text-secondary)]">
                    {t("settingsToolsDesc")}
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  {isEnterprise && <Badge tone="enterprise">{t("readOnly")}</Badge>}
                  <Badge tone="neutral">
                    {t("settingsToolsThresholdPrefix")} {pluginTools.lazyThreshold}{" "}
                    {t("settingsToolsThresholdSuffix")}
                  </Badge>
                </div>
              </div>

              {isEnterprise && (
                <Banner tone="info" heading={t("readOnly")}>
                  {t("settingsToolsEnterpriseNotice")}
                </Banner>
              )}

              <div className="divide-y divide-[var(--border-hairline)]">
                {pluginTools.tools.map((tool) => (
                  <div key={tool.name} className="py-2.5 flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="text-code text-[var(--text-primary)]">{tool.name}</span>
                      <Badge tone={tool.access === "read" ? "success" : "warning"} size="sm">
                        {tool.access}
                      </Badge>
                    </div>
                    {isEnterprise ? (
                      <div className="flex items-center gap-1.5">
                        <Badge tone="neutral" size="sm">
                          {tool.catalogMode.toUpperCase()}
                        </Badge>
                        <Badge tone="enterprise" size="sm">
                          {tool.approval.toUpperCase()}
                        </Badge>
                      </div>
                    ) : (
                      <div className="flex items-center gap-2">
                        <SegmentedControl<ToolCatalogMode>
                          ariaLabel={`Settings catalog mode ${tool.name}`}
                          size="xs"
                          value={tool.catalogMode}
                          onChange={(catalogMode) => {
                            if (!api || enterprisePaused) return;
                            void api
                              .updateLazyToolPolicy(tool.name, { catalogMode })
                              .then(setPluginTools);
                          }}
                          options={[
                            { value: "auto", label: "Auto" },
                            { value: "pin", label: "Pin" },
                            { value: "lazy", label: "Lazy" },
                          ]}
                        />
                        <SegmentedControl<ToolApprovalPolicy>
                          ariaLabel={`Settings approval ${tool.name}`}
                          size="xs"
                          value={tool.approval}
                          onChange={(approval) => {
                            if (!api || enterprisePaused) return;
                            void api
                              .updateLazyToolPolicy(tool.name, { approval })
                              .then(setPluginTools);
                          }}
                          options={[
                            { value: "allow", label: "Allow" },
                            { value: "ask", label: "Ask" },
                            { value: "block", label: "Block" },
                          ]}
                        />
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </Card>
          )}

          {/* 9. WEB PROVIDERS */}
          {activeTab === "providers" && settings && (
            <Card className="p-5 space-y-3" data-testid="settings-providers-panel">
              <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsProvidersTitle")}</h2>
              {settings.webProviders.map((wp) => (
                <div
                  key={wp.id}
                  className="p-3 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex items-center justify-between gap-3"
                >
                  <div>
                    <div className="flex items-center gap-2">
                      <span className="text-body-sm font-medium text-[var(--text-primary)]">
                        {wp.name}
                      </span>
                      <Badge tone="neutral" size="sm">
                        {wp.category}
                      </Badge>
                      {wp.enterpriseLocked && (
                        <Lock className="w-3.5 h-3.5 text-[var(--status-enterprise-fg)]" />
                      )}
                    </div>
                    <div className="text-micro font-mono text-[var(--text-tertiary)]">
                      {wp.endpoint}
                    </div>
                  </div>
                  {wp.enterpriseLocked ? (
                    <Badge tone="enterprise" size="sm">
                      {t("settingsProvidersEnterpriseReadonly")}
                    </Badge>
                  ) : (
                    <Switch
                      checked={wp.enabled}
                      ariaLabel={`${t("routinesEnableAriaPrefix")} ${wp.name}`}
                      onCheckedChange={(enabled) => {
                        if (!api) return;
                        void api.updateWebProvider(wp.id, enabled).then(setSettings);
                      }}
                    />
                  )}
                </div>
              ))}
            </Card>
          )}

          {/* 10. NOTIFICATIONS */}
          {activeTab === "notifications" && settings && (
            <Card className="p-5 space-y-4" data-testid="settings-notifications-panel">
              <h2 className="text-h2 text-[var(--text-primary)]">
                {t("settingsNotificationsTitle")}
              </h2>
              <div className="space-y-3">
                <div className="flex items-center justify-between gap-3">
                  <div>
                    <div className="text-body-sm text-[var(--text-primary)]">
                      {t("settingsNotificationsEnableTitle")}
                    </div>
                    <div className="text-caption text-[var(--text-tertiary)]">
                      {t("settingsNotificationsEnableDesc")}
                    </div>
                  </div>
                  <Switch
                    checked={settings.notifications.enabled}
                    ariaLabel={t("settingsNotificationsEnableTitle")}
                    onCheckedChange={(enabled) => {
                      if (!api) return;
                      void api.updateNotificationPrefs({ enabled }).then(setSettings);
                    }}
                  />
                </div>
                <div className="flex items-center justify-between gap-3">
                  <span className="text-body-sm text-[var(--text-secondary)]">
                    {t("settingsNotificationsUnfocusedOnly")}
                  </span>
                  <Switch
                    checked={settings.notifications.onlyWhenUnfocused}
                    ariaLabel={t("settingsNotificationsUnfocusedOnly")}
                    onCheckedChange={(onlyWhenUnfocused) => {
                      if (!api) return;
                      void api.updateNotificationPrefs({ onlyWhenUnfocused }).then(setSettings);
                    }}
                  />
                </div>
              </div>
              <div className="pt-2 border-t border-[var(--border-hairline)] flex flex-wrap items-center gap-3">
                <Button
                  variant="secondary"
                  size="sm"
                  leftIcon={<Bell strokeWidth={1.75} />}
                  onClick={() => void handleTestNotification()}
                >
                  {t("settingsNotificationsTestBtn")}
                </Button>
                {notifyFeedback && (
                  <span className="text-caption text-[var(--text-secondary)]">
                    {notifyFeedback}
                  </span>
                )}
              </div>
            </Card>
          )}

          {/* 11. UPDATES */}
          {activeTab === "updates" && settings && (
            <Card className="p-5 space-y-4" data-testid="settings-updates-panel">
              <h2 className="text-h2 text-[var(--text-primary)]">{t("settingsUpdatesTitle")}</h2>
              <div className="space-y-3">
                {!isHostedWeb && (
                  <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex flex-wrap items-center justify-between gap-3">
                    <div>
                      <div className="text-body-sm font-medium text-[var(--text-primary)]">
                        {t("settingsUpdatesDesktopTitle")}
                      </div>
                      <div className="text-caption font-mono text-[var(--text-tertiary)]">
                        {settings.serverRuntime.desktopVersion}
                      </div>
                    </div>
                    <div className="flex items-center gap-2">
                      <span className="text-caption text-[var(--text-secondary)]">
                        {t("settingsUpdatesTrackLabel")}
                      </span>
                      <SegmentedControl<"stable" | "beta">
                        ariaLabel={t("settingsUpdatesTrackLabel")}
                        size="xs"
                        value={settings.serverRuntime.updateTrack}
                        onChange={(updateTrack) => {
                          if (!api) return;
                          void api.updateServerRuntime({ updateTrack }).then(setSettings);
                        }}
                        options={[
                          { value: "stable", label: "Stable" },
                          { value: "beta", label: "Beta" },
                        ]}
                      />
                    </div>
                  </div>
                )}

                <div className="p-3.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex items-center justify-between gap-3">
                  <div>
                    <div className="text-body-sm font-medium text-[var(--text-primary)]">
                      {t("settingsUpdatesServerTitle")}
                    </div>
                    <div className="text-caption font-mono text-[var(--text-tertiary)]">
                      {settings.serverRuntime.instanceVersion}
                    </div>
                  </div>
                  {isEnterprise ? (
                    <Badge tone="enterprise">{t("settingsUpdatesEnterpriseReadonly")}</Badge>
                  ) : (
                    <Button
                      variant="secondary"
                      size="xs"
                      leftIcon={<RefreshCw strokeWidth={1.75} />}
                      onClick={() => setUpdateCheckMessage(t("settingsUpdatesPendingChannel"))}
                    >
                      {t("settingsUpdatesCheckBtn")}
                    </Button>
                  )}
                </div>

                {updateCheckMessage && (
                  <div className="flex items-center gap-2 text-caption text-[var(--text-secondary)]">
                    <CheckCircle2 className="w-4 h-4 shrink-0" strokeWidth={1.75} />
                    <span>{updateCheckMessage}</span>
                  </div>
                )}
              </div>
            </Card>
          )}
        </div>
      </div>

      {/* Add Custom Model Modal (Personal Space ONLY) */}
      {!isEnterprise && (
        <Modal
          open={addModelOpen}
          onOpenChange={setAddModelOpen}
          title={t("settingsModelAddBtn")}
          maxWidthClass="max-w-[480px]"
          footer={
            <>
              <Button variant="secondary" size="sm" onClick={() => setAddModelOpen(false)}>
                {t("cancel")}
              </Button>
              <Button
                variant="primary"
                size="sm"
                disabled={!newProviderName.trim()}
                onClick={() => void handleAddCustomModel({ preventDefault() {} } as FormEvent)}
              >
                {t("settingsModelSaveBtn")}
              </Button>
            </>
          }
        >
          <form onSubmit={(e) => void handleAddCustomModel(e)} className="space-y-3">
            <Input
              label={t("settingsModelNameLabel")}
              placeholder={t("settingsModelNamePlaceholder")}
              value={newProviderName}
              onChange={(e) => setNewProviderName(e.target.value)}
              required
            />
            <Input
              label="Base URL"
              value={newProviderUrl}
              onChange={(e) => setNewProviderUrl(e.target.value)}
            />
            <Input
              label={t("settingsModelDefaultLabel")}
              value={newProviderModel}
              onChange={(e) => setNewProviderModel(e.target.value)}
            />
          </form>
        </Modal>
      )}
    </div>
  );
}
