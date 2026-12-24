import { useEffect, useMemo, useState } from "react";
import { Crown, Plus, UserRound, X } from "lucide-react";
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

  useEffect(() => {
    if (!api?.getGroupMemberBotIds) {
      setMemberIds(null);
      return;
    }
    const controller = new AbortController();
    setMemberIds(undefined);
    setMutationError(null);
    setRemoveTarget(null);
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

  return (
    <section aria-label={t("inspectorMembers")} className="flex flex-col gap-2">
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

      <ul aria-label={t("inspectorMembers")} className="flex flex-col gap-0.5">
        <li className="flex h-10 items-center gap-2.5 rounded-[var(--radius-md)] px-2 text-body-sm text-[var(--text-secondary)]">
          <span className="grid size-7 shrink-0 place-items-center rounded-full bg-[var(--bg-surface-subtle)]">
            <UserRound size={15} strokeWidth={1.75} />
          </span>
          <span className="min-w-0 flex-1 truncate">{t("inspectorYou")}</span>
        </li>

        {memberIds.map((id) => {
          const bot = botById.get(id);
          const name = bot?.name || t("groupBotFallback");
          const isCoordinator = groupMode === "coordinated" && coordinatorBotId === id;
          return (
            <li
              key={id}
              className="group flex h-10 items-center gap-1 rounded-[var(--radius-md)] px-1 transition-colors hover:bg-[var(--bg-surface-subtle)]"
            >
              <button
                type="button"
                aria-label={tv("groupOpenBotChat", { name })}
                onClick={() => bot && onSelectBot?.(bot.id)}
                className="flex min-w-0 flex-1 items-center gap-2.5 rounded-[var(--radius-sm)] px-1 py-1 text-left outline-none focus-visible:shadow-[var(--shadow-focus)]"
              >
                <BotAvatar
                  size={28}
                  icon={bot?.icon}
                  color={bot?.color}
                  avatarUrl={bot?.avatarUrl}
                  fallbackName={name}
                />
                <span className="min-w-0 flex-1 truncate text-body-sm text-[var(--text-primary)]">
                  {name}
                </span>
                {isCoordinator && (
                  <Badge tone="accent" className="shrink-0 gap-1">
                    <Crown size={10} aria-hidden="true" />
                    {t("groupCoordinatorBadge")}
                  </Badge>
                )}
              </button>

              {api?.updateGroupMembers && (
                <button
                  type="button"
                  aria-label={tv("groupRemoveMember", { name })}
                  disabled={memberIds.length <= 1 || mutating}
                  onClick={() => bot && setRemoveTarget(bot)}
                  className="mr-0.5 grid size-6 shrink-0 place-items-center rounded-[var(--radius-sm)] text-[var(--text-tertiary)] opacity-0 transition-opacity hover:bg-[var(--bg-surface-hover)] hover:text-[var(--text-primary)] focus:opacity-100 group-hover:opacity-100 disabled:pointer-events-none disabled:opacity-0"
                >
                  <X size={13} strokeWidth={1.8} />
                </button>
              )}
            </li>
          );
        })}
      </ul>

      {api?.updateGroupMembers && (
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              disabled={memberIds.length >= limit || addableBots.length === 0 || mutating}
              className="bs-inspector-action-row text-[var(--text-secondary)] disabled:opacity-45"
              data-testid="group-add-member-btn"
            >
              <Plus size={15} strokeWidth={1.75} />
              <span>{t("groupAddMember")}</span>
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="start" className="w-60">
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
