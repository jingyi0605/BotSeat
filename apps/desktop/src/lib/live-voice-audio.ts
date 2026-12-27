import { macMicrophonePermission, preferredMicrophone, usesMacMicrophonePermission } from "./microphone";
import {
  Application,
  createDecoder,
  createEncoder,
  Signal,
  type OpusDecoderHandle,
  type OpusEncoderHandle,
} from "libopus-wasm";
import {
  VOICE_INPUT_SAMPLE_RATE,
  VOICE_OUTPUT_SAMPLE_RATE,
  decodeVoiceFrame,
  encodeVoiceFrame,
} from "./live-voice-transport";
import type { Locale } from "./theme";

const UPLINK_OPUS_FRAME_SAMPLES = 960;
const DOWNLINK_OPUS_FRAME_SAMPLES = 480;
const INT16_SCALE = 32768;
const IDLE_DEBOUNCE_MS = 450;
const SCHEDULE_LEAD_SEC = 0.02;

function getCaptureWorkletModuleUrl(): URL {
  const basePath = import.meta.env?.BASE_URL ?? "/";
  const originBase = typeof document !== "undefined" ? document.baseURI : "http://localhost/";
  return new URL(`${basePath}worklets/live-voice-capture.js`, originBase);
}

export type MicrophoneCapabilityStatus = "available" | "insecure_context" | "unsupported";

export interface MicrophoneCapabilityAssessment {
  status: MicrophoneCapabilityStatus;
  canCapture: boolean;
  isSecureContext: boolean;
  hasGetUserMedia: boolean;
}

export function assessMicrophoneCapability(overrides?: {
  isSecureContext?: boolean;
  hasGetUserMedia?: boolean;
}): MicrophoneCapabilityAssessment {
  const secure =
    overrides?.isSecureContext ??
    (typeof window === "undefined" ? true : window.isSecureContext !== false);
  const mediaApiReady =
    overrides?.hasGetUserMedia ??
    (typeof navigator !== "undefined" &&
      typeof navigator.mediaDevices?.getUserMedia === "function");

  let status: MicrophoneCapabilityStatus = "available";
  if (!secure) {
    status = "insecure_context";
  } else if (!mediaApiReady) {
    status = "unsupported";
  }

  return {
    status,
    canCapture: status === "available",
    isSecureContext: secure,
    hasGetUserMedia: mediaApiReady,
  };
}

export function formatVoiceMicrophoneError(
  cause: unknown,
  locale: Locale = "zh-CN",
  assessment: MicrophoneCapabilityAssessment = assessMicrophoneCapability(),
): string {
  const isZh = locale === "zh-CN";
  if (assessment.status === "insecure_context") {
    return isZh
      ? "语音输入需要在 HTTPS 或本机 localhost 环境下启用，文本聊天不受影响。"
      : "Voice input needs HTTPS or localhost to access the microphone. Text messaging remains available.";
  }
  if (assessment.status === "unsupported") {
    return isZh
      ? "当前运行环境未提供麦克风采集接口，仍可正常使用文字聊天。"
      : "Microphone recording is unavailable in this environment. You can still send text messages.";
  }

  const errName = cause && typeof cause === "object" && "name" in cause ? String(cause.name) : "";
  const errMessage =
    cause && typeof cause === "object" && "message" in cause
      ? String(cause.message)
      : cause instanceof Error
        ? cause.message
        : "";
  if (errName === "NotAllowedError" || errName === "SecurityError") {
    return isZh
      ? "未获得麦克风访问授权，请在浏览器和系统隐私设置中开启后重试。"
      : "Microphone permission was denied. Enable access in browser and OS privacy settings, then retry.";
  }
  if (
    errName === "NotFoundError" ||
    errName === "DevicesNotFoundError" ||
    errName === "OverconstrainedError" ||
    /invalid constraint|no.*microphone|requested device not found/i.test(errMessage)
  ) {
    return isZh
      ? "没有找到可用的麦克风输入设备，请检查是否已连接麦克风。"
      : "No available microphone input device found. Please check that a microphone is connected.";
  }
  if (errName === "NotReadableError" || errName === "TrackStartError") {
    return isZh
      ? "麦克风正被其他应用占用或无法读取，请检查设备状态后重试。"
      : "Microphone is busy or could not be read. Check your audio device and try again.";
  }
  if (cause instanceof Error && cause.message) {
    return cause.message;
  }
  return isZh
    ? "打开麦克风失败，请确认设备连接和权限配置。"
    : "Failed to initialize the microphone. Verify your hardware and permission settings.";
}

