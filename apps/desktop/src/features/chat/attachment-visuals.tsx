export {
  FileGlyph,
  fileGlyphVariant,
  formatAttachmentSize,
  type FileGlyphVariant,
} from "../../components/ui/FileGlyph";

/**
 * Photo layout geometry for BotSeat chat attachment rows and standalone thumbnails.
 */

/** Shared sizing bounds for multi-photo rows inside chat messages. */
export const IMAGE_ROW = {
  height: 200,
  minHeight: 64,
  gap: 6,
  maxFoldedTiles: 3,
  maxTileWidth: 320,
  defaultAspect: 4 / 3,
} as const;

/** Bounding box constraints for a single standalone message photo (aspect-preserving, no upscale). */
export const SINGLE_IMAGE = {
  maxWidth: 320,
  maxHeight: 300,
  minHeight: 64,
  fallbackWidth: 320,
  fallbackHeight: 180,
} as const;

export interface ImageRowPlan {
  height: number;
  widths: number[];
  /** Count of photos collapsed behind the "+N" overlay (including that tile), or 0 if none fold. */
  foldedCount: number;
}

export type ImageSize = { width?: number; height?: number } | null | undefined;

function hasKnownDimensions(size: ImageSize): size is { width: number; height: number } {
  return (
    typeof size?.width === "number" &&
    Number.isFinite(size.width) &&
    size.width > 0 &&
    typeof size?.height === "number" &&
    Number.isFinite(size.height) &&
    size.height > 0
  );
}

/** Computes dimensions for a single message thumbnail inside the 320x300 envelope. */
export function planSingleImage(
  size: ImageSize,
  available: number,
): { width: number; height: number } | null {
  if (available <= 0) return null;
  const widthCap = Math.min(SINGLE_IMAGE.maxWidth, available);
  const srcW = hasKnownDimensions(size) ? size.width : SINGLE_IMAGE.fallbackWidth;
  const srcH = hasKnownDimensions(size) ? size.height : SINGLE_IMAGE.fallbackHeight;
  const ratio = srcW / srcH;

  const targetW = Math.min(srcW, widthCap, ratio * SINGLE_IMAGE.maxHeight);
  const width = Math.max(1, Math.round(targetW));
  const scaledH = Math.round(targetW / ratio);
  const minBound = Math.min(srcH, SINGLE_IMAGE.minHeight);
  const height = Math.max(1, Math.max(minBound, Math.min(SINGLE_IMAGE.maxHeight, scaledH)));
  return { width, height };
}

function resolveAspect(size: ImageSize): number {
  return hasKnownDimensions(size) ? size.width / size.height : IMAGE_ROW.defaultAspect;
}

function resolveMaxHeight(size: ImageSize): number {
  if (!hasKnownDimensions(size)) return IMAGE_ROW.height;
  return Math.max(Math.min(size.height, IMAGE_ROW.height), IMAGE_ROW.minHeight);
}

function clampTileWidth(ratio: number, rowHeight: number, maxBudget: number): number {
  return Math.min(Math.round(rowHeight * ratio), IMAGE_ROW.maxTileWidth, maxBudget);
}

function computeRowWidths(
  ratios: readonly number[],
  tileCount: number,
  rowHeight: number,
  maxBudget: number,
): number[] {
  const widths: number[] = [];
  for (let i = 0; i < tileCount; i += 1) {
    widths.push(clampTileWidth(ratios[i] ?? 0, rowHeight, maxBudget));
  }
  return widths;
}

function totalRowWidth(
  ratios: readonly number[],
  tileCount: number,
  rowHeight: number,
  gap: number,
  maxBudget: number,
): number {
  let span = Math.max(0, tileCount - 1) * gap;
  for (let i = 0; i < tileCount; i += 1) {
    span += clampTileWidth(ratios[i] ?? 0, rowHeight, maxBudget);
  }
  return span;
}

