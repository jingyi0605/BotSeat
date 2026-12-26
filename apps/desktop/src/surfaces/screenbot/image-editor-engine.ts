/**
 * Resolution-independent crop & annotation engine for ScreenBot screenshots.
 * All geometry is stored in normalized [0, 1] coordinates relative to the full captured
 * screenshot so preview rendering and full-Retina export stay pixel-accurate across DPRs.
 */

export interface NormalizedPoint {
  x: number;
  y: number;
}

export interface NormalizedRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type EditorTool = "crop" | "rect" | "ellipse" | "mosaic";

export type ScreenBotAnnotation =
  | {
      kind: "rect";
      rect: NormalizedRect;
      color: string;
      /** Stroke width expressed as a fraction of image min(width, height). */
      strokeRatio: number;
    }
  | {
      kind: "ellipse";
      rect: NormalizedRect;
      color: string;
      strokeRatio: number;
    }
  | {
      kind: "mosaic";
      points: NormalizedPoint[];
      /** Brush radius expressed as a fraction of image min(width, height). */
      brushRatio: number;
      /** Pixelation block size expressed as a fraction of image min(width, height). */
      blockRatio: number;
    };

export interface ScreenBotEditState {
  crop: NormalizedRect | null;
  annotations: ScreenBotAnnotation[];
}

export interface ExportedEditedImage {
  dataUrl: string;
  base64: string;
  mimeType: "image/png" | "image/jpeg";
  width: number;
  height: number;
}

export const DEFAULT_ANNOTATION_COLORS = [
  "#ff3b30",
  "#ff9f0a",
  "#30d158",
  "#0a84ff",
  "#ffffff",
] as const;

export const DEFAULT_STROKE_RATIO = 0.0038;
export const DEFAULT_MOSAIC_BRUSH_RATIO = 0.022;
export const DEFAULT_MOSAIC_BLOCK_RATIO = 0.014;
export const MIN_CROP_SIZE = 0.02;

export const EMPTY_EDIT_STATE: ScreenBotEditState = {
  crop: null,
  annotations: [],
};

export function clamp01(value: number): number {
  return Math.min(1, Math.max(0, value));
}

export function normalizeRectFromPoints(
  a: NormalizedPoint,
  b: NormalizedPoint,
): NormalizedRect {
  const x1 = clamp01(Math.min(a.x, b.x));
  const y1 = clamp01(Math.min(a.y, b.y));
  const x2 = clamp01(Math.max(a.x, b.x));
  const y2 = clamp01(Math.max(a.y, b.y));
  return { x: x1, y: y1, width: x2 - x1, height: y2 - y1 };
}

export function clampCropRect(rect: NormalizedRect): NormalizedRect {
  const width = Math.min(1, Math.max(MIN_CROP_SIZE, rect.width));
  const height = Math.min(1, Math.max(MIN_CROP_SIZE, rect.height));
  const x = Math.min(1 - width, Math.max(0, rect.x));
  const y = Math.min(1 - height, Math.max(0, rect.y));
  return { x, y, width, height };
}

export function isFullImageCrop(rect: NormalizedRect | null): boolean {
  if (!rect) return true;
  return (
    rect.x <= 0.002 &&
    rect.y <= 0.002 &&
    rect.width >= 0.996 &&
    rect.height >= 0.996
  );
}

export function hasEffectiveEdits(state: ScreenBotEditState): boolean {
  return !isFullImageCrop(state.crop) || state.annotations.length > 0;
}

/**
 * Pixelates the circular neighborhood around each point along a mosaic brush path by sampling
 * aligned block cells directly from `source` and painting opaque averaged/sampled blocks.
 */
