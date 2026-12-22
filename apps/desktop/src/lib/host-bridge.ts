import { invoke } from "@tauri-apps/api/core";
import {
  applyGlassCapabilitiesToDocument,
  getGlassCapabilities,
  isHostedWebMode,
  isTauriDesktop,
  setNativeGlassEnabled,
  setNativeTheme,
  type GlassCapabilities,
} from "./glass";
import type { AccentColor, AppearanceMode, Locale } from "./theme";
import type { SavedConnectionProfile, SpaceKind } from "./types";

const WEB_TOKEN_STORAGE_KEY = "botseat:web-auth-token";
const WEB_PROFILE_STORAGE_KEY = "botseat:last-connection-profile";
const WEB_PREFS_STORAGE_KEY = "botseat:desktop-prefs";

export interface HostPrefs {
  locale: Locale;
  theme: AppearanceMode;
  accent: AccentColor;
  disableNativeGlass: boolean;
  stopServiceOnQuit?: boolean;
  trayCloseNotified?: boolean;
  updateTrack?: "stable" | "beta";
}

export const DEFAULT_HOST_PREFS: HostPrefs = {
  locale: "zh-CN",
  theme: "system",
  accent: "black",
  disableNativeGlass: false,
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
};
