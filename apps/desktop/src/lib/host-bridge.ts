import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  applyGlassCapabilitiesToDocument,
  getGlassCapabilities,
  isHostedWebMode,
  isTauriDesktop,
  setNativeGlassEnabled,
  setNativeTheme,
  type GlassCapabilities,
} from "./glass";
import {
  DEFAULT_IN_APP_SHORTCUTS,
  detectShortcutPlatform,
  validateShortcutClient,
  type KeyboardShortcutsView,
} from "./shortcuts";
import type { AccentColor, AppearanceMode, Locale } from "./theme";
import type {
  NotificationClickPayload,
  NotificationDispatchResult,
  NotificationRequestPayload,
  SavedConnectionProfile,
  SpaceKind,
} from "./types";

const WEB_TOKEN_STORAGE_KEY = "botseat:web-auth-token";
const WEB_PROFILE_STORAGE_KEY = "botseat:last-connection-profile";
const WEB_PREFS_STORAGE_KEY = "botseat:desktop-prefs";
const WEB_SHORTCUTS_STORAGE_KEY = "botseat:keyboard-shortcuts";
const webNotificationLastSent = new Map<string, number>();
const webNotificationClickListeners = new Set<(payload: NotificationClickPayload) => void>();

export interface HostPrefs {
  locale: Locale;
  theme: AppearanceMode;
  accent: AccentColor;
  disableNativeGlass: boolean;
  botdockEnabled?: boolean;
  stopServiceOnQuit?: boolean;
  trayCloseNotified?: boolean;
  updateTrack?: "stable" | "beta";
}

export const DEFAULT_HOST_PREFS: HostPrefs = {
  locale: "zh-CN",
  theme: "system",
  accent: "black",
  disableNativeGlass: false,
  botdockEnabled: false,
  updateTrack: "stable",
};

/**
 * Computes a deterministic partition scope string isolating tokens and local state
 * by space kind, normalized origin, enterprise ID, and user ID (aligned with Spec 011 / 014).
 */
export function buildAuthScope(params: {
  spaceKind: SpaceKind;
  serverUrl: string;
  enterpriseId?: string | null;
  userId?: string | null;
}): string {
  const origin = normalizeServerOrigin(params.serverUrl);
  const ent = params.spaceKind === "enterprise" ? params.enterpriseId || "enterprise" : "personal";
  const user = params.userId || "session";
  return `${params.spaceKind}|${origin}|${ent}|${user}`;
}

export function normalizeServerOrigin(rawUrl: string): string {
  const trimmed = rawUrl.trim().replace(/\/+$/, "");
  if (!trimmed) {
    return "";
  }
  try {
    const parsed = new URL(trimmed);
    return parsed.origin;
  } catch {
    return trimmed;
  }
}

export function resolveApiBaseUrl(configuredServerUrl: string): string {
  if (isHostedWebMode() && typeof window !== "undefined" && window.location?.origin) {
    return window.location.origin;
  }
  return normalizeServerOrigin(configuredServerUrl);
}

function safeStorageGet(key: string): string | null {
  try {
    return typeof localStorage !== "undefined" ? localStorage.getItem(key) : null;
  } catch {
    return null;
  }
}

function safeStorageSet(key: string, value: string): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(key, value);
    }
  } catch {
    // Private browsing or quota exceeded: silently stay in-memory per Spec 012 §7.3
  }
}

function safeStorageRemove(key: string): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.removeItem(key);
    }
  } catch {
    // Ignore storage unavailability
  }
}

export interface HostBridge {
  readonly isDesktop: boolean;
  readonly isHostedWeb: boolean;
  readAuthToken(scope: string): Promise<string | null>;
  writeAuthToken(scope: string, token: string): Promise<void>;
  clearAuthToken(scope: string): Promise<void>;
  readLastProfile(): SavedConnectionProfile | null;
  writeLastProfile(profile: SavedConnectionProfile | null): void;
  readPrefs(): Promise<HostPrefs>;
  writePrefs(patch: Partial<HostPrefs>): Promise<HostPrefs>;
  getGlassCapabilities(): Promise<GlassCapabilities>;
  setNativeGlassEnabled(enabled: boolean): Promise<GlassCapabilities>;
  setNativeTheme(theme: AppearanceMode): Promise<void>;
  applyGlassCapabilities(caps: GlassCapabilities): void;
  subscribeCrossTabSignOut(onSignOut: () => void): () => void;
  getShortcuts(): Promise<KeyboardShortcutsView>;
  setShortcut(action: string, binding: string | null): Promise<KeyboardShortcutsView>;
  setShortcutRecording(recording: boolean): Promise<KeyboardShortcutsView>;
  showNotification(payload: NotificationRequestPayload): Promise<NotificationDispatchResult>;
  subscribeNotificationClick(onClick: (payload: NotificationClickPayload) => void): () => void;
}

