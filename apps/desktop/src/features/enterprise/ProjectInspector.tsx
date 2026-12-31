import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronLeft, FolderKanban, RefreshCw, Settings, X } from "lucide-react";
import { Badge, IconButton, SegmentedControl, Tooltip } from "../../components/ui";
import type { Locale } from "../../lib/theme";
import type { BotSummary, PreviewDocumentTarget } from "../../lib/types";
import {
  InspectorRoutineEditor,
  type RoutineEditorAdapter,
} from "../workspace/InspectorRoutineEditor";
import type { EnterpriseClient } from "./client";
import { ProjectKnowledgePanel } from "./ProjectKnowledgePanel";
import { ProjectMembersSection } from "./ProjectMembersSection";
import {
  ProjectScheduleReadOnlyView,
  ProjectSchedulesPanel,
} from "./ProjectSchedulesPanel";
import { errorText, useEntT } from "./shared";
import type {
  ProjectMentionTarget,
  ProjectParticipantView,
  ProjectScheduleView,
  ProjectSeatView,
  ProjectSummaryView,
} from "./types";

type ProjectInspectorTab = "schedules" | "knowledge";
type ProjectInspectorMode = "summary" | "schedule-edit" | "schedule-view";

export interface ProjectInspectorProps {
  project: ProjectSummaryView;
  client: EnterpriseClient;
  bots: BotSummary[];
  locale: Locale;
  paused: boolean;
  currentUserId?: string | null;
  /** Bumps when `enterprise.project.knowledge_changed` arrives or a delivery is saved to knowledge. */
  knowledgeRefreshSeq?: number;
  /** Bumps when `enterprise.project.schedule_changed` arrives. */
  scheduleRefreshSeq?: number;
  /** Fallback enterprise refresh sequence when dedicated event plumbing is unavailable. */
  enterpriseRefreshSeq?: number;
  onOpenProjectSpaces?: (projectId: string) => void;
  onSelectBot?: (botId: string) => void;
  onInsertMention?: (target: ProjectMentionTarget, token: string) => void;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  onRefreshChat?: () => void;
  onChanged?: () => void;
  onClose: () => void;
}

/**
 * Right-side inspector for enterprise project spaces (Spec 024.1), structurally aligned with
 * `BotInspector` (header, centered avatar, members section, segmented tabs, and routine editor).
 */
