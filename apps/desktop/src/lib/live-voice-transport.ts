import type {
  VoiceCapabilitiesView,
  VoiceFeature,
  VoiceInputMode,
  VoiceServerMessage,
  VoiceSessionTicketView,
  VoiceVadMode,
} from "./types";

export const VOICE_PROTOCOL = "botseat-voice.v1" as const;
export const VOICE_PROTOCOL_VERSION = 1 as const;
export const VOICE_FRAME_HEADER_BYTES = 18 as const;
export const VOICE_MAX_FRAME_BYTES = 1500 as const;
export const VOICE_MAX_OPUS_PACKET_BYTES = 1275 as const;
export const VOICE_INPUT_SAMPLE_RATE = 48_000 as const;
export const VOICE_OUTPUT_SAMPLE_RATE = 24_000 as const;
export const VOICE_FRAME_MS = 20 as const;
export const VOICE_DEFAULT_END_SILENCE_MS = 650 as const;
export const VOICE_MIN_END_SILENCE_MS = 300 as const;
export const VOICE_MAX_END_SILENCE_MS = 5_000 as const;
export const VOICE_END_SILENCE_PRESETS = {
  fast: 500,
  natural: 900,
  relaxed: 1_500,
  deep: 2_500,
} as const;

const FRAME_MAGIC = 0x4f56;
const DIRECTION_UPLINK = 1;
const DIRECTION_DOWNLINK = 2;

const HDR_MAGIC = 0;
const HDR_VERSION = 2;
const HDR_DIRECTION = 3;
const HDR_GENERATION = 4;
const HDR_SEQUENCE = 8;
const HDR_TIMESTAMP = 12;
const HDR_PAYLOAD_LEN = 16;

export interface VoiceFrame {
  kind: "input" | "output";
  version: 1;
  generation: number;
  sequence: number;
  timestampMs: number;
  payload: Uint8Array;
}

export function encodeVoiceFrame(frame: VoiceFrame): Uint8Array {
  const payloadSize = frame.payload.byteLength;
  if (payloadSize > VOICE_MAX_OPUS_PACKET_BYTES) {
    throw new Error("Opus packet exceeds maximum allowed size");
  }
  const buffer = new Uint8Array(VOICE_FRAME_HEADER_BYTES + payloadSize);
  const header = new DataView(buffer.buffer);
  header.setUint16(HDR_MAGIC, FRAME_MAGIC);
  header.setUint8(HDR_VERSION, frame.version);
  header.setUint8(HDR_DIRECTION, frame.kind === "input" ? DIRECTION_UPLINK : DIRECTION_DOWNLINK);
  header.setUint32(HDR_GENERATION, frame.generation >>> 0);
  header.setUint32(HDR_SEQUENCE, frame.sequence >>> 0);
  header.setUint32(HDR_TIMESTAMP, frame.timestampMs >>> 0);
  header.setUint16(HDR_PAYLOAD_LEN, payloadSize);
  buffer.set(frame.payload, VOICE_FRAME_HEADER_BYTES);
  return buffer;
}

export function decodeVoiceFrame(bytes: Uint8Array, expectedKind?: VoiceFrame["kind"]): VoiceFrame {
  const totalBytes = bytes.byteLength;
  if (totalBytes < VOICE_FRAME_HEADER_BYTES || totalBytes > VOICE_MAX_FRAME_BYTES) {
    throw new Error("Voice frame size out of bounds");
  }
  const header = new DataView(bytes.buffer, bytes.byteOffset, totalBytes);
  if (header.getUint16(HDR_MAGIC) !== FRAME_MAGIC || header.getUint8(HDR_VERSION) !== VOICE_PROTOCOL_VERSION) {
    throw new Error("Unrecognized voice frame header");
  }

  const rawDir = header.getUint8(HDR_DIRECTION);
  const direction: VoiceFrame["kind"] | null =
    rawDir === DIRECTION_UPLINK ? "input" : rawDir === DIRECTION_DOWNLINK ? "output" : null;
  if (!direction || (expectedKind && direction !== expectedKind)) {
    throw new Error("Unexpected voice frame direction");
  }

  const payloadSize = header.getUint16(HDR_PAYLOAD_LEN);
  if (
    payloadSize > VOICE_MAX_OPUS_PACKET_BYTES ||
    VOICE_FRAME_HEADER_BYTES + payloadSize !== totalBytes
  ) {
    throw new Error("Voice frame payload size mismatch");
  }

  return {
    kind: direction,
    version: 1,
    generation: header.getUint32(HDR_GENERATION),
    sequence: header.getUint32(HDR_SEQUENCE),
    timestampMs: header.getUint32(HDR_TIMESTAMP),
    payload: bytes.slice(VOICE_FRAME_HEADER_BYTES),
  };
}

