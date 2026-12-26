import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ArrowUp, Camera, Crop, Loader2, Mic, Square, X } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ChangeEvent,
  type KeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { isRobotPaletteColor, robotPalette } from "../../components/brand/robotLooks";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import { detectPreferredAudioFormat } from "../../lib/audio-recorder";
import { openMicrophone } from "../../lib/live-voice-audio";
import type { Locale } from "../../lib/theme";
import { BotPicker, ScreenBotBotAvatar } from "./BotPicker";
import {
  EMPTY_EDIT_STATE,
  hasEffectiveEdits,
  type ExportedEditedImage,
  type ScreenBotEditState,
} from "./image-editor-engine";
import { Mascot, type MascotHandle } from "./Mascot";
import { ScreenBotImageEditor } from "./ScreenBotImageEditor";
import { canDeriveShot, deriveShot, type ShotDerivativeBlobs } from "./shot-derivatives";
import {
  clamp,
  easeInCubic,
  follow,
  lerp,
  lerpRect,
  prefersReducedMotion,
  smooth,
  softClamp,
  spring,
  timeline,
  window01,
  type Rect,
} from "./motion";

export interface ScreenBotRosterBotView {
  id: string;
  name: string;
  title?: string | null;
  isPrimary?: boolean;
  icon?: string | null;
  color?: string | null;
  avatarDataUrl?: string | null;
}

export interface ScreenBotShotView {
  shotId: string;
  accountEpoch: number;
  previewDataUrl: string;
  width: number;
  height: number;
  offsetX?: number;
  offsetY?: number;
  workArea?: Rect;
  draft: string;
  selectedBotId: string | null;
  locale: Locale;
  appearance: string;
  bots: ScreenBotRosterBotView[];
}

export interface ScreenBotOverlayProps {
  /** Optional initial shot for isolated tests/previews; live Tauri window pulls + listens. */
  initialShot?: ScreenBotShotView | null;
  onSend?: (payload: {
    shotId: string;
    botId: string;
    content: string;
    editedImageBase64?: string;
    editedMimeType?: "image/png" | "image/jpeg";
  }) => Promise<void> | void;
  onClose?: (shotId: string) => void;
  onRecapture?: () => void;
  onOpenChat?: (botId: string) => void;
  onTranscribe?: (payload: {
    shotId: string;
    requestId: string;
    mimeType: string;
    audioBase64: string;
  }) => Promise<void> | void;
}

type Phase = "idle" | "intro" | "compose" | "editing" | "sending" | "sent" | "closing";
type SendOutcome = { ok: true } | { ok: false; error: string };

interface LoadedShot {
  view: ScreenBotShotView;
  url: string;
  thumb: string;
  texture: string;
  frame: Rect;
  aspect: number;
  workArea: Rect;
}

const CARD_WIDTH = 452;
const MASCOT = 58;
const PERCH_RIGHT = 30;
const PERCH_SHOWN = 0.77;
const HAND = 13;
const POSITION_KEY = "botseat:screenbot:position";
const BOT_KEY = "botseat:screenbot:bot";
const SENT_PILL_MS = 2_600;
const SPARKS = 9;
const MAX_TEXT = 100_000;
const INPUT_MIN = 22;
const INPUT_MAX = 220;
const COLLAPSE_MS = 300;
const HANDOVER_MS = 60;

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function readStorage(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function writeStorage(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Convenience persistence only.
  }
}

