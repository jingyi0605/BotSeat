import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type DragEvent,
  type ReactNode,
} from "react";
import {
  Download,
  FileArchive,
  FileAudio,
  FileCode,
  FileImage,
  FileSpreadsheet,
  FileText,
  FileVideo,
  FolderX,
  Trash2,
  Upload,
} from "lucide-react";
import { Badge, Button, IconButton, Modal, SearchInput, Spinner } from "../../components/ui";
import { classifyAttachmentKind } from "../../lib/attachments";
import type { Locale } from "../../lib/theme";
import type { PreviewDocumentTarget } from "../../lib/types";
import type { EnterpriseClient } from "./client";
import { ErrorBar, errorText, formatTime, type EntT } from "./shared";
import type {
  ProjectKnowledgeItemView,
  ProjectKnowledgeStorageView,
  ProjectSummaryView,
} from "./types";

const PAGE_LIMIT = 30;
const SEARCH_DEBOUNCE_MS = 300;

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb < 10 ? kb.toFixed(1) : Math.round(kb)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb < 10 ? mb.toFixed(1) : Math.round(mb)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(1)} GB`;
}

function knowledgeIconKind(item: ProjectKnowledgeItemView): {
  dataKind: string;
  icon: ReactNode;
} {
  const mime = item.mimeType.toLowerCase();
  const ext = item.fileName.toLowerCase();
  if (mime.startsWith("image/")) {
    return { dataKind: "image", icon: <FileImage strokeWidth={1.7} /> };
  }
  if (mime === "application/pdf" || ext.endsWith(".pdf")) {
    return { dataKind: "pdf", icon: <FileText strokeWidth={1.7} /> };
  }
  if (
    mime.includes("spreadsheet") ||
    mime.includes("excel") ||
    mime === "text/csv" ||
    /\.(csv|xlsx?|ods)$/.test(ext)
  ) {
    return { dataKind: "spreadsheet", icon: <FileSpreadsheet strokeWidth={1.7} /> };
  }
  if (mime.startsWith("audio/")) {
    return { dataKind: "audio", icon: <FileAudio strokeWidth={1.7} /> };
  }
  if (mime.startsWith("video/")) {
    return { dataKind: "video", icon: <FileVideo strokeWidth={1.7} /> };
  }
  if (
    mime.includes("zip") ||
    mime.includes("tar") ||
    mime.includes("gzip") ||
    /\.(zip|tar|gz|7z|rar)$/.test(ext)
  ) {
    return { dataKind: "archive", icon: <FileArchive strokeWidth={1.7} /> };
  }
  if (
    mime.includes("json") ||
    mime.includes("javascript") ||
    mime.includes("typescript") ||
    /\.(ts|tsx|js|jsx|py|rs|go|sql|json|yaml|yml|toml|sh|html?|css)$/.test(ext)
  ) {
    return { dataKind: "code", icon: <FileCode strokeWidth={1.7} /> };
  }
  return { dataKind: "doc", icon: <FileText strokeWidth={1.7} /> };
}

function triggerBlobDownload(bytes: Uint8Array, fileName: string, mimeType: string) {
  if (typeof document === "undefined" || typeof URL.createObjectURL !== "function") return;
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: mimeType || "application/octet-stream" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = fileName;
  document.body.appendChild(a);
  a.click();
  a.remove();
  if (typeof URL.revokeObjectURL === "function") {
    window.setTimeout(() => URL.revokeObjectURL(url), 1_000);
  }
}

export interface ProjectKnowledgePanelProps {
  project: ProjectSummaryView;
  client: EnterpriseClient;
  locale: Locale;
  t: EntT;
  paused: boolean;
  refreshSeq: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
}

/**
 * Project knowledge-base tab inside `ProjectInspector`, mirroring `LibraryView`'s compact list
 * styling with keyword filtering, pagination, drag-and-drop upload with progress, preview/download,
 * and permission-gated deletion.
 */
export function ProjectKnowledgePanel({
  project,
  client,
  locale,
  t,
  paused,
  refreshSeq,
  onPreviewDocument,
}: ProjectKnowledgePanelProps) {
  const [items, setItems] = useState<ProjectKnowledgeItemView[]>([]);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [storage, setStorage] = useState<ProjectKnowledgeStorageView | null>(null);
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const [uploading, setUploading] = useState<{ name: string; percent: number } | null>(null);
  const [uploadError, setUploadError] = useState<string | null>(null);
  const [dragActive, setDragActive] = useState(false);

  const [openingId, setOpeningId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<unknown>(null);
  const [deleteTarget, setDeleteTarget] = useState<ProjectKnowledgeItemView | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [localTick, setLocalTick] = useState(0);

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);
  const loadGenRef = useRef(0);

  const archived = project.status === "ARCHIVED";
  const storageConfigured = storage?.configured ?? false;
  const canUpload = storageConfigured && !archived && !paused;

  const loadFirstPage = useCallback(
    async (searchQuery: string) => {
      const gen = ++loadGenRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = await client.listProjectKnowledge(project.projectId, {
          query: searchQuery.trim() || undefined,
          limit: PAGE_LIMIT,
        });
        if (loadGenRef.current !== gen) return;
        setItems(res.items);
        setNextCursor(res.nextCursor);
        setStorage(res.storage);
      } catch (err) {
        if (loadGenRef.current !== gen) return;
        setError(err);
      } finally {
        if (loadGenRef.current === gen) setLoading(false);
      }
    },
    [client, project.projectId],
  );

  useEffect(() => {
    if (query === debouncedQuery) return;
    const timer = window.setTimeout(() => {
      setDebouncedQuery(query);
    }, SEARCH_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [query, debouncedQuery]);

  useEffect(() => {
    void loadFirstPage(debouncedQuery);
  }, [loadFirstPage, debouncedQuery, refreshSeq, localTick]);

  const handleLoadMore = async () => {
    if (!nextCursor || loadingMore) return;
    setLoadingMore(true);
    setError(null);
    try {
      const res = await client.listProjectKnowledge(project.projectId, {
        query: debouncedQuery.trim() || undefined,
        cursor: nextCursor,
        limit: PAGE_LIMIT,
      });
      setItems((prev) => {
        const seen = new Set(prev.map((it) => it.itemId));
        const extra = res.items.filter((it) => !seen.has(it.itemId));
        return [...prev, ...extra];
      });
      setNextCursor(res.nextCursor);
      setStorage(res.storage);
    } catch (err) {
      setError(err);
    } finally {
      setLoadingMore(false);
    }
  };

  const uploadFiles = async (files: FileList | File[]) => {
    if (!canUpload) return;
    const list = Array.from(files);
    if (list.length === 0) return;
    setUploadError(null);
    for (const file of list) {
      setUploading({ name: file.name, percent: 0 });
      try {
        const created = await client.uploadProjectKnowledge(
          project.projectId,
          file,
          (percent) => setUploading({ name: file.name, percent }),
        );
        setItems((prev) => [created, ...prev.filter((it) => it.itemId !== created.itemId)]);
      } catch (err) {
        setUploadError(errorText(err, t));
        break;
      } finally {
        setUploading(null);
      }
    }
    setLocalTick((n) => n + 1);
  };

  const handleFileInputChange = (e: ChangeEvent<HTMLInputElement>) => {
    const files = e.target.files;
    if (files && files.length > 0) {
      void uploadFiles(files);
    }
    e.target.value = "";
  };

  const handleDragEnter = (e: DragEvent<HTMLDivElement>) => {
    if (!canUpload) return;
    e.preventDefault();
    dragDepthRef.current += 1;
    setDragActive(true);
  };

  const handleDragOver = (e: DragEvent<HTMLDivElement>) => {
    if (!canUpload) return;
    e.preventDefault();
  };

  const handleDragLeave = (e: DragEvent<HTMLDivElement>) => {
    if (!canUpload) return;
    e.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) setDragActive(false);
  };

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    if (!canUpload) return;
    e.preventDefault();
    dragDepthRef.current = 0;
    setDragActive(false);
    if (e.dataTransfer?.files?.length) {
      void uploadFiles(e.dataTransfer.files);
    }
  };

  const handleOpenItem = async (item: ProjectKnowledgeItemView, forceDownload = false) => {
    if (openingId) return;
    setOpeningId(item.itemId);
    setActionError(null);
    try {
      const content = await client.fetchProjectKnowledgeContent(
        project.projectId,
        item.itemId,
        "binary",
      );
      const bytes = content.bytes;
      if (!bytes) throw new Error(t("projectKnowledgeDownloadFailed"));
      const resolvedMime = item.mimeType || content.contentType || "application/octet-stream";
      const kind = classifyAttachmentKind(item.fileName, resolvedMime);
      if (!forceDownload && onPreviewDocument && kind !== "other") {
        onPreviewDocument({
          id: item.itemId,
          name: item.fileName,
          mimeType: resolvedMime,
          sizeLabel: formatBytes(item.sizeBytes),
          sourceLabel: item.uploadedBy?.displayName,
          bytes,
        });
      } else {
        triggerBlobDownload(bytes, item.fileName, resolvedMime);
      }
    } catch (err) {
      setActionError(err);
    } finally {
      setOpeningId(null);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    setActionError(null);
    try {
      await client.deleteProjectKnowledge(project.projectId, deleteTarget.itemId);
      setItems((prev) => prev.filter((it) => it.itemId !== deleteTarget.itemId));
      setDeleteTarget(null);
    } catch (err) {
      setActionError(err);
    } finally {
      setDeleting(false);
    }
  };

  if (loading && storage === null && items.length === 0) {
    return (
      <div className="flex justify-center py-8 text-[var(--text-tertiary)]">
        <Spinner size={16} />
      </div>
    );
  }

  if (storage !== null && !storage.configured && !error) {
    return (
      <div
        data-testid="project-knowledge-unconfigured"
        className="flex flex-col items-center gap-2 py-8 px-3 text-center"
      >
        <span className="grid size-10 place-items-center rounded-full bg-[var(--bg-surface-subtle)] text-[var(--text-tertiary)]">
          <FolderX size={18} strokeWidth={1.7} />
        </span>
        <p className="text-caption leading-relaxed text-[var(--text-secondary)]">
          {t("projectKnowledgeStorageNotConfigured")}
        </p>
      </div>
    );
  }

  return (
    <div
      data-testid="project-knowledge-panel"
      onDragEnter={handleDragEnter}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      className={`relative flex flex-col gap-2.5 pt-4 pb-5 rounded-[var(--radius-md)] transition-colors ${
        dragActive
          ? "ring-2 ring-dashed ring-[var(--accent)] bg-[var(--accent-soft)]/30"
          : ""
      }`}
    >
      {dragActive && canUpload ? (
        <div
          data-testid="project-knowledge-drop-overlay"
          className="pointer-events-none rounded-[var(--radius-md)] border border-dashed border-[var(--accent)] bg-[var(--bg-canvas-elevated)]/90 px-3 py-4 text-center text-caption font-medium text-[var(--accent-text)]"
        >
          {t("projectKnowledgeDropHint")}
        </div>
      ) : null}

      <div className="flex items-center gap-1.5">
        <div className="min-w-0 flex-1">
          <SearchInput
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onClear={() => setQuery("")}
            placeholder={t("projectKnowledgeSearchPlaceholder")}
            aria-label={t("projectKnowledgeSearchPlaceholder")}
            data-testid="project-knowledge-search"
          />
        </div>
        {canUpload ? (
          <>
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="hidden"
              data-testid="project-knowledge-file-input"
              onChange={handleFileInputChange}
            />
            <Button
              size="xs"
              variant="secondary"
              disabled={uploading !== null}
              leftIcon={<Upload size={13} strokeWidth={1.8} />}
              data-testid="project-knowledge-upload-btn"
              onClick={() => fileInputRef.current?.click()}
            >
              {t("projectKnowledgeUpload")}
            </Button>
          </>
        ) : null}
      </div>

      {uploading ? (
        <div
          data-testid="project-knowledge-upload-progress"
          className="space-y-1 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2.5 py-2"
        >
          <div className="flex items-center justify-between gap-2 text-caption text-[var(--text-primary)]">
            <span className="truncate">
              {t("projectKnowledgeUploading", {
                name: uploading.name,
                percent: uploading.percent,
              })}
            </span>
          </div>
          <div className="h-1 w-full overflow-hidden rounded-full bg-[var(--border-hairline)]">
            <div
              className="h-full rounded-full bg-[var(--accent)] transition-all duration-150"
              style={{ width: `${Math.max(4, Math.min(100, uploading.percent))}%` }}
            />
          </div>
        </div>
      ) : null}

      {uploadError ? (
        <div
          role="alert"
          data-testid="project-knowledge-upload-error"
          className="flex items-center justify-between gap-2 rounded-[var(--radius-md)] border border-[var(--status-danger-dot)] bg-[var(--status-danger-bg)] px-2.5 py-1.5 text-caption text-[var(--status-danger-fg)]"
        >
          <span className="min-w-0 flex-1">{uploadError}</span>
          <button
            type="button"
            className="shrink-0 underline cursor-pointer"
            onClick={() => setUploadError(null)}
          >
            {t("close")}
          </button>
        </div>
      ) : null}

      <ErrorBar error={error} t={t} onRetry={() => setLocalTick((n) => n + 1)} />
      <ErrorBar error={actionError} t={t} />

      {loading && items.length === 0 ? (
        <div className="flex justify-center py-6 text-[var(--text-tertiary)]">
          <Spinner size={14} />
        </div>
      ) : items.length === 0 ? (
        <p className="py-6 text-center text-caption text-[var(--text-tertiary)]">
          {error
            ? t("projectKnowledgeLoadFailed")
            : query.trim()
              ? t("projectKnowledgeSearchEmpty")
              : t("projectKnowledgeEmpty")}
        </p>
      ) : (
        <ul className="bs-lib-list" data-testid="project-knowledge-list">
          {items.map((item) => {
            const { dataKind, icon } = knowledgeIconKind(item);
            const metaLine = [
              formatBytes(item.sizeBytes),
              item.uploadedBy?.displayName ?? null,
              item.createdAt ? formatTime(item.createdAt, locale) : null,
            ]
              .filter(Boolean)
              .join(" · ");
            const busy = openingId === item.itemId;

            return (
              <li
                key={item.itemId}
                className="bs-lib-row"
                data-testid={`project-knowledge-row-${item.itemId}`}
                title={[item.fileName, metaLine].filter(Boolean).join(" · ")}
              >
                <button
                  type="button"
                  className="bs-lib-row-main"
                  disabled={busy}
                  onClick={() => void handleOpenItem(item, false)}
                >
                  <span className="bs-lib-row-icon" data-kind={dataKind} aria-hidden="true">
                    {busy ? <Spinner size={13} /> : icon}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1.5">
                      <span className="bs-lib-row-name">{item.fileName}</span>
                      {item.sourceKind === "DELIVERY" ? (
                        <Badge tone="accent" size="sm">
                          {t("projectKnowledgeSourceDelivery")}
                        </Badge>
                      ) : null}
                    </span>
                    <span className="block truncate text-[11px] text-[var(--text-tertiary)]">
                      {metaLine}
                    </span>
                  </span>
                </button>

                <span className="bs-lib-row-actions">
                  <IconButton
                    label={t("download")}
                    size="sm"
                    disabled={busy}
                    data-testid={`project-knowledge-download-${item.itemId}`}
                    onClick={() => void handleOpenItem(item, true)}
                  >
                    <Download strokeWidth={1.75} />
                  </IconButton>
                  {item.canDelete && !archived && !paused ? (
                    <IconButton
                      label={t("delete")}
                      size="sm"
                      disabled={busy}
                      data-testid={`project-knowledge-delete-${item.itemId}`}
                      onClick={() => setDeleteTarget(item)}
                    >
                      <Trash2 strokeWidth={1.75} />
                    </IconButton>
                  ) : null}
                </span>
              </li>
            );
          })}
        </ul>
      )}

      {nextCursor ? (
        <div className="flex justify-center pt-1">
          <Button
            size="xs"
            variant="ghost"
            pill
            loading={loadingMore}
            disabled={loadingMore}
            data-testid="project-knowledge-load-more-btn"
            onClick={() => void handleLoadMore()}
          >
            {loadingMore ? t("projectKnowledgeLoadingMore") : t("projectKnowledgeLoadMore")}
          </Button>
        </div>
      ) : null}

      <Modal
        open={Boolean(deleteTarget)}
        onOpenChange={(open) => {
          if (!deleting && !open) setDeleteTarget(null);
        }}
        title={t("projectKnowledgeDeleteTitle")}
        description={
          deleteTarget
            ? t("projectKnowledgeDeleteDesc", { name: deleteTarget.fileName })
            : undefined
        }
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={deleting}
              onClick={() => setDeleteTarget(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={deleting}
              data-testid="project-knowledge-confirm-delete-btn"
              onClick={() => void handleConfirmDelete()}
            >
              {t("delete")}
            </Button>
          </div>
        }
      />
    </div>
  );
}
