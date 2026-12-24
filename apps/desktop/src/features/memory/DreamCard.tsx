import { useEffect, useState } from "react";
import { Moon, Play } from "lucide-react";
import { Button, SegmentedControl, Switch, Tooltip } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { subscribeMemoryRefresh } from "../../lib/memory-events";
import type { Locale } from "../../lib/theme";
import type { BotDream, BotDreamApplyMode, BotMemoryCurationView } from "../../lib/types";

const HHMM_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/;

export function formatDreamTime(iso: string, timeZone: string | undefined, locale: Locale): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  try {
    return new Intl.DateTimeFormat(locale, {
      ...(timeZone ? { timeZone } : {}),
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }).format(date);
  } catch {
    return date.toISOString().slice(5, 16).replace("T", " ");
  }
}

/** Count applied / proposed edits of a dream for compact summaries. */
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

  const [curation, setCuration] = useState<BotMemoryCurationView | null>(null);
  const [timeDraft, setTimeDraft] = useState("03:00");
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<"save" | "run" | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.getBotMemoryCuration) {
      setLoading(false);
      return;
    }
    let active = true;
    const load = async () => {
      try {
        const next = await api.getBotMemoryCuration!(botId);
        if (!active) return;
        setCuration(next);
        setTimeDraft(next.scheduleTime || "03:00");
        setError(null);
      } catch {
        if (active) setError(t("memoryCurationLoadFailed"));
      } finally {
        if (active) setLoading(false);
      }
    };
    setLoading(true);
    setCuration(null);
    setError(null);
    void load();

    let timer: ReturnType<typeof setTimeout> | undefined;
    const unsub = subscribeMemoryRefresh((id) => {
      if (id !== null && id !== botId) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => void load(), 50);
    });
    const onFocus = () => void load();
    window.addEventListener("focus", onFocus);
    return () => {
      active = false;
      if (timer) clearTimeout(timer);
      unsub();
      window.removeEventListener("focus", onFocus);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, botId]);

  const save = async (patch: {
    enabled?: boolean;
    scheduleTime?: string;
    applyMode?: BotDreamApplyMode;
  }) => {
    if (busy || !api?.updateBotMemoryCuration) return;
    setBusy("save");
    setError(null);
    try {
      const updated = await api.updateBotMemoryCuration(botId, patch);
      setCuration(updated);
      setTimeDraft(updated.scheduleTime || "03:00");
    } catch {
      setError(t("memoryCurationSaveFailed"));
    } finally {
      setBusy(null);
    }
  };

  const runNow = async () => {
    if (busy || !api?.runBotMemoryCuration) return;
    setBusy("run");
    setError(null);
    try {
      const res = await api.runBotMemoryCuration(botId);
      setCuration(res.curation);
      setTimeDraft(res.curation.scheduleTime || "03:00");
      if (res.status === "completed" || res.status === "partial") {
        onMemoriesChanged?.();
      }
    } catch (err) {
      const status =
        err && typeof err === "object" && "status" in err
          ? (err as { status?: number }).status
          : undefined;
      setError(
        status === 409 ? t("memoryCurationAlreadyRunning") : t("memoryCurationStartFailed"),
      );
    } finally {
      setBusy(null);
    }
  };

  const running =
    busy === "run" ||
    Boolean(curation?.activeRunId) ||
    curation?.lastStatus === "queued" ||
    curation?.lastStatus === "running";
  const applyMode: BotDreamApplyMode = curation?.applyMode ?? "auto";
  const pendingId = curation?.pendingReviewRunId ?? null;

  const statusText = (() => {
    if (loading) return t("memoryCurationLoading");
    if (!curation) return null;
    if (running) return t("memoryCurationRunningStatus");
    if (curation.lastStatus === "deferred") return t("memoryCurationLastDeferred");
    const lastDream = curation.lastDream ?? null;
    if (curation.lastRunAt) {
      const time = formatDreamTime(curation.lastRunAt, curation.timeZone, locale);
      if (curation.lastStatus === "skipped") {
        if (curation.lastSkipReason === "awaiting_review") {
          return tv("dreamSkippedAwaitingReview", { time });
        }
        return curation.lastSkipReason === "no_new_material" ||
          curation.lastSkipReason === "no_changes_since_last_curation" ||
          curation.lastSkipReason === "no_active_facts" ||
          curation.lastSkipReason === "no_memory_changes"
          ? tv("memoryCurationLastSkippedNoChange", { time })
          : tv("memoryCurationLastSkipped", { time });
      }
      if (
        (curation.lastStatus === "completed" || curation.lastStatus === "partial") &&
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
        return curation.lastStatus === "partial" || lastDream.status === "partial"
          ? `${base} · ${t("dreamStatusPartial")}`
          : base;
      }
      if (curation.lastStatus === "completed") return tv("memoryCurationLastCompleted", { time });
      if (curation.lastStatus === "partial") return tv("memoryCurationLastPartial", { time });
      if (curation.lastStatus === "failed") return tv("memoryCurationLastFailed", { time });
      if (curation.lastStatus === "cancelled") return tv("memoryCurationLastCancelled", { time });
    }
    if (curation.enabled) {
      return tv("memoryCurationScheduled", {
        time: curation.scheduleTime,
        timeZone: curation.timeZone,
      });
    }
    return t("memoryCurationOff");
  })();

  const controlsDisabled = loading || !curation || busy === "save";
  const showScheduleRow = curation?.enabled ?? true;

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
            checked={curation?.enabled ?? true}
            disabled={controlsDisabled}
            onCheckedChange={(checked) => void save({ enabled: checked })}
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
          disabled={loading || !curation || running || busy === "save"}
          onClick={() => void runNow()}
          data-testid="dream-now-btn"
        >
          <Play size={12} />
          {running ? t("memoryCurationRunningBtn") : t("memoryCurationRunNow")}
        </Button>
      </div>

      {showScheduleRow && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
          <label className="flex items-center gap-1.5 text-caption text-[var(--text-secondary)]">
            <span>{t("memoryCurationTime")}</span>
            <input
              type="time"
              aria-label={t("memoryCurationTime")}
              value={timeDraft}
              disabled={controlsDisabled || !curation?.enabled}
              onChange={(e) => {
                const val = e.target.value;
                setTimeDraft(val);
                if (curation && HHMM_PATTERN.test(val) && val !== curation.scheduleTime) {
                  void save({ scheduleTime: val });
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
                if (!controlsDisabled && next !== applyMode) void save({ applyMode: next });
              }}
              options={[
                { value: "auto", label: t("dreamApplyModeAuto"), disabled: controlsDisabled },
                { value: "review", label: t("dreamApplyModeReview"), disabled: controlsDisabled },
              ]}
            />
          </div>
        </div>
      )}

      {pendingId && (
        <div
          className="flex items-center justify-between gap-2 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-2.5 py-1"
          data-testid="dream-pending-review"
        >
          <span className="flex items-center gap-1.5 text-caption text-[var(--text-primary)]">
            <span className="size-1.5 shrink-0 rounded-full bg-[var(--accent)]" />
            {t("dreamPendingReviewBanner")}
          </span>
          {onOpenDream && (
            <Button variant="ghost" size="sm" onClick={() => onOpenDream(pendingId)}>
              {t("dreamPendingReviewAction")}
            </Button>
          )}
        </div>
      )}

      {error && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {error}
        </p>
      )}
    </section>
  );
}
