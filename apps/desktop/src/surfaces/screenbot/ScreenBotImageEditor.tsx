import {
  Check,
  Circle,
  Crop,
  Grid3X3,
  RotateCcw,
  Square,
  Undo2,
  X,
} from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import {
  clamp01,
  clampCropRect,
  DEFAULT_ANNOTATION_COLORS,
  DEFAULT_MOSAIC_BLOCK_RATIO,
  DEFAULT_MOSAIC_BRUSH_RATIO,
  DEFAULT_STROKE_RATIO,
  EMPTY_EDIT_STATE,
  exportEditedScreenshot,
  hasEffectiveEdits,
  isFullImageCrop,
  MIN_CROP_SIZE,
  normalizeRectFromPoints,
  renderAnnotatedScene,
  type EditorTool,
  type ExportedEditedImage,
  type NormalizedPoint,
  type NormalizedRect,
  type ScreenBotAnnotation,
  type ScreenBotEditState,
} from "./image-editor-engine";

type CropDragMode =
  | "new"
  | "move"
  | "nw"
  | "n"
  | "ne"
  | "e"
  | "se"
  | "s"
  | "sw"
  | "w";

export interface ScreenBotImageEditorProps {
  imageUrl: string;
  locale: Locale;
  initialState: ScreenBotEditState;
  onCancel: () => void;
  onApply: (nextState: ScreenBotEditState, exported: ExportedEditedImage | null) => void;
}

const FULL_RECT: NormalizedRect = { x: 0, y: 0, width: 1, height: 1 };

const CROP_HANDLES: ReadonlyArray<{ id: CropDragMode; cls: string }> = [
  { id: "nw", cls: "is-nw" },
  { id: "n", cls: "is-n" },
  { id: "ne", cls: "is-ne" },
  { id: "e", cls: "is-e" },
  { id: "se", cls: "is-se" },
  { id: "s", cls: "is-s" },
  { id: "sw", cls: "is-sw" },
  { id: "w", cls: "is-w" },
];

/**
 * Full-screen interactive screenshot editor for ScreenBot:
 * - Crop any window or region via 8 handles, drag-move, or fresh drag-select
 * - Draw crisp rectangle, circle/ellipse, and true pixelation mosaic annotations
 * - Supports Undo (⌘Z / Ctrl+Z), Reset, Enter to apply, and Esc to cancel
 */
