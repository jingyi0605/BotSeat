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
  DurableSendJournal,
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
const WEB_DURABLE_JOURNAL_PREFIX = "botseat:durable-send:";
const WEB_STAGING_IDB_NAME = "botseat-durable-staging";
const WEB_STAGING_STORE = "files";
const webNotificationLastSent = new Map<string, number>();
const webNotificationClickListeners = new Set<(payload: NotificationClickPayload) => void>();
const webStagedFallback = new Map<string, Uint8Array>();

function openWebStagingDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === "undefined") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    try {
      const req = indexedDB.open(WEB_STAGING_IDB_NAME, 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(WEB_STAGING_STORE)) {
          db.createObjectStore(WEB_STAGING_STORE);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

async function webStagingPut(key: string, bytes: Uint8Array): Promise<void> {
  const db = await openWebStagingDb();
  if (!db) {
    webStagedFallback.set(key, new Uint8Array(bytes));
    return;
  }
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(WEB_STAGING_STORE, "readwrite");
    tx.objectStore(WEB_STAGING_STORE).put(new Uint8Array(bytes), key);
    tx.oncomplete = () => {
      db.close();
      resolve();
    };
    tx.onerror = () => {
      db.close();
      reject(tx.error ?? new Error("IndexedDB put failed"));
    };
  });
}

async function webStagingGet(key: string): Promise<Uint8Array | null> {
  const db = await openWebStagingDb();
  if (!db) {
    const found = webStagedFallback.get(key);
    return found ? new Uint8Array(found) : null;
  }
  return new Promise<Uint8Array | null>((resolve) => {
    const tx = db.transaction(WEB_STAGING_STORE, "readonly");
    const req = tx.objectStore(WEB_STAGING_STORE).get(key);
    req.onsuccess = () => {
      db.close();
      const val = req.result;
      resolve(val instanceof Uint8Array ? new Uint8Array(val) : null);
    };
    req.onerror = () => {
      db.close();
      resolve(null);
    };
  });
}

async function webStagingDelete(key: string): Promise<void> {
  const db = await openWebStagingDb();
  if (!db) {
    webStagedFallback.delete(key);
    return;
  }
  await new Promise<void>((resolve) => {
    const tx = db.transaction(WEB_STAGING_STORE, "readwrite");
    tx.objectStore(WEB_STAGING_STORE).delete(key);
    tx.oncomplete = () => {
      db.close();
      resolve();
    };
    tx.onerror = () => {
      db.close();
      resolve();
    };
  });
}

async function webStagingPrunePrefix(prefix: string, keepKeys: Set<string>): Promise<number> {
  const db = await openWebStagingDb();
  if (!db) {
    let removed = 0;
    for (const k of Array.from(webStagedFallback.keys())) {
      if (k.startsWith(prefix) && !keepKeys.has(k)) {
        webStagedFallback.delete(k);
        removed += 1;
      }
    }
    return removed;
  }
  return new Promise<number>((resolve) => {
    const tx = db.transaction(WEB_STAGING_STORE, "readwrite");
    const store = tx.objectStore(WEB_STAGING_STORE);
    const req = store.getAllKeys();
    let removed = 0;
    req.onsuccess = () => {
      const keys = (req.result ?? []) as string[];
      for (const k of keys) {
        if (typeof k === "string" && k.startsWith(prefix) && !keepKeys.has(k)) {
          store.delete(k);
          removed += 1;
        }
      }
    };
    tx.oncomplete = () => {
      db.close();
      resolve(removed);
    };
    tx.onerror = () => {
      db.close();
      resolve(removed);
    };
  });
}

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

export interface ScreenBotShortcutConfigPayload {
  kind: "chord" | "accelerator";
  modifier?: "command" | "option" | "shift" | "control";
  accelerator?: string;
}

