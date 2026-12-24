import { useCallback, useSyncExternalStore } from "react";
import { normalizeServerOrigin } from "./host-bridge";

/**
 * Device-local custom names for personal spaces. A personal space is one
 * BotSeat Server, so the name is keyed by the normalized server origin.
 */
const STORAGE_KEY = "botseat:personal-space-names";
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

export function personalSpaceNameKey(serverUrl: string | null | undefined): string {
  if (!serverUrl) return "";
  try {
    return normalizeServerOrigin(serverUrl);
  } catch {
    return serverUrl;
  }
}

export function readPersonalSpaceName(serverUrl: string | null | undefined): string {
  const key = personalSpaceNameKey(serverUrl);
  return key ? (readMap()[key] ?? "") : "";
}

/** Saves a custom name; an empty name restores the default label. */
export function writePersonalSpaceName(serverUrl: string | null | undefined, name: string): void {
  const key = personalSpaceNameKey(serverUrl);
  if (!key) return;
  const next = { ...readMap() };
  const trimmed = name.trim().slice(0, SPACE_NAME_MAX_LENGTH);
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
  const name = useSyncExternalStore(
    subscribe,
    () => readPersonalSpaceName(serverUrl),
    () => "",
  );
  const setName = useCallback(
    (next: string) => writePersonalSpaceName(serverUrl, next),
    [serverUrl],
  );
  return [name, setName];
}
