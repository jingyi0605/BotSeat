import { useEffect, useMemo, useRef, useState } from "react";
import { AudioLines, Hand, Mic, MicOff, MonitorPlay, PhoneOff, Radio, ShieldAlert } from "lucide-react";
import { Badge, Banner, Button, Card, SegmentedControl, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { detectPreferredAudioFormat } from "../../lib/audio-recorder";
import { isInsecureHttpContext } from "../../lib/runtime-url";
import type { Locale } from "../../lib/theme";
import type { LiveVoiceSession } from "../../lib/types";

export interface LiveVoicePanelProps {
  api: WorkspaceApi | null;
  channelId: string;
  locale: Locale;
  enterprisePaused: boolean;
  compact?: boolean;
}

/**
 * Real-time Opus voice panel for 1:1 and multi-Bot group channels.
 * Performs adaptive capture format probing (`audio/webm` -> `audio/mp4`),
 * genuine `getUserMedia` + `MediaRecorder` microphone capture with live input
 * level metering, real audio track muting, Bot interruption, live captions,
 * and Cascade Screen Control HUD toggle.
 */
export function LiveVoicePanel({
  api,
  channelId,
  locale,
  enterprisePaused,
  compact = false,
}: LiveVoicePanelProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [mode, setMode] = useState<"direct" | "group">("direct");
  const [session, setSession] = useState<LiveVoiceSession | null>(null);
  const [muted, setMuted] = useState(false);
  const [busy, setBusy] = useState(false);
  const [micActive, setMicActive] = useState(false);
  const [inputLevel, setInputLevel] = useState(0);

  const streamRef = useRef<MediaStream | null>(null);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const audioCtxRef = useRef<AudioContext | null>(null);
  const rafRef = useRef<number | null>(null);

  const detectedFormat = useMemo(() => detectPreferredAudioFormat(), []);
  const insecureHttp = useMemo(() => isInsecureHttpContext(), []);

  const teardownCapture = () => {
    if (rafRef.current !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    if (recorderRef.current && recorderRef.current.state !== "inactive") {
      try {
        recorderRef.current.stop();
      } catch {
        // Ignore recorder stop race
      }
    }
    recorderRef.current = null;
    if (streamRef.current) {
      for (const track of streamRef.current.getTracks()) {
        track.stop();
      }
    }
    streamRef.current = null;
    if (audioCtxRef.current) {
      void audioCtxRef.current.close().catch(() => {});
      audioCtxRef.current = null;
    }
    setMicActive(false);
    setInputLevel(0);
  };

  useEffect(() => teardownCapture, []);

  const startLocalMicrophone = async () => {
    if (
      typeof navigator === "undefined" ||
      !navigator.mediaDevices ||
      typeof navigator.mediaDevices.getUserMedia !== "function"
    ) {
      setMicActive(false);
      return;
    }

    try {
      const mediaStream = await navigator.mediaDevices.getUserMedia({ audio: true });
      streamRef.current = mediaStream;
      setMicActive(true);

      if (typeof MediaRecorder !== "undefined") {
        try {
          const recorder = new MediaRecorder(mediaStream, {
            mimeType: detectedFormat.mimeType,
          });
          recorder.start(250);
          recorderRef.current = recorder;
        } catch {
          // Fallback without explicit mimeType option
          const recorder = new MediaRecorder(mediaStream);
          recorder.start(250);
          recorderRef.current = recorder;
        }
      }

      if (typeof AudioContext !== "undefined") {
        const ctx = new AudioContext();
        audioCtxRef.current = ctx;
        const source = ctx.createMediaStreamSource(mediaStream);
        const analyser = ctx.createAnalyser();
        analyser.fftSize = 256;
        source.connect(analyser);
        const data = new Uint8Array(analyser.frequencyBinCount);

        const sample = () => {
          analyser.getByteTimeDomainData(data);
          let peak = 0;
          for (let i = 0; i < data.length; i += 1) {
            const dev = Math.abs(data[i] - 128) / 128;
            if (dev > peak) peak = dev;
          }
          setInputLevel(Math.min(100, Math.round(peak * 180)));
          rafRef.current = requestAnimationFrame(sample);
        };
        rafRef.current = requestAnimationFrame(sample);
      }
    } catch {
      setMicActive(false);
    }
  };

  const handleStart = async () => {
    if (!api || enterprisePaused) return;
    setBusy(true);
    try {
      const started = await api.startLiveVoice(channelId, mode, detectedFormat.mimeType);
      setSession(started);
      setMuted(false);
      await startLocalMicrophone();
    } finally {
      setBusy(false);
    }
  };

  const handleToggleMute = () => {
    setMuted((prev) => {
      const next = !prev;
      if (streamRef.current) {
        for (const track of streamRef.current.getAudioTracks()) {
          track.enabled = !next;
        }
      }
      if (next) {
        setInputLevel(0);
      }
      return next;
    });
  };

  const handleInterrupt = async () => {
    if (!api || !session) return;
    setBusy(true);
    try {
      const next = await api.interruptLiveVoice(session.sessionId);
      setSession(next);
    } finally {
      setBusy(false);
    }
  };

  const handleToggleHud = async (active: boolean) => {
    if (!api || !session) return;
    const next = await api.toggleLiveVoiceCascadeHud(session.sessionId, active);
    setSession(next);
  };

  const handleStop = async () => {
    if (!api || !session) return;
    setBusy(true);
    try {
      teardownCapture();
      await api.stopLiveVoice(session.sessionId);
      setSession(null);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className={compact ? "space-y-3" : "flex-1 min-h-0 overflow-y-auto p-5"}
      data-testid="live-voice-panel"
    >
      <div className={compact ? "space-y-3" : "max-w-[760px] mx-auto space-y-4"}>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <AudioLines className="w-4 h-4 text-[var(--accent-text)]" strokeWidth={1.75} />
            <span className="text-h3 text-[var(--text-primary)]">{t("voiceTitle")}</span>
          </div>
          <Badge tone={session ? "success" : "neutral"} dot pulse={Boolean(session && !muted)}>
            {detectedFormat.codec.toUpperCase()} · {detectedFormat.extension}
          </Badge>
        </div>

        {insecureHttp && (
          <Banner
            tone="warning"
            heading={t("insecureContextMicTitle")}
            icon={<ShieldAlert strokeWidth={1.75} />}
          >
            {t("insecureContextMicDesc")}
          </Banner>
        )}

        {!session ? (
          <Card className="p-4 space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-caption text-[var(--text-secondary)]">
                {t("voiceModeLabel")}
              </span>
              <SegmentedControl<"direct" | "group">
                ariaLabel={t("voiceModeLabel")}
                size="xs"
                value={mode}
                onChange={setMode}
                options={[
                  { value: "direct", label: t("voiceModeDirect") },
                  { value: "group", label: t("voiceModeGroup") },
                ]}
              />
            </div>

            <div className="text-micro font-mono text-[var(--text-tertiary)]">
              Capture MIME: {detectedFormat.mimeType}
            </div>

            <Button
              variant="primary"
              size="sm"
              loading={busy}
              disabled={enterprisePaused}
              leftIcon={<Radio strokeWidth={1.75} />}
              onClick={() => void handleStart()}
            >
              {t("voiceStartBtn")}
            </Button>
          </Card>
        ) : (
          <Card className="p-4 space-y-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Badge tone="info" size="sm">
                  {session.mode === "group" ? t("voiceChannelGroup") : t("voiceChannelDirect")}
                </Badge>
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("voiceSpeakerPrefix")} {session.activeSpeaker || t("voiceWaitingSpeaker")}
                </span>
              </div>
              <span className="text-micro font-mono text-[var(--text-tertiary)]">
                {session.mimeType}
              </span>
            </div>

            {/* Live Microphone Input Meter */}
            <div
              data-testid="voice-mic-meter"
              className="p-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] space-y-1.5"
            >
              <div className="flex items-center justify-between text-micro text-[var(--text-secondary)]">
                <span>{micActive ? t("voiceMicLiveLabel") : t("voiceMicFallbackLabel")}</span>
                <span className="tabular-nums">
                  {t("voiceLevelLabel")} {muted ? 0 : inputLevel}%
                </span>
              </div>
              <div className="h-1.5 rounded-full bg-[var(--bg-surface-hover)] overflow-hidden">
                <div
                  className="h-full rounded-full bg-[var(--accent)] transition-all duration-100"
                  style={{ width: `${muted ? 0 : Math.max(micActive ? 8 : 0, inputLevel)}%` }}
                />
              </div>
            </div>

            {/* Cascade Streaming Screen Control HUD Toggle */}
            <div className="p-2.5 rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-body-sm text-[var(--text-primary)]">
                <MonitorPlay className="w-4 h-4 text-[var(--status-info-fg)]" strokeWidth={1.75} />
                <span>{t("voiceCascadeHudLabel")}</span>
              </div>
              <Switch
                checked={session.cascadeScreenHudActive}
                ariaLabel={t("voiceCascadeHudLabel")}
                onCheckedChange={(checked) => void handleToggleHud(checked)}
              />
            </div>

            {session.cascadeScreenHudActive && (
              <div
                data-testid="cascade-screen-hud"
                className="p-3 rounded-[var(--radius-md)] border border-[var(--border-strong)] bg-[var(--bg-surface-hover)] text-caption text-[var(--text-primary)] flex items-center justify-between gap-2"
              >
                <span>{t("voiceCascadeHudActive")}</span>
                <Badge tone="warning" size="sm" dot pulse>
                  HUD LIVE
                </Badge>
              </div>
            )}

            {/* Real-time Captions */}
            <div className="space-y-2 max-h-[200px] overflow-y-auto">
              {session.transcripts.map((line) => (
                <div
                  key={line.id}
                  className="p-2.5 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-canvas)] text-body-sm space-y-0.5"
                >
                  <div className="flex items-center justify-between text-micro text-[var(--text-tertiary)] tabular-nums">
                    <span>{line.speakerName}</span>
                    <span>{line.timestamp}</span>
                  </div>
                  <div className="text-[var(--text-primary)]">{line.text}</div>
                </div>
              ))}
            </div>

            {/* Call Controls */}
            <div className="flex flex-wrap items-center gap-2 pt-1">
              <Button
                variant="secondary"
                size="xs"
                leftIcon={muted ? <MicOff strokeWidth={1.75} /> : <Mic strokeWidth={1.75} />}
                onClick={handleToggleMute}
              >
                {muted ? t("voiceUnmuteBtn") : t("voiceMuteBtn")}
              </Button>
              <Button
                variant="secondary"
                size="xs"
                loading={busy}
                leftIcon={<Hand strokeWidth={1.75} />}
                onClick={() => void handleInterrupt()}
              >
                {t("voiceInterruptBtn")}
              </Button>
              <Button
                variant="danger"
                size="xs"
                loading={busy}
                leftIcon={<PhoneOff strokeWidth={1.75} />}
                onClick={() => void handleStop()}
              >
                {t("voiceStopBtn")}
              </Button>
            </div>
          </Card>
        )}
      </div>
    </div>
  );
}