function renderMosaicStroke(
  ctx: CanvasRenderingContext2D,
  source: HTMLImageElement | HTMLCanvasElement,
  sourceWidth: number,
  sourceHeight: number,
  annotation: Extract<ScreenBotAnnotation, { kind: "mosaic" }>,
  canvasWidth: number,
  canvasHeight: number,
) {
  if (annotation.points.length === 0) return;

  const minDim = Math.min(canvasWidth, canvasHeight);
  const blockPx = Math.max(6, Math.round(minDim * annotation.blockRatio));
  const radiusPx = Math.max(blockPx, Math.round(minDim * annotation.brushRatio));

  // Downscale the source once onto a tiny grid canvas so every block cell represents a clean
  // mosaic tile (GPU-accelerated nearest-neighbor upscale when drawn back).
  const gridW = Math.max(1, Math.ceil(canvasWidth / blockPx));
  const gridH = Math.max(1, Math.ceil(canvasHeight / blockPx));
  const pixelCanvas = document.createElement("canvas");
  pixelCanvas.width = gridW;
  pixelCanvas.height = gridH;
  const pCtx = pixelCanvas.getContext("2d");
  if (!pCtx) return;
  pCtx.imageSmoothingEnabled = true;
  pCtx.drawImage(source, 0, 0, sourceWidth, sourceHeight, 0, 0, gridW, gridH);

  // Build an alpha mask canvas covering only the painted brush cells (snapped to mosaic grid).
  const maskCanvas = document.createElement("canvas");
  maskCanvas.width = canvasWidth;
  maskCanvas.height = canvasHeight;
  const mCtx = maskCanvas.getContext("2d");
  if (!mCtx) {
    pixelCanvas.width = pixelCanvas.height = 0;
    return;
  }

  // Stamp filled circles along segments so fast drags leave no gaps, then composite pixelated tiles.
  const pts = annotation.points;
  mCtx.fillStyle = "#000";
  mCtx.strokeStyle = "#000";
  mCtx.lineCap = "round";
  mCtx.lineJoin = "round";
  mCtx.lineWidth = radiusPx * 2;
  mCtx.beginPath();
  mCtx.moveTo(pts[0]!.x * canvasWidth, pts[0]!.y * canvasHeight);
  if (pts.length === 1) {
    mCtx.arc(pts[0]!.x * canvasWidth, pts[0]!.y * canvasHeight, radiusPx, 0, Math.PI * 2);
    mCtx.fill();
  } else {
    for (let i = 1; i < pts.length; i++) {
      mCtx.lineTo(pts[i]!.x * canvasWidth, pts[i]!.y * canvasHeight);
    }
    mCtx.stroke();
  }

  mCtx.globalCompositeOperation = "source-in";
  mCtx.imageSmoothingEnabled = false;
  mCtx.drawImage(pixelCanvas, 0, 0, gridW, gridH, 0, 0, gridW * blockPx, gridH * blockPx);

  ctx.drawImage(maskCanvas, 0, 0);
  pixelCanvas.width = pixelCanvas.height = 0;
  maskCanvas.width = maskCanvas.height = 0;
}

/**
 * Draws the source screenshot plus all annotations (mosaic, rectangles, ellipses) onto `ctx`.
 */