export const CLIENT_VOICE_FEATURES: readonly VoiceFeature[] = [
  "splitSpeech",
  "pauseOutput",
  "pushToTalk",
  "managedModels",
];

const RECOGNIZED_VOICE_FEATURES: ReadonlySet<string> = new Set<string>([
  ...CLIENT_VOICE_FEATURES,
  "screenControl",
]);

export const VOICE_INPUT_MODE_STORAGE_KEY = "botseat:voice-input-mode";
export const VOICE_INPUT_MODE_CHANGE_EVENT = "botseat:voice-input-mode-change";

export function readVoiceInputModePreference(): VoiceInputMode {
  try {
    const stored = localStorage.getItem(VOICE_INPUT_MODE_STORAGE_KEY);
    if (stored === "hold" || stored === "push_to_talk") return "hold";
  } catch {
    // Ignore storage access errors in locked-down environments.
  }
  return "open";
}

export function writeVoiceInputModePreference(mode: VoiceInputMode): void {
  try {
    localStorage.setItem(VOICE_INPUT_MODE_STORAGE_KEY, mode);
    if (typeof window !== "undefined") {
      window.dispatchEvent(new Event(VOICE_INPUT_MODE_CHANGE_EVENT));
    }
  } catch {
    // Storage writes can fail in sandboxed webviews.
  }
}

export function subscribeVoiceInputModePreference(onChange: () => void): () => void {
  if (typeof window === "undefined") return () => undefined;
  const handleCrossTab = (ev: StorageEvent) => {
    if (ev.key === null || ev.key === VOICE_INPUT_MODE_STORAGE_KEY) {
      onChange();
    }
  };
  window.addEventListener(VOICE_INPUT_MODE_CHANGE_EVENT, onChange);
  window.addEventListener("storage", handleCrossTab);
  return () => {
    window.removeEventListener(VOICE_INPUT_MODE_CHANGE_EVENT, onChange);
    window.removeEventListener("storage", handleCrossTab);
  };
}

export interface VoiceHelloOptions {
  capabilities?: VoiceCapabilitiesView | null;
  features?: readonly VoiceFeature[];
  screenControl?: boolean;
  inputMode?: VoiceInputMode;
}

export interface VoiceNegotiationState {
  features: VoiceFeature[];
  inputMode: VoiceInputMode;
  vadMode: VoiceVadMode | null;
  vadFallbackReason: string | null;
}

export function buildHelloPayload(
  echoCancellation: boolean,
  options?: VoiceHelloOptions,
): {
  type: "hello";
  echoCancellation: boolean;
  features?: VoiceFeature[];
  inputMode?: VoiceInputMode;
} {
  let advertised: VoiceFeature[] | undefined;
  if (options?.features) {
    advertised = [...options.features];
  } else if (options?.capabilities) {
    advertised = [...CLIENT_VOICE_FEATURES];
  }

  if (advertised && options?.screenControl && !advertised.includes("screenControl")) {
    advertised.push("screenControl");
  }

  const base = { type: "hello" as const, echoCancellation };
  if (!advertised || advertised.length === 0) {
    return base;
  }

  return options?.inputMode
    ? { ...base, features: advertised, inputMode: options.inputMode }
    : { ...base, features: advertised };
}

