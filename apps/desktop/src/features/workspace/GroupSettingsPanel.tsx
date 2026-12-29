import { useState, useEffect, useMemo, useRef, useCallback } from "react";
import { Crown, Trash2 } from "lucide-react";
import { Badge, Button, Input, SegmentedControl, Select, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary, GroupWakePolicy } from "../../lib/types";
import { GroupAvatarEditor } from "./GroupAvatarEditor";
import {
  COORDINATED_GROUP_MEMBER_LIMIT,
  RELAY_GROUP_MEMBER_LIMIT,
} from "./GroupMembersSection";

function goalStatusMessageKey(status: string): AppMessageKey | null {
  switch (status) {
    case "drafting":
      return "groupGoalStatusDrafting";
    case "active":
      return "groupGoalStatusActive";
    case "paused":
      return "groupGoalStatusPaused";
    case "complete":
      return "groupGoalStatusComplete";
    case "stopped":
      return "groupGoalStatusStopped";
    default:
      return null;
  }
}

export interface GroupSettingsPanelProps {
  api: WorkspaceApi | null;
  channelId: string;
  name: string;
  description?: string | null;
  groupMode?: string | null;
  coordinatorBotId?: string | null;
  wakePolicy?: GroupWakePolicy;
  notificationsMuted?: boolean;
  hasAvatar?: boolean;
  avatarUrl?: string | null;
  bots: BotSummary[];
  locale: Locale;
  disbandDisabled?: boolean;
  onChanged?: () => void;
  onDisband?: (group: { id: string; name: string }) => void;
}