async function hasAudioInputDevice(): Promise<boolean | null> {
  if (typeof navigator === "undefined" || typeof navigator.mediaDevices?.enumerateDevices !== "function") {
    return null;
  }
  try {
    const devices = await navigator.mediaDevices.enumerateDevices();
    return devices.some((device) => device.kind === "audioinput");
  } catch {
    return null;
  }
}

export async function openMicrophone(options?: {
  signal?: AbortSignal;
}): Promise<{ stream: MediaStream; usedFallback: boolean }> {
  options?.signal?.throwIfAborted();
  if (usesMacMicrophonePermission()) {
    const permission = await macMicrophonePermission(true);
    options?.signal?.throwIfAborted();
    if (permission === "denied") {
      throw new DOMException("Microphone access denied by macOS", "NotAllowedError");
    }
    if (permission !== "granted") {
      throw new Error("Could not verify macOS microphone access");
    }
  }
  const deviceId = preferredMicrophone();
  const voiceConstraints: MediaTrackConstraints = {
    ...(deviceId ? { deviceId: { exact: deviceId } } : {}),
    channelCount: 1,
    echoCancellation: true,
    noiseSuppression: true,
    autoGainControl: true,
  };

  let mediaStream: MediaStream;
  let usedFallback = false;
  try {
    mediaStream = await navigator.mediaDevices.getUserMedia({ audio: voiceConstraints });
  } catch (err) {
    const code = err && typeof err === "object" && "name" in err ? String(err.name) : "";
    if (code === "NotAllowedError" || code === "SecurityError" || (code === "NotFoundError" && !deviceId)) {
      throw err;
    }
    options?.signal?.throwIfAborted();
    usedFallback = true;
    try {
      mediaStream = await navigator.mediaDevices.getUserMedia({ audio: true });
    } catch (fallbackErr) {
      const hasMic = await hasAudioInputDevice();
      if (hasMic === false) {
        throw new DOMException("No microphone input device found", "NotFoundError");
      }
      throw fallbackErr;
    }
  }

  if (options?.signal?.aborted) {
    mediaStream.getTracks().forEach((track) => track.stop());
    options.signal.throwIfAborted();
  }
  return { stream: mediaStream, usedFallback };
}

export interface LiveVoiceAudioEvents {
  onFrame?: (frame: Uint8Array) => void;
  onPlaybackAck?: (generation: number, sequence: number) => void;
  onPlaybackStopped?: () => void;
  onPlaybackIdle?: () => void;
}

export interface PlaybackSourceHandle {
  stop: (when: number) => void;
  clearOnEnded: () => void;
}

export interface PlaybackBackend {
  currentTime: () => number;
  schedule: (samples: Float32Array, startAt: number, onEnded: () => void) => PlaybackSourceHandle;
}

interface QueuedPlaybackChunk {
  generation: number;
  sequence: number;
  samples: Float32Array;
  startSec: number;
  lengthSec: number;
  source: PlaybackSourceHandle;
  acknowledged: boolean;
}

interface BufferedHoldChunk {
  generation: number;
  sequence: number;
  samples: Float32Array;
}

export interface PlaybackSchedulerEvents {
  onPlaybackAck?: (generation: number, sequence: number) => void;
  onPlaybackStopped?: () => void;
  onPlaybackIdle?: () => void;
}

/**
 * Schedules decoded downlink audio frames on an AudioContext timeline,
 * supporting seamless pause/resume with sample-level tail slicing and
 * generation-based cancellation decoupled from microphone capture.
 */
export class PlaybackOutputScheduler {
  private cursorSec = 0;
  private activeQueue = new Set<QueuedPlaybackChunk>();
  private pausedFrames: BufferedHoldChunk[] = [];
  private pausedGeneration: number | null = null;
  private haltedGeneration = -1;
  private idleHandle: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;

  constructor(
    private readonly backend: PlaybackBackend,
    private readonly hooks: PlaybackSchedulerEvents = {},
    private readonly outputRate: number = VOICE_OUTPUT_SAMPLE_RATE,
    private readonly idleDelayMs: number = IDLE_DEBOUNCE_MS,
  ) {}

  get isHeld(): boolean {
    return this.pausedGeneration !== null;
  }

