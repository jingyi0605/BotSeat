import { useCallback, useEffect, useMemo, useState } from "react";
import { CalendarClock, Pause, Play, Plus, Power, Trash2 } from "lucide-react";
import { Badge, Button, IconButton, Modal, Spinner } from "../../components/ui";
import { translateVars, type AppMessageKey } from "../../i18n";
import type { EntKey } from "../../i18n/enterprise";
import type { Locale } from "../../lib/theme";
import type { BotRoutine } from "../../lib/types";
import { describeRoutineSchedule } from "../workspace/InspectorActivity";
import type { EnterpriseClient } from "./client";
import { ErrorBar, formatTime, type EntT } from "./shared";
import type { ProjectScheduleRunStatus, ProjectScheduleView, ProjectSummaryView } from "./types";

function scheduleToBotRoutine(schedule: ProjectScheduleView): BotRoutine {
  return {
    id: schedule.routineRef || schedule.scheduleId,
    name: schedule.name,
    prompt: schedule.promptSummary,
    scheduleKind: schedule.scheduleKind,
    cronExpressions: schedule.cronExpression ? [schedule.cronExpression] : [],
    intervalSeconds: schedule.intervalSeconds,
    enabled: schedule.status === "enabled",
    nextRunAt: schedule.nextRunAt,
    lastRunAt: schedule.lastRunAt,
  };
}

function runStatusTone(
  status: ProjectScheduleRunStatus,
): "success" | "danger" | "warning" | "neutral" {
  switch (status) {
    case "succeeded":
      return "success";
    case "failed":
      return "danger";
    case "skipped_unauthorized":
    case "skipped_paused":
      return "warning";
    default:
      return "neutral";
  }
}

function runStatusLabel(status: ProjectScheduleRunStatus, t: EntT): string {
  const key = `projectScheduleRunStatus_${status}` as EntKey;
  if (
    status === "succeeded" ||
    status === "failed" ||
    status === "skipped_unauthorized" ||
    status === "skipped_paused"
  ) {
    return t(key);
  }
  return status;
}

function scheduleStatusTone(status: string): "success" | "warning" | "neutral" {
  if (status === "enabled") return "success";
  if (status === "paused") return "warning";
  return "neutral";
}

function scheduleStatusLabel(status: string, t: EntT): string {
  if (status === "enabled" || status === "disabled" || status === "paused") {
    return t(`projectScheduleStatus_${status}` as EntKey);
  }
  return status;
}

export interface ProjectSchedulesPanelProps {
  project: ProjectSummaryView;
  client: EnterpriseClient;
  locale: Locale;
  t: EntT;
  paused: boolean;
  /** True only when the current user has an AUTHORIZED primary-bot seat in this project. */
  hasAuthorizedSeat: boolean;
  refreshSeq: number;
  onCreateSchedule: () => void;
  onEditSchedule: (schedule: ProjectScheduleView) => void;
  onViewSchedule: (schedule: ProjectScheduleView) => void;
}

/**
 * Project scheduled-tasks tab inside `ProjectInspector`, mirroring `InspectorActivity`'s routine
 * list while distinguishing editable own schedules from read-only peer schedules.
 */
