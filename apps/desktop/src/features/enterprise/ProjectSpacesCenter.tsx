import { useMemo, useState } from "react";
import { FolderKanban, MessageSquare, ShieldCheck } from "lucide-react";
import { Badge, Button, Card, Switch, type BadgeTone } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import type { EntKey } from "../../i18n/enterprise";
import { isParticipatingProjectChat, type EnterpriseClient } from "./client";
import { EmptyState, ErrorBar, PanelHeader, useLoad, type EntT } from "./shared";
import type { ProjectSeatStatus, ProjectSeatView, ProjectSummaryView } from "./types";

export interface ProjectSpacesCenterProps {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  bots: BotSummary[];
  paused: boolean;
  refreshSeq?: number;
  /** Focus/highlight a specific project when navigated from a project chat Authorize banner. */
  focusProjectId?: string | null;
  onOpenProjectChat?: (projectId: string) => void;
  onChanged?: () => void;
}

const SEAT_STATUS_TONE: Record<string, BadgeTone> = {
  AUTHORIZED: "success",
  PENDING_AUTHORIZATION: "warning",
  REVOKED: "danger",
  REMOVED: "neutral",
};

function seatStatusLabel(status: ProjectSeatStatus, t: EntT): string {
  const key = `projectSeatStatus_${status}` as EntKey;
  if (
    status === "AUTHORIZED" ||
    status === "PENDING_AUTHORIZATION" ||
    status === "REVOKED" ||
    status === "REMOVED"
  ) {
    return t(key);
  }
  return status;
}

function projectRoleLabel(role: string | null, t: EntT): string {
  if (!role) return t("projectRole_PROJECT_MEMBER");
  const upper = role.trim().toUpperCase();
  if (upper === "PROJECT_ADMIN" || upper === "WORKSPACE_ADMIN" || upper === "ADMIN") {
    return t("projectRole_PROJECT_ADMIN");
  }
  if (upper === "PROJECT_MEMBER" || upper === "MEMBER") return t("projectRole_PROJECT_MEMBER");
  return role;
}

/**
 * Unified Project Spaces & External Collaboration management page (Hub Spec 014 Req 3, 4 / Task 4.5).
 * Displays all non-guest participating projects, per-project primary-bot seat authorization
 * switches, pending task counts, discoverable-only projects, and auto-accept rules.
 */
