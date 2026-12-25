import { useEffect, useState } from "react";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { SystemActivityView } from "../../lib/types";

const POLL_MS = 5_000;

/** Clamped integer percent, or `null` when the server could not sample it. */
export function gaugePercent(value: number | null | undefined): number | null {
  if (value === null || value === undefined || !Number.isFinite(value)) return null;
  return Math.round(Math.max(0, Math.min(100, value)));
}

/** `<70%` healthy, `70–90%` warning, `≥90%` danger (same thresholds as the original). */
export function gaugeTone(percent: number | null): "neutral" | "success" | "warning" | "danger" {
  if (percent === null) return "neutral";
  if (percent < 70) return "success";
  if (percent < 90) return "warning";
  return "danger";
}

const TONE_COLOR: Record<ReturnType<typeof gaugeTone>, string> = {
  neutral: "var(--text-tertiary)",
  success: "var(--status-success-fg)",
  warning: "var(--status-warning-fg)",
  danger: "var(--status-danger-fg)",
};

function ResourceGauge({
  label,
  value,
  locale,
}: {
  label: string;
  value: number | null | undefined;
  locale: Locale;
}) {
  const percent = gaugePercent(value);
  const tone = gaugeTone(percent);
  const status =
    percent === null
      ? translate(locale, "settingsGaugeUnavailable")
      : translateVars(locale, "settingsGaugeUsed", { percent });
  return (
    <div
      className="min-w-0 text-center"
      role="img"
      aria-label={`${label}: ${status}`}
      data-gauge={label}
      data-tone={tone}
    >
      <div className="mx-auto w-full max-w-[80px]" style={{ color: TONE_COLOR[tone] }}>
        <svg viewBox="0 0 160 112" className="w-full" aria-hidden="true">
          <path
            d="M 22 103 A 64 64 0 1 1 138 103"
            pathLength="100"
            fill="none"
            stroke="var(--border-hairline)"
            strokeWidth="9"
            strokeLinecap="round"
          />
          {percent !== null && percent > 0 ? (
            <path
              d="M 22 103 A 64 64 0 1 1 138 103"
              pathLength="100"
              fill="none"
              stroke="currentColor"
              strokeWidth="9"
              strokeLinecap="round"
              strokeDasharray={`${percent} 100`}
            />
          ) : null}
          <text
            x="80"
            y="84"
            textAnchor="middle"
            fill="currentColor"
            style={{ fontSize: 34, fontWeight: 600, fontVariantNumeric: "tabular-nums" }}
          >
            {percent === null ? "—" : `${percent}%`}
          </text>
        </svg>
      </div>
      <p className="text-[11px] font-medium text-[var(--text-secondary)]">{label}</p>
    </div>
  );
}

/**
 * Host CPU / memory / data-disk gauges (Spec 012.1 requirement 1). Polls
 * `/api/v0/system/activity` every 5 s while the document is visible.
 */
export function HostResourceGauges({
  api,
  locale,
  onActivity,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  onActivity?: (activity: SystemActivityView) => void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [activity, setActivity] = useState<SystemActivityView | null>(null);
  const [failed, setFailed] = useState(false);
  const [visible, setVisible] = useState(
    () => typeof document === "undefined" || document.visibilityState !== "hidden",
  );

  useEffect(() => {
    const update = () => setVisible(document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", update);
    return () => document.removeEventListener("visibilitychange", update);
  }, []);

  useEffect(() => {
    if (!visible || !api?.getSystemActivity) return;
    let disposed = false;
    let pending = false;
    const TIMEOUT_MS = 4500;
    const refresh = async () => {
      if (pending) return;
      pending = true;
      let timeoutId: ReturnType<typeof setTimeout> | undefined;
      try {
        const next = await Promise.race([
          api.getSystemActivity!(),
          new Promise<never>((_, reject) => {
            timeoutId = setTimeout(() => reject(new Error("timeout")), TIMEOUT_MS);
          }),
        ]);
        if (!disposed) {
          setActivity(next);
          setFailed(false);
          onActivity?.(next);
        }
      } catch {
        if (!disposed) setFailed(true);
      } finally {
        if (timeoutId !== undefined) clearTimeout(timeoutId);
        pending = false;
      }
    };
    void refresh();
    const timer = window.setInterval(() => void refresh(), POLL_MS);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [api, visible, onActivity]);

  const live = visible && !failed && activity !== null;
  return (
    <div className="py-3" data-testid="host-resource-gauges">
      <div className="mb-2 flex items-center justify-between gap-3">
        <span className="text-[13px] font-medium text-[var(--text-primary)]">
          {t("settingsServerHostGaugesTitle")}
        </span>
        <span className="flex items-center gap-1.5 text-[11px] text-[var(--text-tertiary)]" role="status">
          <span
            className="size-1.5 rounded-full"
            style={{ background: live ? "var(--status-success-fg)" : "var(--text-tertiary)" }}
          />
          {!visible
            ? t("settingsGaugePaused")
            : failed
              ? t("settingsGaugeRetrying")
              : activity
                ? t("settingsGaugeEvery5s")
                : t("settingsGaugeConnecting")}
        </span>
      </div>
      <div className="grid grid-cols-3 gap-3">
        <ResourceGauge label={t("settingsGaugeCpu")} value={activity?.cpuPercent} locale={locale} />
        <ResourceGauge label={t("settingsGaugeRam")} value={activity?.memoryPercent} locale={locale} />
        <ResourceGauge label={t("settingsGaugeDisk")} value={activity?.diskPercent} locale={locale} />
      </div>
      <p className="mt-1.5 text-[10.5px] leading-relaxed text-[var(--text-tertiary)]">
        {t("settingsGaugeFootnote")}
      </p>
    </div>
  );
}
