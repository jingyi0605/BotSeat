import { useEffect, useState } from "react";
import { Calendar, CalendarClock, Copy, Play } from "lucide-react";
import { Badge, Button, Card, Spinner, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, CalendarFeedConfig, RoutineRecord } from "../../lib/types";

export interface RoutinesViewProps {
  api: WorkspaceApi | null;
  bots?: BotSummary[];
  locale?: Locale;
  enterprisePaused: boolean;
}

export function RoutinesView({ api, bots, locale = "zh-CN", enterprisePaused }: RoutinesViewProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [routines, setRoutines] = useState<RoutineRecord[]>([]);
  const [calendar, setCalendar] = useState<CalendarFeedConfig | null>(null);
  const [loading, setLoading] = useState(false);
  const [error,setError] = useState("");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    if (!api) return;
    let cancelled = false;
    setLoading(true);
    void api
      .listRoutines(bots)
      .then((res) => {
        if (!cancelled) {
          setRoutines(res.routines);
          setCalendar(res.calendar);
        }
      })
      .catch(e=>{if(!cancelled)setError(String(e));})
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [api,bots]);

  const replaceRoutine = (updated: RoutineRecord) => {
    setRoutines((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
  };

  const copyText = (key: string, val: string) => {
    void navigator.clipboard?.writeText(val).catch(() => {});
    setCopiedKey(key);
    setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1500);
  };

  if (loading && routines.length === 0) {
    return (
      <div className="flex-1 flex items-center justify-center gap-2 text-body-sm text-[var(--text-secondary)]">
        <Spinner size={16} />
        <span>{t("routinesLoading")}</span>
      </div>
    );
  }

  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-5">
      <div className="max-w-[920px] mx-auto space-y-5">
        <div className="flex items-center gap-2">
          <CalendarClock className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
          <h2 className="text-h1 text-[var(--text-primary)]">{t("routinesTitle")}</h2>
        </div>

        {error && <p role="alert">{error}</p>}
        <div className="space-y-3">
          {routines.map((rt) => (
            <Card key={rt.id} className="p-4 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-h3 text-[var(--text-primary)]">{rt.name}</span>
                    <Badge tone="neutral" size="sm">
                      {rt.triggerKind.toUpperCase()}
                    </Badge>
                    <code
                      className="text-caption font-mono px-1.5 py-0.5 rounded-[var(--radius-xs)] text-[var(--text-secondary)]"
                      style={{ background: "var(--inline-code-bg)" }}
                    >
                      {rt.scheduleExpr}
                    </code>
                  </div>
                  <div className="text-caption text-[var(--text-tertiary)] tabular-nums">
                    {t("routinesOwnerPrefix")} {rt.botName} · {t("routinesLastRunPrefix")}{" "}
                    {rt.lastRunAt}
                  </div>
                </div>

                <div className="flex items-center gap-2.5">
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={enterprisePaused}
                    leftIcon={<Play strokeWidth={1.75} />}
                    onClick={() => {
                      if (!api) return;
                      void api.testRunRoutine(rt.id,rt).then(replaceRoutine).catch(e=>setError(String(e)));
                    }}
                  >
                    {t("routinesTestRunBtn")}
                  </Button>
                  <Switch
                    checked={rt.enabled}
                    disabled={enterprisePaused}
                    ariaLabel={`${t("routinesEnableAriaPrefix")} ${rt.name}`}
                    onCheckedChange={(checked) => {
                      if (!api) return;
                      void api.toggleRoutine(rt.id, checked,rt).then(replaceRoutine).catch(e=>setError(String(e)));
                    }}
                  />
                </div>
              </div>

              {rt.history.length > 0 && (
                <div className="pt-2 border-t border-[var(--border-hairline)] space-y-1">
                  {rt.history.slice(0, 3).map((h) => (
                    <div
                      key={h.id}
                      className="flex items-center justify-between gap-2 text-caption text-[var(--text-secondary)] tabular-nums"
                    >
                      <span className="truncate">
                        <Badge tone={h.status === "success" ? "success" : "danger"} size="sm" dot className="mr-2">
                          {h.status}
                        </Badge>
                        {h.summary}
                      </span>
                      <span className="text-[var(--text-tertiary)] shrink-0">{h.ranAt}</span>
                    </div>
                  ))}
                </div>
              )}
            </Card>
          ))}
        </div>

        {/* CalDAV / iCalendar Subscription Panel */}
        {calendar && (
          <Card className="p-5 space-y-3" data-testid="caldav-subscription-card">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-h2 text-[var(--text-primary)]">
                <Calendar className="w-4 h-4 text-[var(--status-info-fg)]" strokeWidth={1.75} />
                <span>{t("routinesCalendarTitle")}</span>
              </div>
              <Badge tone={calendar.enabled ? "success" : "neutral"} dot>
                {t("routinesLastSyncPrefix")} {calendar.lastSyncedAt}
              </Badge>
            </div>
            <div className="space-y-2 text-body-sm">
              {[
                { key: "ical", label: t("routinesIcalLabel"), url: calendar.icalUrl },
                { key: "caldav", label: t("routinesCaldavLabel"), url: calendar.caldavUrl },
              ].map((row) => (
                <div
                  key={row.key}
                  className="p-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex items-center justify-between gap-2"
                >
                  <div className="min-w-0">
                    <div className="text-micro text-[var(--text-tertiary)]">{row.label}</div>
                    <div className="text-caption font-mono text-[var(--text-primary)] truncate">
                      {row.url}
                    </div>
                  </div>
                  <Button
                    variant="secondary"
                    size="xs"
                    leftIcon={<Copy strokeWidth={1.75} />}
                    onClick={() => copyText(row.key, row.url)}
                  >
                    {copiedKey === row.key ? t("copied") : t("copy")}
                  </Button>
                </div>
              ))}
            </div>
          </Card>
        )}
      </div>
    </div>
  );
}
