import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowUp,
  Check,
  ChevronRight,
  FileText,
  Folder,
  HardDrive,
  Image as ImageIcon,
  LayoutGrid,
  List,
  Minus,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import {
  Badge,
  Banner,
  Button,
  IconButton,
  Modal,
  Spinner,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import {
  MAX_ATTACHMENTS_PER_MESSAGE,
  MAX_FILE_OR_IMAGE_BYTES,
  MAX_VIDEO_BYTES,
  classifyAttachmentKind,
  formatByteSize,
} from "../../lib/attachments";
import type { Locale } from "../../lib/theme";
import type {
  StorageCapabilities,
  StorageEntry,
  StorageImportItemResult,
  StorageImportRequestItem,
  StorageRoot,
  StorageScope,
} from "../../lib/types";
import type { PreuploadedIncomingAttachmentFile } from "../../stores/durable-send";
import {
  useStorageBrowser,
  type StorageSortField,
} from "./useStorageBrowser";

export interface SelectedStorageFile {
  key: string;
  rootId: string;
  entry: StorageEntry;
  exportMimeType?: string;
}

export interface RemoteFilePickerModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  api: WorkspaceApi | null;
  connectionId: string | null;
  connectionTitle: string;
  capabilities: StorageCapabilities;
  locale: Locale;
  mode: "files" | "folders";
  existingAttachmentCount?: number;
  initialScopes?: StorageScope[];
  onFilesImported?: (files: PreuploadedIncomingAttachmentFile[]) => void;
  onFoldersConfirmed?: (scopes: StorageScope[]) => void;
  onReauthorize?: () => void;
}

function makeItemKey(connectionId: string, rootId: string, itemId: string): string {
  return `${connectionId}::${rootId}::${itemId}`;
}

function isWholeRootScope(scope: StorageScope): boolean {
  const noFolderId = !scope.folderId || scope.folderId.trim() === "";
  const rootPath = !scope.path || scope.path.trim() === "" || scope.path.trim() === "/";
  return noFolderId && rootPath;
}

function makeWholeRootScope(root: StorageRoot): StorageScope {
  return {
    rootId: root.id,
    folderId: null,
    path: "/",
    label: root.name || root.id,
  };
}

function scopeKey(scope: StorageScope): string {
  if (isWholeRootScope(scope)) {
    return `root::${scope.rootId}`;
  }
  return `${scope.rootId}::${scope.folderId ?? ""}::${scope.path ?? ""}`;
}

function isFileOversize(entry: StorageEntry): boolean {
  if (entry.isDir || typeof entry.byteSize !== "number" || entry.byteSize <= 0) {
    return false;
  }
  const kind = classifyAttachmentKind(entry.name, entry.mimeType ?? "");
  const limit = kind === "video" ? MAX_VIDEO_BYTES : MAX_FILE_OR_IMAGE_BYTES;
  return entry.byteSize > limit;
}

function PickerCheckbox({
  state,
  inherited = false,
  disabled = false,
  ariaLabel,
  testId,
  onClick,
}: {
  state: "unchecked" | "checked" | "indeterminate";
  inherited?: boolean;
  disabled?: boolean;
  ariaLabel: string;
  testId?: string;
  onClick?: (e: React.MouseEvent<HTMLButtonElement>) => void;
}) {
  return (
    <button
      type="button"
      role="checkbox"
      aria-checked={state === "indeterminate" ? "mixed" : state === "checked"}
      aria-label={ariaLabel}
      disabled={disabled}
      data-testid={testId}
      data-state={state}
      data-inherited={inherited ? "true" : undefined}
      onClick={onClick}
      className="bs-storage-checkbox"
    >
      {state === "checked" && <Check className="w-3 h-3" strokeWidth={2.75} />}
      {state === "indeterminate" && <Minus className="w-3 h-3" strokeWidth={2.75} />}
    </button>
  );
}

function AuthenticatedThumbnail({
  api,
  connectionId,
  itemId,
  rootId,
  className,
  fallback,
}: {
  api: WorkspaceApi;
  connectionId: string;
  itemId: string;
  rootId: string;
  className: string;
  fallback: React.ReactNode;
}) {
  const [src, setSrc] = useState<string | null>(() =>
    !api.fetchStorageThumbnailBlobUrl && api.getStorageThumbnailUrl
      ? api.getStorageThumbnailUrl(connectionId, itemId, rootId)
      : null,
  );
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
    if (!api.fetchStorageThumbnailBlobUrl) {
      setSrc(
        api.getStorageThumbnailUrl
          ? api.getStorageThumbnailUrl(connectionId, itemId, rootId)
          : null,
      );
      return;
    }
    const ctrl = new AbortController();
    let createdUrl: string | null = null;
    void api
      .fetchStorageThumbnailBlobUrl(connectionId, itemId, rootId, ctrl.signal)
      .then((blobUrl) => {
        if (ctrl.signal.aborted) {
          if (blobUrl) URL.revokeObjectURL(blobUrl);
          return;
        }
        createdUrl = blobUrl;
        setSrc(blobUrl);
        if (!blobUrl) setFailed(true);
      });
    return () => {
      ctrl.abort();
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [api, connectionId, itemId, rootId]);

  if (failed || !src) {
    return <>{fallback}</>;
  }
  return (
    <img
      src={src}
      alt=""
      loading="lazy"
      onError={() => setFailed(true)}
      className={className}
    />
  );
}