function solveRowHeight(
  ratios: readonly number[],
  caps: readonly number[],
  tileCount: number,
  maxBudget: number,
  gap: number,
): number {
  let hLimit: number = IMAGE_ROW.height;
  let ratioTotal = 0;
  for (let i = 0; i < tileCount; i += 1) {
    hLimit = Math.min(hLimit, caps[i] ?? IMAGE_ROW.height);
    ratioTotal += ratios[i] ?? 0;
  }
  if (ratioTotal <= 0) return 0;

  const netSpace = maxBudget - Math.max(0, tileCount - 1) * gap;
  let candidate = Math.min(hLimit, Math.ceil(netSpace / ratioTotal));
  while (candidate > 0 && totalRowWidth(ratios, tileCount, candidate, gap, maxBudget) > maxBudget) {
    candidate -= 1;
  }
  return candidate;
}

export function planImageRow(
  sizes: readonly ImageSize[],
  available: number,
  gap: number = IMAGE_ROW.gap,
): ImageRowPlan {
  const total = sizes.length;
  if (available <= 0) {
    return { height: IMAGE_ROW.height, widths: [], foldedCount: total };
  }
  if (total === 1) {
    const box = planSingleImage(sizes[0], available);
    return box
      ? { height: box.height, widths: [box.width], foldedCount: 0 }
      : { height: IMAGE_ROW.height, widths: [], foldedCount: 1 };
  }

  const ratios = sizes.map(resolveAspect);
  const caps = sizes.map(resolveMaxHeight);
  const sharedCap = caps.reduce((min, val) => Math.min(min, val), IMAGE_ROW.height as number);

  if (totalRowWidth(ratios, total, sharedCap, gap, available) <= available) {
    const widths = computeRowWidths(ratios, total, sharedCap, available);
    return { height: sharedCap, widths, foldedCount: 0 };
  }

  const maxVisible = Math.min(IMAGE_ROW.maxFoldedTiles, total);
  for (let visibleCount = maxVisible; visibleCount >= 2; visibleCount -= 1) {
    const resolvedHeight = solveRowHeight(ratios, caps, visibleCount, available, gap);
    if (resolvedHeight < IMAGE_ROW.minHeight) continue;
    return {
      height: resolvedHeight,
      widths: computeRowWidths(ratios, visibleCount, resolvedHeight, available),
      foldedCount: visibleCount < total ? total - (visibleCount - 1) : 0,
    };
  }

  const fallbackSingle = planSingleImage(sizes[0], available);
  return fallbackSingle
    ? {
        height: fallbackSingle.height,
        widths: [fallbackSingle.width],
        foldedCount: total > 1 ? total : 0,
      }
    : { height: IMAGE_ROW.height, widths: [], foldedCount: total };
}

export interface ImageRowsPlanRow {
  /** Starting photo index for this row within the message attachment array. */
  start: number;
  height: number;
  widths: number[];
}

/**
 * Arranges message photos across one or more uniform-height rows so every image
 * remains directly clickable without hiding any behind an overflow counter.
 */
export function planImageRows(
  sizes: readonly ImageSize[],
  available: number,
  gap: number = IMAGE_ROW.gap,
): ImageRowsPlanRow[] {
  const layout: ImageRowsPlanRow[] = [];
  let cursor = 0;

  while (cursor < sizes.length) {
    const remaining = sizes.slice(cursor);
    let chosenCount = 1;
    let best = planImageRow(remaining.slice(0, 1), available, gap);

    for (let batch = remaining.length; batch > 1; batch -= 1) {
      const probe = planImageRow(remaining.slice(0, batch), available, gap);
      if (probe.foldedCount === 0 && probe.widths.length === batch) {
        best = probe;
        chosenCount = batch;
        break;
      }
    }

    if (best.widths.length === 0) break;
    layout.push({ start: cursor, height: best.height, widths: best.widths });
    cursor += chosenCount;
  }

  return layout;
}

/** Maximum pixel width allotted to a photo row inside a chat column. */
export const imageRowWidth = (column: number) =>
  Math.max(0, Math.min(column * 0.8, 560, column - 82));
