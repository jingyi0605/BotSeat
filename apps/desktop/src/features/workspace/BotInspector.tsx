import { useEffect, useState } from "react";
import { ChevronLeft, Crown, Info, Settings, Users, X } from "lucide-react";
import { useResolvedAvatarSrc } from "../../components/brand/BotAvatar";
import { Badge, IconButton, SegmentedControl, Tooltip } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type { BotSummary, InspectorTarget, PreviewDocumentTarget } from "../../lib/types";
import { BotMemoryButton } from "../memory/BotMemoryButton";
import { IdentityHistoryDialog } from "../memory/IdentityHistoryDialog";
import { VncTakeoverView } from "../screen-voice/VncTakeoverView";
import { BotSettingsPanel } from "./BotSettingsPanel";
import { GroupMembersSection } from "./GroupMembersSection";
import { GroupSettingsPanel } from "./GroupSettingsPanel";
import { InspectorActivity } from "./InspectorActivity";
import { InspectorRoutineEditor } from "./InspectorRoutineEditor";
import { LibraryView } from "./LibraryView";

type InspectorTab = "activity" | "library";
type InspectorMode = "summary" | "settings" | "routine";

export interface BotInspectorProps {
  api: WorkspaceApi | null;
  target: InspectorTarget;
  /** All bots, used as forward targets for archived library files and group member pickers. */
  bots: BotSummary[];
  locale: Locale;
  isEnterprise?: boolean;
  enterprisePaused: boolean;
  /** Run to expand first (e.g. the one whose status was clicked in chat). */
  focusRunId?: string | null;
  /** Changes whenever the user asks to focus again; switches back to the activity tab. */
  focusSeq?: number;
  /** Routine to open directly when clicked from a chat timeline event pill. */
  focusRoutineId?: string | null;
  /** Changes whenever the user asks to open a routine in the inspector. */
  focusRoutineSeq?: number;
  libraryRefreshSeq?: number;
  routinesRefreshSeq?: number;
  onPreviewDocument?: (doc: PreviewDocumentTarget) => void;
  onSelectBot?: (botId: string) => void;
  onDeleteBot?: (bot: BotSummary) => void;
  /** Opens the disband confirmation for a group chat. */
  onDisbandGroup?: (group: { id: string; name: string }) => void;
  onWorkspaceChanged?: () => void;
  onClose: () => void;
}

