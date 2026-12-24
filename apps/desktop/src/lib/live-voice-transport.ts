import type {
  VoiceCapabilitiesView,
  VoiceFeature,
  VoiceInputMode,
  VoiceServerMessage,
  VoiceSessionTicketView,
  VoiceVadMode,
} from "./types";

export const VOICE_PROTOCOL_VERSION = 1 as const;
export const VOICE_PROTOCOL = "botseat-voice.v1" as const;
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

export interface VoiceFrame {
  kind: "input" | "output";
  version: 1;
  generation: number;
  sequence: number;
  timestampMs: number;
  payload: Uint8Array;
}

export function encodeVoiceFrame(frame: VoiceFrame): Uint8Array {
  if (frame.payload.byteLength > VOICE_MAX_OPUS_PACKET_BYTES) {
    throw new Error("Opus packet is too large");
  }
  const result = new Uint8Array(VOICE_FRAME_HEADER_BYTES + frame.payload.byteLength);
  const view = new DataView(result.buffer);
  view.setUint16(0, 0x4f56);
  view.setUint8(2, frame.version);
  view.setUint8(3, frame.kind === "input" ? 1 : 2);
  view.setUint32(4, frame.generation >>> 0);
  view.setUint32(8, frame.sequence >>> 0);
  view.setUint32(12, frame.timestampMs >>> 0);
  view.setUint16(16, frame.payload.byteLength);
  result.set(frame.payload, VOICE_FRAME_HEADER_BYTES);
  return result;
}

