import { useCallback, useEffect, useRef, useState } from "react";
import { tVoice, tVoiceVars } from "../../i18n/voice";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  LiveVoiceAudio,
  assessMicrophoneCapability,
  formatVoiceMicrophoneError,
  type MicrophoneCapabilityAssessment,
} from "../../lib/live-voice-audio";
import {
  LiveVoiceTransport,
  PttController,
  parseReadyNegotiation,
  readVoiceInputModePreference,
  subscribeVoiceInputModePreference,
  writeVoiceInputModePreference,
} from "../../lib/live-voice-transport";
import type { Locale } from "../../lib/theme";
import type {
  VoiceBackgroundTask,
  VoiceClientPlatform,
  VoiceInputMode,
  VoiceScreenControlState,
  VoiceServerMessage,
  VoiceVadMode,
} from "../../lib/types";

export type LiveVoiceUiState =
  | "idle"
  | "connecting"
  | "listening"
  | "processing"
  | "speaking"
  | "interrupted"
  | "error";

export interface LiveVoiceTranscriptEntry {
  role: "user" | "assistant";
  id: string;
  text: string;
  speakerBotId?: string;
  turnId?: string;
}

export interface LiveVoiceModelStatus {
  status: "loading" | "ready" | "failed";
  stage: "stt" | "tts";
  modelId?: string;
  message?: string;
}

const SOFT_ERROR_CODES: ReadonlySet<string> = new Set([
  "voice_stop_required",
  "voice_turn_busy",
  "voice_turn_limit",
  "voice_stt_failed",
  "voice_tts_failed",
  "voice_format_unsupported",
  "screen_off",
  "screen_space_unsupported",
  "permission_missing",
  "user_stopped",
  "user_took_over",
]);

const HOLD_RESET_ERROR_CODES: ReadonlySet<string> = new Set([
  "voice_stop_required",
  "voice_turn_busy",
  "voice_turn_limit",
]);

export function classifyVoiceServerError(err: {
  code: string;
  retryable: boolean;
}): { recoverable: boolean; resetPtt: boolean } {
  return {
    recoverable: Boolean(err.retryable) || SOFT_ERROR_CODES.has(err.code),
    resetPtt: HOLD_RESET_ERROR_CODES.has(err.code),
  };
}

export function isStaleVoiceGeneration(
  generation: number,
  stoppedGeneration: number,
): boolean {
  return generation <= stoppedGeneration;
}

function resolveClientPlatform(): VoiceClientPlatform {
  if (typeof navigator === "undefined") return "macos";
  const agent = navigator.userAgent.toLowerCase();
  if (agent.includes("win")) return "windows";
  if (agent.includes("linux")) return "linux";
  return "macos";
}

export function upsertUserCaption(
  existing: LiveVoiceTranscriptEntry[],
  turnId: string,
  text: string,
): LiveVoiceTranscriptEntry[] {
  const userId = `${turnId}:user`;
  const nextEntry: LiveVoiceTranscriptEntry = { id: userId, role: "user", text, turnId };
  const existingIdx = existing.findIndex((row) => row.id === userId);
  if (existingIdx !== -1) {
    const updated = existing.slice();
    updated[existingIdx] = nextEntry;
    return updated;
  }
  // Keep user captions chronologically ahead of any assistant reply for the same turn.
  const firstAssistantForTurn = existing.findIndex(
    (row) => row.role === "assistant" && row.turnId === turnId,
  );
  if (firstAssistantForTurn !== -1) {
    const updated = existing.slice();
    updated.splice(firstAssistantForTurn, 0, nextEntry);
    return updated;
  }
  return [...existing, nextEntry];
}

export function upsertAssistantCaption(
  existing: LiveVoiceTranscriptEntry[],
  nextEntry: LiveVoiceTranscriptEntry,
  replacesId?: string,
): LiveVoiceTranscriptEntry[] {
  if (!replacesId) return [...existing, nextEntry];
  const targetIdx = existing.findIndex((row) => row.id === replacesId);
  if (targetIdx === -1) return [...existing, nextEntry];
  const updated = existing.slice();
  updated[targetIdx] = nextEntry;
  return updated;
}