export function parseReadyNegotiation(
  readyMsg: Extract<VoiceServerMessage, { type: "ready" }>,
): VoiceNegotiationState {
  const accepted: VoiceFeature[] = [];
  for (const flag of readyMsg.features ?? []) {
    if (RECOGNIZED_VOICE_FEATURES.has(flag)) {
      accepted.push(flag as VoiceFeature);
    }
  }
  const hasHoldSupport = accepted.includes("pushToTalk");
  const resolvedMode: VoiceInputMode =
    hasHoldSupport && readyMsg.inputMode === "hold" ? "hold" : "open";

  return {
    features: accepted,
    inputMode: resolvedMode,
    vadMode: readyMsg.vadMode ?? null,
    vadFallbackReason: readyMsg.vadFallbackReason ?? null,
  };
}

export interface PttSnapshot {
  negotiated: boolean;
  inputMode: VoiceInputMode;
  activePressId: string | null;
  pressing: boolean;
}

/**
 * Tracks push-to-talk press sessions so each hold gets a unique identifier,
 * duplicate key/pointer transitions are ignored, and focus loss never leaves
 * uplink audio latched open.
 */
export class PttController {
  private pttReady = false;
  private mode: VoiceInputMode = "open";
  private currentPressId: string | null = null;
  private counter = 0;

  constructor(private readonly idFactory: () => string = generatePressToken) {}

  configure(settings: { negotiated: boolean; inputMode: VoiceInputMode }): void {
    this.pttReady = settings.negotiated;
    this.mode = settings.negotiated ? settings.inputMode : "open";
    if (this.mode !== "hold") {
      this.currentPressId = null;
    }
  }

  setInputMode(nextMode: VoiceInputMode): void {
    this.mode = this.pttReady ? nextMode : "open";
    if (this.mode !== "hold") {
      this.currentPressId = null;
    }
  }

  startPress(): string | null {
    if (!this.pttReady || this.mode !== "hold" || this.currentPressId !== null) {
      return null;
    }
    this.counter += 1;
    const token = `ptt-${this.counter}-${this.idFactory()}`;
    this.currentPressId = token;
    return token;
  }

  endPress(expectedPressId?: string): string | null {
    return this.clearActivePress(expectedPressId);
  }

  cancelPress(expectedPressId?: string): string | null {
    return this.clearActivePress(expectedPressId);
  }

  shouldSendUplinkFrame(microphoneMuted: boolean): boolean {
    if (microphoneMuted) return false;
    if (this.mode !== "hold") return true;
    return this.pttReady && this.currentPressId !== null;
  }

  reset(): void {
    this.pttReady = false;
    this.mode = "open";
    this.currentPressId = null;
  }

  getSnapshot(): PttSnapshot {
    return {
      negotiated: this.pttReady,
      inputMode: this.mode,
      activePressId: this.currentPressId,
      pressing: this.currentPressId !== null,
    };
  }

  private clearActivePress(expectedId?: string): string | null {
    const active = this.currentPressId;
    if (active === null) return null;
    if (expectedId !== undefined && expectedId !== active) return null;
    this.currentPressId = null;
    return active;
  }
}

function generatePressToken(): string {
  const hasRandomUuid =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function";
  return hasRandomUuid
    ? crypto.randomUUID().slice(0, 8)
    : Math.random().toString(36).slice(2, 10);
}

export interface LiveVoiceTransportEvents {
  onControl?: (message: VoiceServerMessage) => void;
  onAudio?: (frame: Uint8Array) => void;
  onClose?: (event: CloseEvent) => void;
  onError?: (error: unknown) => void;
  createSocket?: (url: string, protocols: string[]) => WebSocket;
}

export class LiveVoiceTransport {
  private ws: WebSocket | null = null;
  private terminated = false;
  private outboundSeq = 1;
  private haltedGeneration = -1;
  private negotiated: VoiceNegotiationState | null = null;

  constructor(
    private readonly socketUrl: string,
    private readonly ticket: VoiceSessionTicketView,
    private readonly callbacks: LiveVoiceTransportEvents = {},
  ) {}

  get negotiatedState(): VoiceNegotiationState | null {
    return this.negotiated;
  }

  get lastStoppedGeneration(): number {
    return this.haltedGeneration;
  }