export function ScreenBotImageEditor({
  imageUrl,
  locale,
  initialState,
  onCancel,
  onApply,
}: ScreenBotImageEditorProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);

  const [tool, setTool] = useState<EditorTool>("crop");
  const [color, setColor] = useState<string>(DEFAULT_ANNOTATION_COLORS[0]);
  const [crop, setCrop] = useState<NormalizedRect | null>(initialState.crop);
  const [annotations, setAnnotations] = useState<ScreenBotAnnotation[]>(initialState.annotations);
  const [draftAnnotation, setDraftAnnotation] = useState<ScreenBotAnnotation | null>(null);
  const [history, setHistory] = useState<ScreenBotEditState[]>([]);
  const [imageReady, setImageReady] = useState(false);

  const canvasRef = useRef<HTMLCanvasElement>(null);
  const imageRef = useRef<HTMLImageElement | null>(null);
  const surfaceRef = useRef<HTMLDivElement>(null);
  const cropRef = useRef(crop);
  cropRef.current = crop;
  const annotationsRef = useRef(annotations);
  annotationsRef.current = annotations;
  const draftRef = useRef(draftAnnotation);
  draftRef.current = draftAnnotation;

  const dragRef = useRef<{
    pointerId: number;
    tool: EditorTool;
    cropMode?: CropDragMode;
    startPoint: NormalizedPoint;
    startCrop: NormalizedRect;
    snapshotPushed: boolean;
  } | null>(null);

  // Load source image once for both live canvas preview and full-resolution export.
  useEffect(() => {
    setImageReady(false);
    const img = new Image();
    img.onload = () => {
      imageRef.current = img;
      setImageReady(true);
    };
    img.src = imageUrl;
    return () => {
      img.onload = null;
    };
  }, [imageUrl]);

  const pushHistory = useCallback((snapshot: ScreenBotEditState) => {
    setHistory((prev) => [...prev.slice(-39), snapshot]);
  }, []);

  const handleUndo = useCallback(() => {
    setHistory((prev) => {
      if (prev.length === 0) return prev;
      const last = prev[prev.length - 1]!;
      setCrop(last.crop);
      setAnnotations(last.annotations);
      return prev.slice(0, -1);
    });
  }, []);

  const handleReset = useCallback(() => {
    if (!hasEffectiveEdits({ crop: cropRef.current, annotations: annotationsRef.current })) {
      return;
    }
    pushHistory({ crop: cropRef.current, annotations: annotationsRef.current });
    setCrop(null);
    setAnnotations([]);
  }, [pushHistory]);

  const handleApply = useCallback(() => {
    const finalState: ScreenBotEditState = {
      crop: isFullImageCrop(cropRef.current) ? null : cropRef.current,
      annotations: annotationsRef.current,
    };
    if (!hasEffectiveEdits(finalState)) {
      onApply(EMPTY_EDIT_STATE, null);
      return;
    }
    const img = imageRef.current;
    if (!img) {
      onApply(finalState, null);
      return;
    }
    try {
      const exported = exportEditedScreenshot(img, finalState);
      onApply(finalState, exported);
    } catch {
      onApply(finalState, null);
    }
  }, [onApply]);

  // Render live canvas preview whenever source image, annotations, or viewport size changes.
  const paintCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    const img = imageRef.current;
    if (!canvas || !img) return;
    const rect = canvas.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    const targetW = Math.max(1, Math.round(rect.width * dpr));
    const targetH = Math.max(1, Math.round(rect.height * dpr));
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    const list = draftRef.current ? [...annotationsRef.current, draftRef.current] : annotationsRef.current;
    renderAnnotatedScene(ctx, img, list, targetW, targetH);
  }, []);

  useLayoutEffect(() => {
    if (imageReady) paintCanvas();
  }, [imageReady, annotations, draftAnnotation, paintCanvas]);

  useEffect(() => {
    const onResize = () => {
      if (imageReady) paintCanvas();
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [imageReady, paintCanvas]);

  // Editor keyboard shortcuts (Esc cancel, Enter apply, Cmd/Ctrl+Z undo, 1-4 switch tools).
  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onCancel();
        return;
      }
      if (event.key === "Enter") {
        event.preventDefault();
        event.stopPropagation();
        handleApply();
        return;
      }
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "z") {
        event.preventDefault();
        event.stopPropagation();
        handleUndo();
        return;
      }
      if (!event.metaKey && !event.ctrlKey && !event.altKey) {
        if (event.key === "1") setTool("crop");
        else if (event.key === "2") setTool("rect");
        else if (event.key === "3") setTool("ellipse");
        else if (event.key === "4") setTool("mosaic");
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [handleApply, handleUndo, onCancel]);

  const pointFromEvent = (event: ReactPointerEvent): NormalizedPoint => {
    const box = surfaceRef.current?.getBoundingClientRect();
    if (!box || box.width <= 0 || box.height <= 0) return { x: 0, y: 0 };
    return {
      x: clamp01((event.clientX - box.left) / box.width),
      y: clamp01((event.clientY - box.top) / box.height),
    };
  };

  const beginCropDrag = (
    event: ReactPointerEvent,
    mode: CropDragMode,
  ) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    const pt = pointFromEvent(event);
    const startCrop = cropRef.current ?? FULL_RECT;
    dragRef.current = {
      pointerId: event.pointerId,
      tool: "crop",
      cropMode: mode,
      startPoint: pt,
      startCrop,
      snapshotPushed: false,
    };
    surfaceRef.current?.setPointerCapture?.(event.pointerId);
  };

  const onSurfacePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    const target = event.target as HTMLElement;
    if (target.closest(".screenbot-editor-toolbar")) return;
    event.preventDefault();
    const pt = pointFromEvent(event);

    if (tool === "crop") {
      beginCropDrag(event, "new");
      return;
    }

    dragRef.current = {
      pointerId: event.pointerId,
      tool,
      startPoint: pt,
      startCrop: cropRef.current ?? FULL_RECT,
      snapshotPushed: false,
    };
    surfaceRef.current?.setPointerCapture?.(event.pointerId);

    if (tool === "rect" || tool === "ellipse") {
      setDraftAnnotation({
        kind: tool,
        rect: { x: pt.x, y: pt.y, width: 0, height: 0 },
        color,
        strokeRatio: DEFAULT_STROKE_RATIO,
      });
    } else if (tool === "mosaic") {
      setDraftAnnotation({
        kind: "mosaic",
        points: [pt],
        brushRatio: DEFAULT_MOSAIC_BRUSH_RATIO,
        blockRatio: DEFAULT_MOSAIC_BLOCK_RATIO,
      });
    }
  };

  const onSurfacePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    const pt = pointFromEvent(event);

    if (drag.tool === "crop") {
      if (!drag.snapshotPushed) {
        drag.snapshotPushed = true;
        pushHistory({ crop: cropRef.current, annotations: annotationsRef.current });
      }
      const mode = drag.cropMode ?? "new";
      const s = drag.startCrop;
      const dx = pt.x - drag.startPoint.x;
      const dy = pt.y - drag.startPoint.y;

      if (mode === "new") {
        const next = normalizeRectFromPoints(drag.startPoint, pt);
        if (next.width >= MIN_CROP_SIZE && next.height >= MIN_CROP_SIZE) {
          setCrop(clampCropRect(next));
        }
        return;
      }
      if (mode === "move") {
        setCrop(clampCropRect({ x: s.x + dx, y: s.y + dy, width: s.width, height: s.height }));
        return;
      }

      let left = s.x;
      let top = s.y;
      let right = s.x + s.width;
      let bottom = s.y + s.height;
      if (mode.includes("w")) left = Math.min(right - MIN_CROP_SIZE, clamp01(s.x + dx));
      if (mode.includes("e")) right = Math.max(left + MIN_CROP_SIZE, clamp01(s.x + s.width + dx));
      if (mode.includes("n")) top = Math.min(bottom - MIN_CROP_SIZE, clamp01(s.y + dy));
      if (mode.includes("s")) bottom = Math.max(top + MIN_CROP_SIZE, clamp01(s.y + s.height + dy));
      setCrop(clampCropRect({ x: left, y: top, width: right - left, height: bottom - top }));
      return;
    }

    if (drag.tool === "rect" || drag.tool === "ellipse") {
      setDraftAnnotation({
        kind: drag.tool,
        rect: normalizeRectFromPoints(drag.startPoint, pt),
        color,
        strokeRatio: DEFAULT_STROKE_RATIO,
      });
    } else if (drag.tool === "mosaic") {
      setDraftAnnotation((prev) => {
        if (!prev || prev.kind !== "mosaic") return prev;
        const last = prev.points[prev.points.length - 1];
        if (last && Math.hypot(pt.x - last.x, pt.y - last.y) < 0.002) return prev;
        return { ...prev, points: [...prev.points, pt] };
      });
    }
  };

  const finishDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) return;
    dragRef.current = null;
    if (surfaceRef.current?.hasPointerCapture?.(event.pointerId)) {
      surfaceRef.current.releasePointerCapture(event.pointerId);
    }

    if (drag.tool === "crop") {
      if (isFullImageCrop(cropRef.current)) setCrop(null);
      return;
    }

    const finished = draftRef.current;
    setDraftAnnotation(null);
    if (!finished) return;

    const valid =
      finished.kind === "mosaic"
        ? finished.points.length > 0
        : finished.rect.width >= 0.004 || finished.rect.height >= 0.004;
    if (!valid) return;

    pushHistory({ crop: cropRef.current, annotations: annotationsRef.current });
    setAnnotations((prev) => [...prev, finished]);
  };

  const activeCrop = crop ?? FULL_RECT;
  const hasCrop = !isFullImageCrop(crop);
  const canReset = hasEffectiveEdits({ crop, annotations });
  const showColorBar = tool === "rect" || tool === "ellipse";

  const cropPixelLabel = (() => {
    const img = imageRef.current;
    if (!img || !hasCrop) return null;
    const natW = img.naturalWidth || img.width;
    const natH = img.naturalHeight || img.height;
    return `${Math.round(activeCrop.width * natW)} × ${Math.round(activeCrop.height * natH)}`;
  })();

  return (
    <div
      ref={surfaceRef}
      data-testid="screenbot-image-editor"
      className="screenbot-editor"
      data-hit=""
      data-tool={tool}
      role="dialog"
      aria-label={t("screenbotEditorTitle")}
      onPointerDown={onSurfacePointerDown}
      onPointerMove={onSurfacePointerMove}
      onPointerUp={finishDrag}
      onPointerCancel={finishDrag}
    >
      {/* Live full-screen annotated canvas */}
      <canvas ref={canvasRef} className="screenbot-editor-canvas" />

      {/* Subtle dim scrim outside the crop box */}
      <div className="screenbot-editor-scrim" aria-hidden="true">
        <div
          className="screenbot-editor-shade"
          style={{ top: 0, left: 0, right: 0, height: `${activeCrop.y * 100}%` }}
        />
        <div
          className="screenbot-editor-shade"
          style={{
            top: `${(activeCrop.y + activeCrop.height) * 100}%`,
            left: 0,
            right: 0,
            bottom: 0,
          }}
        />
        <div
          className="screenbot-editor-shade"
          style={{
            top: `${activeCrop.y * 100}%`,
            height: `${activeCrop.height * 100}%`,
            left: 0,
            width: `${activeCrop.x * 100}%`,
          }}
        />
        <div
          className="screenbot-editor-shade"
          style={{
            top: `${activeCrop.y * 100}%`,
            height: `${activeCrop.height * 100}%`,
            left: `${(activeCrop.x + activeCrop.width) * 100}%`,
            right: 0,
          }}
        />
      </div>

      {/* Crop frame & 8 resize handles */}
      <div
        className="screenbot-crop-box"
        data-cropped={hasCrop || undefined}
        style={{
          left: `${activeCrop.x * 100}%`,
          top: `${activeCrop.y * 100}%`,
          width: `${activeCrop.width * 100}%`,
          height: `${activeCrop.height * 100}%`,
          pointerEvents: tool === "crop" ? "auto" : "none",
        }}
        onPointerDown={(event) => {
          if (tool === "crop" && hasCrop) {
            beginCropDrag(event, "move");
          }
        }}
      >
        {hasCrop && (
          <div className="screenbot-crop-grid" aria-hidden="true">
            <span className="is-v1" />
            <span className="is-v2" />
            <span className="is-h1" />
            <span className="is-h2" />
          </div>
        )}
        {cropPixelLabel && <div className="screenbot-crop-size">{cropPixelLabel}</div>}
        {tool === "crop" &&
          CROP_HANDLES.map((handle) => (
            <div
              key={handle.id}
              className={`screenbot-crop-handle ${handle.cls}`}
              onPointerDown={(event) => beginCropDrag(event, handle.id)}
            />
          ))}
      </div>

      {/* Subtle hint pill when entering crop mode with full screen selected */}
      {tool === "crop" && !hasCrop && annotations.length === 0 && (
        <div className="screenbot-editor-hint" aria-hidden="true">
          {t("screenbotEditorCropHint")}
        </div>
      )}

      {/* Floating frosted-glass editing toolbar */}
      <div
        className="screenbot-editor-toolbar"
        data-hit=""
        onPointerDown={(event) => event.stopPropagation()}
      >
        <div className="screenbot-editor-group" role="group" aria-label={t("screenbotEditorTitle")}>
          <button
            type="button"
            className="screenbot-editor-btn"
            data-active={tool === "crop" || undefined}
            aria-pressed={tool === "crop"}
            aria-label={t("screenbotToolCrop")}
            title={`${t("screenbotToolCrop")} (1)`}
            onClick={() => setTool("crop")}
          >
            <Crop size={15} strokeWidth={2} />
            <span>{t("screenbotToolCrop")}</span>
          </button>
          <button
            type="button"
            className="screenbot-editor-btn"
            data-active={tool === "rect" || undefined}
            aria-pressed={tool === "rect"}
            aria-label={t("screenbotToolRect")}
            title={`${t("screenbotToolRect")} (2)`}
            onClick={() => setTool("rect")}
          >
            <Square size={15} strokeWidth={2} />
            <span>{t("screenbotToolRect")}</span>
          </button>
          <button
            type="button"
            className="screenbot-editor-btn"
            data-active={tool === "ellipse" || undefined}
            aria-pressed={tool === "ellipse"}
            aria-label={t("screenbotToolEllipse")}
            title={`${t("screenbotToolEllipse")} (3)`}
            onClick={() => setTool("ellipse")}
          >
            <Circle size={15} strokeWidth={2} />
            <span>{t("screenbotToolEllipse")}</span>
          </button>
          <button
            type="button"
            className="screenbot-editor-btn"
            data-active={tool === "mosaic" || undefined}
            aria-pressed={tool === "mosaic"}
            aria-label={t("screenbotToolMosaic")}
            title={`${t("screenbotToolMosaic")} (4)`}
            onClick={() => setTool("mosaic")}
          >
            <Grid3X3 size={15} strokeWidth={2} />
            <span>{t("screenbotToolMosaic")}</span>
          </button>
        </div>

        {showColorBar && (
          <>
            <span className="screenbot-editor-sep" aria-hidden="true" />
            <div className="screenbot-editor-colors">
              {DEFAULT_ANNOTATION_COLORS.map((swatch) => (
                <button
                  key={swatch}
                  type="button"
                  className="screenbot-color-dot"
                  data-active={color === swatch || undefined}
                  aria-label={swatch}
                  aria-pressed={color === swatch}
                  style={{ ["--swatch" as string]: swatch }}
                  onClick={() => setColor(swatch)}
                />
              ))}
            </div>
          </>
        )}

        <span className="screenbot-editor-sep" aria-hidden="true" />

        <div className="screenbot-editor-group">
          <button
            type="button"
            className="screenbot-editor-icon-btn"
            disabled={history.length === 0}
            aria-label={t("screenbotEditorUndo")}
            title={`${t("screenbotEditorUndo")} (⌘Z)`}
            onClick={handleUndo}
          >
            <Undo2 size={15} strokeWidth={2} />
          </button>
          <button
            type="button"
            className="screenbot-editor-icon-btn"
            disabled={!canReset}
            aria-label={t("screenbotEditorReset")}
            title={t("screenbotEditorReset")}
            onClick={handleReset}
          >
            <RotateCcw size={14} strokeWidth={2} />
          </button>
        </div>

        <span className="screenbot-editor-sep" aria-hidden="true" />

        <div className="screenbot-editor-group">
          <button
            type="button"
            className="screenbot-editor-icon-btn"
            aria-label={t("cancel")}
            title={`${t("cancel")} (Esc)`}
            onClick={onCancel}
          >
            <X size={15} strokeWidth={2.2} />
          </button>
          <button
            type="button"
            className="screenbot-editor-done"
            aria-label={t("screenbotEditorDone")}
            title={`${t("screenbotEditorDone")} (Enter)`}
            onClick={handleApply}
          >
            <Check size={14} strokeWidth={2.6} />
            <span>{t("screenbotEditorDone")}</span>
          </button>
        </div>
      </div>
    </div>
  );
}
