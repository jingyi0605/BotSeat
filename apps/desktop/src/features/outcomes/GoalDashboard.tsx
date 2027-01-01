import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import {
  CalendarDays,
  Check,
  CheckCheck,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  CircleCheck,
  CirclePlay,
  FileText,
  Inbox,
  Play,
  Target,
  type LucideIcon,
} from "lucide-react";
import { translate, type AppMessageKey } from "../../i18n";
import type { BotSummary, OutcomeRecord } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import {
  dateKey,
  displayDate,
  finished,
  type groupGoals,
  isGoal,
  late,
  localDate,
  needsApproval,
  shift,
  status,
  timestamp,
  when,
  type GoalTab,
  type RecordScope,
} from "./goal-model";
import { PluginCards, type PluginActivity } from "./PluginActivity";
import { OutcomeActions } from "./OutcomeActions";
import type { OutcomeCommand } from "../../lib/outcome-wire";

export interface GoalContext {
  locale: Locale;
  bots: BotSummary[];
  all: OutcomeRecord[];
  byId: Map<string, OutcomeRecord>;
  childCounts: Map<string, number>;
  now: Date;
  open: (id: string) => void;
  disabled: boolean;
  send: (item: OutcomeRecord, command: OutcomeCommand) => Promise<boolean>;
  saveDue: (item: OutcomeRecord, value: string) => Promise<boolean>;
}
const owner = (o: OutcomeRecord, ctx: GoalContext) =>
  ctx.bots.find((b) => b.id === o.raw?.botId)?.name || o.ownerBotName;

export function Heading({
  label,
  count,
  children,
}: {
  label: string;
  count: number;
  children?: ReactNode;
}) {
  return (
    <div className="go-heading">
      <h2>
        {label}
        <span>{count}</span>
      </h2>
      {children}
    </div>
  );
}

