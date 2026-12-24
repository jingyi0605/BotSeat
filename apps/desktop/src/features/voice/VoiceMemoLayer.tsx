import { useEffect, useRef } from "react";
import { ArrowUp, Loader2, Trash2, X } from "lucide-react";
import { tVoice } from "../../i18n/voice";
import type { Locale } from "../../lib/theme";
import "./voice-memo.css";

const WAVE_SAMPLE_MS = 50;
const WAVE_STEP_PX = 4;

function formatDuration(ms: number): string {
  const min = Math.floor(ms / 60_000);
  const sec = Math.floor(ms / 1000) % 60;
  return `${min}:${String(sec).padStart(2, "0")}`;
}

function VoiceWave({ stream }: { stream: MediaStream | null }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const el = canvasRef.current;
    const ctx = el?.getContext("2d");
    if (!el || !ctx) return;

    let audioCtx: AudioContext | null = null;
    let source: MediaStreamAudioSourceNode | null = null;
    let analyser: AnalyserNode | null = null;
    let clonedTrack: MediaStreamTrack | null = null;
    try {
      const track = stream?.getAudioTracks()[0];
      if (track && typeof AudioContext !== "undefined") {
        clonedTrack = track.clone();
        audioCtx = new AudioContext();
        source = audioCtx.createMediaStreamSource(new MediaStream([clonedTrack]));
        analyser = audioCtx.createAnalyser();
        analyser.fftSize = 512;
        source.connect(analyser);
      }
    } catch {
      /* Wave visualization is decorative; recording continues regardless. */
    }

    const buffer = new Float32Array(512);
    const samples: number[] = [];
    let level = 0;
    let peak = 0;
    let raf = 0;
    let lastSample = performance.now();

    const draw = (now: number) => {
      raf = requestAnimationFrame(draw);
      if (analyser) {
        analyser.getFloatTimeDomainData(buffer);
        let sum = 0;
        for (let i = 0; i < buffer.length; i += 1) sum += buffer[i]! * buffer[i]!;
        const target = Math.min(1, (Math.sqrt(sum / buffer.length) * 5) ** 0.7);
        level += (target - level) * (target > level ? 0.45 : 0.14);
        peak = Math.max(peak, level);
      }
      const width = el.clientWidth || 200;
      const height = el.clientHeight || 24;
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      if (el.width !== Math.round(width * dpr)) el.width = Math.round(width * dpr);
      if (el.height !== Math.round(height * dpr)) el.height = Math.round(height * dpr);

      const capacity = Math.ceil(width / WAVE_STEP_PX) + 2;
      while (now - lastSample >= WAVE_SAMPLE_MS) {
        lastSample += WAVE_SAMPLE_MS;
        samples.push(peak);
        peak = level;
        if (samples.length > capacity) samples.splice(0, samples.length - capacity);
      }
      const progress = Math.min(1, (now - lastSample) / WAVE_SAMPLE_MS);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);
      ctx.fillStyle = getComputedStyle(el).color;
      for (let slot = 0; slot < capacity; slot += 1) {
        const x = width - (slot + progress) * WAVE_STEP_PX;
        if (x < -2) break;
        const idx = samples.length - 1 - slot;
        const val = samples[idx] ?? 0;
        const grown = slot === 0 ? val * progress : val;
        const bar = Math.max(2, grown * (height - 4));
        const fade = Math.min(1, x / 16);
        ctx.globalAlpha = (idx >= 0 ? 0.9 : 0.35) * Math.max(0, fade);
        ctx.beginPath();
        ctx.roundRect(x, (height - bar) / 2, 2, bar, 1);
        ctx.fill();
      }
    };

    raf = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(raf);
      source?.disconnect();
      analyser?.disconnect();
      clonedTrack?.stop();
      void audioCtx?.close().catch(() => undefined);
    };
  }, [stream]);

  return <canvas aria-hidden="true" className="bs-vm-wave" ref={canvasRef} />;
}

export function VoiceMemoLayer({
  mode,
  starting,
  stream,
  elapsedMs,
  locale,
  onDiscard,
  onSend,
  onCancelProcessing,
}: {
  mode: "recording" | "processing";
  starting?: boolean;
  stream: MediaStream | null;
  elapsedMs: number;
  locale: Locale;
  onDiscard: () => void;
  onSend: () => void;
  onCancelProcessing: () => void;
}) {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        if (mode === "recording") onDiscard();
        else onCancelProcessing();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [mode, onCancelProcessing, onDiscard]);

  return (
    <div className="bs-vm-bar" data-mode={mode} role="status">
      <span className="bs-vm-chip">
        {mode === "processing" ? (
          <Loader2 className="size-3.5 animate-spin text-[var(--accent)]" />
        ) : (
          <span className={`bs-vm-dot${starting ? " bs-vm-dot-starting" : ""}`} />
        )}
        <span className="tabular-nums">{formatDuration(elapsedMs)}</span>
      </span>

      <div className="bs-vm-body">
        {mode === "recording" ? (
          <VoiceWave stream={stream} />
        ) : (
          <span className="text-[12.5px] text-[var(--text-secondary)]">
            {tVoice(locale, "memoTranscribing")}
          </span>
        )}
      </div>

      <div className="bs-vm-actions">
        {mode === "recording" ? (
          <button
            type="button"
            aria-label={tVoice(locale, "memoDiscard")}
            title={tVoice(locale, "memoDiscardHint")}
            className="bs-vm-btn bs-vm-btn-ghost"
            onClick={onDiscard}
          >
            <Trash2 className="size-3.5" />
          </button>
        ) : null}
        <button
          type="button"
          aria-label={
            mode === "recording"
              ? tVoice(locale, "memoSend")
              : tVoice(locale, "memoCancel")
          }
          className={`bs-vm-btn ${mode === "recording" ? "bs-vm-btn-send" : "bs-vm-btn-ghost"}`}
          onClick={mode === "recording" ? onSend : onCancelProcessing}
        >
          {mode === "recording" ? <ArrowUp className="size-3.5" /> : <X className="size-3.5" />}
        </button>
      </div>
    </div>
  );
}