  get heldGeneration(): number | null {
    return this.pausedGeneration;
  }

  get stoppedGeneration(): number {
    return this.haltedGeneration;
  }

  get scheduledCount(): number {
    return this.activeQueue.size;
  }

  get heldCount(): number {
    return this.pausedFrames.length;
  }

  enqueueFrame(generation: number, sequence: number, pcmSamples: Float32Array): void {
    if (this.disposed || pcmSamples.length === 0 || generation <= this.haltedGeneration) {
      return;
    }

    if (this.pausedGeneration !== null) {
      if (generation < this.pausedGeneration) return;
      if (generation === this.pausedGeneration) {
        this.pausedFrames.push({ generation, sequence, samples: pcmSamples });
        return;
      }
      this.pausedGeneration = null;
      this.pausedFrames = [];
    }

    this.dispatchChunk(generation, sequence, pcmSamples);
  }

  hold(generation: number): boolean {
    if (this.disposed || generation <= this.haltedGeneration) return false;
    if (this.pausedGeneration === generation) return true;

    this.clearIdleHandle();
    const nowSec = this.backend.currentTime();
    const sorted = Array.from(this.activeQueue).sort((lhs, rhs) => lhs.sequence - rhs.sequence);
    const retained: BufferedHoldChunk[] = [];

    for (const chunk of sorted) {
      this.stopSourceSafely(chunk.source, nowSec);
      this.activeQueue.delete(chunk);

      if (chunk.generation !== generation) continue;

      const tail = this.extractUnplayedSamples(chunk, nowSec);
      if (tail) {
        retained.push({
          generation: chunk.generation,
          sequence: chunk.sequence,
          samples: tail,
        });
      } else {
        this.emitAck(chunk);
      }
    }

    const carried = this.pausedFrames.filter((entry) => entry.generation === generation);
    this.pausedFrames = [...retained, ...carried];
    this.pausedGeneration = generation;
    this.cursorSec = nowSec;
    return true;
  }

  resume(generation: number): boolean {
    if (
      this.disposed ||
      generation <= this.haltedGeneration ||
      this.pausedGeneration !== generation
    ) {
      return false;
    }

    const pending = this.pausedFrames.filter((entry) => entry.generation === generation);
    this.pausedFrames = [];
    this.pausedGeneration = null;
    this.cursorSec = this.backend.currentTime();

    for (const entry of pending) {
      this.dispatchChunk(entry.generation, entry.sequence, entry.samples);
    }
    if (pending.length === 0 && this.activeQueue.size === 0) {
      this.armIdleCheck();
    }
    return true;
  }

  stop(stoppedGeneration?: number): void {
    if (stoppedGeneration !== undefined && stoppedGeneration > this.haltedGeneration) {
      this.haltedGeneration = stoppedGeneration;
    }
    this.clearIdleHandle();
    const nowSec = this.backend.currentTime();
    for (const chunk of this.activeQueue) {
      this.stopSourceSafely(chunk.source, nowSec);
    }
    this.activeQueue.clear();
    this.pausedFrames = [];
    this.pausedGeneration = null;
    this.cursorSec = nowSec;
    this.hooks.onPlaybackStopped?.();
  }

  close(): void {
    this.disposed = true;
    this.stop();
  }

  private dispatchChunk(generation: number, sequence: number, samples: Float32Array): void {
    const earliest = this.backend.currentTime() + SCHEDULE_LEAD_SEC;
    if (this.cursorSec < earliest) {
      this.cursorSec = earliest;
    }
    const startSec = this.cursorSec;
    const lengthSec = samples.length / this.outputRate;
    this.cursorSec = startSec + lengthSec;
    this.clearIdleHandle();

    const chunk: QueuedPlaybackChunk = {
      generation,
      sequence,
      samples,
      startSec,
      lengthSec,
      source: { stop: () => undefined, clearOnEnded: () => undefined },
      acknowledged: false,
    };

    chunk.source = this.backend.schedule(samples, startSec, () => {
      if (!this.activeQueue.delete(chunk)) return;
      if (chunk.generation > this.haltedGeneration) {
        this.emitAck(chunk);
      }
      if (this.activeQueue.size === 0 && this.pausedGeneration === null) {
        this.armIdleCheck();
      }
    });
    this.activeQueue.add(chunk);
  }

