export {
  FileGlyph,
  fileGlyphVariant,
  formatAttachmentSize,
  type FileGlyphVariant,
} from "../../components/ui/FileGlyph";

/**
 * Attachment visuals replicated from OutcomeGo's desktop chat (`attachment-visuals.tsx`):
 * the 40pt paper file glyph, compact sizes, and the one-height photo row.
 */

/**
 * How a message's photos share one row: every photo keeps its shape at one height (at most
 * 200, the shortest photo's own height when smaller, never under 64), and no single tile
 * exceeds `maxTileWidth` (320px, matching OutcomeGo's desktop message thumbnail width cap).
 */
export const IMAGE_ROW = {
  height: 200,
  minHeight: 64,
  gap: 6,
  maxFoldedTiles: 3,
  maxTileWidth: 320,
  defaultAspect: 4 / 3,
} as const;

/**
 * Single-photo thumbnail bounds replicated from OutcomeGo's `ImageAttachment` (`variant="message"`):
 * fits inside 320x300 preserving aspect ratio without upscaling, defaulting to 320x180 before decode.
 */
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
  /** Photos behind the last tile's "+N", counting that tile's own photo; 0 when nothing folds. */
  foldedCount: number;
}

export type ImageSize = { width?: number; height?: number } | null | undefined;

const hasValidSize = (size: ImageSize): size is { width: number; height: number } =>
  typeof size?.width === "number" &&
  Number.isFinite(size.width) &&
  size.width > 0 &&
  typeof size?.height === "number" &&
  Number.isFinite(size.height) &&
  size.height > 0;

/** Computes a single photo's thumbnail dimensions matching OutcomeGo's 320x300 aspect-preserving box. */
export function planSingleImage(
  size: ImageSize,
  available: number,
): { width: number; height: number } | null {
  if (available <= 0) return null;
  const maxWidth = Math.min(SINGLE_IMAGE.maxWidth, available);
  const naturalWidth = hasValidSize(size) ? size.width : SINGLE_IMAGE.fallbackWidth;
  const naturalHeight = hasValidSize(size) ? size.height : SINGLE_IMAGE.fallbackHeight;
  const aspect = naturalWidth / naturalHeight;
  const rawWidth = Math.min(naturalWidth, maxWidth, aspect * SINGLE_IMAGE.maxHeight);
  const width = Math.max(1, Math.round(rawWidth));
  const rawHeight = rawWidth / aspect;
  const height = Math.max(
    Math.min(naturalHeight, SINGLE_IMAGE.minHeight),
    Math.min(SINGLE_IMAGE.maxHeight, Math.round(rawHeight)),
  );
  return { width, height: Math.max(1, height) };
}

const aspectOf = (size: ImageSize) =>
  !hasValidSize(size) ? IMAGE_ROW.defaultAspect : size.width / size.height;
const ceilingOf = (size: ImageSize) =>
  !hasValidSize(size)
    ? IMAGE_ROW.height
    : Math.max(Math.min(size.height, IMAGE_ROW.height), IMAGE_ROW.minHeight);
const tileWidth = (aspect: number, height: number, available: number) =>
  Math.min(Math.round(height * aspect), IMAGE_ROW.maxTileWidth, available);
const occupied = (aspects: number[], count: number, height: number, gap: number, available: number) => {
  let total = Math.max(0, count - 1) * gap;
  for (let index = 0; index < count; index++) {
    total += tileWidth(aspects[index] ?? 0, height, available);
  }
  return total;
};
const widthsAt = (aspects: number[], count: number, height: number, available: number) =>
  Array.from({ length: count }, (_, index) =>
    tileWidth(aspects[index] ?? 0, height, available),
  );
const fittedHeight = (
  aspects: number[],
  ceilings: number[],
  count: number,
  available: number,
  gap: number,
) => {
  let height: number = IMAGE_ROW.height;
  let aspectSum = 0;
  for (let index = 0; index < count; index++) {
    height = Math.min(height, ceilings[index] ?? IMAGE_ROW.height);
    aspectSum += aspects[index] ?? 0;
  }
  if (aspectSum <= 0) return 0;
  const room = available - Math.max(0, count - 1) * gap;
  for (
    height = Math.min(height, Math.ceil(room / aspectSum));
    height > 0 && occupied(aspects, count, height, gap, available) > available;

  )
    height--;
  return height;
};

export function planImageRow(
  sizes: readonly ImageSize[],
  available: number,
  gap: number = IMAGE_ROW.gap,
): ImageRowPlan {
  const count = sizes.length;
  if (available <= 0) return { height: IMAGE_ROW.height, widths: [], foldedCount: count };
  if (count === 1) {
    const single = planSingleImage(sizes[0], available);
    return single
      ? { height: single.height, widths: [single.width], foldedCount: 0 }
      : { height: IMAGE_ROW.height, widths: [], foldedCount: 1 };
  }
  const aspects = sizes.map(aspectOf);
  const ceilings = sizes.map(ceilingOf);
  const ceiling = ceilings.reduce(
    (lowest, value) => Math.min(lowest, value),
    IMAGE_ROW.height as number,
  );
  if (occupied(aspects, count, ceiling, gap, available) <= available) {
    return { height: ceiling, widths: widthsAt(aspects, count, ceiling, available), foldedCount: 0 };
  }
  for (let tiles = Math.min(IMAGE_ROW.maxFoldedTiles, count); tiles > 1; tiles--) {
    const height = fittedHeight(aspects, ceilings, tiles, available, gap);
    if (height >= IMAGE_ROW.minHeight) {
      return {
        height,
        widths: widthsAt(aspects, tiles, height, available),
        foldedCount: tiles < count ? count - (tiles - 1) : 0,
      };
    }
  }
  const single = planSingleImage(sizes[0], available);
  return single
    ? { height: single.height, widths: [single.width], foldedCount: count > 1 ? count : 0 }
    : { height: IMAGE_ROW.height, widths: [], foldedCount: count };
}

export interface ImageRowsPlanRow {
  /** Index of the row's first photo in the message. */
  start: number;
  height: number;
  widths: number[];
}

/**
 * Splits a message's photos into OutcomeGo-style rows without folding any away: each row takes
 * as many photos as fit at one height, so every photo stays reachable from the chat.
 */
export function planImageRows(
  sizes: readonly ImageSize[],
  available: number,
  gap: number = IMAGE_ROW.gap,
): ImageRowsPlanRow[] {
  const rows: ImageRowsPlanRow[] = [];
  let start = 0;
  while (start < sizes.length) {
    const rest = sizes.slice(start);
    let taken = 1;
    let plan = planImageRow(rest.slice(0, 1), available, gap);
    for (let count = rest.length; count > 1; count--) {
      const candidate = planImageRow(rest.slice(0, count), available, gap);
      if (candidate.foldedCount === 0 && candidate.widths.length === count) {
        plan = candidate;
        taken = count;
        break;
      }
    }
    if (plan.widths.length === 0) break;
    rows.push({ start, height: plan.height, widths: plan.widths });
    start += taken;
  }
  return rows;
}

/** The width a message's photo row may take in a chat column. */
export const imageRowWidth = (column: number) =>
  Math.max(0, Math.min(column * 0.8, 560, column - 82));
