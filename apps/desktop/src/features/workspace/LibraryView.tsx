import { useEffect, useState } from "react";
import {
  Download,
  Eye,
  FileSpreadsheet,
  FileText,
  FolderOpen,
  Pin,
  RotateCcw,
  Send,
  Trash2,
} from "lucide-react";
import {
  Badge,
  Button,
  Card,
  IconButton,
  Input,
  Modal,
  SearchInput,
  SegmentedControl,
  Spinner,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { classifyAttachmentKind } from "../../lib/attachments";
import type { Locale } from "../../lib/theme";
import type { BotSummary, LibraryItem, PreviewDocumentTarget } from "../../lib/types";

export interface LibraryViewProps {
  api: WorkspaceApi | null;
  bots?: BotSummary[];
  locale?: Locale;
  enterprisePaused: boolean;
  refreshSeq?: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  /** Only show files that belong to this bot (right-inspector use). */
  botId?: string;
  /** Inline layout for narrow side panels: no page chrome, no outer scroller. */
  compact?: boolean;
}

function formatPurgeCountdownLabel(
  purgeAt: string | null | undefined,
  t: (key: AppMessageKey) => string,
): string | null {
  if (!purgeAt) return null;
  const ts = Date.parse(purgeAt);
  if (!Number.isFinite(ts)) return null;
  const diffMs = ts - Date.now();
  if (diffMs <= 0) return t("libraryTrashAutoDeleteSoon");
  const days = Math.max(1, Math.ceil(diffMs / (24 * 60 * 60 * 1000)));
  return `${t("libraryTrashAutoDeleteDaysPrefix")}${days}${t("libraryTrashAutoDeleteDaysSuffix")}`;
}

function inferDownloadMimeType(item: LibraryItem): string {
  switch (item.kind) {
    case "pdf":
      return "application/pdf";
    case "spreadsheet":
      return "text/csv";
    case "doc":
      return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    case "image":
      return "image/png";
    default:
      return "application/octet-stream";
  }
}

export function LibraryView({
  api,
  bots = [],
  locale = "zh-CN",
  enterprisePaused,
  refreshSeq = 0,
  onPreviewDocument,
  botId,
  compact = false,
}: LibraryViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [items, setItems] = useState<LibraryItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [tab, setTab] = useState<"active" | "pinned" | "archived" | "trash">("active");
  const [query, setQuery] = useState("");
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const [forwardTarget, setForwardTarget] = useState<LibraryItem | null>(null);
  const [selectedBotId, setSelectedBotId] = useState<string>("");
  const [forwardNote, setForwardNote] = useState("");
  const [forwarding, setForwarding] = useState(false);
  const [forwardError, setForwardError] = useState<string | null>(null);
  const [actionNotice, setActionNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const forwardableBots = bots.filter((b) => b.status !== "archived");

  useEffect(() => {
    if (!forwardTarget) return;
    if (!forwardableBots.some((b) => b.id === selectedBotId)) {
      setSelectedBotId(forwardableBots[0]?.id ?? "");
    }
  }, [forwardTarget, forwardableBots, selectedBotId]);

  useEffect(() => {
    if (!api) return;
    let cancelled = false;
    setLoading(true);
    void api
      .listLibrary()
      .then((list) => {
        if (!cancelled) setItems(botId ? list.filter((it) => it.botId === botId) : list);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, refreshSeq, botId]);

  const updateItem = async (id: string, patch: { pinned?: boolean; trashed?: boolean }) => {
    if (!api) return;
    const updated = await api.updateLibraryItem(id, patch);
    setItems((prev) => prev.map((it) => (it.id === updated.id ? updated : it)));
  };

  const handleDownloadLocal = async (item: LibraryItem) => {
    if (!api || downloadingId) return;
    setDownloadingId(item.id);
    setActionNotice(null);
    setActionError(null);
    try {
      let targetItem = item;
      if (!targetItem.assetSha256 && api.materializeLibraryItem) {
        try {
          targetItem = await api.materializeLibraryItem(item.id);
          setItems((prev) => prev.map((it) => (it.id === targetItem.id ? targetItem : it)));
        } catch {
          // Non-outcome_output entries or demo fixtures fall back directly to downloadAsset
        }
      }
      const bytes = await api.downloadAsset(targetItem.assetSha256 ?? targetItem.id);
      if (typeof document !== "undefined" && typeof URL.createObjectURL === "function") {
        const blobBytes = new Uint8Array(bytes.byteLength);
        blobBytes.set(bytes);
        const blob = new Blob([blobBytes], {
          type: targetItem.mimeType || inferDownloadMimeType(targetItem),
        });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = targetItem.name;
        document.body.appendChild(a);
        a.click();
        a.remove();
        if (typeof URL.revokeObjectURL === "function") {
          window.setTimeout(() => URL.revokeObjectURL(url), 1_000);
        }
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : t("error"));
    } finally {
      setDownloadingId(null);
    }
  };

  const openForwardModal = (item: LibraryItem) => {
    setForwardTarget(item);
    setSelectedBotId(forwardableBots[0]?.id ?? "");
    setForwardNote("");
    setForwardError(null);
  };

  const handleForwardSubmit = async () => {
    if (!api?.forwardLibraryItem || !forwardTarget || !selectedBotId || forwarding) return;
    setForwarding(true);
    setForwardError(null);
    try {
      const res = await api.forwardLibraryItem(
        forwardTarget.id,
        selectedBotId,
        forwardNote.trim() || undefined,
      );
      setItems((prev) => [res.entry, ...prev.filter((it) => it.id !== res.entry.id)]);
      const botName = forwardableBots.find((b) => b.id === selectedBotId)?.name ?? selectedBotId;
      setActionNotice(
        `${t("libraryForwardSuccessPrefix")}${botName}${t("libraryForwardSuccessSuffix")}`,
      );
      setActionError(null);
      setForwardTarget(null);
    } catch (err) {
      setForwardError(err instanceof Error ? err.message : t("error"));
    } finally {
      setForwarding(false);
    }
  };

  const isArchived = (item: LibraryItem) => Boolean(item.archived) && !item.trashed;

  const filtered = items.filter((item) => {
    if (tab === "trash") {
      if (!item.trashed) return false;
    } else if (tab === "archived") {
      if (!isArchived(item)) return false;
    } else if (tab === "pinned") {
      if (item.trashed || isArchived(item) || !item.pinned) return false;
    } else {
      if (item.trashed || isArchived(item)) return false;
    }
    if (!query.trim()) return true;
    const q = query.trim().toLowerCase();
    return item.name.toLowerCase().includes(q) || item.sourceLabel.toLowerCase().includes(q);
  });

  // The side panel is a plain file list: no filters, pinned files first.
  const rows = compact
    ? [...filtered].sort((a, b) => Number(b.pinned) - Number(a.pinned))
    : filtered;

  if (loading && items.length === 0) {
    return (
      <div
        className={`flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)] ${compact ? "py-8" : "flex-1"}`}
      >
        <Spinner size={16} />
        <span>{t("libraryLoading")}</span>
      </div>
    );
  }

  return (
    <div className={compact ? undefined : "flex-1 min-h-0 overflow-y-auto p-5"}>
      <div className={compact ? "space-y-3" : "max-w-[920px] mx-auto space-y-4"}>
        {!compact && (
        <div className="flex flex-wrap items-center justify-between gap-3">
          {!compact && (
            <div className="flex items-center gap-2">
              <FolderOpen className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
              <h2 className="text-h1 text-[var(--text-primary)]">{t("libraryTitle")}</h2>
            </div>
          )}
          <div className={compact ? "w-full overflow-x-auto" : undefined}>
          <SegmentedControl<"active" | "pinned" | "archived" | "trash">
            ariaLabel="Library filter"
            size="xs"
            value={tab}
            onChange={setTab}
            options={[
              {
                value: "active",
                label: compact ? t("libraryAllTab") : `${t("libraryAllTab")} (${items.filter((i) => !i.trashed && !isArchived(i)).length})`,
              },
              {
                value: "pinned",
                label: compact ? t("libraryPinnedTab") : `${t("libraryPinnedTab")} (${items.filter((i) => !i.trashed && !isArchived(i) && i.pinned).length})`,
              },
              {
                value: "archived",
                label: compact ? t("libraryArchivedTab") : `${t("libraryArchivedTab")} (${items.filter((i) => isArchived(i)).length})`,
              },
              {
                value: "trash",
                label: compact ? t("libraryTrashTab") : `${t("libraryTrashTab")} (${items.filter((i) => i.trashed).length})`,
              },
            ]}
          />
          </div>
        </div>
        )}

        {!compact && (
        <SearchInput
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("librarySearchPlaceholder")}
          shortcutHint=""
        />
        )}

        {actionNotice && (
          <div
            role="status"
            className="px-3 py-2 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-caption text-[var(--text-primary)]"
          >
            {actionNotice}
          </div>
        )}

        {actionError && (
          <div
            role="alert"
            className="px-3 py-2 rounded-[var(--radius-md)] border border-[var(--status-danger-border)] bg-[var(--status-danger-bg)] text-caption text-[var(--status-danger-fg)]"
          >
            {actionError}
          </div>
        )}

        {rows.length === 0 ? (
          compact ? (
            <p className="py-6 text-center text-caption text-[var(--text-tertiary)]">
              {t("libraryEmpty")}
            </p>
          ) : (
            <Card className="p-8 text-center text-body-sm text-[var(--text-secondary)]">
              {t("libraryEmpty")}
            </Card>
          )
        ) : (
          <ul className={compact ? "bs-lib-list" : "space-y-2"}>
            {rows.map((item) => {
              const archived = isArchived(item);
              const purgeLabel = archived
                ? formatPurgeCountdownLabel(item.archivePurgeAt, t)
                : item.trashed
                  ? formatPurgeCountdownLabel(item.trashPurgeAt, t)
                  : null;
              const toPreviewTarget = (row: LibraryItem): PreviewDocumentTarget => ({
                id: row.id,
                libraryItemId: row.id,
                assetSha256: row.assetSha256 ?? undefined,
                name: row.name,
                mimeType: row.mimeType || inferDownloadMimeType(row),
                sizeLabel: row.sizeLabel,
                sourceLabel: row.sourceLabel,
              });
              const previewItem = () => {
                const target = toPreviewTarget(item);
                const gallery =
                  classifyAttachmentKind(target.name, target.mimeType) === "image"
                    ? rows.flatMap((row) => {
                        if (isArchived(row)) return [];
                        const rowTarget = toPreviewTarget(row);
                        return classifyAttachmentKind(rowTarget.name, rowTarget.mimeType) === "image"
                          ? [rowTarget]
                          : [];
                      })
                    : undefined;
                onPreviewDocument?.({
                  ...target,
                  gallery: gallery && gallery.length > 1 ? gallery : undefined,
                });
              };
              if (compact) {
                const canPreview = Boolean(onPreviewDocument) && !archived;
                const tip = [item.sourceLabel, item.sizeLabel, item.updatedAt]
                  .filter(Boolean)
                  .join(" · ");
                return (
                  <li key={item.id} className="bs-lib-row" title={tip}>
                    <button
                      type="button"
                      className="bs-lib-row-main"
                      disabled={!canPreview}
                      onClick={previewItem}
                    >
                      <span className="bs-lib-row-icon" data-kind={item.kind} aria-hidden="true">
                        {item.kind === "spreadsheet" ? (
                          <FileSpreadsheet strokeWidth={1.7} />
                        ) : (
                          <FileText strokeWidth={1.7} />
                        )}
                      </span>
                      <span className="bs-lib-row-name">{item.name}</span>
                      {item.pinned && !item.trashed && !archived && (
                        <Pin className="bs-lib-row-pin" strokeWidth={2} aria-label={t("libraryPinnedBadge")} />
                      )}
                    </button>
                    <span className="bs-lib-row-actions">
                      {archived ? (
                        <>
                          <IconButton
                            label={t("libraryDownloadLocalBtn")}
                            size="sm"
                            onClick={() => void handleDownloadLocal(item)}
                          >
                            <Download strokeWidth={1.75} />
                          </IconButton>
                          <IconButton
                            label={t("libraryForwardBtn")}
                            size="sm"
                            disabled={
                              enterprisePaused ||
                              forwardableBots.length === 0 ||
                              !api?.forwardLibraryItem
                            }
                            onClick={() => openForwardModal(item)}
                          >
                            <Send strokeWidth={1.75} />
                          </IconButton>
                        </>
                      ) : item.trashed ? (
                        <IconButton
                          label={t("libraryRestoreBtn")}
                          size="sm"
                          disabled={enterprisePaused}
                          onClick={() => void updateItem(item.id, { trashed: false })}
                        >
                          <RotateCcw strokeWidth={1.75} />
                        </IconButton>
                      ) : (
                        <>
                          <IconButton
                            label={item.pinned ? t("libraryUnpinBtn") : t("libraryPinBtn")}
                            size="sm"
                            disabled={enterprisePaused}
                            onClick={() => void updateItem(item.id, { pinned: !item.pinned })}
                          >
                            <Pin strokeWidth={1.75} />
                          </IconButton>
                          <IconButton
                            label={t("libraryTrashBtn")}
                            size="sm"
                            disabled={enterprisePaused}
                            onClick={() => void updateItem(item.id, { trashed: true, pinned: false })}
                          >
                            <Trash2 strokeWidth={1.75} />
                          </IconButton>
                        </>
                      )}
                    </span>
                  </li>
                );
              }
              return (
                <Card
                  key={item.id}
                  className="p-3.5 flex flex-wrap items-center justify-between gap-3"
                >
                  <div className="flex items-center gap-3 min-w-0">
                    <span
                      className="bs-card-icon"
                      data-tone={item.kind === "spreadsheet" ? "success" : "info"}
                    >
                      {item.kind === "spreadsheet" ? (
                        <FileSpreadsheet strokeWidth={1.75} />
                      ) : (
                        <FileText strokeWidth={1.75} />
                      )}
                    </span>
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                          {item.name}
                        </span>
                        {item.pinned && !item.trashed && !archived && (
                          <Badge tone="accent" size="sm">
                            {t("libraryPinnedBadge")}
                          </Badge>
                        )}
                        {archived && (
                          <Badge tone="neutral" size="sm">
                            {t("libraryArchivedBadge")}
                          </Badge>
                        )}
                        {purgeLabel && (
                          <Badge tone="warning" size="sm">
                            {purgeLabel}
                          </Badge>
                        )}
                      </div>
                      <div className="text-micro text-[var(--text-tertiary)] tabular-nums">
                        {item.sourceLabel} · {item.sizeLabel} · {item.updatedAt}
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center gap-1.5">
                    {archived ? (
                      <>
                        <Button
                          variant="secondary"
                          size="xs"
                          loading={downloadingId === item.id}
                          leftIcon={<Download strokeWidth={1.75} />}
                          onClick={() => void handleDownloadLocal(item)}
                        >
                          {t("libraryDownloadLocalBtn")}
                        </Button>
                        <Button
                          variant="primary"
                          size="xs"
                          disabled={
                            enterprisePaused ||
                            forwardableBots.length === 0 ||
                            !api?.forwardLibraryItem
                          }
                          leftIcon={<Send strokeWidth={1.75} />}
                          onClick={() => openForwardModal(item)}
                        >
                          {t("libraryForwardBtn")}
                        </Button>
                      </>
                    ) : (
                      <>
                        {onPreviewDocument && (
                          <Button
                            variant="secondary"
                            size="xs"
                            leftIcon={<Eye strokeWidth={1.75} />}
                            onClick={previewItem}
                          >
                            {t("previewOpenBtn")}
                          </Button>
                        )}
                        {!item.trashed ? (
                          <>
                            <Button
                              variant="secondary"
                              size="xs"
                              disabled={enterprisePaused}
                              leftIcon={<Pin strokeWidth={1.75} />}
                              onClick={() => void updateItem(item.id, { pinned: !item.pinned })}
                            >
                              {item.pinned ? t("libraryUnpinBtn") : t("libraryPinBtn")}
                            </Button>
                            <Button
                              variant="ghost"
                              size="xs"
                              disabled={enterprisePaused}
                              leftIcon={<Trash2 strokeWidth={1.75} />}
                              onClick={() =>
                                void updateItem(item.id, { trashed: true, pinned: false })
                              }
                            >
                              {t("libraryTrashBtn")}
                            </Button>
                          </>
                        ) : (
                          <Button
                            variant="primary"
                            size="xs"
                            disabled={enterprisePaused}
                            leftIcon={<RotateCcw strokeWidth={1.75} />}
                            onClick={() => void updateItem(item.id, { trashed: false })}
                          >
                            {t("libraryRestoreBtn")}
                          </Button>
                        )}
                      </>
                    )}
                  </div>
                </Card>
              );
            })}
          </ul>
        )}
      </div>

      {/* Forward Archived File to Another Bot Modal */}
      <Modal
        open={Boolean(forwardTarget)}
        onOpenChange={(open) => {
          if (!open && !forwarding) {
            setForwardTarget(null);
            setForwardError(null);
          }
        }}
        size="sm"
        title={t("libraryForwardModalTitle")}
        description={t("libraryForwardModalDesc")}
        closeLabel={t("close")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={forwarding}
              onClick={() => {
                setForwardTarget(null);
                setForwardError(null);
              }}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={forwarding}
              disabled={!selectedBotId || forwarding || enterprisePaused}
              onClick={() => void handleForwardSubmit()}
            >
              {t("libraryForwardSubmitBtn")}
            </Button>
          </>
        }
      >
        <div className="space-y-3">
          {forwardTarget && (
            <div className="text-caption font-medium text-[var(--text-primary)] truncate">
              {forwardTarget.name}
            </div>
          )}

          {forwardableBots.length === 0 ? (
            <p className="text-caption text-[var(--text-tertiary)]">{t("libraryForwardNoBots")}</p>
          ) : (
            <label className="block space-y-1">
              <span className="text-caption font-medium text-[var(--text-secondary)]">
                {t("libraryForwardTargetLabel")}
              </span>
              <select
                aria-label={t("libraryForwardTargetLabel")}
                value={selectedBotId}
                onChange={(e) => setSelectedBotId(e.target.value)}
                className="w-full h-9 px-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-body-sm text-[var(--text-primary)] outline-none"
              >
                {forwardableBots.map((bot) => (
                  <option key={bot.id} value={bot.id}>
                    {bot.name}
                  </option>
                ))}
              </select>
            </label>
          )}

          <Input
            label={t("libraryForwardNoteLabel")}
            value={forwardNote}
            onChange={(e) => setForwardNote(e.target.value)}
            placeholder={t("libraryForwardNotePlaceholder")}
          />

          {forwardError && (
            <p className="text-caption text-[var(--status-danger-fg)]" role="alert">
              {forwardError}
            </p>
          )}
        </div>
      </Modal>
    </div>
  );
}