export interface ScreenBotShortcutStatusView {
  shortcut: ScreenBotShortcutConfigPayload;
  watchFn: boolean;
  mode: "tap" | "poll" | "shortcut" | null;
  fnWatching: boolean;
  inputMonitoringGranted: boolean;
  screenRecordingGranted: boolean;
  displayLabel: string;
}

/**
 * Formats any thrown JS Error or serialized Tauri `DesktopError` (`{ code, message }`)
 * cleanly for display, preventing `[object Object]`.
 */
export function formatDesktopError(err: unknown, fallback = "Operation failed"): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.message === "string" && rec.message.trim()) {
      return rec.message;
    }
    if (typeof rec.error === "string" && rec.error.trim()) {
      return rec.error;
    }
    if (typeof rec.code === "string" && rec.code.trim()) {
      return rec.code;
    }
  }
  return fallback;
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
  durableSendRead(scope: string): Promise<DurableSendJournal | null>;
  durableSendWrite(scope: string, journal: DurableSendJournal): Promise<number>;
  durableSendStageFile(
    scope: string,
    stagingId: string,
    bytes: Uint8Array,
  ): Promise<{ stagingId: string; byteSize: number; sha256?: string }>;
  durableSendReadStaged(scope: string, stagingId: string): Promise<Uint8Array>;
  durableSendDiscardStaged(scope: string, stagingId: string): Promise<void>;
  durableSendPruneOrphans(scope: string, keepIds: string[]): Promise<number>;
  // Phase 4 — ScreenBot & BotDock desktop overlay coordination (no-op in Hosted Web)
  publishScreenBotRoster?(roster: Record<string, unknown> | null): Promise<number>;
  triggerScreenBotCapture?(): Promise<unknown>;
  getScreenBotShortcutStatus?(): Promise<ScreenBotShortcutStatusView>;
  setScreenBotShortcut?(
    shortcut: ScreenBotShortcutConfigPayload,
    watchFn: boolean,
  ): Promise<ScreenBotShortcutStatusView>;
  requestInputMonitoring?(check: boolean): Promise<boolean>;
  replyScreenBotDelivery?(reply: {
    shotId: string;
    accountEpoch: number;
    ok: boolean;
    error?: string | null;
  }): Promise<void>;
  replyScreenBotTranscription?(reply: {
    shotId: string;
    requestId: string;
    accountEpoch: number;
    ok: boolean;
    text?: string | null;
    error?: string | null;
  }): Promise<void>;
  subscribeScreenBotEvents?(handlers: {
    onDeliver?: (payload: {
      shotId: string;
      accountEpoch: number;
      nonce: string;
      botId: string;
      content: string;
      stagingId: string;
      fileName: string;
      mimeType: string;
      byteSize: number;
    }) => void;
    onTranscribe?: (payload: {
      shotId: string;
      requestId: string;
      accountEpoch: number;
      mimeType: string;
      audioBase64: string;
    }) => void;
    onOpenChat?: (botId: string) => void;
  }): () => void;
  publishBotDockState?(state: Record<string, unknown> | null): Promise<string>;
  setBotDockEnabled?(enabled: boolean): Promise<string>;
  replyBotDockDelivery?(reply: {
    deliveryId: string;
    accountEpoch: number;
    ok: boolean;
    error?: string | null;
  }): Promise<string>;
  subscribeBotDockEvents?(handlers: {
    onDeliver?: (payload: {
      deliveryId: string;
      nonce: string;
      accountEpoch: number;
      botId: string;
      mode: "chat" | "outcome";
      content: string;
      stagedAttachments: Array<{
        stagingId: string;
        fileName: string;
        mimeType: string;
        byteSize: number;
      }>;
    }) => void;
    onNavigate?: (payload: { section: "chat" | "outcomes"; botId?: string }) => void;
  }): () => void;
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

  async durableSendRead(scope: string): Promise<DurableSendJournal | null> {
    if (isTauriDesktop()) {
      return invoke<DurableSendJournal | null>("durable_send_read", { scope });
    }
    const raw = safeStorageGet(`${WEB_DURABLE_JOURNAL_PREFIX}${scope}`);
    if (!raw) return null;
    try {
      return JSON.parse(raw) as DurableSendJournal;
    } catch {
      return null;
    }
  },

  async durableSendWrite(scope: string, journal: DurableSendJournal): Promise<number> {
    if (isTauriDesktop()) {
      return invoke<number>("durable_send_write", { scope, journal });
    }
    safeStorageSet(`${WEB_DURABLE_JOURNAL_PREFIX}${scope}`, JSON.stringify(journal));
    return Date.now();
  },

  async durableSendStageFile(
    scope: string,
    stagingId: string,
    bytes: Uint8Array,
  ): Promise<{ stagingId: string; byteSize: number; sha256?: string }> {
    if (isTauriDesktop()) {
      // Zero-JSON raw binary IPC via Tauri v2 `tauri::ipc::Request`
      return invoke<{ stagingId: string; byteSize: number; sha256?: string }>(
        "durable_send_stage_file",
        bytes,
        { headers: { "x-scope": encodeURIComponent(scope), "x-staging-id": stagingId } },
      );
    }
    await webStagingPut(`${scope}::${stagingId}`, bytes);
    return { stagingId, byteSize: bytes.byteLength };
  },

  async durableSendReadStaged(scope: string, stagingId: string): Promise<Uint8Array> {
    if (isTauriDesktop()) {
      // Zero-JSON raw binary IPC via Tauri v2 `tauri::ipc::Response`
      const buf = await invoke<ArrayBuffer>("durable_send_read_staged", { scope, stagingId });
      return new Uint8Array(buf);
    }
    const found = await webStagingGet(`${scope}::${stagingId}`);
    if (!found) {
      throw new Error(`Staged attachment not found: ${stagingId}`);
    }
    return found;
  },

  async durableSendDiscardStaged(scope: string, stagingId: string): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("durable_send_discard_staged", { scope, stagingId });
      return;
    }
    await webStagingDelete(`${scope}::${stagingId}`);
  },

  async durableSendPruneOrphans(scope: string, keepIds: string[]): Promise<number> {
    if (isTauriDesktop()) {
      return invoke<number>("durable_send_prune_orphans", { scope, keepIds });
    }
    const prefix = `${scope}::`;
    const keepKeys = new Set(keepIds.map((id) => `${prefix}${id}`));
    return webStagingPrunePrefix(prefix, keepKeys);
  },

  async publishScreenBotRoster(roster: Record<string, unknown> | null): Promise<number> {
    if (!isTauriDesktop()) return 0;
    return invoke<number>("screenbot_publish_roster", { roster });
  },

  async triggerScreenBotCapture(): Promise<unknown> {
    if (!isTauriDesktop()) return null;
    return invoke("screenbot_trigger_capture");
  },

  async getScreenBotShortcutStatus(): Promise<ScreenBotShortcutStatusView> {
    if (isTauriDesktop()) {
      return invoke<ScreenBotShortcutStatusView>("screenbot_shortcut_status");
    }
    const isMac =
      typeof navigator !== "undefined" && /mac/i.test(navigator.platform || navigator.userAgent);
    return {
      shortcut: isMac
        ? { kind: "chord", modifier: "command" }
        : { kind: "accelerator", accelerator: "Ctrl+Shift+2" },
      watchFn: isMac,
      mode: isMac ? "poll" : "shortcut",
      fnWatching: isMac,
      inputMonitoringGranted: false,
      screenRecordingGranted: true,
      displayLabel: isMac ? "DoubleCommand" : "Ctrl+Shift+2",
    };
  },

  async setScreenBotShortcut(
    shortcut: ScreenBotShortcutConfigPayload,
    watchFn: boolean,
  ): Promise<ScreenBotShortcutStatusView> {
    if (isTauriDesktop()) {
      return invoke<ScreenBotShortcutStatusView>("screenbot_shortcut_set", { shortcut, watchFn });
    }
    return {
      shortcut,
      watchFn,
      mode: shortcut.kind === "chord" ? "poll" : "shortcut",
      fnWatching: watchFn,
      inputMonitoringGranted: false,
      screenRecordingGranted: true,
      displayLabel:
        shortcut.kind === "chord"
          ? `Double${(shortcut.modifier ?? "command").replace(/^\w/, (c) => c.toUpperCase())}`
          : (shortcut.accelerator ?? "Ctrl+Shift+2"),
    };
  },

  async requestInputMonitoring(check: boolean): Promise<boolean> {
    if (!isTauriDesktop()) return false;
    return invoke<boolean>("screenbot_request_input_monitoring", { check });
  },

  async replyScreenBotDelivery(reply: {
    shotId: string;
    accountEpoch: number;
    ok: boolean;
    error?: string | null;
  }): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke("screenbot_reply_delivery", { reply });
  },

  async replyScreenBotTranscription(reply: {
    shotId: string;
    requestId: string;
    accountEpoch: number;
    ok: boolean;
    text?: string | null;
    error?: string | null;
  }): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke("screenbot_reply_transcription", { reply });
  },

  subscribeScreenBotEvents(handlers): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    const unsubs: Array<() => void> = [];
    const register = <T,>(event: string, cb: (payload: T) => void) => {
      void listen<T>(event, (ev) => {
        if (!disposed) cb(ev.payload);
      }).then((u) => {
        if (disposed) {
          u();
        } else {
          unsubs.push(u);
        }
      });
    };

    if (handlers.onDeliver) {
      register<Parameters<NonNullable<typeof handlers.onDeliver>>[0]>(
        "screenbot:deliver",
        (p) => handlers.onDeliver?.(p),
      );
    }
    if (handlers.onTranscribe) {
      register<Parameters<NonNullable<typeof handlers.onTranscribe>>[0]>(
        "screenbot:transcribe",
        (p) => handlers.onTranscribe?.(p),
      );
    }
    if (handlers.onOpenChat) {
      register<{ botId: string }>("screenbot:open-chat", (p) => {
        if (p?.botId) handlers.onOpenChat?.(p.botId);
      });
    }
    return () => {
      disposed = true;
      for (const u of unsubs) u();
    };
  },

  async publishBotDockState(state: Record<string, unknown> | null): Promise<string> {
    if (!isTauriDesktop()) return "off";
    return invoke<string>("botdock_publish_state", { state });
  },

  async setBotDockEnabled(enabled: boolean): Promise<string> {
    if (!isTauriDesktop()) return "off";
    return invoke<string>("botdock_set_enabled", { enabled });
  },

  async replyBotDockDelivery(reply: {
    deliveryId: string;
    accountEpoch: number;
    ok: boolean;
    error?: string | null;
  }): Promise<string> {
    if (!isTauriDesktop()) return "off";
    return invoke<string>("botdock_reply_delivery", { reply });
  },

  subscribeBotDockEvents(handlers): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    const unsubs: Array<() => void> = [];
    const register = <T,>(event: string, cb: (payload: T) => void) => {
      void listen<T>(event, (ev) => {
        if (!disposed) cb(ev.payload);
      }).then((u) => {
        if (disposed) {
          u();
        } else {
          unsubs.push(u);
        }
      });
    };

    if (handlers.onDeliver) {
      register<Parameters<NonNullable<typeof handlers.onDeliver>>[0]>(
        "botdock:deliver",
        (p) => handlers.onDeliver?.(p),
      );
    }
    if (handlers.onNavigate) {
      register<{ section: "chat" | "outcomes"; botId?: string }>("botdock:navigate", (p) =>
        handlers.onNavigate?.(p),
      );
    }
    return () => {
      disposed = true;
      for (const u of unsubs) u();
    };
  },
};