export function decodeVoiceFrame(bytes: Uint8Array, expectedKind?: VoiceFrame["kind"]): VoiceFrame {
  if (bytes.byteLength < VOICE_FRAME_HEADER_BYTES || bytes.byteLength > VOICE_MAX_FRAME_BYTES) {
    throw new Error("Voice frame length is invalid");
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (view.getUint16(0) !== 0x4f56 || view.getUint8(2) !== VOICE_PROTOCOL_VERSION) {
    throw new Error("Voice frame header is invalid");
  }
  const kindValue = view.getUint8(3);
  const kind = kindValue === 1 ? "input" : kindValue === 2 ? "output" : null;
  if (!kind || (expectedKind && kind !== expectedKind)) {
    throw new Error("Voice frame direction is invalid");
  }
  const payloadLength = view.getUint16(16);
  if (
    payloadLength > VOICE_MAX_OPUS_PACKET_BYTES ||
    payloadLength + VOICE_FRAME_HEADER_BYTES !== bytes.byteLength
  ) {
    throw new Error("Voice frame payload length is invalid");
  }
  return {
    kind,
    version: 1,
    generation: view.getUint32(4),
    sequence: view.getUint32(8),
    timestampMs: view.getUint32(12),
    payload: bytes.slice(VOICE_FRAME_HEADER_BYTES),
  };
}

export const CLIENT_VOICE_FEATURES: readonly VoiceFeature[] = [
  "splitSpeech",
  "pauseOutput",
  "pushToTalk",
  "managedModels",
];

export const VOICE_INPUT_MODE_STORAGE_KEY = "botseat:voice-input-mode";
export const VOICE_INPUT_MODE_CHANGE_EVENT = "botseat:voice-input-mode-change";

export function readVoiceInputModePreference(): VoiceInputMode {
  try {
    const raw = localStorage.getItem(VOICE_INPUT_MODE_STORAGE_KEY);
    return raw === "hold" || raw === "push_to_talk" ? "hold" : "open";
  } catch {
    return "open";
  }
}

export function writeVoiceInputModePreference(mode: VoiceInputMode): void {
  try {
    localStorage.setItem(VOICE_INPUT_MODE_STORAGE_KEY, mode);
    if (typeof window !== "undefined") {
      window.dispatchEvent(new Event(VOICE_INPUT_MODE_CHANGE_EVENT));
    }
  } catch {
    /* Storage may be unavailable in restricted contexts. */
  }
}

export function subscribeVoiceInputModePreference(listener: () => void): () => void {
  if (typeof window === "undefined") return () => {};
  const onStorage = (event: StorageEvent) => {
    if (event.key === VOICE_INPUT_MODE_STORAGE_KEY || event.key === null) listener();
  };
  window.addEventListener(VOICE_INPUT_MODE_CHANGE_EVENT, listener);
  window.addEventListener("storage", onStorage);
  return () => {
    window.removeEventListener(VOICE_INPUT_MODE_CHANGE_EVENT, listener);
    window.removeEventListener("storage", onStorage);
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
  const features = options?.features
    ? [...options.features]
    : options?.capabilities
      ? [...CLIENT_VOICE_FEATURES]
      : undefined;
  if (features && options?.screenControl && !features.includes("screenControl")) {
    features.push("screenControl");
  }
  if (!features || features.length === 0) {
    return { type: "hello", echoCancellation };
  }
  return {
    type: "hello",
    echoCancellation,
    features,
    ...(options?.inputMode ? { inputMode: options.inputMode } : {}),
  };
}

export function parseReadyNegotiation(
  message: Extract<VoiceServerMessage, { type: "ready" }>,
): VoiceNegotiationState {
  const known = new Set<string>([...CLIENT_VOICE_FEATURES, "screenControl"]);
  const features = (message.features ?? []).filter((item): item is VoiceFeature => known.has(item));
  const supportsPtt = features.includes("pushToTalk");
  const inputMode: VoiceInputMode = supportsPtt && message.inputMode === "hold" ? "hold" : "open";
  return {
    features,
    inputMode,
    vadMode: message.vadMode ?? null,
    vadFallbackReason: message.vadFallbackReason ?? null,
  };
}

export interface PttSnapshot {
  negotiated: boolean;
  inputMode: VoiceInputMode;
  activePressId: string | null;
  pressing: boolean;
}

/**
 * Pure push-to-talk lifecycle guard ensuring unique pressIds, deduplicating
 * repeated press/release/cancel events, and preventing stuck recordings on blur.
 */
export class PttController {
  private negotiated = false;
  private inputMode: VoiceInputMode = "open";
  private activePressId: string | null = null;
  private pressCounter = 0;

  constructor(private readonly createId: () => string = defaultPressId) {}

  configure(options: { negotiated: boolean; inputMode: VoiceInputMode }): void {
    this.negotiated = options.negotiated;
    this.inputMode = options.negotiated ? options.inputMode : "open";
    if (this.inputMode !== "hold") {
      this.activePressId = null;
    }
  }

  setInputMode(mode: VoiceInputMode): void {
    this.inputMode = this.negotiated ? mode : "open";
    if (this.inputMode !== "hold") {
      this.activePressId = null;
    }
  }

  startPress(): string | null {
    if (!this.negotiated || this.inputMode !== "hold" || this.activePressId !== null) {
      return null;
    }
    this.pressCounter += 1;
    const pressId = `ptt-${this.pressCounter}-${this.createId()}`;
    this.activePressId = pressId;
    return pressId;
  }

  endPress(expectedPressId?: string): string | null {
    if (this.activePressId === null) return null;
    if (expectedPressId !== undefined && expectedPressId !== this.activePressId) return null;
    const pressId = this.activePressId;
    this.activePressId = null;
    return pressId;
  }

  cancelPress(expectedPressId?: string): string | null {
    if (this.activePressId === null) return null;
    if (expectedPressId !== undefined && expectedPressId !== this.activePressId) return null;
    const pressId = this.activePressId;
    this.activePressId = null;
    return pressId;
  }

  shouldSendUplinkFrame(microphoneMuted: boolean): boolean {
    if (microphoneMuted) return false;
    if (this.inputMode === "hold") {
      return this.negotiated && this.activePressId !== null;
    }
    return true;
  }

  reset(): void {
    this.negotiated = false;
    this.inputMode = "open";
    this.activePressId = null;
  }

  getSnapshot(): PttSnapshot {
    return {
      negotiated: this.negotiated,
      inputMode: this.inputMode,
      activePressId: this.activePressId,
      pressing: this.activePressId !== null,
    };
  }
}

function defaultPressId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID().slice(0, 8);
  }
  return Math.random().toString(36).slice(2, 10);
}

export interface LiveVoiceTransportEvents {
  onControl?: (message: VoiceServerMessage) => void;
  onAudio?: (frame: Uint8Array) => void;
  onClose?: (event: CloseEvent) => void;
  onError?: (error: unknown) => void;
  createSocket?: (url: string, protocols: string[]) => WebSocket;
}