export function RemoteFilePickerModal({
  open,
  onOpenChange,
  api,
  connectionId,
  connectionTitle,
  capabilities,
  locale,
  mode,
  existingAttachmentCount = 0,
  initialScopes,
  onFilesImported,
  onFoldersConfirmed,
  onReauthorize,
}: RemoteFilePickerModalProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const tv = useCallback(
    (key: AppMessageKey, vars: Record<string, string | number>) =>
      Object.entries(vars).reduce(
        (acc, [k, v]) => acc.replaceAll(`{${k}}`, String(v)),
        translate(locale, key),
      ),
    [locale],
  );

  const browser = useStorageBrowser({
    api,
    connectionId,
    open,
    rootBreadcrumbLabel: t("storagePickerRootBreadcrumb"),
  });

  const [viewMode, setViewMode] = useState<"list" | "grid">("list");
  const [selectedFiles, setSelectedFiles] = useState<Map<string, SelectedStorageFile>>(
    () => new Map(),
  );
  const [selectedScopes, setSelectedScopes] = useState<Map<string, StorageScope>>(
    () => new Map(),
  );
  const [lastClickedIndex, setLastClickedIndex] = useState<number | null>(null);

  // Import state (mode === "files")
  const [importing, setImporting] = useState(false);
  const [importError, setImportError] = useState<string | null>(null);
  const [importAuthExpired, setImportAuthExpired] = useState(false);
  const [succeededAssets, setSucceededAssets] = useState<PreuploadedIncomingAttachmentFile[]>([]);
  const [failedItems, setFailedItems] = useState<
    Array<{ request: StorageImportRequestItem; error: string }>
  >([]);
  const importAbortRef = useRef<AbortController | null>(null);

  useEffect(() => {
    if (!open) {
      importAbortRef.current?.abort();
      importAbortRef.current = null;
      return;
    }
    setSelectedFiles(new Map());
    setLastClickedIndex(null);
    setImporting(false);
    setImportError(null);
    setImportAuthExpired(false);
    setSucceededAssets([]);
    setFailedItems([]);
    if (mode === "folders") {
      const init = new Map<string, StorageScope>();
      for (const sc of initialScopes ?? []) {
        init.set(scopeKey(sc), sc);
      }
      setSelectedScopes(init);
    } else {
      setSelectedScopes(new Map());
    }
  }, [open, connectionId, mode, initialScopes]);

  // Visible entries: in `folders` mode, focus cleanly on directories only
  const visibleEntries = useMemo(
    () => (mode === "folders" ? browser.entries.filter((e) => e.isDir) : browser.entries),
    [browser.entries, mode],
  );

  const maxSelectableFiles = Math.max(0, MAX_ATTACHMENTS_PER_MESSAGE - existingAttachmentCount);
  const atQuotaLimit = selectedFiles.size >= maxSelectableFiles;

  // Root-level scope helpers (for Synology shared folders, cloud drives, etc.)
  const isRootSelected = useCallback(
    (rootId: string) => selectedScopes.has(`root::${rootId}`),
    [selectedScopes],
  );

  const subScopeCountForRoot = useCallback(
    (rootId: string) => {
      let count = 0;
      for (const sc of selectedScopes.values()) {
        if (sc.rootId === rootId && !isWholeRootScope(sc)) {
          count += 1;
        }
      }
      return count;
    },
    [selectedScopes],
  );

  const activeRootWholeSelected = mode === "folders" && isRootSelected(browser.activeRootId);

  const toggleRootScope = useCallback((root: StorageRoot) => {
    const rk = `root::${root.id}`;
    setSelectedScopes((prev) => {
      const next = new Map(prev);
      if (next.has(rk)) {
        next.delete(rk);
      } else {
        // Selecting an entire shared folder subsumes narrower subfolders under that same root
        for (const [k, sc] of next.entries()) {
          if (sc.rootId === root.id) {
            next.delete(k);
          }
        }
        next.set(rk, makeWholeRootScope(root));
      }
      return next;
    });
  }, []);

  const allRootsState = useMemo<"unchecked" | "checked" | "indeterminate">(() => {
    if (browser.roots.length === 0) return "unchecked";
    let wholeCount = 0;
    let partialCount = 0;
    for (const r of browser.roots) {
      if (isRootSelected(r.id)) {
        wholeCount += 1;
      } else if (subScopeCountForRoot(r.id) > 0) {
        partialCount += 1;
      }
    }
    if (wholeCount === browser.roots.length) return "checked";
    if (wholeCount > 0 || partialCount > 0) return "indeterminate";
    return "unchecked";
  }, [browser.roots, isRootSelected, subScopeCountForRoot]);

  const toggleSelectAllRoots = useCallback(() => {
    if (browser.roots.length === 0) return;
    setSelectedScopes((prev) => {
      const allSelected = browser.roots.every((r) => prev.has(`root::${r.id}`));
      const next = new Map(prev);
      if (allSelected) {
        for (const r of browser.roots) {
          for (const [k, sc] of next.entries()) {
            if (sc.rootId === r.id) next.delete(k);
          }
        }
      } else {
        for (const r of browser.roots) {
          for (const [k, sc] of next.entries()) {
            if (sc.rootId === r.id) next.delete(k);
          }
          next.set(`root::${r.id}`, makeWholeRootScope(r));
        }
      }
      return next;
    });
  }, [browser.roots]);

  const toggleFolderScope = useCallback(
    (entry: StorageEntry) => {
      if (!entry.isDir) return;
      const rootId = entry.rootId || browser.activeRootId;
      if (selectedScopes.has(`root::${rootId}`)) {
        return;
      }
      const sc: StorageScope = {
        rootId,
        folderId: entry.id,
        path: entry.path ?? null,
        label: entry.path || entry.name,
      };
      const k = scopeKey(sc);
      setSelectedScopes((prev) => {
        const next = new Map(prev);
        if (next.has(k)) {
          next.delete(k);
        } else {
          next.set(k, sc);
        }
        return next;
      });
    },
    [browser.activeRootId, selectedScopes],
  );

  // Select-all state for currently visible entries
  const selectableVisibleFolders = useMemo(
    () => (mode === "folders" ? visibleEntries.filter((e) => e.isDir) : []),
    [mode, visibleEntries],
  );
  const selectableVisibleFiles = useMemo(
    () => (mode === "files" ? visibleEntries.filter((e) => !e.isDir && !isFileOversize(e)) : []),
    [mode, visibleEntries],
  );

  const selectAllCurrentState = useMemo<"unchecked" | "checked" | "indeterminate">(() => {
    if (mode === "folders") {
      if (activeRootWholeSelected) return "checked";
      if (selectableVisibleFolders.length === 0) return "unchecked";
      let count = 0;
      for (const entry of selectableVisibleFolders) {
        const rootId = entry.rootId || browser.activeRootId;
        const sc: StorageScope = {
          rootId,
          folderId: entry.id,
          path: entry.path ?? null,
          label: entry.path || entry.name,
        };
        if (selectedScopes.has(scopeKey(sc))) count += 1;
      }
      if (count === 0) return "unchecked";
      if (count === selectableVisibleFolders.length) return "checked";
      return "indeterminate";
    }

    if (!connectionId || selectableVisibleFiles.length === 0) return "unchecked";
    let count = 0;
    for (const entry of selectableVisibleFiles) {
      const k = makeItemKey(connectionId, entry.rootId || browser.activeRootId, entry.id);
      if (selectedFiles.has(k)) count += 1;
    }
    if (count === 0) return "unchecked";
    if (count === selectableVisibleFiles.length) return "checked";
    return "indeterminate";
  }, [
    activeRootWholeSelected,
    browser.activeRootId,
    connectionId,
    mode,
    selectableVisibleFiles,
    selectableVisibleFolders,
    selectedFiles,
    selectedScopes,
  ]);

  const toggleSelectAllCurrent = useCallback(() => {
    if (mode === "folders") {
      if (activeRootWholeSelected || selectableVisibleFolders.length === 0) return;
      const shouldUnselect = selectAllCurrentState === "checked";
      setSelectedScopes((prev) => {
        const next = new Map(prev);
        for (const entry of selectableVisibleFolders) {
          const rootId = entry.rootId || browser.activeRootId;
          const sc: StorageScope = {
            rootId,
            folderId: entry.id,
            path: entry.path ?? null,
            label: entry.path || entry.name,
          };
          const k = scopeKey(sc);
          if (shouldUnselect) {
            next.delete(k);
          } else {
            next.set(k, sc);
          }
        }
        return next;
      });
      return;
    }

    if (!connectionId || selectableVisibleFiles.length === 0) return;
    const shouldUnselect = selectAllCurrentState === "checked";
    setSelectedFiles((prev) => {
      const next = new Map(prev);
      for (const entry of selectableVisibleFiles) {
        const rootId = entry.rootId || browser.activeRootId;
        const k = makeItemKey(connectionId, rootId, entry.id);
        if (shouldUnselect) {
          next.delete(k);
        } else if (!next.has(k) && next.size < maxSelectableFiles) {
          next.set(k, {
            key: k,
            rootId,
            entry,
            exportMimeType: entry.exportFormats?.[0]?.mimeType,
          });
        }
      }
      return next;
    });
  }, [
    activeRootWholeSelected,
    browser.activeRootId,
    connectionId,
    maxSelectableFiles,
    mode,
    selectAllCurrentState,
    selectableVisibleFiles,
    selectableVisibleFolders,
  ]);

  const toggleFileSelection = useCallback(
    (entry: StorageEntry, index: number, shiftKey: boolean) => {
      if (!connectionId || entry.isDir || isFileOversize(entry)) return;
      const key = makeItemKey(connectionId, entry.rootId || browser.activeRootId, entry.id);

      setSelectedFiles((prev) => {
        const next = new Map(prev);
        if (shiftKey && lastClickedIndex !== null) {
          const [start, end] =
            lastClickedIndex <= index ? [lastClickedIndex, index] : [index, lastClickedIndex];
          for (let i = start; i <= end; i += 1) {
            const candidate = visibleEntries[i];
            if (!candidate || candidate.isDir || isFileOversize(candidate)) continue;
            const ck = makeItemKey(
              connectionId,
              candidate.rootId || browser.activeRootId,
              candidate.id,
            );
            if (!next.has(ck) && next.size < maxSelectableFiles) {
              next.set(ck, {
                key: ck,
                rootId: candidate.rootId || browser.activeRootId,
                entry: candidate,
                exportMimeType: candidate.exportFormats?.[0]?.mimeType,
              });
            }
          }
          return next;
        }

        if (next.has(key)) {
          next.delete(key);
        } else if (next.size < maxSelectableFiles) {
          next.set(key, {
            key,
            rootId: entry.rootId || browser.activeRootId,
            entry,
            exportMimeType: entry.exportFormats?.[0]?.mimeType,
          });
        }
        return next;
      });
      setLastClickedIndex(index);
    },
    [browser.activeRootId, connectionId, lastClickedIndex, maxSelectableFiles, visibleEntries],
  );

  const updateExportFormat = useCallback((itemKey: string, mimeType: string) => {
    setSelectedFiles((prev) => {
      const existing = prev.get(itemKey);
      if (!existing) return prev;
      const next = new Map(prev);
      next.set(itemKey, { ...existing, exportMimeType: mimeType });
      return next;
    });
  }, []);

  const runImport = useCallback(
    async (items: StorageImportRequestItem[], carrySucceeded: PreuploadedIncomingAttachmentFile[]) => {
      if (!api?.importStorageFiles || !connectionId || items.length === 0) return;
      importAbortRef.current?.abort();
      const ctrl = new AbortController();
      importAbortRef.current = ctrl;

      setImporting(true);
      setImportError(null);
      setImportAuthExpired(false);

      try {
        const res = await api.importStorageFiles(connectionId, items, ctrl.signal);
        if (ctrl.signal.aborted) return;

        const nextSucceeded = [...carrySucceeded];
        const nextFailed: Array<{ request: StorageImportRequestItem; error: string }> = [];
        const byClientId = new Map(items.map((it) => [it.clientItemId, it]));

        for (const r of (res.results ?? []) as StorageImportItemResult[]) {
          const req = byClientId.get(r.clientItemId);
          if (r.ok && r.asset) {
            nextSucceeded.push({
              kind: "preuploaded",
              name: r.asset.fileName || req?.name || r.itemId,
              mimeType: r.asset.mimeType || "application/octet-stream",
              byteSize: r.asset.byteSize,
              uploadedAssetSha256: r.asset.sha256,
              sourceLabel: connectionTitle,
            });
          } else if (req) {
            nextFailed.push({
              request: req,
              error: r.error?.message || r.error?.code || "Import failed",
            });
          }
        }

        setSucceededAssets(nextSucceeded);
        setFailedItems(nextFailed);

        if (nextFailed.length === 0) {
          onFilesImported?.(nextSucceeded);
          onOpenChange(false);
        }
      } catch (err) {
        if (ctrl.signal.aborted) return;
        if (
          err instanceof BotSeatApiError &&
          (err.status === 424 || err.code === "storage_auth_expired")
        ) {
          setImportAuthExpired(true);
        } else {
          setImportError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        if (importAbortRef.current === ctrl) {
          importAbortRef.current = null;
          setImporting(false);
        }
      }
    },
    [api, connectionId, connectionTitle, onFilesImported, onOpenChange],
  );

  const handleConfirmFiles = useCallback(() => {
    const items: StorageImportRequestItem[] = Array.from(selectedFiles.values()).map((sel, idx) => ({
      clientItemId: `sel-${idx}-${sel.entry.id}`,
      rootId: sel.rootId,
      itemId: sel.entry.id,
      name: sel.entry.name,
      exportMimeType: sel.exportMimeType,
    }));
    void runImport(items, []);
  }, [runImport, selectedFiles]);

  const handleRetryFailed = useCallback(() => {
    void runImport(
      failedItems.map((f) => f.request),
      succeededAssets,
    );
  }, [failedItems, runImport, succeededAssets]);

  const handleContinueSucceeded = useCallback(() => {
    if (succeededAssets.length > 0) {
      onFilesImported?.(succeededAssets);
      onOpenChange(false);
    }
  }, [onFilesImported, onOpenChange, succeededAssets]);

  const handleConfirmFolders = useCallback(() => {
    onFoldersConfirmed?.(Array.from(selectedScopes.values()));
    onOpenChange(false);
  }, [onFoldersConfirmed, onOpenChange, selectedScopes]);

  const selectedList = useMemo(() => Array.from(selectedFiles.values()), [selectedFiles]);
  const selectedScopeList = useMemo(() => Array.from(selectedScopes.values()), [selectedScopes]);
  const showAuthExpired = browser.authExpired || importAuthExpired;
  const showRootsSidebar = browser.roots.length > 1 || (capabilities.multiRoot && browser.roots.length > 0);
  const rootNameById = useMemo(
    () => new Map(browser.roots.map((r) => [r.id, r.name || r.id])),
    [browser.roots],
  );

  const title =
    mode === "files"
      ? `${t("storagePickerTitleFiles")} · ${connectionTitle}`
      : `${t("storagePickerTitleFolders")} · ${connectionTitle}`;

  const footer = (
    <div className="flex flex-wrap items-center justify-between gap-2 w-full">
      <div className="text-caption text-[var(--text-secondary)]">
        {mode === "files"
          ? tv("storagePickerSelectedCount", { count: selectedFiles.size })
          : tv("storagePickerSelectedFoldersCount", { count: selectedScopes.size })}
      </div>
      <div className="flex items-center gap-2">
        {importing ? (
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              importAbortRef.current?.abort();
              setImporting(false);
            }}
          >
            {t("cancel")}
          </Button>
        ) : (
          <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            {t("cancel")}
          </Button>
        )}
        {mode === "files" ? (
          <Button
            variant="primary"
            size="sm"
            pill
            loading={importing}
            disabled={selectedFiles.size === 0 || showAuthExpired}
            onClick={handleConfirmFiles}
            data-testid="storage-picker-confirm"
          >
            {importing
              ? t("storagePickerImporting")
              : tv("storagePickerConfirmAttach", { count: selectedFiles.size })}
          </Button>
        ) : (
          <Button
            variant="primary"
            size="sm"
            pill
            disabled={showAuthExpired}
            onClick={handleConfirmFolders}
            data-testid="storage-picker-confirm"
          >
            {tv("storagePickerConfirmFolders", { count: selectedScopes.size })}
          </Button>
        )}
      </div>
    </div>
  );

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={title}
      icon={<HardDrive className="w-4 h-4" strokeWidth={1.75} />}
      maxWidthClass="max-w-[880px]"
      fullScreenOnMobile
      closeLabel={t("close")}
      footer={footer}
    >
      <div className="space-y-3" data-testid="remote-file-picker-modal">
        {/* Compact toolbar */}
        <div className="flex flex-wrap items-center gap-2">
          {capabilities.search && (
            <form
              className="flex items-center gap-1.5 flex-1 min-w-[200px]"
              onSubmit={(e) => {
                e.preventDefault();
                browser.submitSearch(browser.searchQuery);
              }}
            >
              <div className="relative flex-1">
                <Search className="w-3.5 h-3.5 absolute left-3 top-1/2 -translate-y-1/2 text-[var(--text-tertiary)]" />
                <input
                  type="search"
                  value={browser.searchQuery}
                  onChange={(e) => browser.setSearchQuery(e.target.value)}
                  placeholder={t("storagePickerSearchPlaceholder")}
                  aria-label={t("storagePickerSearchPlaceholder")}
                  className="w-full h-9 pl-9 pr-3 rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-body-sm text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none focus:border-[var(--accent-primary)] focus:bg-[var(--bg-canvas-elevated)] transition-colors"
                />
              </div>
            </form>
          )}

          <div className="flex items-center gap-1.5 ml-auto">
            <select
              aria-label="Sort"
              value={browser.sortField}
              onChange={(e) => browser.setSortField(e.target.value as StorageSortField)}
              className="h-9 px-2.5 rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-primary)] outline-none focus:border-[var(--accent-primary)]"
            >
              <option value="name">{t("storagePickerSortName")}</option>
              <option value="modified">{t("storagePickerSortModified")}</option>
              <option value="size">{t("storagePickerSortSize")}</option>
            </select>

            <div className="inline-flex items-center rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-0.5">
              <IconButton
                label={t("storagePickerViewList")}
                size="sm"
                variant={viewMode === "list" ? "secondary" : "ghost"}
                onClick={() => setViewMode("list")}
              >
                <List className="w-3.5 h-3.5" strokeWidth={1.75} />
              </IconButton>
              <IconButton
                label={t("storagePickerViewGrid")}
                size="sm"
                variant={viewMode === "grid" ? "secondary" : "ghost"}
                onClick={() => setViewMode("grid")}
              >
                <LayoutGrid className="w-3.5 h-3.5" strokeWidth={1.75} />
              </IconButton>
            </div>

            <IconButton label={t("alogRetry")} size="sm" variant="ghost" onClick={browser.refresh}>
              <RefreshCw className="w-3.5 h-3.5" strokeWidth={1.75} />
            </IconButton>
          </div>
        </div>

        {/* Auth expired banner (HTTP 424) */}
        {showAuthExpired && (
          <Banner
            tone="warning"
            action={
              onReauthorize ? (
                <Button size="xs" variant="primary" onClick={onReauthorize}>
                  {t("storagePickerOpenPluginCenter")}
                </Button>
              ) : undefined
            }
          >
            {t("storagePickerAuthExpired")}
          </Banner>
        )}

        {/* Generic error */}
        {(browser.error || importError) && !showAuthExpired && (
          <Banner tone="danger">
            <span className="inline-flex items-center gap-1.5">
              <AlertCircle className="w-3.5 h-3.5 shrink-0" />
              <span>{browser.error || importError}</span>
            </span>
          </Banner>
        )}

        {/* Partial import failure recovery panel */}
        {failedItems.length > 0 && (
          <Banner
            tone="warning"
            action={
              <div className="flex items-center gap-1.5">
                <Button size="xs" variant="secondary" onClick={handleRetryFailed}>
                  {t("storagePickerRetryFailed")}
                </Button>
                {succeededAssets.length > 0 && (
                  <Button size="xs" variant="primary" onClick={handleContinueSucceeded}>
                    {t("storagePickerContinueSucceeded")}
                  </Button>
                )}
              </div>
            }
          >
            <div className="space-y-1">
              <div>{t("storagePickerImportPartialFail")}</div>
              <ul className="list-disc pl-4 text-caption">
                {failedItems.map((f) => (
                  <li key={f.request.clientItemId}>
                    {f.request.name || f.request.itemId}: {f.error}
                  </li>
                ))}
              </ul>
            </div>
          </Banner>
        )}

        {/* Quota reached notice */}
        {mode === "files" && atQuotaLimit && maxSelectableFiles > 0 && (
          <div className="text-caption text-[var(--status-warning-fg)]">
            {t("storagePickerLimitReached")}
          </div>
        )}

        {/* Finder-style Dual-Pane Browser */}
        <div
          className="bs-storage-browser-shell"
          data-multi-root={showRootsSidebar ? "true" : "false"}
        >
          {/* Left pane: Shared folders / drives (Synology, Aliyun, Google Drive, etc.) */}
          {showRootsSidebar && (
            <aside
              className="bs-storage-roots-pane"
              aria-label={t("storagePickerRootsLabel")}
              data-testid="storage-roots-sidebar"
            >
              <div className="bs-storage-roots-head">
                <span className="inline-flex items-center gap-2 min-w-0">
                  {mode === "folders" && (
                    <PickerCheckbox
                      state={allRootsState}
                      ariaLabel={t("storagePickerSelectAllRoots")}
                      testId="storage-select-all-roots"
                      disabled={browser.roots.length === 0}
                      onClick={() => toggleSelectAllRoots()}
                    />
                  )}
                  <span className="truncate">{t("storagePickerSharedFoldersTitle")}</span>
                </span>
                <span className="text-micro text-[var(--text-tertiary)] tabular-nums">
                  {browser.roots.length}
                </span>
              </div>

              <div className="bs-storage-roots-list">
                {browser.roots.map((root) => {
                  const active = root.id === browser.activeRootId;
                  const wholeChecked = mode === "folders" && isRootSelected(root.id);
                  const subCount = mode === "folders" ? subScopeCountForRoot(root.id) : 0;
                  const checkState = wholeChecked
                    ? "checked"
                    : subCount > 0
                      ? "indeterminate"
                      : "unchecked";

                  return (
                    <div
                      key={root.id}
                      data-active={active ? "true" : "false"}
                      className="bs-storage-root-row"
                    >
                      {mode === "folders" && (
                        <PickerCheckbox
                          state={checkState}
                          ariaLabel={root.name || root.id}
                          testId={`select-root-${root.id}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleRootScope(root);
                          }}
                        />
                      )}
                      <button
                        type="button"
                        onClick={() => browser.selectRoot(root)}
                        className="flex items-center gap-2 min-w-0 flex-1 text-left text-body-sm text-[var(--text-primary)] cursor-pointer"
                      >
                        <HardDrive
                          className={`w-4 h-4 shrink-0 ${
                            active ? "text-[var(--accent-primary)]" : "text-[var(--text-tertiary)]"
                          }`}
                          strokeWidth={1.75}
                        />
                        <span className="truncate flex-1">{root.name}</span>
                        {root.readOnly && (
                          <Badge tone="neutral" size="sm">
                            {t("storagePickerReadOnlyBadge")}
                          </Badge>
                        )}
                        {!wholeChecked && subCount > 0 && (
                          <span className="text-micro px-1.5 py-0.5 rounded-full bg-[var(--accent-soft)] text-[var(--accent-primary)] tabular-nums">
                            {subCount}
                          </span>
                        )}
                      </button>
                    </div>
                  );
                })}
              </div>
            </aside>
          )}

          {/* Right pane: Breadcrumbs + Select-All Header + Entries */}
          <div className="bs-storage-main-pane">
            {/* Breadcrumb path bar */}
            <div className="bs-storage-crumb-bar">
              {browser.breadcrumbs.length > 1 && (
                <button
                  type="button"
                  onClick={browser.goUp}
                  aria-label={t("storagePickerUpOneLevel")}
                  className="inline-flex items-center justify-center w-6 h-6 rounded-md hover:bg-[var(--bg-surface-subtle)] text-[var(--text-secondary)] cursor-pointer shrink-0"
                >
                  <ArrowUp className="w-3.5 h-3.5" strokeWidth={1.75} />
                </button>
              )}
              {browser.breadcrumbs.map((crumb, idx) => (
                <div
                  key={`${crumb.id ?? "root"}-${idx}`}
                  className="flex items-center gap-1 shrink-0"
                >
                  {idx > 0 && <ChevronRight className="w-3 h-3 text-[var(--text-tertiary)]" />}
                  <button
                    type="button"
                    onClick={() => browser.navigateBreadcrumb(idx)}
                    className={`px-2 py-0.5 rounded-md hover:bg-[var(--bg-surface-subtle)] cursor-pointer transition-colors ${
                      idx === browser.breadcrumbs.length - 1
                        ? "font-medium text-[var(--text-primary)] bg-[var(--bg-surface-subtle)]/70"
                        : "text-[var(--text-secondary)]"
                    }`}
                  >
                    {crumb.name}
                  </button>
                </div>
              ))}
            </div>

            {/* Whole-root granted hint */}
            {activeRootWholeSelected && (
              <div className="px-3 py-2 border-b border-[var(--border-hairline)] bg-[var(--accent-soft)]/50 text-caption text-[var(--text-primary)] flex items-center justify-between gap-2">
                <span>{t("storagePickerRootWholeGrantedHint")}</span>
                <Badge tone="info" size="sm">
                  {t("storagePickerRootWholeBadge")}
                </Badge>
              </div>
            )}

            {/* Sticky Select-All List Header */}
            <div className="bs-storage-list-header">
              <PickerCheckbox
                state={selectAllCurrentState}
                inherited={activeRootWholeSelected}
                disabled={
                  browser.loading ||
                  activeRootWholeSelected ||
                  (mode === "folders"
                    ? selectableVisibleFolders.length === 0
                    : selectableVisibleFiles.length === 0)
                }
                ariaLabel={
                  mode === "folders"
                    ? t("storagePickerSelectAllCurrent")
                    : t("storagePickerSelectAllFiles")
                }
                testId="storage-select-all-current"
                onClick={() => toggleSelectAllCurrent()}
              />
              <span className="flex-1 truncate">
                {mode === "folders"
                  ? t("storagePickerSelectAllCurrent")
                  : t("storagePickerColName")}
              </span>
              {mode === "files" && (
                <span className="shrink-0">{t("storagePickerColSize")}</span>
              )}
            </div>

            {/* Entries body */}
            <div className="flex-1 min-h-0 overflow-y-auto">
              {browser.loading ? (
                <div className="flex items-center justify-center gap-2 py-20 text-body-sm text-[var(--text-secondary)]">
                  <Spinner size={16} />
                  <span>{t("storagePickerLoading")}</span>
                </div>
              ) : visibleEntries.length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-2 py-20 text-body-sm text-[var(--text-tertiary)]">
                  <Folder className="w-7 h-7 opacity-40" strokeWidth={1.5} />
                  <span>
                    {mode === "folders"
                      ? t("storagePickerNoSubfolders")
                      : t("storagePickerEmptyDir")}
                  </span>
                </div>
              ) : viewMode === "list" ? (
                <div>
                  {visibleEntries.map((entry, idx) => {
                    const rootId = entry.rootId || browser.activeRootId;
                    const itemKey = connectionId
                      ? makeItemKey(connectionId, rootId, entry.id)
                      : entry.id;
                    const isSelectedFile = mode === "files" && selectedFiles.has(itemKey);
                    const oversize = mode === "files" && isFileOversize(entry);
                    const disabledRow =
                      mode === "files" &&
                      !entry.isDir &&
                      (oversize || (!isSelectedFile && atQuotaLimit));

                    const folderScope: StorageScope = {
                      rootId,
                      folderId: entry.id,
                      path: entry.path ?? null,
                      label: entry.path || entry.name,
                    };
                    const isExplicitFolder =
                      mode === "folders" && entry.isDir && selectedScopes.has(scopeKey(folderScope));
                    const isInheritedFolder = mode === "folders" && entry.isDir && activeRootWholeSelected;
                    const isSelectedFolder = isExplicitFolder || isInheritedFolder;

                    return (
                      <div
                        key={itemKey}
                        data-testid={`storage-entry-${entry.id}`}
                        data-selected={isSelectedFile || isSelectedFolder ? "true" : "false"}
                        onClick={(e) => {
                          if (entry.isDir) {
                            browser.openFolder(entry);
                          } else if (mode === "files" && !disabledRow) {
                            toggleFileSelection(entry, idx, e.shiftKey);
                          }
                        }}
                        className={`bs-storage-entry-row ${
                          disabledRow ? "opacity-50 cursor-not-allowed" : "cursor-pointer"
                        }`}
                      >
                        {mode === "folders" && entry.isDir ? (
                          <PickerCheckbox
                            state={isSelectedFolder ? "checked" : "unchecked"}
                            inherited={isInheritedFolder}
                            disabled={isInheritedFolder}
                            ariaLabel={entry.name}
                            testId={`select-folder-${entry.id}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              toggleFolderScope(entry);
                            }}
                          />
                        ) : mode === "files" && !entry.isDir ? (
                          <PickerCheckbox
                            state={isSelectedFile ? "checked" : "unchecked"}
                            disabled={disabledRow}
                            ariaLabel={entry.name}
                            onClick={(e) => {
                              e.stopPropagation();
                              if (!disabledRow) toggleFileSelection(entry, idx, e.shiftKey);
                            }}
                          />
                        ) : (
                          <span className="w-[17px] shrink-0" aria-hidden="true" />
                        )}

                        {entry.isDir ? (
                          <Folder
                            className="w-4 h-4 text-[var(--accent-primary)] shrink-0"
                            strokeWidth={1.75}
                          />
                        ) : capabilities.thumbnails &&
                          entry.hasThumbnail &&
                          connectionId &&
                          api &&
                          (api.fetchStorageThumbnailBlobUrl || api.getStorageThumbnailUrl) ? (
                          <AuthenticatedThumbnail
                            api={api}
                            connectionId={connectionId}
                            itemId={entry.id}
                            rootId={rootId}
                            className="w-7 h-7 rounded object-cover shrink-0 border border-[var(--border-hairline)]"
                            fallback={
                              <ImageIcon
                                className="w-4 h-4 text-[var(--text-secondary)] shrink-0"
                                strokeWidth={1.75}
                              />
                            }
                          />
                        ) : entry.mimeType?.startsWith("image/") ? (
                          <ImageIcon
                            className="w-4 h-4 text-[var(--text-secondary)] shrink-0"
                            strokeWidth={1.75}
                          />
                        ) : (
                          <FileText
                            className="w-4 h-4 text-[var(--text-secondary)] shrink-0"
                            strokeWidth={1.75}
                          />
                        )}

                        <div className="min-w-0 flex-1">
                          <div className="truncate text-[var(--text-primary)]">{entry.name}</div>
                          {oversize && (
                            <div className="text-micro text-[var(--status-danger-fg)]">
                              {t("storagePickerOversizeHint")}
                            </div>
                          )}
                        </div>

                        {entry.isDir ? (
                          <ChevronRight
                            className="w-4 h-4 text-[var(--text-tertiary)] shrink-0"
                            strokeWidth={1.75}
                          />
                        ) : (
                          <div className="flex items-center gap-2 shrink-0 text-caption text-[var(--text-tertiary)] tabular-nums">
                            {typeof entry.byteSize === "number" && (
                              <span>{formatByteSize(entry.byteSize)}</span>
                            )}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5 p-3">
                  {visibleEntries.map((entry, idx) => {
                    const rootId = entry.rootId || browser.activeRootId;
                    const itemKey = connectionId
                      ? makeItemKey(connectionId, rootId, entry.id)
                      : entry.id;
                    const isSelectedFile = mode === "files" && selectedFiles.has(itemKey);
                    const oversize = mode === "files" && isFileOversize(entry);
                    const disabledTile =
                      mode === "files" &&
                      !entry.isDir &&
                      (oversize || (!isSelectedFile && atQuotaLimit));
                    const folderScope: StorageScope = {
                      rootId,
                      folderId: entry.id,
                      path: entry.path ?? null,
                      label: entry.path || entry.name,
                    };
                    const isInheritedFolder =
                      mode === "folders" && entry.isDir && activeRootWholeSelected;
                    const isSelectedFolder =
                      mode === "folders" &&
                      entry.isDir &&
                      (isInheritedFolder || selectedScopes.has(scopeKey(folderScope)));
                    const tileSelected = isSelectedFile || isSelectedFolder;

                    return (
                      <div
                        key={itemKey}
                        role="button"
                        tabIndex={disabledTile ? -1 : 0}
                        onClick={(e) => {
                          if (entry.isDir) {
                            browser.openFolder(entry);
                          } else if (mode === "files" && !disabledTile) {
                            toggleFileSelection(entry, idx, e.shiftKey);
                          }
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            if (entry.isDir) browser.openFolder(entry);
                            else if (mode === "files" && !disabledTile)
                              toggleFileSelection(entry, idx, false);
                          }
                        }}
                        className={`relative flex flex-col items-start gap-1.5 p-2.5 rounded-[12px] border text-left transition-all ${
                          disabledTile ? "opacity-50 cursor-not-allowed" : "cursor-pointer"
                        } ${
                          tileSelected
                            ? "border-[var(--accent-primary)] bg-[var(--accent-soft)]/50"
                            : "border-[var(--border-hairline)] hover:bg-[var(--bg-surface-subtle)]"
                        }`}
                      >
                        {(mode === "folders" && entry.isDir) || (mode === "files" && !entry.isDir) ? (
                          <div className="absolute top-2 right-2 z-10">
                            <PickerCheckbox
                              state={tileSelected ? "checked" : "unchecked"}
                              inherited={isInheritedFolder}
                              disabled={disabledTile || isInheritedFolder}
                              ariaLabel={entry.name}
                              testId={
                                mode === "folders" && entry.isDir
                                  ? `select-folder-${entry.id}`
                                  : undefined
                              }
                              onClick={(e) => {
                                e.stopPropagation();
                                if (mode === "folders" && entry.isDir) {
                                  toggleFolderScope(entry);
                                } else if (mode === "files" && !disabledTile) {
                                  toggleFileSelection(entry, idx, e.shiftKey);
                                }
                              }}
                            />
                          </div>
                        ) : null}

                        <div className="w-full h-20 rounded-[9px] bg-[var(--bg-surface-subtle)] flex items-center justify-center overflow-hidden">
                          {entry.isDir ? (
                            <Folder
                              className="w-8 h-8 text-[var(--accent-primary)]"
                              strokeWidth={1.5}
                            />
                          ) : capabilities.thumbnails &&
                            entry.hasThumbnail &&
                            connectionId &&
                            api &&
                            (api.fetchStorageThumbnailBlobUrl || api.getStorageThumbnailUrl) ? (
                            <AuthenticatedThumbnail
                              api={api}
                              connectionId={connectionId}
                              itemId={entry.id}
                              rootId={rootId}
                              className="w-full h-full object-cover"
                              fallback={
                                <FileText
                                  className="w-7 h-7 text-[var(--text-tertiary)]"
                                  strokeWidth={1.5}
                                />
                              }
                            />
                          ) : (
                            <FileText
                              className="w-7 h-7 text-[var(--text-tertiary)]"
                              strokeWidth={1.5}
                            />
                          )}
                        </div>
                        <div className="w-full truncate text-caption font-medium text-[var(--text-primary)]">
                          {entry.name}
                        </div>
                        {!entry.isDir && typeof entry.byteSize === "number" && (
                          <div className="text-micro text-[var(--text-tertiary)] tabular-nums">
                            {formatByteSize(entry.byteSize)}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}

              {browser.nextCursor && !browser.loading && (
                <div className="p-2 flex justify-center border-t border-[var(--border-hairline)]">
                  <Button
                    variant="ghost"
                    size="xs"
                    loading={browser.loadingMore}
                    onClick={browser.loadMore}
                  >
                    {t("storagePickerLoadMore")}
                  </Button>
                </div>
              )}
            </div>
          </div>
        </div>

        {/* Selected items tray (files or folders) */}
        {mode === "files" && selectedList.length > 0 && (
          <div className="space-y-1.5 pt-1" data-testid="storage-selected-tray">
            <div className="flex items-center justify-between text-caption text-[var(--text-secondary)]">
              <span>{tv("storagePickerSelectedCount", { count: selectedList.length })}</span>
              <button
                type="button"
                onClick={() => setSelectedFiles(new Map())}
                className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                {t("storagePickerClearSelection")}
              </button>
            </div>
            <div className="flex flex-wrap gap-1.5 max-h-24 overflow-y-auto">
              {selectedList.map((sel) => (
                <span
                  key={sel.key}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-primary)]"
                >
                  <span className="truncate max-w-[180px]">{sel.entry.name}</span>
                  {sel.entry.exportFormats && sel.entry.exportFormats.length > 1 && (
                    <select
                      aria-label={t("storagePickerExportFormatLabel")}
                      value={sel.exportMimeType ?? sel.entry.exportFormats[0]!.mimeType}
                      onChange={(e) => updateExportFormat(sel.key, e.target.value)}
                      className="text-micro bg-transparent border-none outline-none text-[var(--accent-primary)]"
                    >
                      {sel.entry.exportFormats.map((fmt) => (
                        <option key={fmt.mimeType} value={fmt.mimeType}>
                          {fmt.label}
                        </option>
                      ))}
                    </select>
                  )}
                  <button
                    type="button"
                    aria-label={t("cancel")}
                    onClick={() =>
                      setSelectedFiles((prev) => {
                        const next = new Map(prev);
                        next.delete(sel.key);
                        return next;
                      })
                    }
                    className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <X className="w-3 h-3" />
                  </button>
                </span>
              ))}
            </div>
          </div>
        )}

        {mode === "folders" && selectedScopeList.length > 0 && (
          <div className="space-y-1.5 pt-1" data-testid="storage-selected-folders-tray">
            <div className="flex items-center justify-between text-caption text-[var(--text-secondary)]">
              <span>
                {tv("storagePickerSelectedFoldersCount", { count: selectedScopeList.length })}
              </span>
              <button
                type="button"
                onClick={() => setSelectedScopes(new Map())}
                className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                {t("storagePickerClearSelection")}
              </button>
            </div>
            <div className="flex flex-wrap gap-1.5 max-h-24 overflow-y-auto">
              {selectedScopeList.map((sc) => {
                const k = scopeKey(sc);
                const wholeRoot = isWholeRootScope(sc);
                const rootDisplay = rootNameById.get(sc.rootId) ?? sc.rootId;
                return (
                  <span
                    key={k}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-primary)]"
                  >
                    {wholeRoot ? (
                      <HardDrive className="w-3 h-3 text-[var(--accent-primary)] shrink-0" />
                    ) : (
                      <Folder className="w-3 h-3 text-[var(--accent-primary)] shrink-0" />
                    )}
                    <span className="truncate max-w-[220px]">
                      {wholeRoot
                        ? sc.label || rootDisplay
                        : `${sc.rootId !== "root" ? `${rootDisplay}:` : ""}${sc.label || sc.path || sc.folderId || "/"}`}
                    </span>
                    {wholeRoot && (
                      <span className="text-micro px-1.5 py-0.2 rounded-full bg-[var(--accent-soft)] text-[var(--accent-primary)]">
                        {t("storagePickerRootWholeBadge")}
                      </span>
                    )}
                    <button
                      type="button"
                      aria-label={t("cancel")}
                      onClick={() =>
                        setSelectedScopes((prev) => {
                          const next = new Map(prev);
                          next.delete(k);
                          return next;
                        })
                      }
                      className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      <X className="w-3 h-3" />
                    </button>
                  </span>
                );
              })}
            </div>
          </div>
        )}
      </div>
    </Modal>
  );
}
