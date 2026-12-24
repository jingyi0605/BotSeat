import { useEffect, useMemo, useState } from "react";
import { Button, Modal, Spinner } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { diffIdentityLines } from "../../lib/memory-diff";
import type { Locale } from "../../lib/theme";
import type {
  BotIdentityRevision,
  BotSummary,
  IdentityChangedEventPayload,
} from "../../lib/types";

function revisionSourceKey(source: string): AppMessageKey {
  if (source === "bot") return "memoryOriginTool";
  if (source === "baseline") return "memoryOriginBaseline";
  return "memoryOriginOwner";
}

export interface IdentityHistoryDialogProps {
  api: WorkspaceApi | null;
  bot: Pick<BotSummary, "id" | "instructions">;
  locale: Locale;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onRestored?: (updated: BotSummary) => void;
  event?: IdentityChangedEventPayload | null;
}

export function IdentityHistoryDialog({
  api,
  bot,
  locale,
  open,
  onOpenChange,
  onRestored,
  event,
}: IdentityHistoryDialogProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [revisions, setRevisions] = useState<BotIdentityRevision[]>([]);
  const [loadingList, setLoadingList] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(event?.revisionId ?? null);
  const [previousContent, setPreviousContent] = useState<string | null>(
    event && event.previousRevisionId === null ? "" : null,
  );
  const [detail, setDetail] = useState<BotIdentityRevision | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [refreshSeq, setRefreshSeq] = useState(0);
  const [restoredOverride, setRestoredOverride] = useState<{
    base: string;
    content: string;
  } | null>(null);

  const botInstructions = bot.instructions ?? "";
  const current =
    restoredOverride?.base === botInstructions ? restoredOverride.content : botInstructions;

  useEffect(() => {
    setRestoredOverride((prev) => (prev && prev.base !== botInstructions ? null : prev));
  }, [botInstructions]);

  useEffect(() => {
    if (!open || !api?.listBotIdentityRevisions) return;
    let cancelled = false;
    setLoadingList(true);
    setError(null);
    void api
      .listBotIdentityRevisions(bot.id)
      .then((list) => {
        if (cancelled) return;
        setRevisions(list);
        setSelectedId((prev) =>
          prev === event?.revisionId || list.some((r) => r.id === prev)
            ? prev
            : (event?.revisionId ?? list[0]?.id ?? null),
        );
      })
      .catch(() => {
        if (!cancelled) setError(t("identityHistoryLoadFailed"));
      })
      .finally(() => {
        if (!cancelled) setLoadingList(false);
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, open, bot.id, botInstructions, refreshSeq, event?.revisionId]);

  useEffect(() => {
    if (!open || !event) return;
    if (!event.previousRevisionId) {
      setPreviousContent("");
      return;
    }
    if (!api?.getBotIdentityRevision) return;
    let cancelled = false;
    void api
      .getBotIdentityRevision(bot.id, event.previousRevisionId)
      .then((rev) => {
        if (!cancelled) setPreviousContent(rev.content);
      })
      .catch(() => {
        if (!cancelled) setError(t("identityHistoryPrevUnavailable"));
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, open, bot.id, event?.previousRevisionId, refreshSeq]);

  useEffect(() => {
    if (!open || !selectedId || !api?.getBotIdentityRevision) return;
    let cancelled = false;
    setDetail(null);
    void api
      .getBotIdentityRevision(bot.id, selectedId)
      .then((rev) => {
        if (!cancelled) setDetail(rev);
      })
      .catch(() => {
        if (!cancelled) setError(t("identityHistoryLoadFailed"));
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, open, bot.id, selectedId, refreshSeq]);

  const eventSelected = Boolean(event && selectedId === event.revisionId);

  const diffLines = useMemo(() => {
    if (!detail || detail.id !== selectedId) return [];
    if (eventSelected) {
      return previousContent === null ? [] : diffIdentityLines(previousContent, detail.content);
    }
    return diffIdentityLines(detail.content, current);
  }, [detail, selectedId, eventSelected, previousContent, current]);

  const handleRestore = async (revisionId: string | null) => {
    if (busy || !api) return;
    setBusy(true);
    setError(null);
    try {
      let updatedBot: BotSummary | undefined;
      if (revisionId === null) {
        updatedBot = await api.updateBot?.(bot.id, { identityRecognition: "" });
      } else {
        const res = await api.restoreBotIdentityRevision?.(bot.id, revisionId);
        updatedBot = res?.bot;
      }
      if (updatedBot) {
        setRestoredOverride({
          base: botInstructions,
          content: updatedBot.instructions ?? "",
        });
        onRestored?.(updatedBot);
      }
      setRefreshSeq((n) => n + 1);
    } catch {
      setError(t("identityHistoryRestoreFailed"));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={(next) => {
        if (!busy) onOpenChange(next);
      }}
      title={t("identityHistoryTitle")}
      description={eventSelected ? t("identityHistoryDescEvent") : t("identityHistoryDescCurrent")}
      maxWidthClass="max-w-[740px]"
      closeLabel={t("close")}
      fullScreenOnMobile
      className="h-[min(600px,calc(100dvh-48px))]"
      footer={
        <div className="flex flex-wrap justify-end gap-2">
          {eventSelected && event && (
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={!detail || previousContent === null || previousContent === current}
              onClick={() => void handleRestore(event.previousRevisionId ?? null)}
              data-testid="identity-restore-before-btn"
            >
              {t("identityHistoryRestoreBefore")}
            </Button>
          )}
          <Button
            variant={eventSelected ? "secondary" : "primary"}
            size="sm"
            loading={busy}
            disabled={!detail || detail.id !== selectedId || detail.content === current}
            onClick={() => detail && void handleRestore(detail.id)}
            data-testid="identity-restore-this-btn"
          >
            {t("identityHistoryRestoreThis")}
          </Button>
        </div>
      }
    >
      <div className="flex h-full min-h-0 flex-col gap-3" data-testid="identity-history-dialog">
        {error && (
          <div role="alert" className="flex items-center gap-2 text-caption text-[var(--status-danger-text)]">
            <span>{error}</span>
            <Button variant="ghost" size="sm" onClick={() => setRefreshSeq((n) => n + 1)}>
              {t("retry")}
            </Button>
          </div>
        )}

        <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-hidden sm:grid-cols-[minmax(160px,1fr)_minmax(0,2fr)]">
          <div className="flex flex-col gap-1 overflow-y-auto pr-1">
            {loadingList ? (
              <div className="flex justify-center py-6">
                <Spinner size={16} />
              </div>
            ) : revisions.length === 0 ? (
              <p className="py-6 text-center text-caption text-[var(--text-tertiary)]">
                {t("identityHistoryEmpty")}
              </p>
            ) : (
              revisions.map((rev) => {
                const active = rev.id === selectedId;
                return (
                  <button
                    key={rev.id}
                    type="button"
                    disabled={busy}
                    onClick={() => setSelectedId(rev.id)}
                    className={`flex w-full flex-col gap-0.5 rounded-[var(--radius-md)] px-2.5 py-2 text-left text-caption transition-colors ${
                      active
                        ? "bg-[var(--accent-soft)] text-[var(--text-primary)]"
                        : "hover:bg-[var(--bg-surface-subtle)] text-[var(--text-secondary)]"
                    }`}
                  >
                    <span className="font-medium text-[var(--text-primary)]">
                      {t(revisionSourceKey(rev.source))}
                    </span>
                    <span className="text-[11px] text-[var(--text-tertiary)]">
                      {new Date(rev.createdAt).toLocaleString(locale)}
                    </span>
                    <span className="text-[11px] text-[var(--text-secondary)]">
                      {tv("identityHistoryCharCount", { count: rev.charCount })}
                    </span>
                  </button>
                );
              })
            )}
          </div>

          <div className="min-h-0 overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-2.5 font-mono text-[12px] leading-relaxed">
            {detail && detail.id === selectedId ? (
              diffLines.length > 0 ? (
                diffLines.map((line, index) => (
                  <div
                    key={index}
                    className={`whitespace-pre-wrap break-words rounded px-1.5 py-0.5 ${
                      line.kind === "added"
                        ? "bg-[var(--status-success-bg)] text-[var(--status-success-text)]"
                        : line.kind === "removed"
                          ? "bg-[var(--status-danger-bg)] text-[var(--status-danger-text)]"
                          : "text-[var(--text-primary)]"
                    }`}
                  >
                    <span className="mr-2 select-none opacity-75">
                      {line.kind === "added" ? "+" : line.kind === "removed" ? "−" : " "}
                    </span>
                    {line.text || "\u00a0"}
                  </div>
                ))
              ) : (
                <p className="py-6 text-center font-sans text-caption text-[var(--text-tertiary)]">
                  {t("identityHistoryNoDiff")}
                </p>
              )
            ) : (
              <div className="flex justify-center py-8">
                <Spinner size={16} />
              </div>
            )}
          </div>
        </div>
      </div>
    </Modal>
  );
}