function formatOverlayError(err: unknown, fallback: string): string {
  if (typeof err === "string" && err.trim()) return err;
  if (err instanceof Error && err.message.trim()) return err.message;
  if (err && typeof err === "object") {
    const rec = err as Record<string, unknown>;
    if (typeof rec.message === "string" && rec.message.trim()) return rec.message;
    if (typeof rec.code === "string" && rec.code.trim()) return rec.code;
  }
  return fallback;
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function insertDictation(value: string, start: number, end: number, spoken: string) {
  const words = spoken.trim();
  if (!words) return { value, caret: end };
  const before = value.slice(0, start);
  const after = value.slice(end);
  const lead = before && !/\s$/.test(before) ? " " : "";
  const trail = after && !/^[\s.,!?;:]/.test(after) ? " " : "";
  const inserted = `${lead}${words}${trail}`;
  return {
    value: `${before}${inserted}${after}`,
    caret: before.length + lead.length + words.length,
  };
}

function resolveBotAccent(color?: string | null): string | undefined {
  if (!color) return undefined;
  if (isRobotPaletteColor(color)) return robotPalette(color)[1];
  if (/^(#|rgb|hsl|oklch)/i.test(color.trim())) return color.trim();
  return undefined;
}

const center = (rect: Rect) => ({ x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 });
const toRect = (box: DOMRect): Rect => ({
  x: box.left,
  y: box.top,
  width: box.width,
  height: box.height,
});
const inflate = (rect: Rect, by: number): Rect => ({
  x: rect.x - by,
  y: rect.y - by,
  width: rect.width + by * 2,
  height: rect.height + by * 2,
});
const fitInside = (rect: Rect, scale: number, lift = 0): Rect => {
  const width = rect.width * scale;
  const height = rect.height * scale;
  return {
    x: rect.x + (rect.width - width) / 2,
    y: rect.y + (rect.height - height) / 2 - lift,
    width,
    height,
  };
};

let derivativeWorker: Worker | null | undefined;
let derivativeRequestId = 0;

/** One long-lived worker builds every shot's texture and thumbnail off the main thread. */
function shotDerivativeWorker(): Worker | null {
  if (derivativeWorker !== undefined) return derivativeWorker;
  try {
    derivativeWorker =
      typeof Worker === "function"
        ? new Worker(new URL("./shot-derivatives.worker.ts", import.meta.url), { type: "module" })
        : null;
  } catch {
    derivativeWorker = null;
  }
  return derivativeWorker;
}

function deriveInWorker(dataUrl: string, pixelWidth: number): Promise<ShotDerivativeBlobs> {
  const worker = shotDerivativeWorker();
  if (!worker) return Promise.reject(new Error("ScreenBot derivative worker unavailable"));
  const id = ++derivativeRequestId;
  return new Promise((resolve, reject) => {
    const finish = (result: ShotDerivativeBlobs | Error) => {
      window.clearTimeout(timer);
      worker.removeEventListener("message", onMessage);
      worker.removeEventListener("error", onError);
      if (result instanceof Error) reject(result);
      else resolve(result);
    };
    const onMessage = ({ data }: MessageEvent) => {
      if (data?.id !== id) return;
      finish(
        data.ok
          ? { texture: data.texture ?? null, thumb: data.thumb ?? null }
          : new Error("ScreenBot derivative worker failed"),
      );
    };
    const onError = () => {
      derivativeWorker = undefined;
      worker.terminate();
      finish(new Error("ScreenBot derivative worker crashed"));
    };
    const timer = window.setTimeout(() => finish(new Error("ScreenBot derivative timeout")), 10_000);
    worker.addEventListener("message", onMessage);
    worker.addEventListener("error", onError);
    worker.postMessage({ id, dataUrl, pixelWidth });
  });
}

async function makeShotDerivatives(
  dataUrl: string,
  width: number,
): Promise<{ texture: string; thumb: string }> {
  if (!dataUrl || typeof URL.createObjectURL !== "function") return { texture: "", thumb: dataUrl };
  let made: ShotDerivativeBlobs | null = null;
  try {
    made = await deriveInWorker(dataUrl, width);
  } catch {
    try {
      if (canDeriveShot()) made = await deriveShot(dataUrl, width);
    } catch {
      made = null;
    }
  }
  if (!made) return { texture: "", thumb: dataUrl };
  return {
    texture: made.texture ? URL.createObjectURL(made.texture) : "",
    thumb: made.thumb ? URL.createObjectURL(made.thumb) : dataUrl,
  };
}

function buildLoadedShot(view: ScreenBotShotView): LoadedShot {
  const viewportWidth = typeof window !== "undefined" && window.innerWidth > 0 ? window.innerWidth : view.width;
  const viewportHeight = typeof window !== "undefined" && window.innerHeight > 0 ? window.innerHeight : view.height;
  const width = view.width || viewportWidth || 1440;
  const height = view.height || viewportHeight || 900;
  const frame: Rect = { x: 0, y: 0, width: viewportWidth || width, height: viewportHeight || height };
  const workArea: Rect = view.workArea
    ? {
        x: view.workArea.x - (view.offsetX ?? 0),
        y: view.workArea.y - (view.offsetY ?? 0),
        width: view.workArea.width,
        height: view.workArea.height,
      }
    : frame;
  return {
    view,
    url: view.previewDataUrl,
    thumb: view.previewDataUrl,
    texture: "",
    frame,
    aspect: width / Math.max(1, height),
    workArea,
  };
}

function pickBot(
  bots: ScreenBotRosterBotView[],
  preferred: string | null,
  previous: string | null,
): string {
  const ids = new Set(bots.map((b) => b.id));
  for (const candidate of [preferred, previous, readStorage(BOT_KEY)]) {
    if (candidate && ids.has(candidate)) return candidate;
  }
  return bots[0]?.id ?? "";
}

function applyTheme(appearance?: string) {
  if (typeof document === "undefined") return;
  if (appearance === "dark" || appearance === "light") {
    document.documentElement.dataset.theme = appearance;
  } else {
    delete document.documentElement.dataset.theme;
  }
}

/**
 * Credential-free ScreenBot floating overlay surface (Spec 012 Task 4.1, FP-086),
 * styled after OutcomeGo's mature ScreenBot design:
 * - Transparent click-through full-display stage (no static backdrop over the screen)
 * - Shutter flash -> flying screenshot -> perched robot mascot -> frosted 452px floating card
 * - Compact searchable BotPicker chip, hover close badge, circular mic & send buttons
 * - Draggable anywhere on screen, animated robot send launch, and frosted Sent confirmation pill
 */
export function ScreenBotOverlay({
  initialShot = null,
  onSend,
  onClose,
  onRecapture,
  onOpenChat,
  onTranscribe,
}: ScreenBotOverlayProps) {
  const [loaded, setLoaded] = useState<LoadedShot | null>(() =>
    initialShot ? buildLoadedShot(initialShot) : null,
  );
  const [draft, setDraft] = useState(initialShot?.draft ?? "");
  const [selectedBotId, setSelectedBotId] = useState<string>(() =>
    initialShot ? pickBot(initialShot.bots, initialShot.selectedBotId, null) : "",
  );
  const [phase, setPhaseState] = useState<Phase>(initialShot ? "compose" : "idle");
  const [menuOpen, setMenuOpen] = useState(false);
  const [focused, setFocused] = useState(true);
  const [recording, setRecording] = useState(false);
  const [transcribing, setTranscribing] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [sent, setSent] = useState<{ bot: ScreenBotRosterBotView; leaving: boolean } | null>(null);
  const [editState, setEditState] = useState<ScreenBotEditState>(EMPTY_EDIT_STATE);
  const [editedExport, setEditedExport] = useState<ExportedEditedImage | null>(null);

  const phaseRef = useRef<Phase>(phase);
  /** Texture/thumbnail that arrived mid-intro: committed to React state once the intro ends. */
  const pendingReadyRef = useRef<LoadedShot | null>(null);
  const setPhase = useCallback((next: Phase) => {
    phaseRef.current = next;
    setPhaseState(next);
    const pending = pendingReadyRef.current;
    if (next !== "intro" && pending) {
      pendingReadyRef.current = null;
      if (loadedRef.current === pending) setLoaded(pending);
    }
  }, []);

  const loadedRef = useRef<LoadedShot | null>(loaded);
  loadedRef.current = loaded;
  const editedExportRef = useRef<ExportedEditedImage | null>(editedExport);
  editedExportRef.current = editedExport;
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const selectedBotIdRef = useRef(selectedBotId);
  selectedBotIdRef.current = selectedBotId;
  const recordingRef = useRef(recording);
  recordingRef.current = recording;
  const transcribingRef = useRef(transcribing);
  transcribingRef.current = transcribing;

  const stageRef = useRef<HTMLDivElement>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  const glassRef = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLDivElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const flyRef = useRef<HTMLDivElement>(null);
  const flashRef = useRef<HTMLDivElement>(null);
  const sentPillRef = useRef<HTMLDivElement>(null);
  const mascotRef = useRef<MascotHandle>(null);
  const handsRef = useRef<Array<HTMLElement | null>>([]);
  const sparksRef = useRef<HTMLDivElement>(null);
  const gooRef = useRef<SVGSVGElement>(null);
  const gooShapesRef = useRef<Array<SVGRectElement | null>>([]);
  const gooDropsRef = useRef<Array<SVGCircleElement | null>>([]);
  const gooFiltersRef = useRef<Array<SVGFilterElement | null>>([]);
  const gooMaskRef = useRef<SVGMaskElement>(null);
  const gooTintRef = useRef<SVGRectElement>(null);
  const gooShadowLayerRef = useRef<HTMLDivElement>(null);
  const gooShadowRef = useRef<HTMLDivElement>(null);
  const gooShadowRectRef = useRef<HTMLElement>(null);
  const gooShadowDropRef = useRef<HTMLElement>(null);
  const gooImageRef = useRef<SVGImageElement>(null);

  const sceneRef = useRef<AbortController | null>(null);
  const growthRef = useRef<AbortController | null>(null);
  const growingPinnedRef = useRef(false);
  const positionRef = useRef<{ x: number; bottom: number } | null>(null);
  const cardBoxRef = useRef<Rect>({ x: 0, y: 0, width: CARD_WIDTH, height: 0 });
  const glassTargetsRef = useRef<
    Array<{ element: HTMLElement; x: number; y: number; cardX: number; cardY: number; inCard: boolean }>
  >([]);
  const draggingRef = useRef<{ x: number; y: number; pointerId: number } | null>(null);
  const dragFrameRef = useRef(0);
  const lastBoingRef = useRef(0);
  const lastDisplayRef = useRef<string | null>(null);
  const sentTimerRef = useRef(0);
  const sentLeaveTimerRef = useRef(0);
  const pendingDeliveryRef = useRef<((outcome: SendOutcome) => void) | null>(null);

  const recorderRef = useRef<MediaRecorder | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const chunksRef = useRef<Blob[]>([]);

  const shot = loaded?.view ?? null;
  const locale: Locale = shot?.locale === "en-US" ? "en-US" : "zh-CN";
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const bots = shot?.bots ?? [];
  const activeBot = bots.find((b) => b.id === selectedBotId) ?? bots[0] ?? null;
  const activeBotColor = resolveBotAccent(activeBot?.color);

  const revokeDerivatives = (item: LoadedShot | null) => {
    if (!item) return;
    if (item.texture.startsWith("blob:")) URL.revokeObjectURL(item.texture);
    if (item.thumb.startsWith("blob:") && item.thumb !== item.url) URL.revokeObjectURL(item.thumb);
  };

  const stopRecorderCleanup = useCallback(() => {
    try {
      if (recorderRef.current && recorderRef.current.state !== "inactive") {
        recorderRef.current.stop();
      }
    } catch {
      // ignore
    }
    recorderRef.current = null;
    streamRef.current?.getTracks().forEach((track) => track.stop());
    streamRef.current = null;
    chunksRef.current = [];
    setRecording(false);
  }, []);

  const endDrag = () => {
    const drag = draggingRef.current;
    draggingRef.current = null;
    cardRef.current?.removeAttribute("data-dragging");
    if (drag && cardRef.current?.hasPointerCapture?.(drag.pointerId)) {
      cardRef.current.releasePointerCapture(drag.pointerId);
    }
  };

  const pushInteractiveRect = useCallback(() => {
    if (!isTauriRuntime()) return;
    const curPhase = phaseRef.current;
    if (curPhase === "idle") {
      void invoke("screenbot_set_interactive_rect", { rect: null }).catch(() => {});
      return;
    }
    if (curPhase === "editing") {
      void invoke("screenbot_set_interactive_rect", {
        rect: { x: 0, y: 0, width: window.innerWidth, height: window.innerHeight },
      }).catch(() => {});
      return;
    }
    if (curPhase === "sent") {
      const pill = sentPillRef.current;
      if (pill) {
        const r = pill.getBoundingClientRect();
        void invoke("screenbot_set_interactive_rect", {
          rect: { x: r.left - 4, y: r.top - 4, width: r.width + 8, height: r.height + 8 },
        }).catch(() => {});
      }
      return;
    }
    if (curPhase !== "compose") {
      void invoke("screenbot_set_interactive_rect", {
        rect: { x: 0, y: 0, width: 0, height: 0 },
      }).catch(() => {});
      return;
    }
    const cardEl = cardRef.current;
    if (!cardEl) return;
    const c = cardEl.getBoundingClientRect();
    let left = c.left - 8;
    let top = c.top - 8;
    let right = c.right + 4;
    let bottom = c.bottom + 4;
    const menuEl = cardEl.querySelector<HTMLElement>(".screenbot-menu");
    if (menuEl) {
      const m = menuEl.getBoundingClientRect();
      left = Math.min(left, m.left - 4);
      top = Math.min(top, m.top - 4);
      right = Math.max(right, m.right + 4);
      bottom = Math.max(bottom, m.bottom + 4);
    }
    void invoke("screenbot_set_interactive_rect", {
      rect: { x: left, y: top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) },
    }).catch(() => {});
  }, []);

  // ---- Layout & geometry helpers -------------------------------------------------------

  const cardRect = () => toRect(cardRef.current!.getBoundingClientRect());
  const perchFor = (rect: Rect) => ({
    x: rect.x + rect.width - PERCH_RIGHT - MASCOT,
    y: rect.y - MASCOT * PERCH_SHOWN,
  });
  const gripFor = (rect: Rect) => {
    const perch = perchFor(rect);
    const middle = perch.x + MASCOT / 2;
    return [
      { x: middle - MASCOT * 0.3, y: rect.y + 0.5 },
      { x: middle + MASCOT * 0.3, y: rect.y + 0.5 },
    ];
  };

  const placeMascot = (x: number, y: number, scaleX = 1, scaleY = 1, rotate = 0) => {
    const root = mascotRef.current?.root;
    if (root) {
      root.style.transform = `translate(${x}px, ${y}px) rotate(${rotate}deg) scale(${scaleX}, ${scaleY})`;
    }
  };
  const placeHand = (index: number, point: { x: number; y: number }, scale = 1) => {
    const hand = handsRef.current[index];
    if (hand) {
      hand.style.transform = `translate(${point.x - HAND / 2}px, ${point.y - HAND / 2}px) scale(${scale})`;
    }
  };
  const placeFly = (
    rect: Rect,
    radius: number,
    rotate = 0,
    rim = 1.5,
    shadow = 0.32,
    opacity = 1,
  ) => {
    const element = flyRef.current;
    if (!element) return;
    element.style.opacity = String(opacity);
    element.style.left = `${rect.x}px`;
    element.style.top = `${rect.y}px`;
    element.style.width = `${rect.width}px`;
    element.style.height = `${rect.height}px`;
    element.style.borderRadius = `${radius}px`;
    element.style.transform = rotate ? `rotate(${rotate}deg)` : "";
    element.style.boxShadow = `0 0 0 ${rim}px rgba(255,255,255,0.92), 0 ${8 + shadow * 20}px ${18 + shadow * 50}px rgba(0,0,0,${shadow})`;
  };
  const placeGoo = (rect: Rect, drop: { x: number; y: number; r: number } | null, opacity = 1) => {
    const svg = gooRef.current;
    if (!svg) return;
    setGooOpacity(opacity);
    const radius = Math.min(22, rect.height / 2, rect.width / 2);
    // The shadow is the card's own `--shadow` on plain boxes: an SVG shadow filter
    // (erode + wide blur) re-rendered every frame dropped this scene to ~5 fps.
    const shadowRect = gooShadowRectRef.current;
    if (shadowRect) {
      shadowRect.style.transform = `translate(${rect.x.toFixed(2)}px, ${rect.y.toFixed(2)}px)`;
      shadowRect.style.width = `${Math.max(0, rect.width).toFixed(2)}px`;
      shadowRect.style.height = `${Math.max(0, rect.height).toFixed(2)}px`;
      shadowRect.style.borderRadius = `${radius.toFixed(2)}px`;
    }
    const shadowDrop = gooShadowDropRef.current;
    if (shadowDrop) {
      const r = Math.max(0, drop?.r ?? 0);
      shadowDrop.style.transform = `translate(${((drop?.x ?? 0) - r).toFixed(2)}px, ${((drop?.y ?? 0) - r).toFixed(2)}px)`;
      shadowDrop.style.width = shadowDrop.style.height = `${(r * 2).toFixed(2)}px`;
    }
    for (const shape of gooShapesRef.current) {
      if (!shape) continue;
      shape.setAttribute("x", rect.x.toFixed(2));
      shape.setAttribute("y", rect.y.toFixed(2));
      shape.setAttribute("width", Math.max(0, rect.width).toFixed(2));
      shape.setAttribute("height", Math.max(0, rect.height).toFixed(2));
      shape.setAttribute("rx", radius.toFixed(2));
    }
    for (const circle of gooDropsRef.current) {
      if (!circle) continue;
      circle.setAttribute("cx", (drop?.x ?? 0).toFixed(2));
      circle.setAttribute("cy", (drop?.y ?? 0).toFixed(2));
      circle.setAttribute("r", Math.max(0, drop?.r ?? 0).toFixed(2));
    }
    let region = {
      x: rect.x - 70,
      y: rect.y - 70,
      width: rect.width + 140,
      height: rect.height + 170,
    };
    if (drop && drop.r > 0) {
      const left = Math.min(region.x, drop.x - drop.r - 70);
      const top = Math.min(region.y, drop.y - drop.r - 70);
      region = {
        x: left,
        y: top,
        width: Math.max(region.x + region.width, drop.x + drop.r + 70) - left,
        height: Math.max(region.y + region.height, drop.y + drop.r + 70) - top,
      };
    }
    for (const element of [...gooFiltersRef.current, gooMaskRef.current, gooTintRef.current]) {
      if (!element) continue;
      element.setAttribute("x", region.x.toFixed(0));
      element.setAttribute("y", region.y.toFixed(0));
      element.setAttribute("width", region.width.toFixed(0));
      element.setAttribute("height", region.height.toFixed(0));
    }
  };

  const setGooOpacity = (opacity: number) => {
    const value = String(opacity);
    if (gooRef.current) gooRef.current.style.opacity = value;
    if (gooShadowLayerRef.current) gooShadowLayerRef.current.style.opacity = value;
  };

  const naturalHeight = () => bodyRef.current?.offsetHeight ?? 0;

  const applyCardPosition = () => {
    const element = cardRef.current;
    const current = loadedRef.current;
    if (!element || !current) return;
    const viewport = {
      width: window.innerWidth || current.frame.width,
      height: window.innerHeight || current.frame.height,
    };
    if (!positionRef.current) {
      const saved = (() => {
        try {
          const value = JSON.parse(readStorage(POSITION_KEY) ?? "null") as {
            x?: unknown;
            bottom?: unknown;
          } | null;
          return value && typeof value.x === "number" && typeof value.bottom === "number"
            ? value
            : null;
        } catch {
          return null;
        }
      })();
      const area = current.workArea;
      positionRef.current = saved
        ? {
            x: (saved.x as number) * viewport.width,
            bottom: (saved.bottom as number) * viewport.height,
          }
        : { x: area.x + (area.width - CARD_WIDTH) / 2, bottom: area.y + area.height - 56 };
    }
    const height = naturalHeight();
    element.style.height = `${height}px`;
    const next = {
      x: clamp(positionRef.current.x, 10, Math.max(10, viewport.width - CARD_WIDTH - 10)),
      bottom: clamp(
        positionRef.current.bottom,
        height + MASCOT * PERCH_SHOWN + 12,
        Math.max(height + MASCOT * PERCH_SHOWN + 12, viewport.height - 10),
      ),
    };
    positionRef.current = next;
    element.style.left = `${next.x}px`;
    element.style.top = `${next.bottom - height}px`;
    cardBoxRef.current = { x: next.x, y: next.bottom - height, width: CARD_WIDTH, height };
    if (glassRef.current) {
      glassRef.current.style.backgroundPosition = `${-next.x}px ${-(next.bottom - height)}px`;
    }
  };

  const settlePerch = () => {
    if (!cardRef.current) return;
    const rect = cardBoxRef.current;
    const perch = perchFor(rect);
    placeMascot(perch.x, perch.y);
    gripFor(rect).forEach((point, index) => placeHand(index, point));
  };

  const moveGlass = () => {
    const box = cardBoxRef.current;
    for (const target of glassTargetsRef.current) {
      if (!target.inCard) continue;
      const x = target.x + box.x - target.cardX;
      const y = target.y + box.y - target.cardY;
      target.element.style.backgroundPosition = `0 0, ${-x}px ${-y}px`;
    }
  };

  const syncGlass = () => {
    const current = loadedRef.current;
    if (!current?.texture || !stageRef.current) {
      glassTargetsRef.current = [];
      return;
    }
    const box = cardBoxRef.current;
    glassTargetsRef.current = [
      ...stageRef.current.querySelectorAll<HTMLElement>("[data-glass]"),
    ].map((element) => {
      let x = 0;
      let y = 0;
      for (
        let node: HTMLElement | null = element;
        node;
        node = node.offsetParent as HTMLElement | null
      ) {
        x += node.offsetLeft;
        y += node.offsetTop;
      }
      const host = element.closest<HTMLElement>("[data-centered]");
      if (host) {
        x -= host.offsetWidth / 2;
        y -= host.offsetHeight / 2;
      }
      element.style.backgroundImage = `linear-gradient(var(--menu-tint), var(--menu-tint)), url(${current.texture})`;
      element.style.backgroundSize = `auto, ${window.innerWidth}px ${window.innerHeight}px`;
      element.style.backgroundPosition = `0 0, ${-x}px ${-y}px`;
      return {
        element,
        x,
        y,
        cardX: box.x,
        cardY: box.y,
        inCard: !!cardRef.current?.contains(element),
      };
    });
  };

  /**
   * Shows a shot's texture and thumbnail without re-rendering the overlay, so an intro that is
   * already playing never stalls on a React commit. The same values are committed later.
   */
  const applyDerivativesInPlace = (ready: LoadedShot) => {
    if (ready.texture) {
      gooImageRef.current?.setAttribute("href", ready.texture);
      const glass = glassRef.current;
      if (glass) {
        glass.style.backgroundColor = "";
        glass.style.backgroundImage = `url(${ready.texture})`;
        glass.style.backgroundSize = `${window.innerWidth}px ${window.innerHeight}px`;
      }
    }
    const thumb = thumbRef.current?.querySelector("img");
    if (thumb && ready.thumb) thumb.src = ready.thumb;
    syncGlass();
  };

  const layoutCompose = () => {
    applyCardPosition();
    if (phaseRef.current === "compose") settlePerch();
    moveGlass();
    pushInteractiveRect();
  };

  const resizeInput = (animate: boolean) => {
    const element = inputRef.current;
    if (!element) return;
    const from = parseFloat(element.style.height) || INPUT_MIN;
    element.style.height = "0px";
    const content = element.scrollHeight;
    const target = clamp(content, INPUT_MIN, INPUT_MAX);
    element.style.height = `${from}px`;
    if (content > INPUT_MAX) element.dataset.scrolls = "";
    else delete element.dataset.scrolls;
    growthRef.current?.abort();
    const pinned = content <= INPUT_MAX;
    const apply = (height: number) => {
      element.style.height = `${height.toFixed(2)}px`;
      if (pinned) element.scrollTop = 0;
      layoutCompose();
    };
    if (!animate || Math.abs(target - from) < 0.5 || prefersReducedMotion() || !isTauriRuntime()) {
      apply(target);
      return;
    }
    const controller = new AbortController();
    growthRef.current = controller;
    growingPinnedRef.current = pinned;
    const grow = spring(560, 42);
    void timeline(
      Math.min(420, grow.duration * 1_000),
      (ms) => apply(lerp(from, target, grow.at(ms / 1_000))),
      controller.signal,
    ).then((done) => {
      if (done) apply(target);
      if (growthRef.current === controller) growingPinnedRef.current = false;
    });
  };

  // ---- Scenes --------------------------------------------------------------------------

  const setCardLayers = (glassIn: number, contentIn: number) => {
    cardRef.current?.style.setProperty("--glass-in", glassIn.toFixed(3));
    cardRef.current?.style.setProperty("--content-in", contentIn.toFixed(3));
    cardRef.current?.style.setProperty("--shadow-in", glassIn.toFixed(3));
    if (gooShadowRef.current) gooShadowRef.current.style.opacity = (1 - glassIn).toFixed(3);
  };

  const resetPieces = () => {
    if (stageRef.current) stageRef.current.style.opacity = "";
    const root = mascotRef.current?.root;
    if (root) root.style.opacity = "1";
    mascotRef.current?.setHappy(false);
    handsRef.current.forEach((hand) => hand && (hand.style.opacity = "1"));
    if (cardRef.current) {
      cardRef.current.style.opacity = "1";
      cardRef.current.style.transform = "";
    }
    setCardLayers(0, 0);
    setGooOpacity(0);
    if (flyRef.current) flyRef.current.style.opacity = "0";
    if (flashRef.current) flashRef.current.style.opacity = "0";
  };

  const finishIntro = () => {
    if (cardRef.current) {
      cardRef.current.style.opacity = "1";
      cardRef.current.style.transform = "";
    }
    setCardLayers(1, 1);
    if (flyRef.current) flyRef.current.style.opacity = "0";
    setGooOpacity(0);
    if (flashRef.current) flashRef.current.style.opacity = "0";
    setPhase("compose");
    settlePerch();
    pushInteractiveRect();
    inputRef.current?.focus();
  };

  const startScene = () => {
    sceneRef.current?.abort();
    const controller = new AbortController();
    sceneRef.current = controller;
    return controller.signal;
  };

  const playIntro = async (signal: AbortSignal) => {
    const current = loadedRef.current;
    if (!current || !cardRef.current || !thumbRef.current) return;
    setCardLayers(0, 0);
    if (prefersReducedMotion() || !isTauriRuntime()) {
      finishIntro();
      return;
    }
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    let target = cardRect();
    let slot = toRect(thumbRef.current.getBoundingClientRect());
    let perch = perchFor(target);
    let grips = gripFor(target);
    const catchAt = { x: perch.x, y: Math.min(perch.y + 58, viewport.height - MASCOT - 40) };
    const full = current.frame;
    const framed = fitInside(full, 0.84, 14);
    const heldWidth = 92;
    const held: Rect = {
      x: catchAt.x + MASCOT / 2 - heldWidth / 2,
      y: catchAt.y + MASCOT * 0.6,
      width: heldWidth,
      height: heldWidth / current.aspect,
    };
    const frameSpring = spring(360, 32);
    const jump = spring(300, 19);
    const flight = spring(190, 24);
    const rise = spring(280, 24);
    const toSlot = spring(380, 34);
    const gooWidth = spring(250, 17);
    const gooHeight = spring(190, 15);
    const T = { jump: 230, fly: 480, land: 870, goo: 960, content: 1_220, glass: 1_420, end: 1_640 };
    let landed = false;
    let stretch = 0;
    let lastMs = 0;
    let inputCenter: { x: number; y: number } | null = null;
    // The thumbnail's place in the card, measured once. Until the content fades in it sits
    // 6px lower (`.screenbot-thumb` translateY), so that lift is computed, not re-measured.
    let slotInCard: Rect | null = null;
    const thumbLift = (ms: number) =>
      (1 - smooth(window01(ms, T.content, T.content + 220))) * 6;

    const flyRect = (ms: number): { rect: Rect; radius: number; rotate: number } => {
      if (ms < T.fly) {
        const progress = frameSpring.at(ms / 1_000);
        return {
          rect: lerpRect(full, framed, progress),
          radius: lerp(0, 18, clamp(progress, 0, 1)),
          rotate: 0,
        };
      }
      const progress = flight.at((ms - T.fly) / 1_000);
      const along = clamp(progress, 0, 1);
      const rect = lerpRect(framed, held, progress);
      rect.y -= Math.sin(Math.PI * along) * 90;
      return { rect, radius: lerp(18, 7, along), rotate: -11 * Math.sin(Math.PI * along) };
    };
    const heldAtGoo = flyRect(T.goo).rect;
    const handsHolding = (rect: Rect) => [
      { x: rect.x + 9, y: rect.y + 4 },
      { x: rect.x + rect.width - 9, y: rect.y + 4 },
    ];

    await timeline(
      T.end,
      (ms) => {
        const dt = ms - lastMs;
        lastMs = ms;
        if (ms >= T.goo - 30) {
          // `cardBoxRef` tracks the card without a layout read; reading rects every frame
          // forced a synchronous layout in the middle of each frame.
          target = { ...cardBoxRef.current };
          if (!slotInCard) {
            const box = toRect(thumbRef.current!.getBoundingClientRect());
            slotInCard = {
              x: box.x - target.x,
              // The DOM still shows the previous frame's content fade.
              y: box.y - target.y - thumbLift(ms - dt),
              width: box.width,
              height: box.height,
            };
          }
          slot = {
            x: target.x + slotInCard.x,
            y: target.y + slotInCard.y + thumbLift(ms),
            width: slotInCard.width,
            height: slotInCard.height,
          };
          perch = perchFor(target);
          grips = gripFor(target);
        }
        if (flashRef.current) {
          flashRef.current.style.opacity = String(
            ms < 40 ? (ms / 40) * 0.5 : 0.5 * (1 - smooth(window01(ms, 40, 380))),
          );
        }

        if (ms < T.goo) {
          const { rect, radius, rotate } = flyRect(ms);
          const along = window01(ms, T.fly, T.land);
          placeFly(
            rect,
            radius,
            rotate,
            lerp(0, 1.5, smooth(window01(ms, 0, 160))),
            lerp(0.34, 0.26, along),
          );
        } else {
          const progress = toSlot.at((ms - T.goo) / 1_000);
          const along = clamp(progress, 0, 1);
          const rect = lerpRect(heldAtGoo, slot, progress);
          const fade = 1 - smooth(window01(ms, T.content, T.content + 160));
          placeFly(
            rect,
            lerp(7, 10, along),
            0,
            lerp(1.5, 0.5, along),
            lerp(0.26, 0.1, along),
            fade,
          );
        }

        let robot = { x: catchAt.x, y: viewport.height + 24 };
        let stretchTarget = 0;
        if (ms >= T.jump && ms < T.goo) {
          const elapsed = (ms - T.jump) / 1_000;
          const travel = catchAt.y - (viewport.height + 24);
          robot = { x: catchAt.x, y: lerp(viewport.height + 24, catchAt.y, jump.at(elapsed)) };
          stretchTarget = softClamp((-travel * jump.velocity(elapsed)) / 2_800, -0.12, 0.2);
        } else if (ms >= T.goo) {
          const elapsed = (ms - T.goo) / 1_000;
          robot = {
            x: lerp(catchAt.x, perch.x, rise.at(elapsed)),
            y: lerp(catchAt.y, perch.y, rise.at(elapsed)),
          };
          stretchTarget = softClamp(
            ((catchAt.y - perch.y) * rise.velocity(elapsed)) / 2_400,
            -0.1,
            0.14,
          );
        }
        stretch = follow(stretch, stretchTarget, 24, dt);
        let squash = stretch;
        if (ms >= T.land) {
          if (!landed) {
            landed = true;
            mascotRef.current?.boing(1.2);
          }
          const since = ms - T.land;
          squash -= 0.13 * Math.exp(-since / 120) * Math.sin(since / 34) * smooth(since / 45);
        }
        placeMascot(robot.x, robot.y, 1 - squash * 0.6, 1 + squash);

        const activeRect = ms < T.goo ? flyRect(ms).rect : slot;
        inputCenter ??=
          ms > T.goo + 240 ? center(toRect(inputRef.current!.getBoundingClientRect())) : null;
        mascotRef.current?.look(
          ms < T.jump
            ? null
            : ms > T.goo + 240 && inputCenter
              ? inputCenter
              : center(activeRect),
          { x: robot.x + MASCOT / 2, y: robot.y + MASCOT * 0.45 },
        );

        if (ms < T.land - 150) {
          handsRef.current.forEach((_, index) =>
            placeHand(index, { x: robot.x + MASCOT / 2, y: robot.y + MASCOT * 0.7 }, 0),
          );
        } else if (ms < T.goo) {
          const reach = smooth(window01(ms, T.land - 150, T.land + 30));
          const sides = [
            { x: robot.x + MASCOT * 0.1, y: robot.y + MASCOT * 0.72 },
            { x: robot.x + MASCOT * 0.9, y: robot.y + MASCOT * 0.72 },
          ];
          handsHolding(flyRect(ms).rect).forEach((corner, index) => {
            const side = sides[index]!;
            placeHand(
              index,
              { x: lerp(side.x, corner.x, reach), y: lerp(side.y, corner.y, reach) },
              reach,
            );
          });
        } else {
          const progress = rise.at((ms - T.goo) / 1_000);
          handsHolding(heldAtGoo).forEach((from, index) => {
            const to = grips[index]!;
            placeHand(index, {
              x: lerp(from.x, to.x, progress),
              y: lerp(from.y, to.y, progress) - Math.sin(Math.PI * clamp(progress, 0, 1)) * 18,
            });
          });
        }

        if (ms >= T.goo - 30) {
          const elapsed = Math.max(0, ms - T.goo) / 1_000;
          const start = inflate(heldAtGoo, -8);
          const from = center(start);
          const to = center(target);
          const move = rise.at(elapsed);
          const width = lerp(start.width, target.width, gooWidth.at(elapsed));
          const height = lerp(start.height, target.height, gooHeight.at(elapsed));
          const middle = { x: lerp(from.x, to.x, move), y: lerp(from.y, to.y, move) };
          const grip = {
            x: lerp(robot.x + MASCOT / 2, perch.x + MASCOT / 2, move),
            y: robot.y + MASCOT * 0.74,
          };
          placeGoo(
            { x: middle.x - width / 2, y: middle.y - height / 2, width, height },
            { ...grip, r: MASCOT * 0.3 * Math.sin(Math.PI * clamp(elapsed / 0.42, 0, 1)) },
            smooth(window01(ms, T.goo - 30, T.goo + 60)) *
              (1 - smooth(window01(ms, T.glass + 160, T.end))),
          );
        }

        setCardLayers(
          smooth(window01(ms, T.glass, T.glass + 160)),
          smooth(window01(ms, T.content, T.content + 220)),
        );
      },
      signal,
    );
    if (!signal.aborted) finishIntro();
  };

  const collapse = (from: {
    rect: Rect;
    slot: Rect;
    perch: { x: number; y: number };
    grips: Array<{ x: number; y: number }>;
  }) => {
    const current = loadedRef.current!;
    const heldWidth = 54;
    const held: Rect = {
      x: from.perch.x + MASCOT / 2 - heldWidth / 2,
      y: from.perch.y + MASCOT * 0.6,
      width: heldWidth,
      height: heldWidth / current.aspect,
    };
    const shrinkWidth = spring(380, 30);
    const shrinkHeight = spring(300, 25);
    const pull = spring(360, 32);
    const knot: Rect = {
      x: from.perch.x + MASCOT / 2 - 36,
      y: from.perch.y + MASCOT * 0.5,
      width: 72,
      height: 34,
    };
    const shotAt = (ms: number): Rect => {
      const along = clamp(pull.at(ms / 1_000), 0, 1);
      const shotRect = lerpRect(from.slot, held, pull.at(ms / 1_000));
      shotRect.y -= Math.sin(Math.PI * along) * 26;
      return shotRect;
    };
    const handsAt = (ms: number) => {
      const progress = pull.at(ms / 1_000);
      const corners = [
        { x: held.x + 7, y: held.y + 3 },
        { x: held.x + held.width - 7, y: held.y + 3 },
      ];
      return from.grips.map((grip, index) => ({
        x: lerp(grip.x, corners[index]!.x, progress),
        y: lerp(grip.y, corners[index]!.y, progress),
      }));
    };
    const rotateAt = (ms: number) => 6 * Math.sin(Math.PI * clamp(pull.at(ms / 1_000), 0, 1));
    return {
      shotAt,
      handsAt,
      rotateAt,
      frame(ms: number) {
        const elapsed = ms / 1_000;
        const shapeT = Math.max(0, ms - HANDOVER_MS) / 1_000;
        const progress = pull.at(elapsed);
        const along = clamp(progress, 0, 1);
        const shapeProgress = pull.at(shapeT);
        const width = lerp(from.rect.width, knot.width, shrinkWidth.at(shapeT));
        const height = lerp(from.rect.height, knot.height, shrinkHeight.at(shapeT));
        const middle = {
          x: lerp(center(from.rect).x, center(knot).x, shapeProgress),
          y: lerp(center(from.rect).y, center(knot).y, shapeProgress),
        };
        const shape = { x: middle.x - width / 2, y: middle.y - height / 2, width, height };
        placeGoo(
          shape,
          {
            x: from.perch.x + MASCOT / 2,
            y: from.perch.y + MASCOT * 0.72,
            r: MASCOT * 0.28 * Math.sin(Math.PI * clamp(shapeT / 0.28, 0, 1)),
          },
          1 - smooth(window01(ms, COLLAPSE_MS - 100, COLLAPSE_MS)),
        );
        setCardLayers(
          1 - smooth(window01(ms, 0, HANDOVER_MS)),
          1 - smooth(window01(ms, 0, HANDOVER_MS)),
        );
        const shotRect = lerpRect(from.slot, held, progress);
        shotRect.y -= Math.sin(Math.PI * along) * 26;
        placeFly(
          shotRect,
          lerp(10, 6, along),
          6 * Math.sin(Math.PI * along),
          lerp(0.5, 1.2, along),
          lerp(0.1, 0.2, along),
        );
        const corners = [
          { x: held.x + 7, y: held.y + 3 },
          { x: held.x + held.width - 7, y: held.y + 3 },
        ];
        from.grips.forEach((grip, index) => {
          const to = corners[index]!;
          placeHand(index, {
            x: lerp(grip.x, to.x, progress),
            y: lerp(grip.y, to.y, progress),
          });
        });
        mascotRef.current?.look(center(shotRect), {
          x: from.perch.x + MASCOT / 2,
          y: from.perch.y + MASCOT * 0.45,
        });
      },
    };
  };

  const snapshotRest = () => {
    const rect = cardRect();
    return {
      rect,
      slot: toRect(thumbRef.current!.getBoundingClientRect()),
      perch: perchFor(rect),
      grips: gripFor(rect),
    };
  };

  const burstSparks = (origin: { x: number; y: number }) => {
    const container = sparksRef.current;
    if (!container || prefersReducedMotion() || !isTauriRuntime()) return;
    [...container.children].forEach((child, index) => {
      const angle = (Math.PI * 2 * index) / SPARKS + Math.random() * 0.4;
      const distance = 34 + Math.random() * 26;
      (child as HTMLElement).animate?.(
        [
          { transform: `translate(${origin.x}px, ${origin.y}px) scale(1)`, opacity: 1 },
          {
            transform: `translate(${origin.x + Math.cos(angle) * distance}px, ${origin.y + Math.sin(angle) * distance + 12}px) scale(0.2)`,
            opacity: 0,
          },
        ],
        {
          duration: 520 + Math.random() * 180,
          easing: "cubic-bezier(0.2, 0.7, 0.3, 1)",
          fill: "both",
        },
      );
    });
  };

  const playSend = async (
    signal: AbortSignal,
    result: Promise<SendOutcome>,
    onAway: (outcome: SendOutcome) => void,
  ): Promise<SendOutcome> => {
    if (prefersReducedMotion() || !isTauriRuntime()) {
      const outcome = await result;
      if (signal.aborted) return outcome;
      if (outcome.ok) {
        if (cardRef.current) cardRef.current.style.opacity = "0";
        if (mascotRef.current?.root) mascotRef.current.root.style.opacity = "0";
        handsRef.current.forEach((hand) => hand && (hand.style.opacity = "0"));
        if (flyRef.current) flyRef.current.style.opacity = "0";
        onAway(outcome);
      }
      return outcome;
    }
    const rest = snapshotRest();
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    let known: SendOutcome | null = null;
    void result.then((value) => {
      known = value;
    });
    const pullIn = collapse(rest);
    const CROUCH = 0.14;
    await timeline(
      COLLAPSE_MS,
      (ms) => {
        pullIn.frame(ms);
        const crouch = CROUCH * smooth(window01(ms, 140, COLLAPSE_MS));
        placeMascot(rest.perch.x, rest.perch.y + crouch * 18, 1 + crouch * 0.6, 1 - crouch);
      },
      signal,
    );
    if (signal.aborted) return result;
    placeGoo({ x: 0, y: 0, width: 0, height: 0 }, null, 0);

    mascotRef.current?.setHappy(true);
    mascotRef.current?.boing(1.4);
    const launchFrom = { x: rest.perch.x, y: rest.perch.y + CROUCH * 18 };
    burstSparks({ x: launchFrom.x + MASCOT / 2, y: launchFrom.y + MASCOT * 0.9 });
    const exit = { x: viewport.width + 140, y: -MASCOT - 220 };
    let carried = COLLAPSE_MS;
    const carry = (x: number, y: number, scaleX: number, scaleY: number, rotate: number) => {
      const dx = x - launchFrom.x;
      const dy = y - launchFrom.y;
      placeMascot(x, y, scaleX, scaleY, rotate);
      const shotRect = pullIn.shotAt(carried);
      placeFly({ ...shotRect, x: shotRect.x + dx, y: shotRect.y + dy }, 6, rotate * 0.4, 1.2, 0.2);
      pullIn
        .handsAt(carried)
        .forEach((point, index) => placeHand(index, { x: point.x + dx, y: point.y + dy }));
    };
    const LAUNCH_MS = 540;
    const TAU = 0.09;
    const ramp = (u: number) =>
      (u - TAU * (1 - Math.exp(-u / TAU))) / (1 - TAU * (1 - Math.exp(-1 / TAU)));
    const path = (u: number) => ({
      x: lerp(launchFrom.x, exit.x, Math.pow(u, 2.3)),
      y: lerp(launchFrom.y, exit.y, 0.55 * ramp(u) + 0.45 * u * u * u),
    });
    let stretch = 0;
    let lastMs = 0;
    let announced = false;
    await timeline(
      LAUNCH_MS,
      (ms) => {
        const dt = ms - lastMs;
        lastMs = ms;
        carried = COLLAPSE_MS + ms;
        const u = ms / LAUNCH_MS;
        const point = path(u);
        const ahead = path(Math.min(1, u + 0.02));
        const speed = (Math.hypot(ahead.x - point.x, ahead.y - point.y) / (0.02 * LAUNCH_MS)) * 1_000;
        stretch = follow(stretch, softClamp(speed / 6_000, -0.1, 0.22), 26, dt);
        const release = CROUCH * (1 - smooth(window01(ms, 0, 90)));
        carry(
          point.x,
          point.y,
          1 - stretch * 0.5 + release * 0.6,
          1 + stretch - release,
          20 * smooth(window01(ms, 0, 260)),
        );
        mascotRef.current?.look(exit, {
          x: launchFrom.x + MASCOT / 2,
          y: launchFrom.y + MASCOT * 0.45,
        });
        if (!announced && ms >= LAUNCH_MS * 0.45 && known?.ok) {
          announced = true;
          onAway(known);
        }
      },
      signal,
    );
    if (signal.aborted) return result;
    const settled = await result;
    if (signal.aborted) return settled;
    if (settled.ok) {
      if (!announced) onAway(settled);
      return settled;
    }

    mascotRef.current?.setHappy(false);
    const back = spring(200, 19);
    stretch = 0;
    lastMs = 0;
    await timeline(
      560,
      (ms) => {
        const dt = ms - lastMs;
        lastMs = ms;
        const elapsed = ms / 1_000;
        const progress = back.at(elapsed);
        stretch = follow(stretch, softClamp(back.velocity(elapsed) * 0.05, -0.1, 0.16), 24, dt);
        carry(
          lerp(exit.x, launchFrom.x, progress),
          lerp(exit.y, launchFrom.y, progress),
          1 - stretch * 0.5,
          1 + stretch,
          18 * (1 - clamp(progress, 0, 1)),
        );
        mascotRef.current?.look(center(rest.rect), {
          x: rest.perch.x + MASCOT / 2,
          y: rest.perch.y + MASCOT * 0.45,
        });
      },
      signal,
    );
    return settled;
  };

  const restoreAfterFailure = async (signal: AbortSignal) => {
    mascotRef.current?.setHappy(false);
    if (prefersReducedMotion() || !isTauriRuntime()) {
      finishIntro();
      return;
    }
    const rest = snapshotRest();
    const pullIn = collapse(rest);
    const back = spring(240, 18);
    await timeline(
      520,
      (ms) => {
        const elapsed = ms / 1_000;
        const progress = clamp(1 - back.at(elapsed), 0, 1);
        pullIn.frame(progress * COLLAPSE_MS);
        placeMascot(rest.perch.x, rest.perch.y);
      },
      signal,
    );
    if (!signal.aborted) finishIntro();
  };

  const playClose = async (signal: AbortSignal) => {
    if (prefersReducedMotion() || !isTauriRuntime()) return;
    const rest = snapshotRest();
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    const pullIn = collapse(rest);
    const DUCK = { start: COLLAPSE_MS, end: COLLAPSE_MS + 340 };
    await timeline(
      DUCK.end,
      (ms) => {
        if (ms <= COLLAPSE_MS) pullIn.frame(ms);
        else placeGoo({ x: 0, y: 0, width: 0, height: 0 }, null, 0);
        const duck = easeInCubic(window01(ms, DUCK.start, DUCK.end));
        const dy = duck * (viewport.height - rest.perch.y + 40);
        const hop = Math.sin(Math.PI * smooth(window01(ms, DUCK.start - 150, DUCK.start))) * 8;
        placeMascot(rest.perch.x, rest.perch.y + dy - hop, 1, 1 + duck * 0.08);
        if (ms > COLLAPSE_MS) {
          const shotRect = pullIn.shotAt(ms);
          placeFly({ ...shotRect, y: shotRect.y + dy }, 6, pullIn.rotateAt(ms), 1.2, 0.2);
          pullIn
            .handsAt(ms)
            .forEach((point, index) => placeHand(index, { x: point.x, y: point.y + dy }));
        }
        mascotRef.current?.look(
          { x: rest.perch.x + MASCOT / 2, y: viewport.height },
          { x: rest.perch.x + MASCOT / 2, y: rest.perch.y + MASCOT * 0.45 },
        );
      },
      signal,
    );
  };

  const fadeAway = async (signal: AbortSignal) => {
    const element = stageRef.current;
    if (!element) return;
    if (!prefersReducedMotion() && isTauriRuntime()) {
      await timeline(
        160,
        (ms) => {
          element.style.opacity = (1 - smooth(ms / 160)).toFixed(3);
        },
        signal,
      );
    }
    element.style.opacity = "0";
    if (signal.aborted) element.style.opacity = "";
  };

  // ---- Draft & Shot lifecycle ----------------------------------------------------------

  const syncDraft = useCallback((nextDraft: string, nextBotId?: string) => {
    setDraft(nextDraft);
    const bot = nextBotId ?? selectedBotIdRef.current;
    const current = loadedRef.current?.view;
    if (isTauriRuntime() && current) {
      void invoke("screenbot_update_draft", {
        shotId: current.shotId,
        draft: nextDraft,
        selectedBotId: bot || null,
      }).catch(() => {});
    }
  }, []);

  const applyIncomingShot = useCallback((incoming: ScreenBotShotView) => {
    window.clearTimeout(sentTimerRef.current);
    window.clearTimeout(sentLeaveTimerRef.current);
    pendingDeliveryRef.current = null;
    pendingReadyRef.current = null;
    endDrag();
    applyTheme(incoming.appearance);

    const previous = loadedRef.current;
    const next = buildLoadedShot(incoming);
    loadedRef.current = next;

    const sizeKey = `${next.frame.width}x${next.frame.height}`;
    if (lastDisplayRef.current && lastDisplayRef.current !== sizeKey) {
      positionRef.current = null;
    }
    lastDisplayRef.current = sizeKey;

    setLoaded(next);
    setDraft(incoming.draft ?? "");
    setSelectedBotId((cur) => pickBot(incoming.bots, incoming.selectedBotId, cur));
    setErrorMsg(null);
    setSent(null);
    setMenuOpen(false);
    setEditState(EMPTY_EDIT_STATE);
    setEditedExport(null);
    setPhase(isTauriRuntime() ? "intro" : "compose");

    if (previous) window.setTimeout(() => revokeDerivatives(previous), 2_000);

    const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
    void makeShotDerivatives(incoming.previewDataUrl, incoming.width * dpr).then((made) => {
      if (loadedRef.current !== next) {
        if (made.texture.startsWith("blob:")) URL.revokeObjectURL(made.texture);
        if (made.thumb.startsWith("blob:") && made.thumb !== next.url) {
          URL.revokeObjectURL(made.thumb);
        }
        return;
      }
      const ready: LoadedShot = { ...next, texture: made.texture, thumb: made.thumb || next.url };
      loadedRef.current = ready;
      if (phaseRef.current === "intro") {
        applyDerivativesInPlace(ready);
        pendingReadyRef.current = ready;
      } else {
        setLoaded(ready);
      }
    });
  }, [setPhase]);

  // ---- Dictation -----------------------------------------------------------------------

  const startDictation = useCallback(async () => {
    const activeShot = loadedRef.current?.view;
    if (!activeShot || transcribingRef.current || recordingRef.current) return;
    if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
      setErrorMsg(t("screenbotMicUnavailable"));
      return;
    }
    try {
      setErrorMsg(null);
      const format = detectPreferredAudioFormat();
      const { stream } = await openMicrophone();
      streamRef.current = stream;
      chunksRef.current = [];
      const recorder = format.mimeType
        ? new MediaRecorder(stream, { mimeType: format.mimeType })
        : new MediaRecorder(stream);
      recorderRef.current = recorder;

      recorder.ondataavailable = (ev) => {
        if (ev.data.size > 0) chunksRef.current.push(ev.data);
      };
      recorder.onstop = async () => {
        const mimeType = format.mimeType || "audio/webm";
        const blob = new Blob(chunksRef.current, { type: mimeType });
        stopRecorderCleanup();
        const curShot = loadedRef.current?.view;
        if (!curShot || blob.size === 0) return;
        setTranscribing(true);
        const bytes = new Uint8Array(await blob.arrayBuffer());
        const req = {
          shotId: curShot.shotId,
          requestId: `dict-${Date.now()}`,
          mimeType,
          audioBase64: bytesToBase64(bytes),
        };
        try {
          if (onTranscribe) {
            await onTranscribe(req);
            setTranscribing(false);
          } else if (isTauriRuntime()) {
            await invoke("screenbot_transcribe", { request: req });
          }
        } catch (err) {
          setTranscribing(false);
          setErrorMsg(formatOverlayError(err, t("screenbotDeliveryFailed")));
        }
      };

      recorder.start();
      setRecording(true);
    } catch (err) {
      stopRecorderCleanup();
      setErrorMsg(formatOverlayError(err, t("screenbotMicUnavailable")));
    }
  }, [onTranscribe, stopRecorderCleanup, t]);

  const stopDictation = useCallback(() => {
    if (recordingRef.current && recorderRef.current && recorderRef.current.state !== "inactive") {
      recorderRef.current.stop();
      setRecording(false);
    }
  }, []);

  // ---- Close & Send actions ------------------------------------------------------------

  const finishSent = useCallback(() => {
    setSent((current) => (current ? { ...current, leaving: true } : current));
    window.clearTimeout(sentLeaveTimerRef.current);
    sentLeaveTimerRef.current = window.setTimeout(() => {
      if (phaseRef.current !== "sent") return;
      const cur = loadedRef.current;
      if (isTauriRuntime()) {
        void invoke("screenbot_set_interactive_rect", { rect: null }).catch(() => {});
        void invoke("screenbot_closed", { shotId: cur?.view.shotId ?? null }).catch(() => {});
      }
      setSent(null);
      setPhase("idle");
      loadedRef.current = null;
      setLoaded(null);
      window.setTimeout(() => revokeDerivatives(cur), 0);
    }, 260);
  }, [setPhase]);

  const scheduleSentExit = useCallback(
    (delay = SENT_PILL_MS) => {
      window.clearTimeout(sentTimerRef.current);
      sentTimerRef.current = window.setTimeout(finishSent, delay);
    },
    [finishSent],
  );

  const handleClose = useCallback(async () => {
    const from = phaseRef.current;
    if (from !== "compose" && from !== "intro") return;
    stopRecorderCleanup();
    endDrag();
    setMenuOpen(false);
    const cur = loadedRef.current;
    const shotId = cur?.view.shotId ?? "";
    if (!isTauriRuntime()) {
      if (shotId) onClose?.(shotId);
      setPhase("idle");
      loadedRef.current = null;
      setLoaded(null);
      return;
    }
    setPhase("closing");
    pushInteractiveRect();
    const signal = startScene();
    if (from === "intro") await fadeAway(signal);
    else await playClose(signal);
    if (signal.aborted) return;
    if (shotId) onClose?.(shotId);
    void invoke("screenbot_set_interactive_rect", { rect: null }).catch(() => {});
    void invoke("screenbot_closed", { shotId: shotId || null }).catch(() => {});
    setPhase("idle");
    loadedRef.current = null;
    setLoaded(null);
    window.setTimeout(() => revokeDerivatives(cur), 0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [onClose, pushInteractiveRect, setPhase, stopRecorderCleanup]);

  const handleRecapture = useCallback(() => {
    if (onRecapture) {
      onRecapture();
      return;
    }
    if (isTauriRuntime()) {
      void invoke("screenbot_recapture").catch((err) => {
        setErrorMsg(formatOverlayError(err, t("screenbotDeliveryFailed")));
      });
    }
  }, [onRecapture, t]);

  const handleSend = useCallback(async () => {
    const cur = loadedRef.current?.view;
    const target = cur?.bots.find((b) => b.id === selectedBotIdRef.current);
    if (phaseRef.current !== "compose" || !cur || !target) return;

    const edited = editedExportRef.current;
    const payload = edited
      ? {
          shotId: cur.shotId,
          botId: target.id,
          content: draftRef.current.trim(),
          editedImageBase64: edited.base64,
          editedMimeType: edited.mimeType,
        }
      : { shotId: cur.shotId, botId: target.id, content: draftRef.current.trim() };

    if (onSend) {
      setErrorMsg(null);
      try {
        await onSend(payload);
      } catch (err) {
        setErrorMsg(formatOverlayError(err, t("screenbotDeliveryFailed")));
      }
      return;
    }
    if (!isTauriRuntime()) return;

    setMenuOpen(false);
    setErrorMsg(null);
    setPhase("sending");
    pushInteractiveRect();
    writeStorage(BOT_KEY, target.id);

    const sentText = draftRef.current;
    setDraft("");

    const deliveryPromise = new Promise<SendOutcome>((resolve) => {
      pendingDeliveryRef.current = resolve;
      void invoke("screenbot_send", { request: payload }).catch((err) => {
        if (pendingDeliveryRef.current === resolve) {
          pendingDeliveryRef.current = null;
          resolve({ ok: false, error: formatOverlayError(err, t("screenbotDeliveryFailed")) });
        }
      });
    });

    const signal = startScene();
    const outcome = await playSend(signal, deliveryPromise, () => {
      setSent({ bot: target, leaving: false });
      setPhase("sent");
      scheduleSentExit();
    });
    if (signal.aborted) {
      if (!outcome.ok) {
        setDraft((current) => current || sentText);
        setErrorMsg(outcome.error);
      }
      return;
    }
    if (!outcome.ok) {
      setDraft((current) => current || sentText);
      setPhase("intro");
      await restoreAfterFailure(signal);
      if (!signal.aborted) setErrorMsg(outcome.error);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [onSend, pushInteractiveRect, scheduleSentExit, setPhase, t]);

  // ---- Effects -------------------------------------------------------------------------

  useEffect(() => {
    if (!initialShot) return;
    applyTheme(initialShot.appearance);
    const next = buildLoadedShot(initialShot);
    loadedRef.current = next;
    setLoaded(next);
    setDraft(initialShot.draft);
    setSelectedBotId(pickBot(initialShot.bots, initialShot.selectedBotId, null));
    setPhase("compose");
  }, [initialShot, setPhase]);

  // Cold-start pull + Tauri event listeners
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    const bind = <T,>(event: string, cb: (payload: T) => void) => {
      void listen<T>(event, (ev) => {
        if (!disposed) cb(ev.payload);
      }).then((u) => {
        if (disposed) u();
        else unlisteners.push(u);
      });
    };

    bind<ScreenBotShotView>("screenbot:shot", applyIncomingShot);
    bind<{ bots: ScreenBotRosterBotView[] }>("screenbot:roster", (payload) => {
      setLoaded((prev) => {
        if (!prev) return prev;
        const next: LoadedShot = { ...prev, view: { ...prev.view, bots: payload.bots } };
        loadedRef.current = next;
        return next;
      });
      setSelectedBotId((cur) => pickBot(payload.bots, cur, null));
    });
    bind("screenbot:reset", () => {
      sceneRef.current?.abort();
      window.clearTimeout(sentTimerRef.current);
      window.clearTimeout(sentLeaveTimerRef.current);
      pendingDeliveryRef.current = null;
      stopRecorderCleanup();
      endDrag();
      const prev = loadedRef.current;
      loadedRef.current = null;
      setLoaded(null);
      setDraft("");
      setSent(null);
      setMenuOpen(false);
      setEditState(EMPTY_EDIT_STATE);
      setEditedExport(null);
      setTranscribing(false);
      setErrorMsg(null);
      setPhase("idle");
      window.setTimeout(() => revokeDerivatives(prev), 0);
    });
    bind<{ pressed: boolean }>("screenbot:fn", (payload) => {
      if (payload.pressed) {
        void startDictation();
      } else {
        stopDictation();
      }
    });
    bind<{ ok: boolean; text?: string; error?: string }>(
      "screenbot:transcription-result",
      (payload) => {
        setTranscribing(false);
        if (payload.ok && payload.text) {
          const element = inputRef.current;
          setDraft((prev) => {
            const start = element?.selectionStart ?? prev.length;
            const end = element?.selectionEnd ?? prev.length;
            const next = insertDictation(prev, start, end, payload.text!);
            const cur = loadedRef.current?.view;
            if (isTauriRuntime() && cur) {
              void invoke("screenbot_update_draft", {
                shotId: cur.shotId,
                draft: next.value,
                selectedBotId: selectedBotIdRef.current || null,
              }).catch(() => {});
            }
            requestAnimationFrame(() => {
              element?.focus();
              element?.setSelectionRange(next.caret, next.caret);
            });
            return next.value;
          });
          mascotRef.current?.setHappy(true);
          mascotRef.current?.boing(0.9);
          window.setTimeout(() => {
            if (phaseRef.current === "compose") mascotRef.current?.setHappy(false);
          }, 900);
        } else if (payload.error) {
          setErrorMsg(payload.error);
        }
      },
    );
    bind<{ ok: boolean; error?: string }>("screenbot:delivery-result", (payload) => {
      const resolver = pendingDeliveryRef.current;
      pendingDeliveryRef.current = null;
      if (resolver) {
        resolver(
          payload.ok
            ? { ok: true }
            : { ok: false, error: payload.error || t("screenbotDeliveryFailed") },
        );
      } else if (!payload.ok) {
        setErrorMsg(payload.error || t("screenbotDeliveryFailed"));
      }
    });

    void invoke<ScreenBotShotView | null>("screenbot_get_shot")
      .then((pending) => {
        if (!disposed && pending) applyIncomingShot(pending);
      })
      .catch(() => {});

    return () => {
      disposed = true;
      for (const u of unlisteners) u();
      stopRecorderCleanup();
      window.clearTimeout(sentTimerRef.current);
      window.clearTimeout(sentLeaveTimerRef.current);
    };
  }, [applyIncomingShot, setPhase, startDictation, stopDictation, stopRecorderCleanup, t]);

  // New shot mount: reveal window + play OutcomeGo intro
  useLayoutEffect(() => {
    if (!loaded) return;
    if (!isTauriRuntime()) {
      applyCardPosition();
      setCardLayers(1, 1);
      settlePerch();
      return;
    }
    resetPieces();
    resizeInput(false);
    applyCardPosition();
    placeFly(loaded.frame, 0, 0, 0, 0);
    placeMascot(0, window.innerHeight + 200);
    handsRef.current.forEach((_, index) => placeHand(index, { x: -50, y: -50 }, 0));
    placeGoo({ x: 0, y: 0, width: 0, height: 0 }, null, 0);
    inputRef.current?.focus();
    const signal = startScene();
    let frame = 0;
    // Reveal only once the full-resolution screenshot is decoded (~0.1 s for a 5K shot), so
    // the intro's first frames never wait on the decoder. Capped so a slow decode still reveals.
    const flyImage = flyRef.current?.querySelector("img");
    const decoded = flyImage?.decode ? flyImage.decode().catch(() => {}) : Promise.resolve();
    void Promise.race([decoded, new Promise((resolve) => window.setTimeout(resolve, 300))]).then(
      () => {
        if (signal.aborted) return;
        // Start the intro clock only once the host has shown the window, so the first
        // composite of the full-screen screenshot happens before the animation, not in it.
        const shown = invoke("screenbot_ready", { shotId: loaded.view.shotId }).catch(() => {});
        void invoke("screenbot_focus").catch(() => {});
        void shown.then(() => {
          if (signal.aborted) return;
          frame = requestAnimationFrame(() => {
            frame = requestAnimationFrame(() => {
              frame = 0;
              if (!signal.aborted) void playIntro(signal);
            });
          });
        });
      },
    );
    return () => {
      if (frame) cancelAnimationFrame(frame);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaded?.view.shotId]);

  useLayoutEffect(() => {
    if (phaseRef.current === "sending" || !loadedRef.current) return;
    resizeInput(phaseRef.current === "compose" || phaseRef.current === "intro");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft, errorMsg, selectedBotId, editedExport]);

  useLayoutEffect(() => {
    syncGlass();
    pushInteractiveRect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [menuOpen, sent, phase, loaded?.texture]);

  // Gaze tracking, window focus/blur, resize
  useEffect(() => {
    let moveFrame = 0;
    let lastPtr: { x: number; y: number } | null = null;
    const onMove = (event: MouseEvent) => {
      lastPtr = { x: event.clientX, y: event.clientY };
      if (moveFrame) return;
      moveFrame = requestAnimationFrame(() => {
        moveFrame = 0;
        if (!lastPtr) return;
        if (phaseRef.current === "compose" && !draggingRef.current && document.hasFocus()) {
          const robot = mascotRef.current?.root?.getBoundingClientRect();
          const near =
            robot &&
            Math.hypot(
              lastPtr.x - (robot.left + robot.width / 2),
              lastPtr.y - (robot.top + robot.height / 2),
            ) < 520;
          mascotRef.current?.look(
            near
              ? lastPtr
              : inputRef.current
                ? center(toRect(inputRef.current.getBoundingClientRect()))
                : null,
          );
        }
      });
    };
    const onFocus = () => {
      setFocused(true);
      const active = document.activeElement;
      if (
        (phaseRef.current === "intro" || phaseRef.current === "compose") &&
        (!active || active === document.body || active.classList.contains("screenbot-close"))
      ) {
        inputRef.current?.focus();
      }
    };
    const onBlur = () => setFocused(false);
    const onResize = () => layoutCompose();
    window.addEventListener("mousemove", onMove);
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    window.addEventListener("resize", onResize);
    return () => {
      cancelAnimationFrame(moveFrame);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("resize", onResize);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Global keyboard shortcuts inside overlay (Esc, Cmd/Ctrl+1..9)
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape" && !event.defaultPrevented && !event.repeat) {
        if (phaseRef.current === "intro") {
          event.preventDefault();
          void handleClose();
          return;
        }
        if (phaseRef.current === "sent") {
          event.preventDefault();
          window.clearTimeout(sentTimerRef.current);
          finishSent();
          return;
        }
      }
      if (phaseRef.current !== "compose") return;
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        if (menuOpen) setMenuOpen(false);
        else if (recordingRef.current) stopDictation();
        else void handleClose();
        return;
      }
      if ((event.metaKey || event.ctrlKey) && /^Digit[1-9]$/.test(event.code)) {
        const chosen = bots[Number(event.code.slice(5)) - 1];
        if (chosen) {
          event.preventDefault();
          setSelectedBotId(chosen.id);
          syncDraft(draftRef.current, chosen.id);
          setMenuOpen(false);
          mascotRef.current?.boing(0.8);
          inputRef.current?.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [bots, finishSent, handleClose, menuOpen, stopDictation, syncDraft]);

  // ---- Input & Drag handlers -----------------------------------------------------------

  const onInput = (event: ChangeEvent<HTMLTextAreaElement>) => {
    if (phaseRef.current !== "compose" && phaseRef.current !== "intro") return;
    syncDraft(event.target.value);
    setErrorMsg(null);
    const now = performance.now();
    if (now - lastBoingRef.current > 140) {
      lastBoingRef.current = now;
      mascotRef.current?.boing(0.32);
    }
  };

  const onInputKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      if (menuOpen) setMenuOpen(false);
      else void handleClose();
      return;
    }
    if (
      event.key === "Enter" &&
      !event.shiftKey &&
      !event.altKey &&
      !event.nativeEvent.isComposing
    ) {
      event.preventDefault();
      if (recordingRef.current) {
        stopDictation();
      } else {
        void handleSend();
      }
    }
  };

  const onCardPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || phaseRef.current !== "compose") return;
    const target = event.target as HTMLElement;
    if (target.closest("textarea, button, input, [role=option], .screenbot-menu")) return;
    event.preventDefault();
    draggingRef.current = { x: event.clientX, y: event.clientY, pointerId: event.pointerId };
    cardRef.current?.setPointerCapture?.(event.pointerId);
    cardRef.current?.setAttribute("data-dragging", "");
    setMenuOpen(false);
  };

  const onCardPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = draggingRef.current;
    if (!drag || drag.pointerId !== event.pointerId || !positionRef.current) return;
    positionRef.current = {
      x: positionRef.current.x + event.clientX - drag.x,
      bottom: positionRef.current.bottom + event.clientY - drag.y,
    };
    drag.x = event.clientX;
    drag.y = event.clientY;
    if (!dragFrameRef.current) {
      dragFrameRef.current = requestAnimationFrame(() => {
        dragFrameRef.current = 0;
        layoutCompose();
      });
    }
  };

  const onCardPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!draggingRef.current || draggingRef.current.pointerId !== event.pointerId) return;
    draggingRef.current = null;
    cardRef.current?.removeAttribute("data-dragging");
    if (positionRef.current && window.innerWidth > 0 && window.innerHeight > 0) {
      writeStorage(
        POSITION_KEY,
        JSON.stringify({
          x: positionRef.current.x / window.innerWidth,
          bottom: positionRef.current.bottom / window.innerHeight,
        }),
      );
    }
    inputRef.current?.focus();
  };

  const openImageEditor = useCallback(() => {
    if (phaseRef.current !== "compose" || !loadedRef.current) return;
    setMenuOpen(false);
    endDrag();
    setPhase("editing");
    if (isTauriRuntime()) void invoke("screenbot_focus").catch(() => {});
  }, [setPhase]);

  const activeThumbSrc = editedExport?.dataUrl ?? loaded?.thumb ?? "";
  const activeFlySrc = editedExport?.dataUrl ?? loaded?.url ?? "";
  const hasImageEdits = hasEffectiveEdits(editState);

  if (!loaded && !sent) return null;

  const viewport = loaded?.frame;
  const stageWidth = typeof window === "undefined" ? 0 : window.innerWidth;
  const stageHeight = typeof window === "undefined" ? 0 : window.innerHeight;

  return (
    <div
      ref={stageRef}
      data-testid="screenbot-overlay"
      className="screenbot-stage"
      data-phase={phase}
      data-inactive={!focused || undefined}
    >
      <div className="screenbot-mascot-layer">
        <Mascot ref={mascotRef} size={MASCOT} />
      </div>

      <div ref={gooShadowLayerRef} className="screenbot-goo-shadow" aria-hidden="true">
        <div ref={gooShadowRef}>
          <i ref={gooShadowRectRef} />
          <i ref={gooShadowDropRef} className="screenbot-goo-shadow-drop" />
        </div>
      </div>
      <svg
        ref={gooRef}
        className="screenbot-goo"
        width={stageWidth}
        height={stageHeight}
        aria-hidden="true"
      >
        <defs>
          <filter
            id="screenbot-goo"
            ref={(el) => {
              gooFiltersRef.current[0] = el;
            }}
            filterUnits="userSpaceOnUse"
            colorInterpolationFilters="sRGB"
          >
            <feGaussianBlur in="SourceGraphic" stdDeviation="9" />
            <feColorMatrix values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 26 -12" />
          </filter>
          <mask
            ref={gooMaskRef}
            id="screenbot-goo-mask"
            maskUnits="userSpaceOnUse"
            x="0"
            y="0"
            width="0"
            height="0"
            style={{ maskType: "alpha" }}
          >
            <g filter="url(#screenbot-goo)">
              <rect
                ref={(el) => {
                  gooShapesRef.current[0] = el;
                }}
                fill="#fff"
              />
              <circle
                ref={(el) => {
                  gooDropsRef.current[0] = el;
                }}
                fill="#fff"
              />
            </g>
          </mask>
        </defs>
        <g mask="url(#screenbot-goo-mask)">
          <image
            ref={gooImageRef}
            href={loaded?.texture || undefined}
            x="0"
            y="0"
            width={stageWidth}
            height={stageHeight}
            preserveAspectRatio="none"
          />
          <rect ref={gooTintRef} className="screenbot-goo-tint" x="0" y="0" width="0" height="0" />
        </g>
      </svg>

      <div
        ref={cardRef}
        className="screenbot-card"
        data-hit=""
        style={{
          width: CARD_WIDTH,
          ...(activeBotColor ? { ["--send" as string]: activeBotColor } : {}),
        }}
        onPointerDown={onCardPointerDown}
        onPointerMove={onCardPointerMove}
        onPointerUp={onCardPointerUp}
        onPointerCancel={onCardPointerUp}
        onLostPointerCapture={onCardPointerUp}
      >
        <div
          ref={glassRef}
          className="screenbot-card-glass"
          aria-hidden="true"
          style={
            loaded?.texture
              ? {
                  backgroundImage: `url(${loaded.texture})`,
                  backgroundSize: `${stageWidth}px ${stageHeight}px`,
                }
              : { backgroundColor: "var(--glass-solid)" }
          }
        />
        <div ref={bodyRef} className="screenbot-card-body">
          <div
            ref={thumbRef}
            className="screenbot-thumb"
            data-edited={hasImageEdits || undefined}
            style={{
              aspectRatio: editedExport
                ? `${editedExport.width} / ${editedExport.height}`
                : viewport
                  ? `${viewport.width} / ${viewport.height}`
                  : "16 / 10",
            }}
          >
            {loaded && (
              <button
                type="button"
                className="screenbot-thumb-trigger"
                aria-label={t("screenbotEditImageBtn")}
                title={t("screenbotEditImageBtn")}
                onClick={openImageEditor}
              >
                <img alt={t("screenbotScreenshotAlt")} src={activeThumbSrc} draggable={false} />
              </button>
            )}
            {hasImageEdits && (
              <span className="screenbot-thumb-edited">{t("screenbotEditedBadge")}</span>
            )}
            <div className="screenbot-thumb-actions">
              <button
                type="button"
                className="screenbot-thumb-action"
                aria-label={t("screenbotToolCrop")}
                title={t("screenbotEditImageBtn")}
                onClick={openImageEditor}
              >
                <Crop size={11} strokeWidth={2.2} />
              </button>
              {(onRecapture || isTauriRuntime()) && (
                <button
                  type="button"
                  className="screenbot-thumb-action"
                  aria-label={t("screenbotRecaptureBtn")}
                  title={t("screenbotRecaptureBtn")}
                  onClick={handleRecapture}
                >
                  <Camera size={11} strokeWidth={2.2} />
                </button>
              )}
            </div>
          </div>

          <textarea
            ref={inputRef}
            className="screenbot-input screenbot-in"
            rows={1}
            value={draft}
            readOnly={phase === "sending" || phase === "sent" || phase === "closing"}
            maxLength={MAX_TEXT}
            placeholder={
              activeBot
                ? translateVars(locale, "screenbotAskBotPlaceholder", { name: activeBot.name })
                : t("screenbotAskPlaceholder")
            }
            spellCheck
            onFocus={() => {
              if (isTauriRuntime()) void invoke("screenbot_focus").catch(() => {});
            }}
            onChange={onInput}
            onKeyDown={onInputKeyDown}
            onScroll={(event) => {
              if (growingPinnedRef.current) event.currentTarget.scrollTop = 0;
            }}
            aria-label={
              activeBot
                ? translateVars(locale, "screenbotMessageToAria", { name: activeBot.name })
                : t("screenbotMessageAria")
            }
          />

          {errorMsg && (
            <div className="screenbot-error screenbot-in" role="alert">
              {errorMsg}
            </div>
          )}

          <div className="screenbot-footer screenbot-in">
            {activeBot && (
              <BotPicker
                bots={bots}
                selected={activeBot}
                locale={locale}
                open={menuOpen}
                onOpenChange={(open) => {
                  setMenuOpen(open);
                  if (!open) inputRef.current?.focus();
                }}
                onSelect={(chosen) => {
                  setSelectedBotId(chosen.id);
                  syncDraft(draftRef.current, chosen.id);
                  mascotRef.current?.boing(0.8);
                }}
              />
            )}
            <span className="screenbot-footer-space" aria-hidden="true" />
            <button
              type="button"
              className="screenbot-mic"
              data-state={recording ? "recording" : transcribing ? "processing" : "idle"}
              disabled={phase !== "compose" || transcribing}
              aria-label={recording ? t("screenbotDictateStop") : t("screenbotDictateStart")}
              aria-pressed={recording}
              title={
                transcribing
                  ? t("screenbotDictating")
                  : recording
                    ? t("screenbotDictateStop")
                    : t("screenbotDictateStart")
              }
              onClick={() => (recording ? stopDictation() : void startDictation())}
            >
              {transcribing ? (
                <Loader2 size={14} strokeWidth={2.2} className="screenbot-spin" />
              ) : recording ? (
                <Square size={10} strokeWidth={0} fill="currentColor" />
              ) : (
                <Mic size={15} strokeWidth={2.2} />
              )}
            </button>
            <button
              type="button"
              className="screenbot-send"
              aria-label={
                activeBot
                  ? translateVars(locale, "screenbotSendToAria", { name: activeBot.name })
                  : t("sendBtn")
              }
              disabled={!activeBot || phase !== "compose"}
              onClick={() => void handleSend()}
            >
              <ArrowUp size={15} strokeWidth={2.6} />
            </button>
          </div>
        </div>

        <button
          type="button"
          className="screenbot-close"
          data-glass=""
          aria-label={t("close")}
          tabIndex={phase === "compose" ? 0 : -1}
          onClick={() => void handleClose()}
        >
          <X size={9} strokeWidth={3.2} />
        </button>
      </div>

      <div ref={flyRef} className="screenbot-fly" aria-hidden="true">
        {loaded && <img alt="" src={activeFlySrc} draggable={false} />}
      </div>
      <i
        ref={(el) => {
          handsRef.current[0] = el;
        }}
        className="screenbot-hand"
      />
      <i
        ref={(el) => {
          handsRef.current[1] = el;
        }}
        className="screenbot-hand"
      />
      <div ref={sparksRef} className="screenbot-sparks" aria-hidden="true">
        {Array.from({ length: SPARKS }, (_, index) => (
          <i key={index} data-tone={index % 3} />
        ))}
      </div>
      <div ref={flashRef} className="screenbot-flash" />

      {phase === "editing" && loaded && (
        <ScreenBotImageEditor
          imageUrl={loaded.url}
          locale={locale}
          initialState={editState}
          onCancel={() => {
            setPhase("compose");
            requestAnimationFrame(() => inputRef.current?.focus());
          }}
          onApply={(nextState, exported) => {
            setEditState(nextState);
            setEditedExport(exported);
            setPhase("compose");
            requestAnimationFrame(() => inputRef.current?.focus());
          }}
        />
      )}

      {sent && positionRef.current && (
        <div
          ref={sentPillRef}
          className="screenbot-sent"
          data-hit=""
          data-centered=""
          data-leaving={sent.leaving || undefined}
          role="status"
          style={{
            left: positionRef.current.x + CARD_WIDTH / 2,
            top: positionRef.current.bottom - 28,
          }}
          onPointerEnter={() => window.clearTimeout(sentTimerRef.current)}
          onPointerLeave={() => scheduleSentExit(1_400)}
        >
          <span className="screenbot-sent-glass" data-glass="" aria-hidden="true" />
          <ScreenBotBotAvatar bot={sent.bot} size={20} />
          <span className="screenbot-sent-text">
            <span className="screenbot-sent-check" aria-hidden="true">
              <svg fill="none" height="14" viewBox="0 0 24 24" width="14">
                <path d="M5 12.5 10 17.5 19.5 7" pathLength="1" />
              </svg>
            </span>
            {t("screenbotSentToPrefix")} <strong>{sent.bot.name}</strong>
          </span>
          <button
            type="button"
            className="screenbot-sent-open"
            onClick={() => {
              window.clearTimeout(sentTimerRef.current);
              window.clearTimeout(sentLeaveTimerRef.current);
              onOpenChat?.(sent.bot.id);
              if (isTauriRuntime()) {
                void invoke("screenbot_set_interactive_rect", { rect: null }).catch(() => {});
                void invoke("screenbot_open_chat", { botId: sent.bot.id }).catch(() => {});
              }
              const cur = loadedRef.current;
              setSent(null);
              setPhase("idle");
              loadedRef.current = null;
              setLoaded(null);
              window.setTimeout(() => revokeDerivatives(cur), 0);
            }}
          >
            {t("screenbotSentOpenBtn")}
          </button>
        </div>
      )}
    </div>
  );
}