export function ProjectSpacesCenter({
  client,
  t,
  bots,
  paused,
  refreshSeq = 0,
  focusProjectId = null,
  onOpenProjectChat,
  onChanged,
}: ProjectSpacesCenterProps) {
  const projectsLoad = useLoad(() => client.listProjects(), true, [client, refreshSeq]);
  const [busySeatIds, setBusySeatIds] = useState<Record<string, boolean>>({});
  const [draftBotIds, setDraftBotIds] = useState<Record<string, string>>({});
  const [actionError, setActionError] = useState<unknown>(null);

  const allProjects = projectsLoad.data ?? [];

  const eligibleBots = useMemo(() => {
    const active = bots.filter(
      (b) =>
        b.status === "active" &&
        (!b.enterpriseLifecycle || b.enterpriseLifecycle === "active") &&
        (!b.spaceType || b.spaceType === "enterprise"),
    );
    return [...active].sort((a, b) => Number(Boolean(b.isPrimary)) - Number(Boolean(a.isPrimary)));
  }, [bots]);

  const defaultBotId = useMemo(
    () => eligibleBots.find((b) => b.isPrimary)?.id ?? eligibleBots[0]?.id ?? "",
    [eligibleBots],
  );

  const resolveSelectedBotId = (seat: ProjectSeatView): string => {
    const draft = draftBotIds[seat.seatId];
    if (draft && eligibleBots.some((b) => b.id === draft)) {
      return draft;
    }
    if (seat.primaryBotId && eligibleBots.some((b) => b.id === seat.primaryBotId)) {
      return seat.primaryBotId;
    }
    return defaultBotId;
  };

  const myProjects = useMemo(
    () => allProjects.filter((p) => isParticipatingProjectChat(p)),
    [allProjects],
  );

  const discoverableProjects = useMemo(
    () => allProjects.filter((p) => p.participation === "discoverable" && p.status !== "ARCHIVED"),
    [allProjects],
  );

  const toggleSeatAuthorization = async (
    project: ProjectSummaryView,
    seat: ProjectSeatView,
    authorize: boolean,
    explicitBotId?: string,
  ) => {
    setBusySeatIds((prev) => ({ ...prev, [seat.seatId]: true }));
    setActionError(null);
    try {
      const botId = authorize ? explicitBotId ?? resolveSelectedBotId(seat) : undefined;
      const updatedSeat = await client.setProjectSeatAuthorization(
        project.projectId,
        seat.seatId,
        authorize ? "authorize" : "revoke",
        botId ? { botId } : undefined,
      );
      if (authorize && updatedSeat.primaryBotId) {
        setDraftBotIds((prev) => {
          const next = { ...prev };
          delete next[seat.seatId];
          return next;
        });
      }
      projectsLoad.setData((prev) =>
        (prev ?? []).map((p) => {
          if (p.projectId !== project.projectId) return p;
          const nextSeats = p.mySeats.map((s) => (s.seatId === seat.seatId ? { ...s, ...updatedSeat } : s));
          const wasAuth = seat.status === "AUTHORIZED";
          const isNowAuth = updatedSeat.status === "AUTHORIZED";
          const delta = isNowAuth === wasAuth ? 0 : isNowAuth ? 1 : -1;
          return {
            ...p,
            mySeats: nextSeats,
            authorizedSeatCount: Math.max(0, p.authorizedSeatCount + delta),
          };
        }),
      );
      onChanged?.();
    } catch (err) {
      setActionError(err);
    } finally {
      setBusySeatIds((prev) => {
        const next = { ...prev };
        delete next[seat.seatId];
        return next;
      });
    }
  };

  return (
    <div data-testid="enterprise-project-spaces" className="space-y-6">
      <section>
        <PanelHeader
          title={t("navProjects")}
          intro={t("projectSpacesIntro")}
          loading={projectsLoad.loading}
          onRefresh={projectsLoad.reload}
          t={t}
        />
        <ErrorBar error={projectsLoad.error} t={t} onRetry={projectsLoad.reload} />
        <ErrorBar error={actionError} t={t} />

        <h3 className="mb-2 px-0.5 text-[12px] font-semibold uppercase tracking-[0.04em] text-[var(--text-tertiary)]">
          {t("projectMySpaces")}
        </h3>

        {projectsLoad.data && myProjects.length === 0 ? (
          <EmptyState>{t("projectEmptySpaces")}</EmptyState>
        ) : null}

        <div className="space-y-3">
          {myProjects.map((project) => {
            const activeMySeats = project.mySeats.filter((s) => s.status !== "REMOVED");
            const archived = project.status === "ARCHIVED";
            const focused = focusProjectId === project.projectId;
            return (
              <Card
                key={project.projectId}
                padded
                selected={focused}
                accentStripe={
                  activeMySeats.some((s) => s.status !== "AUTHORIZED") && !archived ? "warning" : "none"
                }
                data-testid={`project-space-card-${project.projectId}`}
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span
                        className="inline-flex size-6 shrink-0 items-center justify-center rounded-[7px]"
                        style={{
                          background: "var(--status-enterprise-bg)",
                          color: "var(--status-enterprise-fg)",
                        }}
                      >
                        <FolderKanban className="size-3.5" strokeWidth={1.9} />
                      </span>
                      <span className="truncate text-[14.5px] font-semibold text-[var(--text-primary)]">
                        {project.name}
                      </span>
                      <Badge tone={archived ? "neutral" : "success"} size="sm">
                        {archived ? t("projectArchivedTag") : t("projectActiveTag")}
                      </Badge>
                      <Badge tone="enterprise" size="sm">
                        {projectRoleLabel(project.myRole, t)}
                      </Badge>
                    </div>
                    {project.description ? (
                      <p className="mt-1.5 text-[12.5px] leading-5 text-[var(--text-secondary)]">
                        {project.description}
                      </p>
                    ) : null}
                    <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[12px] text-[var(--text-tertiary)]">
                      <span>{t("projectPendingTasks", { count: project.pendingTaskCount })}</span>
                      <span>
                        {t("projectSeatsSummary", {
                          authorized: project.authorizedSeatCount,
                          total: project.seatCount,
                        })}
                      </span>
                    </div>
                  </div>
                  {onOpenProjectChat ? (
                    <Button
                      size="xs"
                      variant="secondary"
                      leftIcon={<MessageSquare className="size-3.5" strokeWidth={1.75} />}
                      onClick={() => onOpenProjectChat(project.projectId)}
                    >
                      {t("projectOpenChat")}
                    </Button>
                  ) : null}
                </div>

                <div className="mt-3 border-t border-[var(--border-hairline)] pt-3">
                  <div className="mb-1.5 flex items-center gap-1.5 text-[11.5px] font-medium text-[var(--text-tertiary)]">
                    <ShieldCheck className="size-3.5" strokeWidth={1.75} />
                    <span>{t("projectMySeat")}</span>
                  </div>
                  {activeMySeats.length === 0 ? (
                    <p className="text-[12.5px] text-[var(--text-tertiary)]">{t("projectSpaceNoSeat")}</p>
                  ) : (
                    <div className="space-y-2">
                      {activeMySeats.map((seat) => {
                        const isAuthorized = seat.status === "AUTHORIZED";
                        const busy = Boolean(busySeatIds[seat.seatId]);
                        const selectedBotId = resolveSelectedBotId(seat);
                        const isChangingAuthorizedBot =
                          isAuthorized &&
                          Boolean(selectedBotId) &&
                          Boolean(seat.primaryBotId) &&
                          selectedBotId !== seat.primaryBotId;
                        const seatTitle =
                          seat.mentionHandle
                            ? `@${seat.mentionHandle}`
                            : seat.botDisplayName || seat.instanceId;
                        return (
                          <div
                            key={seat.seatId}
                            data-testid={`project-seat-row-${seat.seatId}`}
                            className="space-y-2 rounded-lg bg-[var(--bg-surface-subtle)] px-3 py-2.5"
                          >
                            <div className="flex flex-wrap items-center justify-between gap-3">
                              <div className="min-w-0 flex-1">
                                <div className="flex flex-wrap items-center gap-2">
                                  <span className="truncate text-[13px] font-medium text-[var(--text-primary)]">
                                    {seatTitle}
                                  </span>
                                  <Badge tone={SEAT_STATUS_TONE[seat.status] ?? "neutral"} size="sm" dot>
                                    {seatStatusLabel(seat.status, t)}
                                  </Badge>
                                </div>
                                <div className="mt-0.5 text-[11.5px] text-[var(--text-tertiary)]">
                                  {t("projectSeatAuthorizeLabel")}
                                </div>
                              </div>
                              <Switch
                                checked={isAuthorized}
                                disabled={paused || archived || busy}
                                ariaLabel={`${t("projectSeatAuthorizeLabel")}: ${project.name}`}
                                onCheckedChange={(checked) =>
                                  void toggleSeatAuthorization(project, seat, checked)
                                }
                              />
                            </div>

                            <div className="flex flex-wrap items-center gap-2 border-t border-[var(--border-hairline)] pt-2">
                              <label
                                htmlFor={`seat-bot-select-${seat.seatId}`}
                                className="text-[11.5px] font-medium text-[var(--text-tertiary)]"
                              >
                                {t("projectSeatBotLabel")}
                              </label>
                              {eligibleBots.length === 0 ? (
                                <span className="text-[12px] text-[var(--text-tertiary)]">
                                  {t("projectSeatNoActiveBots")}
                                </span>
                              ) : (
                                <>
                                  <select
                                    id={`seat-bot-select-${seat.seatId}`}
                                    data-testid={`project-seat-bot-select-${seat.seatId}`}
                                    value={selectedBotId}
                                    disabled={paused || archived || busy}
                                    onChange={(e) => {
                                      const nextId = e.target.value;
                                      setDraftBotIds((prev) => ({ ...prev, [seat.seatId]: nextId }));
                                    }}
                                    className="h-7 min-w-[160px] max-w-[260px] rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-[12.5px] text-[var(--text-primary)] outline-none focus:border-[var(--border-focus)]"
                                  >
                                    {eligibleBots.map((bot) => (
                                      <option key={bot.id} value={bot.id}>
                                        {bot.isPrimary
                                          ? `${bot.name} (${t("projectSeatPrimaryTag")})`
                                          : bot.name}
                                      </option>
                                    ))}
                                  </select>
                                  {isChangingAuthorizedBot ? (
                                    <Button
                                      size="xs"
                                      variant="primary"
                                      disabled={paused || archived || busy}
                                      data-testid={`project-seat-replace-btn-${seat.seatId}`}
                                      onClick={() =>
                                        void toggleSeatAuthorization(
                                          project,
                                          seat,
                                          true,
                                          selectedBotId,
                                        )
                                      }
                                    >
                                      {t("projectSeatReplaceBot")}
                                    </Button>
                                  ) : null}
                                </>
                              )}
                            </div>

                            {isChangingAuthorizedBot ? (
                              <p className="text-[11.5px] leading-4 text-[var(--text-tertiary)]">
                                {t("projectSeatReplaceHint")}
                              </p>
                            ) : null}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              </Card>
            );
          })}
        </div>

        {discoverableProjects.length > 0 ? (
          <div className="mt-5">
            <h3 className="mb-2 px-0.5 text-[12px] font-semibold uppercase tracking-[0.04em] text-[var(--text-tertiary)]">
              {t("projectDiscoverableSpaces")}
            </h3>
            <div className="space-y-2">
              {discoverableProjects.map((project) => (
                <Card
                  key={project.projectId}
                  padded
                  data-testid={`discoverable-project-${project.projectId}`}
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <FolderKanban className="size-4 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                    <span className="truncate text-[13.5px] font-medium text-[var(--text-primary)]">
                      {project.name}
                    </span>
                    <Badge tone="neutral" size="sm">
                      {t("projectDiscoverableBadge")}
                    </Badge>
                  </div>
                  {project.description ? (
                    <p className="mt-1 text-[12px] text-[var(--text-secondary)]">{project.description}</p>
                  ) : null}
                </Card>
              ))}
            </div>
          </div>
        ) : null}
      </section>
    </div>
  );
}
