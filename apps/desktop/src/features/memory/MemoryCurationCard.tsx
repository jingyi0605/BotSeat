import { useEffect, useState } from "react";
import { Play, Sparkles } from "lucide-react";
import { Button, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { subscribeMemoryRefresh } from "../../lib/memory-events";
import type { Locale } from "../../lib/theme";
import type { BotMemoryCurationView } from "../../lib/types";

const HHMM_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/;

function formatShortDateTime(iso: string, timeZone: string, locale: Locale): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  try {
    return new Intl.DateTimeFormat(locale, {
      timeZone,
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

export interface MemoryCurationCardProps {
  api: WorkspaceApi | null;
  botId: string;
  locale: Locale;
}

export function MemoryCurationCard({ api, botId, locale }: MemoryCurationCardProps) {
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

  const save = async (patch: { enabled?: boolean; scheduleTime?: string }) => {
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

  const statusText = (() => {
    if (loading) return t("memoryCurationLoading");
    if (!curation) return null;
    if (running) return t("memoryCurationRunningStatus");
    if (curation.lastStatus === "deferred") return t("memoryCurationLastDeferred");
    if (curation.lastRunAt) {
      const time = formatShortDateTime(curation.lastRunAt, curation.timeZone, locale);
      if (curation.lastStatus === "completed") return tv("memoryCurationLastCompleted", { time });
      if (curation.lastStatus === "partial") return tv("memoryCurationLastPartial", { time });
      if (curation.lastStatus === "skipped") {
        return curation.lastSkipReason === "no_changes_since_last_curation" ||
          curation.lastSkipReason === "no_memory_changes"
          ? tv("memoryCurationLastSkippedNoChange", { time })
          : tv("memoryCurationLastSkipped", { time });
      }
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

  return (
    <section
      aria-label={t("memoryCurationTitle")}
      data-testid="memory-curation-card"
      className="flex shrink-0 flex-col gap-2 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2.5"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5 text-body-sm font-medium text-[var(--text-primary)]">
          <Sparkles size={14} className="shrink-0 text-[var(--text-secondary)]" />
          <span className="truncate">{t("memoryCurationTitle")}</span>
        </div>
        <Switch
          ariaLabel={t("memoryCurationTitle")}
          size="sm"
          checked={curation?.enabled ?? true}
          disabled={loading || !curation || busy === "save"}
          onCheckedChange={(checked) => void save({ enabled: checked })}
        />
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2">
        <label className="flex items-center gap-2 text-caption text-[var(--text-secondary)]">
          <span>{t("memoryCurationTime")}</span>
          <input
            type="time"
            aria-label={t("memoryCurationTime")}
            value={timeDraft}
            disabled={loading || !curation || !curation.enabled || busy === "save"}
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

        <Button
          variant="secondary"
          size="sm"
          disabled={loading || !curation || running || busy === "save"}
          onClick={() => void runNow()}
          data-testid="memory-curate-now-btn"
        >
          <Play size={12} />
          {running ? t("memoryCurationRunningBtn") : t("memoryCurationRunNow")}
        </Button>
      </div>

      {statusText && (
        <p className="truncate text-caption text-[var(--text-tertiary)]" title={statusText}>
          {statusText}
        </p>
      )}
      {error && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {error}
        </p>
      )}
    </section>
  );
}
