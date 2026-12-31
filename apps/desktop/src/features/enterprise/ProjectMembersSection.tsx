import { useMemo, useState } from "react";
import { ChevronDown, ShieldAlert, UserRound } from "lucide-react";
import { BotAvatar, botToneVar } from "../../components/brand/BotAvatar";
import { Badge, Button, Spinner } from "../../components/ui";
import type { EntKey } from "../../i18n/enterprise";
import type { BotSummary } from "../../lib/types";
import type { EntT } from "./shared";
import type {
  ProjectMentionTarget,
  ProjectParticipantView,
  ProjectSeatView,
  ProjectSummaryView,
} from "./types";

const COLLAPSED_MEMBER_ROWS = 8;

export interface ProjectMembersSectionProps {
  project: ProjectSummaryView;
  seats: ProjectSeatView[];
  participants: ProjectParticipantView[];
  loading: boolean;
  error: unknown;
  bots: BotSummary[];
  currentUserId?: string | null;
  t: EntT;
  onRetry?: () => void;
  onSelectBot?: (botId: string) => void;
  onInsertMention?: (target: ProjectMentionTarget, token: string) => void;
  onOpenProjectSpaces?: (projectId: string) => void;
}

function isSeatOnline(seat: ProjectSeatView): boolean {
  if (typeof seat.online === "boolean") return seat.online;
  const h = (seat.instanceHealth ?? "").trim().toLowerCase();
  return h === "healthy" || h === "online" || h === "ready" || h === "active";
}

function seatStatusLabel(status: string, t: EntT): string {
  if (
    status === "AUTHORIZED" ||
    status === "PENDING_AUTHORIZATION" ||
    status === "REVOKED" ||
    status === "REMOVED"
  ) {
    return t(`projectSeatStatus_${status}` as EntKey);
  }
  return status;
}

function seatStatusTone(
  status: string,
): "success" | "warning" | "danger" | "neutral" {
  switch (status) {
    case "AUTHORIZED":
      return "success";
    case "PENDING_AUTHORIZATION":
      return "warning";
    case "REVOKED":
      return "danger";
    default:
      return "neutral";
  }
}

const UUID_LIKE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Hub may echo a raw bot id as the display name before the seat is authorized. */
function readableName(value: string | null | undefined): string | null {
  const v = (value ?? "").trim();
  return v && !UUID_LIKE.test(v) ? v : null;
}

function participantRoleLabel(role: string | null, t: EntT): string | null {
  if (!role) return null;
  const normalized = role.trim().toUpperCase();
  if (normalized === "PROJECT_ADMIN" || normalized === "WORKSPACE_ADMIN") {
    return t("projectRole_PROJECT_ADMIN");
  }
  if (normalized === "PROJECT_MEMBER" || normalized === "MEMBER") {
    return t("projectRole_PROJECT_MEMBER");
  }
  return role;
}

/**
 * Project members section inside `ProjectInspector`, mirroring `GroupMembersSection`'s visual style.
 * Renders one merged list: each primary-bot seat appears as "<bot>-<owner>" (with @handle,
 * authorization status and online dot), followed by non-guest participants who own no seat.
 */
