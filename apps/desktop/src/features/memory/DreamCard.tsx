import { useEffect, useState } from "react";
import { Moon, Play } from "lucide-react";
import { Button, SegmentedControl, Switch, Tooltip } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { subscribeMemoryRefresh } from "../../lib/memory-events";
import type { Locale } from "../../lib/theme";
import type { BotDream, BotDreamApplyMode, BotMemoryCurationView } from "../../lib/types";

const HHMM_REGEX = /^([01]\d|2[0-3]):[0-5]\d$/;

function extractHttpStatus(err: unknown): number | null {
  if (typeof err !== "object" || err === null) return null;
  const candidate = (err as Record<string, unknown>).status;
  return typeof candidate === "number" ? candidate : null;
}

function isRunInProgress(
  view: BotMemoryCurationView | null,
  action: "save" | "run" | null,
): boolean {
  if (action === "run") return true;
  if (!view) return false;
  if (view.activeRunId) return true;
  return view.lastStatus === "queued" || view.lastStatus === "running";
}

export function formatDreamTime(iso: string, timeZone: string | undefined, locale: Locale): string {
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return iso;
  try {
    return new Intl.DateTimeFormat(locale, {
      ...(timeZone ? { timeZone } : {}),
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }).format(parsed);
  } catch {
    return parsed.toISOString().slice(5, 16).replace("T", " ");
  }
}

/** Tally applied additions, retirements, and pending proposals for a dream run. */
export function countDreamEdits(dream: BotDream) {
  let added = 0;
  let retired = 0;
  let proposed = 0;
  for (const op of dream.operations) {
    if (op.status === "proposed") proposed += 1;
    if (op.status !== "applied") continue;
    if (op.action === "retire") retired += 1;
    else added += 1;
  }
  return { added, retired, proposed };
}

export interface DreamCardProps {
  api: WorkspaceApi | null;
  botId: string;
  locale: Locale;
  /** Open a dream in the journal (used by the pending-review prompt). */
  onOpenDream?: (dreamId: string) => void;
  /** Called when a dream finishes synchronously and may have changed memories. */
  onMemoriesChanged?: () => void;
}

