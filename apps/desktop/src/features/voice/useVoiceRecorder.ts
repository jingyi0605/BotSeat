import { useCallback, useEffect, useRef, useState } from "react";
import { tVoice } from "../../i18n/voice";
import type { WorkspaceApi } from "../../lib/api-client";
import { detectPreferredAudioFormat } from "../../lib/audio-recorder";
import { formatVoiceMicrophoneError, openMicrophone } from "../../lib/live-voice-audio";
import type { Locale } from "../../lib/theme";

const MAX_VOICE_NOTE_BYTES = 25 * 1024 * 1024;
const MAX_VOICE_NOTE_MS = 5 * 60_000;
const MIN_VOICE_NOTE_MS = 400;

export type VoiceRecorderState = "idle" | "requesting" | "recording" | "processing" | "error";

export function useVoiceNote({
  api,
  configured,
  locale,
  onTranscript,
}: {
  api: WorkspaceApi | null;
  configured: boolean;
  locale: Locale;
  onTranscript: (text: string) => void;
}) {
  const [state, setState] = useState<VoiceRecorderState>("idle");
  const [elapsedMs, setElapsedMs] = useState(0);
  const [error, setError] = useState<string | null>(null);

  const recorderRef = useRef<MediaRecorder | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const generationRef = useRef(0);
  const timerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const pendingAudioRef = useRef<{ bytes: Uint8Array; mimeType: string } | null>(null);
  const startingRef = useRef(false);
  const callbackRef = useRef(onTranscript);
  callbackRef.current = onTranscript;

  const cleanup = useCallback(() => {
    if (timerRef.current) clearInterval(timerRef.current);
    timerRef.current = null;
    if (recorderRef.current?.state === "recording") {
      try {
        recorderRef.current.stop();
      } catch {
        /* ignore */
      }
    }
    recorderRef.current = null;
    streamRef.current?.getTracks().forEach((track) => track.stop());
    streamRef.current = null;
  }, []);

  const cancel = useCallback(() => {
    generationRef.current += 1;
    startingRef.current = false;
    abortRef.current?.abort();
    cleanup();
    pendingAudioRef.current = null;
    setState("idle");
    setError(null);
    setElapsedMs(0);
  }, [cleanup]);

  useEffect(
    () => () => {
      generationRef.current += 1;
      abortRef.current?.abort();
      cleanup();
      pendingAudioRef.current = null;
    },
    [cleanup],
  );

  useEffect(() => {
    if (!configured) cancel();
  }, [configured, cancel]);

  const processAudio = useCallback(
    async (bytes: Uint8Array, mimeType: string, session: number) => {
      if (!api) return;
      pendingAudioRef.current = { bytes, mimeType };
      setState("processing");
      setError(null);
      const abort = new AbortController();
      abortRef.current = abort;
      try {
        const result = await api.transcribeAudio(bytes, mimeType, abort.signal);
        if (session !== generationRef.current) return;
        pendingAudioRef.current = null;
        setState("idle");
        setElapsedMs(0);
        if (result.text.trim()) {
          callbackRef.current(result.text.trim());
        }
      } catch (cause) {
        if (session !== generationRef.current) return;
        setState("error");
        setError(
          cause instanceof Error ? cause.message : tVoice(locale, "memoErrFailed"),
        );
      }
    },
    [api, locale],
  );

  const available =
    configured &&
    Boolean(api) &&
    typeof MediaRecorder !== "undefined" &&
    typeof navigator !== "undefined" &&
    Boolean(navigator.mediaDevices?.getUserMedia);

  const start = useCallback(async () => {
    if (
      !available ||
      startingRef.current ||
      state === "requesting" ||
      state === "recording" ||
      state === "processing"
    ) {
      return;
    }
    startingRef.current = true;
    const session = ++generationRef.current;
    pendingAudioRef.current = null;
    setError(null);
    setElapsedMs(0);
    setState("requesting");

    const permissionAbort = new AbortController();
    abortRef.current = permissionAbort;
    try {
      const { stream } = await openMicrophone({ signal: permissionAbort.signal });
      if (session !== generationRef.current) {
        stream.getTracks().forEach((track) => track.stop());
        return;
      }
      streamRef.current = stream;
      const detected = detectPreferredAudioFormat();
      const mimeType =
        typeof MediaRecorder.isTypeSupported === "function" &&
        MediaRecorder.isTypeSupported(detected.mimeType)
          ? detected.mimeType
          : undefined;
      const recording = new MediaRecorder(stream, mimeType ? { mimeType } : undefined);
      recorderRef.current = recording;
      const chunks: Blob[] = [];
      let size = 0;
      let failure: string | null = null;
      let stoppedAt = 0;
      const startedAt = Date.now();

      recording.ondataavailable = (event) => {
        if (!event.data || event.data.size === 0) return;
        size += event.data.size;
        if (size <= MAX_VOICE_NOTE_BYTES) {
          chunks.push(event.data);
        } else {
          failure = tVoice(locale, "memoErrTooLarge");
          if (recording.state === "recording") recording.stop();
        }
      };

      recording.onerror = () => {
        if (session !== generationRef.current) return;
        failure = tVoice(locale, "memoErrRecordFailed");
        cleanup();
        startingRef.current = false;
        setState("error");
        setError(failure);
      };

      recording.onstop = () => {
        if (session !== generationRef.current) return;
        cleanup();
        startingRef.current = false;
        const duration = (stoppedAt || Date.now()) - startedAt;
        if (failure || duration < MIN_VOICE_NOTE_MS) {
          setState("error");
          setError(failure ?? tVoice(locale, "memoErrTooShort"));
          return;
        }
        const resolvedMime = recording.mimeType || mimeType || "audio/webm";
        const blob = new Blob(chunks, { type: resolvedMime });
        void blob
          .arrayBuffer()
          .then((buf) => processAudio(new Uint8Array(buf), resolvedMime, session));
      };

      recording.start(500);
      startingRef.current = false;
      setState("recording");
      timerRef.current = setInterval(() => {
        const elapsed = Date.now() - startedAt;
        setElapsedMs(Math.min(elapsed, MAX_VOICE_NOTE_MS));
        if (elapsed >= MAX_VOICE_NOTE_MS && recording.state === "recording") {
          stoppedAt = Date.now();
          recording.stop();
        }
      }, 200);
    } catch (cause) {
      if (session !== generationRef.current) return;
      startingRef.current = false;
      cleanup();
      setState("error");
      setError(formatVoiceMicrophoneError(cause, locale));
    }
  }, [available, cleanup, locale, processAudio, state]);

  const stop = useCallback(() => {
    if (state === "requesting") {
      cancel();
      return;
    }
    if (recorderRef.current?.state === "recording") {
      setState("processing");
      recorderRef.current.stop();
    }
  }, [cancel, state]);

  const retry = useCallback(() => {
    const pending = pendingAudioRef.current;
    if (pending && state === "error") {
      void processAudio(pending.bytes, pending.mimeType, generationRef.current);
    }
  }, [processAudio, state]);

  return {
    state,
    stream: state === "recording" ? streamRef.current : null,
    elapsedMs,
    error,
    available,
    active: state === "requesting" || state === "recording" || state === "processing",
    canRetry: state === "error" && Boolean(pendingAudioRef.current),
    start: () => void start(),
    stop,
    cancel,
    retry,
  };
}