  private extractUnplayedSamples(chunk: QueuedPlaybackChunk, nowSec: number): Float32Array | null {
    const finishSec = chunk.startSec + chunk.lengthSec;
    if (nowSec >= finishSec) return null;
    if (nowSec <= chunk.startSec) return chunk.samples;

    const consumed = Math.min(
      chunk.samples.length,
      Math.floor((nowSec - chunk.startSec) * this.outputRate),
    );
    const tail = chunk.samples.slice(consumed);
    return tail.length > 0 ? tail : null;
  }

  private emitAck(chunk: QueuedPlaybackChunk): void {
    if (chunk.acknowledged) return;
    chunk.acknowledged = true;
    this.hooks.onPlaybackAck?.(chunk.generation, chunk.sequence);
  }

  private stopSourceSafely(handle: PlaybackSourceHandle, atSec: number): void {
    handle.clearOnEnded();
    try {
      handle.stop(atSec);
    } catch {
      // Node may already have stopped naturally.
    }
  }

  private clearIdleHandle(): void {
    if (this.idleHandle !== null) {
      clearTimeout(this.idleHandle);
      this.idleHandle = null;
    }
  }

  private armIdleCheck(): void {
    this.clearIdleHandle();
    this.idleHandle = setTimeout(() => {
      this.idleHandle = null;
      if (!this.disposed && this.activeQueue.size === 0 && this.pausedGeneration === null) {
        this.hooks.onPlaybackIdle?.();
      }
    }, this.idleDelayMs);
  }
}

export class LiveVoiceAudio {
  private mediaStream: MediaStream | null = null;
  private audioCtx: AudioContext | null = null;
  private micNode: MediaStreamAudioSourceNode | null = null;
  private captureNode: AudioWorkletNode | ScriptProcessorNode | null = null;
  private silentSink: GainNode | null = null;
  private speakerGain: GainNode | null = null;
  private opusEncoder: OpusEncoderHandle | null = null;
  private opusDecoder: OpusDecoderHandle | null = null;
  private outputScheduler: PlaybackOutputScheduler | null = null;
  private pendingPcm: Float32Array<ArrayBufferLike> = new Float32Array(0);
  private uplinkSeq = 0;
  private micMuted = false;
  private outMuted = false;
  private uplinkEnabled = true;
  private isClosed = false;

  constructor(
    private readonly callbacks: LiveVoiceAudioEvents = {},
    private readonly locale: Locale = "zh-CN",
  ) {}

  get stoppedGeneration(): number {
    return this.outputScheduler?.stoppedGeneration ?? -1;
  }

  async start(): Promise<{ echoCancellation: boolean; sampleRate: number }> {
    if (this.audioCtx) {
      return { echoCancellation: true, sampleRate: this.audioCtx.sampleRate };
    }
    this.isClosed = false;

    const assessment = assessMicrophoneCapability();
    if (!assessment.canCapture) {
      throw new Error(formatVoiceMicrophoneError(null, this.locale, assessment));
    }

    let micResult: { stream: MediaStream; usedFallback: boolean };
    try {
      micResult = await openMicrophone();
    } catch (err) {
      throw new Error(formatVoiceMicrophoneError(err, this.locale, assessment));
    }
    this.mediaStream = micResult.stream;

    try {
      const ctx = new AudioContext({
        latencyHint: "interactive",
        sampleRate: VOICE_INPUT_SAMPLE_RATE,
      });
      this.audioCtx = ctx;

      const gain = ctx.createGain();
      gain.gain.value = this.outMuted ? 0 : 1;
      gain.connect(ctx.destination);
      this.speakerGain = gain;

      this.outputScheduler = new PlaybackOutputScheduler(
        this.createAudioBackend(ctx, gain),
        {
          onPlaybackAck: (gen, seq) => this.callbacks.onPlaybackAck?.(gen, seq),
          onPlaybackStopped: () => this.callbacks.onPlaybackStopped?.(),
          onPlaybackIdle: () => this.callbacks.onPlaybackIdle?.(),
        },
      );

      const muteSink = ctx.createGain();
      muteSink.gain.value = 0;
      muteSink.connect(ctx.destination);
      this.silentSink = muteSink;
      this.micNode = ctx.createMediaStreamSource(this.mediaStream);

      this.opusEncoder = await createEncoder({
        sampleRate: VOICE_INPUT_SAMPLE_RATE,
        channels: 1,
        frameSize: UPLINK_OPUS_FRAME_SAMPLES,
        application: Application.Voip,
        bitrate: 24_000,
        complexity: 5,
        signal: Signal.Voice,
      });
      this.opusDecoder = await createDecoder({
        sampleRate: VOICE_OUTPUT_SAMPLE_RATE,
        channels: 1,
        maxFrameSize: DOWNLINK_OPUS_FRAME_SAMPLES,
      });

      await ctx.resume();
      await this.attachCapturePipeline(ctx);

      const echoCancellation = this.mediaStream
        .getAudioTracks()
        .every((t) => t.getSettings().echoCancellation !== false);
      return { echoCancellation, sampleRate: ctx.sampleRate };
    } catch (err) {
      await this.close();
      throw err;
    }
  }

