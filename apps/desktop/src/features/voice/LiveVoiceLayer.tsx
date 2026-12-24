import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Hand,
  Loader2,
  Mic,
  MicOff,
  Minimize2,
  Monitor,
  PhoneCall,
  PhoneOff,
  Square,
  Users,
  Volume2,
  VolumeX,
} from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import { Button, IconButton } from "../../components/ui";
import { tVoice } from "../../i18n/voice";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { BotSummary } from "../../lib/types";
import { useLiveVoice } from "./useLiveVoice";
import "./live-voice.css";

const PTT_SLIDE_CANCEL_PX = 48;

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

function VoiceBotAvatar({
  bot,
  size,
}: {
  bot: LiveVoiceBotLike | BotSummary;
  size: number;
}) {
  const icon = "icon" in bot ? bot.icon : null;
  const color = ("color" in bot ? bot.color : null) ?? ("avatarColor" in bot ? bot.avatarColor : null);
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

export function LiveVoiceLayer({
  api,
  bot,
  bots = [bot],
  channelId,
  locale,
  isEnterprise,
  userLabel,
  group = false,
}: {
  api: WorkspaceApi | null;
  bot: LiveVoiceBotLike | BotSummary;
  bots?: Array<LiveVoiceBotLike | BotSummary>;
  channelId: string;
  locale: Locale;
  isEnterprise: boolean;
  userLabel?: string;
  group?: boolean;
}) {
  const tv = (key: Parameters<typeof tVoice>[1]) => tVoice(locale, key);

  const [open, setOpen] = useState(false);
  const [minimized, setMinimized] = useState(false);
  const [memberIdsOverride, setMemberIdsOverride] = useState<string[] | null>(null);
  const effectiveBots = useMemo(() => {
    if (!group || !memberIdsOverride?.length) return bots;
    const filtered = bots.filter((member) => memberIdsOverride.includes(member.id));
    return filtered.length > 0 ? filtered : bots;
  }, [bots, group, memberIdsOverride]);
  const [selectedBotIds, setSelectedBotIds] = useState<string[]>(() =>
    effectiveBots.map((member) => member.id),
  );
  const [defaultSpeakerId, setDefaultSpeakerId] = useState(bot.id);

  const participantBotIds = useMemo(
    () => effectiveBots.filter((m) => selectedBotIds.includes(m.id)).map((m) => m.id),
    [effectiveBots, selectedBotIds],
  );
  const speakerId = participantBotIds.includes(defaultSpeakerId)
    ? defaultSpeakerId
    : (participantBotIds[0] ?? bot.id);

  const voice = useLiveVoice({
    api,
    botId: speakerId,
    channelId,
    participantBotIds: group ? participantBotIds : undefined,
    locale,
    isEnterprise,
  });

  const active = voice.state !== "idle";
  const activeSpeaker = effectiveBots.find((m) => m.id === voice.speakerBotId) ?? bot;
  const participants = effectiveBots.filter((m) => participantBotIds.includes(m.id));
  const captionsRef = useRef<HTMLDivElement>(null);
  const followCaptions = useRef(true);
  const previousScreenState = useRef(voice.screenControlState);
  const wasActiveRef = useRef(false);
  const pttPointerOriginY = useRef<number | null>(null);
  const pttSpaceHeld = useRef(false);

  // Reset cached group roster whenever the active channel or group mode changes
  useEffect(() => {
    setMemberIdsOverride(null);
  }, [channelId, group]);

  // Close DM dialog cleanly when the server terminates the call normally (ended / WS 1000)
  useEffect(() => {
    if (active) {
      wasActiveRef.current = true;
      return;
    }
    if (wasActiveRef.current) {
      wasActiveRef.current = false;
      if (!group && open && !voice.error) {
        setOpen(false);
        setMinimized(false);
      }
    }
  }, [active, group, open, voice.error]);

  useEffect(() => {
    const prev = previousScreenState.current;
    previousScreenState.current = voice.screenControlState;
    if (open && !minimized && prev !== "active" && voice.screenControlState === "active") {
      setMinimized(true);
    }
  }, [minimized, open, voice.screenControlState]);

  useEffect(() => {
    if (!group || voice.state !== "idle") return;
    const ids = effectiveBots.map((m) => m.id);
    setSelectedBotIds(ids);
    setDefaultSpeakerId(ids[0] ?? bot.id);
  }, [bot.id, effectiveBots, group, voice.state]);

  useEffect(() => {
    if (!open || minimized || !followCaptions.current) return;
    const el = captionsRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [open, minimized, voice.partialText, voice.transcript]);

  useEffect(() => {
    if (!open || minimized) return undefined;
    const isInteractiveInput = (target: EventTarget | null) =>
      target instanceof HTMLElement &&
      (target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.tagName === "SELECT" ||
        target.isContentEditable);

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        if (voice.pttActive) {
          pttSpaceHeld.current = false;
          voice.cancelPtt();
          return;
        }
        void voice.stop().finally(() => setOpen(false));
        return;
      }
      if (
        event.code === "Space" &&
        !event.repeat &&
        voice.pttSupported &&
        voice.inputMode === "hold" &&
        active &&
        !isInteractiveInput(event.target)
      ) {
        event.preventDefault();
        pttSpaceHeld.current = true;
        voice.startPtt();
      }
    };

    const onKeyUp = (event: KeyboardEvent) => {
      if (event.code === "Space" && pttSpaceHeld.current) {
        event.preventDefault();
        pttSpaceHeld.current = false;
        voice.endPtt();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [
    active,
    minimized,
    open,
    voice.cancelPtt,
    voice.endPtt,
    voice.inputMode,
    voice.pttActive,
    voice.pttSupported,
    voice.startPtt,
    voice.stop,
  ]);

  const start = () => {
    setOpen(true);
    setMinimized(false);
    if (group && api?.getGroupMemberBotIds) {
      void api
        .getGroupMemberBotIds(channelId)
        .then((ids) => {
          if (Array.isArray(ids) && ids.length > 0) setMemberIdsOverride(ids);
        })
        .catch(() => {});
    }
    if (!group) void voice.start();
  };

  const beginGroupCall = () => {
    if (participantBotIds.length === 0) return;
    setMinimized(false);
    void voice.start();
  };

  const toggleParticipant = (botId: string) => {
    setSelectedBotIds((current) =>
      current.includes(botId) ? current.filter((id) => id !== botId) : [...current, botId],
    );
    if (botId === defaultSpeakerId && selectedBotIds.includes(botId)) {
      const replacement = participantBotIds.find((id) => id !== botId);
      if (replacement) setDefaultSpeakerId(replacement);
    }
  };

  const close = () => {
    pttSpaceHeld.current = false;
    void voice.stop().finally(() => {
      setOpen(false);
      setMinimized(false);
    });
  };

  const elapsed = formatElapsed(voice.elapsedMs);
  const inHoldMode = voice.pttSupported && voice.inputMode === "hold";
  const youInitial = (userLabel?.trim() || tv("lvYou")).slice(0, 1).toUpperCase();

  const statusText = statusLabel(voice.state, voice.outputHeld, locale);

  const statusBadges = (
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

  if (!active && !open && !voice.available) {
    return null;
  }

  return (
    <div className="bs-lv-root" data-live-voice-state={voice.state}>
      {!active && !open ? (
        <IconButton
          size="sm"
          label={tv("lvStartCall")}
          data-testid="live-voice-launcher"
          className="bs-glass-capsule"
          onClick={start}
        >
          <PhoneCall size={15} strokeWidth={1.75} />
        </IconButton>
      ) : null}

      {open && minimized && active ? (
        <div className="bs-lv-minimized" role="status">
          <VoiceBotAvatar bot={activeSpeaker} size={28} />
          <span className="bs-lv-mini-copy">
            <strong>{activeSpeaker.name}</strong>
            <span>
              {statusText} · {elapsed}
            </span>
          </span>
          <IconButton
            size="sm"
            label={tv("lvExpandCall")}
            onClick={() => setMinimized(false)}
          >
            <ChevronDown size={15} className="rotate-180" />
          </IconButton>
          <IconButton
            size="sm"
            label={tv("lvEndCall")}
            className="text-[var(--status-danger-fg)]"
            onClick={close}
          >
            <PhoneOff size={15} />
          </IconButton>
        </div>
      ) : null}

      {open && !minimized ? (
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
                onClick={() => setMinimized(true)}
              >
                <Minimize2 size={15} />
              </IconButton>
              <div className="bs-lv-heading">
                <span className="bs-lv-eyebrow">{tv("lvEyebrow")}</span>
                <h2 id="bs-live-voice-title">
                  {group ? tv("lvGroupTitle") : bot.name}
                </h2>
                <p>
                  {group
                    ? tv("lvGroupSubtitle")
                    : bot.title || tv("lvDmSubtitle")}
                </p>
              </div>
              <span className="bs-lv-duration">{elapsed}</span>
              {voice.pttSupported && active ? (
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
              {group && voice.state === "idle" ? (
                <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-2 py-2">
                  <div className="flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--text-secondary)]">
                    <Users className="size-3.5" />
                    <span>{tv("lvParticipants")}</span>
                  </div>
                  <div className="grid gap-1.5">
                    {effectiveBots.map((member) => {
                      const selectedMember = selectedBotIds.includes(member.id);
                      return (
                        <label
                          key={member.id}
                          className="flex cursor-pointer items-center gap-3 rounded-[10px] border border-[var(--border-hairline)] px-3 py-2 text-[13px] hover:bg-[var(--bg-surface-subtle)]"
                        >
                          <input
                            type="checkbox"
                            checked={selectedMember}
                            onChange={() => toggleParticipant(member.id)}
                            className="size-4 accent-[var(--accent)]"
                          />
                          <VoiceBotAvatar bot={member} size={28} />
                          <span className="min-w-0 flex-1 truncate text-[var(--text-primary)]">
                            {member.name}
                          </span>
                          {selectedMember && member.id === speakerId ? (
                            <Check className="size-4 text-[var(--accent)]" />
                          ) : null}
                        </label>
                      );
                    })}
                  </div>
                  <label className="grid gap-1.5 text-[12.5px]">
                    <span className="text-[var(--text-secondary)]">
                      {tv("lvDefaultSpeaker")}
                    </span>
                    <select
                      className="bs-settings-select w-full"
                      disabled={participantBotIds.length === 0}
                      value={speakerId}
                      onChange={(e) => setDefaultSpeakerId(e.target.value)}
                    >
                      {participantBotIds.map((id) => (
                        <option key={id} value={id}>
                          {effectiveBots.find((m) => m.id === id)?.name ?? id}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
              ) : group ? (
                <div className="bs-lv-stage-column">
                  <div className="bs-lv-stage" role="group" aria-label={tv("lvParticipants")}>
                    <VoiceTile
                      muted={voice.microphoneMuted || (inHoldMode && !voice.pttActive)}
                      name={tv("lvYou")}
                      speaking={voice.userSpeaking || voice.pttActive}
                    >
                      <span className="bs-lv-tile-initials">{youInitial}</span>
                    </VoiceTile>
                    {participants.map((member) => (
                      <VoiceTile
                        key={member.id}
                        badge={member.id === speakerId ? tv("lvHostBadge") : undefined}
                        name={member.name}
                        speaking={voice.speakerBotId === member.id && !voice.outputHeld}
                      >
                        <VoiceBotAvatar bot={member} size={56} />
                      </VoiceTile>
                    ))}
                  </div>
                  <div className="bs-lv-state" role="status">
                    <span className="bs-lv-state-dot" data-state={voice.state} />
                    {statusText}
                  </div>
                  {statusBadges}
                </div>
              ) : (
                <div className="bs-lv-avatar-column">
                  <div
                    className="bs-lv-avatar-halo"
                    data-speaking={voice.state === "speaking" && !voice.outputHeld}
                  >
                    <div className="bs-lv-avatar">
                      <VoiceBotAvatar bot={activeSpeaker} size={80} />
                    </div>
                  </div>
                  <div className="bs-lv-state" role="status">
                    <span className="bs-lv-state-dot" data-state={voice.state} />
                    {statusText}
                  </div>
                  {statusBadges}
                </div>
              )}

              {!(group && voice.state === "idle") ? (
                <div
                  ref={captionsRef}
                  aria-label={tv("lvLiveCaptions")}
                  className="bs-lv-captions"
                  onScroll={(e) => {
                    const el = e.currentTarget;
                    followCaptions.current = el.scrollHeight - el.scrollTop - el.clientHeight < 28;
                  }}
                >
                  {voice.transcript.length === 0 && !voice.partialText && !voice.error ? (
                    <div className="bs-lv-empty">
                      {inHoldMode ? <Hand className="size-4" /> : <Mic className="size-4" />}
                      <span>
                        {inHoldMode ? tv("lvEmptyHold") : tv("lvEmptyOpen")}
                      </span>
                    </div>
                  ) : null}
                  {voice.transcript.map((entry) => {
                    const speaker =
                      entry.role === "assistant"
                        ? (effectiveBots.find((m) => m.id === entry.speakerBotId) ?? bot)
                        : null;
                    const label = speaker ? speaker.name : tv("lvYou");
                    return (
                      <article
                        key={entry.id}
                        className={`bs-lv-caption bs-lv-caption-${entry.role}${group ? " bs-lv-caption-row" : ""}`}
                      >
                        {group ? (
                          <span className="bs-lv-caption-chip">
                            {speaker ? (
                              <VoiceBotAvatar bot={speaker} size={20} />
                            ) : (
                              youInitial
                            )}
                          </span>
                        ) : null}
                        <div className="bs-lv-caption-body">
                          <span className="bs-lv-caption-label">{label}</span>
                          <p>{entry.text}</p>
                        </div>
                      </article>
                    );
                  })}
                  {voice.partialText ? (
                    <article
                      className={`bs-lv-caption bs-lv-caption-user bs-lv-caption-partial${group ? " bs-lv-caption-row" : ""}`}
                    >
                      {group ? <span className="bs-lv-caption-chip">{youInitial}</span> : null}
                      <div className="bs-lv-caption-body">
                        <span className="bs-lv-caption-label">
                          {tv("lvYouListening")}
                        </span>
                        <p>{voice.partialText}</p>
                      </div>
                    </article>
                  ) : null}
                  {voice.notice ? (
                    <p className="bs-lv-notice" role="status">
                      {voice.notice}
                    </p>
                  ) : null}
                  {voice.error ? (
                    <p className="bs-lv-error" role="alert">
                      {voice.error}
                    </p>
                  ) : null}
                </div>
              ) : null}
            </div>

            {group && voice.state === "idle" ? (
              <footer className="bs-lv-controls">
                <Button
                  variant="primary"
                  disabled={participantBotIds.length === 0}
                  leftIcon={<PhoneCall className="size-4" />}
                  onClick={beginGroupCall}
                >
                  {tv("lvStartGroupCall")}
                </Button>
                <Button variant="ghost" onClick={close}>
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
                      voice.screenControlState === "active" || voice.screenControlState === "degraded"
                    }
                    onClick={voice.toggleScreenControl}
                    className={`bs-lv-badge px-3 py-1.5 cursor-pointer bs-lv-badge-${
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

                {inHoldMode ? (
                  <div className="bs-lv-ptt-row">
                    <button
                      type="button"
                      aria-label={tv("lvHoldToSpeak")}
                      aria-pressed={voice.pttActive}
                      className="bs-lv-ptt-button"
                      data-pressing={voice.pttActive}
                      data-cancelling={voice.pttCancelling}
                      onLostPointerCapture={() => {
                        if (pttPointerOriginY.current !== null) {
                          pttPointerOriginY.current = null;
                          voice.cancelPtt();
                        }
                      }}
                      onPointerCancel={() => {
                        pttPointerOriginY.current = null;
                        voice.cancelPtt();
                      }}
                      onPointerDown={(event) => {
                        event.preventDefault();
                        pttPointerOriginY.current = event.clientY;
                        try {
                          event.currentTarget.setPointerCapture(event.pointerId);
                        } catch {
                          /* ignore */
                        }
                        voice.startPtt();
                      }}
                      onPointerMove={(event) => {
                        if (pttPointerOriginY.current === null || !voice.pttActive) return;
                        const deltaY = pttPointerOriginY.current - event.clientY;
                        voice.setPttCancelling(deltaY >= PTT_SLIDE_CANCEL_PX);
                      }}
                      onPointerUp={(event) => {
                        event.preventDefault();
                        const shouldCancel = voice.pttCancelling;
                        pttPointerOriginY.current = null;
                        if (shouldCancel) voice.cancelPtt();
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
                      {voice.microphoneMuted ? <MicOff className="size-5" /> : <Mic className="size-5" />}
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
                      onClick={close}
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
                <Button variant="ghost" onClick={close}>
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

function formatElapsed(ms: number): string {
  const s = Math.floor(ms / 1000);
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}
