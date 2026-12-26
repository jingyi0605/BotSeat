import { useEffect, useState } from "react";
import {
  Download,
  FileSpreadsheet,
  FileText,
  Pin,
  RotateCcw,
  Send,
  Trash2,
} from "lucide-react";
import {
  Button,
  IconButton,
  Input,
  Modal,
  Select,
  Spinner,
} from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { classifyAttachmentKind } from "../../lib/attachments";
import type { AppearanceMode, Locale } from "../../lib/theme";
import type {
  BotSummary,
  LibraryEntryView,
  LibraryItem,
  LibraryScope,
  PreviewDocumentTarget,
} from "../../lib/types";
import { LibraryWorkspace } from "./library/LibraryWorkspace";

export interface LibraryViewProps {
  api: WorkspaceApi | null;
  bots?: BotSummary[];
  locale?: Locale;
  accountName?: string;
  initialScope?: LibraryScope;
  initialNoteId?: string | null;
  onInitialNoteConsumed?: () => void;
  appearance?: AppearanceMode;
  enterprisePaused: boolean;
  refreshSeq?: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  onOpenOutcome?: (outcomeId: string) => void;
  onOpenChannel?: (channelId: string, messageId?: string) => void;
  onStartGo?: (entry?: LibraryEntryView) => void;
  /** Limit the compact inspector to the selected bot or group. */
  botId?: string;
  groupId?: string;
  /** Inline layout for narrow side panels: no page chrome, no outer scroller. */
  compact?: boolean;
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

export function LibraryView(props: LibraryViewProps) {
  const {
    api,
    bots = [],
    locale = "zh-CN",
    accountName,
    initialScope,
    initialNoteId,
    onInitialNoteConsumed,
    appearance,
    enterprisePaused,
    refreshSeq = 0,
    onPreviewDocument,
    onOpenOutcome,
    onOpenChannel,
    onStartGo,
    botId,
    groupId,
    compact = false,
  } = props;

  if (!compact && !botId && !groupId) {
    return (
      <LibraryWorkspace
        api={api}
        bots={bots}
        locale={locale}
        accountName={accountName}
        initialScope={initialScope}
        initialNoteId={initialNoteId}
        onInitialNoteConsumed={onInitialNoteConsumed}
        appearance={appearance}
        enterprisePaused={enterprisePaused}
        refreshSeq={refreshSeq}
        onPreviewDocument={onPreviewDocument}
        onOpenOutcome={onOpenOutcome}
        onOpenChannel={onOpenChannel}
        onStartGo={onStartGo}
      />
    );
  }

  return (
    <CompactBotLibraryList
      api={api}
      bots={bots}
      locale={locale}
      enterprisePaused={enterprisePaused}
      refreshSeq={refreshSeq}
      onPreviewDocument={onPreviewDocument}
      botId={botId}
      groupId={groupId}
    />
  );
}

/** Streamlined inline file list for the right-side BotInspector panel. */
function CompactBotLibraryList({
  api,
  bots = [],
  locale = "zh-CN",
  enterprisePaused,
  refreshSeq = 0,
  onPreviewDocument,
  botId,
  groupId,
}: {
  api: WorkspaceApi | null;
  bots?: BotSummary[];
  locale?: Locale;
  enterprisePaused: boolean;
  refreshSeq?: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  botId?: string;
  groupId?: string;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [items, setItems] = useState<LibraryItem[]>([]);
  const [loading, setLoading] = useState(false);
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
    setActionError(null);
    const request = groupId
      ? api.listGroupLibrary?.(groupId) ?? Promise.reject(new Error("Group library unavailable"))
      : api.listLibrary(botId);
    void request
      .then((list) => {
        if (!cancelled) setItems(botId ? list.filter((it) => it.botId === botId) : list);
      })
      .catch(() => {
        if (!cancelled) setActionError(translate(locale, "libraryLoadFailed"));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api, refreshSeq, botId, groupId, locale]);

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
  const rows = items
    .filter((item) => !item.trashed && !isArchived(item))
    .sort((a, b) => Number(b.pinned) - Number(a.pinned));

  if (loading && items.length === 0) {
    return (
      <div className="flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)] py-8">
        <Spinner size={16} />
        <span>{t("libraryLoading")}</span>
      </div>
    );
  }

  return (
    <div className="space-y-3">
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
          className="px-3 py-2 rounded-[var(--radius-md)] border border-[var(--status-danger-dot)] bg-[var(--status-danger-bg)] text-caption text-[var(--status-danger-fg)]"
        >
          {actionError}
        </div>
      )}

      {rows.length === 0 ? (
        <p className="py-6 text-center text-caption text-[var(--text-tertiary)]">
          {!actionError && t("libraryEmpty")}
        </p>
      ) : (
        <ul className="bs-lib-list">
          {rows.map((item) => {
            const archived = isArchived(item);
            const canPreview = Boolean(onPreviewDocument) && !archived;
            const tip = [item.sourceLabel, item.sizeLabel, item.updatedAt]
              .filter(Boolean)
              .join(" · ");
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
                    <Pin
                      className="bs-lib-row-pin"
                      strokeWidth={2}
                      aria-label={t("libraryPinnedBadge")}
                    />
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
                        onClick={() =>
                          void updateItem(item.id, { trashed: true, pinned: false })
                        }
                      >
                        <Trash2 strokeWidth={1.75} />
                      </IconButton>
                    </>
                  )}
                </span>
              </li>
            );
          })}
        </ul>
      )}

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
            <p className="text-caption text-[var(--text-tertiary)]">
              {t("libraryForwardNoBots")}
            </p>
          ) : (
            <div className="block space-y-1">
              <span className="text-caption font-medium text-[var(--text-secondary)]">
                {t("libraryForwardTargetLabel")}
              </span>
              <Select
                variant="inspector"
                aria-label={t("libraryForwardTargetLabel")}
                value={selectedBotId}
                options={forwardableBots.map((bot) => ({ value: bot.id, label: bot.name }))}
                onValueChange={setSelectedBotId}
              />
            </div>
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