export class LiveVoiceTransport {
  private socket: WebSocket | null = null;
  private stopped = false;
  private clientSequence = 1;
  private stoppedGeneration = -1;
  private negotiation: VoiceNegotiationState | null = null;

  constructor(
    private readonly socketUrl: string,
    private readonly ticket: VoiceSessionTicketView,
    private readonly events: LiveVoiceTransportEvents = {},
  ) {}

  get negotiatedState(): VoiceNegotiationState | null {
    return this.negotiation;
  }

  get lastStoppedGeneration(): number {
    return this.stoppedGeneration;
  }

  connect(): Promise<void> {
    this.stopped = false;
    this.negotiation = null;
    return new Promise((resolve, reject) => {
      let settled = false;
      const socket = this.events.createSocket
        ? this.events.createSocket(this.socketUrl, [...this.ticket.protocols])
        : new WebSocket(this.socketUrl, [...this.ticket.protocols]);
      socket.binaryType = "arraybuffer";
      socket.onopen = () => {
        settled = true;
        resolve();
      };
      socket.onerror = (event) => {
        this.events.onError?.(event);
        if (!settled) {
          settled = true;
          reject(new Error("Voice WebSocket connection failed"));
        }
      };
      socket.onclose = (event) => this.events.onClose?.(event);
      socket.onmessage = (event) => {
        if (typeof event.data === "string") {
          try {
            const message = JSON.parse(event.data) as VoiceServerMessage;
            if (message.type === "ready") {
              this.negotiation = parseReadyNegotiation(message);
            } else if (message.type === "input.mode_ack" && this.negotiation && message.accepted) {
              this.negotiation = { ...this.negotiation, inputMode: message.mode };
            } else if (message.type === "audio.stopped" || message.type === "barge_in") {
              this.stoppedGeneration = Math.max(this.stoppedGeneration, message.generation);
            }
            this.events.onControl?.(message);
          } catch (error) {
            this.events.onError?.(error);
          }
          return;
        }
        const bytes = new Uint8Array(event.data as ArrayBuffer);
        if (bytes.byteLength >= 12) {
          const generation = new DataView(
            bytes.buffer,
            bytes.byteOffset,
            bytes.byteLength,
          ).getUint32(4);
          if (generation <= this.stoppedGeneration) return;
        }
        this.events.onAudio?.(bytes);
      };
      this.socket = socket;
    });
  }

  hello(echoCancellation: boolean, options?: VoiceHelloOptions): void {
    this.control(buildHelloPayload(echoCancellation, options));
  }

  ready(): void {
    this.control({ type: "client_ready" });
  }

  acknowledge(generation: number, frameSequence: number): void {
    this.control({ type: "playback.ack", generation, frameSequence });
  }

  setScreenControl(enabled: boolean, machineId?: string): void {
    if (!this.negotiation?.features.includes("screenControl") || this.stopped) return;
    this.control({
      type: "screen_control.set",
      enabled,
      ...(machineId ? { machineId } : {}),
    });
  }

  setInputMode(mode: VoiceInputMode): void {
    this.control({ type: "input.mode", mode });
  }

  pttStart(pressId: string): void {
    this.control({ type: "ptt.start", pressId });
  }

  pttEnd(pressId: string): void {
    this.control({ type: "ptt.end", pressId });
  }

  pttCancel(pressId: string): void {
    this.control({ type: "ptt.cancel", pressId });
  }

  cancelTurn(turnId?: string): void {
    this.control({ type: "cancel_turn", ...(turnId ? { turnId } : {}) });
  }

  ping(): void {
    this.control({ type: "ping" });
  }

  stop(): void {
    this.stopped = true;
    this.control({ type: "stop" });
    this.socket?.close(1000, "Voice session stopped");
  }

  sendFrame(frame: Uint8Array): void {
    if (this.negotiation && !this.stopped && this.socket?.readyState === WebSocket.OPEN) {
      this.socket.send(frame);
    }
  }

  private control(message: Record<string, unknown>): void {
    if (this.socket?.readyState !== WebSocket.OPEN) return;
    this.socket.send(
      JSON.stringify({
        ...message,
        version: VOICE_PROTOCOL_VERSION,
        sessionId: this.ticket.id,
        sequence: this.clientSequence++,
      }),
    );
  }
}