export function renderAnnotatedScene(
  ctx: CanvasRenderingContext2D,
  source: HTMLImageElement | HTMLCanvasElement,
  annotations: readonly ScreenBotAnnotation[],
  canvasWidth: number,
  canvasHeight: number,
) {
  const srcW = source instanceof HTMLImageElement ? source.naturalWidth || source.width : source.width;
  const srcH = source instanceof HTMLImageElement ? source.naturalHeight || source.height : source.height;
  if (srcW <= 0 || srcH <= 0 || canvasWidth <= 0 || canvasHeight <= 0) return;

  ctx.clearRect(0, 0, canvasWidth, canvasHeight);
  ctx.imageSmoothingEnabled = true;
  ctx.drawImage(source, 0, 0, srcW, srcH, 0, 0, canvasWidth, canvasHeight);

  const minDim = Math.min(canvasWidth, canvasHeight);

  // Render mosaic strokes first so vector outlines (rect/ellipse) stay crisp on top.
  for (const ann of annotations) {
    if (ann.kind === "mosaic") {
      renderMosaicStroke(ctx, source, srcW, srcH, ann, canvasWidth, canvasHeight);
    }
  }

  for (const ann of annotations) {
    if (ann.kind === "mosaic") continue;
    const x = ann.rect.x * canvasWidth;
    const y = ann.rect.y * canvasHeight;
    const w = ann.rect.width * canvasWidth;
    const h = ann.rect.height * canvasHeight;
    if (w < 1 && h < 1) continue;

    const strokePx = Math.max(2, minDim * ann.strokeRatio);
    ctx.save();
    ctx.strokeStyle = ann.color;
    ctx.lineWidth = strokePx;
    ctx.lineJoin = "round";
    ctx.lineCap = "round";
    ctx.shadowColor = "rgba(0, 0, 0, 0.28)";
    ctx.shadowBlur = Math.max(2, strokePx * 0.8);

    if (ann.kind === "rect") {
      const r = Math.min(6, w / 4, h / 4);
      ctx.beginPath();
      if (typeof ctx.roundRect === "function") {
        ctx.roundRect(x, y, w, h, r);
      } else {
        ctx.rect(x, y, w, h);
      }
      ctx.stroke();
    } else if (ann.kind === "ellipse") {
      ctx.beginPath();
      ctx.ellipse(x + w / 2, y + h / 2, Math.max(0.5, w / 2), Math.max(0.5, h / 2), 0, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.restore();
  }
}

/**
 * Exports the full-resolution cropped & annotated screenshot as PNG (falling back to JPEG 92%
 * if the encoded PNG would exceed ~22 MiB).
 */
export function exportEditedScreenshot(
  source: HTMLImageElement,
  state: ScreenBotEditState,
): ExportedEditedImage {
  const natW = source.naturalWidth || source.width;
  const natH = source.naturalHeight || source.height;
  if (natW <= 0 || natH <= 0) {
    throw new Error("Source screenshot has invalid dimensions");
  }

  // First compose annotations at full native resolution.
  const fullCanvas = document.createElement("canvas");
  fullCanvas.width = natW;
  fullCanvas.height = natH;
  const fullCtx = fullCanvas.getContext("2d");
  if (!fullCtx) throw new Error("2D canvas context unavailable");
  renderAnnotatedScene(fullCtx, source, state.annotations, natW, natH);

  // Extract crop region (or keep full canvas if uncropped).
  const crop = isFullImageCrop(state.crop) ? null : clampCropRect(state.crop!);
  let outCanvas = fullCanvas;
  if (crop) {
    const sx = Math.round(crop.x * natW);
    const sy = Math.round(crop.y * natH);
    const sw = Math.max(1, Math.min(natW - sx, Math.round(crop.width * natW)));
    const sh = Math.max(1, Math.min(natH - sy, Math.round(crop.height * natH)));
    const cropped = document.createElement("canvas");
    cropped.width = sw;
    cropped.height = sh;
    const cCtx = cropped.getContext("2d");
    if (!cCtx) throw new Error("2D canvas context unavailable");
    cCtx.drawImage(fullCanvas, sx, sy, sw, sh, 0, 0, sw, sh);
    fullCanvas.width = fullCanvas.height = 0;
    outCanvas = cropped;
  }

  const outW = outCanvas.width;
  const outH = outCanvas.height;

  // Prefer PNG for crisp text/annotations; fall back to JPEG 92% if base64 exceeds ~22 MiB.
  let mimeType: "image/png" | "image/jpeg" = "image/png";
  let dataUrl = outCanvas.toDataURL("image/png");
  if (dataUrl.length > 29 * 1024 * 1024) {
    mimeType = "image/jpeg";
    dataUrl = outCanvas.toDataURL("image/jpeg", 0.92);
  }
  outCanvas.width = outCanvas.height = 0;

  const comma = dataUrl.indexOf(",");
  const base64 = comma >= 0 ? dataUrl.slice(comma + 1) : dataUrl;

  return {
    dataUrl,
    base64,
    mimeType,
    width: outW,
    height: outH,
  };
}
