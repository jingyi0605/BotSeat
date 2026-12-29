import { useEffect, useMemo, useState } from "react";
import { ChevronDown, Crown, Plus, UserRound, X } from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import {
  Badge,
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Modal,
  Spinner,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";

export const RELAY_GROUP_MEMBER_LIMIT = 5;
export const COORDINATED_GROUP_MEMBER_LIMIT = 12;

/** Maximum grid tiles shown before collapsing behind "Show All" (3 rows x 4 columns). */
const COLLAPSED_GRID_SLOTS = 12;

export function groupMemberLimit(groupMode?: string | null): number {
  return groupMode === "coordinated" ? COORDINATED_GROUP_MEMBER_LIMIT : RELAY_GROUP_MEMBER_LIMIT;
}

export interface GroupMembersSectionProps {
  api: WorkspaceApi | null;
  channelId: string;
  groupMode?: string | null;
  coordinatorBotId?: string | null;
  bots: BotSummary[];
  locale: Locale;
  onSelectBot?: (botId: string) => void;
  onMembersChanged?: (memberIds: string[]) => void;
}

export function GroupMembersSection({
  api,
  channelId,
  groupMode,
  coordinatorBotId,
  bots,
  locale,
  onSelectBot,
  onMembersChanged,
}: GroupMembersSectionProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [memberIds, setMemberIds] = useState<string[] | null | undefined>(undefined);
  const [attempt, setAttempt] = useState(0);
  const [mutating, setMutating] = useState(false);
  const [mutationError, setMutationError] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<BotSummary | null>(null);
  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    if (!api?.getGroupMemberBotIds) {
      setMemberIds(null);
      return;
    }
    const controller = new AbortController();
    setMemberIds(undefined);
    setMutationError(null);
    setRemoveTarget(null);
    setExpanded(false);
    void api
      .getGroupMemberBotIds(channelId, controller.signal)
      .then((ids) => {
        if (!controller.signal.aborted) setMemberIds(ids);
      })
      .catch(() => {
        if (!controller.signal.aborted) setMemberIds(null);
      });
    return () => controller.abort();
  }, [api, channelId, attempt]);

  const botById = useMemo(() => new Map(bots.map((b) => [b.id, b])), [bots]);
  const memberIdSet = useMemo(() => new Set(memberIds ?? []), [memberIds]);
  const addableBots = useMemo(
    () => bots.filter((b) => b.status !== "archived" && !memberIdSet.has(b.id)),
    [bots, memberIdSet],
  );
  const limit = groupMemberLimit(groupMode);

  const applyMembers = async (nextIds: string[], errorMessage: string) => {
    if (!api?.updateGroupMembers) return false;
    setMutating(true);
    setMutationError(null);
    try {
      const saved = await api.updateGroupMembers(
        channelId,
        nextIds,
        groupMode === "coordinated" ? coordinatorBotId : undefined,
      );
      setMemberIds(saved.length > 0 ? saved : nextIds);
      onMembersChanged?.(saved.length > 0 ? saved : nextIds);
      return true;
    } catch {
      setMutationError(errorMessage);
      return false;
    } finally {
      setMutating(false);
    }
  };

  if (memberIds === undefined) {
    return (
      <div className="flex justify-center py-5">
        <Spinner size={16} />
      </div>
    );
  }

  if (memberIds === null) {
    return (
      <div role="alert" className="text-center text-caption text-[var(--text-secondary)]">
        {t("inspectorMembersFailed")}{" "}
        <button type="button" className="underline" onClick={() => setAttempt((n) => n + 1)}>
          {t("retry")}
        </button>
      </div>
    );
  }

  const hasAddTile = Boolean(api?.updateGroupMembers);
  const totalSlots = 1 + memberIds.length + (hasAddTile ? 1 : 0);
  const canCollapse = totalSlots > COLLAPSED_GRID_SLOTS;
  const maxVisibleBots = COLLAPSED_GRID_SLOTS - 1 - (hasAddTile ? 1 : 0);
  const visibleMemberIds =
    canCollapse && !expanded ? memberIds.slice(0, maxVisibleBots) : memberIds;

  return (
    <section aria-label={t("inspectorMembers")} className="flex flex-col gap-2.5">
      <div className="flex flex-wrap items-center gap-2 px-1 text-caption text-[var(--text-secondary)]">
        <span className="font-medium">{t("groupMembersCount")}</span>
        <span className="tabular-nums text-[var(--text-tertiary)]">
          {memberIds.length}/{limit}
        </span>
        {groupMode === "coordinated" && (
          <Badge tone="accent" className="gap-1">
            <Crown size={11} aria-hidden="true" />
            {t("groupCoordinatedBadge")}
          </Badge>
        )}
      </div>

      <ul
        aria-label={t("inspectorMembers")}
        className="grid grid-cols-4 gap-x-2 gap-y-3.5 px-1 pt-0.5"
        data-testid="group-members-grid"
      >
        <li className="flex min-w-0 flex-col items-center gap-1.5">
          <span className="grid size-[54px] shrink-0 place-items-center rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-[var(--text-secondary)]">
            <UserRound size={24} strokeWidth={1.6} />
          </span>
          <span
            title={t("inspectorYou")}
            className="w-full truncate text-center text-[12px] leading-[1.35] text-[var(--text-secondary)]"
          >
            {t("inspectorYou")}
          </span>
        </li>

        {visibleMemberIds.map((id) => {
          const bot = botById.get(id);
          const name = bot?.name || t("groupBotFallback");
          const isCoordinator = groupMode === "coordinated" && coordinatorBotId === id;
          return (
            <li key={id} className="group relative flex min-w-0 flex-col items-center">
              <button
                type="button"
                aria-label={tv("groupOpenBotChat", { name })}
                onClick={() => bot && onSelectBot?.(bot.id)}
                className="flex w-full min-w-0 flex-col items-center gap-1.5 rounded-[var(--radius-sm)] outline-none focus-visible:shadow-[var(--shadow-focus)]"
              >
                <span className="relative grid size-[54px] shrink-0 place-items-center overflow-hidden rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] transition-transform duration-150 group-hover:scale-[1.02] [&_svg.bs-bot-avatar]:size-[42px]">
                  <BotAvatar
                    size={54}
                    icon={bot?.icon}
                    color={bot?.color}
                    avatarUrl={bot?.avatarUrl}
                    fallbackName={name}
                    className="!rounded-none"
                  />
                  {isCoordinator && (
                    <span
                      title={t("groupCoordinatorBadge")}
                      aria-label={t("groupCoordinatorBadge")}
                      className="absolute right-0.5 bottom-0.5 grid size-4 place-items-center rounded-full bg-[var(--accent)] text-[var(--accent-fg)] shadow-xs ring-1 ring-[var(--bg-canvas-elevated)]"
                    >
                      <Crown size={9} strokeWidth={2.2} aria-hidden="true" />
                    </span>
                  )}
                </span>
                <span
                  title={name}
                  className="w-full truncate text-center text-[12px] leading-[1.35] text-[var(--text-secondary)] transition-colors group-hover:text-[var(--text-primary)]"
                >
                  {name}
                </span>
              </button>

              {api?.updateGroupMembers && (
                <button
                  type="button"
                  aria-label={tv("groupRemoveMember", { name })}
                  disabled={memberIds.length <= 1 || mutating}
                  onClick={(e) => {
                    e.stopPropagation();
                    if (bot) setRemoveTarget(bot);
                  }}
                  className="absolute -top-1.5 right-[calc(50%-33px)] z-10 grid size-[18px] place-items-center rounded-full border border-[var(--border-subtle)] bg-[var(--bg-canvas-elevated)] text-[var(--text-secondary)] opacity-0 shadow-xs transition-opacity hover:border-[var(--border-strong)] hover:bg-[var(--bg-surface-hover)] hover:text-[var(--status-danger-text)] focus:opacity-100 group-hover:opacity-100 disabled:pointer-events-none disabled:opacity-0"
                >
                  <X size={11} strokeWidth={2.2} />
                </button>
              )}
            </li>
          );
        })}

        {hasAddTile && (
          <li className="flex min-w-0 flex-col items-center">
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button
                  type="button"
                  aria-label={t("groupAddMember")}
                  disabled={memberIds.length >= limit || addableBots.length === 0 || mutating}
                  className="group flex w-full min-w-0 flex-col items-center gap-1.5 rounded-[var(--radius-sm)] text-[var(--text-secondary)] outline-none transition-colors hover:text-[var(--text-primary)] focus-visible:shadow-[var(--shadow-focus)] disabled:cursor-not-allowed disabled:opacity-45"
                  data-testid="group-add-member-btn"
                >
                  <span className="grid size-[54px] shrink-0 place-items-center rounded-[10px] border-[1.5px] border-dashed border-[var(--border-strong)] transition-colors group-hover:border-[var(--text-tertiary)] group-hover:bg-[var(--bg-surface-subtle)] group-disabled:hover:border-[var(--border-strong)] group-disabled:hover:bg-transparent">
                    <Plus size={22} strokeWidth={1.6} />
                  </span>
                  <span className="w-full truncate text-center text-[12px] leading-[1.35]">
                    {t("groupAddMemberShort")}
                  </span>
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-60">
                {addableBots.map((candidate) => (
                  <DropdownMenuItem
                    key={candidate.id}
                    disabled={mutating}
                    onSelect={() =>
                      void applyMembers(
                        [...memberIds, candidate.id],
                        t("groupMemberAddFailed"),
                      )
                    }
                    className="flex items-center gap-2.5"
                  >
                    <BotAvatar
                      size={24}
                      icon={candidate.icon}
                      color={candidate.color}
                      avatarUrl={candidate.avatarUrl}
                      fallbackName={candidate.name}
                    />
                    <span className="min-w-0 flex-1 truncate">{candidate.name}</span>
                  </DropdownMenuItem>
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          </li>
        )}
      </ul>

      {canCollapse && (
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          className="mx-auto inline-flex items-center gap-1 rounded-[var(--radius-sm)] px-2.5 py-1 text-caption text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-surface-subtle)] hover:text-[var(--text-primary)] focus-visible:shadow-[var(--shadow-focus)]"
          data-testid="group-members-toggle-all"
        >
          <span>{expanded ? t("groupMembersShowLess") : t("groupMembersShowAll")}</span>
          <ChevronDown
            size={14}
            strokeWidth={1.8}
            className={expanded ? "rotate-180 transition-transform" : "transition-transform"}
            aria-hidden="true"
          />
        </button>
      )}

      {mutationError && (
        <p role="alert" className="px-1 text-caption text-[var(--status-danger-text)]">
          {mutationError}
        </p>
      )}

      <Modal
        open={Boolean(removeTarget)}
        onOpenChange={(open) => {
          if (!open && !mutating) setRemoveTarget(null);
        }}
        title={tv("groupRemoveMemberTitle", { name: removeTarget?.name ?? "" })}
        size="sm"
        closeLabel={t("close")}
        footer={
          <div className="flex justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={mutating}
              onClick={() => setRemoveTarget(null)}
            >
              {t("cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={mutating}
              onClick={() => {
                if (!removeTarget || memberIds.length <= 1) return;
                void applyMembers(
                  memberIds.filter((id) => id !== removeTarget.id),
                  t("groupMemberRemoveFailed"),
                ).then((ok) => {
                  if (ok) setRemoveTarget(null);
                });
              }}
            >
              {mutating ? t("groupRemoveMemberBusy") : t("groupRemoveMemberConfirm")}
            </Button>
          </div>
        }
      />
    </section>
  );
}
