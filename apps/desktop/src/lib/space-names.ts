import { useCallback, useContext, useSyncExternalStore } from "react";
import { buildAuthScope } from "./host-bridge";
import { useOptionalAuth } from "../stores/auth";
import { AccountPreferenceContext } from "./account-preferences";

// A read-through cache for the space switcher, keyed by account and server.
const STORAGE_KEY = "botseat:space-name-cache";
export const SPACE_NAME_MAX_LENGTH = 24;

const listeners = new Set<() => void>();
let cachedRaw: string | null | undefined;
let cachedMap: Record<string, string> = {};
// Used only when browser storage is unavailable, so names still work for this session.
let memoryMap: Record<string, string> | null = null;

function readMap(): Record<string, string> {
  if (memoryMap) return memoryMap;
  let raw: string | null = null;
  try {
    raw = localStorage.getItem(STORAGE_KEY);
  } catch {
    raw = null;
  }
  if (raw === cachedRaw) return cachedMap;
  cachedRaw = raw;
  cachedMap = {};
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as unknown;
      if (parsed && typeof parsed === "object") {
        for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
          if (typeof v === "string" && v) cachedMap[k] = v;
        }
      }
    } catch {
      // Corrupt value: treat as empty.
    }
  }
  return cachedMap;
}

export function personalSpaceNameKey(serverUrl: string | null | undefined, userId?: string): string {
  if (!serverUrl) return "";
  try {
    return buildAuthScope({ spaceKind: "personal", serverUrl, userId });
  } catch {
    return "";
  }
}

export function readPersonalSpaceName(serverUrl: string | null | undefined, userId?: string): string {
  const key = personalSpaceNameKey(serverUrl, userId);
  return key ? (readMap()[key] ?? "") : "";
}

/** Saves a custom name; an empty name restores the default label. */
export function writePersonalSpaceName(serverUrl: string | null | undefined, name: string, userId?: string): void {
  const key = personalSpaceNameKey(serverUrl, userId);
  if (!key) return;
  const next = { ...readMap() };
  const trimmed = Array.from(name.trim()).slice(0, SPACE_NAME_MAX_LENGTH).join("");
  if (trimmed) next[key] = trimmed;
  else delete next[key];
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    memoryMap = next;
  }
  listeners.forEach((l) => l());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  const onStorage = (e: StorageEvent) => {
    if (e.key === STORAGE_KEY) listener();
  };
  window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
}

/** Returns `[customName, setName]`; `customName` is "" when unset. */
export function usePersonalSpaceName(
  serverUrl: string | null | undefined,
): [string, (name: string) => void] {
  const auth = useOptionalAuth();
  const prefs = useContext(AccountPreferenceContext);
  const userId = auth?.session?.user?.id;
  const name = useSyncExternalStore(
    subscribe,
    () => readPersonalSpaceName(serverUrl, userId),
    () => "",
  );
  const setName = useCallback((next: string) => {
    const spaceName = Array.from(next.trim()).slice(0, SPACE_NAME_MAX_LENGTH).join("");
    if (prefs && auth?.session?.mode === "live") {
      prefs.save({ spaceName });
    } else {
      writePersonalSpaceName(serverUrl, spaceName, userId);
    }
  }, [auth?.session?.mode, prefs, serverUrl, userId]);
  return [auth?.session?.mode === "live" ? prefs?.spaceName ?? name : name, setName];
}
