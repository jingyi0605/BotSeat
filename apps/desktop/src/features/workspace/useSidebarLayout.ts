import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type {
  SidebarLayoutPreferences,
  SidebarLayoutSaved,
  SidebarLayoutVersion,
  SidebarSectionPreference,
} from "../../lib/types";

// Mirrors the OutcomeGo sidebar-preferences sync: the server copy is the source of truth, the
// local copy is only a per-scope cache so the sidebar renders instantly before the first pull.
const REMOTE_SAVE_DELAY_MS = 250;
const REMOTE_PULL_INTERVAL_MS = 30_000;
const RETRY_BASE_MS = 2_000;
const SECTION_NAME_MAX = 48;
export const SIDEBAR_LAYOUT_CONFLICT_CODE = "sidebar_layout_conflict";

export const emptySidebarLayout = (): SidebarLayoutPreferences => ({
  version: 2,
  pinnedIds: [],
  sections: [],
  sectionByChannel: {},
});

const strings = (value: unknown): string[] =>
  Array.isArray(value)
    ? [...new Set(value.filter((x): x is string => typeof x === "string" && x.length > 0))]
    : [];

export function normalizeSidebarLayout(input: unknown): SidebarLayoutPreferences {
  if (!input || typeof input !== "object" || Array.isArray(input)) return emptySidebarLayout();
  const value = input as Record<string, unknown>;
  const sections: SidebarSectionPreference[] = [];
  if (Array.isArray(value.sections)) {
    for (const raw of value.sections) {
      if (!raw || typeof raw !== "object") continue;
      const s = raw as Record<string, unknown>;
      if (typeof s.id !== "string" || !s.id || sections.some((x) => x.id === s.id)) continue;
      sections.push({
        id: s.id,
        name: typeof s.name === "string" ? s.name : "",
        collapsed: s.collapsed === true,
      });
    }
  }
  const sectionIds = new Set(sections.map((s) => s.id));
  const sectionByChannel: Record<string, string> = {};
  if (value.sectionByChannel && typeof value.sectionByChannel === "object") {
    for (const [channelId, sectionId] of Object.entries(value.sectionByChannel)) {
      if (typeof sectionId === "string" && sectionIds.has(sectionId)) {
        sectionByChannel[channelId] = sectionId;
      }
    }
  }
  return { version: 2, pinnedIds: strings(value.pinnedIds), sections, sectionByChannel };
}

const versionOf = (input: unknown): SidebarLayoutVersion | null => {
  if (!input || typeof input !== "object") return null;
  const v = input as Record<string, unknown>;
  if (typeof v.revision !== "number" || typeof v.updatedAt !== "string") return null;
  return { revision: v.revision, updatedAt: v.updatedAt };
};

const versionLeads = (candidate: SidebarLayoutVersion, known: SidebarLayoutVersion) =>
  candidate.revision > known.revision;

const layoutKey = (layout: SidebarLayoutPreferences) =>
  JSON.stringify([
    layout.pinnedIds,
    layout.sections.map((s) => [s.id, s.name, s.collapsed]),
    Object.entries(layout.sectionByChannel).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
  ]);

const hasLayout = (layout: SidebarLayoutPreferences) =>
  layout.pinnedIds.length > 0 ||
  layout.sections.length > 0 ||
  Object.keys(layout.sectionByChannel).length > 0;

