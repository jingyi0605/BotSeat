// Inspector "Activity" tab: the bot's scheduled tasks up front, its run log folded into a
// disclosure row at the bottom (opened automatically when a run is focused from chat).
import { useCallback, useEffect, useState } from "react";
import { CalendarClock, ChevronRight, Plus } from "lucide-react";
import { IconButton, Spinner } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type { ActivityLogTask, BotRoutine, BotSummary, InspectorTarget } from "../../lib/types";
import { BotActivityLog } from "../activity/BotActivityLog";
import { describeRoutineEventSummary } from "./routine-triggers";

const RUN_COUNT_POLL_MS = 15_000;

type Vars = Record<string, string | number>;

function weekdayName(day: number, locale: Locale): string {
  // 2023-01-01 is a Sunday, matching cron's 0 = Sunday.
  return new Date(2023, 0, 1 + (day % 7)).toLocaleDateString(locale, { weekday: "short" });
}

/** Human description of a 5/6-field cron expression; unusual shapes fall back to the raw text. */
export function describeCron(
  expr: string,
  locale: Locale,
  tv: (key: AppMessageKey, vars: Vars) => string,
): string {
  const parts = expr.trim().split(/\s+/);
  const fields = parts.length === 6 ? parts.slice(1) : parts;
  if (fields.length !== 5) return expr;
  const [min, hour, dom, mon, dow] = fields as [string, string, string, string, string];
  if (!/^\d+$/.test(min) || !/^\d+$/.test(hour) || mon !== "*") return expr;
  const time = new Date(2000, 0, 1, Number(hour), Number(min)).toLocaleTimeString(locale, {
    hour: "numeric",
    minute: "2-digit",
  });
  const anyDom = dom === "*" || dom === "?";
  const anyDow = dow === "*" || dow === "?";
  if (anyDom && anyDow) return tv("routineDaily", { time });
  if (anyDom) {
    const upper = dow.toUpperCase();
    if (upper === "1-5" || upper === "MON-FRI") return tv("routineWeekdays", { time });
    if (["0,6", "6,0", "6,7", "SAT,SUN", "SUN,SAT"].includes(upper)) {
      return tv("routineWeekends", { time });
    }
    if (/^[0-7](,[0-7])*$/.test(dow)) {
      const days = dow
        .split(",")
        .map((d) => weekdayName(Number(d), locale))
        .join(locale === "zh-CN" ? "、" : ", ");
      return tv("routineWeekly", { days, time });
    }
    return expr;
  }
  if (/^\d+$/.test(dom) && anyDow) return tv("routineMonthly", { day: dom, time });
  return expr;
}

export function describeRoutineSchedule(
  routine: BotRoutine,
  locale: Locale,
  tv: (key: AppMessageKey, vars: Vars) => string,
): string {
  const eventSummary = describeRoutineEventSummary(routine.triggerConfig, locale);
  if (routine.scheduleKind === "event") {
    return eventSummary || tv("routineEvent", {});
  }
  const timePart =
    routine.scheduleKind === "interval"
      ? (() => {
          const secs = routine.intervalSeconds ?? 0;
          if (secs > 0 && secs % 86_400 === 0) return tv("routineEveryDays", { n: secs / 86_400 });
          if (secs > 0 && secs % 3_600 === 0) return tv("routineEveryHours", { n: secs / 3_600 });
          return tv("routineEveryMinutes", { n: Math.max(1, Math.round(secs / 60)) });
        })()
      : routine.cronExpressions.map((expr) => describeCron(expr, locale, tv)).join(" · ");
  return eventSummary ? [timePart, eventSummary].filter(Boolean).join(" · ") : timePart;
}

