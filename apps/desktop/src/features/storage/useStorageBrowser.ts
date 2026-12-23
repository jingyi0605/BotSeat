import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { StorageEntry, StorageRoot } from "../../lib/types";

export interface StorageBreadcrumb {
  id: string | null;
  name: string;
}

export type StorageSortField = "name" | "modified" | "size";
export type StorageSortDir = "asc" | "desc";

export interface UseStorageBrowserOptions {
  api: WorkspaceApi | null;
  connectionId: string | null;
  open: boolean;
  rootBreadcrumbLabel: string;
}

function isAuthExpiredError(err: unknown): boolean {
  if (err instanceof BotSeatApiError) {
    return err.status === 424 || err.code === "storage_auth_expired";
  }
  if (err && typeof err === "object") {
    const rec = err as { status?: unknown; code?: unknown };
    return rec.status === 424 || rec.code === "storage_auth_expired";
  }
  return false;
}

export function useStorageBrowser({
  api,
  connectionId,
  open,
  rootBreadcrumbLabel,
}: UseStorageBrowserOptions) {
  const [roots, setRoots] = useState<StorageRoot[]>([]);
  const [activeRootId, setActiveRootId] = useState<string>("root");
  const [breadcrumbs, setBreadcrumbs] = useState<StorageBreadcrumb[]>([
    { id: null, name: rootBreadcrumbLabel },
  ]);
  const [entries, setEntries] = useState<StorageEntry[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [activeQuery, setActiveQuery] = useState("");
  const [sortField, setSortField] = useState<StorageSortField>("name");
  const [sortDir, setSortDir] = useState<StorageSortDir>("asc");
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [authExpired, setAuthExpired] = useState(false);

  const reqSeqRef = useRef(0);
  const currentParentId = breadcrumbs[breadcrumbs.length - 1]?.id ?? null;

  const fetchEntries = useCallback(
    async (
      rootId: string,
      parentId: string | null,
      q: string,
      cursor?: string | null,
      append = false,
    ) => {
      if (!api?.listStorageEntries || !connectionId) return;
      const seq = ++reqSeqRef.current;
      if (append) {
        setLoadingMore(true);
      } else {
        setLoading(true);
      }
      setError(null);
      setAuthExpired(false);
      try {
        const res = await api.listStorageEntries(connectionId, {
          rootId,
          parentId: parentId ?? undefined,
          q: q.trim() || undefined,
          cursor: cursor ?? undefined,
          limit: 100,
        });
        if (seq !== reqSeqRef.current) return;
        setEntries((prev) => (append ? [...prev, ...(res.entries ?? [])] : (res.entries ?? [])));
        setNextCursor(res.nextCursor ?? null);
      } catch (err) {
        if (seq !== reqSeqRef.current) return;
        if (isAuthExpiredError(err)) {
          setAuthExpired(true);
          setError(null);
        } else {
          setError(err instanceof Error ? err.message : String(err));
        }
        if (!append) {
          setEntries([]);
          setNextCursor(null);
        }
      } finally {
        if (seq === reqSeqRef.current) {
          setLoading(false);
          setLoadingMore(false);
        }
      }
    },
    [api, connectionId],
  );

  // Initialize roots and top-level directory whenever modal opens or connection changes
  useEffect(() => {
    if (!open || !connectionId || !api?.listStorageRoots) return;
    let cancelled = false;
    setSearchQuery("");
    setActiveQuery("");
    setError(null);
    setAuthExpired(false);
    setEntries([]);
    setNextCursor(null);
    setLoading(true);

    void (async () => {
      try {
        const loadedRoots = await api.listStorageRoots!(connectionId);
        if (cancelled) return;
        const normalizedRoots: StorageRoot[] =
          loadedRoots.length > 0
            ? loadedRoots
            : [{ id: "root", name: rootBreadcrumbLabel, kind: "default", readOnly: false }];
        setRoots(normalizedRoots);
        const initialRoot = normalizedRoots[0]!;
        setActiveRootId(initialRoot.id);
        setBreadcrumbs([{ id: null, name: initialRoot.name || rootBreadcrumbLabel }]);
        await fetchEntries(initialRoot.id, null, "");
      } catch (err) {
        if (cancelled) return;
        setLoading(false);
        if (isAuthExpiredError(err)) {
          setAuthExpired(true);
        } else {
          setError(err instanceof Error ? err.message : String(err));
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [open, connectionId, api, rootBreadcrumbLabel, fetchEntries]);

  const selectRoot = useCallback(
    (root: StorageRoot) => {
      setActiveRootId(root.id);
      setActiveQuery("");
      setSearchQuery("");
      setBreadcrumbs([{ id: null, name: root.name || rootBreadcrumbLabel }]);
      void fetchEntries(root.id, null, "");
    },
    [fetchEntries, rootBreadcrumbLabel],
  );

  const openFolder = useCallback(
    (entry: StorageEntry) => {
      if (!entry.isDir) return;
      const targetRoot = entry.rootId || activeRootId;
      setActiveQuery("");
      setSearchQuery("");
      setBreadcrumbs((prev) => [...prev, { id: entry.id, name: entry.name }]);
      void fetchEntries(targetRoot, entry.id, "");
    },
    [activeRootId, fetchEntries],
  );

  const navigateBreadcrumb = useCallback(
    (index: number) => {
      setActiveQuery("");
      setSearchQuery("");
      setBreadcrumbs((prev) => {
        const next = prev.slice(0, index + 1);
        const target = next[next.length - 1];
        void fetchEntries(activeRootId, target?.id ?? null, "");
        return next;
      });
    },
    [activeRootId, fetchEntries],
  );

  const goUp = useCallback(() => {
    if (breadcrumbs.length <= 1) return;
    navigateBreadcrumb(breadcrumbs.length - 2);
  }, [breadcrumbs.length, navigateBreadcrumb]);

  const submitSearch = useCallback(
    (q: string) => {
      setActiveQuery(q);
      void fetchEntries(activeRootId, currentParentId, q);
    },
    [activeRootId, currentParentId, fetchEntries],
  );

  const loadMore = useCallback(() => {
    if (!nextCursor || loadingMore) return;
    void fetchEntries(activeRootId, currentParentId, activeQuery, nextCursor, true);
  }, [activeQuery, activeRootId, currentParentId, fetchEntries, loadingMore, nextCursor]);

  const refresh = useCallback(() => {
    void fetchEntries(activeRootId, currentParentId, activeQuery);
  }, [activeQuery, activeRootId, currentParentId, fetchEntries]);

  const sortedEntries = useMemo(() => {
    const copy = [...entries];
    copy.sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      let cmp = 0;
      if (sortField === "name") {
        cmp = a.name.localeCompare(b.name);
      } else if (sortField === "modified") {
        cmp = (a.modifiedAt ?? "").localeCompare(b.modifiedAt ?? "");
      } else {
        cmp = (a.byteSize ?? 0) - (b.byteSize ?? 0);
      }
      return sortDir === "asc" ? cmp : -cmp;
    });
    return copy;
  }, [entries, sortField, sortDir]);

  return {
    roots,
    activeRootId,
    breadcrumbs,
    currentParentId,
    entries: sortedEntries,
    nextCursor,
    searchQuery,
    setSearchQuery,
    activeQuery,
    submitSearch,
    sortField,
    setSortField,
    sortDir,
    setSortDir,
    loading,
    loadingMore,
    error,
    authExpired,
    selectRoot,
    openFolder,
    navigateBreadcrumb,
    goUp,
    loadMore,
    refresh,
  };
}
