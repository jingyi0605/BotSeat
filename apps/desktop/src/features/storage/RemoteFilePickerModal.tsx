import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowUp,
  Check,
  ChevronRight,
  FileText,
  Folder,
  FolderCheck,
  HardDrive,
  Image as ImageIcon,
  LayoutGrid,
  List,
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

function scopeKey(scope: StorageScope): string {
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
      setSrc(api.getStorageThumbnailUrl ? api.getStorageThumbnailUrl(connectionId, itemId, rootId) : null);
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

  // Reset selection & import status when modal opens or switches connection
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

  const maxSelectableFiles = Math.max(0, MAX_ATTACHMENTS_PER_MESSAGE - existingAttachmentCount);
  const atQuotaLimit = selectedFiles.size >= maxSelectableFiles;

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
            const candidate = browser.entries[i];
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
    [browser.activeRootId, browser.entries, connectionId, lastClickedIndex, maxSelectableFiles],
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

  const toggleFolderScope = useCallback(
    (entry: StorageEntry) => {
      if (!entry.isDir) return;
      const rootId = entry.rootId || browser.activeRootId;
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
    [browser.activeRootId],
  );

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
        if (err instanceof BotSeatApiError && (err.status === 424 || err.code === "storage_auth_expired")) {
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
  const showRootBar = browser.roots.length > 1 || capabilities.multiRoot;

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
      maxWidthClass="max-w-[760px]"
      fullScreenOnMobile
      closeLabel={t("close")}
      footer={footer}
    >
      <div className="space-y-3" data-testid="remote-file-picker-modal">
        {/* Toolbar: search (progressive), sort, view mode, refresh */}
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
                <Search className="w-3.5 h-3.5 absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--text-tertiary)]" />
                <input
                  type="search"
                  value={browser.searchQuery}
                  onChange={(e) => browser.setSearchQuery(e.target.value)}
                  placeholder={t("storagePickerSearchPlaceholder")}
                  aria-label={t("storagePickerSearchPlaceholder")}
                  className="w-full h-8 pl-8 pr-3 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-body-sm text-[var(--text-primary)] placeholder:text-[var(--text-tertiary)] outline-none focus:border-[var(--accent-primary)]"
                />
              </div>
            </form>
          )}

          <div className="flex items-center gap-1 ml-auto">
            <select
              aria-label="Sort"
              value={browser.sortField}
              onChange={(e) => browser.setSortField(e.target.value as StorageSortField)}
              className="h-8 px-2 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-primary)]"
            >
              <option value="name">{t("storagePickerSortName")}</option>
              <option value="modified">{t("storagePickerSortModified")}</option>
              <option value="size">{t("storagePickerSortSize")}</option>
            </select>

            <IconButton
              label={t("storagePickerViewList")}
              size="sm"
              variant={viewMode === "list" ? "secondary" : "ghost"}
              onClick={() => setViewMode("list")}
            >
              <List className="w-4 h-4" strokeWidth={1.75} />
            </IconButton>
            <IconButton
              label={t("storagePickerViewGrid")}
              size="sm"
              variant={viewMode === "grid" ? "secondary" : "ghost"}
              onClick={() => setViewMode("grid")}
            >
              <LayoutGrid className="w-4 h-4" strokeWidth={1.75} />
            </IconButton>
            <IconButton
              label={t("alogRetry")}
              size="sm"
              variant="ghost"
              onClick={browser.refresh}
            >
              <RefreshCw className="w-4 h-4" strokeWidth={1.75} />
            </IconButton>
          </div>
        </div>

        {/* Multi-root switcher */}
        {showRootBar && browser.roots.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5" aria-label={t("storagePickerRootsLabel")}>
            {browser.roots.map((root) => {
              const active = root.id === browser.activeRootId;
              return (
                <button
                  key={root.id}
                  type="button"
                  onClick={() => browser.selectRoot(root)}
                  className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-caption border cursor-pointer transition-colors ${
                    active
                      ? "border-[var(--accent-primary)] bg-[var(--accent-soft)] text-[var(--text-primary)] font-medium"
                      : "border-[var(--border-hairline)] bg-transparent text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  <HardDrive className="w-3 h-3" strokeWidth={1.75} />
                  <span>{root.name}</span>
                  {root.readOnly && (
                    <Badge tone="neutral" size="sm">
                      {t("storagePickerReadOnlyBadge")}
                    </Badge>
                  )}
                </button>
              );
            })}
          </div>
        )}

        {/* Breadcrumbs */}
        <div className="flex items-center gap-1 text-caption text-[var(--text-secondary)] overflow-x-auto pb-0.5">
          {browser.breadcrumbs.length > 1 && (
            <button
              type="button"
              onClick={browser.goUp}
              aria-label={t("storagePickerUpOneLevel")}
              className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded hover:bg-[var(--bg-surface-subtle)] text-[var(--text-secondary)] cursor-pointer shrink-0"
            >
              <ArrowUp className="w-3.5 h-3.5" strokeWidth={1.75} />
            </button>
          )}
          {browser.breadcrumbs.map((crumb, idx) => (
            <div key={`${crumb.id ?? "root"}-${idx}`} className="flex items-center gap-1 shrink-0">
              {idx > 0 && <ChevronRight className="w-3 h-3 text-[var(--text-tertiary)]" />}
              <button
                type="button"
                onClick={() => browser.navigateBreadcrumb(idx)}
                className={`px-1.5 py-0.5 rounded hover:bg-[var(--bg-surface-subtle)] cursor-pointer ${
                  idx === browser.breadcrumbs.length - 1
                    ? "font-medium text-[var(--text-primary)]"
                    : "text-[var(--text-secondary)]"
                }`}
              >
                {crumb.name}
              </button>
            </div>
          ))}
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

        {/* Directory listing */}
        <div className="min-h-[260px] max-h-[360px] overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/40">
          {browser.loading ? (
            <div className="flex items-center justify-center gap-2 py-16 text-body-sm text-[var(--text-secondary)]">
              <Spinner size={16} />
              <span>{t("storagePickerLoading")}</span>
            </div>
          ) : browser.entries.length === 0 ? (
            <div className="flex items-center justify-center py-16 text-body-sm text-[var(--text-tertiary)]">
              {t("storagePickerEmptyDir")}
            </div>
          ) : viewMode === "list" ? (
            <div className="divide-y divide-[var(--border-hairline)]">
              {browser.entries.map((entry, idx) => {
                const rootId = entry.rootId || browser.activeRootId;
                const itemKey = connectionId ? makeItemKey(connectionId, rootId, entry.id) : entry.id;
                const isSelectedFile = mode === "files" && selectedFiles.has(itemKey);
                const oversize = mode === "files" && isFileOversize(entry);
                const disabledRow =
                  mode === "files" && !entry.isDir && (oversize || (!isSelectedFile && atQuotaLimit));

                const folderScope: StorageScope = {
                  rootId,
                  folderId: entry.id,
                  path: entry.path ?? null,
                  label: entry.path || entry.name,
                };
                const isSelectedFolder =
                  mode === "folders" && entry.isDir && selectedScopes.has(scopeKey(folderScope));

                return (
                  <div
                    key={itemKey}
                    data-testid={`storage-entry-${entry.id}`}
                    onClick={(e) => {
                      if (entry.isDir) {
                        browser.openFolder(entry);
                      } else if (mode === "files" && !disabledRow) {
                        toggleFileSelection(entry, idx, e.shiftKey);
                      }
                    }}
                    className={`flex items-center gap-3 px-3 py-2 text-body-sm transition-colors ${
                      disabledRow
                        ? "opacity-50 cursor-not-allowed"
                        : "cursor-pointer hover:bg-[var(--bg-surface-subtle)]"
                    } ${isSelectedFile || isSelectedFolder ? "bg-[var(--accent-soft)]/60" : ""}`}
                  >
                    {mode === "files" && !entry.isDir && (
                      <span
                        className={`w-4 h-4 rounded border flex items-center justify-center shrink-0 ${
                          isSelectedFile
                            ? "bg-[var(--accent-primary)] border-[var(--accent-primary)] text-white"
                            : "border-[var(--border-default)]"
                        }`}
                      >
                        {isSelectedFile && <Check className="w-3 h-3" strokeWidth={2.5} />}
                      </span>
                    )}

                    {entry.isDir ? (
                      <Folder className="w-4 h-4 text-[var(--accent-primary)] shrink-0" strokeWidth={1.75} />
                    ) : capabilities.thumbnails && entry.hasThumbnail && connectionId && api && (api.fetchStorageThumbnailBlobUrl || api.getStorageThumbnailUrl) ? (
                      <AuthenticatedThumbnail
                        api={api}
                        connectionId={connectionId}
                        itemId={entry.id}
                        rootId={rootId}
                        className="w-7 h-7 rounded object-cover shrink-0 border border-[var(--border-hairline)]"
                        fallback={<ImageIcon className="w-4 h-4 text-[var(--text-secondary)] shrink-0" strokeWidth={1.75} />}
                      />
                    ) : entry.mimeType?.startsWith("image/") ? (
                      <ImageIcon className="w-4 h-4 text-[var(--text-secondary)] shrink-0" strokeWidth={1.75} />
                    ) : (
                      <FileText className="w-4 h-4 text-[var(--text-secondary)] shrink-0" strokeWidth={1.75} />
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
                      mode === "folders" ? (
                        <Button
                          size="xs"
                          variant={isSelectedFolder ? "primary" : "secondary"}
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleFolderScope(entry);
                          }}
                          data-testid={`select-folder-${entry.id}`}
                        >
                          {isSelectedFolder ? (
                            <span className="inline-flex items-center gap-1">
                              <FolderCheck className="w-3.5 h-3.5" />
                              {t("storagePickerFolderSelectedBtn")}
                            </span>
                          ) : (
                            t("storagePickerSelectFolderBtn")
                          )}
                        </Button>
                      ) : (
                        <Badge tone="neutral" size="sm">
                          {t("storagePickerFolderBadge")}
                        </Badge>
                      )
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
            <div className="grid grid-cols-2 sm:grid-cols-3 gap-2 p-3">
              {browser.entries.map((entry, idx) => {
                const rootId = entry.rootId || browser.activeRootId;
                const itemKey = connectionId ? makeItemKey(connectionId, rootId, entry.id) : entry.id;
                const isSelectedFile = mode === "files" && selectedFiles.has(itemKey);
                const oversize = mode === "files" && isFileOversize(entry);
                const disabledTile =
                  mode === "files" && !entry.isDir && (oversize || (!isSelectedFile && atQuotaLimit));
                return (
                  <button
                    key={itemKey}
                    type="button"
                    disabled={disabledTile}
                    onClick={(e) => {
                      if (entry.isDir) {
                        browser.openFolder(entry);
                      } else if (mode === "files") {
                        toggleFileSelection(entry, idx, e.shiftKey);
                      }
                    }}
                    className={`flex flex-col items-start gap-1.5 p-2.5 rounded-[var(--radius-sm)] border text-left transition-colors ${
                      disabledTile ? "opacity-50 cursor-not-allowed" : "cursor-pointer"
                    } ${
                      isSelectedFile
                        ? "border-[var(--accent-primary)] bg-[var(--accent-soft)]/60"
                        : "border-[var(--border-hairline)] hover:bg-[var(--bg-surface-subtle)]"
                    }`}
                  >
                    <div className="w-full h-20 rounded bg-[var(--bg-surface)] flex items-center justify-center overflow-hidden">
                      {entry.isDir ? (
                        <Folder className="w-8 h-8 text-[var(--accent-primary)]" strokeWidth={1.5} />
                      ) : capabilities.thumbnails && entry.hasThumbnail && connectionId && api && (api.fetchStorageThumbnailBlobUrl || api.getStorageThumbnailUrl) ? (
                        <AuthenticatedThumbnail
                          api={api}
                          connectionId={connectionId}
                          itemId={entry.id}
                          rootId={rootId}
                          className="w-full h-full object-cover"
                          fallback={<FileText className="w-7 h-7 text-[var(--text-tertiary)]" strokeWidth={1.5} />}
                        />
                      ) : (
                        <FileText className="w-7 h-7 text-[var(--text-tertiary)]" strokeWidth={1.5} />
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
                  </button>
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
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] text-caption text-[var(--text-primary)]"
                >
                  <span className="truncate max-w-[160px]">{sel.entry.name}</span>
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
              <span>{tv("storagePickerSelectedFoldersCount", { count: selectedScopeList.length })}</span>
              <button
                type="button"
                onClick={() => setSelectedScopes(new Map())}
                className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                {t("storagePickerClearSelection")}
              </button>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {selectedScopeList.map((sc) => {
                const k = scopeKey(sc);
                return (
                  <span
                    key={k}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] text-caption text-[var(--text-primary)]"
                  >
                    <Folder className="w-3 h-3 text-[var(--accent-primary)]" />
                    <span className="truncate max-w-[200px]">
                      {sc.rootId !== "root" ? `${sc.rootId}:` : ""}
                      {sc.label || sc.path || sc.folderId || "/"}
                    </span>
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
