import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Button } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { SystemActivityView } from "../../lib/types";
import { SettingsRow } from "./SettingsUi";

const POLL_MS = 5_000;
const TIMEOUT_MS = 4_500;

/** Clamped integer percent, or `null` when the server could not sample it. */
export function gaugePercent(value: number | null | undefined): number | null {
  if (value === null || value === undefined || !Number.isFinite(value)) return null;
  return Math.round(Math.max(0, Math.min(100, value)));
}

/**
 * Compact "Activity" settings row: task counts as the description and host CPU / memory /
 * data-disk usage as small text on the right. Polls `/api/v0/system/activity` every 5 s while
 * the document is visible (Spec 012.1 requirement 1).
 */
export function ServerActivityRow({ api, locale }: { api: WorkspaceApi | null; locale: Locale }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const [activity, setActivity] = useState<SystemActivityView | null>(null);
  const [failed, setFailed] = useState(false);
  const [visible, setVisible] = useState(
    () => typeof document === "undefined" || document.visibilityState !== "hidden",
  );
  const pendingRef = useRef(false);
  const disposedRef = useRef(false);

  useEffect(() => {
    const update = () => setVisible(document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", update);
    return () => document.removeEventListener("visibilitychange", update);
  }, []);

  const refresh = useCallback(async () => {
    if (!api?.getSystemActivity || pendingRef.current) return;
    pendingRef.current = true;
    let timeoutId: ReturnType<typeof setTimeout> | undefined;
    try {
      const next = await Promise.race([
        api.getSystemActivity(),
        new Promise<never>((_, reject) => {
          timeoutId = setTimeout(() => reject(new Error("timeout")), TIMEOUT_MS);
        }),
      ]);
      if (!disposedRef.current) {
        setActivity(next);
        setFailed(false);
      }
    } catch {
      if (!disposedRef.current) setFailed(true);
    } finally {
      if (timeoutId !== undefined) clearTimeout(timeoutId);
      pendingRef.current = false;
    }
  }, [api]);

  useEffect(() => {
    disposedRef.current = false;
    if (!visible || !api?.getSystemActivity) return;
    void refresh();
    const timer = window.setInterval(() => void refresh(), POLL_MS);
    return () => {
      disposedRef.current = true;
      window.clearInterval(timer);
    };
  }, [api, visible, refresh]);

  if (!api?.getSystemActivity) return null;

  let description: string;
  if (activity) {
    const parts = [
      tv("settingsServerActivitySummary", {
        runs: activity.activeRuns,
        queued: activity.queuedJobs,
      }),
    ];
    if (activity.activeRounds > 0) {
      parts.push(tv("settingsServerActivityRounds", { rounds: activity.activeRounds }));
    }
    description = parts.join(" · ");
    if (failed) description = `${description} · ${t("settingsServerActivityStale")}`;
  } else if (failed) {
    description = t("settingsServerActivityFailed");
  } else {
    description = t("settingsServerActivityLoading");
  }

  const cpu = gaugePercent(activity?.cpuPercent);
  const mem = gaugePercent(activity?.memoryPercent);
  const disk = gaugePercent(activity?.diskPercent);
  const fmt = (v: number | null) => (v === null ? "—" : `${v}%`);
  const hasMetrics = cpu !== null || mem !== null || disk !== null;

  let control: ReactNode = null;
  if (!activity && failed) {
    control = (
      <Button variant="secondary" size="xs" onClick={() => void refresh()}>
        {t("settingsServerRetryBtn")}
      </Button>
    );
  } else if (activity) {
    control = (
      <span
        className="text-[12px] tabular-nums text-[var(--text-secondary)]"
        data-testid="server-activity-metrics"
      >
        {hasMetrics
          ? tv("settingsServerMetrics", { cpu: fmt(cpu), mem: fmt(mem), disk: fmt(disk) })
          : t("settingsServerActivityNoMetrics")}
      </span>
    );
  }

  return (
    <SettingsRow
      title={t("settingsServerActivityTitle")}
      tip={t("settingsServerActivityTip")}
      description={description}
      control={control}
      className="bs-server-activity"
    />
  );
}