function newSectionId(): string {
  // `crypto.randomUUID` is missing in insecure contexts (hosted web over plain http).
  const c = globalThis.crypto;
  if (c && typeof c.randomUUID === "function") return c.randomUUID();
  return `sec-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function readCache(storageKey: string, legacyPinnedKey: string): SidebarLayoutPreferences {
  if (typeof window === "undefined") return emptySidebarLayout();
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (raw) return normalizeSidebarLayout(JSON.parse(raw));
    // Pins used to live only in this browser; carry them over so the first pull can upload them.
    const legacy = window.localStorage.getItem(legacyPinnedKey);
    if (legacy) return { ...emptySidebarLayout(), pinnedIds: strings(JSON.parse(legacy)) };
  } catch {
    // Corrupt cache: start empty and let the server copy fill it in.
  }
  return emptySidebarLayout();
}

function writeCache(storageKey: string, legacyPinnedKey: string, layout: SidebarLayoutPreferences) {
  try {
    window.localStorage.setItem(storageKey, JSON.stringify(layout));
    window.localStorage.removeItem(legacyPinnedKey);
  } catch {
    // Storage quota errors only cost the offline cache.
  }
}

/**
 * Sidebar pins and sections for the signed-in account, synced with
 * `GET`/`PATCH /api/v0/settings/sidebar` so desktop and hosted web show the same layout.
 */
export function useSidebarLayout(api: WorkspaceApi | null | undefined, scope: string) {
  const storageKey = `botseat:sidebar-layout:${scope}`;
  const legacyPinnedKey = `botseat:sidebar-pinned:${scope}`;
  const [layout, setLayout] = useState(() => readCache(storageKey, legacyPinnedKey));
  const latest = useRef(layout);
  latest.current = layout;

  const pending = useRef<SidebarLayoutPreferences | null>(null);
  const timer = useRef<number | null>(null);
  const saving = useRef(false);
  const localRevision = useRef(0);
  const mounted = useRef(true);
  // The server version this client last pulled or saved; writes are refused until it is known.
  const serverVersion = useRef<SidebarLayoutVersion | null>(null);
  const pullRef = useRef<() => void>(() => undefined);
  const drainRef = useRef<() => void>(() => undefined);
  const retryDelay = useRef(RETRY_BASE_MS);
  // Bumped on every account/space switch so responses for the previous scope are dropped.
  const epoch = useRef(0);
  const keysRef = useRef({ storageKey, legacyPinnedKey });
  keysRef.current = { storageKey, legacyPinnedKey };

  const remoteCapable = Boolean(api?.getSidebarLayout && api?.saveSidebarLayout);

  const adopt = useCallback((next: SidebarLayoutPreferences) => {
    writeCache(keysRef.current.storageKey, keysRef.current.legacyPinnedKey, next);
    latest.current = next;
    setLayout(next);
  }, []);

  const drain = useCallback(async () => {
    if (saving.current || !api?.saveSidebarLayout) return;
    saving.current = true;
    let needsPull = false;
    try {
      while (pending.current) {
        const next = pending.current;
        pending.current = null;
        const base = serverVersion.current;
        if (!base) {
          needsPull = true;
          break;
        }
        const scopeAtStart = epoch.current;
        try {
          const saved = await api.saveSidebarLayout({
            ...next,
            baseRevision: base.revision,
            baseUpdatedAt: base.updatedAt,
          });
          if (epoch.current !== scopeAtStart) break;
          serverVersion.current = versionOf(saved);
          retryDelay.current = RETRY_BASE_MS;
        } catch (error) {
          if (epoch.current !== scopeAtStart) break;
          if (error instanceof BotSeatApiError && error.code === SIDEBAR_LAYOUT_CONFLICT_CODE) {
            // Another client saved first: its layout wins and becomes the base for the next edit.
            const current = (error.details as { current?: unknown } | undefined)?.current;
            const version = versionOf(current);
            pending.current = null;
            if (version && current) {
              serverVersion.current = version;
              if (mounted.current) adopt(normalizeSidebarLayout(current));
            } else {
              needsPull = true;
            }
          } else {
            // Network/server failure: keep the edit queued (a newer edit supersedes it) and retry
            // with backoff. A queued edit also blocks pulls, so the server copy cannot undo it.
            pending.current ??= next;
            const delay = retryDelay.current;
            retryDelay.current = Math.min(delay * 2, REMOTE_PULL_INTERVAL_MS);
            if (timer.current !== null) window.clearTimeout(timer.current);
            timer.current = window.setTimeout(() => {
              timer.current = null;
              drainRef.current();
            }, delay);
            break;
          }
        }
      }
    } finally {
      saving.current = false;
    }
    if (needsPull) pullRef.current();
  }, [api, adopt]);
  drainRef.current = () => void drain();

  const schedulePush = useCallback(
    (next: SidebarLayoutPreferences) => {
      if (!remoteCapable) return;
      pending.current = next;
      if (timer.current !== null) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        timer.current = null;
        void drain();
      }, REMOTE_SAVE_DELAY_MS);
    },
    [drain, remoteCapable],
  );

  // Re-read the cache and forget the server version whenever the account/space scope changes.
  useEffect(() => {
    epoch.current += 1;
    serverVersion.current = null;
    pending.current = null;
    retryDelay.current = RETRY_BASE_MS;
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
    const cached = readCache(storageKey, legacyPinnedKey);
    latest.current = cached;
    setLayout(cached);
  }, [storageKey, legacyPinnedKey]);

  // Pull on start, on focus/visibility and periodically. A pull never overrides unsent edits.
  useEffect(() => {
    mounted.current = true;
    if (!remoteCapable || !api?.getSidebarLayout) return;
    const getLayout = api.getSidebarLayout.bind(api);
    const hasUnsent = () => pending.current !== null || timer.current !== null || saving.current;
    const pull = () => {
      if (hasUnsent()) return;
      const revisionAtStart = localRevision.current;
      const scopeAtStart = epoch.current;
      void getLayout()
        .then((remote: SidebarLayoutSaved) => {
          if (
            !mounted.current ||
            epoch.current !== scopeAtStart ||
            hasUnsent() ||
            localRevision.current !== revisionAtStart
          ) {
            return;
          }
          const version = versionOf(remote);
          if (!version) return;
          const known = serverVersion.current;
          if (known && known.revision !== version.revision && !versionLeads(version, known)) return;
          serverVersion.current = version;
          const local = latest.current;
          if (version.revision === 0) {
            // Server never stored a layout: migrate whatever this client had.
            if (hasLayout(local)) schedulePush(local);
            return;
          }
          const next = normalizeSidebarLayout(remote);
          if (layoutKey(next) !== layoutKey(local)) adopt(next);
        })
        .catch(() => undefined);
    };
    pullRef.current = pull;
    const onVisible = () => {
      if (document.visibilityState === "visible") pull();
    };
    pull();
    window.addEventListener("focus", pull);
    document.addEventListener("visibilitychange", onVisible);
    const interval = window.setInterval(pull, REMOTE_PULL_INTERVAL_MS);
    return () => {
      mounted.current = false;
      window.removeEventListener("focus", pull);
      document.removeEventListener("visibilitychange", onVisible);
      window.clearInterval(interval);
    };
  }, [api, remoteCapable, adopt, schedulePush, storageKey]);

  // Flush a queued edit on unmount so a quick close does not lose it.
  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
      const final = pending.current;
      const base = serverVersion.current;
      pending.current = null;
      if (final && base && api?.saveSidebarLayout) {
        void api
          .saveSidebarLayout({ ...final, baseRevision: base.revision, baseUpdatedAt: base.updatedAt })
          .catch(() => undefined);
      }
    },
    [api],
  );

  const update = useCallback(
    (change: (current: SidebarLayoutPreferences) => SidebarLayoutPreferences) => {
      const current = latest.current;
      const next = change(current);
      if (next === current || layoutKey(next) === layoutKey(current)) return;
      localRevision.current += 1;
      adopt(next);
      schedulePush(next);
    },
    [adopt, schedulePush],
  );

  const togglePinned = useCallback(
    (id: string) =>
      update((cur) => ({
        ...cur,
        pinnedIds: cur.pinnedIds.includes(id)
          ? cur.pinnedIds.filter((x) => x !== id)
          : [id, ...cur.pinnedIds],
      })),
    [update],
  );

  const moveToSection = useCallback(
    (id: string, sectionId: string | null) =>
      update((cur) => {
        const sectionByChannel = { ...cur.sectionByChannel };
        if (sectionId) sectionByChannel[id] = sectionId;
        else delete sectionByChannel[id];
        // A grouped bot shows in its section, so it leaves the pinned grid.
        return {
          ...cur,
          pinnedIds: sectionId ? cur.pinnedIds.filter((x) => x !== id) : cur.pinnedIds,
          sectionByChannel,
        };
      }),
    [update],
  );

  const createSection = useCallback(
    (name: string, id?: string) => {
      const sectionId = newSectionId();
      const trimmed = name.trim().slice(0, SECTION_NAME_MAX);
      update((cur) => ({
        ...cur,
        sections: [...cur.sections, { id: sectionId, name: trimmed, collapsed: false }],
        pinnedIds: id ? cur.pinnedIds.filter((x) => x !== id) : cur.pinnedIds,
        sectionByChannel: id ? { ...cur.sectionByChannel, [id]: sectionId } : cur.sectionByChannel,
      }));
      return sectionId;
    },
    [update],
  );

  const renameSection = useCallback(
    (sectionId: string, name: string) => {
      const trimmed = name.trim().slice(0, SECTION_NAME_MAX);
      if (!trimmed) return;
      update((cur) => ({
        ...cur,
        sections: cur.sections.map((s) => (s.id === sectionId ? { ...s, name: trimmed } : s)),
      }));
    },
    [update],
  );

  const toggleSectionCollapsed = useCallback(
    (sectionId: string) =>
      update((cur) => ({
        ...cur,
        sections: cur.sections.map((s) =>
          s.id === sectionId ? { ...s, collapsed: !s.collapsed } : s,
        ),
      })),
    [update],
  );

  const moveSection = useCallback(
    (sectionId: string, direction: -1 | 1) =>
      update((cur) => {
        const from = cur.sections.findIndex((s) => s.id === sectionId);
        const to = from + direction;
        if (from < 0 || to < 0 || to >= cur.sections.length) return cur;
        const sections = [...cur.sections];
        const [moved] = sections.splice(from, 1);
        sections.splice(to, 0, moved!);
        return { ...cur, sections };
      }),
    [update],
  );

  const deleteSection = useCallback(
    (sectionId: string) =>
      update((cur) => ({
        ...cur,
        sections: cur.sections.filter((s) => s.id !== sectionId),
        sectionByChannel: Object.fromEntries(
          Object.entries(cur.sectionByChannel).filter(([, sid]) => sid !== sectionId),
        ),
      })),
    [update],
  );

  return useMemo(
    () => ({
      pinnedIds: layout.pinnedIds,
      sections: layout.sections,
      sectionByChannel: layout.sectionByChannel,
      togglePinned,
      moveToSection,
      createSection,
      renameSection,
      toggleSectionCollapsed,
      moveSection,
      deleteSection,
    }),
    [
      layout,
      togglePinned,
      moveToSection,
      createSection,
      renameSection,
      toggleSectionCollapsed,
      moveSection,
      deleteSection,
    ],
  );
}
