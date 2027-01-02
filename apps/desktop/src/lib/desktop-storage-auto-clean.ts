import type { HostBridge } from "./host-bridge";

const SETTINGS_KEY = "botseat.desktopStorageAutoClean.v1";
const LAST_RUN_KEY = "botseat.desktopStorageAutoCleanLastRunMs.v1";
const AUTO_CLEAN_INTERVAL_MS = 6 * 60 * 60 * 1000;

export interface DesktopStorageAutoCleanSettings {
  /** Auto-clean local attachment preview cache older than N days (`null` = disabled). */
  previewCacheRetentionDays: number | null;
  /** Auto-clean/truncate local service & desktop logs older than N days (`null` = disabled). */
  localLogsRetentionDays: number | null;
}

export const DEFAULT_DESKTOP_STORAGE_AUTO_CLEAN_SETTINGS: DesktopStorageAutoCleanSettings = {
  previewCacheRetentionDays: 14,
  localLogsRetentionDays: 14,
};

function sanitizeDays(raw: unknown, fallback: number | null): number | null {
  if (raw === null || raw === 0) return null;
  if (typeof raw === "number" && Number.isFinite(raw) && raw >= 1 && raw <= 3650) {
    return Math.round(raw);
  }
  return fallback;
}

export function readDesktopStorageAutoCleanSettings(): DesktopStorageAutoCleanSettings {
  try {
    const raw = window.localStorage.getItem(SETTINGS_KEY);
    if (!raw) return { ...DEFAULT_DESKTOP_STORAGE_AUTO_CLEAN_SETTINGS };
    const parsed = JSON.parse(raw) as Partial<DesktopStorageAutoCleanSettings>;
    return {
      previewCacheRetentionDays: sanitizeDays(
        parsed.previewCacheRetentionDays,
        DEFAULT_DESKTOP_STORAGE_AUTO_CLEAN_SETTINGS.previewCacheRetentionDays,
      ),
      localLogsRetentionDays: sanitizeDays(
        parsed.localLogsRetentionDays,
        DEFAULT_DESKTOP_STORAGE_AUTO_CLEAN_SETTINGS.localLogsRetentionDays,
      ),
    };
  } catch {
    return { ...DEFAULT_DESKTOP_STORAGE_AUTO_CLEAN_SETTINGS };
  }
}

export function writeDesktopStorageAutoCleanSettings(
  next: DesktopStorageAutoCleanSettings,
): DesktopStorageAutoCleanSettings {
  const normalized: DesktopStorageAutoCleanSettings = {
    previewCacheRetentionDays: sanitizeDays(next.previewCacheRetentionDays, null),
    localLogsRetentionDays: sanitizeDays(next.localLogsRetentionDays, null),
  };
  try {
    window.localStorage.setItem(SETTINGS_KEY, JSON.stringify(normalized));
  } catch {
    // Ignore storage quota / private-mode errors cleanly.
  }
  return normalized;
}

/**
 * Best-effort throttled runner for desktop local preview-cache and log auto-cleanup.
 * Runs at most once every 6 hours per device and never throws into UI lifecycle hooks.
 */
export async function runDesktopStorageAutoCleanIfDue(
  bridge: HostBridge,
  includeLocalStack: boolean,
): Promise<boolean> {
  if (!bridge.isDesktop || !bridge.cleanupDesktopStorage) return false;
  const now = Date.now();
  try {
    const lastRunRaw = window.localStorage.getItem(LAST_RUN_KEY);
    const lastRun = lastRunRaw ? Number(lastRunRaw) : 0;
    if (Number.isFinite(lastRun) && lastRun > 0 && now - lastRun < AUTO_CLEAN_INTERVAL_MS) {
      return false;
    }
  } catch {
    // Continue if localStorage is unavailable.
  }

  const settings = readDesktopStorageAutoCleanSettings();
  if (settings.previewCacheRetentionDays === null && settings.localLogsRetentionDays === null) {
    return false;
  }

  try {
    window.localStorage.setItem(LAST_RUN_KEY, String(now));
  } catch {
    // Ignore.
  }

  const tasks: Promise<unknown>[] = [];
  if (settings.previewCacheRetentionDays !== null) {
    tasks.push(
      bridge
        .cleanupDesktopStorage({
          scope: "attachment_cache",
          retainDays: settings.previewCacheRetentionDays,
          includeLocalStack,
        })
        .catch(() => null),
    );
  }
  if (settings.localLogsRetentionDays !== null) {
    tasks.push(
      bridge
        .cleanupDesktopStorage({
          scope: "logs",
          retainDays: settings.localLogsRetentionDays,
          includeLocalStack,
        })
        .catch(() => null),
    );
  }

  await Promise.allSettled(tasks);
  return true;
}