function RoutineList({
  api,
  target,
  locale,
  refreshSeq = 0,
  onOpenRoutine,
}: {
  api: WorkspaceApi | null;
  target: InspectorTarget;
  locale: Locale;
  refreshSeq?: number;
  onOpenRoutine?: (routineId: string | null) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = useCallback(
    (key: AppMessageKey, vars: Vars) => translateVars(locale, key, vars),
    [locale],
  );
  const group = target.kind === "group";
  const id = target.id;
  const [routines, setRoutines] = useState<BotRoutine[] | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setRoutines(null);
    setFailed(false);
    const request = group ? api?.listGroupRoutines?.(id) : api?.listBotRoutines?.(id);
    if (!request) {
      setRoutines([]);
      return;
    }
    let cancelled = false;
    request
      .then((list) => {
        if (!cancelled) setRoutines(list);
      })
      .catch(() => {
        if (!cancelled) {
          setFailed(true);
          setRoutines([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [api, group, id, refreshSeq]);

  return (
    <section className="pt-5" data-testid="inspector-routines">
      <div className="mb-1.5 flex items-center justify-between">
        <h3 className="bs-inspector-section-title !mb-0">{t("inspectorRoutinesTitle")}</h3>
        {onOpenRoutine && (
          <IconButton
            label={t("inspectorNewRoutine")}
            size="sm"
            onClick={() => onOpenRoutine(null)}
            data-testid="inspector-new-routine-btn"
          >
            <Plus size={14} strokeWidth={1.8} />
          </IconButton>
        )}
      </div>
      {routines === null ? (
        <div className="flex justify-center py-4 text-[var(--text-tertiary)]">
          <Spinner size={14} />
        </div>
      ) : routines.length === 0 ? (
        <p className="py-2 text-caption leading-relaxed text-[var(--text-tertiary)]">
          {failed ? t("inspectorRoutinesLoadFailed") : t("inspectorRoutinesEmpty")}
        </p>
      ) : (
        <ul className="space-y-0.5">
          {routines.map((routine) => {
            const content = (
              <>
                <span className="bs-inspector-routine-icon" aria-hidden="true">
                  <CalendarClock strokeWidth={1.8} />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-body-sm font-medium text-[var(--text-primary)]">
                    {routine.name}
                  </span>
                  <span className="block truncate text-caption text-[var(--text-tertiary)]">
                    {[
                      describeRoutineSchedule(routine, locale, tv),
                      routine.enabled ? null : t("routinePaused"),
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </span>
              </>
            );
            return (
              <li
                key={routine.id}
                className={onOpenRoutine ? undefined : "bs-inspector-routine"}
                data-paused={routine.enabled ? undefined : ""}
              >
                {onOpenRoutine ? (
                  <button
                    type="button"
                    onClick={() => onOpenRoutine(routine.id)}
                    className="bs-inspector-routine w-full rounded-[var(--radius-md)] px-1.5 text-left transition-colors hover:bg-[var(--bg-surface-subtle)]"
                    data-paused={routine.enabled ? undefined : ""}
                  >
                    {content}
                  </button>
                ) : (
                  content
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

const isLive = (status: string) => status === "running" || status === "queued";

export interface InspectorActivityProps {
  api: WorkspaceApi | null;
  target: InspectorTarget;
  bots: BotSummary[];
  locale: Locale;
  focusRunId: string | null;
  focusSeq: number;
  /** Run log disclosure state, owned by the inspector so it survives tab switches. */
  logOpen: boolean;
  onLogOpenChange: (open: boolean) => void;
  routinesRefreshSeq?: number;
  onOpenRoutine?: (routineId: string | null) => void;
}

export function InspectorActivity({
  api,
  target,
  bots,
  locale,
  focusRunId,
  focusSeq,
  logOpen,
  onLogOpenChange,
  routinesRefreshSeq = 0,
  onOpenRoutine,
}: InspectorActivityProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const group = target.kind === "group";
  const id = target.id;
  const [stats, setStats] = useState<{ total: number; live: number } | null>(null);

  const onTasks = useCallback((tasks: ActivityLogTask[]) => {
    setStats({ total: tasks.length, live: tasks.filter((x) => isLive(x.status)).length });
  }, []);

  useEffect(() => {
    setStats(null);
  }, [id]);

  // Keep the collapsed row's count fresh; the open log reports its own polls via `onTasks`.
  useEffect(() => {
    if (!api || logOpen) return;
    let cancelled = false;
    const load = () =>
      (group ? api.getGroupActivityTasks?.(id) : api.getBotActivityTasks?.(id))
        ?.then((tasks) => {
          if (!cancelled) onTasks(tasks);
        })
        .catch(() => {
          /* keep the last count */
        });
    void load();
    const timer = window.setInterval(() => void load(), RUN_COUNT_POLL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [api, group, id, logOpen, onTasks]);

  return (
    <div className={cn("flex flex-1 flex-col", logOpen && "min-h-0")}>
      {/* Opening the run log folds the scheduled tasks away so the log starts right under the
          tab switcher; nothing above the tabs moves and records scroll inside the log container. */}
      {!logOpen && (
        <RoutineList
          api={api}
          target={target}
          locale={locale}
          refreshSeq={routinesRefreshSeq}
          onOpenRoutine={onOpenRoutine}
        />
      )}

      <section
        className={cn("pt-4", logOpen ? "flex min-h-0 flex-1 flex-col" : "mt-auto")}
        data-testid="inspector-run-log-section"
      >
        <div className="h-px shrink-0 bg-[var(--border-hairline)]" aria-hidden="true" />
        <button
          type="button"
          className="bs-inspector-disclosure shrink-0"
          aria-expanded={logOpen}
          data-testid="inspector-run-log-toggle"
          onClick={() => onLogOpenChange(!logOpen)}
        >
          <span className="text-[12.5px]">{t("inspectorRunLog")}</span>
          {stats && stats.live > 0 && (
            <span className="bs-inspector-live-dot" aria-label={t("alogStatusRunning")} />
          )}
          <span className="ml-auto text-caption tabular-nums text-[var(--text-tertiary)]">
            {stats ? stats.total : ""}
          </span>
          <ChevronRight className="bs-inspector-disclosure-chevron" strokeWidth={1.8} />
        </button>
        {logOpen && (
          <div className="bs-inspector-run-log-scroll" data-testid="inspector-run-log-scroll">
            <BotActivityLog
              api={api}
              target={target}
              bots={bots}
              locale={locale}
              focusRunId={focusRunId}
              focusSeq={focusSeq}
              onTasksChange={onTasks}
            />
          </div>
        )}
      </section>
    </div>
  );
}