  setMicrophoneMuted(muted: boolean): void {
    this.micMuted = muted;
    const tracks = this.mediaStream?.getAudioTracks();
    if (tracks) {
      for (const track of tracks) {
        track.enabled = !muted;
      }
    }
  }

  setSpeakerMuted(muted: boolean): void {
    this.outMuted = muted;
    if (this.speakerGain) {
      this.speakerGain.gain.value = muted ? 0 : 1;
    }
  }

  setCaptureStreaming(enabled: boolean): void {
    this.uplinkEnabled = enabled;
    if (!enabled) {
      this.pendingPcm = new Float32Array(0);
    }
  }

  handleOutputFrame(bytes: Uint8Array): void {
    if (this.isClosed || !this.opusDecoder || !this.outputScheduler) return;
    const parsed = decodeVoiceFrame(bytes, "output");
    if (parsed.generation <= this.outputScheduler.stoppedGeneration) return;
    const decoded = this.opusDecoder.decode(parsed.payload, {
      frameSize: DOWNLINK_OPUS_FRAME_SAMPLES,
    });
    const floatPcm = int16ToFloat32(decoded);
    this.outputScheduler.enqueueFrame(parsed.generation, parsed.sequence, floatPcm);
  }

  holdPlayback(generation: number): boolean {
    return this.outputScheduler ? this.outputScheduler.hold(generation) : false;
  }

  resumePlayback(generation: number): boolean {
    return this.outputScheduler ? this.outputScheduler.resume(generation) : false;
  }

  stopPlayback(stoppedGeneration?: number): void {
    this.outputScheduler?.stop(stoppedGeneration);
  }

  async close(): Promise<void> {
    if (this.isClosed && !this.audioCtx && !this.mediaStream) return;
    this.isClosed = true;

    this.outputScheduler?.close();
    this.outputScheduler = null;

    this.captureNode?.disconnect();
    this.micNode?.disconnect();
    this.silentSink?.disconnect();
    this.speakerGain?.disconnect();

    this.mediaStream?.getTracks().forEach((track) => track.stop());
    this.opusEncoder?.free();
    this.opusDecoder?.free();

    const ctx = this.audioCtx;
    this.captureNode = null;
    this.micNode = null;
    this.silentSink = null;
    this.speakerGain = null;
    this.mediaStream = null;
    this.audioCtx = null;
    this.opusEncoder = null;
    this.opusDecoder = null;
    this.pendingPcm = new Float32Array(0);
    this.uplinkSeq = 0;

    if (ctx) {
      await ctx.close().catch(() => undefined);
    }
  }

  private createAudioBackend(ctx: AudioContext, destination: GainNode): PlaybackBackend {
    return {
      currentTime: () => ctx.currentTime,
      schedule: (samples, startAt, onEnded) => {
        const audioBuf = ctx.createBuffer(1, samples.length, VOICE_OUTPUT_SAMPLE_RATE);
        audioBuf.copyToChannel(samples as Float32Array<ArrayBuffer>, 0);
        const src = ctx.createBufferSource();
        src.buffer = audioBuf;
        src.connect(destination);
        src.onended = onEnded;
        src.start(startAt);
        return {
          stop: (when) => src.stop(when),
          clearOnEnded: () => {
            src.onended = null;
          },
        };
      },
    };
  }

  private async attachCapturePipeline(ctx: AudioContext): Promise<void> {
    const worklet = getWorkletInterface(ctx);
    if (worklet && typeof AudioWorkletNode === "function") {
      try {
        await this.wireWorkletCapture(ctx, worklet);
        return;
      } catch {
        // Fall through to legacy ScriptProcessorNode when worklet loading fails.
      }
    }
    this.wireLegacyScriptCapture(ctx);
  }