export function DreamCard({ api, botId, locale, onOpenDream, onMemoriesChanged }: DreamCardProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [scheduleView, setScheduleView] = useState<BotMemoryCurationView | null>(null);
  const [timeInput, setTimeInput] = useState("03:00");
  const [initialLoading, setInitialLoading] = useState(true);
  const [pendingAction, setPendingAction] = useState<"save" | "run" | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.getBotMemoryCuration) {
      setInitialLoading(false);
      return;
    }
    let mounted = true;
    const fetchState = async () => {
      try {
        const snapshot = await api.getBotMemoryCuration!(botId);
        if (!mounted) return;
        setScheduleView(snapshot);
        setTimeInput(snapshot.scheduleTime || "03:00");
        setErrorMessage(null);
      } catch {
        if (mounted) setErrorMessage(t("memoryCurationLoadFailed"));
      } finally {
        if (mounted) setInitialLoading(false);
      }
    };
    setInitialLoading(true);
    setScheduleView(null);
    setErrorMessage(null);
    void fetchState();

    let debounceHandle: ReturnType<typeof setTimeout> | undefined;
    const unsub = subscribeMemoryRefresh((targetId) => {
      if (targetId !== null && targetId !== botId) return;
      if (debounceHandle) clearTimeout(debounceHandle);
      debounceHandle = setTimeout(() => void fetchState(), 50);
    });
    const onFocus = () => void fetchState();
    window.addEventListener("focus", onFocus);
    return () => {
      mounted = false;
      if (debounceHandle) clearTimeout(debounceHandle);
      unsub();
      window.removeEventListener("focus", onFocus);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, botId]);

  const updateSchedule = async (patch: {
    enabled?: boolean;
    scheduleTime?: string;
    applyMode?: BotDreamApplyMode;
  }) => {
    if (pendingAction || !api?.updateBotMemoryCuration) return;
    setPendingAction("save");
    setErrorMessage(null);
    try {
      const next = await api.updateBotMemoryCuration(botId, patch);
      setScheduleView(next);
      setTimeInput(next.scheduleTime || "03:00");
    } catch {
      setErrorMessage(t("memoryCurationSaveFailed"));
    } finally {
      setPendingAction(null);
    }
  };

  const triggerManualRun = async () => {
    if (pendingAction || !api?.runBotMemoryCuration) return;
    setPendingAction("run");
    setErrorMessage(null);
    try {
      const outcome = await api.runBotMemoryCuration(botId);
      setScheduleView(outcome.curation);
      setTimeInput(outcome.curation.scheduleTime || "03:00");
      if (outcome.status === "completed" || outcome.status === "partial") {
        onMemoriesChanged?.();
      }
    } catch (err) {
      const httpCode = extractHttpStatus(err);
      setErrorMessage(
        httpCode === 409 ? t("memoryCurationAlreadyRunning") : t("memoryCurationStartFailed"),
      );
    } finally {
      setPendingAction(null);
    }
  };

  const activeRun = isRunInProgress(scheduleView, pendingAction);
  const applyMode: BotDreamApplyMode = scheduleView?.applyMode ?? "auto";
  const pendingReviewId = scheduleView?.pendingReviewRunId ?? null;

  const statusText = (() => {
    if (initialLoading) return t("memoryCurationLoading");
    if (!scheduleView) return null;
    if (activeRun) return t("memoryCurationRunningStatus");
    if (scheduleView.lastStatus === "deferred") return t("memoryCurationLastDeferred");
    const lastDream = scheduleView.lastDream ?? null;
    if (scheduleView.lastRunAt) {
      const time = formatDreamTime(scheduleView.lastRunAt, scheduleView.timeZone, locale);
      if (scheduleView.lastStatus === "skipped") {
        if (scheduleView.lastSkipReason === "awaiting_review") {
          return tv("dreamSkippedAwaitingReview", { time });
        }
        return scheduleView.lastSkipReason === "no_new_material" ||
          scheduleView.lastSkipReason === "no_changes_since_last_curation" ||
          scheduleView.lastSkipReason === "no_active_facts" ||
          scheduleView.lastSkipReason === "no_memory_changes"
          ? tv("memoryCurationLastSkippedNoChange", { time })
          : tv("memoryCurationLastSkipped", { time });
      }
      if (
        (scheduleView.lastStatus === "completed" || scheduleView.lastStatus === "partial") &&
        lastDream &&
        lastDream.status !== "failed"
      ) {
        const edits = countDreamEdits(lastDream);
        const changes =
          edits.proposed > 0
            ? tv("dreamChangesProposed", { count: edits.proposed })
            : lastDream.review === "discarded"
              ? t("dreamReviewDiscarded")
              : edits.added + edits.retired > 0
                ? tv("dreamChangesSummary", { added: edits.added, retired: edits.retired })
                : t("dreamChangesNone");
        const base = tv("dreamLastWithStats", {
          time,
          sessions: lastDream.sessionsReviewed,
          changes,
        });
        return scheduleView.lastStatus === "partial" || lastDream.status === "partial"
          ? `${base} · ${t("dreamStatusPartial")}`
          : base;
      }
      if (scheduleView.lastStatus === "completed") return tv("memoryCurationLastCompleted", { time });
      if (scheduleView.lastStatus === "partial") return tv("memoryCurationLastPartial", { time });
      if (scheduleView.lastStatus === "failed") return tv("memoryCurationLastFailed", { time });
      if (scheduleView.lastStatus === "cancelled") return tv("memoryCurationLastCancelled", { time });
    }
    if (scheduleView.enabled) {
      return tv("memoryCurationScheduled", {
        time: scheduleView.scheduleTime,
        timeZone: scheduleView.timeZone,
      });
    }
    return t("memoryCurationOff");
  })();

  const controlsDisabled = initialLoading || !scheduleView || pendingAction === "save";
  const showScheduleRow = scheduleView?.enabled ?? true;

  return (
    <section
      aria-label={t("memoryCurationTitle")}
      data-testid="dream-card"
      className="flex shrink-0 flex-col gap-1.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <Tooltip content={t("dreamCardHint")} side="bottom">
            <span className="inline-flex shrink-0 items-center gap-1.5 text-body-sm font-medium text-[var(--text-primary)]">
              <Moon size={14} className="shrink-0 text-[var(--text-secondary)]" />
              <span>{t("memoryCurationTitle")}</span>
            </span>
          </Tooltip>
          <Switch
            ariaLabel={t("memoryCurationTitle")}
            size="sm"
            checked={scheduleView?.enabled ?? true}
            disabled={controlsDisabled}
            onCheckedChange={(checked) => void updateSchedule({ enabled: checked })}
          />
          {statusText && (
            <span
              className="min-w-0 flex-1 truncate text-caption text-[var(--text-tertiary)]"
              title={statusText}
            >
              {statusText}
            </span>
          )}
        </div>

        <Button
          variant="secondary"
          size="sm"
          className="shrink-0"
          disabled={initialLoading || !scheduleView || activeRun || pendingAction === "save"}
          onClick={() => void triggerManualRun()}
          data-testid="dream-now-btn"
        >
          <Play size={12} />
          {activeRun ? t("memoryCurationRunningBtn") : t("memoryCurationRunNow")}
        </Button>
      </div>

      {showScheduleRow && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
          <label className="flex items-center gap-1.5 text-caption text-[var(--text-secondary)]">
            <span>{t("memoryCurationTime")}</span>
            <input
              type="time"
              aria-label={t("memoryCurationTime")}
              value={timeInput}
              disabled={controlsDisabled || !scheduleView?.enabled}
              onChange={(ev) => {
                const val = ev.target.value;
                setTimeInput(val);
                if (scheduleView && HHMM_REGEX.test(val) && val !== scheduleView.scheduleTime) {
                  void updateSchedule({ scheduleTime: val });
                }
              }}
              className="h-7 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-canvas-elevated)] px-2 text-caption text-[var(--text-primary)] outline-none focus-visible:shadow-[var(--shadow-focus)] disabled:opacity-50"
            />
          </label>
          <div className="flex items-center gap-1.5 text-caption text-[var(--text-secondary)]">
            <span>{t("dreamApplyModeLabel")}</span>
            <SegmentedControl<BotDreamApplyMode>
              ariaLabel={t("dreamApplyModeLabel")}
              size="xs"
              value={applyMode}
              onChange={(next) => {
                if (!controlsDisabled && next !== applyMode) {
                  void updateSchedule({ applyMode: next });
                }
              }}
              options={[
                { value: "auto", label: t("dreamApplyModeAuto"), disabled: controlsDisabled },
                { value: "review", label: t("dreamApplyModeReview"), disabled: controlsDisabled },
              ]}
            />
          </div>
        </div>
      )}

      {pendingReviewId && (
        <div
          className="flex items-center justify-between gap-2 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-2.5 py-1"
          data-testid="dream-pending-review"
        >
          <span className="flex items-center gap-1.5 text-caption text-[var(--text-primary)]">
            <span className="size-1.5 shrink-0 rounded-full bg-[var(--accent)]" />
            {t("dreamPendingReviewBanner")}
          </span>
          {onOpenDream && (
            <Button variant="ghost" size="sm" onClick={() => onOpenDream(pendingReviewId)}>
              {t("dreamPendingReviewAction")}
            </Button>
          )}
        </div>
      )}

      {errorMessage && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {errorMessage}
        </p>
      )}
    </section>
  );
}
