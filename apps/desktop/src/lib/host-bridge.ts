import { getEnterprisePolicy } from "../stores/enterprise-policy";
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
import {
  clearWebAuthToken,
  readWebAuthToken,
  subscribeCrossTabWebSignOut,
  writeWebAuthToken,
} from "./web-auth-storage";
import { normalizeOriginUrl, resolveRuntimeApiBaseUrl } from "./runtime-url";
import type { EnterpriseBrandingChromePayload } from "./enterprise-branding";
import type { AccentColor, AppearanceMode, Locale } from "./theme";
import type {
  DurableSendJournal,
  NotificationClickPayload,
  NotificationDispatchResult,
  NotificationRequestPayload,
  SavedConnectionProfile,
  SpaceKind,
} from "./types";

const SAVED_SPACES_KEY = "botseat:saved-spaces";
const WEB_PROFILE_STORAGE_KEY = "botseat:last-connection-profile";
const WEB_PREFS_STORAGE_KEY = "botseat:desktop-prefs";
const WEB_SHORTCUTS_STORAGE_KEY = "botseat:keyboard-shortcuts";
const WEB_DURABLE_JOURNAL_PREFIX = "botseat:durable-send:";
const WEB_STAGING_IDB_NAME = "botseat-durable-staging";
const WEB_STAGING_STORE = "files";
const WEB_DRAFT_ATT_IDB_NAME = "botseat-chat-draft-attachments";
const WEB_DRAFT_ATT_STORE = "files";
const webNotificationLastSent = new Map<string, number>();
const webNotificationClickListeners = new Set<(payload: NotificationClickPayload) => void>();
const webStagedFallback = new Map<string, Uint8Array>();
const webDraftAttFallback = new Map<string, Uint8Array>();

function openWebDraftAttachmentsDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === "undefined") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    try {
      const req = indexedDB.open(WEB_DRAFT_ATT_IDB_NAME, 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(WEB_DRAFT_ATT_STORE)) {
          db.createObjectStore(WEB_DRAFT_ATT_STORE);
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
}

async function webDraftAttPut(key: string, bytes: Uint8Array): Promise<void> {
  const db = await openWebDraftAttachmentsDb();
  if (!db) {
    webDraftAttFallback.set(key, new Uint8Array(bytes));
    return;
  }
  await new Promise<void>((resolve, reject) => {
    const tx = db.transaction(WEB_DRAFT_ATT_STORE, "readwrite");
    tx.objectStore(WEB_DRAFT_ATT_STORE).put(new Uint8Array(bytes), key);
    tx.oncomplete = () => {
      db.close();
      resolve();
    };
    tx.onerror = () => {
      db.close();
      reject(tx.error ?? new Error("IndexedDB draft attachment put failed"));
    };
  });
}

async function webDraftAttGet(key: string): Promise<Uint8Array | null> {
  const db = await openWebDraftAttachmentsDb();
  if (!db) {
    const found = webDraftAttFallback.get(key);
    return found ? new Uint8Array(found) : null;
  }
  return new Promise<Uint8Array | null>((resolve) => {
    const tx = db.transaction(WEB_DRAFT_ATT_STORE, "readonly");
    const req = tx.objectStore(WEB_DRAFT_ATT_STORE).get(key);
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

async function webDraftAttDelete(key: string): Promise<void> {
  const db = await openWebDraftAttachmentsDb();
  if (!db) {
    webDraftAttFallback.delete(key);
    return;
  }
  await new Promise<void>((resolve) => {
    const tx = db.transaction(WEB_DRAFT_ATT_STORE, "readwrite");
    tx.objectStore(WEB_DRAFT_ATT_STORE).delete(key);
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

async function webDraftAttPrunePrefix(prefix: string, keepKeys: Set<string>): Promise<number> {
  const db = await openWebDraftAttachmentsDb();
  if (!db) {
    let removed = 0;
    for (const k of Array.from(webDraftAttFallback.keys())) {
      if (k.startsWith(prefix) && !keepKeys.has(k)) {
        webDraftAttFallback.delete(k);
        removed += 1;
      }
    }
    return removed;
  }
  return new Promise<number>((resolve) => {
    const tx = db.transaction(WEB_DRAFT_ATT_STORE, "readwrite");
    const store = tx.objectStore(WEB_DRAFT_ATT_STORE);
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
  localComputerControl?: Record<string, number>;
  hostScreenEnabled?: boolean;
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
  return normalizeOriginUrl(rawUrl);
}

export function resolveApiBaseUrl(configuredServerUrl: string): string {
  return resolveRuntimeApiBaseUrl(configuredServerUrl);
}

// Only connection metadata belongs in the menu. Credentials stay in the native vault.
export type SavedSpace = Pick<SavedConnectionProfile, "serverUrl" | "spaceKind" | "enterpriseId" | "enterpriseName"> & {
  userId?: string;
};

export function rememberSpace(profile: SavedConnectionProfile): SavedSpace[] {
  const current: SavedSpace = {
    serverUrl: profile.serverUrl,
    spaceKind: profile.spaceKind,
    enterpriseId: profile.enterpriseId,
    enterpriseName: profile.enterpriseName,
    userId: profile.user?.id,
  };
  const spaces = [current, ...readSavedSpaces().filter((entry) => normalizeServerOrigin(entry.serverUrl) !== current.serverUrl)];
  safeStorageSet(SAVED_SPACES_KEY, JSON.stringify(spaces));
  return spaces;
}

/** Drops the saved record for a server from the space switcher and returns the remaining list. */
export function forgetSpace(serverUrl: string): SavedSpace[] {
  const origin = normalizeServerOrigin(serverUrl);
  const spaces = readSavedSpaces().filter((entry) => normalizeServerOrigin(entry.serverUrl) !== origin);
  safeStorageSet(SAVED_SPACES_KEY, JSON.stringify(spaces));
  return spaces;
}

function readSavedSpaces(): SavedSpace[] {
  try {
    const entries = JSON.parse(safeStorageGet(SAVED_SPACES_KEY) ?? "[]");
    if (!Array.isArray(entries)) return [];
    return entries.filter((entry) =>
      typeof entry?.serverUrl === "string" &&
      /^https?:\/\//.test(entry.serverUrl) &&
      (entry.spaceKind === "personal" || entry.spaceKind === "enterprise") &&
      (!entry.enterpriseName || typeof entry.enterpriseName === "string")
    );
  } catch {
    // Rebuild damaged history from the authenticated connection.
    return [];
  }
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

export interface DriveCandidate {
  path: string;
  label: string;
  filesystem: string;
  recommended: boolean;
}

export interface LocalDeployStatusView {
  cliAvailable: boolean;
  cliPath: string;
  installed: boolean;
  apiPort: number;
  sandboxProvider: string;
  engine: string;
  installDir: string;
  drives: DriveCandidate[];
  busy: boolean;
  expectedCoreServices: string[];
  hasPendingResume?: boolean;
}

export interface EnginePreflightSnapshot {
  cliAvailable: boolean;
  cliPath: string;
  cpuCores: number;
  totalMemoryBytes?: number;
  freeDiskBytes?: number;
  defaultPortAvailable: boolean;
  defaultInstallDir: string;
  drives: DriveCandidate[];
  hasPendingResume: boolean;
  externalEngine?: Record<string, unknown> | null;
  managedEngine?: Record<string, unknown> | null;
}

export interface LocalDeployProgressEvent {
  deployId?: string;
  kind: string;
  stage?: string | null;
  message: string;
  percent?: number | null;
  errorCode?: string | null;
  errorField?: string | null;
  action?: string | null;
  payload?: unknown;
}

export type SshAuthRequest =
  | { kind: "agent" }
  | { kind: "key"; keyPath: string; passphrase?: string }
  | { kind: "password"; password: string };

export interface SshDiscoverRequest {
  host: string;
  port: number;
  username: string;
  auth: SshAuthRequest;
  remoteDir?: string;
}

export interface DiscoveredOutcomeGoInstance {
  id: string;
  sourceKind: "local" | "ssh";
  label: string;
  installDir?: string | null;
  composeProject: string;
  version?: string | null;
  running: boolean;
  runningServices: string[];
  volumes: string[];
  hasPostgresVolume: boolean;
  hasEnvSecrets: boolean;
  sshHost?: string | null;
}

export interface MigrationPullSummary {
  tablesImported: number;
  totalRecords: number;
  assetsImported: number;
  reencryptedFields: number;
  providersImported: number;
  workspaceFilesCopied: number;
  agentDataFilesCopied: number;
  ownerUsername?: string | null;
  warnings: string[];
  reauthNotice: string[];
}

export type LocalMigrateStartRequest = (
  | { targetUrl: string; setupCode?: string; uploadTicket?: string }
  | { engine: string; apiPort: number; sandboxProvider: string; installDir?: string }
) & {
  sourceKind: "local" | "ssh";
  sourceInstallDir?: string;
  sourceComposeProject?: string;
  ssh?: SshDiscoverRequest;
  stopSourceServices?: boolean;
  copyWorkspace?: boolean;
  copyAgentData?: boolean;
};

export interface DesktopAutostartStatusView {
  enabled: boolean;
  minimizedToTray: boolean;
  supported: boolean;
}

export interface BackgroundPrefsView {
  stopServiceOnQuit: boolean;
}

export type DesktopUpdateFailureKind =
  | "service-unavailable"
  | "feed-http-status"
  | "feed-malformed"
  | "signature-invalid"
  | "download-failed"
  | "apply-unsupported"
  | "unknown";

/** The desktop updater state the host publishes on every change (`desktop-update:changed`). */
export interface DesktopUpdateSnapshot {
  currentVersion: string;
  latestVersion: string | null;
  status:
    | "idle"
    | "checking"
    | "up-to-date"
    | "available"
    | "downloading"
    | "downloaded"
    | "installing"
    | "error";
  progress: number | null;
  message: string | null;
  failureKind: DesktopUpdateFailureKind | null;
  track: "stable" | "beta";
}

export interface DesktopReleaseNotesView {
  version: string;
  /** Markdown as published on the release, or null when the release has no notes. */
  notes: string | null;
  notesTruncated?: boolean;
  url: string;
}

export interface PluginOAuthCallbackEvent {
  flowId: string;
  connectionId: string;
  scope: string;
  redirectUri?: string | null;
  status: string;
  ok: boolean;
  code?: string | null;
  state?: string | null;
  error?: string | null;
  errorDescription?: string | null;
  iss?: string | null;
}

export interface CliCommandOutcome {
  ok: boolean;
  exitCode: number;
  stdout: string;
  stderr: string;
  json?: Record<string, unknown> | null;
}

export interface DetectedSystemProxyView {
  enabled: boolean;
  protocol: string;
  host: string;
  port: number;
  noProxy: string;
  source: string;
}

export interface DesktopUpdateStatusView {
  currentVersion: string;
  track: "stable" | "beta";
  configured: boolean;
  endpoint?: string | null;
  downloadedVersion?: string | null;
  /** Latest successful check (background or manual) recorded by the native updater. */
  lastCheck?: DesktopUpdateCheckView | null;
  /** Unix epoch milliseconds of `lastCheck`. */
  lastCheckedAt?: number | null;
  /** Current updater state; older hosts omit it. */
  snapshot?: DesktopUpdateSnapshot;
}

export interface DesktopUpdateCheckView {
  currentVersion: string;
  track: "stable" | "beta";
  available: boolean;
  version?: string | null;
  pubDate?: string | null;
  notes?: string | null;
  notesTruncated: boolean;
  failureKind?: string | null;
  errorMessage?: string | null;
  releaseUrl?: string | null;
  downloadUrl?: string | null;
}

export interface DeepLinkRouteEvent {
  route: "settings" | "chat" | "outcomes" | "oAuthCallback" | "enterpriseConnect";
  section?: string;
  panel?: string | null;
  channelId?: string | null;
  messageId?: string | null;
  outcomeId?: string | null;
  flowId?: string | null;
  code?: string | null;
  state?: string | null;
  error?: string | null;
  errorDescription?: string | null;
  iss?: string | null;
  hubUrl?: string | null;
  enterpriseSlug?: string | null;
  enterpriseName?: string | null;
}

export interface FaviconFetchView {
  host: string;
  mimeType: string;
  cachePath: string;
  fromCache: boolean;
  byteSize: number;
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

export interface AssetApplication {
  id: string;
  name: string;
  preferred: boolean;
  icon: string | null;
}

export interface BrowserNetworkSharingView {
  supported: boolean;
  connected: boolean;
  sharingAllowed: boolean;
  providing: boolean;
  serverUrl: string | null;
  deploymentId: string | null;
  activeStreams: number;
  lastError: string | null;
}

export type HostMessagesGrantState = "granted" | "denied" | "notAsked" | "unknown";

export interface HostMessagesPermissionsView {
  fullDiskAccess: boolean;
  automation: HostMessagesGrantState;
  contacts: HostMessagesGrantState;
}

export interface DesktopHostBridgeStatusView {
  machineId: string;
  label: string;
  configured: boolean;
  connected: boolean;
  spaceKind: SpaceKind | null;
  error: string | null;
  screenSupported?: boolean;
  screenEnabled: boolean;
  screenSessionState: "idle" | "active" | "stopped";
  screenPermissions: {
    screenRecording: boolean;
    accessibility: boolean;
  };
  messagesSupported?: boolean;
  messagesEnabled?: boolean;
  messagesPermissions?: HostMessagesPermissionsView;
  browserNetwork: BrowserNetworkSharingView;
}

/** Allow-listed OS privacy panes (Spec 012.1). */
export type SystemSettingsPane =
  | "microphone"
  | "accessibility"
  | "input-monitoring"
  | "location"
  | "keyboard";

/** macOS Accessibility trust; `required = false` on platforms without such a grant. */
export interface AccessibilityStatusView {
  required: boolean;
  trusted: boolean;
}

/** One native location fix from the desktop host. */
export interface HostLocationFix {
  latitude: number;
  longitude: number;
  accuracyMeters?: number | null;
}

export interface BotScreenPolicySnapshot {
  allowView: boolean;
  allowTakeover: boolean;
  allowClipboardCopy: boolean;
  allowClipboardPaste: boolean;
}

export interface BotScreenOpenRequest {
  botId: string;
  botName: string;
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  enterprisePaused: boolean;
  baseUrl: string;
  supportsClipboard: boolean;
  policy: BotScreenPolicySnapshot;
}

export interface BotScreenContextUpdate {
  locale: Locale;
  appearance: AppearanceMode;
  accent: AccentColor;
  enterprisePaused: boolean;
  baseUrl: string;
  supportsClipboard: boolean;
  policy: BotScreenPolicySnapshot;
  botNames: Record<string, string>;
}

export interface BotScreenWindowState extends BotScreenOpenRequest {
  windowLabel: string;
}

export interface BotScreenRpcForwardEvent {
  requestId: string;
  windowLabel: string;
  botId: string;
  method: "issueVncTicket" | "setScreenTakeover" | "screenClipboard";
  params: Record<string, unknown>;
}

export interface BotScreenRpcErrorPayload {
  message: string;
  code?: string | null;
  status?: number | null;
}

export interface BotScreenRpcReply {
  requestId: string;
  ok: boolean;
  data?: unknown;
  error?: BotScreenRpcErrorPayload | null;
}

export interface BotScreenClosedEvent {
  windowLabel: string;
  botId: string;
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
  readChatDrafts?(scope: string): Promise<Record<string, unknown> | null>;
  writeChatDrafts?(scope: string, drafts: Record<string, unknown>): Promise<void>;
  writeChatDraftAttachment?(scope: string, attachmentId: string, bytes: Uint8Array): Promise<void>;
  readChatDraftAttachment?(scope: string, attachmentId: string): Promise<Uint8Array | null>;
  deleteChatDraftAttachment?(scope: string, attachmentId: string): Promise<void>;
  pruneChatDraftAttachments?(scope: string, keepIds: string[]): Promise<number>;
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
      botSpecified?: boolean;
      stagedAttachments: Array<{
        stagingId: string;
        fileName: string;
        mimeType: string;
        byteSize: number;
      }>;
    }) => void;
    onNavigate?: (payload: { section: "chat" | "outcomes"; botId?: string }) => void;
  }): () => void;
  openBotScreenWindow?(request: BotScreenOpenRequest): Promise<string | null>;
  listOpenBotScreenWindows?(): Promise<string[]>;
  updateBotScreenContext?(update: BotScreenContextUpdate): Promise<void>;
  closeBotScreenWindow?(botId: string): Promise<void>;
  closeAllBotScreenWindows?(): Promise<void>;
  replyBotScreenRpc?(reply: BotScreenRpcReply): Promise<void>;
  subscribeBotScreenEvents?(handlers: {
    onRpcRequest?: (payload: BotScreenRpcForwardEvent) => void;
    onWindowsChanged?: (botIds: string[]) => void;
    onClosed?: (payload: BotScreenClosedEvent) => void;
  }): () => void;
  // Phase 5 — Local Deploy, System Tray, OAuth, Updater & FP-100 Desktop Ecosystem
  localDeployStatus?(): Promise<LocalDeployStatusView>;
  localDeployEngines?(
    apiPort?: number,
    includeContainerEngines?: boolean,
  ): Promise<EnginePreflightSnapshot>;
  localDeployEnsureCli?(version?: string): Promise<string>;
  localDeployStart?(req: {
    engine: string;
    apiPort: number;
    sandboxProvider: string;
    ownerUsername: string;
    ownerPassword: string;
    installDir?: string;
  }): Promise<CliCommandOutcome>;
  localDeployCancel?(deployId?: string): Promise<boolean>;
  localMigrateDiscoverLocal?(sourceDir?: string): Promise<CliCommandOutcome>;
  localMigrateDiscoverSsh?(req: SshDiscoverRequest): Promise<CliCommandOutcome>;
  localMigrateStart?(req: LocalMigrateStartRequest): Promise<CliCommandOutcome>;
  localServerEnableWsl?(): Promise<CliCommandOutcome>;
  subscribeLocalDeployProgress?(cb: (event: LocalDeployProgressEvent) => void): () => void;
  localServerStatus?(serverUrl: string): Promise<CliCommandOutcome>;
  localServerContainers?(serverUrl: string): Promise<CliCommandOutcome>;
  localServerLifecycle?(
    serverUrl: string,
    action: "start" | "stop" | "restart",
  ): Promise<CliCommandOutcome>;
  localServerRestartService?(
    serverUrl: string,
    service: string,
    isEnterprise: boolean,
  ): Promise<CliCommandOutcome>;
  localServerLogs?(
    serverUrl: string,
    service: string,
    tail: number,
    isEnterprise: boolean,
  ): Promise<CliCommandOutcome>;
  localServerResourcesGet?(serverUrl: string): Promise<CliCommandOutcome>;
  localServerResourcesSet?(
    serverUrl: string,
    req: {
      computerMemory?: string;
      desktopMemory?: string;
      computerCpu?: string;
      workerConcurrency?: number;
      engineMemory?: string;
      engineCpu?: number;
      applyWslconfig?: boolean;
      restartWsl?: boolean;
    },
  ): Promise<CliCommandOutcome>;
  localServerProxyGet?(serverUrl: string): Promise<CliCommandOutcome>;
  localServerProxySet?(
    serverUrl: string,
    req: {
      mode: "off" | "manual" | "system";
      protocol: string;
      host?: string;
      port?: number;
      username?: string;
      password?: string;
      clearPassword?: boolean;
      noProxy?: string;
      applyToContainers?: boolean;
      applyToDockerDaemon?: boolean;
    },
  ): Promise<CliCommandOutcome>;
  localServerProxyTest?(
    serverUrl: string,
    req: {
      mode: "off" | "manual" | "system";
      protocol: string;
      host?: string;
      port?: number;
      username?: string;
      password?: string;
      clearPassword?: boolean;
      noProxy?: string;
      applyToContainers?: boolean;
      applyToDockerDaemon?: boolean;
    },
  ): Promise<CliCommandOutcome>;
  detectSystemProxy?(): Promise<DetectedSystemProxyView>;
  localServerAutostartGet?(serverUrl: string): Promise<CliCommandOutcome>;
  localServerAutostartSet?(serverUrl: string, enabled: boolean): Promise<CliCommandOutcome>;
  desktopAutostartGet?(): Promise<DesktopAutostartStatusView>;
  desktopAutostartSet?(
    enabled: boolean,
    minimizedToTray: boolean,
  ): Promise<DesktopAutostartStatusView>;
  backgroundPrefsGet?(): Promise<BackgroundPrefsView>;
  backgroundPrefsSet?(stopServiceOnQuit: boolean): Promise<BackgroundPrefsView>;
  localServerUninstall?(serverUrl: string, purge: boolean): Promise<CliCommandOutcome>;
  localServerExportDiagnostics?(serverUrl: string): Promise<string>;
  pluginOAuthStart?(
    scope: string,
    connectionId: string,
    force?: boolean,
    expectedState?: string,
    loopbackPort?: number,
    useDeepLink?: boolean,
  ): Promise<{
    flowId: string;
    connectionId: string;
    scope: string;
    redirectUri: string;
    state: string;
    expiresInSecs: number;
  }>;
  pluginOAuthCancel?(flowId: string): Promise<boolean>;
  subscribePluginOAuthResult?(cb: (event: PluginOAuthCallbackEvent) => void): () => void;
  openExternalUrl?(url: string): Promise<void>;
  desktopUpdateStatus?(): Promise<DesktopUpdateStatusView & { downloadedVersion?: string | null }>;
  desktopUpdateSetTrack?(track: "stable" | "beta"): Promise<"stable" | "beta">;
  desktopUpdateCheck?(trackOverride?: "stable" | "beta"): Promise<DesktopUpdateCheckView>;
  desktopUpdateDownload?(trackOverride?: "stable" | "beta"): Promise<string | null>;
  desktopUpdateInstall?(trackOverride?: "stable" | "beta"): Promise<boolean>;
  desktopUpdateReleaseNotes?(version: string): Promise<DesktopReleaseNotesView | null>;
  subscribeDesktopUpdateChanged?(cb: (snapshot: DesktopUpdateSnapshot) => void): () => void;
  tailscaleStatus?(serverUrl: string): Promise<CliCommandOutcome>;
  tailscaleEnable?(serverUrl: string, httpsPort?: number): Promise<CliCommandOutcome>;
  tailscaleDisable?(serverUrl: string): Promise<CliCommandOutcome>;
  fetchLinkFavicon?(url: string): Promise<FaviconFetchView>;
  assetApplications?(fileName: string): Promise<AssetApplication[]>;
  openAsset?(req: {
    fileName: string;
    bytesBase64: string;
    mode: "default" | "open_with" | "reveal" | "application";
    applicationId?: string;
  }): Promise<{ path: string; mode: string }>;
  takePendingDeepLink?(
    filter?: (route: DeepLinkRouteEvent) => boolean,
  ): Promise<DeepLinkRouteEvent | null>;
  subscribeDeepLink?(cb: (route: DeepLinkRouteEvent) => void): () => void;
  setTrayUnreadCount?(count: number): Promise<void>;
  subscribeTrayFirstHide?(cb: () => void): () => void;
  applyEnterpriseBrandingChrome?(payload: EnterpriseBrandingChromePayload): Promise<void>;
  resetEnterpriseBrandingChrome?(): Promise<void>;
  // Spec 013.1 — Desktop Host Bridge, Browser Network Sharing & Local Screen Control
  configureHostBridge?(req: {
    serverUrl: string;
    spaceKind: SpaceKind;
    token?: string | null;
    label?: string | null;
  }): Promise<DesktopHostBridgeStatusView | null>;
  stopHostBridge?(): Promise<void>;
  getHostBridgeStatus?(): Promise<DesktopHostBridgeStatusView | null>;
  subscribeHostBridgeStatus?(cb: (status: DesktopHostBridgeStatusView) => void): () => void;
  getBrowserNetworkSharingStatus?(): Promise<BrowserNetworkSharingView | null>;
  setBrowserNetworkSharing?(enabled: boolean): Promise<BrowserNetworkSharingView>;
  setHostScreenEnabled?(enabled: boolean): Promise<DesktopHostBridgeStatusView | null>;
  requestHostScreenPermission?(
    permission: "screenRecording" | "accessibility",
  ): Promise<DesktopHostBridgeStatusView | null>;
  // Spec 013.2 — macOS Messages & Contacts host bridge
  setHostMessagesEnabled?(enabled: boolean): Promise<DesktopHostBridgeStatusView | null>;
  getHostMessagesPermissions?(): Promise<HostMessagesPermissionsView | null>;
  requestHostMessagesPermission?(
    grant: "fullDiskAccess" | "automation" | "contacts",
  ): Promise<HostMessagesPermissionsView | null>;
  // Spec 012.1 — OS settings deep links, BotDock Accessibility trust, Fn dictation, location
  openSystemSettings?(pane: SystemSettingsPane): Promise<void>;
  accessibilityStatus?(): Promise<AccessibilityStatusView | null>;
  requestAccessibility?(): Promise<AccessibilityStatusView | null>;
  subscribeFnDictation?(cb: (pressed: boolean) => void): () => void;
  hostLocationFix?(): Promise<HostLocationFix | null>;
  saveToDownloads?(fileName: string, bytesBase64: string): Promise<{ path: string } | null>;
  // Spec 022 — Desktop local component storage inspection & cleanup
  getDesktopStorageSummary?(
    includeLocalStack?: boolean,
  ): Promise<import("./types").DesktopStorageSummaryView | null>;
  cleanupDesktopStorage?(
    request: import("./types").DesktopStorageCleanupRequest,
  ): Promise<import("./types").DesktopStorageCleanupReport | null>;
}

let bufferedPendingDeepLink: DeepLinkRouteEvent | null = null;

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
    return readWebAuthToken();
  },

  async writeAuthToken(scope: string, token: string): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("auth_store_write", { scope, token });
      return;
    }
    writeWebAuthToken(token);
  },

  async clearAuthToken(scope: string): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("auth_store_clear", { scope });
      return;
    }
    clearWebAuthToken();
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
    return subscribeCrossTabWebSignOut(onSignOut);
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
    const policy = getEnterprisePolicy();
    const effectivePayload: NotificationRequestPayload =
      policy?.notifications?.allowMessagePreview === false
        ? {
            ...payload,
            body: "New enterprise message (preview hidden by enterprise policy)",
          }
        : payload;
    if (isTauriDesktop()) {
      return invoke<NotificationDispatchResult>("notification_show", { payload: effectivePayload });
    }
    const focused = typeof document !== "undefined" && document.hasFocus();
    if (focused && !effectivePayload.forceWhenFocused) {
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
    const prev = webNotificationLastSent.get(effectivePayload.channelId);
    if (prev !== undefined && now - prev < 5000) {
      return { shown: false, suppressedReason: "throttled_5s" };
    }
    webNotificationLastSent.set(effectivePayload.channelId, now);
    try {
      const notice = new Notification(effectivePayload.title, {
        body: effectivePayload.body,
        tag: effectivePayload.channelId,
      });
      notice.onclick = () => {
        if (typeof window !== "undefined") {
          window.focus();
        }
        for (const cb of webNotificationClickListeners) {
          cb({
            channelId: effectivePayload.channelId,
            messageId: effectivePayload.messageId,
            threadId: effectivePayload.threadId,
          });
        }
      };
      return { shown: true, suppressedReason: null };
    } catch {
      webNotificationLastSent.delete(effectivePayload.channelId);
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

  async readChatDrafts(scope: string): Promise<Record<string, unknown> | null> {
    if (isTauriDesktop()) {
      return invoke<Record<string, unknown> | null>("chat_drafts_read", { scope });
    }
    return null;
  },

  async writeChatDrafts(scope: string, drafts: Record<string, unknown>): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("chat_drafts_write", { scope, drafts });
    }
  },

  async writeChatDraftAttachment(
    scope: string,
    attachmentId: string,
    bytes: Uint8Array,
  ): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("chat_draft_attachment_write", bytes, {
        headers: { "x-scope": encodeURIComponent(scope), "x-attachment-id": attachmentId },
      });
      return;
    }
    await webDraftAttPut(`${scope}::${attachmentId}`, bytes);
  },

  async readChatDraftAttachment(scope: string, attachmentId: string): Promise<Uint8Array | null> {
    if (isTauriDesktop()) {
      try {
        const buf = await invoke<ArrayBuffer>("chat_draft_attachment_read", {
          scope,
          attachmentId,
        });
        return new Uint8Array(buf);
      } catch {
        return null;
      }
    }
    return webDraftAttGet(`${scope}::${attachmentId}`);
  },

  async deleteChatDraftAttachment(scope: string, attachmentId: string): Promise<void> {
    if (isTauriDesktop()) {
      await invoke<void>("chat_draft_attachment_delete", { scope, attachmentId });
      return;
    }
    await webDraftAttDelete(`${scope}::${attachmentId}`);
  },

  async pruneChatDraftAttachments(scope: string, keepIds: string[]): Promise<number> {
    if (isTauriDesktop()) {
      return invoke<number>("chat_draft_attachment_prune", { scope, keepIds });
    }
    const prefix = `${scope}::`;
    const keepKeys = new Set(keepIds.map((id) => `${prefix}${id}`));
    return webDraftAttPrunePrefix(prefix, keepKeys);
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

  async openBotScreenWindow(request: BotScreenOpenRequest): Promise<string | null> {
    if (!isTauriDesktop()) return null;
    return invoke<string>("bot_screen_open", { request });
  },

  async listOpenBotScreenWindows(): Promise<string[]> {
    if (!isTauriDesktop()) return [];
    return invoke<string[]>("bot_screen_list_open");
  },

  async updateBotScreenContext(update: BotScreenContextUpdate): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke("bot_screen_update_context", { update });
  },

  async closeBotScreenWindow(botId: string): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke("bot_screen_close", { botId });
  },

  async closeAllBotScreenWindows(): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke("bot_screen_close_all");
  },

  async replyBotScreenRpc(reply: BotScreenRpcReply): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke("bot_screen_rpc_reply", { reply });
  },

  subscribeBotScreenEvents(handlers): () => void {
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

    if (handlers.onRpcRequest) {
      register<BotScreenRpcForwardEvent>("bot-screen:rpc-request", (p) =>
        handlers.onRpcRequest?.(p),
      );
    }
    if (handlers.onWindowsChanged) {
      register<string[]>("bot-screen:windows-changed", (ids) =>
        handlers.onWindowsChanged?.(Array.isArray(ids) ? ids : []),
      );
    }
    if (handlers.onClosed) {
      register<BotScreenClosedEvent>("bot-screen:closed", (p) => handlers.onClosed?.(p));
    }
    return () => {
      disposed = true;
      for (const u of unsubs) u();
    };
  },

  async localDeployStatus(): Promise<LocalDeployStatusView> {
    if (isTauriDesktop()) {
      return invoke<LocalDeployStatusView>("local_deploy_status");
    }
    return {
      cliAvailable: false,
      cliPath: "",
      installed: false,
      apiPort: 8787,
      sandboxProvider: "docker",
      engine: "auto",
      installDir: "",
      drives: [],
      busy: false,
      expectedCoreServices: ["worker", "computer"],
    };
  },

  async localDeployEngines(
    apiPort?: number,
    includeContainerEngines?: boolean,
  ): Promise<EnginePreflightSnapshot> {
    if (isTauriDesktop()) {
      return invoke<EnginePreflightSnapshot>("local_deploy_engines", {
        apiPort,
        includeContainerEngines,
      });
    }
    return {
      cliAvailable: false,
      cliPath: "",
      cpuCores: 4,
      totalMemoryBytes: 0,
      freeDiskBytes: 0,
      defaultPortAvailable: true,
      defaultInstallDir: "~/.botseat",
      drives: [],
      hasPendingResume: false,
      externalEngine: null,
      managedEngine: null,
    };
  },

  async localDeployEnsureCli(version?: string): Promise<string> {
    if (!isTauriDesktop()) {
      throw new Error("CLI verification download is only available in the desktop app");
    }
    return invoke<string>("local_deploy_ensure_cli", { version });
  },

  async localDeployStart(request): Promise<CliCommandOutcome> {
    if (!isTauriDesktop()) {
      throw new Error("Local deployment is only available in the BotSeat desktop app");
    }
    return invoke<CliCommandOutcome>("local_deploy_start", { request });
  },

  async localDeployCancel(deployId?: string): Promise<boolean> {
    if (!isTauriDesktop()) return false;
    return invoke<boolean>("local_deploy_cancel", { deployId });
  },

  async localMigrateDiscoverLocal(sourceDir?: string): Promise<CliCommandOutcome> {
    if (!isTauriDesktop()) {
      throw new Error("OutcomeGo migration is only available in the BotSeat desktop app");
    }
    return invoke<CliCommandOutcome>("local_migrate_discover_local", {
      sourceDir: sourceDir ?? null,
    });
  },

  async localMigrateDiscoverSsh(request: SshDiscoverRequest): Promise<CliCommandOutcome> {
    if (!isTauriDesktop()) {
      throw new Error("OutcomeGo migration is only available in the BotSeat desktop app");
    }
    return invoke<CliCommandOutcome>("local_migrate_discover_ssh", { request });
  },

  async localMigrateStart(request: LocalMigrateStartRequest): Promise<CliCommandOutcome> {
    if (!isTauriDesktop()) {
      throw new Error("OutcomeGo migration is only available in the BotSeat desktop app");
    }
    return invoke<CliCommandOutcome>("local_migrate_start", { request });
  },

  async localServerEnableWsl(): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_enable_wsl");
  },

  subscribeLocalDeployProgress(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen<LocalDeployProgressEvent>("local-deploy:progress", (ev) => {
      if (!disposed) cb(ev.payload);
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async localServerStatus(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_status", { serverUrl });
  },

  async localServerContainers(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_containers", { serverUrl });
  },

  async localServerLifecycle(
    serverUrl: string,
    action: "start" | "stop" | "restart",
  ): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_lifecycle", { serverUrl, action });
  },

  async localServerRestartService(
    serverUrl: string,
    service: string,
    isEnterprise: boolean,
  ): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_restart_service", {
      serverUrl,
      service,
      isEnterprise,
    });
  },

  async localServerLogs(
    serverUrl: string,
    service: string,
    tail: number,
    isEnterprise: boolean,
  ): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_logs", {
      serverUrl,
      service,
      tail,
      isEnterprise,
    });
  },

  async localServerResourcesGet(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_resources_get", { serverUrl });
  },

  async localServerResourcesSet(serverUrl: string, request): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_resources_set", { serverUrl, request });
  },

  async localServerProxyGet(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_proxy_get", { serverUrl });
  },

  async localServerProxySet(serverUrl: string, request): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_proxy_set", { serverUrl, request });
  },

  async localServerProxyTest(serverUrl: string, request): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_proxy_test", { serverUrl, request });
  },

  async detectSystemProxy(): Promise<DetectedSystemProxyView> {
    if (isTauriDesktop()) {
      return invoke<DetectedSystemProxyView>("system_proxy_detect");
    }
    return {
      enabled: false,
      protocol: "http",
      host: "",
      port: 0,
      noProxy: "127.0.0.1,localhost,::1",
      source: "web",
    };
  },

  async localServerAutostartGet(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_autostart_get", { serverUrl });
  },

  async localServerAutostartSet(serverUrl: string, enabled: boolean): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_autostart_set", { serverUrl, enabled });
  },

  async desktopAutostartGet(): Promise<DesktopAutostartStatusView> {
    if (isTauriDesktop()) {
      return invoke<DesktopAutostartStatusView>("desktop_autostart_get");
    }
    return { enabled: false, minimizedToTray: false, supported: false };
  },

  async desktopAutostartSet(
    enabled: boolean,
    minimizedToTray: boolean,
  ): Promise<DesktopAutostartStatusView> {
    if (isTauriDesktop()) {
      return invoke<DesktopAutostartStatusView>("desktop_autostart_set", {
        enabled,
        minimizedToTray,
      });
    }
    return { enabled: false, minimizedToTray: false, supported: false };
  },

  async backgroundPrefsGet(): Promise<BackgroundPrefsView> {
    if (isTauriDesktop()) {
      return invoke<BackgroundPrefsView>("background_prefs_get");
    }
    const p = await this.readPrefs();
    return { stopServiceOnQuit: Boolean(p.stopServiceOnQuit) };
  },

  async backgroundPrefsSet(stopServiceOnQuit: boolean): Promise<BackgroundPrefsView> {
    if (isTauriDesktop()) {
      return invoke<BackgroundPrefsView>("background_prefs_set", { stopServiceOnQuit });
    }
    await this.writePrefs({ stopServiceOnQuit });
    return { stopServiceOnQuit };
  },

  async localServerUninstall(serverUrl: string, purge: boolean): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_uninstall", { serverUrl, purge });
  },

  async localServerExportDiagnostics(serverUrl: string): Promise<string> {
    return invoke<string>("local_server_export_diagnostics", { serverUrl });
  },

  async pluginOAuthStart(
    scope: string,
    connectionId: string,
    force = false,
    expectedState?: string,
    loopbackPort?: number,
    useDeepLink?: boolean,
  ) {
    return invoke<{
      flowId: string;
      connectionId: string;
      scope: string;
      redirectUri: string;
      state: string;
      expiresInSecs: number;
    }>("plugin_oauth_start", {
      scope,
      connectionId,
      force,
      expectedState,
      loopbackPort,
      useDeepLink,
    });
  },

  async pluginOAuthCancel(flowId: string): Promise<boolean> {
    return invoke<boolean>("plugin_oauth_cancel", { flowId });
  },

  async openExternalUrl(url: string): Promise<void> {
    let parsed: URL;
    try {
      parsed = new URL(url);
    } catch {
      return;
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return;
    }
    if (isTauriDesktop()) {
      await invoke<void>("open_external_url", { url: parsed.href });
      return;
    }
    if (typeof window !== "undefined") {
      window.open(parsed.href, "_blank", "noopener,noreferrer");
    }
  },

  subscribePluginOAuthResult(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen<PluginOAuthCallbackEvent>("plugin-oauth:result", (ev) => {
      if (!disposed) cb(ev.payload);
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async desktopUpdateStatus(): Promise<
    DesktopUpdateStatusView & { downloadedVersion?: string | null }
  > {
    if (isTauriDesktop()) {
      return invoke<DesktopUpdateStatusView & { downloadedVersion?: string | null }>(
        "desktop_update_status",
      );
    }
    return {
      currentVersion: "0.1.0-beta.2",
      track: "stable",
      configured: false,
      endpoint: null,
      downloadedVersion: null,
    };
  },

  async desktopUpdateSetTrack(track: "stable" | "beta"): Promise<"stable" | "beta"> {
    if (isTauriDesktop()) {
      return invoke<"stable" | "beta">("desktop_update_set_track", { track });
    }
    await this.writePrefs({ updateTrack: track });
    return track;
  },

  async desktopUpdateCheck(trackOverride?: "stable" | "beta"): Promise<DesktopUpdateCheckView> {
    if (isTauriDesktop()) {
      return invoke<DesktopUpdateCheckView>("desktop_update_check", { trackOverride });
    }
    return {
      currentVersion: "0.1.0-beta.2",
      track: trackOverride ?? "stable",
      available: false,
      notesTruncated: false,
      failureKind: "service-unavailable",
      errorMessage: "Desktop updater is available only in the native Tauri application",
    };
  },

  async desktopUpdateDownload(trackOverride?: "stable" | "beta"): Promise<string | null> {
    if (!isTauriDesktop()) return null;
    return invoke<string | null>("desktop_update_download", { trackOverride });
  },

  async desktopUpdateInstall(trackOverride?: "stable" | "beta"): Promise<boolean> {
    if (!isTauriDesktop()) return false;
    return invoke<boolean>("desktop_update_install", { trackOverride });
  },

  async desktopUpdateReleaseNotes(version: string): Promise<DesktopReleaseNotesView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<DesktopReleaseNotesView | null>("desktop_update_release_notes", { version });
  },

  subscribeDesktopUpdateChanged(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen<DesktopUpdateSnapshot>("desktop-update:changed", (ev) => {
      if (!disposed) cb(ev.payload);
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async tailscaleStatus(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_tailscale_status", { serverUrl });
  },

  async tailscaleEnable(serverUrl: string, httpsPort?: number): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_tailscale_enable", { serverUrl, httpsPort });
  },

  async tailscaleDisable(serverUrl: string): Promise<CliCommandOutcome> {
    return invoke<CliCommandOutcome>("local_server_tailscale_disable", { serverUrl });
  },

  async fetchLinkFavicon(url: string): Promise<FaviconFetchView> {
    return invoke<FaviconFetchView>("link_favicon_fetch", { url });
  },

  async assetApplications(fileName) {
    return invoke<AssetApplication[]>("asset_applications", { fileName });
  },

  async openAsset(request): Promise<{ path: string; mode: string }> {
    return invoke<{ path: string; mode: string }>("open_asset", { request });
  },

  async takePendingDeepLink(
    filter?: (route: DeepLinkRouteEvent) => boolean,
  ): Promise<DeepLinkRouteEvent | null> {
    if (!isTauriDesktop()) return null;
    let route = bufferedPendingDeepLink;
    bufferedPendingDeepLink = null;
    if (!route) {
      route = await invoke<DeepLinkRouteEvent | null>("deep_link_take_pending");
    }
    if (!route) return null;
    if (filter && !filter(route)) {
      bufferedPendingDeepLink = route;
      return null;
    }
    return route;
  },

  subscribeDeepLink(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen<DeepLinkRouteEvent>("deep-link:open", (ev) => {
      if (!disposed) cb(ev.payload);
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async setTrayUnreadCount(count): Promise<void> {
    if (!isTauriDesktop() || detectShortcutPlatform() !== "macos") return;
    await invoke<void>("tray_set_unread_count", { count });
  },

  async applyEnterpriseBrandingChrome(payload): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke<void>("branding_apply_chrome", { payload });
  },

  async resetEnterpriseBrandingChrome(): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke<void>("branding_reset_chrome");
  },

  subscribeTrayFirstHide(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen("tray:first-hide-notice", () => {
      if (!disposed) cb();
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async configureHostBridge(req): Promise<DesktopHostBridgeStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<DesktopHostBridgeStatusView>("host_bridge_configure", {
      req: {
        serverUrl: req.serverUrl,
        spaceKind: req.spaceKind,
        token: req.token ?? null,
        label: req.label ?? null,
      },
    });
  },

  async stopHostBridge(): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke<void>("host_bridge_stop");
  },

  async getHostBridgeStatus(): Promise<DesktopHostBridgeStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<DesktopHostBridgeStatusView>("host_bridge_status");
  },

  subscribeHostBridgeStatus(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen<DesktopHostBridgeStatusView>("host-bridge:status-changed", (ev) => {
      if (!disposed) cb(ev.payload);
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async getBrowserNetworkSharingStatus(): Promise<BrowserNetworkSharingView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<BrowserNetworkSharingView>("browser_network_sharing_status");
  },

  async setBrowserNetworkSharing(enabled: boolean): Promise<BrowserNetworkSharingView> {
    return invoke<BrowserNetworkSharingView>("browser_network_set_sharing", { enabled });
  },

  async setHostScreenEnabled(enabled: boolean): Promise<DesktopHostBridgeStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<DesktopHostBridgeStatusView>("host_screen_set_enabled", { enabled });
  },

  async requestHostScreenPermission(
    permission: "screenRecording" | "accessibility",
  ): Promise<DesktopHostBridgeStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<DesktopHostBridgeStatusView>("host_screen_request_permission", { permission });
  },

  async setHostMessagesEnabled(enabled: boolean): Promise<DesktopHostBridgeStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<DesktopHostBridgeStatusView>("host_messages_set_enabled", { enabled });
  },

  async getHostMessagesPermissions(): Promise<HostMessagesPermissionsView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<HostMessagesPermissionsView>("host_messages_permissions");
  },

  async requestHostMessagesPermission(
    grant: "fullDiskAccess" | "automation" | "contacts",
  ): Promise<HostMessagesPermissionsView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<HostMessagesPermissionsView>("host_messages_request_permission", { grant });
  },

  async openSystemSettings(pane: SystemSettingsPane): Promise<void> {
    if (!isTauriDesktop()) return;
    await invoke<void>("system_settings_open", { pane });
  },

  async accessibilityStatus(): Promise<AccessibilityStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<AccessibilityStatusView>("system_accessibility_status");
  },

  async requestAccessibility(): Promise<AccessibilityStatusView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<AccessibilityStatusView>("system_accessibility_request");
  },

  subscribeFnDictation(cb): () => void {
    if (!isTauriDesktop()) return () => {};
    let disposed = false;
    let unsub: (() => void) | null = null;
    void listen<{ pressed: boolean }>("dictation:fn", (ev) => {
      if (!disposed) cb(Boolean(ev.payload?.pressed));
    }).then((u) => {
      if (disposed) u();
      else unsub = u;
    });
    return () => {
      disposed = true;
      unsub?.();
    };
  },

  async saveToDownloads(fileName: string, bytesBase64: string): Promise<{ path: string } | null> {
    if (!isTauriDesktop()) return null;
    return invoke<{ path: string }>("save_to_downloads", { fileName, bytesBase64, reveal: true });
  },

  async hostLocationFix(): Promise<HostLocationFix | null> {
    if (!isTauriDesktop()) return null;
    return invoke<HostLocationFix>("host_location_fix");
  },

  async getDesktopStorageSummary(
    includeLocalStack = false,
  ): Promise<import("./types").DesktopStorageSummaryView | null> {
    if (!isTauriDesktop()) return null;
    return invoke<import("./types").DesktopStorageSummaryView>("desktop_storage_summary", {
      includeLocalStack,
    });
  },

  async cleanupDesktopStorage(
    request: import("./types").DesktopStorageCleanupRequest,
  ): Promise<import("./types").DesktopStorageCleanupReport | null> {
    if (!isTauriDesktop()) return null;
    return invoke<import("./types").DesktopStorageCleanupReport>("desktop_storage_cleanup", {
      request,
    });
  },
};