  private async wireWorkletCapture(ctx: AudioContext, worklet: AudioWorklet): Promise<void> {
    if (!this.micNode || !this.silentSink) {
      throw new Error("Voice capture graph is incomplete");
    }
    await worklet.addModule(getCaptureWorkletModuleUrl());
    const workletNode = new AudioWorkletNode(ctx, "botseat-voice-capture", {
      numberOfInputs: 1,
      numberOfOutputs: 1,
      outputChannelCount: [1],
    });
    workletNode.port.onmessage = (ev: MessageEvent<Float32Array>) => {
      this.ingestMicrophoneBlock(ev.data, ctx.sampleRate);
    };
    this.micNode.connect(workletNode);
    workletNode.connect(this.silentSink);
    this.captureNode = workletNode;
  }

  private wireLegacyScriptCapture(ctx: AudioContext): void {
    if (!this.micNode || !this.silentSink) {
      throw new Error("Voice capture graph is incomplete");
    }
    const scriptNode = ctx.createScriptProcessor(1024, 1, 1);
    scriptNode.onaudioprocess = (ev) => {
      this.ingestMicrophoneBlock(ev.inputBuffer.getChannelData(0), ctx.sampleRate);
    };
    this.micNode.connect(scriptNode);
    scriptNode.connect(this.silentSink);
    this.captureNode = scriptNode;
  }

  private ingestMicrophoneBlock(
    pcm: Float32Array<ArrayBufferLike>,
    sourceRate: number,
  ): void {
    if (this.isClosed || !this.opusEncoder) return;
    if (!this.uplinkEnabled) {
      if (this.pendingPcm.length > 0) {
        this.pendingPcm = new Float32Array(0);
      }
      return;
    }

    const resampled =
      sourceRate === VOICE_INPUT_SAMPLE_RATE
        ? pcm
        : linearResample(pcm, sourceRate, VOICE_INPUT_SAMPLE_RATE);
    const chunkToAppend = this.micMuted ? new Float32Array(resampled.length) : resampled;
    this.pendingPcm = concatFloat32(this.pendingPcm, chunkToAppend);

    while (this.pendingPcm.length >= UPLINK_OPUS_FRAME_SAMPLES) {
      const slice = this.pendingPcm.subarray(0, UPLINK_OPUS_FRAME_SAMPLES);
      const copy = new Float32Array(slice);
      this.pendingPcm = this.pendingPcm.slice(UPLINK_OPUS_FRAME_SAMPLES);

      const encoded = this.opusEncoder.encodeFloat(copy);
      this.callbacks.onFrame?.(
        encodeVoiceFrame({
          kind: "input",
          version: 1,
          generation: 0,
          sequence: this.uplinkSeq++,
          timestampMs: Math.round(performance.now()),
          payload: encoded,
        }),
      );
    }
  }
}

function int16ToFloat32(pcm: Int16Array): Float32Array {
  const out = new Float32Array(pcm.length);
  for (let i = 0; i < pcm.length; i += 1) {
    out[i] = pcm[i]! / INT16_SCALE;
  }
  return out;
}

function concatFloat32(
  head: Float32Array<ArrayBufferLike>,
  tail: Float32Array<ArrayBufferLike>,
): Float32Array<ArrayBufferLike> {
  const merged = new Float32Array(head.length + tail.length);
  merged.set(head, 0);
  merged.set(tail, head.length);
  return merged;
}

function linearResample(
  input: Float32Array<ArrayBufferLike>,
  fromRate: number,
  toRate: number,
): Float32Array<ArrayBufferLike> {
  if (input.length === 0 || fromRate === toRate) return input;
  const outLen = Math.max(1, Math.round((input.length * toRate) / fromRate));
  const out = new Float32Array(outLen);
  const ratio = fromRate / toRate;
  const maxIdx = input.length - 1;

  for (let i = 0; i < outLen; i += 1) {
    const srcPos = i * ratio;
    const lo = Math.min(maxIdx, Math.floor(srcPos));
    const hi = Math.min(maxIdx, lo + 1);
    const weight = srcPos - lo;
    out[i] = input[lo]! + (input[hi]! - input[lo]!) * weight;
  }
  return out;
}

function getWorkletInterface(ctx: AudioContext): AudioWorklet | undefined {
  return (ctx as unknown as { audioWorklet?: AudioWorklet }).audioWorklet;
}
