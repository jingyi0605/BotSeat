import { useEffect, useMemo, useState } from "react";
import { BarChart3, Bot, Cpu, Monitor } from "lucide-react";
import { Badge, Banner, Modal, Select, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type {
  PersonalTokenUsageDetailsView,
  PersonalUsageGranularity,
  PersonalUsagePeriod,
  PersonalUsagePeriodBucket,
  PersonalUsageSummaryStatus,
  UsageTaskType,
} from "../../lib/types";

export type UsageBreakdownTab = "period" | "model" | "bot" | "taskType";

const HOUR_BUCKET_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/;
const DAY_BUCKET_RE = /^(\d{4})-(\d{2})-(\d{2})$/;
const MONTH_BUCKET_RE = /^(\d{4})-(\d{2})$/;

/**
 * Return the local timezone offset in minutes EAST of UTC (e.g. `+480` for UTC+8),
 * matching `GET /api/v0/workspace/token-usage/details?tzOffsetMinutes=...`.
 */
export function getLocalTzOffsetMinutes(date: Date = new Date()): number {
  const eastMinutes = -date.getTimezoneOffset();
  return eastMinutes === 0 ? 0 : eastMinutes;
}

export function formatCompactTokens(value: number | null | undefined, unknownLabel: string): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return unknownLabel;
  const n = Math.trunc(value);
  if (Math.abs(n) >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2).replace(/\.0+$/, "")}B`;
  if (Math.abs(n) >= 1_000_000) return `${(n / 1_000_000).toFixed(2).replace(/\.0+$/, "")}M`;
  if (Math.abs(n) >= 10_000) return `${(n / 1_000).toFixed(1).replace(/\.0+$/, "")}K`;
  return n.toLocaleString();
}

/**
 * Format token counts distinguishing zero-invocation buckets (`0`) from
 * invocations whose provider did not report token usage (`unknownLabel`).
 */
export function formatUsageTokens(
  value: number | null | undefined,
  invocationCount: number,
  unknownLabel: string,
  knownInvocationCount?: number,
): string {
  if (invocationCount <= 0) return "0";
  if (value === null || value === undefined || !Number.isFinite(value)) return unknownLabel;
  if (knownInvocationCount !== undefined && knownInvocationCount <= 0) return unknownLabel;
  return formatCompactTokens(value, unknownLabel);
}

export function resolveSummaryCacheReadTokens(
  summary: PersonalTokenUsageDetailsView["summary"] | null | undefined,
): number | null {
  if (!summary) return null;
  if (summary.cacheReadTokens !== undefined && summary.cacheReadTokens !== null) {
    return summary.cacheReadTokens;
  }
  if (summary.cachedInputTokens !== undefined && summary.cachedInputTokens !== null) {
    return summary.cachedInputTokens;
  }
  return null;
}

/**
 * Format a bounded share percentage (e.g. cache hit rate or reasoning ratio) for summary cards.
 * Returns `null` when no known denominator exists or the metric is absent.
 */
export function formatUsagePercent(
  part: number | null | undefined,
  total: number | null | undefined,
  invocationCount: number,
  knownInvocationCount?: number,
): string | null {
  if (invocationCount <= 0) return null;
  if (knownInvocationCount !== undefined && knownInvocationCount <= 0) return null;
  if (
    part === null ||
    part === undefined ||
    total === null ||
    total === undefined ||
    !Number.isFinite(part) ||
    !Number.isFinite(total) ||
    total <= 0 ||
    part < 0
  ) {
    return null;
  }
  if (part === 0) return "0%";
  if (part >= total) return "100%";
  const pct = (part / total) * 100;
  return `${pct.toFixed(1)}%`;
}

export function resolveUsageSummaryStatus(
  details: PersonalTokenUsageDetailsView | null,
): PersonalUsageSummaryStatus | null {
  if (!details) return null;
  if (details.summary?.status) return details.summary.status;
  if (details.status) return details.status;
  if ((details.summary?.invocationCount ?? 0) <= 0) return "empty";
  if (details.summary?.totalTokens === null || details.summary?.totalTokens === undefined) {
    return "unknown";
  }
  return (details.summary?.unknownInvocationCount ?? 0) > 0 ? "partial" : "ready";
}

export function resolveBucketKey(bucket: PersonalUsagePeriodBucket): string {
  return bucket.bucket || bucket.bucketKey || "";
}

export function inferBucketGranularity(
  key: string,
  fallback?: PersonalUsageGranularity,
): PersonalUsageGranularity {
  if (HOUR_BUCKET_RE.test(key)) return "hour";
  if (DAY_BUCKET_RE.test(key)) return "day";
  if (MONTH_BUCKET_RE.test(key)) return "month";
  return fallback ?? "day";
}

export function formatUsageBucketLabel(
  key: string,
  granularity?: PersonalUsageGranularity,
  fallbackLabel?: string,
): string {
  const hourMatch = HOUR_BUCKET_RE.exec(key);
  if (hourMatch) {
    const startHour = Number(hourMatch[4]);
    const endHour = String(startHour + 1).padStart(2, "0");
    return `${hourMatch[4]}:${hourMatch[5]} – ${endHour}:00`;
  }
  if (DAY_BUCKET_RE.test(key) || MONTH_BUCKET_RE.test(key)) {
    return key;
  }
  if (granularity === "hour" && key) return key;
  return fallbackLabel || key || "—";
}

export function formatUsageBucketDetailLabel(
  key: string,
  granularity?: PersonalUsageGranularity,
  fallbackLabel?: string,
): string {
  const hourMatch = HOUR_BUCKET_RE.exec(key);
  if (hourMatch) {
    const startHour = Number(hourMatch[4]);
    const endHour = String(startHour + 1).padStart(2, "0");
    return `${hourMatch[1]}-${hourMatch[2]}-${hourMatch[3]} ${hourMatch[4]}:${hourMatch[5]}–${endHour}:00`;
  }
  return formatUsageBucketLabel(key, granularity, fallbackLabel);
}

export function formatUsageBucketAxisLabel(
  key: string,
  granularity?: PersonalUsageGranularity,
  fallbackLabel?: string,
): string {
  const hourMatch = HOUR_BUCKET_RE.exec(key);
  if (hourMatch) {
    return `${hourMatch[4]}:${hourMatch[5]}`;
  }
  const dayMatch = DAY_BUCKET_RE.exec(key);
  if (dayMatch) {
    return `${dayMatch[2]}/${dayMatch[3]}`;
  }
  const monthMatch = MONTH_BUCKET_RE.exec(key);
  if (monthMatch) {
    return `${monthMatch[1]}-${monthMatch[2]}`;
  }
  return formatUsageBucketLabel(key, granularity, fallbackLabel);
}

export function selectAxisTickIndices(totalCount: number, maxTicks = 5): number[] {
  if (totalCount <= 0) return [];
  if (totalCount <= maxTicks) {
    return Array.from({ length: totalCount }, (_, i) => i);
  }
  const indices: number[] = [];
  for (let i = 0; i < maxTicks; i += 1) {
    const idx = Math.round((i * (totalCount - 1)) / (maxTicks - 1));
    if (indices[indices.length - 1] !== idx) {
      indices.push(idx);
    }
  }
  return indices;
}

function getLocalTodayKey(): string {
  const now = new Date();
  const y = now.getFullYear();
  const m = String(now.getMonth() + 1).padStart(2, "0");
  const d = String(now.getDate()).padStart(2, "0");
  return `${y}-${m}-${d}`;
}

export interface TokenUsageDetailsModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  locale: Locale;
  usagePeriod: PersonalUsagePeriod;
  onUsagePeriodChange: (period: PersonalUsagePeriod) => void;
  usageTab: UsageBreakdownTab;
  onUsageTabChange: (tab: UsageBreakdownTab) => void;
  usageDetails: PersonalTokenUsageDetailsView | null;
  usageLoading: boolean;
  providerNames?: Record<string, string>;
}

export function TokenUsageDetailsModal({
  open,
  onOpenChange,
  locale,
  usagePeriod,
  onUsagePeriodChange,
  usageTab,
  onUsageTabChange,
  usageDetails,
  usageLoading,
  providerNames,
}: TokenUsageDetailsModalProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [hoveredKey, setHoveredKey] = useState<string | null>(null);
  const [showEmptyPeriods, setShowEmptyPeriods] = useState(false);

  useEffect(() => {
    setHoveredKey(null);
    setShowEmptyPeriods(false);
  }, [usagePeriod, open]);

  const summaryStatus = resolveUsageSummaryStatus(usageDetails);
  const todayKey = getLocalTodayKey();

  const buckets = useMemo(() => {
    return (usageDetails?.byPeriod ?? []).map((raw, idx) => {
      const key = resolveBucketKey(raw);
      const granularity = inferBucketGranularity(key, usageDetails?.granularity);
      return {
        raw,
        key: key || `bucket-${idx}`,
        rawKey: key,
        granularity,
        label: formatUsageBucketLabel(key, granularity, raw.label),
        detailLabel: formatUsageBucketDetailLabel(key, granularity, raw.label),
        axisLabel: formatUsageBucketAxisLabel(key, granularity, raw.label),
        isToday: granularity === "day" && key === todayKey,
      };
    });
  }, [todayKey, usageDetails?.byPeriod, usageDetails?.granularity]);

  const maxPeriodTokens = useMemo(() => {
    let max = 0;
    for (const item of buckets) {
      if (item.raw.totalTokens != null && item.raw.totalTokens > max) {
        max = item.raw.totalTokens;
      }
    }
    return max;
  }, [buckets]);

  const activeBucketCount = useMemo(
    () => buckets.filter((item) => item.raw.invocationCount > 0).length,
    [buckets],
  );
  const emptyBucketCount = buckets.length - activeBucketCount;

  const displayedPeriodRows = useMemo(() => {
    const filtered = showEmptyPeriods
      ? buckets
      : buckets.filter((item) => item.raw.invocationCount > 0);
    return [...filtered].reverse();
  }, [buckets, showEmptyPeriods]);

  const inspectedBucket = useMemo(() => {
    if (!hoveredKey) return null;
    return buckets.find((b) => b.key === hoveredKey) ?? null;
  }, [buckets, hoveredKey]);

  const axisTickIndices = useMemo(
    () => selectAxisTickIndices(buckets.length, buckets.length <= 7 ? buckets.length : 5),
    [buckets.length],
  );

  const maxModelTokens = useMemo(
    () =>
      Math.max(
        0,
        ...(usageDetails?.byModel ?? []).map((m) => (m.totalTokens != null ? m.totalTokens : 0)),
      ),
    [usageDetails?.byModel],
  );

  const maxBotTokens = useMemo(
    () =>
      Math.max(
        0,
        ...(usageDetails?.byBot ?? []).map((b) => (b.totalTokens != null ? b.totalTokens : 0)),
      ),
    [usageDetails?.byBot],
  );

  const maxTaskTokens = useMemo(
    () =>
      Math.max(
        0,
        ...(usageDetails?.byTaskType ?? []).map((item) =>
          item.totalTokens != null ? item.totalTokens : 0,
        ),
      ),
    [usageDetails?.byTaskType],
  );

  const taskTypeLabel = (tt: UsageTaskType): string => {
    if (tt === "chat") return t("settingsUsageTaskChat");
    if (tt === "routine") return t("settingsUsageTaskRoutine");
    if (tt === "cloud_computer") return t("settingsUsageTaskCloud");
    return t("settingsUsageTaskOther");
  };

  const granularityLabel = (): string => {
    const g =
      usageDetails?.granularity ??
      (usagePeriod === "today" ? "hour" : usagePeriod === "all" ? "month" : "day");
    if (g === "hour") return t("settingsUsageGranularityHour");
    if (g === "month") return t("settingsUsageGranularityMonth");
    return t("settingsUsageGranularityDay");
  };

  const formatCalls = (count: number) => `${count.toLocaleString()} ${t("settingsUsageCallsSuffix")}`;

  const renderTokenBreakdownCaption = (row: {
    invocationCount: number;
    knownInvocationCount?: number;
    unknownInvocationCount?: number;
    totalTokens: number | null;
    inputTokens: number | null;
    outputTokens: number | null;
  }) => {
    if (row.invocationCount <= 0) {
      return (
        <div className="flex items-center justify-between text-[11px] text-[var(--text-tertiary)]">
          <span>{t("settingsUsageNoCalls")}</span>
          <span>{formatCalls(0)}</span>
        </div>
      );
    }
    const hasKnownTokens = row.totalTokens !== null && row.totalTokens !== undefined;
    const unknownCnt = row.unknownInvocationCount ?? 0;
    return (
      <div className="flex flex-wrap items-center justify-between gap-x-2 text-[11px] text-[var(--text-tertiary)] tabular-nums">
        <span className="truncate">
          {hasKnownTokens ? (
            <>
              {t("settingsUsageInputShort")}{" "}
              {formatCompactTokens(row.inputTokens, t("usageUnknown"))} ·{" "}
              {t("settingsUsageOutputShort")}{" "}
              {formatCompactTokens(row.outputTokens, t("usageUnknown"))}
              {unknownCnt > 0
                ? ` · ${t("settingsUsageUnknownPartialPrefix")} ${unknownCnt} ${t("settingsUsageUnknownPartialSuffix")}`
                : ""}
            </>
          ) : (
            `${t("settingsUsageUnknownPartialPrefix")} ${row.invocationCount} ${t("settingsUsageUnknownPartialSuffix")}`
          )}
        </span>
        <span className="shrink-0">{formatCalls(row.invocationCount)}</span>
      </div>
    );
  };

  const renderProportionBar = (totalTokens: number | null, maxTokens: number, hasUnknownOnly: boolean) => {
    const pct =
      totalTokens != null && totalTokens > 0 && maxTokens > 0
        ? Math.max(2, Math.min(100, Math.round((totalTokens / maxTokens) * 100)))
        : 0;
    return (
      <div className="h-[3px] w-full overflow-hidden rounded-full bg-[var(--bg-surface-subtle)]">
        {pct > 0 ? (
          <div
            className="h-full rounded-full bg-[var(--accent)]/80 transition-[width] duration-200"
            style={{ width: `${pct}%` }}
          />
        ) : hasUnknownOnly ? (
          <div className="h-full w-6 rounded-full bg-[var(--status-warning-fg)]/60" />
        ) : null}
      </div>
    );
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={t("settingsUsageDetailsTitle")}
      description={t("settingsUsageDetailsDesc")}
      size="lg"
    >
      <div className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="inline-flex rounded-[9px] bg-[var(--bg-surface-subtle)] p-0.5 border border-[var(--border-hairline)]">
            {(
              [
                ["period", t("settingsUsageTabPeriod"), BarChart3],
                ["model", t("settingsUsageTabModel"), Cpu],
                ["bot", t("settingsUsageTabBot"), Bot],
                ["taskType", t("settingsUsageTabTaskType"), Monitor],
              ] as const
            ).map(([id, label, Icon]) => (
              <button
                key={id}
                type="button"
                onClick={() => onUsageTabChange(id)}
                className={`inline-flex items-center gap-1.5 rounded-[7px] px-2.5 py-1 text-[12px] cursor-pointer transition-colors ${
                  usageTab === id
                    ? "bg-[var(--bg-canvas-elevated)] text-[var(--text-primary)] font-medium shadow-xs"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                <Icon className="size-3.5" strokeWidth={1.75} />
                <span>{label}</span>
              </button>
            ))}
          </div>
          <Select
            aria-label={t("settingsUsageWindowLabel")}
            value={usagePeriod}
            onValueChange={(next) => onUsagePeriodChange(next as PersonalUsagePeriod)}
            className="h-7 text-[12px]"
            align="end"
            options={[
              { value: "today", label: t("settingsUsagePeriodToday") },
              { value: "7d", label: t("settingsUsagePeriod7d") },
              { value: "30d", label: t("settingsUsagePeriod30d") },
              { value: "current_month", label: t("settingsUsagePeriodMonth") },
              { value: "all", label: t("settingsUsagePeriodAll") },
            ]}
          />
        </div>

        {usageLoading || !usageDetails ? (
          <div className="flex h-40 items-center justify-center gap-2 text-caption text-[var(--text-secondary)]">
            <Spinner size={16} />
            <span>{t("loading")}</span>
          </div>
        ) : summaryStatus === "empty" ? (
          <Banner tone="info">{t("settingsUsageEmpty")}</Banner>
        ) : (
          <>
            {/* Compact summary strip synchronized with the selected period */}
            <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 tabular-nums">
              <div className="rounded-[9px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/60 px-2.5 py-2">
                <div className="text-[10.5px] text-[var(--text-tertiary)]">
                  {t("settingsUsageTotalTokens")}
                </div>
                <div className="mt-0.5 font-mono text-[14px] font-semibold text-[var(--text-primary)]">
                  {formatUsageTokens(
                    usageDetails.summary.totalTokens,
                    usageDetails.summary.invocationCount,
                    t("usageUnknown"),
                    usageDetails.summary.knownInvocationCount,
                  )}
                </div>
              </div>
              <div className="rounded-[9px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/60 px-2.5 py-2">
                {(() => {
                  const cacheReadTokens = resolveSummaryCacheReadTokens(usageDetails.summary);
                  const cacheHitRate = formatUsagePercent(
                    cacheReadTokens,
                    usageDetails.summary.inputTokens,
                    usageDetails.summary.invocationCount,
                    usageDetails.summary.knownInvocationCount,
                  );
                  return (
                    <div className="flex items-baseline justify-between gap-1.5">
                      <span className="text-[10.5px] text-[var(--text-tertiary)] truncate">
                        {t("settingsUsageInputTokens")}
                      </span>
                      {cacheHitRate ? (
                        <span
                          data-testid="usage-modal-cache-hit-rate"
                          title={`${t("settingsUsageCachedPrefix")} ${formatCompactTokens(cacheReadTokens, t("usageUnknown"))} / ${formatCompactTokens(usageDetails.summary.inputTokens, t("usageUnknown"))}`}
                          className={`shrink-0 font-mono text-[10px] font-medium whitespace-nowrap ${
                            (cacheReadTokens ?? 0) > 0
                              ? "text-[var(--status-success-fg)]"
                              : "text-[var(--text-tertiary)]"
                          }`}
                        >
                          {cacheHitRate}
                        </span>
                      ) : null}
                    </div>
                  );
                })()}
                <div className="mt-0.5 font-mono text-[14px] font-semibold text-[var(--text-primary)]">
                  {formatUsageTokens(
                    usageDetails.summary.inputTokens,
                    usageDetails.summary.invocationCount,
                    t("usageUnknown"),
                    usageDetails.summary.knownInvocationCount,
                  )}
                </div>
              </div>
              <div className="rounded-[9px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/60 px-2.5 py-2">
                {(() => {
                  const reasoningTokens = usageDetails.summary.reasoningTokens ?? null;
                  const reasoningRate = formatUsagePercent(
                    reasoningTokens,
                    usageDetails.summary.outputTokens,
                    usageDetails.summary.invocationCount,
                    usageDetails.summary.knownInvocationCount,
                  );
                  return (
                    <div className="flex items-baseline justify-between gap-1.5">
                      <span className="text-[10.5px] text-[var(--text-tertiary)] truncate">
                        {t("settingsUsageOutputTokens")}
                      </span>
                      {reasoningRate ? (
                        <span
                          data-testid="usage-modal-reasoning-rate"
                          title={`${t("settingsUsageReasoningPrefix")} ${formatCompactTokens(reasoningTokens, t("usageUnknown"))} / ${formatCompactTokens(usageDetails.summary.outputTokens, t("usageUnknown"))}`}
                          className="shrink-0 font-mono text-[10px] font-medium whitespace-nowrap text-[var(--text-secondary)]"
                        >
                          {reasoningRate}
                        </span>
                      ) : null}
                    </div>
                  );
                })()}
                <div className="mt-0.5 font-mono text-[14px] font-semibold text-[var(--text-primary)]">
                  {formatUsageTokens(
                    usageDetails.summary.outputTokens,
                    usageDetails.summary.invocationCount,
                    t("usageUnknown"),
                    usageDetails.summary.knownInvocationCount,
                  )}
                </div>
              </div>
              <div className="rounded-[9px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]/60 px-2.5 py-2">
                <div className="text-[10.5px] text-[var(--text-tertiary)]">
                  {t("settingsUsageInvocations")}
                </div>
                <div className="mt-0.5 font-mono text-[14px] font-semibold text-[var(--text-primary)]">
                  {usageDetails.summary.invocationCount.toLocaleString()}
                </div>
              </div>
            </div>

            {usageTab === "period" ? (
              <div className="space-y-3" data-testid="usage-period-panel">
                {/* Chronological bar chart */}
                {buckets.length > 0 ? (
                  <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] px-3.5 py-3">
                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
                      {inspectedBucket ? (
                        <>
                          <span className="font-mono font-medium text-[var(--text-primary)]">
                            {inspectedBucket.detailLabel}
                          </span>
                          <span className="font-mono text-[var(--text-secondary)] tabular-nums">
                            {formatUsageTokens(
                              inspectedBucket.raw.totalTokens,
                              inspectedBucket.raw.invocationCount,
                              t("usageUnknown"),
                              inspectedBucket.raw.knownInvocationCount,
                            )}{" "}
                            · {formatCalls(inspectedBucket.raw.invocationCount)}
                          </span>
                        </>
                      ) : (
                        <>
                          <span className="font-medium text-[var(--text-secondary)]">
                            {granularityLabel()}
                          </span>
                          <span className="text-[var(--text-tertiary)] tabular-nums">
                            {t("settingsUsageActiveBuckets")} {activeBucketCount} / {buckets.length}
                          </span>
                        </>
                      )}
                    </div>

                    <div
                      className="mt-3 flex h-[104px] items-end gap-[3px] border-b border-[var(--border-hairline)] pb-1"
                      onMouseLeave={() => setHoveredKey(null)}
                      role="list"
                      aria-label={t("settingsUsageTabPeriod")}
                    >
                      {buckets.map((item) => {
                        const isSelected = hoveredKey === item.key;
                        const hasCalls = item.raw.invocationCount > 0;
                        const hasKnownTokens =
                          item.raw.totalTokens !== null && item.raw.totalTokens > 0;
                        const barHeightPx =
                          hasKnownTokens && maxPeriodTokens > 0
                            ? Math.max(6, Math.round((item.raw.totalTokens! / maxPeriodTokens) * 92))
                            : hasCalls
                              ? 10
                              : 2;

                        const tokenText = formatUsageTokens(
                          item.raw.totalTokens,
                          item.raw.invocationCount,
                          t("usageUnknown"),
                          item.raw.knownInvocationCount,
                        );

                        return (
                          <button
                            key={item.key}
                            type="button"
                            role="listitem"
                            aria-label={`${item.detailLabel}: ${tokenText} (${formatCalls(item.raw.invocationCount)})`}
                            onMouseEnter={() => setHoveredKey(item.key)}
                            onFocus={() => setHoveredKey(item.key)}
                            onClick={() =>
                              setHoveredKey((prev) => (prev === item.key ? null : item.key))
                            }
                            className="group flex h-full min-w-0 flex-1 cursor-pointer items-end justify-center focus:outline-none"
                          >
                            <span
                              className={`block w-full max-w-[22px] rounded-t-[3px] transition-all ${
                                hasKnownTokens
                                  ? isSelected
                                    ? "bg-[var(--accent)]"
                                    : "bg-[var(--accent)]/70 group-hover:bg-[var(--accent)]"
                                  : hasCalls
                                    ? isSelected
                                      ? "border border-dashed border-[var(--status-warning-fg)] bg-[var(--status-warning-fg)]/25"
                                      : "border border-dashed border-[var(--status-warning-fg)]/80 bg-[var(--status-warning-fg)]/15 group-hover:bg-[var(--status-warning-fg)]/25"
                                    : isSelected
                                      ? "bg-[var(--text-tertiary)]/50"
                                      : "bg-[var(--border-hairline)] group-hover:bg-[var(--text-tertiary)]/40"
                              }`}
                              style={{ height: `${barHeightPx}px` }}
                            />
                          </button>
                        );
                      })}
                    </div>

                    {axisTickIndices.length > 0 ? (
                      <div className="mt-1.5 flex items-center justify-between text-[10.5px] font-mono text-[var(--text-tertiary)] tabular-nums">
                        {axisTickIndices.map((idx) => (
                          <span key={buckets[idx].key}>{buckets[idx].axisLabel}</span>
                        ))}
                      </div>
                    ) : null}
                  </div>
                ) : null}

                {/* Reverse-chronological breakdown list (active buckets by default) */}
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between px-0.5 text-[11.5px]">
                    <span className="text-[var(--text-secondary)] tabular-nums">
                      {t("settingsUsageActiveBuckets")} ({activeBucketCount} / {buckets.length})
                    </span>
                    {emptyBucketCount > 0 ? (
                      <button
                        type="button"
                        onClick={() => setShowEmptyPeriods((prev) => !prev)}
                        className="cursor-pointer text-[11.5px] font-medium text-[var(--accent-text)] hover:underline"
                      >
                        {showEmptyPeriods
                          ? t("settingsUsageHideEmptyPeriods")
                          : t("settingsUsageShowEmptyPeriods")}
                      </button>
                    ) : null}
                  </div>

                  <div className="max-h-[260px] divide-y divide-[var(--border-hairline)] overflow-y-auto rounded-[10px] border border-[var(--border-hairline)]">
                    {displayedPeriodRows.map((item) => {
                      const hasCalls = item.raw.invocationCount > 0;
                      const isUnknownOnly =
                        hasCalls &&
                        (item.raw.totalTokens === null || item.raw.totalTokens === undefined);
                      return (
                        <div
                          key={item.key}
                          onMouseEnter={() => setHoveredKey(item.key)}
                          onMouseLeave={() => setHoveredKey(null)}
                          className={`space-y-1.5 px-3 py-2.5 text-[12.5px] tabular-nums transition-colors ${
                            hoveredKey === item.key
                              ? "bg-[var(--bg-surface-subtle)]/70"
                              : ""
                          } ${!hasCalls ? "opacity-65" : ""}`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex min-w-0 items-center gap-1.5">
                              <span className="truncate font-mono text-[var(--text-primary)]">
                                {item.label}
                              </span>
                              {item.isToday ? (
                                <Badge tone="neutral" size="sm">
                                  {t("settingsUsagePeriodToday")}
                                </Badge>
                              ) : null}
                            </div>
                            <span
                              className={`shrink-0 font-mono font-medium ${
                                hasCalls
                                  ? "text-[var(--text-primary)]"
                                  : "text-[var(--text-tertiary)]"
                              }`}
                            >
                              {formatUsageTokens(
                                item.raw.totalTokens,
                                item.raw.invocationCount,
                                t("usageUnknown"),
                                item.raw.knownInvocationCount,
                              )}
                            </span>
                          </div>
                          {hasCalls
                            ? renderProportionBar(
                                item.raw.totalTokens,
                                maxPeriodTokens,
                                isUnknownOnly,
                              )
                            : null}
                          {renderTokenBreakdownCaption(item.raw)}
                        </div>
                      );
                    })}
                  </div>
                </div>
              </div>
            ) : usageTab === "model" ? (
              <div className="max-h-[340px] divide-y divide-[var(--border-hairline)] overflow-y-auto rounded-[10px] border border-[var(--border-hairline)]">
                {(usageDetails.byModel ?? []).map((m, idx) => {
                  const providerLabel =
                    m.providerName ||
                    (m.providerId ? providerNames?.[m.providerId] || m.providerId : null);
                  const isUnknownOnly =
                    m.invocationCount > 0 &&
                    (m.totalTokens === null || m.totalTokens === undefined);
                  return (
                    <div
                      key={`${m.providerId ?? "p"}-${m.modelId ?? "m"}-${idx}`}
                      className="space-y-1.5 px-3 py-2.5 text-[12.5px] tabular-nums"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="min-w-0 truncate text-[var(--text-primary)]">
                          <span className="font-medium">
                            {m.modelName || m.modelId || t("settingsUnknown")}
                          </span>
                          {providerLabel ? (
                            <span className="ml-1.5 text-[var(--text-tertiary)]">
                              · {providerLabel}
                            </span>
                          ) : null}
                        </span>
                        <span className="shrink-0 font-mono font-medium text-[var(--text-primary)]">
                          {formatUsageTokens(
                            m.totalTokens,
                            m.invocationCount,
                            t("usageUnknown"),
                            m.knownInvocationCount,
                          )}
                        </span>
                      </div>
                      {renderProportionBar(m.totalTokens, maxModelTokens, isUnknownOnly)}
                      {renderTokenBreakdownCaption(m)}
                    </div>
                  );
                })}
              </div>
            ) : usageTab === "bot" ? (
              <div className="max-h-[340px] divide-y divide-[var(--border-hairline)] overflow-y-auto rounded-[10px] border border-[var(--border-hairline)]">
                {(usageDetails.byBot ?? []).map((b, idx) => {
                  const isSystem = b.system || b.botId === "__system__";
                  const displayName = isSystem
                    ? t("settingsUsageSystemBot")
                    : b.botName || t("settingsUsageTaskOther");
                  const isUnknownOnly =
                    b.invocationCount > 0 &&
                    (b.totalTokens === null || b.totalTokens === undefined);
                  return (
                    <div
                      key={`${b.botId ?? "bot"}-${idx}`}
                      className="space-y-1.5 px-3 py-2.5 text-[12.5px] tabular-nums"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span className="truncate font-medium text-[var(--text-primary)]">
                            {displayName}
                          </span>
                          {b.deleted ? (
                            <Badge tone="neutral" size="sm">
                              {t("settingsUsageDeletedBot")}
                            </Badge>
                          ) : null}
                        </div>
                        <span className="shrink-0 font-mono font-medium text-[var(--text-primary)]">
                          {formatUsageTokens(
                            b.totalTokens,
                            b.invocationCount,
                            t("usageUnknown"),
                            b.knownInvocationCount,
                          )}
                        </span>
                      </div>
                      {renderProportionBar(b.totalTokens, maxBotTokens, isUnknownOnly)}
                      {renderTokenBreakdownCaption(b)}
                    </div>
                  );
                })}
              </div>
            ) : (
              <div className="max-h-[340px] divide-y divide-[var(--border-hairline)] overflow-y-auto rounded-[10px] border border-[var(--border-hairline)]">
                {(usageDetails.byTaskType ?? []).map((item) => {
                  const hasCalls = item.invocationCount > 0;
                  const isUnknownOnly =
                    hasCalls && (item.totalTokens === null || item.totalTokens === undefined);
                  return (
                    <div
                      key={item.taskType}
                      className={`space-y-1.5 px-3 py-2.5 text-[12.5px] tabular-nums ${
                        !hasCalls ? "opacity-65" : ""
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-medium text-[var(--text-primary)]">
                          {taskTypeLabel(item.taskType)}
                        </span>
                        <span
                          className={`shrink-0 font-mono font-medium ${
                            hasCalls
                              ? "text-[var(--text-primary)]"
                              : "text-[var(--text-tertiary)]"
                          }`}
                        >
                          {formatUsageTokens(
                            item.totalTokens,
                            item.invocationCount,
                            t("usageUnknown"),
                            item.knownInvocationCount,
                          )}
                        </span>
                      </div>
                      {hasCalls
                        ? renderProportionBar(item.totalTokens, maxTaskTokens, isUnknownOnly)
                        : null}
                      {renderTokenBreakdownCaption(item)}
                    </div>
                  );
                })}
              </div>
            )}
          </>
        )}
      </div>
    </Modal>
  );
}
