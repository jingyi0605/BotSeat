import { useEffect, useState } from "react";
import { Camera, ChevronLeft, Moon, RotateCcw } from "lucide-react";
import { Badge, Button, Modal, Spinner, type BadgeTone } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { subscribeMemoryRefresh } from "../../lib/memory-events";
import type { Locale } from "../../lib/theme";
import type { BotDream, BotDreamOperation, BotMemoryListResponse } from "../../lib/types";
import { countDreamEdits, formatDreamTime } from "./DreamCard";
import { MemorySnapshotHistory } from "./MemorySnapshotHistory";

function dreamBadge(dream: BotDream): { tone: BadgeTone; key: AppMessageKey; pulse?: boolean } {
  if (dream.status === "running") return { tone: "info", key: "dreamStatusRunning", pulse: true };
  if (dream.status === "failed") return { tone: "danger", key: "dreamStatusFailed" };
  if (dream.status === "interrupted") return { tone: "danger", key: "alogStatusInterrupted" };
  if (dream.status === "cancelled") return { tone: "neutral", key: "alogStatusCancelled" };
  if (dream.review === "pending") return { tone: "warning", key: "dreamReviewPending" };
  if (dream.review === "applied") return { tone: "success", key: "dreamReviewApplied" };
  if (dream.review === "discarded") return { tone: "neutral", key: "dreamReviewDiscarded" };
  if (dream.status === "partial") return { tone: "warning", key: "dreamStatusPartial" };
  return { tone: "success", key: "dreamStatusCompleted" };
}

function opStatusKey(status: string): AppMessageKey {
  switch (status) {
    case "proposed":
      return "dreamOpStatusProposed";
    case "discarded":
      return "dreamOpStatusDiscarded";
    case "skipped":
      return "dreamOpStatusSkipped";
    case "refused":
      return "dreamOpStatusRefused";
    default:
      return "dreamOpStatusApplied";
  }
}

export interface DreamJournalProps {
  api: WorkspaceApi | null;
  botId: string;
  locale: Locale;
  current: BotMemoryListResponse | null;
  pending: boolean;
  onRestore: (snapshotId: string) => Promise<boolean>;
  /** Dream to open right away (e.g. from the pending-review prompt). */
  focusDreamId?: string | null;
  onFocusConsumed?: () => void;
  /** Called after applying dream edits so the memory list refreshes immediately. */
  onMemoriesChanged?: () => void;
}