export function GoalRows({
  items,
  ctx,
  upcoming = false,
}: {
  items: OutcomeRecord[];
  ctx: GoalContext;
  upcoming?: boolean;
}) {
  const {
    now,
    locale,
    open,
    byId,
    childCounts,
    disabled,
    send,
    saveDue,
    bots,
  } = ctx;
  const t = (k: AppMessageKey) => translate(locale, k);
  return (
    <ul className="go-rows">
      {items.map((o) => {
        const date = when(o);
        const overdue = late(o, now);
        const todo = o.raw?.kind === "todo";
        const canComplete = todo && ["open", "waiting"].includes(o.status);
        const parent = o.raw?.parentOutcomeId
          ? byId.get(o.raw.parentOutcomeId)
          : undefined;
        const children = childCounts.get(o.id) ?? 0;
        const name = owner(o, ctx);
        const label =
          overdue && todo
            ? "goLate"
            : upcoming
              ? "goSoon"
              : canComplete && date && timestamp(o) < shift(now, 1).getTime()
                ? "goDueToday"
                : status(o);
        const relative =
          date && dateKey(localDate(date)) === dateKey(now)
            ? t("goToday")
            : date && dateKey(localDate(date)) === dateKey(shift(now, 1))
              ? t("goTomorrow")
              : "";
        const tone =
          overdue && todo
            ? "danger"
            : finished(o)
              ? "muted"
              : needsApproval(o)
                ? "warm"
                : "info";
        const day = date ? localDate(date) : undefined;
        const clock =
          date && date.length > 10
            ? day!.toLocaleTimeString(locale, {
                hour: "2-digit",
                minute: "2-digit",
                hour12: false,
              })
            : "";
        return (
          <li key={o.id} className="go-row" data-upcoming={upcoming}>
            {upcoming && day && (
              <span
                className="go-chip"
                aria-hidden
                data-today={relative === t("goToday") || undefined}
              >
                <small>{day.toLocaleDateString(locale, { month: "short" })}</small>
                <b>{day.getDate()}</b>
              </span>
            )}
            <div className="go-row-content">
              <div className="go-row-heading">
                {(!upcoming || tone !== "info") && (
                  <span className="go-tag" data-tone={tone}>
                    {t(label)}
                  </span>
                )}
                <button
                  className="go-title"
                  title={o.title}
                  onClick={() => open(o.id)}
                >
                  {o.title}
                </button>
              </div>
              <div className="go-meta">
                {upcoming && date && (
                  <time
                    className="go-when"
                    dateTime={date}
                    title={displayDate(date, locale)}
                  >
                    {[
                      relative ||
                        day!.toLocaleDateString(locale, { weekday: "long" }),
                      clock,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </time>
                )}
                {overdue && !todo && (
                  <span className="go-tag" data-tone="danger">
                    {t("goLate")}
                  </span>
                )}
                {o.raw?.urgency === "high" && (
                  <span className="go-tag" data-tone="danger">
                    {t("goUrgent")}
                  </span>
                )}
                {todo && parent && (
                  <span className="go-tag" data-tone="success">
                    {t("goSubtask")}
                  </span>
                )}
                {parent && (
                  <button
                    className="go-parent"
                    title={parent.title}
                    onClick={() => open(parent.id)}
                  >
                    {t("goParent")} · {parent.title}
                  </button>
                )}
                {children > 0 && (
                  <span className="go-tag" data-tone="success">
                    {children} {t(children === 1 ? "goOneChild" : "goChildren")}
                  </span>
                )}
                {name && <span className="go-owner">{name}</span>}
              </div>
            </div>
            {date && !upcoming && (
              <time
                className="go-date"
                data-overdue={overdue || undefined}
                dateTime={date}
                title={todo ? t("outcomesScheduleLabel") : displayDate(date, locale)}
              >
                {displayDate(date, locale)}
              </time>
            )}
            {upcoming ? (
              <button
                className="go-link"
                onClick={() => open(o.id)}
                aria-label={t("goalMore")}
              >
                <ChevronRight size={16} />
              </button>
            ) : canComplete ? (
              <button
                className="go-action"
                disabled={disabled}
                onClick={() =>
                  void send(o, { path: "actions", action: "complete" })
                }
              >
                <Check size={14} aria-hidden />
                {t("goalDone")}
              </button>
            ) : (
              <button className="go-action" onClick={() => open(o.id)}>
                {needsApproval(o) && <FileText size={13} aria-hidden />}
                {t(needsApproval(o) ? "goReviewPlan" : "goalMore")}
              </button>
            )}
            {todo && !upcoming && (
              <div className="go-todo-actions">
                <OutcomeActions
                  compact
                  item={o}
                  locale={locale}
                  paused={disabled}
                  defaultBotId={
                    (bots.find((b) => b.isPrimary) ?? bots[0])?.id
                  }
                  send={(cmd) => send(o, cmd)}
                  saveDue={(day) => saveDue(o, day)}
                />
              </div>
            )}
          </li>
        );
      })}
    </ul>
  );
}

function GoalCard({ item, ctx }: { item: OutcomeRecord; ctx: GoalContext }) {
  const { locale, open } = ctx;
  const name = owner(item, ctx);
  const description = item.raw?.summary || item.contractSummary;
  const date = when(item) || item.raw?.updatedAt;
  return (
    <button className="go-card" onClick={() => open(item.id)}>
      <span className="go-meta">
        <span
          className="go-tag"
          data-tone={
            finished(item) ? "muted" : late(item, ctx.now) ? "danger" : "info"
          }
        >
          {["running", "executing"].includes(item.status) && (
            <Play size={10} fill="currentColor" />
          )}
          {translate(locale, status(item))}
        </span>
        {name && <span>{name}</span>}
      </span>
      <strong title={item.title}>{item.title}</strong>
      {description && description !== item.title && (
        <span className="go-description">{description}</span>
      )}
      {date && <time dateTime={date}>{displayDate(date, locale)}</time>}
    </button>
  );
}

export function GuidePanel({ locale }: { locale: Locale }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  return (
    <ol className="go-guide">
      {(["goCapture", "goPlan", "goReview"] as const).map((key, i) => (
        <li key={key}>
          <strong>
            <span>{i + 1}</span>
            {t(key)}
          </strong>
          <p>{t(`${key}Help`)}</p>
        </li>
      ))}
    </ol>
  );
}
const UPCOMING_WINDOWS = [
  [7, "goUpcoming7Days", "goUpcoming7DaysShort"],
  [15, "goUpcoming15Days", "goUpcoming15DaysShort"],
  [30, "goUpcoming30Days", "goUpcoming30DaysShort"],
] as const;

type UpcomingWindow = (typeof UPCOMING_WINDOWS)[number][0];

function UpcomingRangeFilter({
  value,
  locale,
  onChange,
}: {
  value: UpcomingWindow;
  locale: Locale;
  onChange: (days: UpcomingWindow) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [open, setOpen] = useState(false);
  const panelId = useId();
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const activeLabel =
    UPCOMING_WINDOWS.find(([days]) => days === value)?.[1] ?? "goUpcoming7Days";

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", handlePointerDown);
    return () => document.removeEventListener("pointerdown", handlePointerDown);
  }, [open]);

  return (
    <div
      ref={rootRef}
      className="go-upcoming-filter"
      onKeyDown={(event) => {
        if (event.key !== "Escape" || !open) return;
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }}
    >
      <div
        className="go-upcoming-filter-panel"
        id={panelId}
        inert={!open}
        aria-hidden={!open}
      >
        <div
          className="go-upcoming-filter-options"
          role="group"
          aria-label={t("goUpcomingRange")}
        >
          {UPCOMING_WINDOWS.map(([days, , optionLabel]) => (
            <button
              key={days}
              type="button"
              aria-pressed={value === days}
              onClick={() => {
                onChange(days);
                setOpen(false);
                triggerRef.current?.focus();
              }}
            >
              {t(optionLabel)}
            </button>
          ))}
        </div>
      </div>
      <button
        ref={triggerRef}
        type="button"
        className="go-link go-upcoming-filter-trigger"
        aria-label={`${t("goUpcomingRange")}: ${t(activeLabel)}`}
        aria-expanded={open}
        aria-controls={panelId}
        onClick={() => setOpen((prev) => !prev)}
      >
        <ChevronLeft size={14} aria-hidden />
        <span>{t(activeLabel)}</span>
      </button>
    </div>
  );
}

export function GoalDashboard({
  ctx,
  groups,
  navigate,
  activity: local = [],
  external,
}: {
  ctx: GoalContext;
  groups: ReturnType<typeof groupGoals>;
  navigate: (tab: GoalTab, scope?: RecordScope) => void;
  external: PluginActivity;
  activity?: Array<{
    id: string;
    title: string;
    bot: string;
    date: string;
    open: () => void;
  }>;
}) {
  const { all, now, locale } = ctx;
  const t = (key: AppMessageKey) => translate(locale, key);
  const [expanded, setExpanded] = useState(false);
  const [history, setHistory] = useState(false);
  const progress = useRef<HTMLElement>(null);
  const [upcomingDays, setUpcomingDays] = useState<UpcomingWindow>(7);
  const [showUpcoming, setShowUpcoming] = useState(false);
  const [showWork, setShowWork] = useState(false);
  const goals = all.filter(isGoal);
  const { goalNeedsMe: attention, goalWork: working } = groups;
  const represented = new Set(
    [...external.running, ...external.attention].map(
      (item) => item.summary.requestRunId,
    ),
  );
  const activity = local.filter((run) => !represented.has(run.id));
  const localCount = working.length + activity.length;
  const workCount = localCount + external.running.length;
  const mixed = activity.length > 0 || external.running.length > 0;
  const attentionCount = attention.length + external.attention.length;
  const externalRecent = external.completed.filter(
    (item) => history || localDate(item.updatedAt) >= shift(now, -7),
  );
  const attending = new Set(attention);
  const upcomingHorizon = shift(now, upcomingDays + 1).getTime();
  const upcoming = all
    .filter(
      (o) =>
        when(o) &&
        !finished(o) &&
        !attending.has(o) &&
        timestamp(o) >= now.getTime() &&
        timestamp(o) < upcomingHorizon,
    )
    .sort((a, b) => timestamp(a) - timestamp(b));
  const completionTime = (o: OutcomeRecord) =>
    Date.parse(o.raw?.acceptedAt || o.raw?.updatedAt || "") || 0;
  const done = all
    .filter((o) => o.status === "accepted" || o.status === "completed")
    .sort((a, b) => completionTime(b) - completionTime(a));
  const recent = history
    ? done
    : done.filter((o) => {
        const date = o.raw?.acceptedAt || o.raw?.updatedAt;
        return !date || localDate(date) >= shift(now, -7);
      });
  const link = (fn: () => void, label: AppMessageKey = "goShowAll") => (
    <button className="go-link" onClick={fn}>
      {t(label)}
      <ChevronRight size={14} />
    </button>
  );
  const metric = (
    key: AppMessageKey,
    Icon: LucideIcon,
    tone: string,
    count: number,
    fn: () => void,
  ) => (
    <button
      onClick={fn}
      data-tone={tone}
      data-attention={key === "goAttention" && count > 0}
    >
      <b>{count}</b>
      <span>{t(key)}</span>
      <i className="go-metric-icon" aria-hidden>
        <Icon size={16} strokeWidth={1.9} />
      </i>
    </button>
  );
  const empty = (key: AppMessageKey, Icon: LucideIcon, tone?: string) => (
    <p className="go-empty" data-tone={tone}>
      <Icon size={18} strokeWidth={1.7} aria-hidden />
      {t(key)}
    </p>
  );
  return (
    <>
      <div role="group" aria-label={t("goSummary")} className="go-metrics">
        {metric("goAttention", Inbox, "warning", attentionCount, () =>
          navigate("goalNeedsMe"),
        )}
        {metric("goalWork", CirclePlay, "info", workCount, () => {
          if (mixed) {
            setShowWork(true);
            progress.current?.scrollIntoView?.({ block: "nearest" });
          } else navigate("goalRecords", "goalWork");
        })}
        {metric(
          "goAccepted",
          CircleCheck,
          "success",
          goals.filter((o) => o.status === "accepted").length,
          () => navigate("goalRecords", "goAccepted"),
        )}
        {metric("goAllGoals", Target, "accent", goals.length, () =>
          navigate("goalRecords", "goAllGoals"),
        )}
      </div>
      <div
        className="go-split"
        data-clear={!attentionCount}
        data-dense={workCount >= 4 && upcoming.length > 0}
      >
        <section className="go-section go-attention">
          <Heading label={t("goAttention")} count={attentionCount}>
            {attentionCount > 5 && link(() => navigate("goalNeedsMe"))}
          </Heading>
          {attention.length > 0 && (
            <GoalRows ctx={ctx} items={attention.slice(0, 5)} />
          )}
          <PluginCards
            ctx={ctx}
            activity={external}
            items={external.attention.slice(0, Math.max(0, 5 - attention.length))}
          />
          {!attentionCount && empty("goNoAttention", CheckCheck, "success")}
        </section>
        <section ref={progress} className="go-section">
          <Heading label={t("goalWork")} count={workCount}>
            {mixed
              ? workCount > 5 &&
                link(
                  () => setShowWork(!showWork),
                  showWork ? "goCollapse" : "goShowAll",
                )
              : link(() => navigate("goalRecords", "goalWork"))}
          </Heading>
          {localCount > 0 && (
            <div className="go-cards">
              {working.slice(0, showWork ? undefined : 5).map((item) => (
                <GoalCard key={item.id} item={item} ctx={ctx} />
              ))}
              {activity
                .slice(
                  0,
                  showWork ? undefined : Math.max(0, 5 - working.length),
                )
                .map((a) => (
                  <button key={a.id} className="go-card" onClick={a.open}>
                    <span className="go-meta">
                      <span className="go-tag" data-tone="info">
                        <Play size={10} fill="currentColor" />
                        {t("goalWork")}
                      </span>
                      {a.bot}
                    </span>
                    <strong>{a.title}</strong>
                    <time dateTime={a.date}>{displayDate(a.date, locale)}</time>
                  </button>
                ))}
            </div>
          )}
          <PluginCards
            ctx={ctx}
            activity={external}
            items={
              showWork
                ? external.running
                : external.running.slice(0, Math.max(0, 5 - localCount))
            }
          />
          {!workCount && empty("goNoWork", CirclePlay)}
        </section>
        <section className="go-section go-upcoming">
          <Heading label={t("goUpcoming")} count={upcoming.length}>
            <UpcomingRangeFilter
              value={upcomingDays}
              locale={locale}
              onChange={(days) => {
                setUpcomingDays(days);
                setShowUpcoming(false);
              }}
            />
          </Heading>
          {upcoming.length ? (
            <>
              <GoalRows
                ctx={ctx}
                upcoming
                items={showUpcoming ? upcoming : upcoming.slice(0, 5)}
              />
              {upcoming.length > 5 && (
                <div className="go-upcoming-more">
                  {link(
                    () => setShowUpcoming(!showUpcoming),
                    showUpcoming ? "goCollapse" : "goShowAll",
                  )}
                </div>
              )}
            </>
          ) : (
            empty("goNoDates", CalendarDays)
          )}
        </section>
      </div>
      <section className="go-section go-recent-section" data-expanded={expanded}>
        <Heading
          label={t("goRecent")}
          count={recent.length + externalRecent.length}
        >
          <div className="go-recent">
            <button
              className="go-link"
              aria-pressed={history}
              onClick={() => {
                setHistory(!history);
                setExpanded(true);
              }}
            >
              {t("goHistory")}
            </button>
            <button
              className="go-link"
              aria-expanded={expanded}
              onClick={() => setExpanded(!expanded)}
            >
              {t(expanded ? "goCollapse" : "goExpand")}
              <ChevronDown size={14} />
            </button>
          </div>
        </Heading>
        {expanded && (
          <>
            {recent.length > 0 && <GoalRows items={recent} ctx={ctx} />}
            <PluginCards ctx={ctx} activity={external} items={externalRecent} />
            {!recent.length &&
              !externalRecent.length &&
              empty("goNoRecent", CircleCheck)}
          </>
        )}
      </section>
    </>
  );
}
