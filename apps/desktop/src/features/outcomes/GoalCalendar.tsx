import { useState, type ReactNode } from "react";
import { CalendarDays, ChevronLeft, ChevronRight } from "lucide-react";
import { Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { ExternalCalendarItem, OutcomeRecord } from "../../lib/types";
import { groupExternalItems, useExternalCalendarOverlay } from "./external-calendar";
import { GoalRows, type GoalContext } from "./GoalDashboard";
import {
  dateKey,
  finished,
  late,
  localDate,
  shift,
  timestamp,
  when,
} from "./goal-model";

const modes = ["goDay", "goWeek", "goMonth", "goAgenda"] as const;
type Mode = (typeof modes)[number];

function ExternalEvent({
  item,
  locale,
  showTime,
}: {
  item: ExternalCalendarItem;
  locale: Locale;
  showTime: boolean;
}) {
  const label = translate(locale, "goExternalEvent");
  return (
    <div
      className="go-event"
      data-tone="external"
      data-testid="external-calendar-event"
      title={`${item.title} · ${label}`}
    >
      <CalendarDays size={11} aria-label={label} className="go-event-icon" />
      {showTime && item.start && (
        <time>
          {localDate(item.start).toLocaleTimeString(locale, {
            hour: "numeric",
            minute: "2-digit",
          })}
        </time>
      )}
      {item.title}
    </div>
  );
}

export function GoalCalendar({
  items,
  ctx,
  tools,
  loading = false,
  api,
}: {
  items: OutcomeRecord[];
  ctx: GoalContext;
  tools?: ReactNode;
  loading?: boolean;
  /** Enables the read-only Google Calendar overlay (Settings > Goals). */
  api?: WorkspaceApi | null;
}) {
  const { locale, now, open } = ctx;
  const t = (key: AppMessageKey) => translate(locale, key);
  const [mode, setMode] = useState<Mode>("goMonth");
  const [date, setDate] = useState(now);
  const month = mode === "goMonth";
  const week = mode === "goWeek";
  const first = month ? new Date(date.getFullYear(), date.getMonth(), 1) : date;
  const start = shift(first, -((first.getDay() + 6) % 7));
  const end = new Date(first.getFullYear(), first.getMonth() + 1, 0);
  const length = month
    ? Math.ceil((((first.getDay() + 6) % 7) + end.getDate()) / 7) * 7
    : 7;
  const days = Array.from({ length }, (_, i) => shift(start, i));
  const move = (d: number) =>
    setDate(
      month
        ? new Date(date.getFullYear(), date.getMonth() + d, 1)
        : shift(date, d * (week ? 7 : 1)),
    );
  const dates = new Map<string, OutcomeRecord[]>();
  for (const o of items
    .filter((o) => !!when(o))
    .sort((a, b) => timestamp(a) - timestamp(b))) {
    const day = dateKey(localDate(when(o)));
    if (!dates.has(day)) dates.set(day, []);
    dates.get(day)!.push(o);
  }
  const agenda = mode === "goAgenda";
  const [rangeFrom, rangeTo] = agenda
    ? [shift(now, -7), shift(now, 60)]
    : month || week
      ? [start, shift(start, length)]
      : [shift(date, 0), shift(date, 1)];
  const overlay = useExternalCalendarOverlay(api, rangeFrom, rangeTo);
  const externalByDay = groupExternalItems(overlay.items);
  const groupKeys = agenda
    ? [...new Set([...dates.keys(), ...externalByDay.keys()])].sort()
    : [dateKey(date)];
  const groups = groupKeys
    .map((key) => [key, dates.get(key) ?? [], externalByDay.get(key) ?? []] as const)
    .filter(([, records, externals]) => !agenda || records.length + externals.length > 0);
  const fmt = (d: Date, options: Intl.DateTimeFormatOptions) =>
    d.toLocaleDateString(locale, options);
  const year = (d: Date) => fmt(d, { year: "numeric" });
  const last = shift(start, 6);
  const [title, subtitle] = week
    ? [
        [start, last]
          .map((d) => fmt(d, { month: "short", day: "numeric" }))
          .join(" – "),
        [...new Set([year(start), year(last)])].join(" – "),
      ]
    : month
      ? [fmt(date, { month: "long" }), year(date)]
      : [
          fmt(date, { month: "long", day: "numeric" }),
          `${fmt(date, { weekday: "long" })} · ${year(date)}`,
        ];
  const showDay = (d: Date) => {
    setDate(d);
    setMode("goDay");
  };
  return (
    <section className="go-calendar">
      <div className="go-tools" data-view="goalCalendar">
        {!agenda && (
          <>
            <h2 className="go-period">
              {title}
              <span>{subtitle}</span>
            </h2>
            <div className="go-controls">
              <button
                className="go-link"
                aria-label={t("goPrev")}
                onClick={() => move(-1)}
              >
                <ChevronLeft size={16} />
              </button>
              <button className="go-today" onClick={() => setDate(now)}>
                {t("goToday")}
              </button>
              <button
                className="go-link"
                aria-label={t("goNext")}
                onClick={() => move(1)}
              >
                <ChevronRight size={16} />
              </button>
            </div>
          </>
        )}
        <div className="go-toggle">
          {modes.map((k) => (
            <button
              key={k}
              aria-pressed={mode === k}
              onClick={() => setMode(k)}
            >
              {t(k)}
            </button>
          ))}
        </div>
        {tools}
      </div>
      {overlay.unavailable && (
        <p className="go-external-unavailable" role="status" data-testid="external-calendar-unavailable">
          {t("goExternalUnavailable")}: {overlay.unavailable}
        </p>
      )}
      {loading ? (
        <Spinner size={18} />
      ) : month || week ? (
        <div className="go-grid" data-week={week}>
          {days.slice(0, 7).map((d) => (
            <div className="go-dow" key={d.getDay()}>
              {d.toLocaleDateString(locale, { weekday: "short" })}
            </div>
          ))}
          {days.map((d) => {
            const key = dateKey(d);
            const events = dates.get(key) ?? [];
            const externals = externalByDay.get(key) ?? [];
            const limit = month ? 3 : Infinity;
            const shownExternals = externals.slice(0, Math.max(0, limit - events.length));
            const hidden = events.length + externals.length - Math.min(limit, events.length + externals.length);
            const current = key === dateKey(now);
            return (
              <div
                className="go-cell"
                key={key}
                data-other={month && d.getMonth() !== date.getMonth()}
              >
                <button
                  className="go-day"
                  aria-label={d.toLocaleDateString(locale, {
                    dateStyle: "full",
                  })}
                  aria-current={current ? "date" : undefined}
                  onClick={() => showDay(d)}
                >
                  {d.getDate()}
                </button>
                {events.slice(0, month ? 3 : undefined).map((o) => (
                  <button
                    key={o.id}
                    title={o.title}
                    className="go-event"
                    data-tone={
                      finished(o) ? "muted" : late(o, now) ? "danger" : "info"
                    }
                    onClick={() => open(o.id)}
                  >
                    {week && when(o).length > 10 && (
                      <time>
                        {localDate(when(o)).toLocaleTimeString(locale, {
                          hour: "numeric",
                          minute: "2-digit",
                        })}
                      </time>
                    )}
                    {o.title}
                  </button>
                ))}
                {shownExternals.map((item) => (
                  <ExternalEvent key={item.id} item={item} locale={locale} showTime={week} />
                ))}
                {month && hidden > 0 && (
                  <button className="go-link" onClick={() => showDay(d)}>
                    +{hidden} {t("goMore")}
                  </button>
                )}
              </div>
            );
          })}
        </div>
      ) : groups.length ? (
        groups.map(([key, records, externals]) => (
          <section className="go-section" key={key}>
            {agenda && (
              <h3>
                {localDate(key).toLocaleDateString(locale, {
                  dateStyle: "full",
                })}
              </h3>
            )}
            {externals.length > 0 && (
              <div className="go-external-list">
                {externals.map((item) => (
                  <ExternalEvent key={item.id} item={item} locale={locale} showTime />
                ))}
              </div>
            )}
            {records.length ? (
              <GoalRows items={records} ctx={ctx} />
            ) : externals.length ? null : (
              <p className="go-empty">{t("goNoDates")}</p>
            )}
          </section>
        ))
      ) : (
        <p className="go-empty">{t("goNoDates")}</p>
      )}
    </section>
  );
}
