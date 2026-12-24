import { useCallback, useEffect, useRef, useState } from "react";
import { tVoice, tVoiceVars } from "../../i18n/voice";
import type { WorkspaceApi } from "../../lib/api-client";
import {
  assessMicrophoneCapability,
  formatVoiceMicrophoneError,
  LiveVoiceAudio,
  type MicrophoneCapabilityAssessment,
} from "../../lib/live-voice-audio";
import {
  LiveVoiceTransport,
  parseReadyNegotiation,
  PttController,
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
  id: string;
  role: "user" | "assistant";
  text: string;
  speakerBotId?: string;
}

export interface LiveVoiceModelStatus {
  stage: "stt" | "tts";
  status: "loading" | "ready" | "failed";
  modelId?: string;
  message?: string;
}

const RECOVERABLE_VOICE_ERROR_CODES = new Set([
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

const PTT_RESET_ERROR_CODES = new Set([
  "voice_stop_required",
  "voice_turn_busy",
  "voice_turn_limit",
]);

export function classifyVoiceServerError(message: {
  code: string;
  retryable: boolean;
}): { recoverable: boolean; resetPtt: boolean } {
  const resetPtt = PTT_RESET_ERROR_CODES.has(message.code);
  const recoverable =
    message.retryable === true || RECOVERABLE_VOICE_ERROR_CODES.has(message.code);
  return { recoverable, resetPtt };
}

export function isStaleVoiceGeneration(
  generation: number,
  stoppedGeneration: number,
): boolean {
  return generation <= stoppedGeneration;
}

function detectClientPlatform(): VoiceClientPlatform {
  if (typeof navigator === "undefined") return "macos";
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes("win")) return "windows";
  if (ua.includes("linux")) return "linux";
  return "macos";
}

export function useLiveVoice({
  api,
  botId,
  channelId,
  participantBotIds,
  locale,
  isEnterprise,
}: {
  api: WorkspaceApi | null;
  botId: string;
  channelId: string;
  participantBotIds?: readonly string[];
  locale: Locale;
  isEnterprise: boolean;
}) {
  const [state, setState] = useState<LiveVoiceUiState>("idle");
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [transcript, setTranscript] = useState<LiveVoiceTranscriptEntry[]>([]);
  const [partialText, setPartialText] = useState("");
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [microphoneMuted, setMicrophoneMuted] = useState(false);
  const [speakerMuted, setSpeakerMuted] = useState(false);
  const [speakerBotId, setSpeakerBotId] = useState<string | undefined>(undefined);
  const [userSpeaking, setUserSpeaking] = useState(false);
  const [available, setAvailable] = useState(false);
  const [inputMode, setInputMode] = useState<VoiceInputMode>(() => readVoiceInputModePreference());
  const [screenControlAvailable, setScreenControlAvailable] = useState(false);
  const [screenControlState, setScreenControlState] =
    useState<VoiceScreenControlState["state"]>("off");
  const [backgroundTasks, setBackgroundTasks] = useState<VoiceBackgroundTask[]>([]);
  const [pttSupported, setPttSupported] = useState(false);
  const [pttActive, setPttActive] = useState(false);
  const [pttCancelling, setPttCancelling] = useState(false);
  const [outputHeld, setOutputHeld] = useState(false);
  const [vadMode, setVadMode] = useState<VoiceVadMode | null>(null);
  const [vadFallbackReason, setVadFallbackReason] = useState<string | null>(null);
  const [modelStatus, setModelStatus] = useState<LiveVoiceModelStatus | null>(null);
  const [micCapability] = useState<MicrophoneCapabilityAssessment>(() =>
    assessMicrophoneCapability(),
  );

  const transport = useRef<LiveVoiceTransport | null>(null);
  const audio = useRef<LiveVoiceAudio | null>(null);
  const sessionId = useRef<string | null>(null);
  const stateRef = useRef<LiveVoiceUiState>("idle");
  const micMutedRef = useRef(false);
  const stoppedGenerationRef = useRef(-1);
  const pttRef = useRef(new PttController());

  const refreshAvailability = useCallback(async () => {
    if (!api?.getVoiceSettings) {
      setAvailable(false);
      return null;
    }
    try {
      const settings = await api.getVoiceSettings();
      setAvailable(Boolean(settings.enabled));
      return settings;
    } catch {
      setAvailable(false);
      return null;
    }
  }, [api]);

  useEffect(() => {
    void refreshAvailability();
  }, [refreshAvailability]);

  useEffect(() => {
    return subscribeVoiceInputModePreference(() => {
      if (stateRef.current === "idle") {
        setInputMode(readVoiceInputModePreference());
      }
    });
  }, []);

  const updateState = useCallback((next: LiveVoiceUiState) => {
    stateRef.current = next;
    setState(next);
  }, []);

  const cancelPtt = useCallback(() => {
    const cancelledId = pttRef.current.cancelPress();
    if (!cancelledId) {
      setPttCancelling(false);
      return;
    }
    audio.current?.setCaptureStreaming(false);
    transport.current?.pttCancel(cancelledId);
    setPttActive(false);
    setPttCancelling(false);
    setUserSpeaking(false);
    setPartialText("");
  }, []);

  const startPtt = useCallback(() => {
    const pressId = pttRef.current.startPress();
    if (!pressId) return;
    setNotice(null);
    setPttActive(true);
    setPttCancelling(false);
    setUserSpeaking(true);
    transport.current?.pttStart(pressId);
    audio.current?.setCaptureStreaming(true);
  }, []);

  const endPtt = useCallback(() => {
    const endedId = pttRef.current.endPress();
    if (!endedId) {
      setPttCancelling(false);
      return;
    }
    audio.current?.setCaptureStreaming(false);
    transport.current?.pttEnd(endedId);
    setPttActive(false);
    setPttCancelling(false);
  }, []);

  const switchInputMode = useCallback(
    (nextMode: VoiceInputMode) => {
      if (!pttRef.current.getSnapshot().negotiated) return;
      if (pttRef.current.getSnapshot().inputMode === nextMode) return;
      if (pttRef.current.getSnapshot().pressing) {
        cancelPtt();
      }
      setNotice(null);
      transport.current?.setInputMode(nextMode);
    },
    [cancelPtt],
  );

  const stopPlaybackNow = useCallback(() => {
    audio.current?.stopPlayback();
    setOutputHeld(false);
    setSpeakerBotId(undefined);
    transport.current?.cancelTurn();
    if (stateRef.current === "speaking") {
      updateState("listening");
    }
  }, [updateState]);

  const toggleScreenControl = useCallback(() => {
    if (!screenControlAvailable) return;
    const enabled = screenControlState === "off" || screenControlState === "stopped";
    transport.current?.setScreenControl(enabled);
  }, [screenControlAvailable, screenControlState]);

  const stop = useCallback(async () => {
    setBackgroundTasks([]);
    setScreenControlAvailable(false);
    setScreenControlState("off");
    const cancelledId = pttRef.current.cancelPress();
    if (cancelledId) {
      transport.current?.pttCancel(cancelledId);
    }
    pttRef.current.reset();
    transport.current?.stop();
    transport.current = null;
    await audio.current?.close().catch(() => undefined);
    audio.current = null;
    if (sessionId.current && api?.endVoiceSession) {
      await api.endVoiceSession(sessionId.current).catch(() => undefined);
    }
    sessionId.current = null;
    stateRef.current = "idle";
    micMutedRef.current = false;
    stoppedGenerationRef.current = -1;
    setState("idle");
    setNotice(null);
    setPartialText("");
    setStartedAt(null);
    setMicrophoneMuted(false);
    setSpeakerMuted(false);
    setSpeakerBotId(undefined);
    setUserSpeaking(false);
    setPttSupported(false);
    setPttActive(false);
    setPttCancelling(false);
    setOutputHeld(false);
    setVadMode(null);
    setVadFallbackReason(null);
    setModelStatus(null);
    setInputMode(readVoiceInputModePreference());
  }, [api]);

  const start = useCallback(async () => {
    if (stateRef.current !== "idle") return;
    if (!api?.createVoiceSession || !api.resolveVoiceWebSocketUrl) {
      updateState("error");
      setError(tVoice(locale, "lvErrUnsupported"));
      return;
    }
    updateState("connecting");
    setError(null);
    setNotice(null);
    setTranscript([]);
    setPartialText("");
    setModelStatus(null);
    setOutputHeld(false);
    setVadMode(null);
    setVadFallbackReason(null);
    stoppedGenerationRef.current = -1;
    setStartedAt(Date.now());

    try {
      const capability = assessMicrophoneCapability();
      if (!capability.canCapture) {
        throw new Error(formatVoiceMicrophoneError(null, locale, capability));
      }
      const settings = await refreshAvailability();
      if (!settings?.enabled) {
        throw new Error(tVoice(locale, "lvErrDisabled"));
      }

      const preferredInputMode = readVoiceInputModePreference();
      const nextAudio = new LiveVoiceAudio(
        {
          onFrame: (frame) => {
            if (pttRef.current.shouldSendUplinkFrame(micMutedRef.current)) {
              transport.current?.sendFrame(frame);
            }
          },
          onPlaybackAck: (generation, sequence) =>
            transport.current?.acknowledge(generation, sequence),
          onPlaybackIdle: () => {
            setSpeakerBotId(undefined);
            if (stateRef.current === "speaking") updateState("listening");
          },
        },
        locale,
      );
      if (settings.capabilities && preferredInputMode === "hold") {
        nextAudio.setCaptureStreaming(false);
      }
      audio.current = nextAudio;

      const clientPlatform = detectClientPlatform();
      const ticket = await api.createVoiceSession({
        botId,
        channelId,
        clientPlatform,
        clientInstanceId: `desktop:${clientPlatform}:${crypto.randomUUID()}`,
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        ...(participantBotIds?.length ? { participantBotIds: [...participantBotIds] } : {}),
      });
      if (audio.current !== nextAudio) {
        await api.endVoiceSession?.(ticket.id).catch(() => undefined);
        return;
      }
      sessionId.current = ticket.id;

      const wsUrl = api.resolveVoiceWebSocketUrl(ticket.path);
      const next = new LiveVoiceTransport(wsUrl, ticket, {
        onControl: (message) => {
          if (transport.current !== next || message.sessionId !== ticket.id) return;
          if (message.type === "screen_control.state") {
            setScreenControlState(message.state);
            if (message.state === "stopped") nextAudio.stopPlayback();
            if (message.reasonCode === "live_brain_unavailable" || message.reasonCode === "screen_space_unsupported") {
              setScreenControlAvailable(false);
            }
          } else if (message.type === "voice.background_task") {
            setBackgroundTasks((current) => [
              ...current.filter((task) => task.taskId !== message.taskId),
              message,
            ]);
          } else if (message.type === "ready") {
            const negotiated = parseReadyNegotiation(message);
            setScreenControlAvailable(
              !isEnterprise && negotiated.features.includes("screenControl"),
            );
            const supportsPtt = negotiated.features.includes("pushToTalk");
            setPttSupported(supportsPtt);
            setVadMode(negotiated.vadMode);
            setVadFallbackReason(negotiated.vadFallbackReason);
            if (supportsPtt) {
              pttRef.current.configure({
                negotiated: true,
                inputMode: negotiated.inputMode,
              });
              setInputMode(negotiated.inputMode);
              nextAudio.setCaptureStreaming(negotiated.inputMode === "open");
            } else {
              pttRef.current.configure({ negotiated: false, inputMode: "open" });
              setInputMode("open");
              nextAudio.setCaptureStreaming(true);
              if (preferredInputMode === "hold") {
                nextAudio.setMicrophoneMuted(true);
                micMutedRef.current = true;
                setMicrophoneMuted(true);
                setNotice(tVoice(locale, "lvNoticePttFallback"));
              }
            }
            updateState("listening");
            next.ready();
          } else if (message.type === "input.mode_ack") {
            if (message.accepted) {
              pttRef.current.setInputMode(message.mode);
              setInputMode(message.mode);
              setPttActive(false);
              setPttCancelling(false);
              writeVoiceInputModePreference(message.mode);
              nextAudio.setCaptureStreaming(message.mode === "open");
              setNotice(null);
            } else {
              pttRef.current.setInputMode(message.mode);
              setInputMode(message.mode);
              setNotice(
                message.reason === "busy"
                  ? tVoice(locale, "lvNoticeSwitchBusy")
                  : tVoice(locale, "lvNoticeSwitchFailed"),
              );
            }
          } else if (message.type === "output.hold") {
            if (nextAudio.holdPlayback(message.generation)) {
              setOutputHeld(true);
            }
          } else if (message.type === "output.resume") {
            if (nextAudio.resumePlayback(message.generation)) {
              setOutputHeld(false);
            }
          } else if (message.type === "model.status") {
            setModelStatus(
              message.status === "ready"
                ? null
                : {
                    stage: message.stage,
                    status: message.status,
                    modelId: message.modelId,
                    message: message.message,
                  },
            );
          } else if (message.type === "turn.started") {
            setPartialText("");
            setUserSpeaking(true);
            updateState("listening");
          } else if (message.type === "transcript.partial") {
            setUserSpeaking(message.text.length > 0);
            setPartialText(message.text);
            updateState("listening");
          } else if (message.type === "transcript.final") {
            if (message.text.trim()) {
              setTranscript((current) => [
                ...current,
                { id: `${message.turnId}:user`, role: "user", text: message.text },
              ]);
            }
            setPartialText("");
            setUserSpeaking(false);
            updateState("processing");
          } else if (message.type === "reply.message") {
            const stoppedGen = Math.max(
              stoppedGenerationRef.current,
              next.lastStoppedGeneration,
              nextAudio.stoppedGeneration,
            );
            if (isStaleVoiceGeneration(message.generation, stoppedGen)) return;
            const entry: LiveVoiceTranscriptEntry = {
              id: message.messageId,
              role: "assistant",
              text: message.text,
              speakerBotId: message.speakerBotId,
            };
            setTranscript((current) => {
              const index = message.replaces
                ? current.findIndex((item) => item.id === message.replaces)
                : -1;
              return index < 0
                ? [...current, entry]
                : current.map((item, at) => (at === index ? entry : item));
            });
            updateState("speaking");
          } else if (message.type === "audio.started") {
            const stoppedGen = Math.max(
              stoppedGenerationRef.current,
              next.lastStoppedGeneration,
              nextAudio.stoppedGeneration,
            );
            if (isStaleVoiceGeneration(message.generation, stoppedGen)) return;
            setOutputHeld(false);
            setSpeakerBotId(message.speakerBotId);
            updateState("speaking");
          } else if (message.type === "barge_in" || message.type === "audio.stopped") {
            stoppedGenerationRef.current = Math.max(
              stoppedGenerationRef.current,
              message.generation,
            );
            nextAudio.stopPlayback(message.generation);
            setOutputHeld(false);
            setSpeakerBotId(undefined);
            updateState(
              message.type === "audio.stopped" && message.reason === "completed"
                ? "listening"
                : "interrupted",
            );
          } else if (message.type === "ended") {
            void stop();
          } else if (message.type === "error") {
            const { recoverable, resetPtt } = classifyVoiceServerError(message);
            if (resetPtt) {
              const cancelledId = pttRef.current.cancelPress();
              if (cancelledId || pttRef.current.getSnapshot().inputMode === "hold") {
                nextAudio.setCaptureStreaming(false);
              }
              setPttActive(false);
              setPttCancelling(false);
              setUserSpeaking(false);
            }
            if (recoverable) {
              setNotice(message.message);
              if (message.code === "voice_stt_failed" && stateRef.current === "processing") {
                updateState("listening");
              }
            } else {
              updateState("error");
              setError(message.message);
            }
          }
        },
        onError: (cause) => {
          updateState("error");
          setError(
            cause instanceof Error ? cause.message : tVoice(locale, "lvErrConnFailed"),
          );
        },
        onAudio: (frame) => nextAudio.handleOutputFrame(frame),
        onClose: (event) => {
          void nextAudio.close();
          if (transport.current !== next) return;
          if (event.code === 1000) {
            transport.current = null;
            sessionId.current = null;
            void stop();
            return;
          }
          setBackgroundTasks([]);
          if (stateRef.current !== "idle") {
            updateState("error");
            setError(
              (current) =>
                current ?? tVoiceVars(locale, "lvErrConnClosed", { code: event.code }),
            );
          }
        },
      });
      transport.current = next;
      await next.connect();
      if (transport.current !== next) return;
      const audioCaps = await nextAudio.start();
      if (transport.current !== next) {
        await nextAudio.close();
        return;
      }
      const offerScreenControl = Boolean(
        !isEnterprise &&
          !participantBotIds?.length &&
          (ticket.capabilities?.screenControl ?? settings.capabilities?.screenControl),
      );
      next.hello(audioCaps.echoCancellation, {
        capabilities: settings.capabilities,
        screenControl: offerScreenControl,
        inputMode: preferredInputMode,
      });
    } catch (cause) {
      await stop();
      updateState("error");
      setError(
        cause instanceof Error ? cause.message : tVoice(locale, "lvErrUnavailable"),
      );
    }
  }, [api, botId, channelId, isEnterprise, locale, participantBotIds, refreshAvailability, stop, updateState]);

  const restart = useCallback(async () => {
    await stop();
    await start();
  }, [start, stop]);

  const setMicrophoneMutedState = useCallback((muted: boolean) => {
    micMutedRef.current = muted;
    audio.current?.setMicrophoneMuted(muted);
    setMicrophoneMuted(muted);
  }, []);

  const setSpeakerMutedState = useCallback((muted: boolean) => {
    audio.current?.setSpeakerMuted(muted);
    setSpeakerMuted(muted);
  }, []);

  useEffect(() => {
    if (state === "idle") return undefined;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [state]);

  useEffect(() => {
    if (state === "idle") return undefined;
    const onBlur = () => cancelPtt();
    const onVisibilityChange = () => {
      if (document.hidden) cancelPtt();
    };
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, [cancelPtt, state]);

  useEffect(
    () => () => {
      void stop();
    },
    [stop],
  );

  return {
    state,
    available,
    screenControlAvailable,
    screenControlState,
    toggleScreenControl,
    backgroundTasks,
    error,
    notice,
    transcript,
    partialText,
    startedAt,
    elapsedMs: startedAt === null ? 0 : Math.max(0, now - startedAt),
    microphoneMuted,
    speakerMuted,
    speakerBotId,
    userSpeaking,
    inputMode,
    pttSupported,
    pttActive,
    pttCancelling,
    outputHeld,
    vadMode,
    vadFallbackReason,
    modelStatus,
    micCapability,
    setMicrophoneMuted: setMicrophoneMutedState,
    setSpeakerMuted: setSpeakerMutedState,
    switchInputMode,
    startPtt,
    endPtt,
    cancelPtt,
    setPttCancelling,
    stopPlaybackNow,
    start,
    restart,
    stop,
  };
}
