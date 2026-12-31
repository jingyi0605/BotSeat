import { useContext, useEffect, useMemo, useRef, useState } from "react";
import {
  Bell,
  Camera,
  Check,
  ChevronRight,
  Copy,
  Droplets,
  Eye,
  EyeOff,
  LogOut,
  Mic,
  Monitor,
  Moon,
  Pencil,
  Square,
  X,
  Sun,
} from "lucide-react";
import { Badge, Button, SegmentedControl, Select, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { AccessibilityStatusView, HostBridge } from "../../lib/host-bridge";
import { detectShortcutPlatform } from "../../lib/shortcuts";
import { SPACE_NAME_MAX_LENGTH, usePersonalSpaceName } from "../../lib/space-names";
import type { AccentColor, AppearanceMode, GlassBackend, Locale } from "../../lib/theme";
import type {
  BotMessageNotifyLevel,
  FeatureSettingsView,
  NotificationPreferencesView,
  SettingsWorkspaceSnapshot,
  UserTimeZoneView,
} from "../../lib/types";
import type { SettingsTabId } from "./settingsNavigation";
import { SectionLabel, SettingsGroup, SettingsRow } from "./SettingsUi";
import { ACCEPTED_AVATAR_TYPES, MAX_DISPLAY_NAME_CHARS, useUserProfile } from "./useUserProfile";
import { UserAvatar } from "../../components/brand/UserAvatar";
import { useOptionalAuth } from "../../stores/auth";
import { safeHttpUrl } from "../../lib/enterprise-branding";
import { LocationSharingRow } from "./LocationSharingRow";
import { DesktopAutostartRows } from "./DesktopAutostartRows";
import { useOptionalWorkspace } from "../../stores/workspace";

import { AccountPreferenceContext } from "../../lib/account-preferences";
import { useMicrophonePermission } from "./useMicrophonePermission";
import { preferredMicrophone, selectMicrophone, usesMacMicrophonePermission } from "../../lib/microphone";

const COMMON_TIMEZONES = [
  "Asia/Shanghai",
  "Asia/Tokyo",
  "Asia/Singapore",
  "Asia/Hong_Kong",
  "Asia/Taipei",
  "Asia/Seoul",
  "America/New_York",
  "America/Chicago",
  "America/Denver",
  "America/Los_Angeles",
  "Europe/London",
  "Europe/Paris",
  "Europe/Berlin",
  "Australia/Sydney",
  "UTC",
];

function getSupportedTimeZones(): string[] {
  try {
    const intl = Intl as unknown as { supportedValuesOf?: (k: string) => string[] };
    if (typeof intl.supportedValuesOf === "function") {
      const list = intl.supportedValuesOf("timeZone");
      if (list.length > 0) return list;
    }
  } catch {
    // Fallback below
  }
  return COMMON_TIMEZONES;
}

export interface GeneralSectionProps {
  api: WorkspaceApi | null;
  bridge: HostBridge;
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  glassDisabled: boolean;
  glassBackend: GlassBackend;
  isEnterprise: boolean;
  isHostedWeb: boolean;
  serverUrl: string;
  accountName: string;
  accountDetail: string;
  enterpriseName?: string | null;
  policyState?: string;
  settings: SettingsWorkspaceSnapshot | null;
  onSettingsChange: (next: SettingsWorkspaceSnapshot) => void;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  onChangeAccent: (accent: AccentColor) => void;
  onToggleGlassDisabled: (disabled: boolean) => void;
  onNavigateTab: (tab: SettingsTabId) => void;
  onSignOut?: () => void;
}

export function GeneralSection({
  api,
  bridge,
  locale,
  appearance,
  accent,
  glassDisabled,
  glassBackend,
  isEnterprise,
  isHostedWeb,
  serverUrl,
  accountName,
  accountDetail,
  enterpriseName,
  policyState,
  onChangeLocale,
  onChangeAppearance,
  onChangeAccent,
  onToggleGlassDisabled,
  onNavigateTab,
  onSignOut,
}: GeneralSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const platform = detectShortcutPlatform();
  const isMacHost = !isHostedWeb && platform === "macos";
  const isWindowsHost = !isHostedWeb && platform === "windows";
  const backgroundTitle = isWindowsHost ? t("settingsWindowBackground") : t("glassLiquid");
  const backgroundEffect = isWindowsHost
    ? glassBackend === "mica" ? "Mica" : t("settingsBackgroundAuto")
    : t("glassLiquid");

  const [endpointVisible, setEndpointVisible] = useState(false);
  const [accountCopied, setAccountCopied] = useState(false);
  const [signingOut, setSigningOut] = useState(false);
  const [spaceName, setSpaceName] = usePersonalSpaceName(serverUrl);
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState("");

  // Timezone
  const brandingAuth = useOptionalAuth();
  const activeBranding = brandingAuth?.session?.branding?.enabled
    ? brandingAuth.session.branding
    : null;
  const workspace = useOptionalWorkspace();
  const account = useContext(AccountPreferenceContext);
  const accountUsername = useOptionalAuth()?.session?.user?.username ?? "";
  const profile = useUserProfile({ api, locale, isEnterprise, fallbackName: accountName });
  const avatarFileRef = useRef<HTMLInputElement>(null);
  const [tz, setTz] = useState<UserTimeZoneView | null>(null);
  const [tzSaving, setTzSaving] = useState(false);
  const allZones = useMemo(getSupportedTimeZones, []);
  const localDetectedTz = useMemo(() => {
    try {
      return Intl.DateTimeFormat().resolvedOptions().timeZone?.trim() || null;
    } catch {
      return null;
    }
  }, []);

  // Live-sync timezone changes made from another online client via `settings.time_zone.updated`
  useEffect(() => {
    if (!workspace || workspace.timeZoneEventSeq === 0) return;
    if (workspace.latestTimeZone) {
      setTz(workspace.latestTimeZone);
      return;
    }
    let active = true;
    void api
      ?.getTimeZone?.()
      .then((fresh) => {
        if (active && fresh) setTz(fresh);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [api, workspace?.timeZoneEventSeq, workspace?.latestTimeZone]);

  // Notifications
  const [notifPrefs, setNotifPrefs] = useState<NotificationPreferencesView | null>(null);
  const [saveFailed, setSaveFailed] = useState(false);
  const [notifSaving, setNotifSaving] = useState(false);
  const [notifyFeedback, setNotifyFeedback] = useState<string | null>(null);
  const [webPermission, setWebPermission] = useState<string>(() => {
    if (typeof Notification === "undefined") return "unsupported";
    return Notification.permission;
  });

  // Features
  const [features, setFeatures] = useState<FeatureSettingsView | null>(null);
  const [featureSaving, setFeatureSaving] = useState(false);
  const [botDockEnabled, setBotDockEnabled] = useState(false);
  // BotDock drags across apps need macOS Accessibility trust (Spec 012.1 requirement 4).
  const [axStatus, setAxStatus] = useState<AccessibilityStatusView | null>(null);
  const [axRequesting, setAxRequesting] = useState(false);
  useEffect(() => {
    if (!isMacHost || !bridge.accessibilityStatus) return;
    let alive = true;
    const refresh = () => {
      void bridge
        .accessibilityStatus?.()
        .then((next) => {
          if (alive) setAxStatus(next);
        })
        .catch(() => undefined);
    };
    refresh();
    // Returning from System Settings re-focuses the window: re-probe the grant then.
    window.addEventListener("focus", refresh);
    return () => {
      alive = false;
      window.removeEventListener("focus", refresh);
    };
  }, [bridge, isMacHost]);

  // Microphone
  const [micDevices, setMicDevices] = useState<MediaDeviceInfo[]>([]);
  const [micSelected, setMicSelected] = useState(preferredMicrophone);
  const micSupported =
    typeof navigator !== "undefined" && Boolean(navigator.mediaDevices?.enumerateDevices);
  const nativeMic = usesMacMicrophonePermission();
  const canRequestMic =
    nativeMic || (typeof navigator !== "undefined" && Boolean(navigator.mediaDevices?.getUserMedia));
  const { level: micPermission, request: handleRequestMic, requesting } =
    useMicrophonePermission(canRequestMic);
  const showMicRequest =
    canRequestMic && micPermission !== "granted" && !(nativeMic && micPermission === "denied");

  useEffect(() => {
    let active = true;
    const load = async () => {
      const [tzRes, notifRes, featRes, prefsRes] = await Promise.all([
        api?.getTimeZone?.().catch(() => null) ?? Promise.resolve(null),
        api?.getNotificationPreferences?.().catch(() => null) ?? Promise.resolve(null),
        api?.getFeatureSettings?.().catch(() => null) ?? Promise.resolve(null),
        bridge.readPrefs().catch(() => null),
      ]);
      if (!active) return;
      if (tzRes) setTz(tzRes);
      if (notifRes) setNotifPrefs(notifRes);
      if (featRes) setFeatures(featRes);
      if (prefsRes && typeof prefsRes.botdockEnabled === "boolean") {
        setBotDockEnabled(prefsRes.botdockEnabled);
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, [api, bridge, workspace?.preferencesEventSeq, workspace?.reconnectSeq, workspace?.transport]);

  useEffect(() => {
    if (!micSupported) return;
    let active = true;
    const { mediaDevices } = navigator;
    const refreshDevices = () => {
      void mediaDevices
        .enumerateDevices()
        .then((list) => {
          if (active) setMicDevices(list.filter((d) => d.kind === "audioinput" && d.deviceId));
        })
        .catch(() => {});
    };
    refreshDevices();
    mediaDevices.addEventListener?.("devicechange", refreshDevices);
    return () => {
      active = false;
      mediaDevices.removeEventListener?.("devicechange", refreshDevices);
    };
  }, [micSupported, micPermission]);

  const handleCopyAccount = async () => {
    try {
      await navigator.clipboard?.writeText(accountUsername || accountName);
      setAccountCopied(true);
      window.setTimeout(() => setAccountCopied(false), 1500);
    } catch {
      // ignore
    }
  };

  const startRename = () => {
    setRenameDraft(spaceName);
    setRenaming(true);
  };

  const commitRename = () => {
    setSpaceName(renameDraft);
    setRenaming(false);
  };

  const handleTimeZoneChange = async (value: string) => {
    if (!api?.patchTimeZone) return;
    setSaveFailed(false);
    setTzSaving(true);
    try {
      const updated = await api.patchTimeZone({
        ...(!tz?.detectedTimeZone && localDetectedTz ? { detectedTimeZone: localDetectedTz } : {}),
        overrideTimeZone: value === "auto" ? null : value,
      });
      setTz(updated);
    } catch {
      setSaveFailed(true);
    } finally {
      setTzSaving(false);
    }
  };

  const handleNotifPrefUpdate = async (patch: {
    desktopEnabled?: boolean;
    onlyWhenUnfocused?: boolean;
    smartEnabled?: boolean;
    botMessageLevel?: BotMessageNotifyLevel;
  }) => {
    if (!api?.patchNotificationPreferences) return;
    setSaveFailed(false);
    setNotifSaving(true);
    try {
      const next = await api.patchNotificationPreferences(patch);
      setNotifPrefs(next);
    } catch {
      setSaveFailed(true);
    } finally {
      setNotifSaving(false);
    }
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

  const handleToggleStreamReplies = async (checked: boolean) => {
    if (account?.streamBotReplies !== undefined) {
      account.save({ streamBotReplies: checked });
      return;
    }
    if (!api?.patchFeatureSettings) return;
    setSaveFailed(false);
    setFeatureSaving(true);
    try {
      const next = await api.patchFeatureSettings({ streamBotReplies: checked });
      setFeatures(next);
    } catch {
      setSaveFailed(true);
    } finally {
      setFeatureSaving(false);
    }
  };

  const handleToggleBotDock = (checked: boolean) => {
    setBotDockEnabled(checked);
    void bridge.writePrefs({ botdockEnabled: checked });
    void bridge.setBotDockEnabled?.(checked).catch(() => {});
  };

  const maskedUrl = serverUrl
    ? `${serverUrl.slice(0, Math.min(12, serverUrl.length))}••••••`
    : "Same-Origin";

  const accentSwatches: Array<{ value: AccentColor; label: string; varName: string }> = [
    { value: "black", label: "Black", varName: "var(--swatch-black)" },
    { value: "blue", label: "Blue", varName: "var(--swatch-blue)" },
    { value: "purple", label: "Purple", varName: "var(--swatch-purple)" },
    { value: "green", label: "Green", varName: "var(--swatch-green)" },
  ];

  return (
    <div data-testid="settings-general-panel">
      {(account?.failed || saveFailed) && <div role="alert">{t("settingsSaveFailed")}</div>}
      {/* Account */}
      <SectionLabel>{t("settingsSectionAccount")}</SectionLabel>
      <SettingsGroup>
        <div className="flex flex-wrap items-center gap-3.5 py-3.5">
          <div className="group relative shrink-0">
            <UserAvatar
              testId="settings-profile-avatar"
              name={profile.displayName}
              avatarUrl={profile.avatarUrl}
              className="size-11 bg-[var(--bg-surface-active)] text-[13px] font-semibold text-[var(--text-primary)] ring-1 ring-[var(--border-hairline)]"
            />
            {profile.editable ? (
              <>
                <input
                  ref={avatarFileRef}
                  type="file"
                  hidden
                  data-testid="settings-profile-avatar-input"
                  accept={ACCEPTED_AVATAR_TYPES}
                  onChange={(e) => {
                    const file = e.target.files?.[0];
                    e.target.value = "";
                    void profile.pickFile(file);
                  }}
                />
                <button
                  type="button"
                  data-testid="settings-profile-avatar-change"
                  aria-label={t("settingsProfileAvatarChange")}
                  title={t("settingsProfileAvatarChange")}
                  disabled={profile.busy}
                  onClick={() => avatarFileRef.current?.click()}
                  className="absolute inset-0 grid place-items-center rounded-full bg-black/45 text-white opacity-0 transition-opacity focus-visible:opacity-100 group-hover:opacity-100 cursor-pointer"
                >
                  <Camera className="size-4" strokeWidth={1.75} />
                </button>
                {profile.hasAvatar ? (
                  <button
                    type="button"
                    data-testid="settings-profile-avatar-remove"
                    aria-label={t("settingsProfileAvatarRemove")}
                    title={t("settingsProfileAvatarRemove")}
                    disabled={profile.busy}
                    onClick={() => void profile.removeAvatar()}
                    className="absolute -right-1 -top-1 hidden size-4 place-items-center rounded-full bg-[var(--bg-surface)] text-[var(--text-secondary)] ring-1 ring-[var(--border-hairline)] hover:text-[var(--text-primary)] group-hover:grid cursor-pointer"
                  >
                    <X className="size-3" strokeWidth={2} />
                  </button>
                ) : null}
              </>
            ) : null}
          </div>
          <div className="min-w-[140px] flex-1 space-y-0.5">
            <div className="flex flex-wrap items-center gap-2">
              {profile.editing === "displayName" ? (
                <span className="flex items-center gap-1.5">
                  <input
                    autoFocus
                    data-testid="settings-profile-name-input"
                    aria-label={t("settingsProfileNameTitle")}
                    value={profile.draft}
                    maxLength={MAX_DISPLAY_NAME_CHARS}
                    disabled={profile.busy}
                    onChange={(e) => profile.setDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void profile.commit();
                      else if (e.key === "Escape") profile.cancelEdit();
                    }}
                    className="h-6 w-[160px] rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 text-[13px] text-[var(--text-primary)] outline-none focus:border-[var(--accent)]"
                  />
                  <button
                    type="button"
                    data-testid="settings-profile-name-save"
                    aria-label={t("settingsProfileSave")}
                    title={t("settingsProfileSave")}
                    disabled={profile.busy}
                    onClick={() => void profile.commit()}
                    className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <Check className="size-3.5" strokeWidth={2} />
                  </button>
                  <button
                    type="button"
                    aria-label={t("settingsProfileCancel")}
                    title={t("settingsProfileCancel")}
                    onClick={profile.cancelEdit}
                    className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <X className="size-3.5" strokeWidth={2} />
                  </button>
                </span>
              ) : (
                <span className="flex min-w-0 items-center gap-1">
                  <span
                    data-testid="settings-profile-name"
                    className="truncate text-[13.5px] font-semibold text-[var(--text-primary)]"
                  >
                    {profile.displayName}
                  </span>
                  {profile.editable ? (
                    <button
                      type="button"
                      data-testid="settings-profile-name-edit"
                      aria-label={t("settingsProfileNameTitle")}
                      title={t("settingsProfileNameTitle")}
                      onClick={() => profile.startEdit("displayName")}
                      className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <Pencil className="size-3.5" strokeWidth={1.75} />
                    </button>
                  ) : null}
                </span>
              )}
              {accountUsername ? (
                <span className="flex items-center gap-0.5">
                  <span
                    data-testid="settings-account-username"
                    className="text-[12px] text-[var(--text-tertiary)]"
                  >
                    @{accountUsername}
                  </span>
                  <button
                    type="button"
                    onClick={() => void handleCopyAccount()}
                    title={accountCopied ? t("settingsCopiedBtn") : t("settingsAccountCopyName")}
                    aria-label={t("settingsAccountCopyName")}
                    className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    {accountCopied ? (
                      <Check className="size-3.5" strokeWidth={2} />
                    ) : (
                      <Copy className="size-3.5" strokeWidth={1.75} />
                    )}
                  </button>
                </span>
              ) : null}
            </div>
            {profile.editable ? (
              <div className="flex items-center gap-1.5 text-[12px] text-[var(--text-secondary)]">
                <span>{t("settingsProfileAddressLabel")}:</span>
                {profile.editing === "addressName" ? (
                  <>
                    <input
                      autoFocus
                      data-testid="settings-profile-address-input"
                      aria-label={t("settingsProfileAddressLabel")}
                      value={profile.draft}
                      maxLength={MAX_DISPLAY_NAME_CHARS}
                      placeholder={t("settingsProfileAddressPlaceholder")}
                      disabled={profile.busy}
                      onChange={(e) => profile.setDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") void profile.commit();
                        else if (e.key === "Escape") profile.cancelEdit();
                      }}
                      className="h-6 w-[160px] rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 text-[12px] text-[var(--text-primary)] outline-none focus:border-[var(--accent)]"
                    />
                    <button
                      type="button"
                      data-testid="settings-profile-address-save"
                      aria-label={t("settingsProfileSave")}
                      title={t("settingsProfileSave")}
                      disabled={profile.busy}
                      onClick={() => void profile.commit()}
                      className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <Check className="size-3.5" strokeWidth={2} />
                    </button>
                    <button
                      type="button"
                      aria-label={t("settingsProfileCancel")}
                      title={t("settingsProfileCancel")}
                      onClick={profile.cancelEdit}
                      className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <X className="size-3.5" strokeWidth={2} />
                    </button>
                  </>
                ) : (
                  <>
                    <span
                      data-testid="settings-profile-address"
                      className={profile.addressName ? "text-[var(--text-primary)]" : "text-[var(--text-tertiary)]"}
                    >
                      {profile.addressName || t("settingsProfileAddressUnset")}
                    </span>
                    <button
                      type="button"
                      data-testid="settings-profile-address-edit"
                      aria-label={t("settingsProfileAddressLabel")}
                      title={t("settingsProfileAddressLabel")}
                      onClick={() => profile.startEdit("addressName")}
                      className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <Pencil className="size-3.5" strokeWidth={1.75} />
                    </button>
                  </>
                )}
              </div>
            ) : null}
            {profile.error ? (
              <div role="alert" className="text-[11.5px] text-[var(--status-danger-fg)]">
                {profile.error}
              </div>
            ) : null}
          </div>
          {onSignOut ? (
            <Button
              variant="secondary"
              size="xs"
              disabled={signingOut}
              leftIcon={<LogOut strokeWidth={1.75} />}
              onClick={() => {
                setSigningOut(true);
                onSignOut();
              }}
            >
              {signingOut ? t("settingsAccountSigningOut") : t("settingsAccountSignOut")}
            </Button>
          ) : null}
        </div>
      </SettingsGroup>

      {/* Space (separate from the user identity above) */}
      <SectionLabel>{t("settingsSectionSpace")}</SectionLabel>
      <SettingsGroup testId="settings-space-group">
        <SettingsRow
          title={t("settingsSpaceNameTitle")}
          control={
            <div className="flex items-center gap-1.5 text-[12.5px] text-[var(--text-primary)]">
              {renaming ? (
                <>
                  <input
                    autoFocus
                    data-testid="settings-space-name-input"
                    aria-label={t("settingsSpaceRename")}
                    value={renameDraft}
                    placeholder={t("settingsSpaceRenamePlaceholder")}
                    onChange={(e) => setRenameDraft(Array.from(e.target.value).slice(0, SPACE_NAME_MAX_LENGTH).join(""))}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") commitRename();
                      else if (e.key === "Escape") setRenaming(false);
                    }}
                    className="h-6 w-[200px] rounded-md border border-[var(--border-hairline)] bg-[var(--bg-surface)] px-2 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--accent)]"
                  />
                  <button
                    type="button"
                    data-testid="settings-space-name-save"
                    aria-label={t("settingsSpaceRenameSave")}
                    title={t("settingsSpaceRenameSave")}
                    onClick={commitRename}
                    className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <Check className="size-3.5" strokeWidth={2} />
                  </button>
                  <button
                    type="button"
                    aria-label={t("settingsSpaceRenameCancel")}
                    title={t("settingsSpaceRenameCancel")}
                    onClick={() => setRenaming(false)}
                    className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <X className="size-3.5" strokeWidth={2} />
                  </button>
                </>
              ) : (
                <>
                  <span className="truncate" data-testid="settings-space-name">
                    {accountDetail}
                  </span>
                  {!isEnterprise ? (
                    <button
                      type="button"
                      data-testid="settings-space-rename"
                      aria-label={t("settingsSpaceRename")}
                      title={t("settingsSpaceRename")}
                      onClick={startRename}
                      className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <Pencil className="size-3.5" strokeWidth={1.75} />
                    </button>
                  ) : null}
                </>
              )}
              <Badge tone={isEnterprise ? "enterprise" : "neutral"} size="sm">
                {isEnterprise ? enterpriseName || t("enterpriseSpace") : t("personalSpace")}
              </Badge>
            </div>
          }
        />
        <SettingsRow
          title={t("settingsAccountEndpointLabel")}
          control={
            <div className="flex items-center gap-1.5 text-[12px] text-[var(--text-secondary)]">
              <span className="font-mono truncate max-w-[260px]">
                {endpointVisible ? serverUrl || "Same-Origin" : maskedUrl}
              </span>
              <button
                type="button"
                aria-label={endpointVisible ? t("settingsHideBtn") : t("settingsRevealBtn")}
                onClick={() => setEndpointVisible((v) => !v)}
                className="inline-flex size-5 items-center justify-center rounded text-[var(--text-tertiary)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                {endpointVisible ? (
                  <EyeOff className="size-3.5" strokeWidth={1.75} />
                ) : (
                  <Eye className="size-3.5" strokeWidth={1.75} />
                )}
              </button>
            </div>
          }
        />
      </SettingsGroup>

      {/* Enterprise Read-Only Usage Quick Summary (preserves Spec 012 test contract) */}
      {isEnterprise ? (
        <SettingsGroup className="mt-3" testId="enterprise-readonly-usage">
          <SettingsRow
            title={t("settingsEnterpriseUsageTitle")}
            description={t("settingsEnterpriseUsageDesc")}
            control={
              <div className="flex items-center gap-2">
                <Badge tone="enterprise" size="sm">
                  {policyState || "active"}
                </Badge>
                <Button variant="secondary" size="xs" onClick={() => onNavigateTab("usage")}>
                  {t("settingsUsageViewDetailsBtn")}
                </Button>
              </div>
            }
          />
          {activeBranding &&
            (activeBranding.workspace.supportContact ||
              safeHttpUrl(activeBranding.workspace.helpCenterUrl) ||
              safeHttpUrl(activeBranding.workspace.privacyPolicyUrl) ||
              safeHttpUrl(activeBranding.workspace.termsOfServiceUrl) ||
              activeBranding.identity.copyrightText) ? (
            <SettingsRow
              title={locale === "zh-CN" ? "企业品牌与 IT 支持" : "Enterprise Branding & IT Support"}
              description={
                activeBranding.workspace.supportContact ||
                activeBranding.identity.copyrightText ||
                undefined
              }
              control={
                <div className="flex flex-wrap items-center gap-2 text-[12px]">
                  {safeHttpUrl(activeBranding.workspace.helpCenterUrl) ? (
                    <a
                      href={safeHttpUrl(activeBranding.workspace.helpCenterUrl)!}
                      target="_blank"
                      rel="noreferrer"
                      className="text-[var(--accent-text)] hover:underline"
                    >
                      {locale === "zh-CN" ? "帮助中心" : "Help"}
                    </a>
                  ) : null}
                  {safeHttpUrl(activeBranding.workspace.privacyPolicyUrl) ? (
                    <a
                      href={safeHttpUrl(activeBranding.workspace.privacyPolicyUrl)!}
                      target="_blank"
                      rel="noreferrer"
                      className="text-[var(--accent-text)] hover:underline"
                    >
                      {locale === "zh-CN" ? "隐私政策" : "Privacy"}
                    </a>
                  ) : null}
                  {safeHttpUrl(activeBranding.workspace.termsOfServiceUrl) ? (
                    <a
                      href={safeHttpUrl(activeBranding.workspace.termsOfServiceUrl)!}
                      target="_blank"
                      rel="noreferrer"
                      className="text-[var(--accent-text)] hover:underline"
                    >
                      {locale === "zh-CN" ? "服务条款" : "Terms"}
                    </a>
                  ) : null}
                </div>
              }
            />
          ) : null}
        </SettingsGroup>
      ) : null}

      {/* Timezone */}
      <SettingsGroup className="mt-3">
        <SettingsRow
          stackControl
          title={t("settingsTimezoneTitle")}
          description={t("settingsTimezoneDesc")}
          control={
            <Select
              aria-label={t("settingsTimezoneTitle")}
              disabled={tzSaving}
              value={tz?.overrideTimeZone ?? "auto"}
              onValueChange={(next) => void handleTimeZoneChange(next)}
              className="w-[240px] max-w-full"
              align="end"
              searchable
              searchPlaceholder={t("settingsTimezoneSearchPlaceholder")}
              options={[
                {
                  value: "auto",
                  label: `${t("settingsTimezoneAuto")}${
                    tz?.detectedTimeZone || localDetectedTz
                      ? ` (${tz?.detectedTimeZone || localDetectedTz})`
                      : ""
                  }`,
                },
                ...allZones.map((zone) => ({ value: zone, label: zone })),
              ]}
            />
          }
        />
      </SettingsGroup>

      {/* Notifications */}
      <SectionLabel>{t("settingsSectionNotifications")}</SectionLabel>
      <SettingsGroup testId="settings-notifications-panel">
        {isHostedWeb ? (
          <SettingsRow
            title={t("settingsNotifBrowserTitle")}
            control={
              <div className="flex items-center gap-2">
                <Badge
                  tone={webPermission === "granted" ? "success" : "neutral"}
                  size="sm"
                  dot
                >
                  {webPermission === "granted"
                    ? t("settingsNotifBrowserAllowed")
                    : webPermission === "denied"
                      ? t("settingsNotifBrowserBlocked")
                      : t("settingsNotifBrowserPrompt")}
                </Badge>
                {webPermission === "default" && typeof Notification !== "undefined" ? (
                  <Button
                    variant="secondary"
                    size="xs"
                    onClick={() =>
                      void Notification.requestPermission().then(setWebPermission)
                    }
                  >
                    {t("settingsNotifBrowserEnable")}
                  </Button>
                ) : null}
              </div>
            }
          />
        ) : null}

        <SettingsRow
          title={t("settingsNotifBotLevelTitle")}
          description={t("settingsNotifBotLevelDesc")}
          control={
            <Select
              aria-label={t("settingsNotifBotLevelTitle")}
              disabled={notifSaving || !notifPrefs}
              value={notifPrefs?.botMessageLevel ?? "every_message"}
              onValueChange={(next) =>
                void handleNotifPrefUpdate({
                  botMessageLevel: next as BotMessageNotifyLevel,
                })
              }
              align="end"
              options={[
                { value: "every_message", label: t("settingsNotifBotLevelEvery") },
                { value: "final_only", label: t("settingsNotifBotLevelFinal") },
              ]}
            />
          }
        />

        <SettingsRow
          title={t("settingsNotifSmartPauseTitle")}
          description={t("settingsNotifSmartPauseDesc")}
          control={
            <Switch
              checked={notifPrefs?.smartEnabled ?? true}
              disabled={notifSaving || !notifPrefs}
              ariaLabel={t("settingsNotifSmartPauseTitle")}
              onCheckedChange={(checked) => void handleNotifPrefUpdate({ smartEnabled: checked })}
            />
          }
        />


        <SettingsRow
          title={t("settingsNotificationsTestTitle")}
          description={notifyFeedback ?? undefined}
          control={
            <Button
              variant="secondary"
              size="xs"
              leftIcon={<Bell strokeWidth={1.75} />}
              onClick={() => void handleTestNotification()}
            >
              {t("settingsNotificationsTestBtn")}
            </Button>
          }
        />
      </SettingsGroup>

      {/* Features */}
      <SectionLabel>{t("settingsSectionFeatures")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          title={t("settingsFeatureGoalsTitle")}
          description={t("settingsFeatureGoalsDesc")}
          control={
            <Button
              variant="secondary"
              size="xs"
              rightIcon={<ChevronRight strokeWidth={1.75} />}
              onClick={() => onNavigateTab("goals")}
            >
              {t("settingsOpenBtn")}
            </Button>
          }
        />
        <SettingsRow
          title={t("settingsFeatureStreamTitle")}
          description={t("settingsFeatureStreamDesc")}
          control={
            <Switch
              checked={account?.streamBotReplies ?? features?.streamBotReplies ?? true}
              disabled={featureSaving || (!features && account?.streamBotReplies === undefined)}
              ariaLabel={t("settingsFeatureStreamTitle")}
              onCheckedChange={(checked) => void handleToggleStreamReplies(checked)}
            />
          }
        />
        {!isHostedWeb ? (
          <>
            <SettingsRow
              title={t("settingsBotDockToggle")}
              description={t("settingsBotDockHint")}
              control={
                <Switch
                  checked={botDockEnabled}
                  ariaLabel={t("settingsBotDockToggle")}
                  onCheckedChange={handleToggleBotDock}
                />
              }
            />
            {isMacHost && axStatus?.required ? (
              <SettingsRow
                title={t("settingsBotDockAccessibilityTitle")}
                description={t("settingsBotDockAccessibilityDesc")}
                control={
                  <div className="flex items-center gap-2" data-testid="botdock-accessibility">
                    <Badge tone={axStatus.trusted ? "success" : "neutral"} size="sm" dot>
                      {axStatus.trusted ? t("settingsAxGranted") : t("settingsAxNotGranted")}
                    </Badge>
                    {!axStatus.trusted ? (
                      <Button
                        variant="secondary"
                        size="xs"
                        loading={axRequesting}
                        onClick={() => {
                          setAxRequesting(true);
                          void bridge
                            .requestAccessibility?.()
                            .then((next) => setAxStatus(next))
                            .catch(() => undefined)
                            .finally(() => setAxRequesting(false));
                        }}
                      >
                        {t("settingsEnableBtn")}
                      </Button>
                    ) : null}
                  </div>
                }
              />
            ) : null}
          </>
        ) : null}
      </SettingsGroup>

      {/* Appearance */}
      <SectionLabel>{t("settingsSectionAppearance")}</SectionLabel>
      <SettingsGroup>
        <SettingsRow
          title={t("languageLabel")}
          control={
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
          }
        />
        <SettingsRow
          anchor="theme"
          title={t("appearanceLabel")}
          control={
            <SegmentedControl<AppearanceMode>
              ariaLabel={t("appearanceLabel")}
              size="xs"
              value={appearance}
              onChange={onChangeAppearance}
              options={[
                { value: "system", label: t("settingsThemeFollowSystem"), icon: <Monitor strokeWidth={1.75} /> },
                { value: "light", label: t("appearanceLight"), icon: <Sun strokeWidth={1.75} /> },
                { value: "dark", label: t("appearanceDark"), icon: <Moon strokeWidth={1.75} /> },
              ]}
            />
          }
        />
        <SettingsRow
          title={t("accentLabel")}
          control={
            <div className="flex items-center gap-1.5" role="radiogroup" aria-label={t("accentLabel")}>
              {accentSwatches.map((sw) => {
                const selected = accent === sw.value;
                return (
                  <button
                    key={sw.value}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    aria-label={sw.label}
                    onClick={() => onChangeAccent(sw.value)}
                    className={`inline-flex h-7 items-center gap-1.5 rounded-full px-2.5 text-[12px] border transition-colors cursor-pointer ${
                      selected
                        ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--text-primary)] font-medium"
                        : "border-[var(--border-hairline)] bg-[var(--bg-control)] text-[var(--text-secondary)] hover:border-[var(--border-strong)]"
                    }`}
                  >
                    <span
                      className="size-2.5 rounded-full"
                      style={{ background: sw.varName }}
                      aria-hidden="true"
                    />
                    <span>{sw.label}</span>
                  </button>
                );
              })}
            </div>
          }
        />
        {!isHostedWeb ? (
          <SettingsRow
            title={isWindowsHost ? backgroundTitle : `${backgroundTitle} (${glassBackend})`}
            control={
              <SegmentedControl<"liquid" | "solid">
                ariaLabel={backgroundTitle}
                size="xs"
                value={glassDisabled ? "solid" : "liquid"}
                onChange={(m) => onToggleGlassDisabled(m === "solid")}
                options={[
                  { value: "liquid", label: backgroundEffect, icon: <Droplets strokeWidth={1.75} /> },
                  { value: "solid", label: t("glassSolid"), icon: <Square strokeWidth={1.75} /> },
                ]}
              />
            }
          />
        ) : null}
      </SettingsGroup>

      {/* System & Microphone */}
      <SectionLabel>{t("settingsSectionSystem")}</SectionLabel>
      <SettingsGroup>
        {!isHostedWeb ? <DesktopAutostartRows bridge={bridge} locale={locale} /> : null}
        <SettingsRow
          stackControl
          anchor="microphone"
          title={t("settingsMicTitle")}
          description={!micSupported ? t("settingsMicUnsupported") : undefined}
          control={
            <Select
              aria-label={t("settingsMicTitle")}
              disabled={!micSupported}
              value={micDevices.some((d) => d.deviceId === micSelected) ? micSelected : "system-default"}
              onValueChange={(val) => {
                const next = val === "system-default" ? "" : val;
                setMicSelected(next);
                selectMicrophone(next);
              }}
              className="w-[230px] max-w-full"
              align="end"
              options={[
                { value: "system-default", label: t("settingsMicSystemDefault") },
                ...micDevices.map((d, idx) => ({
                  value: d.deviceId,
                  label: d.label || `${t("settingsMicTitle")} ${idx + 1}`,
                })),
              ]}
            />
          }
        />
        <SettingsRow
          title={t("settingsMicAccessTitle")}
          control={
            <div className="flex items-center gap-2">
              <Badge
                tone={micPermission === "granted" ? "success" : "neutral"}
                size="sm"
                dot
              >
                {micPermission === "granted"
                  ? t("settingsMicAccessAllowed")
                  : micPermission === "denied"
                    ? t("settingsMicAccessBlocked")
                    : micPermission === "prompt"
                      ? t("settingsMicAccessPrompt")
                      : t("settingsUnknown")}
              </Badge>
              {showMicRequest ? (
                <Button
                  variant="secondary"
                  size="xs"
                  leftIcon={<Mic strokeWidth={1.75} />}
                  disabled={requesting}
                  onClick={() => void handleRequestMic()}
                >
                  {t("settingsMicEnableBtn")}
                </Button>
              ) : null}
            </div>
          }
        />
        {!isHostedWeb ? (
          <SettingsRow
            title={t("settingsMicSystemSettingsBtn")}
            description={t(isWindowsHost ? "settingsMicWindowsDesc" : "settingsMicSystemSettingsDesc")}
            control={
              <Button
                variant="secondary"
                size="xs"
                disabled={!bridge.openSystemSettings}
                onClick={() => void bridge.openSystemSettings?.("microphone").catch(() => undefined)}
              >
                {t("settingsOpenBtn")}
              </Button>
            }
          />
        ) : null}
      </SettingsGroup>

      {/* Privacy & Location Sharing */}
      <LocationSharingRow
        api={api}
        bridge={bridge}
        locale={locale}
        isHostedWeb={isHostedWeb}
      />
    </div>
  );
}