export function ProjectInspector({
  project,
  client,
  bots,
  locale,
  paused,
  currentUserId = null,
  knowledgeRefreshSeq = 0,
  scheduleRefreshSeq = 0,
  enterpriseRefreshSeq = 0,
  onOpenProjectSpaces,
  onSelectBot,
  onInsertMention,
  onPreviewDocument,
  onRefreshChat,
  onChanged,
  onClose,
}: ProjectInspectorProps) {
  const t = useEntT(locale);
  const [mode, setMode] = useState<ProjectInspectorMode>("summary");
  const [tab, setTab] = useState<ProjectInspectorTab>("schedules");
  const [editingRoutineId, setEditingRoutineId] = useState<string | null>(null);
  const [viewingSchedule, setViewingSchedule] = useState<ProjectScheduleView | null>(null);

  const [seats, setSeats] = useState<ProjectSeatView[]>([]);
  const [participants, setParticipants] = useState<ProjectParticipantView[]>([]);
  const [seatsLoading, setSeatsLoading] = useState(true);
  const [seatsError, setSeatsError] = useState<unknown>(null);

  const [manualRefreshSeq, setManualRefreshSeq] = useState(0);
  const [localScheduleSeq, setLocalScheduleSeq] = useState(0);

  // Reset mode when switching projects
  useEffect(() => {
    setMode("summary");
    setEditingRoutineId(null);
    setViewingSchedule(null);
  }, [project.projectId]);

  const loadSeats = useCallback(async () => {
    setSeatsLoading(true);
    setSeatsError(null);
    try {
      const res = await client.listProjectSeats(project.projectId);
      setSeats(res.seats);
      setParticipants(res.participants);
    } catch (err) {
      setSeatsError(err);
    } finally {
      setSeatsLoading(false);
    }
  }, [client, project.projectId]);

  useEffect(() => {
    void loadSeats();
  }, [loadSeats, manualRefreshSeq, enterpriseRefreshSeq]);

  const mySeats = useMemo(() => {
    const mySeatIds = new Set(project.mySeats.map((s) => s.seatId));
    if (seats.length > 0) {
      const matched = seats.filter(
        (s) =>
          s.status !== "REMOVED" &&
          (mySeatIds.has(s.seatId) || (Boolean(currentUserId) && s.ownerMemberId === currentUserId)),
      );
      if (matched.length > 0) return matched;
    }
    return project.mySeats.filter((s) => s.status !== "REMOVED");
  }, [project.mySeats, seats, currentUserId]);

  const myAuthorizedSeat = useMemo(
    () => mySeats.find((s) => s.status === "AUTHORIZED") ?? null,
    [mySeats],
  );

  const myBoundBotLabel = useMemo(() => {
    if (!myAuthorizedSeat) return null;
    const localBot = myAuthorizedSeat.primaryBotId
      ? bots.find((b) => b.id === myAuthorizedSeat.primaryBotId)
      : bots.find((b) => b.isPrimary);
    return (
      myAuthorizedSeat.botDisplayName ||
      localBot?.name ||
      myAuthorizedSeat.mentionHandle ||
      myAuthorizedSeat.seatId
    );
  }, [myAuthorizedSeat, bots]);

  const scheduleEditorAdapter = useMemo<RoutineEditorAdapter>(
    () => ({
      loadDetail: async (routineId) => {
        const detail = await client.getProjectScheduleDetail(project.projectId, routineId);
        return {
          name: detail.name,
          prompt: detail.prompt,
          scheduleKind: detail.scheduleKind,
          cronExpressions: detail.cronExpressions,
          intervalSeconds: detail.intervalSeconds,
          timezone: detail.timezone,
          enabled: detail.enabled,
          executions: detail.executions,
        };
      },
      create: async (payload) => {
        await client.createProjectSchedule(project.projectId, {
          name: payload.name,
          prompt: payload.prompt,
          scheduleKind: payload.scheduleKind === "interval" ? "interval" : "cron",
          cronExpressions: payload.cronExpressions,
          intervalSeconds: payload.intervalSeconds,
          timezone: payload.timezone,
          enabled: payload.enabled,
        });
      },
      update: async (routineId, payload) => {
        await client.updateProjectSchedule(project.projectId, routineId, {
          name: payload.name,
          prompt: payload.prompt,
          scheduleKind: payload.scheduleKind === "interval" ? "interval" : "cron",
          cronExpressions: payload.cronExpressions,
          intervalSeconds: payload.intervalSeconds,
          timezone: payload.timezone,
          enabled: payload.enabled,
        });
      },
      toggle: async (routineId, enabled) => {
        await client.toggleProjectSchedule(project.projectId, routineId, enabled);
      },
      testRun: async (routineId) => {
        await client.testRunProjectSchedule(project.projectId, routineId);
      },
      delete: async (routineId) => {
        await client.deleteProjectSchedule(project.projectId, routineId);
      },
      listExecutions: async (routineId) => {
        const detail = await client.getProjectScheduleDetail(project.projectId, routineId);
        return detail.executions;
      },
    }),
    [client, project.projectId],
  );

  const handleRefreshAll = () => {
    setManualRefreshSeq((n) => n + 1);
    onRefreshChat?.();
    onChanged?.();
  };

  const effectiveScheduleSeq = scheduleRefreshSeq + enterpriseRefreshSeq + manualRefreshSeq + localScheduleSeq;
  // Reset knowledge pagination ONLY on knowledge events for this project or explicit manual refresh.
  const effectiveKnowledgeSeq = knowledgeRefreshSeq + manualRefreshSeq;

  return (
    <>
      <header
        className="bs-inspector-mode-header"
        data-testid={`project-inspector-header-${mode}`}
      >
        <div className="flex items-center justify-start">
          {mode !== "summary" && (
            <IconButton
              label={t("back")}
              size="sm"
              onClick={() => {
                setMode("summary");
                setEditingRoutineId(null);
                setViewingSchedule(null);
              }}
              data-testid="project-inspector-back-btn"
            >
              <ChevronLeft size={16} strokeWidth={1.8} />
            </IconButton>
          )}
        </div>

        <span className="truncate text-center text-body-sm font-semibold text-[var(--text-primary)]">
          {mode === "summary" ? project.name : t("projectInspectorScheduleTitle")}
        </span>

        <div
          className="flex items-center justify-end gap-[2px]"
          data-testid="project-inspector-header-actions"
        >
          {mode === "summary" && (
            <>
              <Tooltip content={t("refresh")} side="bottom">
                <IconButton
                  label={t("refresh")}
                  size="sm"
                  onClick={handleRefreshAll}
                  data-testid="project-inspector-refresh-btn"
                >
                  <RefreshCw size={15} strokeWidth={1.75} />
                </IconButton>
              </Tooltip>
              {onOpenProjectSpaces ? (
                <Tooltip content={t("projectManageSpaces")} side="bottom">
                  <IconButton
                    label={t("projectManageSpaces")}
                    size="sm"
                    onClick={() => onOpenProjectSpaces(project.projectId)}
                    data-testid="project-inspector-settings-btn"
                  >
                    <Settings size={15} strokeWidth={1.75} />
                  </IconButton>
                </Tooltip>
              ) : null}
            </>
          )}
          <IconButton
            label={t("close")}
            size="sm"
            onClick={onClose}
            data-testid="project-inspector-close-btn"
          >
            <X strokeWidth={1.75} />
          </IconButton>
        </div>
      </header>

      <div
        className="bs-inspector-scroll"
        data-testid={
          mode === "summary" ? "project-inspector-body" : "project-inspector-schedule-body"
        }
        onScroll={(event) => {
          const el = event.currentTarget;
          el.dataset.scrolled = el.scrollTop > 0 ? "true" : "false";
        }}
      >
        {mode === "schedule-edit" ? (
          <InspectorRoutineEditor
            adapter={scheduleEditorAdapter}
            allowedScheduleKinds={["cron", "interval"]}
            showTimezone
            timezoneLabel={t("projectScheduleTimezone")}
            headerNote={
              myBoundBotLabel ? (
                <div
                  data-testid="project-schedule-bound-bot-hint"
                  className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2 text-caption text-[var(--text-secondary)]"
                >
                  {t("projectScheduleBoundBotHint", { bot: myBoundBotLabel })}
                </div>
              ) : null
            }
            formatError={(err) => errorText(err, t)}
            routineId={editingRoutineId}
            locale={locale}
            onMutated={() => setLocalScheduleSeq((n) => n + 1)}
            onSaved={() => {
              setLocalScheduleSeq((n) => n + 1);
              setEditingRoutineId(null);
              setMode("summary");
            }}
            onDeleted={() => {
              setEditingRoutineId(null);
              setLocalScheduleSeq((n) => n + 1);
              setMode("summary");
            }}
          />
        ) : mode === "schedule-view" && viewingSchedule ? (
          <ProjectScheduleReadOnlyView schedule={viewingSchedule} locale={locale} t={t} />
        ) : (
          <div className="flex min-h-full flex-col gap-4 px-4 pt-3">
            {/* Centered project avatar matching the group inspector avatar */}
            <div className="flex shrink-0 flex-col items-center gap-1.5 pt-1 text-center">
              <span className="bs-inspector-avatar !mb-0">
                <span
                  className="grid size-full place-items-center"
                  style={{
                    background: "var(--status-enterprise-bg)",
                    color: "var(--status-enterprise-fg)",
                  }}
                >
                  <FolderKanban size={24} strokeWidth={1.75} />
                </span>
              </span>
              <div className="flex flex-wrap items-center justify-center gap-1.5">
                <Badge tone="enterprise" size="sm">
                  {t("projectTag")}
                </Badge>
                {project.status === "ARCHIVED" ? (
                  <Badge tone="neutral" size="sm">
                    {t("projectArchivedTag")}
                  </Badge>
                ) : null}
              </div>
            </div>

            <section className="shrink-0">
              <ProjectMembersSection
                project={project}
                seats={seats}
                participants={participants}
                loading={seatsLoading}
                error={seatsError}
                bots={bots}
                currentUserId={currentUserId}
                t={t}
                onRetry={() => void loadSeats()}
                onSelectBot={onSelectBot}
                onInsertMention={onInsertMention}
                onOpenProjectSpaces={onOpenProjectSpaces}
              />
            </section>

            <section className="flex flex-1 flex-col">
              <SegmentedControl<ProjectInspectorTab>
                ariaLabel={project.name}
                size="sm"
                fullWidth
                className="shrink-0"
                value={tab}
                onChange={setTab}
                options={[
                  { value: "schedules", label: t("projectInspectorTabSchedules") },
                  { value: "knowledge", label: t("projectInspectorTabKnowledge") },
                ]}
              />

              {tab === "schedules" ? (
                <ProjectSchedulesPanel
                  project={project}
                  client={client}
                  locale={locale}
                  t={t}
                  paused={paused}
                  hasAuthorizedSeat={Boolean(myAuthorizedSeat)}
                  refreshSeq={effectiveScheduleSeq}
                  onCreateSchedule={() => {
                    setEditingRoutineId(null);
                    setViewingSchedule(null);
                    setMode("schedule-edit");
                  }}
                  onEditSchedule={(schedule) => {
                    setEditingRoutineId(schedule.routineRef || schedule.scheduleId);
                    setViewingSchedule(null);
                    setMode("schedule-edit");
                  }}
                  onViewSchedule={(schedule) => {
                    setViewingSchedule(schedule);
                    setEditingRoutineId(null);
                    setMode("schedule-view");
                  }}
                />
              ) : (
                <ProjectKnowledgePanel
                  project={project}
                  client={client}
                  locale={locale}
                  t={t}
                  paused={paused}
                  refreshSeq={effectiveKnowledgeSeq}
                  onPreviewDocument={onPreviewDocument}
                />
              )}
            </section>
          </div>
        )}
      </div>
    </>
  );
}