export const hostBridge: HostBridge = {
  get isDesktop() {
    return isTauriDesktop();
  },
  get isHostedWeb() {
    return isHostedWebMode();
  },

  async readAuthToken(scope: string): Promise<string | null> {
    if (isTauriDesktop()) {
      return invoke<string | null>("auth_store_read", { scope });
    }
    return safeStorageGet(WEB_TOKEN_STORAGE_KEY);
  },

  async writeAuthToken(scope: string, token: string): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("auth_store_write", { scope, token });
      return;
    }
    safeStorageSet(WEB_TOKEN_STORAGE_KEY, token);
  },

  async clearAuthToken(scope: string): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("auth_store_clear", { scope });
      return;
    }
    safeStorageRemove(WEB_TOKEN_STORAGE_KEY);
  },

  readLastProfile(): SavedConnectionProfile | null {
    const raw = safeStorageGet(WEB_PROFILE_STORAGE_KEY);
    if (!raw) {
      return null;
    }
    try {
      return JSON.parse(raw) as SavedConnectionProfile;
    } catch {
      return null;
    }
  },

  writeLastProfile(profile: SavedConnectionProfile | null): void {
    if (!profile) {
      safeStorageRemove(WEB_PROFILE_STORAGE_KEY);
      return;
    }
    safeStorageSet(WEB_PROFILE_STORAGE_KEY, JSON.stringify(profile));
  },

  async readPrefs(): Promise<HostPrefs> {
    if (isTauriDesktop()) {
      try {
        const remote = await invoke<Partial<HostPrefs>>("desktop_prefs_get");
        return { ...DEFAULT_HOST_PREFS, ...remote };
      } catch {
        return DEFAULT_HOST_PREFS;
      }
    }
    const raw = safeStorageGet(WEB_PREFS_STORAGE_KEY);
    if (!raw) {
      return DEFAULT_HOST_PREFS;
    }
    try {
      return { ...DEFAULT_HOST_PREFS, ...(JSON.parse(raw) as Partial<HostPrefs>) };
    } catch {
      return DEFAULT_HOST_PREFS;
    }
  },

  async writePrefs(patch: Partial<HostPrefs>): Promise<HostPrefs> {
    if (isTauriDesktop()) {
      const updated = await invoke<Partial<HostPrefs>>("desktop_prefs_set", { patch });
      return { ...DEFAULT_HOST_PREFS, ...updated };
    }
    const current = await this.readPrefs();
    const next = { ...current, ...patch };
    safeStorageSet(WEB_PREFS_STORAGE_KEY, JSON.stringify(next));
    return next;
  },

  getGlassCapabilities,
  setNativeGlassEnabled,
  setNativeTheme,
  applyGlassCapabilities: applyGlassCapabilitiesToDocument,

  subscribeCrossTabSignOut(onSignOut: () => void): () => void {
    if (typeof window === "undefined" || isTauriDesktop()) {
      return () => {};
    }
    const listener = (event: StorageEvent) => {
      if (event.key === WEB_TOKEN_STORAGE_KEY && event.newValue === null) {
        onSignOut();
      }
    };
    window.addEventListener("storage", listener);
    return () => window.removeEventListener("storage", listener);
  },

  async getShortcuts(): Promise<KeyboardShortcutsView> {
    const platform = detectShortcutPlatform();
    const defaultScreenbot = platform === "macos" ? "DoubleCommand" : "Ctrl+Shift+2";
    if (isTauriDesktop()) {
      try {
        return await invoke<KeyboardShortcutsView>("shortcuts_get");
      } catch {
        return {
          bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
          screenbotShortcut: defaultScreenbot,
          recording: false,
        };
      }
    }
    const raw = safeStorageGet(WEB_SHORTCUTS_STORAGE_KEY);
    if (raw) {
      try {
        const parsed = JSON.parse(raw) as Partial<KeyboardShortcutsView>;
        return {
          bindings: { ...DEFAULT_IN_APP_SHORTCUTS, ...(parsed.bindings ?? {}) },
          screenbotShortcut: parsed.screenbotShortcut ?? defaultScreenbot,
          recording: false,
        };
      } catch {
        // fallback below
      }
    }
    return {
      bindings: { ...DEFAULT_IN_APP_SHORTCUTS },
      screenbotShortcut: defaultScreenbot,
      recording: false,
    };
  },

  async setShortcut(action: string, binding: string | null): Promise<KeyboardShortcutsView> {
    if (isTauriDesktop()) {
      return invoke<KeyboardShortcutsView>("shortcuts_set", { action, binding });
    }
    const current = await this.getShortcuts();
    const nextBindings = { ...current.bindings };
    let nextScreenbot = current.screenbotShortcut;
    if (binding && binding.trim()) {
      const check = validateShortcutClient(
        action,
        binding,
        current.bindings,
        current.screenbotShortcut,
      );
      if (!check.ok || !check.normalized) {
        throw new Error(check.message ?? "Invalid shortcut");
      }
      if (action === "screenbot") {
        nextScreenbot = check.normalized;
      } else {
        nextBindings[action] = check.normalized;
      }
    } else if (action !== "screenbot") {
      delete nextBindings[action];
    }
    const next: KeyboardShortcutsView = {
      bindings: nextBindings,
      screenbotShortcut: nextScreenbot,
      recording: current.recording,
    };
    safeStorageSet(WEB_SHORTCUTS_STORAGE_KEY, JSON.stringify(next));
    return next;
  },

  async setShortcutRecording(recording: boolean): Promise<KeyboardShortcutsView> {
    if (isTauriDesktop()) {
      return invoke<KeyboardShortcutsView>("shortcuts_set_recording", { recording });
    }
    const current = await this.getShortcuts();
    return { ...current, recording };
  },

  async showNotification(payload: NotificationRequestPayload): Promise<NotificationDispatchResult> {
    if (isTauriDesktop()) {
      return invoke<NotificationDispatchResult>("notification_show", { payload });
    }
    const focused = typeof document !== "undefined" && document.hasFocus();
    if (focused && !payload.forceWhenFocused) {
      return { shown: false, suppressedReason: "window_focused" };
    }
    if (typeof Notification === "undefined") {
      return { shown: false, suppressedReason: "unsupported" };
    }
    let permission = Notification.permission;
    if (permission === "default" && typeof Notification.requestPermission === "function") {
      try {
        permission = await Notification.requestPermission();
      } catch {
        permission = "denied";
      }
    }
    if (permission !== "granted") {
      return { shown: false, suppressedReason: "permission_denied" };
    }
    const now = Date.now();
    const prev = webNotificationLastSent.get(payload.channelId);
    if (prev !== undefined && now - prev < 5000) {
      return { shown: false, suppressedReason: "throttled_5s" };
    }
    webNotificationLastSent.set(payload.channelId, now);
    try {
      const notice = new Notification(payload.title, {
        body: payload.body,
        tag: payload.channelId,
      });
      notice.onclick = () => {
        if (typeof window !== "undefined") {
          window.focus();
        }
        for (const cb of webNotificationClickListeners) {
          cb({
            channelId: payload.channelId,
            messageId: payload.messageId,
            threadId: payload.threadId,
          });
        }
      };
      return { shown: true, suppressedReason: null };
    } catch {
      webNotificationLastSent.delete(payload.channelId);
      return { shown: false, suppressedReason: "web_dispatch_failed" };
    }
  },

  subscribeNotificationClick(onClick: (payload: NotificationClickPayload) => void): () => void {
    if (!isTauriDesktop()) {
      webNotificationClickListeners.add(onClick);
      return () => {
        webNotificationClickListeners.delete(onClick);
      };
    }
    let unlisten: (() => void) | null = null;
    void listen<NotificationClickPayload>("notification:click", (event) => {
      if (event.payload?.channelId) {
        onClick(event.payload);
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  },
};
