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
  Input,
  Modal,
  SearchInput,
  SegmentedControl,
  Spinner,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, LibraryItem, PreviewDocumentTarget } from "../../lib/types";

export interface LibraryViewProps {
  api: WorkspaceApi | null;
  bots?: BotSummary[];
  locale?: Locale;
  enterprisePaused: boolean;
  refreshSeq?: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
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
        if (!cancelled) setItems(list);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, refreshSeq]);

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

  if (loading && items.length === 0) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{t("libraryLoading")}</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[920px] mx-auto space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <FolderOpen className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
            <h2 className="text-h1 text-[var(--text-primary)]">{t("libraryTitle")}</h2>
          </div>
          <SegmentedControl<"active" | "pinned" | "archived" | "trash">
            ariaLabel="Library filter"
            size="xs"
            value={tab}
            onChange={setTab}
            options={[
              {
                value: "active",
                label: `${t("libraryAllTab")} (${items.filter((i) => !i.trashed && !isArchived(i)).length})`,
              },
              {
                value: "pinned",
                label: `${t("libraryPinnedTab")} (${items.filter((i) => !i.trashed && !isArchived(i) && i.pinned).length})`,
              },
              {
                value: "archived",
                label: `${t("libraryArchivedTab")} (${items.filter((i) => isArchived(i)).length})`,
              },
              {
                value: "trash",
                label: `${t("libraryTrashTab")} (${items.filter((i) => i.trashed).length})`,
              },
            ]}
          />
        </div>

        <SearchInput
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("librarySearchPlaceholder")}
          shortcutHint=""
        />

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

        {filtered.length === 0 ? (
          <Card className="p-8 text-center text-body-sm text-[var(--text-secondary)]">
            {t("libraryEmpty")}
          </Card>
        ) : (
          <div className="space-y-2">
            {filtered.map((item) => {
              const archived = isArchived(item);
              const purgeLabel = archived
                ? formatPurgeCountdownLabel(item.archivePurgeAt, t)
                : item.trashed
                  ? formatPurgeCountdownLabel(item.trashPurgeAt, t)
                  : null;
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
                            onClick={() =>
                              onPreviewDocument({
                                id: item.id,
                                assetSha256: item.assetSha256 ?? item.id,
                                name: item.name,
                                mimeType: inferDownloadMimeType(item),
                                sizeLabel: item.sizeLabel,
                                sourceLabel: item.sourceLabel,
                              })
                            }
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
          </div>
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