export function ProjectMembersSection({
  project,
  seats,
  participants,
  loading,
  error,
  bots,
  currentUserId = null,
  t,
  onRetry,
  onSelectBot,
  onInsertMention,
  onOpenProjectSpaces,
}: ProjectMembersSectionProps) {
  const [expanded, setExpanded] = useState(false);

  const activeSeats = useMemo(
    () => seats.filter((s) => s.status !== "REMOVED"),
    [seats],
  );
  const nonGuestHumans = useMemo(
    () =>
      participants.filter(
        (p) => !p.projectRole || p.projectRole.trim().toUpperCase() !== "GUEST",
      ),
    [participants],
  );

  const seatOwnerIds = useMemo(
    () => new Set(activeSeats.map((s) => s.ownerMemberId)),
    [activeSeats],
  );
  const participantById = useMemo(
    () => new Map(participants.map((p) => [p.memberId, p])),
    [participants],
  );
  const humansWithoutSeat = useMemo(
    () => nonGuestHumans.filter((p) => !seatOwnerIds.has(p.memberId)),
    [nonGuestHumans, seatOwnerIds],
  );

  const mySeatIdSet = useMemo(
    () => new Set(project.mySeats.map((s) => s.seatId)),
    [project.mySeats],
  );
  const botById = useMemo(() => new Map(bots.map((b) => [b.id, b])), [bots]);
  const primaryLocalBot = useMemo(
    () => bots.find((b) => b.isPrimary) ?? null,
    [bots],
  );

  const isMySeat = (seat: ProjectSeatView): boolean =>
    mySeatIdSet.has(seat.seatId) ||
    (Boolean(currentUserId) && seat.ownerMemberId === currentUserId);

  const sortedSeats = useMemo(
    () =>
      [...activeSeats].sort((a, b) => {
        const aMine = isMySeat(a) ? 0 : 1;
        const bMine = isMySeat(b) ? 0 : 1;
        if (aMine !== bMine) return aMine - bMine;
        return (a.botDisplayName || a.mentionHandle || a.seatId).localeCompare(
          b.botDisplayName || b.mentionHandle || b.seatId,
        );
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [activeSeats, mySeatIdSet, currentUserId],
  );

  if (loading && activeSeats.length === 0 && nonGuestHumans.length === 0) {
    return (
      <div className="flex justify-center py-5">
        <Spinner size={16} />
      </div>
    );
  }

  if (error && activeSeats.length === 0 && nonGuestHumans.length === 0) {
    return (
      <div
        role="alert"
        className="text-center text-caption text-[var(--text-secondary)]"
      >
        {t("projectInspectorMembersLoadFailed")}{" "}
        {onRetry ? (
          <button
            type="button"
            className="underline cursor-pointer"
            onClick={onRetry}
          >
            {t("retry")}
          </button>
        ) : null}
      </div>
    );
  }

  const totalMembers = sortedSeats.length + humansWithoutSeat.length;
  const canCollapse = totalMembers > COLLAPSED_MEMBER_ROWS;
  const visibleSeats =
    canCollapse && !expanded
      ? sortedSeats.slice(0, COLLAPSED_MEMBER_ROWS)
      : sortedSeats;
  const remainingSlots = Math.max(
    0,
    COLLAPSED_MEMBER_ROWS - visibleSeats.length,
  );
  const visibleHumans =
    canCollapse && !expanded
      ? humansWithoutSeat.slice(0, remainingSlots)
      : humansWithoutSeat;

  const archived = project.status === "ARCHIVED";

  return (
    <section
      aria-label={t("projectInspectorMembersTitle")}
      className="flex flex-col gap-2.5"
      data-testid="project-members-section"
    >
      <div className="flex flex-wrap items-center gap-2 px-1 text-caption text-[var(--text-secondary)]">
        <span className="font-medium">{t("projectInspectorMembersTitle")}</span>
        <span className="tabular-nums text-[var(--text-tertiary)]">
          {totalMembers}
        </span>
      </div>

      {totalMembers === 0 ? (
        <p className="px-1 text-caption text-[var(--text-tertiary)]">
          {t("projectInspectorMembersEmpty")}
        </p>
      ) : (
        <div className="flex flex-col gap-0.5">
          {visibleSeats.length > 0 && (
            <ul
              className="flex flex-col gap-0.5"
              data-testid="project-members-seats-list"
            >
              {visibleSeats.map((seat) => {
                const mine = isMySeat(seat);
                const localBot =
                  (seat.primaryBotId
                    ? botById.get(seat.primaryBotId)
                    : undefined) ?? (mine ? primaryLocalBot : undefined);
                const botName =
                  readableName(seat.botDisplayName) ||
                  readableName(localBot?.name) ||
                  t("projectSenderPrimaryBot");
                const ownerName =
                  readableName(seat.ownerDisplayName) ||
                  readableName(
                    participantById.get(seat.ownerMemberId)?.displayName,
                  );
                const title = ownerName ? `${botName}-${ownerName}` : botName;
                const ownerRole = participantRoleLabel(
                  participantById.get(seat.ownerMemberId)?.projectRole ?? null,
                  t,
                );
                const handle =
                  seat.mentionHandle ||
                  seat.botDisplayName ||
                  seat.ownerDisplayName ||
                  seat.seatId;
                const online = isSeatOnline(seat);
                const targetBotId = mine
                  ? (localBot?.id ?? seat.primaryBotId)
                  : null;
                const unauthorized =
                  mine && !archived && seat.status !== "AUTHORIZED";

                const handleClick = () => {
                  if (mine && targetBotId && onSelectBot) {
                    onSelectBot(targetBotId);
                    return;
                  }
                  onInsertMention?.(
                    {
                      kind: "seat",
                      seatId: seat.seatId,
                      handle: seat.mentionHandle ?? handle,
                      displayName: botName,
                    },
                    handle,
                  );
                };

                return (
                  <li
                    key={seat.seatId}
                    data-testid={`project-member-seat-${seat.seatId}`}
                    className="flex items-center gap-1.5 rounded-[var(--radius-md)] px-1.5 py-1.5 transition-colors hover:bg-[var(--bg-surface-subtle)]"
                  >
                    <button
                      type="button"
                      onClick={handleClick}
                      aria-label={
                        mine && targetBotId
                          ? t("projectMemberOpenMyBot", { name: botName })
                          : t("projectMemberInsertMention", {
                              name: `@${handle}`,
                            })
                      }
                      className="flex min-w-0 flex-1 items-center gap-2.5 text-left outline-none focus-visible:shadow-[var(--shadow-focus)] rounded-[var(--radius-sm)] cursor-pointer"
                    >
                      <span className="relative grid size-9 shrink-0 place-items-center rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)]">
                        <span className="size-full overflow-hidden rounded-[9px]">
                          {(() => {
                            const resolvedIcon =
                              localBot?.icon ?? seat.botIcon ?? null;
                            const resolvedColor =
                              localBot?.color ?? seat.botColor ?? null;
                            return (
                              <BotAvatar
                                size={36}
                                icon={resolvedIcon}
                                color={resolvedColor}
                                avatarUrl={localBot?.avatarUrl}
                                fallbackName={
                                  resolvedIcon ? botName : undefined
                                }
                                className="!rounded-none"
                              >
                                <span
                                  data-testid={`project-seat-avatar-letter-${seat.seatId}`}
                                  className="grid size-full place-items-center text-[14px] font-semibold select-none"
                                  style={{
                                    background: botToneVar(resolvedColor),
                                    color: "var(--avatar-fg)",
                                  }}
                                >
                                  {(botName.trim()[0] ?? "?").toUpperCase()}
                                </span>
                              </BotAvatar>
                            );
                          })()}
                        </span>
                        <span
                          title={
                            online
                              ? t("projectSeatOnline")
                              : t("projectSeatOffline")
                          }
                          aria-label={
                            online
                              ? t("projectSeatOnline")
                              : t("projectSeatOffline")
                          }
                          data-testid={`project-seat-online-dot-${seat.seatId}`}
                          data-online={online ? "true" : "false"}
                          className="absolute -right-0.5 -bottom-0.5 size-2.5 rounded-full ring-2 ring-[var(--bg-canvas-elevated)]"
                          style={{
                            background: online
                              ? "var(--status-success-dot, #22c55e)"
                              : "var(--text-tertiary)",
                          }}
                        />
                      </span>

                      <span className="min-w-0 flex-1">
                        <span className="flex items-center gap-1.5">
                          <span
                            data-testid={`project-seat-title-${seat.seatId}`}
                            className="truncate text-[13px] font-medium text-[var(--text-primary)]"
                          >
                            {title}
                          </span>
                          <Badge tone={seatStatusTone(seat.status)} size="sm">
                            {seatStatusLabel(seat.status, t)}
                          </Badge>
                        </span>
                        <span className="block truncate text-[11.5px] text-[var(--text-tertiary)]">
                          @{handle}
                          {ownerRole ? ` · ${ownerRole}` : ""}
                        </span>
                      </span>
                    </button>

                    {unauthorized && onOpenProjectSpaces ? (
                      <Button
                        size="xs"
                        variant="primary"
                        data-testid={`project-member-authorize-${seat.seatId}`}
                        leftIcon={<ShieldAlert size={11} strokeWidth={2} />}
                        onClick={(e) => {
                          e.stopPropagation();
                          onOpenProjectSpaces(project.projectId);
                        }}
                      >
                        {t("projectGoAuthorize")}
                      </Button>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}

          {visibleHumans.length > 0 && (
            <ul
              className="flex flex-col gap-0.5"
              data-testid="project-members-humans-list"
            >
              {visibleHumans.map((person) => {
                const roleLabel = participantRoleLabel(person.projectRole, t);
                return (
                  <li
                    key={person.memberId}
                    data-testid={`project-member-human-${person.memberId}`}
                  >
                    <button
                      type="button"
                      onClick={() =>
                        onInsertMention?.(
                          {
                            kind: "member",
                            memberId: person.memberId,
                            displayName: person.displayName,
                          },
                          person.displayName,
                        )
                      }
                      aria-label={t("projectMemberInsertMention", {
                        name: person.displayName,
                      })}
                      className="flex w-full items-center gap-2.5 rounded-[var(--radius-md)] px-1.5 py-1.5 text-left transition-colors hover:bg-[var(--bg-surface-subtle)] outline-none focus-visible:shadow-[var(--shadow-focus)] cursor-pointer"
                    >
                      <span className="grid size-8 shrink-0 place-items-center rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-[var(--text-secondary)]">
                        <UserRound size={15} strokeWidth={1.7} />
                      </span>
                      <span className="min-w-0 flex-1 truncate text-[13px] text-[var(--text-primary)]">
                        {person.displayName}
                      </span>
                      {roleLabel ? (
                        <Badge tone="neutral" size="sm">
                          {roleLabel}
                        </Badge>
                      ) : null}
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      )}

      {canCollapse && (
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          className="mx-auto inline-flex items-center gap-1 rounded-[var(--radius-sm)] px-2.5 py-1 text-caption text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-surface-subtle)] hover:text-[var(--text-primary)] focus-visible:shadow-[var(--shadow-focus)] cursor-pointer"
          data-testid="project-members-toggle-all"
        >
          <span>
            {expanded
              ? t("projectInspectorShowLessMembers")
              : t("projectInspectorShowAllMembers")}
          </span>
          <ChevronDown
            size={14}
            strokeWidth={1.8}
            className={
              expanded
                ? "rotate-180 transition-transform"
                : "transition-transform"
            }
            aria-hidden="true"
          />
        </button>
      )}
    </section>
  );
}