export function useLiveVoice({
  api,
  botId,
  channelId,
  participantBotIds,
  locale,
  isEnterprise,
  refreshSeq,
}: {
  api: WorkspaceApi | null;
  botId: string;
  channelId: string;
  participantBotIds?: readonly string[];
  locale: Locale;
  isEnterprise: boolean;
  refreshSeq?: number;
}) {
  const [phase, setPhase] = useState<LiveVoiceUiState>("idle");
  const [available, setAvailable] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [noticeMsg, setNoticeMsg] = useState<string | null>(null);
  const [captions, setCaptions] = useState<LiveVoiceTranscriptEntry[]>([]);
  const [draftCaption, setDraftCaption] = useState("");
  const [sessionStartMs, setSessionStartMs] = useState<number | null>(null);
  const [clockMs, setClockMs] = useState(() => Date.now());

  const [micMuted, setMicMuted] = useState(false);
  const [spkMuted, setSpkMuted] = useState(false);
  const [activeBotId, setActiveBotId] = useState<string | undefined>(undefined);
  const [userTalking, setUserTalking] = useState(false);

  const [captureMode, setCaptureMode] = useState<VoiceInputMode>(() =>
    readVoiceInputModePreference(),
  );
  const [pttReady, setPttReady] = useState(false);
  const [pttHolding, setPttHolding] = useState(false);
  const [pttSlideCancel, setPttSlideCancel] = useState(false);
  const [playbackPaused, setPlaybackPaused] = useState(false);

  const [screenControlEnabled, setScreenControlEnabled] = useState(false);
  const [screenState, setScreenState] = useState<VoiceScreenControlState["state"]>("off");
  const [bgTasks, setBgTasks] = useState<VoiceBackgroundTask[]>([]);
  const [activeVad, setActiveVad] = useState<VoiceVadMode | null>(null);
  const [vadNoticeReason, setVadNoticeReason] = useState<string | null>(null);
  const [localModelState, setLocalModelState] = useState<LiveVoiceModelStatus | null>(null);
  const [micCaps] = useState<MicrophoneCapabilityAssessment>(() => assessMicrophoneCapability());

  const transportRef = useRef<LiveVoiceTransport | null>(null);
  const audioEngineRef = useRef<LiveVoiceAudio | null>(null);
  const activeSessionRef = useRef<string | null>(null);
  const phaseRef = useRef<LiveVoiceUiState>("idle");
  const micMutedRef = useRef(false);
  const haltedGenRef = useRef(-1);
  const holdCtrlRef = useRef(new PttController());
  const draftCaptionRef = useRef("");
  const draftTurnIdRef = useRef<string | null>(null);

  const updateDraftCaption = useCallback((text: string, turnId: string | null) => {
    draftCaptionRef.current = text;
    draftTurnIdRef.current = turnId;
    setDraftCaption(text);
  }, []);

  const setVoicePhase = useCallback((nextPhase: LiveVoiceUiState) => {
    phaseRef.current = nextPhase;
    setPhase(nextPhase);
  }, []);

  const checkAvailability = useCallback(async () => {
    if (!api?.getVoiceSettings) {
      setAvailable(false);
      return null;
    }
    try {
      const cfg = await api.getVoiceSettings();
      setAvailable(Boolean(cfg.enabled));
      return cfg;
    } catch {
      setAvailable(false);
      return null;
    }
  }, [api]);

  useEffect(() => {
    void checkAvailability();
  }, [checkAvailability, refreshSeq]);

  useEffect(() => {
    if (typeof window === "undefined") return undefined;
    const handleVoiceSettingsUpdated = () => {
      void checkAvailability();
    };
    window.addEventListener("botseat:voice-settings-updated", handleVoiceSettingsUpdated);
    return () => {
      window.removeEventListener("botseat:voice-settings-updated", handleVoiceSettingsUpdated);
    };
  }, [checkAvailability]);

  useEffect(() => {
    return subscribeVoiceInputModePreference(() => {
      if (phaseRef.current !== "idle") return;
      setCaptureMode(readVoiceInputModePreference());
    });
  }, []);

  const cancelPtt = useCallback(() => {
    const pressId = holdCtrlRef.current.cancelPress();
    setPttSlideCancel(false);
    if (!pressId) return;
    audioEngineRef.current?.setCaptureStreaming(false);
    transportRef.current?.pttCancel(pressId);
    setPttHolding(false);
    setUserTalking(false);
    updateDraftCaption("", null);
  }, [updateDraftCaption]);

  const startPtt = useCallback(() => {
    const pressId = holdCtrlRef.current.startPress();
    if (!pressId) return;
    setNoticeMsg(null);
    setPttHolding(true);
    setPttSlideCancel(false);
    setUserTalking(true);
    transportRef.current?.pttStart(pressId);
    audioEngineRef.current?.setCaptureStreaming(true);
  }, []);

  const endPtt = useCallback(() => {
    const pressId = holdCtrlRef.current.endPress();
    setPttSlideCancel(false);
    if (!pressId) return;
    audioEngineRef.current?.setCaptureStreaming(false);
    transportRef.current?.pttEnd(pressId);
    setPttHolding(false);
  }, []);

  const switchInputMode = useCallback(
    (desiredMode: VoiceInputMode) => {
      const snapshot = holdCtrlRef.current.getSnapshot();
      if (!snapshot.negotiated || snapshot.inputMode === desiredMode) return;
      if (snapshot.pressing) {
        cancelPtt();
      }
      setNoticeMsg(null);
      transportRef.current?.setInputMode(desiredMode);
    },
    [cancelPtt],
  );

  const stopPlaybackNow = useCallback(() => {
    audioEngineRef.current?.stopPlayback();
    setPlaybackPaused(false);
    setActiveBotId(undefined);
    transportRef.current?.cancelTurn();
    if (phaseRef.current === "speaking") {
      setVoicePhase("listening");
    }
  }, [setVoicePhase]);

  const toggleScreenControl = useCallback(() => {
    if (!screenControlEnabled) return;
    const shouldEnable = screenState === "off" || screenState === "stopped";
    transportRef.current?.setScreenControl(shouldEnable);
  }, [screenControlEnabled, screenState]);

  const stop = useCallback(async () => {
    setBgTasks([]);
    setScreenControlEnabled(false);
    setScreenState("off");

    const danglingPress = holdCtrlRef.current.cancelPress();
    if (danglingPress) {
      transportRef.current?.pttCancel(danglingPress);
    }
    holdCtrlRef.current.reset();

    transportRef.current?.stop();
    transportRef.current = null;

    await audioEngineRef.current?.close().catch(() => undefined);
    audioEngineRef.current = null;

    const idToEnd = activeSessionRef.current;
    activeSessionRef.current = null;
    if (idToEnd && api?.endVoiceSession) {
      await api.endVoiceSession(idToEnd).catch(() => undefined);
    }

    phaseRef.current = "idle";
    micMutedRef.current = false;
    haltedGenRef.current = -1;

    setPhase("idle");
    setNoticeMsg(null);
    updateDraftCaption("", null);
    setSessionStartMs(null);
    setMicMuted(false);
    setSpkMuted(false);
    setActiveBotId(undefined);
    setUserTalking(false);
    setPttReady(false);
    setPttHolding(false);
    setPttSlideCancel(false);
    setPlaybackPaused(false);
    setActiveVad(null);
    setVadNoticeReason(null);
    setLocalModelState(null);
    setCaptureMode(readVoiceInputModePreference());
  }, [api]);

  const start = useCallback(async () => {
    if (phaseRef.current !== "idle") return;
    if (!api?.createVoiceSession || !api.resolveVoiceWebSocketUrl) {
      setVoicePhase("error");
      setErrorMsg(tVoice(locale, "lvErrUnsupported"));
      return;
    }

    setVoicePhase("connecting");
    setErrorMsg(null);
    setNoticeMsg(null);
    setCaptions([]);
    updateDraftCaption("", null);
    setLocalModelState(null);
    setPlaybackPaused(false);
    setActiveVad(null);
    setVadNoticeReason(null);
    haltedGenRef.current = -1;
    setSessionStartMs(Date.now());

    try {
      const cap = assessMicrophoneCapability();
      if (!cap.canCapture) {
        throw new Error(formatVoiceMicrophoneError(null, locale, cap));
      }

      const settings = await checkAvailability();
      if (!settings?.enabled) {
        throw new Error(tVoice(locale, "lvErrDisabled"));
      }

      const storedMode = readVoiceInputModePreference();
      const engine = new LiveVoiceAudio(
        {
          onFrame: (packet) => {
            if (holdCtrlRef.current.shouldSendUplinkFrame(micMutedRef.current)) {
              transportRef.current?.sendFrame(packet);
            }
          },
          onPlaybackAck: (gen, seq) => transportRef.current?.acknowledge(gen, seq),
          onPlaybackIdle: () => {
            setActiveBotId(undefined);
            if (phaseRef.current === "speaking") {
              setVoicePhase("listening");
            }
          },
        },
        locale,
      );

      if (settings.capabilities && storedMode === "hold") {
        engine.setCaptureStreaming(false);
      }
      audioEngineRef.current = engine;

      const platform = resolveClientPlatform();
      const extraParticipants =
        participantBotIds && participantBotIds.length > 0 ? [...participantBotIds] : undefined;
      const ticket = await api.createVoiceSession({
        botId,
        channelId,
        clientPlatform: platform,
        clientInstanceId: `desktop:${platform}:${crypto.randomUUID()}`,
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        ...(extraParticipants ? { participantBotIds: extraParticipants } : {}),
      });

      if (audioEngineRef.current !== engine) {
        await api.endVoiceSession?.(ticket.id).catch(() => undefined);
        return;
      }
      activeSessionRef.current = ticket.id;

      const handleControlMessage = (
        msg: VoiceServerMessage,
        conn: LiveVoiceTransport,
      ) => {
        if (transportRef.current !== conn || msg.sessionId !== ticket.id) return;

        const maxStoppedGen = () =>
          Math.max(haltedGenRef.current, conn.lastStoppedGeneration, engine.stoppedGeneration);

        switch (msg.type) {
          case "screen_control.state":
            setScreenState(msg.state);
            if (msg.state === "stopped") engine.stopPlayback();
            if (
              msg.reasonCode === "live_brain_unavailable" ||
              msg.reasonCode === "screen_space_unsupported"
            ) {
              setScreenControlEnabled(false);
            }
            break;

          case "voice.background_task":
            setBgTasks((prev) => [...prev.filter((item) => item.taskId !== msg.taskId), msg]);
            break;

          case "ready": {
            const handshake = parseReadyNegotiation(msg);
            const hasHold = handshake.features.includes("pushToTalk");
            setScreenControlEnabled(!isEnterprise && handshake.features.includes("screenControl"));
            setPttReady(hasHold);
            setActiveVad(handshake.vadMode);
            setVadNoticeReason(handshake.vadFallbackReason);

            if (hasHold) {
              holdCtrlRef.current.configure({
                negotiated: true,
                inputMode: handshake.inputMode,
              });
              setCaptureMode(handshake.inputMode);
              engine.setCaptureStreaming(handshake.inputMode === "open");
            } else {
              holdCtrlRef.current.configure({ negotiated: false, inputMode: "open" });
              setCaptureMode("open");
              engine.setCaptureStreaming(true);
              if (storedMode === "hold") {
                engine.setMicrophoneMuted(true);
                micMutedRef.current = true;
                setMicMuted(true);
                setNoticeMsg(tVoice(locale, "lvNoticePttFallback"));
              }
            }
            setVoicePhase("listening");
            conn.ready();
            break;
          }

          case "input.mode_ack":
            holdCtrlRef.current.setInputMode(msg.mode);
            setCaptureMode(msg.mode);
            if (msg.accepted) {
              setPttHolding(false);
              setPttSlideCancel(false);
              writeVoiceInputModePreference(msg.mode);
              engine.setCaptureStreaming(msg.mode === "open");
              setNoticeMsg(null);
            } else {
              setNoticeMsg(
                msg.reason === "busy"
                  ? tVoice(locale, "lvNoticeSwitchBusy")
                  : tVoice(locale, "lvNoticeSwitchFailed"),
              );
            }
            break;

          case "output.hold":
            if (engine.holdPlayback(msg.generation)) {
              setPlaybackPaused(true);
            }
            break;

          case "output.resume":
            if (engine.resumePlayback(msg.generation)) {
              setPlaybackPaused(false);
            }
            break;

          case "model.status":
            setLocalModelState(
              msg.status === "ready"
                ? null
                : {
                    stage: msg.stage,
                    status: msg.status,
                    modelId: msg.modelId,
                    message: msg.message,
                  },
            );
            break;

          case "turn.started":
            updateDraftCaption("", msg.turnId);
            setUserTalking(true);
            setVoicePhase("listening");
            break;

          case "transcript.partial":
            setUserTalking(msg.text.length > 0);
            updateDraftCaption(msg.text, msg.turnId);
            setVoicePhase("listening");
            break;

          case "transcript.final": {
            const trimmed = msg.text.trim();
            if (trimmed.length > 0) {
              setCaptions((prev) => upsertUserCaption(prev, msg.turnId, trimmed));
            }
            updateDraftCaption("", null);
            setUserTalking(false);
            setVoicePhase("processing");
            break;
          }

          case "reply.message": {
            if (isStaleVoiceGeneration(msg.generation, maxStoppedGen())) break;
            const pendingDraft = draftCaptionRef.current.trim();
            const pendingTurnId = draftTurnIdRef.current;
            const shouldPromoteDraft =
              pendingDraft.length > 0 &&
              (!pendingTurnId || pendingTurnId === msg.turnId);
            if (shouldPromoteDraft) {
              updateDraftCaption("", null);
              setUserTalking(false);
            }
            setCaptions((prev) => {
              const withUser = shouldPromoteDraft
                ? upsertUserCaption(prev, msg.turnId, pendingDraft)
                : prev;
              return upsertAssistantCaption(
                withUser,
                {
                  id: msg.messageId,
                  role: "assistant",
                  text: msg.text,
                  speakerBotId: msg.speakerBotId,
                  turnId: msg.turnId,
                },
                msg.replaces,
              );
            });
            setVoicePhase("speaking");
            break;
          }

          case "audio.started":
            if (isStaleVoiceGeneration(msg.generation, maxStoppedGen())) break;
            setPlaybackPaused(false);
            setActiveBotId(msg.speakerBotId);
            setVoicePhase("speaking");
            break;

          case "barge_in":
          case "audio.stopped":
            if (msg.generation > haltedGenRef.current) {
              haltedGenRef.current = msg.generation;
            }
            engine.stopPlayback(msg.generation);
            setPlaybackPaused(false);
            setActiveBotId(undefined);
            setVoicePhase(
              msg.type === "audio.stopped" && msg.reason === "completed"
                ? "listening"
                : "interrupted",
            );
            break;

          case "ended":
            void stop();
            break;

          case "error": {
            const classification = classifyVoiceServerError(msg);
            if (classification.resetPtt) {
              const abortedPress = holdCtrlRef.current.cancelPress();
              const isHoldMode = holdCtrlRef.current.getSnapshot().inputMode === "hold";
              if (abortedPress || isHoldMode) {
                engine.setCaptureStreaming(false);
              }
              setPttHolding(false);
              setPttSlideCancel(false);
              setUserTalking(false);
            }

            if (classification.recoverable) {
              setNoticeMsg(msg.message);
              if (msg.code === "voice_stt_failed" && phaseRef.current === "processing") {
                setVoicePhase("listening");
              }
            } else {
              setVoicePhase("error");
              setErrorMsg(msg.message);
            }
            break;
          }

          default:
            break;
        }
      };

      const socketEndpoint = api.resolveVoiceWebSocketUrl(ticket.path);
      const conn = new LiveVoiceTransport(socketEndpoint, ticket, {
        onControl: (msg) => handleControlMessage(msg, conn),
        onError: (err) => {
          setVoicePhase("error");
          setErrorMsg(err instanceof Error ? err.message : tVoice(locale, "lvErrConnFailed"));
        },
        onAudio: (frame) => engine.handleOutputFrame(frame),
        onClose: (closeEvent) => {
          void engine.close();
          if (transportRef.current !== conn) return;
          if (closeEvent.code === 1000) {
            transportRef.current = null;
            activeSessionRef.current = null;
            void stop();
            return;
          }
          setBgTasks([]);
          if (phaseRef.current !== "idle") {
            setVoicePhase("error");
            setErrorMsg(
              (existing) =>
                existing ?? tVoiceVars(locale, "lvErrConnClosed", { code: closeEvent.code }),
            );
          }
        },
      });
      transportRef.current = conn;

      await conn.connect();
      if (transportRef.current !== conn) return;

      const audioInfo = await engine.start();
      if (transportRef.current !== conn) {
        await engine.close();
        return;
      }

      const advertiseScreenControl = Boolean(
        !isEnterprise &&
          !participantBotIds?.length &&
          (ticket.capabilities?.screenControl ?? settings.capabilities?.screenControl),
      );
      conn.hello(audioInfo.echoCancellation, {
        capabilities: settings.capabilities,
        screenControl: advertiseScreenControl,
        inputMode: storedMode,
      });
    } catch (err) {
      await stop();
      setVoicePhase("error");
      setErrorMsg(err instanceof Error ? err.message : tVoice(locale, "lvErrUnavailable"));
    }
  }, [
    api,
    botId,
    channelId,
    checkAvailability,
    isEnterprise,
    locale,
    participantBotIds,
    setVoicePhase,
    stop,
  ]);

  const restart = useCallback(async () => {
    await stop();
    await start();
  }, [start, stop]);

  const setMicrophoneMutedState = useCallback((muted: boolean) => {
    micMutedRef.current = muted;
    audioEngineRef.current?.setMicrophoneMuted(muted);
    setMicMuted(muted);
  }, []);

  const setSpeakerMutedState = useCallback((muted: boolean) => {
    audioEngineRef.current?.setSpeakerMuted(muted);
    setSpkMuted(muted);
  }, []);

  useEffect(() => {
    if (phase === "idle") return undefined;
    const intervalId = window.setInterval(() => setClockMs(Date.now()), 1000);
    return () => window.clearInterval(intervalId);
  }, [phase]);

  useEffect(() => {
    if (phase === "idle") return undefined;
    const abortHoldOnBlur = () => cancelPtt();
    const abortHoldOnHide = () => {
      if (document.hidden) cancelPtt();
    };
    window.addEventListener("blur", abortHoldOnBlur);
    document.addEventListener("visibilitychange", abortHoldOnHide);
    return () => {
      window.removeEventListener("blur", abortHoldOnBlur);
      document.removeEventListener("visibilitychange", abortHoldOnHide);
    };
  }, [cancelPtt, phase]);

  useEffect(
    () => () => {
      void stop();
    },
    [stop],
  );

  return {
    state: phase,
    available,
    screenControlAvailable: screenControlEnabled,
    screenControlState: screenState,
    toggleScreenControl,
    backgroundTasks: bgTasks,
    error: errorMsg,
    notice: noticeMsg,
    transcript: captions,
    partialText: draftCaption,
    startedAt: sessionStartMs,
    elapsedMs: sessionStartMs === null ? 0 : Math.max(0, clockMs - sessionStartMs),
    microphoneMuted: micMuted,
    speakerMuted: spkMuted,
    speakerBotId: activeBotId,
    userSpeaking: userTalking,
    inputMode: captureMode,
    pttSupported: pttReady,
    pttActive: pttHolding,
    pttCancelling: pttSlideCancel,
    outputHeld: playbackPaused,
    vadMode: activeVad,
    vadFallbackReason: vadNoticeReason,
    modelStatus: localModelState,
    micCapability: micCaps,
    setMicrophoneMuted: setMicrophoneMutedState,
    setSpeakerMuted: setSpeakerMutedState,
    switchInputMode,
    startPtt,
    endPtt,
    cancelPtt,
    setPttCancelling: setPttSlideCancel,
    stopPlaybackNow,
    start,
    restart,
    stop,
  };
}
