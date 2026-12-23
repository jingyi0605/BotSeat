import { CircleHelp, Film, Image as ImageIcon, Music, Type } from "lucide-react";
import { cn } from "../../lib/cn";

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

/** "658B", "74kB", "1.2MB": compact attachment sizes. */
export function formatAttachmentSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "";
  const units = ["byte", "kilobyte", "megabyte", "gigabyte"] as const;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return new Intl.NumberFormat("en", {
    style: "unit",
    unit: units[unit],
    unitDisplay: "narrow",
    maximumFractionDigits: unit === 0 || value >= 10 ? 0 : 1,
  }).format(value);
}

export type FileGlyphVariant =
  | "pdf"
  | "docx"
  | "ppt"
  | "spreadsheet"
  | "keynote"
  | "generic"
  | "json"
  | "zip"
  | "image"
  | "video"
  | "audio"
  | "font"
  | "unknown";

const EXTENSION_VARIANTS: Record<string, FileGlyphVariant> = {
  doc: "docx",
  docx: "docx",
  key: "keynote",
  numbers: "spreadsheet",
  odp: "ppt",
  ods: "spreadsheet",
  odt: "docx",
  otf: "font",
  pages: "docx",
  ppt: "ppt",
  pptx: "ppt",
  rtf: "docx",
  ttf: "font",
  woff: "font",
  woff2: "font",
  pdf: "pdf",
  zip: "zip",
  gz: "zip",
  tgz: "zip",
  tar: "zip",
  "7z": "zip",
  rar: "zip",
  json: "json",
  csv: "spreadsheet",
  tsv: "spreadsheet",
  xls: "spreadsheet",
  xlsx: "spreadsheet",
  md: "generic",
  markdown: "generic",
  txt: "generic",
  log: "generic",
  html: "generic",
  xml: "generic",
  yaml: "generic",
  yml: "generic",
  js: "generic",
  ts: "generic",
  tsx: "generic",
  jsx: "generic",
  py: "generic",
  rs: "generic",
  go: "generic",
  sql: "generic",
  sh: "generic",
  css: "generic",
  toml: "generic",
  swift: "generic",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  heic: "image",
  svg: "image",
  bmp: "image",
  avif: "image",
  tif: "image",
  tiff: "image",
  mp4: "video",
  mov: "video",
  m4v: "video",
  webm: "video",
  mkv: "video",
  mp3: "audio",
  m4a: "audio",
  wav: "audio",
  aac: "audio",
  ogg: "audio",
  flac: "audio",
  opus: "audio",
};

/** A file's icon comes from its name; a name with no known extension falls back to its MIME type. */
export function fileGlyphVariant(fileName: string, mimeType = ""): FileGlyphVariant {
  const dot = fileName.lastIndexOf(".");
  const byName = EXTENSION_VARIANTS[dot > 0 ? fileName.slice(dot + 1).toLowerCase() : ""];
  if (byName) return byName;
  const mime = mimeType.toLowerCase();
  if (mime === "application/pdf") return "pdf";
  if (mime.startsWith("image/")) return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";
  if (mime.startsWith("text/")) return "generic";
  return "unknown";
}

/** A 40pt paper icon for a file: lines of ink and a colored band by type. */
export function FileGlyph({
  variant,
  className,
}: {
  variant: FileGlyphVariant;
  className?: string;
}) {
  const striped =
    variant === "pdf" ||
    variant === "docx" ||
    variant === "keynote" ||
    variant === "ppt" ||
    variant === "spreadsheet";
  const Glyph =
    variant === "image"
      ? ImageIcon
      : variant === "video"
        ? Film
        : variant === "audio"
          ? Music
          : variant === "font"
            ? Type
            : variant === "unknown"
              ? CircleHelp
              : null;
  return (
    <span aria-hidden className={cn("bs-file-glyph", className)} data-variant={variant}>
      <span className="bs-file-glyph-paper">
        {Glyph ? (
          <span className="bs-file-glyph-icon">
            {variant === "unknown" ? (
              <span className="text-[17px] font-normal leading-none">?</span>
            ) : (
              <Glyph className="size-4" strokeWidth={1.8} />
            )}
          </span>
        ) : variant === "zip" ? (
          <span className="flex flex-1 flex-col items-center gap-[3px] pt-1">
            {[0, 1, 2, 3, 4].map((index) => (
              <span
                className={cn(
                  "bs-file-glyph-ink h-[3px] w-[5px]",
                  index % 2 ? "translate-x-[2.5px]" : "-translate-x-[2.5px]",
                )}
                key={index}
              />
            ))}
          </span>
        ) : (
          <span className={cn("flex flex-col gap-[3px] p-1", striped ? "h-7" : "flex-1")}>
            <span className="bs-file-glyph-ink h-1 w-6" />
            {striped ? (
              <span className="flex h-[11px] gap-[2px]">
                <span className="flex w-[11px] flex-col gap-[3px]">
                  <span className="bs-file-glyph-ink h-1 w-[11px]" />
                  <span className="bs-file-glyph-ink h-1 w-[11px]" />
                </span>
                <span className="bs-file-glyph-ink h-[11px] w-[11px]" />
              </span>
            ) : (
              <>
                <span className="bs-file-glyph-ink h-1 w-5" />
                <span className="bs-file-glyph-ink h-1 w-6" />
                <span className="bs-file-glyph-ink h-1 w-4" />
              </>
            )}
          </span>
        )}
        {striped ? <span className="bs-file-glyph-stripe" data-variant={variant} /> : null}
      </span>
    </span>
  );
}