export function GroupSettingsPanel({
  api,
  channelId,
  name,
  description,
  groupMode,
  coordinatorBotId,
  wakePolicy,
  notificationsMuted,
  hasAvatar = false,
  avatarUrl,
  bots,
  locale,
  disbandDisabled = false,
  onChanged,
  onDisband,
}: GroupSettingsPanelProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [draft, setDraft] = useState({ name, description: description ?? "" });
  const [profileState, setProfileState] = useState<"idle" | "saving" | "error">("idle");
  const [memberIds, setMemberIds] = useState<string[]>([]);
  const [modeDraft, setModeDraft] = useState<"relay" | "coordinated">(
    groupMode === "coordinated" ? "coordinated" : "relay",
  );
  const [coordinatorDraft, setCoordinatorDraft] = useState<string | null>(
    coordinatorBotId ?? null,
  );
  const [wakeDraft, setWakeDraft] = useState<GroupWakePolicy>(wakePolicy ?? "chief_first");
  const [objectiveForm, setObjectiveForm] = useState({ title: "", criteria: "" });
  const [savedObjective, setSavedObjective] = useState({ title: "", criteria: "" });
  const [goalStatus, setGoalStatus] = useState<string | null>(null);
  const [coordSave, setCoordSave] = useState<"idle" | "saving" | "saved" | "error">("idle");
  const [muted, setMuted] = useState(Boolean(notificationsMuted));
  const [savingMute, setSavingMute] = useState(false);
  const [avatarBust, setAvatarBust] = useState(0);
  const [localHasAvatar, setLocalHasAvatar] = useState(hasAvatar);

  const draftRef = useRef(draft);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const revRef = useRef(0);

  useEffect(() => {
    const next = { name, description: description ?? "" };
    draftRef.current = next;
    setDraft(next);
    setProfileState("idle");
  }, [channelId, name, description]);

  useEffect(() => {
    setModeDraft(groupMode === "coordinated" ? "coordinated" : "relay");
    setCoordinatorDraft(coordinatorBotId ?? null);
    setWakeDraft(wakePolicy ?? "chief_first");
    setMuted(Boolean(notificationsMuted));
    setLocalHasAvatar(hasAvatar);
    setCoordSave("idle");
  }, [channelId, groupMode, coordinatorBotId, wakePolicy, notificationsMuted, hasAvatar]);

  useEffect(() => {
    if (!api) return;
    const controller = new AbortController();
    void api
      .getGroupMemberBotIds?.(channelId, controller.signal)
      .then((ids) => {
        if (!controller.signal.aborted) setMemberIds(ids);
      })
      .catch(() => {});
    void api
      .getGroupTasksSummary?.(channelId, controller.signal)
      .then((summary) => {
        if (controller.signal.aborted) return;
        const loadedObjective = {
          title: summary.goal?.title ?? "",
          criteria: summary.goal?.criteria ?? "",
        };
        setObjectiveForm(loadedObjective);
        setSavedObjective(loadedObjective);
        setGoalStatus(summary.goal?.status ?? null);
      })
      .catch(() => {});
    return () => controller.abort();
  }, [api, channelId]);

  const memberBots = useMemo(() => {
    const byId = new Map(bots.map((b) => [b.id, b]));
    return memberIds.map((id) => byId.get(id)).filter((b): b is BotSummary => Boolean(b));
  }, [bots, memberIds]);

  const effectiveCoordinatorId =
    coordinatorDraft && memberBots.some((b) => b.id === coordinatorDraft)
      ? coordinatorDraft
      : (memberBots[0]?.id ?? null);

  const persistProfile = useCallback(
    async (next: { name: string; description: string }) => {
      if (!api?.updateGroupProfile) return;
      const reqRev = ++revRef.current;
      setProfileState("saving");
      try {
        await api.updateGroupProfile(channelId, {
          name: next.name.trim() || name || "New Group",
          description: next.description,
        });
        if (reqRev === revRef.current) setProfileState("idle");
        onChanged?.();
      } catch {
        if (reqRev === revRef.current) setProfileState("error");
      }
    },
    [api, channelId, name, onChanged],
  );

  const queueProfile = (next: { name: string; description: string }) => {
    draftRef.current = next;
    setDraft(next);
    if (timerRef.current) clearTimeout(timerRef.current);
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      void persistProfile(draftRef.current);
    }, 400);
  };

  const flushProfile = () => {
    if (!timerRef.current) return;
    clearTimeout(timerRef.current);
    timerRef.current = null;
    void persistProfile(draftRef.current);
  };

  const persistProfileRef = useRef(persistProfile);
  persistProfileRef.current = persistProfile;

  useEffect(
    () => () => {
      revRef.current += 1;
      if (!timerRef.current) return;
      clearTimeout(timerRef.current);
      timerRef.current = null;
      void persistProfileRef.current(draftRef.current).catch(() => {});
    },
    [channelId],
  );

  const saveCoordination = async () => {
    if (!api?.updateGroupCoordination) return;
    setCoordSave("saving");
    try {
      const nextCoordinator = modeDraft === "coordinated" ? effectiveCoordinatorId : null;
      const updateBody: {
        groupMode: "relay" | "coordinated";
        coordinatorBotId: string | null;
        wakePolicy: GroupWakePolicy;
        goalTitle?: string;
        goalCriteria?: string;
      } = {
        groupMode: modeDraft,
        coordinatorBotId: nextCoordinator,
        wakePolicy: wakeDraft,
      };
      if (objectiveForm.title !== savedObjective.title) {
        updateBody.goalTitle = objectiveForm.title;
      }
      if (objectiveForm.criteria !== savedObjective.criteria) {
        updateBody.goalCriteria = objectiveForm.criteria;
      }
      await api.updateGroupCoordination(channelId, updateBody);
      setCoordinatorDraft(nextCoordinator);
      setSavedObjective(objectiveForm);
      setCoordSave("saved");
      onChanged?.();
    } catch {
      setCoordSave("error");
    }
  };

  const relayTooMany = memberBots.length > RELAY_GROUP_MEMBER_LIMIT;
  const resolvedAvatarUrl =
    avatarUrl && avatarBust > 0
      ? `${avatarUrl}${avatarUrl.includes("?") ? "&" : "?"}v=${avatarBust}`
      : avatarUrl;
  const statusKey = goalStatus ? goalStatusMessageKey(goalStatus) : null;

  return (
    <div className="flex flex-col gap-5 px-4 pt-3 pb-6" data-testid="group-settings-panel">
      <GroupAvatarEditor
        groupName={draft.name || name}
        hasAvatar={localHasAvatar}
        avatarUrl={resolvedAvatarUrl}
        locale={locale}
        onUpload={async (bytes, mimeType) => {
          if (!api?.uploadGroupAvatar) return;
          await api.uploadGroupAvatar(channelId, bytes, mimeType);
          setLocalHasAvatar(true);
          setAvatarBust((n) => n + 1);
          onChanged?.();
        }}
        onRemove={
          api?.deleteGroupAvatar
            ? async () => {
                await api.deleteGroupAvatar!(channelId);
                setLocalHasAvatar(false);
                setAvatarBust((n) => n + 1);
                onChanged?.();
              }
            : undefined
        }
      />

      {/* Name & Description */}
      <div className="bs-inspector-settings-group !border-t-0 !pt-0">
        <div className="flex flex-col gap-1">
          <label htmlFor={`grp-name-${channelId}`} className="text-caption text-[var(--text-secondary)]">
            {t("botSettingsNameLabel")}
          </label>
          <Input
            id={`grp-name-${channelId}`}
            aria-label={t("botSettingsNameLabel")}
            maxLength={80}
            placeholder={t("groupSettingsNamePlaceholder")}
            value={draft.name}
            onChange={(e) => queueProfile({ ...draft, name: e.target.value })}
            onBlur={flushProfile}
          />
        </div>

        <div className="flex flex-col gap-1">
          <label htmlFor={`grp-desc-${channelId}`} className="text-caption text-[var(--text-secondary)]">
            {t("botSettingsDescriptionLabel")}
          </label>
          <textarea
            id={`grp-desc-${channelId}`}
            aria-label={t("botSettingsDescriptionLabel")}
            className="bs-inspector-textarea min-h-20 resize-none"
            maxLength={2000}
            placeholder={t("groupSettingsDescPlaceholder")}
            value={draft.description}
            onChange={(e) => queueProfile({ ...draft, description: e.target.value })}
            onBlur={flushProfile}
          />
        </div>

        {profileState === "error" && (
          <p role="alert" className="text-caption text-[var(--status-danger-text)]">
            {t("botSettingsSaveError")}
          </p>
        )}
      </div>

      {/* Coordination & Goal */}
      <section aria-label={t("groupCoordinationSection")} className="bs-inspector-settings-group">
        <div className="flex items-center gap-2">
          <h3 className="bs-inspector-settings-heading !mb-0">{t("groupCoordinationSection")}</h3>
          {modeDraft === "coordinated" && (
            <Badge tone="accent" className="gap-1">
              <Crown size={11} aria-hidden="true" />
              {t("groupCoordinatedBadge")}
            </Badge>
          )}
        </div>

        <div className="flex flex-col gap-1.5">
          <span className="text-caption text-[var(--text-secondary)]">{t("groupModeLabel")}</span>
          <SegmentedControl<"relay" | "coordinated">
            ariaLabel={t("groupModeLabel")}
            size="sm"
            fullWidth
            value={modeDraft}
            onChange={(next) => {
              if (next === "relay" && relayTooMany) return;
              setModeDraft(next);
              setCoordSave("idle");
            }}
            options={[
              { value: "relay", label: t("groupModeRelay"), disabled: relayTooMany },
              { value: "coordinated", label: t("groupModeCoordinated") },
            ]}
          />
          <p className="text-caption text-[var(--text-tertiary)]">
            {modeDraft === "coordinated"
              ? tv("groupModeCoordinatedDesc", { count: COORDINATED_GROUP_MEMBER_LIMIT })
              : tv("groupModeRelayDesc", { count: RELAY_GROUP_MEMBER_LIMIT })}
          </p>
          {relayTooMany && modeDraft === "coordinated" && (
            <p className="text-caption text-[var(--status-warning-text)]">
              {tv("groupModeRelayLimitHint", { count: RELAY_GROUP_MEMBER_LIMIT })}
            </p>
          )}
        </div>

        {modeDraft === "coordinated" && (
          <>
            <div className="flex flex-col gap-1">
              <label
                htmlFor={`grp-coord-${channelId}`}
                className="text-caption text-[var(--text-secondary)]"
              >
                {t("groupCoordinatorLabel")}
              </label>
              <Select
                id={`grp-coord-${channelId}`}
                variant="inspector"
                aria-label={t("groupCoordinatorLabel")}
                disabled={coordSave === "saving" || memberBots.length === 0}
                value={effectiveCoordinatorId ?? ""}
                placeholder={t("groupCoordinatorEmpty")}
                options={
                  memberBots.length === 0
                    ? [{ value: "", label: t("groupCoordinatorEmpty") }]
                    : memberBots.map((m) => ({ value: m.id, label: m.name }))
                }
                onValueChange={(nextValue) => {
                  setCoordinatorDraft(nextValue || null);
                  setCoordSave("idle");
                }}
              />
            </div>

            <div className="flex flex-col gap-1.5">
              <span className="text-caption text-[var(--text-secondary)]">
                {t("groupWakePolicyLabel")}
              </span>
              <SegmentedControl<GroupWakePolicy>
                ariaLabel={t("groupWakePolicyLabel")}
                size="sm"
                fullWidth
                value={wakeDraft}
                onChange={(next) => {
                  setWakeDraft(next);
                  setCoordSave("idle");
                }}
                options={[
                  { value: "chief_first", label: t("groupWakeChiefFirst") },
                  { value: "all_turns", label: t("groupWakeAllTurns") },
                ]}
              />
              <p className="text-caption text-[var(--text-tertiary)]">
                {wakeDraft === "chief_first"
                  ? t("groupWakeChiefFirstDesc")
                  : t("groupWakeAllTurnsDesc")}
              </p>
            </div>
          </>
        )}

        <div className="flex flex-col gap-1">
          <div className="flex items-center gap-2">
            <label
              htmlFor={`grp-goal-title-${channelId}`}
              className="text-caption text-[var(--text-secondary)]"
            >
              {t("groupGoalTitleLabel")}
            </label>
            {statusKey && <Badge tone="neutral">{t(statusKey)}</Badge>}
          </div>
          <Input
            id={`grp-goal-title-${channelId}`}
            aria-label={t("groupGoalTitleLabel")}
            maxLength={200}
            placeholder={t("groupGoalTitlePlaceholder")}
            value={objectiveForm.title}
            onChange={(ev) => {
              setObjectiveForm((prev) => ({ ...prev, title: ev.target.value }));
              setCoordSave("idle");
            }}
          />
        </div>

        <div className="flex flex-col gap-1">
          <label
            htmlFor={`grp-goal-criteria-${channelId}`}
            className="text-caption text-[var(--text-secondary)]"
          >
            {t("groupGoalCriteriaLabel")}
          </label>
          <textarea
            id={`grp-goal-criteria-${channelId}`}
            aria-label={t("groupGoalCriteriaLabel")}
            className="bs-inspector-textarea min-h-20 resize-none"
            maxLength={4000}
            placeholder={t("groupGoalCriteriaPlaceholder")}
            value={objectiveForm.criteria}
            onChange={(ev) => {
              setObjectiveForm((prev) => ({ ...prev, criteria: ev.target.value }));
              setCoordSave("idle");
            }}
          />
        </div>

        <div className="flex items-center gap-2">
          <Button
            variant="primary"
            size="sm"
            loading={coordSave === "saving"}
            disabled={modeDraft === "coordinated" && memberBots.length === 0}
            onClick={() => void saveCoordination()}
            data-testid="group-coordination-save-btn"
          >
            {coordSave === "saving" ? t("groupCoordinationSaving") : t("groupCoordinationSave")}
          </Button>
          {coordSave === "saved" && (
            <span className="text-caption text-[var(--text-secondary)]">
              {t("groupCoordinationSaved")}
            </span>
          )}
        </div>

        {coordSave === "error" && (
          <p role="alert" className="text-caption text-[var(--status-danger-text)]">
            {t("groupCoordinationSaveFailed")}
          </p>
        )}
      </section>

      {/* Do Not Disturb */}
      <div className="bs-inspector-settings-group">
        <div className="flex items-center justify-between gap-3">
          <label
            htmlFor={`grp-dnd-${channelId}`}
            className="text-body-sm text-[var(--text-primary)]"
          >
            {t("groupDoNotDisturb")}
          </label>
          <Switch
            id={`grp-dnd-${channelId}`}
            ariaLabel={t("groupDoNotDisturb")}
            checked={muted}
            disabled={savingMute}
            onCheckedChange={async (checked) => {
              if (!api?.setChannelNotificationMute) return;
              setSavingMute(true);
              try {
                await api.setChannelNotificationMute(channelId, checked);
                setMuted(checked);
                onChanged?.();
              } finally {
                setSavingMute(false);
              }
            }}
          />
        </div>
      </div>

      {onDisband && (
        <div className="bs-inspector-settings-group flex flex-col gap-1">
          <button
            type="button"
            disabled={disbandDisabled}
            onClick={() => onDisband({ id: channelId, name: draft.name.trim() || name })}
            className="bs-inspector-action-row text-[var(--status-danger-text)] disabled:opacity-45"
            data-testid="group-disband-btn"
          >
            <Trash2 size={15} strokeWidth={1.75} />
            <span>{t("disbandGroupMenu")}</span>
          </button>
          <p className="px-2 text-caption text-[var(--text-tertiary)]">
            {t("disbandGroupSettingsHint")}
          </p>
        </div>
      )}
    </div>
  );
}