export function ProjectSchedulesPanel({
  project,
  client,
  locale,
  t,
  paused,
  hasAuthorizedSeat,
  refreshSeq,
  onCreateSchedule,
  onEditSchedule,
  onViewSchedule,
}: ProjectSchedulesPanelProps) {
  const tv = useCallback(
    (key: AppMessageKey, vars: Record<string, string | number>) =>
      translateVars(locale, key, vars),
    [locale],
  );

  const [schedules, setSchedules] = useState<ProjectScheduleView[] | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [actionError, setActionError] = useState<unknown>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<ProjectScheduleView | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [localTick, setLocalTick] = useState(0);

  const archived = project.status === "ARCHIVED";
  const canCreate = hasAuthorizedSeat && !archived && !paused;

  useEffect(() => {
    let cancelled = false;
    setError(null);
    void client
      .listProjectSchedules(project.projectId)
      .then((list) => {
        if (!cancelled) setSchedules(list);
      })
      .catch((err) => {
        if (!cancelled) {
          setError(err);
          setSchedules((prev) => prev ?? []);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [client, project.projectId, refreshSeq, localTick]);

  const sortedSchedules = useMemo(() => {
    if (!schedules) return null;
    return [...schedules].sort((a, b) => {
      if (a.ownedByMe !== b.ownedByMe) return a.ownedByMe ? -1 : 1;
      return a.name.localeCompare(b.name);
    });
  }, [schedules]);

  const handleToggle = async (schedule: ProjectScheduleView) => {
    if (paused || archived || !schedule.ownedByMe) return;
    const routineId = schedule.routineRef || schedule.scheduleId;
    const nextEnabled = schedule.status !== "enabled";
    setBusyId(schedule.scheduleId);
    setActionError(null);
    setNotice(null);
    try {
      await client.toggleProjectSchedule(project.projectId, routineId, nextEnabled);
      setLocalTick((n) => n + 1);
    } catch (err) {
      setActionError(err);
    } finally {
      setBusyId(null);
    }
  };

  const handleTestRun = async (schedule: ProjectScheduleView) => {
    if (paused || archived || !schedule.ownedByMe) return;
    const routineId = schedule.routineRef || schedule.scheduleId;
    setBusyId(schedule.scheduleId);
    setActionError(null);
    setNotice(null);
    try {
      await client.testRunProjectSchedule(project.projectId, routineId);
      setNotice(t("projectScheduleTestSent"));
      setLocalTick((n) => n + 1);
    } catch (err) {
      setActionError(err);
    } finally {
      setBusyId(null);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    const routineId = deleteTarget.routineRef || deleteTarget.scheduleId;
    setDeleting(true);
    setActionError(null);
    try {
      await client.deleteProjectSchedule(project.projectId, routineId);
      setDeleteTarget(null);
      setLocalTick((n) => n + 1);
    } catch (err) {
      setActionError(err);
    } finally {
      setDeleting(false);
    }
  };

  return (
    <section className="pt-4 pb-5" data-testid="project-schedules-panel">
      <div className="mb-1.5 flex items-center justify-between">
        <h3 className="bs-inspector-section-title !mb-0">{t("projectInspectorTabSchedules")}</h3>
        {canCreate ? (
          <IconButton
            label={t("projectScheduleNew")}
            size="sm"
            onClick={onCreateSchedule}
            data-testid="project-new-schedule-btn"
          >
            <Plus size={14} strokeWidth={1.8} />
          </IconButton>
        ) : null}
      </div>

      {notice ? (
        <div
          role="status"
          className="mb-2 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2.5 py-1.5 text-caption text-[var(--text-primary)]"
        >
          {notice}
        </div>
      ) : null}

      <ErrorBar error={error} t={t} onRetry={() => setLocalTick((n) => n + 1)} />
      <ErrorBar error={actionError} t={t} />

      {sortedSchedules === null ? (
        <div className="flex justify-center py-6 text-[var(--text-tertiary)]">
          <Spinner size={14} />
        </div>
      ) : sortedSchedules.length === 0 ? (
        <p className="py-4 text-center text-caption leading-relaxed text-[var(--text-tertiary)]">
          {error ? t("projectScheduleLoadFailed") : t("projectScheduleEmpty")}
        </p>
      ) : (
        <ul className="space-y-1" data-testid="project-schedules-list">
          {sortedSchedules.map((schedule) => {
            const desc = describeRoutineSchedule(scheduleToBotRoutine(schedule), locale, tv);
            const pendingDelete = Boolean(schedule.pendingDelete);
            const isPausedOrDisabled = pendingDelete || schedule.status !== "enabled";
            const ownerBits = [
              schedule.botDisplayName,
              schedule.ownerDisplayName || schedule.ownerMemberId,
            ]
              .filter(Boolean)
              .join(" · ");
            const timingBits = [
              desc,
              schedule.timezone || null,
              schedule.nextRunAt
                ? t("projectScheduleNextRun", { time: formatTime(schedule.nextRunAt, locale) })
                : null,
            ]
              .filter(Boolean)
              .join(" · ");
            const busy = busyId === schedule.scheduleId;

            return (
              <li
                key={schedule.scheduleId}
                data-testid={`project-schedule-row-${schedule.scheduleId}`}
                data-owned={schedule.ownedByMe ? "true" : "false"}
                data-paused={isPausedOrDisabled ? "" : undefined}
                data-pending-delete={pendingDelete ? "true" : undefined}
                className="group flex items-start gap-1 rounded-[var(--radius-md)] px-1.5 transition-colors hover:bg-[var(--bg-surface-subtle)]"
              >
                <button
                  type="button"
                  disabled={pendingDelete}
                  onClick={() => {
                    if (pendingDelete) return;
                    if (schedule.ownedByMe) onEditSchedule(schedule);
                    else onViewSchedule(schedule);
                  }}
                  className="bs-inspector-routine min-w-0 flex-1 text-left outline-none focus-visible:shadow-[var(--shadow-focus)] rounded-[var(--radius-sm)] cursor-pointer disabled:cursor-default"
                  data-paused={isPausedOrDisabled ? "" : undefined}
                >
                  <span className="bs-inspector-routine-icon self-start mt-0.5" aria-hidden="true">
                    <CalendarClock strokeWidth={1.8} />
                  </span>
                  <span className="min-w-0 flex-1 space-y-0.5">
                    <span className="flex flex-wrap items-center gap-1">
                      <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                        {schedule.name}
                      </span>
                      {pendingDelete ? (
                        <Badge
                          tone="warning"
                          size="sm"
                          data-testid={`project-schedule-pending-delete-${schedule.scheduleId}`}
                        >
                          {t("projectSchedulePendingDelete")}
                        </Badge>
                      ) : (
                        <>
                          {schedule.ownedByMe && !schedule.hubSynced ? (
                            <Badge
                              tone="warning"
                              size="sm"
                              data-testid={`project-schedule-unsynced-${schedule.scheduleId}`}
                            >
                              {t("projectScheduleUnsynced")}
                            </Badge>
                          ) : null}
                          {schedule.status !== "enabled" ? (
                            <Badge tone={scheduleStatusTone(schedule.status)} size="sm">
                              {scheduleStatusLabel(schedule.status, t)}
                            </Badge>
                          ) : null}
                        </>
                      )}
                    </span>

                    {ownerBits ? (
                      <span className="block truncate text-[11.5px] text-[var(--text-secondary)]">
                        {ownerBits}
                      </span>
                    ) : null}

                    <span className="block truncate text-caption text-[var(--text-tertiary)]">
                      {timingBits}
                    </span>

                    {schedule.lastRunStatus || schedule.lastRunAt ? (
                      <span className="flex flex-wrap items-center gap-1.5 pt-0.5">
                        {schedule.lastRunStatus ? (
                          <Badge tone={runStatusTone(schedule.lastRunStatus)} size="sm">
                            {runStatusLabel(schedule.lastRunStatus, t)}
                          </Badge>
                        ) : null}
                        {schedule.lastRunAt ? (
                          <span className="text-[11px] text-[var(--text-tertiary)]">
                            {t("projectScheduleLastRun", {
                              time: formatTime(schedule.lastRunAt, locale),
                            })}
                          </span>
                        ) : null}
                      </span>
                    ) : null}
                  </span>
                </button>

                {schedule.ownedByMe && !pendingDelete && !archived && !paused ? (
                  <span className="mt-1.5 flex shrink-0 items-center gap-0.5">
                    <IconButton
                      size="sm"
                      disabled={busy}
                      label={
                        schedule.status === "enabled"
                          ? t("projectScheduleToggleDisable")
                          : t("projectScheduleToggleEnable")
                      }
                      data-testid={`project-schedule-toggle-${schedule.scheduleId}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        void handleToggle(schedule);
                      }}
                    >
                      {schedule.status === "enabled" ? (
                        <Pause size={13} strokeWidth={1.8} />
                      ) : (
                        <Power size={13} strokeWidth={1.8} />
                      )}
                    </IconButton>
                    <IconButton
                      size="sm"
                      disabled={busy}
                      label={t("projectScheduleTestRun")}
                      data-testid={`project-schedule-test-${schedule.scheduleId}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        void handleTestRun(schedule);
                      }}
                    >
                      <Play size={13} strokeWidth={1.8} />
                    </IconButton>
                    <IconButton
                      size="sm"
                      disabled={busy}
                      label={t("delete")}
                      data-testid={`project-schedule-delete-${schedule.scheduleId}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        setDeleteTarget(schedule);
                      }}
                    >
                      <Trash2 size={13} strokeWidth={1.8} />
                    </IconButton>
                  </span>
                ) : null}
              </li>
            );
          })}
        </ul>
      )}

      <Modal
        open={Boolean(deleteTarget)}
        onOpenChange={(open) => {
          if (!deleting && !open) setDeleteTarget(null);
        }}
        title={t("projectScheduleDeleteConfirmTitle")}
        description={t("projectScheduleDeleteConfirmDesc")}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={deleting}
              onClick={() => setDeleteTarget(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={deleting}
              onClick={() => void handleConfirmDelete()}
            >
              {t("delete")}
            </Button>
          </div>
        }
      />
    </section>
  );
}

/** Read-only schedule detail view for peer members' schedules (zero edit controls). */
export function ProjectScheduleReadOnlyView({
  schedule,
  locale,
  t,
}: {
  schedule: ProjectScheduleView;
  locale: Locale;
  t: EntT;
}) {
  const tv = useCallback(
    (key: AppMessageKey, vars: Record<string, string | number>) =>
      translateVars(locale, key, vars),
    [locale],
  );
  const desc = describeRoutineSchedule(scheduleToBotRoutine(schedule), locale, tv);

  return (
    <div
      className="flex flex-col gap-4 px-4 pt-3 pb-6"
      data-testid="project-schedule-readonly-view"
    >
      <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2 text-caption text-[var(--text-secondary)]">
        {t("projectScheduleReadOnlyHint")}
      </div>

      <div className="space-y-1">
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="text-[14px] font-semibold text-[var(--text-primary)]">{schedule.name}</h3>
          <Badge tone={scheduleStatusTone(schedule.status)} size="sm">
            {scheduleStatusLabel(schedule.status, t)}
          </Badge>
          {schedule.lastRunStatus ? (
            <Badge tone={runStatusTone(schedule.lastRunStatus)} size="sm">
              {runStatusLabel(schedule.lastRunStatus, t)}
            </Badge>
          ) : null}
        </div>
      </div>

      <dl className="space-y-3 text-body-sm">
        <div>
          <dt className="text-caption text-[var(--text-tertiary)]">
            {t("projectScheduleBotLabel")}
          </dt>
          <dd className="text-[var(--text-primary)]">{schedule.botDisplayName || "—"}</dd>
        </div>

        <div>
          <dt className="text-caption text-[var(--text-tertiary)]">
            {t("projectScheduleOwnerLabel")}
          </dt>
          <dd className="text-[var(--text-primary)]">
            {schedule.ownerDisplayName || schedule.ownerMemberId}
          </dd>
        </div>

        <div>
          <dt className="text-caption text-[var(--text-tertiary)]">
            {t("projectScheduleTriggerLabel")}
          </dt>
          <dd className="text-[var(--text-primary)]">
            {desc}
            {schedule.cronExpression ? (
              <span className="ml-1.5 font-mono text-caption text-[var(--text-tertiary)]">
                ({schedule.cronExpression})
              </span>
            ) : null}
          </dd>
        </div>

        {schedule.timezone ? (
          <div>
            <dt className="text-caption text-[var(--text-tertiary)]">
              {t("projectScheduleTimezone")}
            </dt>
            <dd className="text-[var(--text-primary)]">{schedule.timezone}</dd>
          </div>
        ) : null}

        {schedule.promptSummary ? (
          <div>
            <dt className="text-caption text-[var(--text-tertiary)]">
              {t("projectSchedulePromptLabel")}
            </dt>
            <dd className="mt-1 whitespace-pre-wrap rounded-[var(--radius-md)] bg-[var(--bg-surface-subtle)] p-2.5 text-caption text-[var(--text-secondary)]">
              {schedule.promptSummary}
            </dd>
          </div>
        ) : null}

        {schedule.nextRunAt ? (
          <div className="text-caption text-[var(--text-secondary)]">
            {t("projectScheduleNextRun", { time: formatTime(schedule.nextRunAt, locale) })}
          </div>
        ) : null}

        {schedule.lastRunAt ? (
          <div className="text-caption text-[var(--text-secondary)]">
            {t("projectScheduleLastRun", { time: formatTime(schedule.lastRunAt, locale) })}
          </div>
        ) : null}
      </dl>
    </div>
  );
}