export function DreamJournal({
  api,
  botId,
  locale,
  current,
  pending,
  onRestore,
  focusDreamId,
  onFocusConsumed,
  onMemoriesChanged,
}: DreamJournalProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const hasApi = Boolean(api?.listBotDreams);

  const [dreams, setDreams] = useState<BotDream[] | null>(null);
  const [unsupported, setUnsupported] = useState(!hasApi);
  const [view, setView] = useState<"dreams" | "snapshots">(hasApi ? "dreams" : "snapshots");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [unchecked, setUnchecked] = useState<Set<string>>(() => new Set());
  const [busy, setBusy] = useState<"apply" | "discard" | "undo" | null>(null);
  const [loadError, setLoadError] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [undoOpen, setUndoOpen] = useState(false);
  const [refreshSeq, setRefreshSeq] = useState(0);

  useEffect(() => {
    setUnsupported(!hasApi);
    setView(hasApi ? "dreams" : "snapshots");
    setDreams(null);
    setLoadError(false);
  }, [api, botId, hasApi]);

  useEffect(() => {
    if (unsupported || !api?.listBotDreams) return;
    let cancelled = false;
    const load = () =>
      api
        .listBotDreams!(botId)
        .then((list) => {
          if (cancelled) return;
          setDreams(list);
          setLoadError(false);
        })
        .catch((err) => {
          if (cancelled) return;
          const status =
            err && typeof err === "object" && "status" in err
              ? (err as { status?: number }).status
              : undefined;
          if (status === 404 || status === 405 || status === 501) {
            setUnsupported(true);
            setView("snapshots");
            setLoadError(false);
            return;
          }
          setLoadError(true);
        });
    void load();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unsub = subscribeMemoryRefresh((id) => {
      if (id !== null && id !== botId) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => void load(), 50);
    });
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
      unsub();
    };
  }, [api, botId, unsupported, current?.revision, refreshSeq]);

  useEffect(() => {
    if (!focusDreamId) return;
    if (!unsupported) {
      setView("dreams");
      setSelectedId(focusDreamId);
    }
    onFocusConsumed?.();
  }, [focusDreamId, onFocusConsumed, unsupported]);

  const selected = dreams?.find((d) => d.id === selectedId) ?? null;

  // Reset per-dream deselection & action error when switching dreams or review state.
  useEffect(() => {
    setUnchecked(new Set());
    setActionError(null);
  }, [selected?.id, selected?.review]);

  const checkedIds =
    selected && selected.review === "pending"
      ? selected.operations
          .filter((o) => o.status === "proposed" && !unchecked.has(o.id))
          .map((o) => o.id)
      : [];

  const replaceDream = (next: BotDream) =>
    setDreams((list) => (list ? list.map((d) => (d.id === next.id ? next : d)) : [next]));

  const review = async (decision: "apply" | "discard") => {
    if (!selected || busy || !api?.reviewBotDream) return;
    setBusy(decision);
    setActionError(null);
    try {
      const res = await api.reviewBotDream(botId, selected.id, {
        decision,
        ...(decision === "apply" ? { operationIds: checkedIds } : {}),
      });
      replaceDream(res.dream);
      if (decision === "apply") onMemoriesChanged?.();
      setRefreshSeq((n) => n + 1);
    } catch (err) {
      const status =
        err && typeof err === "object" && "status" in err
          ? (err as { status?: number }).status
          : undefined;
      setActionError(status === 409 ? t("dreamReviewConflict") : t("dreamReviewFailed"));
      if (status === 409) setRefreshSeq((n) => n + 1);
    } finally {
      setBusy(null);
    }
  };

  const undo = async () => {
    if (!selected?.preSnapshotId || busy) return;
    setBusy("undo");
    setActionError(null);
    try {
      if (await onRestore(selected.preSnapshotId)) {
        setUndoOpen(false);
        setRefreshSeq((n) => n + 1);
      } else {
        setActionError(t("dreamReviewFailed"));
      }
    } finally {
      setBusy(null);
    }
  };

  const back = (label: string, onClick: () => void) => (
    <button
      type="button"
      onClick={onClick}
      className="inline-flex items-center gap-1 self-start rounded-[var(--radius-sm)] px-1.5 py-1 text-caption text-[var(--text-secondary)] hover:bg-[var(--bg-surface-subtle)] hover:text-[var(--text-primary)]"
    >
      <ChevronLeft size={14} />
      {label}
    </button>
  );

  if (view === "snapshots") {
    return (
      <div className="flex min-h-0 flex-1 flex-col gap-2" data-testid="dream-journal-snapshots">
        {!unsupported && back(t("dreamJournalBack"), () => setView("dreams"))}
        <MemorySnapshotHistory
          api={api}
          botId={botId}
          locale={locale}
          current={current}
          pending={pending}
          onRestore={onRestore}
        />
      </div>
    );
  }

  const renderOperation = (op: BotDreamOperation, reviewing: boolean) => {
    const isRetire = op.action === "retire";
    const selectable = reviewing && op.status === "proposed";
    return (
      <li
        key={op.id}
        data-testid={`dream-op-${op.id}`}
        className="flex gap-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-2.5 text-caption"
      >
        {selectable && (
          <input
            type="checkbox"
            aria-label={`${t(isRetire ? "dreamOpRetire" : "dreamOpAdd")}: ${op.fact}`}
            checked={!unchecked.has(op.id)}
            disabled={Boolean(busy)}
            onChange={(e) =>
              setUnchecked((prev) => {
                const next = new Set(prev);
                if (e.target.checked) next.delete(op.id);
                else next.add(op.id);
                return next;
              })
            }
            className="mt-0.5 size-3.5 shrink-0 accent-[var(--accent)]"
          />
        )}
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <Badge tone={isRetire ? "neutral" : "accent"} size="sm">
              {t(isRetire ? "dreamOpRetire" : "dreamOpAdd")}
            </Badge>
            {op.status !== "proposed" && (
              <span className="text-[var(--text-tertiary)]">{t(opStatusKey(op.status))}</span>
            )}
          </div>
          <p
            className={`break-words text-[var(--text-primary)] ${
              isRetire && op.status === "applied" ? "line-through decoration-[var(--text-tertiary)]" : ""
            }`}
          >
            {op.fact}
          </p>
          {op.reason && (
            <p className="text-[var(--text-tertiary)]">
              {tv("memoryHistoryReasonPrefix", { reason: op.reason })}
            </p>
          )}
        </div>
      </li>
    );
  };

  if (selected) {
    const badge = dreamBadge(selected);
    const reviewing = selected.review === "pending";
    const edits = countDreamEdits(selected);
    const expiresMs = selected.preSnapshotExpiresAt
      ? new Date(selected.preSnapshotExpiresAt).getTime()
      : NaN;
    const canUndo =
      selected.applyMode === "auto" || selected.review === "applied"
        ? edits.added + edits.retired > 0
        : false;
    const undoAvailable =
      canUndo && Boolean(selected.preSnapshotId) && (!Number.isFinite(expiresMs) || expiresMs > Date.now());
    return (
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto pr-0.5" data-testid="dream-detail">
        {back(t("dreamJournalBack"), () => {
          setSelectedId(null);
          setActionError(null);
        })}
        <div className="flex flex-wrap items-center gap-2 text-body-sm text-[var(--text-primary)]">
          <Moon size={14} className="text-[var(--text-secondary)]" />
          <span>{formatDreamTime(selected.startedAt, undefined, locale)}</span>
          <span className="text-caption text-[var(--text-tertiary)]">
            · {t(selected.trigger === "manual" ? "dreamTriggerManual" : "dreamTriggerScheduled")}
          </span>
          <Badge tone={badge.tone} pulse={badge.pulse} size="sm">
            {t(badge.key)}
          </Badge>
        </div>
        <p className="text-caption text-[var(--text-secondary)]">
          {tv("dreamStats", {
            sessions: selected.sessionsReviewed,
            messages: selected.messagesReviewed,
            facts: selected.factsBefore,
          })}
        </p>

        {selected.summary && (
          <section className="flex flex-col gap-1">
            <h4 className="text-caption font-medium text-[var(--text-secondary)]">
              {t("dreamSummaryTitle")}
            </h4>
            <p className="whitespace-pre-wrap break-words rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm leading-relaxed text-[var(--text-primary)]">
              {selected.summary}
            </p>
          </section>
        )}
        {selected.error && (
          <p className="text-caption text-[var(--status-danger-text)]">
            {tv("dreamErrorPrefix", { error: selected.error })}
          </p>
        )}

        <section className="flex flex-col gap-1.5">
          <h4 className="text-caption font-medium text-[var(--text-secondary)]">
            {t("dreamOperationsTitle")}
          </h4>
          {reviewing && <p className="text-caption text-[var(--text-tertiary)]">{t("dreamReviewHint")}</p>}
          {selected.operations.length === 0 ? (
            <p className="text-caption text-[var(--text-tertiary)]">{t("dreamNoOperations")}</p>
          ) : (
            <ul className="flex flex-col gap-1.5">
              {selected.operations.map((op) => renderOperation(op, reviewing))}
            </ul>
          )}
        </section>

        {actionError && (
          <p role="alert" className="text-caption text-[var(--status-danger-text)]">
            {actionError}
          </p>
        )}

        {reviewing && (
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="primary"
              size="sm"
              loading={busy === "apply"}
              disabled={Boolean(busy) || checkedIds.length === 0}
              onClick={() => void review("apply")}
              data-testid="dream-apply-btn"
            >
              {tv("dreamApplySelected", { count: checkedIds.length })}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              loading={busy === "discard"}
              disabled={Boolean(busy)}
              onClick={() => void review("discard")}
              data-testid="dream-discard-btn"
            >
              {t("dreamDiscard")}
            </Button>
          </div>
        )}

        {canUndo && (
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="secondary"
              size="sm"
              disabled={!undoAvailable || pending || Boolean(busy)}
              onClick={() => setUndoOpen(true)}
              data-testid="dream-undo-btn"
            >
              <RotateCcw size={12} />
              {t("dreamUndo")}
            </Button>
            {!undoAvailable && (
              <span className="text-caption text-[var(--text-tertiary)]">{t("dreamUndoUnavailable")}</span>
            )}
          </div>
        )}

        <Modal
          open={undoOpen}
          onOpenChange={(open) => {
            if (!busy) setUndoOpen(open);
          }}
          title={t("dreamUndoTitle")}
          description={t("dreamUndoDesc")}
          size="sm"
          closeLabel={t("close")}
          footer={
            <div className="flex justify-end gap-2">
              <Button variant="ghost" size="sm" disabled={Boolean(busy)} onClick={() => setUndoOpen(false)}>
                {t("cancel")}
              </Button>
              <Button
                variant="primary"
                size="sm"
                loading={busy === "undo"}
                onClick={() => void undo()}
                data-testid="dream-undo-confirm"
              >
                {t("dreamUndoConfirm")}
              </Button>
            </div>
          }
        />
      </div>
    );
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2" data-testid="dream-journal">
      <div className="flex justify-end">
        <Button variant="ghost" size="sm" onClick={() => setView("snapshots")} data-testid="dream-snapshots-btn">
          <Camera size={12} />
          {t("dreamJournalSnapshots")}
        </Button>
      </div>
      {loadError && (
        <div role="alert" className="flex items-center gap-2 text-caption text-[var(--status-danger-text)]">
          <span>{t("dreamJournalLoadFailed")}</span>
          <Button variant="ghost" size="sm" onClick={() => setRefreshSeq((n) => n + 1)}>
            {t("retry")}
          </Button>
        </div>
      )}
      {dreams === null && !loadError ? (
        <div className="flex flex-1 items-center justify-center py-10">
          <Spinner size={18} />
        </div>
      ) : dreams && dreams.length > 0 ? (
        <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto pr-0.5">
          {dreams.map((dream) => {
            const badge = dreamBadge(dream);
            const edits = countDreamEdits(dream);
            return (
              <button
                key={dream.id}
                type="button"
                data-testid={`dream-item-${dream.id}`}
                onClick={() => {
                  setSelectedId(dream.id);
                  setActionError(null);
                }}
                className="flex w-full flex-col gap-1 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-left transition-colors hover:border-[var(--border-subtle)] hover:bg-[var(--bg-surface-hover)]"
              >
                <span className="flex flex-wrap items-center gap-1.5 text-caption text-[var(--text-tertiary)]">
                  <Moon size={12} />
                  {formatDreamTime(dream.startedAt, undefined, locale)} ·{" "}
                  {t(dream.trigger === "manual" ? "dreamTriggerManual" : "dreamTriggerScheduled")}
                  <Badge tone={badge.tone} pulse={badge.pulse} size="sm">
                    {t(badge.key)}
                  </Badge>
                </span>
                {dream.summary && (
                  <span className="line-clamp-2 text-body-sm text-[var(--text-primary)]">{dream.summary}</span>
                )}
                <span className="text-caption text-[var(--text-secondary)]">
                  {tv("dreamStats", {
                    sessions: dream.sessionsReviewed,
                    messages: dream.messagesReviewed,
                    facts: dream.factsBefore,
                  })}
                  {" · "}
                  {edits.proposed > 0
                    ? tv("dreamChangesProposed", { count: edits.proposed })
                    : edits.added + edits.retired > 0
                      ? tv("dreamChangesSummary", { added: edits.added, retired: edits.retired })
                      : t("dreamChangesNone")}
                </span>
              </button>
            );
          })}
        </div>
      ) : (
        <p className="py-10 text-center text-body-sm text-[var(--text-tertiary)]">{t("dreamJournalEmpty")}</p>
      )}
    </div>
  );
}
