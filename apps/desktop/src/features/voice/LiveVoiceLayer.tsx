import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import {
  PhoneCall,
  PhoneOff,
  Mic,
  MicOff,
  Volume2,
  VolumeX,
  Minimize2,
  ChevronDown,
  Monitor,
  Hand,
  Square,
  Users,
  Check,
  Loader2,
  AlertTriangle,
} from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import { Button, IconButton, Select } from "../../components/ui";
import { tVoice } from "../../i18n/voice";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";
import { useLiveVoice, type LiveVoiceTranscriptEntry } from "./useLiveVoice";
import "./live-voice.css";

const SLIDE_UP_CANCEL_THRESHOLD_PX = 48;

export interface LiveVoiceBotLike {
  id: string;
  name: string;
  title?: string | null;
  icon?: string | null;
  color?: string | null;
  avatarColor?: string | null;
  avatarUrl?: string | null;
  avatarEmoji?: string | null;
}

type VoiceParticipant = LiveVoiceBotLike | BotSummary;

function isTextInputElement(node: EventTarget | null): boolean {
  if (!(node instanceof HTMLElement)) return false;
  if (node.isContentEditable) return true;
  const tag = node.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

function VoiceBotAvatar({ bot, size }: { bot: VoiceParticipant; size: number }) {
  const icon = "icon" in bot ? bot.icon : null;
  const color =
    ("color" in bot ? bot.color : null) ?? ("avatarColor" in bot ? bot.avatarColor : null);
  return (
    <span
      className="inline-flex shrink-0 overflow-hidden rounded-full"
      style={{ width: size, height: size }}
    >
      <BotAvatar
        icon={icon}
        color={color}
        avatarUrl={bot.avatarUrl}
        fallbackName={bot.name}
        size={size}
      />
    </span>
  );
}

function CaptionStream({
  entries,
  partialText,
  notice,
  error,
  group,
  inHoldMode,
  bots,
  fallbackBot,
  youInitial,
  locale,
  captionsRef,
  onFollowChange,
}: {
  entries: LiveVoiceTranscriptEntry[];
  partialText: string;
  notice: string | null;
  error: string | null;
  group: boolean;
  inHoldMode: boolean;
  bots: VoiceParticipant[];
  fallbackBot: VoiceParticipant;
  youInitial: string;
  locale: Locale;
  captionsRef: React.RefObject<HTMLDivElement | null>;
  onFollowChange: (follow: boolean) => void;
}) {
  const tv = (key: Parameters<typeof tVoice>[1]) => tVoice(locale, key);
  const showEmptyPrompt = entries.length === 0 && partialText.length === 0 && !error;
  const rowModifier = group ? " bs-lv-caption-row" : "";

  return (
    <div
      ref={captionsRef}
      aria-label={tv("lvLiveCaptions")}
      className="bs-lv-captions"
      onScroll={(ev) => {
        const container = ev.currentTarget;
        const distanceFromBottom =
          container.scrollHeight - container.scrollTop - container.clientHeight;
        onFollowChange(distanceFromBottom < 28);
      }}
    >
      {showEmptyPrompt && (
        <div className="bs-lv-empty">
          {inHoldMode ? <Hand className="size-4" /> : <Mic className="size-4" />}
          <span>{inHoldMode ? tv("lvEmptyHold") : tv("lvEmptyOpen")}</span>
        </div>
      )}

      {entries.map((item) => {
        const speakerBot =
          item.role === "assistant"
            ? (bots.find((candidate) => candidate.id === item.speakerBotId) ?? fallbackBot)
            : null;
        const authorName = speakerBot ? speakerBot.name : tv("lvYou");
        return (
          <article
            key={item.id}
            className={`bs-lv-caption bs-lv-caption-${item.role}${rowModifier}`}
          >
            {group && (
              <span className="bs-lv-caption-chip">
                {speakerBot ? <VoiceBotAvatar bot={speakerBot} size={20} /> : youInitial}
              </span>
            )}
            <div className="bs-lv-caption-body">
              <span className="bs-lv-caption-label">{authorName}</span>
              <div className="bs-lv-caption-bubble">
                <p>{item.text}</p>
              </div>
            </div>
          </article>
        );
      })}

      {partialText.length > 0 && (
        <article className={`bs-lv-caption bs-lv-caption-user bs-lv-caption-partial${rowModifier}`}>
          {group && <span className="bs-lv-caption-chip">{youInitial}</span>}
          <div className="bs-lv-caption-body">
            <span className="bs-lv-caption-label">{tv("lvYouListening")}</span>
            <div className="bs-lv-caption-bubble">
              <p>{partialText}</p>
            </div>
          </div>
        </article>
      )}

      {notice && (
        <p className="bs-lv-notice" role="status">
          {notice}
        </p>
      )}
      {error && (
        <p className="bs-lv-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export function LiveVoiceLayer({
  api,
  bot,
  bots = [bot],
  channelId,
  locale,
  isEnterprise,
  userLabel,
  group = false,
  refreshSeq,
}: {
  api: WorkspaceApi | null;
  bot: VoiceParticipant;
  bots?: VoiceParticipant[];
  channelId: string;
  locale: Locale;
  isEnterprise: boolean;
  userLabel?: string;
  group?: boolean;
  refreshSeq?: number;
}) {
  const tv = (key: Parameters<typeof tVoice>[1]) => tVoice(locale, key);

  const [isDialogOpen, setIsDialogOpen] = useState(false);
  const [isMinimized, setIsMinimized] = useState(false);
  const [rosterOverride, setRosterOverride] = useState<string[] | null>(null);

  const roster = useMemo(() => {
    if (!group || !rosterOverride?.length) return bots;
    const matched = bots.filter((item) => rosterOverride.includes(item.id));
    return matched.length > 0 ? matched : bots;
  }, [bots, group, rosterOverride]);

  const [checkedIds, setCheckedIds] = useState<string[]>(() => roster.map((item) => item.id));
  const [hostBotId, setHostBotId] = useState(bot.id);

  const selectedParticipantIds = useMemo(
    () => roster.filter((item) => checkedIds.includes(item.id)).map((item) => item.id),
    [roster, checkedIds],
  );
  const resolvedHostId = selectedParticipantIds.includes(hostBotId)
    ? hostBotId
    : (selectedParticipantIds[0] ?? bot.id);

  const voice = useLiveVoice({
    api,
    botId: resolvedHostId,
    channelId,
    participantBotIds: group ? selectedParticipantIds : undefined,
    locale,
    isEnterprise,
    refreshSeq,
  });

  const callActive = voice.state !== "idle";
  const currentSpeaker = roster.find((item) => item.id === voice.speakerBotId) ?? bot;
  const activeParticipants = roster.filter((item) => selectedParticipantIds.includes(item.id));
  const captionsContainerRef = useRef<HTMLDivElement>(null);
  const autoScrollRef = useRef(true);
  const lastScreenControlRef = useRef(voice.screenControlState);
  const callWasRunningRef = useRef(false);
  const pressOriginYRef = useRef<number | null>(null);
  const spaceKeyDownRef = useRef(false);

  // Clear cached group member list when switching channels or call type.
  useEffect(() => {
    setRosterOverride(null);
  }, [channelId, group]);

  // Auto-close DM call sheet after a normal server-initiated hangup.
  useEffect(() => {
    if (callActive) {
      callWasRunningRef.current = true;
      return;
    }
    if (!callWasRunningRef.current) return;
    callWasRunningRef.current = false;
    if (!group && isDialogOpen && !voice.error) {
      setIsDialogOpen(false);
      setIsMinimized(false);
    }
  }, [callActive, group, isDialogOpen, voice.error]);

  // Collapse the overlay automatically when remote screen control becomes active.
  useEffect(() => {
    const prior = lastScreenControlRef.current;
    lastScreenControlRef.current = voice.screenControlState;
    const enteredActive = prior !== "active" && voice.screenControlState === "active";
    if (enteredActive && isDialogOpen && !isMinimized) {
      setIsMinimized(true);
    }
  }, [isDialogOpen, isMinimized, voice.screenControlState]);

  // Sync group selection defaults whenever the group roster updates while idle.
  useEffect(() => {
    if (!group || callActive) return;
    const ids = roster.map((item) => item.id);
    setCheckedIds(ids);
    setHostBotId(ids[0] ?? bot.id);
  }, [bot.id, callActive, group, roster]);

  // Keep caption scroll pinned to bottom while auto-follow is engaged.
  useEffect(() => {
    if (!isDialogOpen || isMinimized || !autoScrollRef.current) return;
    const node = captionsContainerRef.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [isDialogOpen, isMinimized, voice.partialText, voice.transcript]);

  // Keyboard shortcuts while the dialog is expanded (Escape to cancel/close, Space for PTT).
  useEffect(() => {
    if (!isDialogOpen || isMinimized) return undefined;

    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        if (voice.pttActive) {
          spaceKeyDownRef.current = false;
          voice.cancelPtt();
        } else {
          void voice.stop().finally(() => setIsDialogOpen(false));
        }
        return;
      }

      const canStartSpacePtt =
        ev.code === "Space" &&
        !ev.repeat &&
        callActive &&
        voice.pttSupported &&
        voice.inputMode === "hold" &&
        !isTextInputElement(ev.target);

      if (canStartSpacePtt) {
        ev.preventDefault();
        spaceKeyDownRef.current = true;
        voice.startPtt();
      }
    };

    const handleKeyUp = (ev: KeyboardEvent) => {
      if (ev.code !== "Space" || !spaceKeyDownRef.current) return;
      ev.preventDefault();
      spaceKeyDownRef.current = false;
      voice.endPtt();
    };

    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("keyup", handleKeyUp);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("keyup", handleKeyUp);
    };
  }, [
    callActive,
    isDialogOpen,
    isMinimized,
    voice.cancelPtt,
    voice.endPtt,
    voice.inputMode,
    voice.pttActive,
    voice.pttSupported,
    voice.startPtt,
    voice.stop,
  ]);

  const openLauncher = () => {
    setIsDialogOpen(true);
    setIsMinimized(false);
    if (group && api?.getGroupMemberBotIds) {
      void api
        .getGroupMemberBotIds(channelId)
        .then((memberIds) => {
          if (Array.isArray(memberIds) && memberIds.length > 0) {
            setRosterOverride(memberIds);
          }
        })
        .catch(() => undefined);
    }
    if (!group) {
      void voice.start();
    }
  };

  const launchGroupSession = () => {
    if (selectedParticipantIds.length === 0) return;
    setIsMinimized(false);
    void voice.start();
  };

  const toggleGroupMember = (id: string) => {
    setCheckedIds((prev) =>
      prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id],
    );
    if (id === hostBotId && checkedIds.includes(id)) {
      const nextHost = selectedParticipantIds.find((candidate) => candidate !== id);
      if (nextHost) setHostBotId(nextHost);
    }
  };

  const hangupAndClose = () => {
    spaceKeyDownRef.current = false;
    void voice.stop().finally(() => {
      setIsDialogOpen(false);
      setIsMinimized(false);
    });
  };

  const durationText = formatElapsed(voice.elapsedMs);
  const holdModeActive = voice.pttSupported && voice.inputMode === "hold";
  const userInitial = (userLabel?.trim() || tv("lvYou")).slice(0, 1).toUpperCase();
  const stateCaption = statusLabel(voice.state, voice.outputHeld, locale);
  const inGroupLobby = group && !callActive;

  const diagnosticBadges = (
    <div className="bs-lv-badges">
      {voice.backgroundTasks.slice(-3).map((task) => (
        <span
          key={task.taskId}
          role="status"
          title={task.summary}
          className={`bs-lv-badge bs-lv-badge-${task.status === "failed" ? "warn" : "muted"}`}
        >
          {task.status === "running" ? (
            <Loader2 className="size-3 animate-spin" />
          ) : task.status === "completed" ? (
            <Check className="size-3" />
          ) : (
            <AlertTriangle className="size-3" />
          )}
          {task.status === "running"
            ? tv("lvTaskRunning")
            : task.status === "completed"
              ? tv("lvTaskCompleted")
              : tv("lvTaskFailed")}
        </span>
      ))}
      {voice.outputHeld ? (
        <span className="bs-lv-badge bs-lv-badge-muted">{tv("lvOutputHeld")}</span>
      ) : null}
      {voice.modelStatus?.status === "loading" ? (
        <span className="bs-lv-badge bs-lv-badge-accent" role="status">
          <Loader2 className="size-3 animate-spin" />
          {voice.modelStatus.stage === "stt" ? tv("lvWarmingStt") : tv("lvWarmingTts")}
        </span>
      ) : null}
      {voice.modelStatus?.status === "failed" ? (
        <span className="bs-lv-badge bs-lv-badge-warn" role="alert">
          <AlertTriangle className="size-3" />
          {voice.modelStatus.message || tv("lvModelFailed")}
        </span>
      ) : null}
      {voice.vadFallbackReason ? (
        <span className="bs-lv-badge bs-lv-badge-warn" title={voice.vadFallbackReason}>
          <AlertTriangle className="size-3" />
          {tv("lvEnergyFallback")}
        </span>
      ) : null}
    </div>
  );

  if (!callActive && !isDialogOpen && !voice.available) {
    return null;
  }

  return (
    <div className="bs-lv-root" data-live-voice-state={voice.state}>
      {!callActive && !isDialogOpen ? (
        <button
          type="button"
          aria-label={group ? tv("lvGroupTitle") : tv("lvStartCall")}
          title={group ? tv("lvGroupTitle") : tv("lvStartCall")}
          data-testid="live-voice-launcher"
          className="bs-chat-voice-pill bs-glass-capsule bs-touch-target"
          onClick={openLauncher}
        >
          <PhoneCall size={16} strokeWidth={1.75} />
        </button>
      ) : null}

      {isDialogOpen && isMinimized && callActive ? (
        <div className="bs-lv-minimized" role="status">
          <VoiceBotAvatar bot={currentSpeaker} size={28} />
          <span className="bs-lv-mini-copy">
            <strong>{currentSpeaker.name}</strong>
            <span>
              {stateCaption} · {durationText}
            </span>
          </span>
          <IconButton
            size="sm"
            label={tv("lvExpandCall")}
            onClick={() => setIsMinimized(false)}
          >
            <ChevronDown size={15} className="rotate-180" />
          </IconButton>
          <IconButton
            size="sm"
            label={tv("lvEndCall")}
            className="text-[var(--status-danger-fg)]"
            onClick={hangupAndClose}
          >
            <PhoneOff size={15} />
          </IconButton>
        </div>
      ) : null}

      {isDialogOpen && !isMinimized ? (
        <div
          aria-labelledby="bs-live-voice-title"
          aria-modal="true"
          className="bs-lv-overlay"
          role="dialog"
        >
          <div className={`bs-lv-dialog${group ? " bs-lv-dialog-group" : ""}`}>
            <header className="bs-lv-header">
              <IconButton
                size="sm"
                label={tv("lvMinimize")}
                className="bs-lv-minimize"
                onClick={() => setIsMinimized(true)}
              >
                <Minimize2 size={15} />
              </IconButton>
              <div className="bs-lv-heading">
                <span className="bs-lv-eyebrow">{tv("lvEyebrow")}</span>
                <h2 id="bs-live-voice-title">{group ? tv("lvGroupTitle") : bot.name}</h2>
                <p>{group ? tv("lvGroupSubtitle") : bot.title || tv("lvDmSubtitle")}</p>
              </div>
              <span className="bs-lv-duration">{durationText}</span>
              {voice.pttSupported && callActive ? (
                <div
                  className="bs-lv-mode-toggle"
                  role="group"
                  aria-label={tv("lvInputModeLabel")}
                >
                  <button
                    type="button"
                    aria-pressed={voice.inputMode === "open"}
                    data-active={voice.inputMode === "open"}
                    className="bs-lv-mode-option"
                    onClick={() => voice.switchInputMode("open")}
                  >
                    {tv("lvModeOpen")}
                  </button>
                  <button
                    type="button"
                    aria-pressed={voice.inputMode === "hold"}
                    data-active={voice.inputMode === "hold"}
                    className="bs-lv-mode-option"
                    onClick={() => voice.switchInputMode("hold")}
                  >
                    {tv("lvModeHold")}
                  </button>
                </div>
              ) : null}
            </header>

            <div className="bs-lv-main">
              {inGroupLobby ? (
                <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-2 py-2">
                  <div className="flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--text-secondary)]">
                    <Users className="size-3.5" />
                    <span>{tv("lvParticipants")}</span>
                  </div>
                  <div className="grid gap-1.5">
                    {roster.map((member) => {
                      const isIncluded = checkedIds.includes(member.id);
                      return (
                        <label
                          key={member.id}
                          className="flex cursor-pointer items-center gap-3 rounded-[10px] border border-[var(--border-hairline)] px-3 py-2 text-[13px] hover:bg-[var(--bg-surface-subtle)]"
                        >
                          <input
                            type="checkbox"
                            checked={isIncluded}
                            onChange={() => toggleGroupMember(member.id)}
                            className="size-4 accent-[var(--accent)]"
                          />
                          <VoiceBotAvatar bot={member} size={28} />
                          <span className="min-w-0 flex-1 truncate text-[var(--text-primary)]">
                            {member.name}
                          </span>
                          {isIncluded && member.id === resolvedHostId ? (
                            <Check className="size-4 text-[var(--accent)]" />
                          ) : null}
                        </label>
                      );
                    })}
                  </div>
                  <div className="grid gap-1.5 text-[12.5px]">
                    <span className="text-[var(--text-secondary)]">{tv("lvDefaultSpeaker")}</span>
                    <Select
                      aria-label={tv("lvDefaultSpeaker")}
                      className="w-full"
                      disabled={selectedParticipantIds.length === 0}
                      value={resolvedHostId}
                      options={selectedParticipantIds.map((id) => ({
                        value: id,
                        label: roster.find((m) => m.id === id)?.name ?? id,
                      }))}
                      onValueChange={setHostBotId}
                    />
                  </div>
                </div>
              ) : group ? (
                <div className="bs-lv-stage-column">
                  <div className="bs-lv-stage" role="group" aria-label={tv("lvParticipants")}>
                    <VoiceTile
                      muted={voice.microphoneMuted || (holdModeActive && !voice.pttActive)}
                      name={tv("lvYou")}
                      speaking={voice.userSpeaking || voice.pttActive}
                    >
                      <span className="bs-lv-tile-initials">{userInitial}</span>
                    </VoiceTile>
                    {activeParticipants.map((member) => (
                      <VoiceTile
                        key={member.id}
                        badge={member.id === resolvedHostId ? tv("lvHostBadge") : undefined}
                        name={member.name}
                        speaking={voice.speakerBotId === member.id && !voice.outputHeld}
                      >
                        <VoiceBotAvatar bot={member} size={56} />
                      </VoiceTile>
                    ))}
                  </div>
                  <div className="bs-lv-state" role="status">
                    <span className="bs-lv-state-dot" data-state={voice.state} />
                    {stateCaption}
                  </div>
                  {diagnosticBadges}
                </div>
              ) : (
                <div className="bs-lv-avatar-column">
                  <div
                    className="bs-lv-avatar-halo"
                    data-speaking={voice.state === "speaking" && !voice.outputHeld}
                  >
                    <div className="bs-lv-avatar">
                      <VoiceBotAvatar bot={currentSpeaker} size={80} />
                    </div>
                  </div>
                  <div className="bs-lv-state" role="status">
                    <span className="bs-lv-state-dot" data-state={voice.state} />
                    {stateCaption}
                  </div>
                  {diagnosticBadges}
                </div>
              )}

              {!inGroupLobby ? (
                <CaptionStream
                  entries={voice.transcript}
                  partialText={voice.partialText}
                  notice={voice.notice}
                  error={voice.error}
                  group={group}
                  inHoldMode={holdModeActive}
                  bots={roster}
                  fallbackBot={bot}
                  youInitial={userInitial}
                  locale={locale}
                  captionsRef={captionsContainerRef}
                  onFollowChange={(follow) => {
                    autoScrollRef.current = follow;
                  }}
                />
              ) : null}
            </div>

            {inGroupLobby ? (
              <footer className="bs-lv-controls">
                <Button
                  variant="primary"
                  disabled={selectedParticipantIds.length === 0}
                  leftIcon={<PhoneCall className="size-4" />}
                  onClick={launchGroupSession}
                >
                  {tv("lvStartGroupCall")}
                </Button>
                <Button variant="ghost" onClick={hangupAndClose}>
                  {tv("lvCancel")}
                </Button>
              </footer>
            ) : (
              <footer className="bs-lv-footer">
                {voice.screenControlAvailable ? (
                  <button
                    type="button"
                    role="switch"
                    aria-checked={
                      voice.screenControlState === "active" ||
                      voice.screenControlState === "degraded"
                    }
                    onClick={voice.toggleScreenControl}
                    className={`bs-lv-badge cursor-pointer px-3 py-1.5 bs-lv-badge-${
                      voice.screenControlState === "active"
                        ? "accent"
                        : voice.screenControlState === "off"
                          ? "muted"
                          : "warn"
                    }`}
                  >
                    <Monitor className="size-3.5" />
                    {tv("lvScreenControl")} ·{" "}
                    {voice.screenControlState === "active"
                      ? tv("lvScreenActive")
                      : voice.screenControlState === "degraded"
                        ? tv("lvScreenDegraded")
                        : voice.screenControlState === "stopped"
                          ? tv("lvScreenStopped")
                          : tv("lvScreenOff")}
                  </button>
                ) : null}

                {holdModeActive ? (
                  <div className="bs-lv-ptt-row">
                    <button
                      type="button"
                      aria-label={tv("lvHoldToSpeak")}
                      aria-pressed={voice.pttActive}
                      className="bs-lv-ptt-button"
                      data-pressing={voice.pttActive}
                      data-cancelling={voice.pttCancelling}
                      onLostPointerCapture={() => {
                        if (pressOriginYRef.current === null) return;
                        pressOriginYRef.current = null;
                        voice.cancelPtt();
                      }}
                      onPointerCancel={() => {
                        pressOriginYRef.current = null;
                        voice.cancelPtt();
                      }}
                      onPointerDown={(ev) => {
                        ev.preventDefault();
                        pressOriginYRef.current = ev.clientY;
                        try {
                          ev.currentTarget.setPointerCapture(ev.pointerId);
                        } catch {
                          // Pointer capture is optional in some environments.
                        }
                        voice.startPtt();
                      }}
                      onPointerMove={(ev) => {
                        if (pressOriginYRef.current === null || !voice.pttActive) return;
                        const upwardTravel = pressOriginYRef.current - ev.clientY;
                        voice.setPttCancelling(upwardTravel >= SLIDE_UP_CANCEL_THRESHOLD_PX);
                      }}
                      onPointerUp={(ev) => {
                        ev.preventDefault();
                        const cancelGesture = voice.pttCancelling;
                        pressOriginYRef.current = null;
                        if (cancelGesture) voice.cancelPtt();
                        else voice.endPtt();
                      }}
                    >
                      <Mic className="size-4" />
                      <span>
                        {voice.pttActive
                          ? voice.pttCancelling
                            ? tv("lvReleaseToCancel")
                            : tv("lvReleaseToSend")
                          : tv("lvHoldToSpeak")}
                      </span>
                    </button>
                    <span className="bs-lv-ptt-hint">
                      {voice.pttActive ? tv("lvPttHintActive") : tv("lvPttHintIdle")}
                    </span>
                  </div>
                ) : null}

                <div className="bs-lv-controls">
                  <div className="bs-lv-control-group">
                    <button
                      type="button"
                      aria-label={voice.microphoneMuted ? tv("lvUnmuteMic") : tv("lvMuteMic")}
                      aria-pressed={voice.microphoneMuted}
                      className="bs-lv-control"
                      onClick={() => voice.setMicrophoneMuted(!voice.microphoneMuted)}
                    >
                      {voice.microphoneMuted ? (
                        <MicOff className="size-5" />
                      ) : (
                        <Mic className="size-5" />
                      )}
                    </button>
                    <span>{voice.microphoneMuted ? tv("lvUnmuteMic") : tv("lvMuteMic")}</span>
                  </div>

                  {voice.state === "speaking" ? (
                    <div className="bs-lv-control-group">
                      <button
                        type="button"
                        aria-label={tv("lvStopPlayback")}
                        className="bs-lv-control"
                        onClick={voice.stopPlaybackNow}
                      >
                        <Square className="size-4" />
                      </button>
                      <span>{tv("lvStopShort")}</span>
                    </div>
                  ) : null}

                  <div className="bs-lv-control-group">
                    <button
                      type="button"
                      aria-label={tv("lvHangup")}
                      className="bs-lv-control bs-lv-control-hangup"
                      onClick={hangupAndClose}
                    >
                      <PhoneOff className="size-5" />
                    </button>
                    <span>{tv("lvHangupShort")}</span>
                  </div>

                  <div className="bs-lv-control-group">
                    <button
                      type="button"
                      aria-label={
                        voice.speakerMuted ? tv("lvUnmuteSpeaker") : tv("lvMuteSpeaker")
                      }
                      aria-pressed={voice.speakerMuted}
                      className="bs-lv-control"
                      onClick={() => voice.setSpeakerMuted(!voice.speakerMuted)}
                    >
                      {voice.speakerMuted ? (
                        <VolumeX className="size-5" />
                      ) : (
                        <Volume2 className="size-5" />
                      )}
                    </button>
                    <span>{voice.speakerMuted ? tv("lvSpeakerMuted") : tv("lvSpeaker")}</span>
                  </div>
                </div>
              </footer>
            )}

            {voice.state === "error" ? (
              <div className="bs-lv-error-actions">
                <Button variant="secondary" onClick={() => void voice.restart()}>
                  {tv("lvRetry")}
                </Button>
                <Button variant="ghost" onClick={hangupAndClose}>
                  {tv("lvClose")}
                </Button>
              </div>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}

function VoiceTile({
  name,
  speaking,
  badge,
  muted = false,
  children,
}: {
  name: string;
  speaking: boolean;
  badge?: string;
  muted?: boolean;
  children: ReactNode;
}) {
  return (
    <div className="bs-lv-tile" data-speaking={speaking}>
      <div className="bs-lv-tile-avatar">
        <div className="bs-lv-tile-face">{children}</div>
        {muted ? (
          <span className="bs-lv-tile-muted">
            <MicOff className="size-3" />
          </span>
        ) : null}
      </div>
      <span className="bs-lv-tile-name" title={name}>
        {name}
      </span>
      {badge ? <span className="bs-lv-tile-badge">{badge}</span> : null}
    </div>
  );
}

function statusLabel(state: string, outputHeld: boolean, locale: Locale): string {
  if (outputHeld && state === "speaking") return tVoice(locale, "lvStatusPaused");
  switch (state) {
    case "connecting":
      return tVoice(locale, "lvStatusConnecting");
    case "listening":
    case "interrupted":
      return tVoice(locale, "lvStatusListening");
    case "processing":
      return tVoice(locale, "lvStatusProcessing");
    case "speaking":
      return tVoice(locale, "lvStatusSpeaking");
    case "error":
      return tVoice(locale, "lvStatusError");
    default:
      return tVoice(locale, "lvStatusReady");
  }
}

function formatElapsed(elapsedMs: number): string {
  const totalSeconds = Math.floor(elapsedMs / 1000);
  const mins = Math.floor(totalSeconds / 60);
  const secs = totalSeconds % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}