export function BotInspector({
  api,
  target,
  bots,
  locale,
  isEnterprise = false,
  enterprisePaused,
  focusRunId,
  focusSeq = 0,
  focusRoutineId = null,
  focusRoutineSeq = 0,
  libraryRefreshSeq,
  routinesRefreshSeq: externalRoutinesRefreshSeq = 0,
  onPreviewDocument,
  onSelectBot,
  onDeleteBot,
  onDisbandGroup,
  onWorkspaceChanged,
  onClose,
}: BotInspectorProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const bot = "kind" in target && target.kind === "group" ? null : (target as BotSummary);
  const groupTarget = "kind" in target && target.kind === "group" ? target : null;

  const [mode, setMode] = useState<InspectorMode>("summary");
  const [routineReturnMode, setRoutineReturnMode] = useState<"summary" | "settings">("summary");
  const [selectedRoutineId, setSelectedRoutineId] = useState<string | null>(null);
  const [routinesRefreshSeq, setRoutinesRefreshSeq] = useState(0);
  const [tab, setTab] = useState<InspectorTab>("activity");
  const [runLogOpen, setRunLogOpen] = useState(false);
  const [identityHistoryBot, setIdentityHistoryBot] = useState<BotSummary | null>(null);
  const [botOverride, setBotOverride] = useState<{
    bot: BotSummary;
    baseUpdatedAt: string | null | undefined;
  } | null>(null);

  const resolvedGroupAvatarSrc = useResolvedAvatarSrc(
    groupTarget?.hasAvatar ? groupTarget.avatarUrl : null,
  );

  const overrideStillFresh =
    bot &&
    botOverride &&
    botOverride.bot.id === bot.id &&
    (bot.updatedAt === botOverride.baseUpdatedAt ||
      (botOverride.bot.updatedAt &&
        bot.updatedAt &&
        botOverride.bot.updatedAt >= bot.updatedAt));

  const effectiveBot = bot
    ? overrideStillFresh && botOverride
      ? { ...bot, ...botOverride.bot }
      : bot
    : null;

  useEffect(() => {
    setMode("summary");
    setSelectedRoutineId(null);
    setRunLogOpen(false);
    setIdentityHistoryBot(null);
    setBotOverride(null);
  }, [target.id]);

  useEffect(() => {
    if (focusSeq > 0) {
      setMode("summary");
      setTab("activity");
      setRunLogOpen(true);
    }
  }, [focusSeq]);

  useEffect(() => {
    if (focusRoutineSeq > 0 && focusRoutineId && bot) {
      setRoutineReturnMode("summary");
      setSelectedRoutineId(focusRoutineId);
      setMode("routine");
    }
    // Depend only on focusRoutineSeq so snapshot refreshes or botOverride updates do not hijack navigation.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusRoutineSeq]);

  const openRoutine = (routineId: string | null) => {
    setRoutineReturnMode(mode === "settings" ? "settings" : "summary");
    setSelectedRoutineId(routineId);
    setMode("routine");
  };

  const settingsTooltip = effectiveBot ? t("inspectorBotSettings") : t("inspectorGroupSettings");
  const infoTooltip = effectiveBot ? t("inspectorBotInfo") : t("inspectorGroupInfo");
  const runLogActive = mode === "summary" && tab === "activity" && runLogOpen;

  return (
    <>
      <header className="bs-inspector-mode-header" data-testid={`inspector-header-${mode}`}>
        <div className="flex items-center justify-start">
          {mode === "routine" && (
            <IconButton
              label={t("inspectorBackToPrevious")}
              size="sm"
              onClick={() => setMode(routineReturnMode)}
              data-testid="inspector-back-btn"
            >
              <ChevronLeft size={16} strokeWidth={1.8} />
            </IconButton>
          )}
        </div>
        <span className="truncate text-center text-body-sm font-semibold text-[var(--text-primary)]">
          {mode === "summary"
            ? (effectiveBot?.name ?? target.name)
            : mode === "settings"
              ? t("inspectorSettingsTitle")
              : t("inspectorRoutineTitle")}
        </span>
        <div className="flex items-center justify-end gap-[2px]" data-testid="inspector-header-actions">
          {mode !== "routine" && effectiveBot && (
            <BotMemoryButton api={api} bot={effectiveBot} locale={locale} />
          )}
          {mode === "summary" && (
            <Tooltip content={settingsTooltip} side="bottom">
              <IconButton
                label={settingsTooltip}
                size="sm"
                onClick={() => setMode("settings")}
                data-testid="inspector-settings-btn"
              >
                <Settings size={15} strokeWidth={1.75} />
              </IconButton>
            </Tooltip>
          )}
          {mode === "settings" && (
            <Tooltip content={infoTooltip} side="bottom">
              <IconButton
                label={infoTooltip}
                size="sm"
                onClick={() => setMode("summary")}
                data-testid="inspector-info-btn"
              >
                <Info size={15} strokeWidth={1.75} />
              </IconButton>
            </Tooltip>
          )}
          <IconButton
            label={t("close")}
            size="sm"
            onClick={onClose}
            data-testid="inspector-close-btn"
          >
            <X strokeWidth={1.75} />
          </IconButton>
        </div>
      </header>

      <div
        className="bs-inspector-scroll"
        data-testid={
          mode === "settings"
            ? effectiveBot
              ? "bot-inspector-settings"
              : "group-inspector-settings"
            : mode === "routine"
              ? "inspector-routine-body"
              : effectiveBot
                ? "bot-inspector-body"
                : "group-inspector-body"
        }
        onScroll={(event) => {
          const el = event.currentTarget;
          el.dataset.scrolled = el.scrollTop > 0 ? "true" : "false";
        }}
      >
        {mode === "settings" ? (
          effectiveBot ? (
            <BotSettingsPanel
              api={api}
              bot={effectiveBot}
              locale={locale}
              isEnterprise={isEnterprise}
              onBotUpdated={(updated) => {
                setBotOverride({ bot: updated, baseUpdatedAt: bot?.updatedAt });
                onWorkspaceChanged?.();
              }}
              onOpenRoutine={openRoutine}
              onOpenIdentityHistory={(b) => setIdentityHistoryBot(b)}
              onDeleteBot={onDeleteBot}
            />
          ) : groupTarget ? (
            <GroupSettingsPanel
              api={api}
              channelId={groupTarget.id}
              name={groupTarget.name}
              description={groupTarget.description}
              groupMode={groupTarget.groupMode}
              coordinatorBotId={groupTarget.coordinatorBotId}
              wakePolicy={groupTarget.wakePolicy}
              notificationsMuted={groupTarget.notificationsMuted}
              hasAvatar={groupTarget.hasAvatar}
              avatarUrl={groupTarget.avatarUrl}
              bots={bots}
              locale={locale}
              disbandDisabled={enterprisePaused}
              onChanged={onWorkspaceChanged}
              onDisband={onDisbandGroup}
            />
          ) : null
        ) : mode === "routine" ? (
          <InspectorRoutineEditor
            api={api}
            ownerKind={effectiveBot ? "bot" : "group"}
            ownerId={effectiveBot?.id ?? target.id}
            routineId={selectedRoutineId}
            locale={locale}
            onMutated={() => setRoutinesRefreshSeq((n) => n + 1)}
            onSaved={() => {
              setRoutinesRefreshSeq((n) => n + 1);
              setMode(routineReturnMode);
            }}
            onDeleted={() => {
              setSelectedRoutineId(null);
              setRoutinesRefreshSeq((n) => n + 1);
              setMode("summary");
            }}
          />
        ) : (
          <div
            className={cn(
              "flex flex-col gap-4 px-4 pt-3",
              runLogActive ? "h-full" : "min-h-full",
            )}
          >
            {groupTarget && (
              <div className="flex shrink-0 flex-col items-center gap-1.5 pt-1 text-center">
                <span className="bs-inspector-avatar !mb-0">
                  {resolvedGroupAvatarSrc ? (
                    <img
                      src={resolvedGroupAvatarSrc}
                      alt={target.name}
                      className="size-full object-cover"
                    />
                  ) : (
                    <span
                      className="grid size-full place-items-center"
                      style={{ background: "var(--avatar-indigo)", color: "var(--avatar-fg)" }}
                    >
                      <Users size={24} strokeWidth={1.75} />
                    </span>
                  )}
                </span>
                {groupTarget.groupMode === "coordinated" && (
                  <Badge tone="accent" className="gap-1">
                    <Crown size={11} aria-hidden="true" />
                    {t("groupCoordinatedBadge")}
                  </Badge>
                )}
              </div>
            )}
            <section className="shrink-0">
              {effectiveBot ? (
                <VncTakeoverView
                  api={api}
                  botId={effectiveBot.id}
                  botName={effectiveBot.name}
                  locale={locale}
                  enterprisePaused={enterprisePaused}
                  compact
                />
              ) : groupTarget ? (
                <GroupMembersSection
                  api={api}
                  channelId={groupTarget.id}
                  groupMode={groupTarget.groupMode}
                  coordinatorBotId={groupTarget.coordinatorBotId}
                  bots={bots}
                  locale={locale}
                  onSelectBot={onSelectBot}
                  onMembersChanged={() => onWorkspaceChanged?.()}
                />
              ) : null}
            </section>

            <section className={cn("flex flex-1 flex-col", runLogActive && "min-h-0")}>
              <SegmentedControl<InspectorTab>
                ariaLabel={target.name}
                size="sm"
                fullWidth
                className="shrink-0"
                value={tab}
                onChange={setTab}
                options={[
                  { value: "activity", label: t("inspectorActivityTab") },
                  { value: "library", label: t("inspectorLibraryTab") },
                ]}
              />
              {tab === "activity" ? (
                <InspectorActivity
                  api={api}
                  target={target}
                  bots={bots}
                  locale={locale}
                  focusRunId={focusRunId ?? null}
                  focusSeq={focusSeq}
                  logOpen={runLogOpen}
                  onLogOpenChange={setRunLogOpen}
                  routinesRefreshSeq={routinesRefreshSeq + externalRoutinesRefreshSeq}
                  onOpenRoutine={openRoutine}
                />
              ) : (
                <div className="pt-4 pb-5">
                  <LibraryView
                    api={api}
                    bots={bots}
                    locale={locale}
                    enterprisePaused={enterprisePaused}
                    refreshSeq={libraryRefreshSeq}
                    onPreviewDocument={onPreviewDocument}
                    botId={effectiveBot?.id}
                    groupId={effectiveBot ? undefined : target.id}
                    compact
                  />
                </div>
              )}
            </section>
          </div>
        )}
      </div>

      {identityHistoryBot && (
        <IdentityHistoryDialog
          api={api}
          bot={identityHistoryBot}
          locale={locale}
          open={Boolean(identityHistoryBot)}
          onOpenChange={(open) => {
            if (!open) setIdentityHistoryBot(null);
          }}
          onRestored={(updated) => {
            setBotOverride({ bot: updated, baseUpdatedAt: bot?.updatedAt });
            setIdentityHistoryBot(updated);
            onWorkspaceChanged?.();
          }}
        />
      )}
    </>
  );
}