  connect(): Promise<void> {
    this.terminated = false;
    this.negotiated = null;

    return new Promise((resolve, reject) => {
      let resolvedOrRejected = false;
      const factory = this.callbacks.createSocket;
      const ws = factory
        ? factory(this.socketUrl, [...this.ticket.protocols])
        : new WebSocket(this.socketUrl, [...this.ticket.protocols]);
      ws.binaryType = "arraybuffer";

      ws.onopen = () => {
        resolvedOrRejected = true;
        resolve();
      };
      ws.onerror = (ev) => {
        this.callbacks.onError?.(ev);
        if (!resolvedOrRejected) {
          resolvedOrRejected = true;
          reject(new Error("Voice WebSocket connection failed"));
        }
      };
      ws.onclose = (ev) => this.callbacks.onClose?.(ev);
      ws.onmessage = (ev) => this.handleIncoming(ev);

      this.ws = ws;
    });
  }

  hello(echoCancellation: boolean, options?: VoiceHelloOptions): void {
    this.sendControl(buildHelloPayload(echoCancellation, options));
  }

  ready(): void {
    this.sendControl({ type: "client_ready" });
  }

  acknowledge(generation: number, frameSequence: number): void {
    this.sendControl({ type: "playback.ack", generation, frameSequence });
  }

  setScreenControl(enabled: boolean, machineId?: string): void {
    if (this.terminated || !this.negotiated?.features.includes("screenControl")) {
      return;
    }
    this.sendControl(
      machineId
        ? { type: "screen_control.set", enabled, machineId }
        : { type: "screen_control.set", enabled },
    );
  }

  setInputMode(mode: VoiceInputMode): void {
    this.sendControl({ type: "input.mode", mode });
  }

  pttStart(pressId: string): void {
    this.sendControl({ type: "ptt.start", pressId });
  }

  pttEnd(pressId: string): void {
    this.sendControl({ type: "ptt.end", pressId });
  }

  pttCancel(pressId: string): void {
    this.sendControl({ type: "ptt.cancel", pressId });
  }

  cancelTurn(turnId?: string): void {
    this.sendControl(turnId ? { type: "cancel_turn", turnId } : { type: "cancel_turn" });
  }

  ping(): void {
    this.sendControl({ type: "ping" });
  }

  stop(): void {
    this.terminated = true;
    this.sendControl({ type: "stop" });
    this.ws?.close(1000, "Voice session stopped");
  }

  sendFrame(frame: Uint8Array): void {
    if (!this.negotiated || this.terminated) return;
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(frame);
    }
  }

  private handleIncoming(event: MessageEvent): void {
    if (typeof event.data === "string") {
      this.dispatchControlText(event.data);
      return;
    }
    const packet = new Uint8Array(event.data as ArrayBuffer);
    if (packet.byteLength >= HDR_GENERATION + 4) {
      const gen = new DataView(packet.buffer, packet.byteOffset, packet.byteLength).getUint32(
        HDR_GENERATION,
      );
      if (gen <= this.haltedGeneration) return;
    }
    this.callbacks.onAudio?.(packet);
  }

  private dispatchControlText(rawJson: string): void {
    let parsed: VoiceServerMessage;
    try {
      parsed = JSON.parse(rawJson) as VoiceServerMessage;
    } catch (err) {
      this.callbacks.onError?.(err);
      return;
    }

    switch (parsed.type) {
      case "ready":
        this.negotiated = parseReadyNegotiation(parsed);
        break;
      case "input.mode_ack":
        if (this.negotiated && parsed.accepted) {
          this.negotiated = { ...this.negotiated, inputMode: parsed.mode };
        }
        break;
      case "audio.stopped":
      case "barge_in":
        if (parsed.generation > this.haltedGeneration) {
          this.haltedGeneration = parsed.generation;
        }
        break;
      default:
        break;
    }

    this.callbacks.onControl?.(parsed);
  }

  private sendControl(body: Record<string, unknown>): void {
    if (this.ws?.readyState !== WebSocket.OPEN) return;
    const envelope = {
      ...body,
      version: VOICE_PROTOCOL_VERSION,
      sessionId: this.ticket.id,
      sequence: this.outboundSeq++,
    };
    this.ws.send(JSON.stringify(envelope));
  }
}
