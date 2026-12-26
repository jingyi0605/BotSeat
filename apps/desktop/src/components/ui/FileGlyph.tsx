import { Film, Music, Type, Image as ImageIcon, CircleHelp, type LucideIcon } from "lucide-react";
import { cn } from "../../lib/cn";

const BYTE_UNITS = ["byte", "kilobyte", "megabyte", "gigabyte"] as const;

/** Formats byte counts into compact narrow labels such as "658B", "74kB", or "1.2MB". */
export function formatAttachmentSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "";
  let scaled = bytes;
  let unitIdx = 0;
  for (; scaled >= 1024 && unitIdx < BYTE_UNITS.length - 1; unitIdx += 1) {
    scaled /= 1024;
  }
  const decimals = unitIdx === 0 || scaled >= 10 ? 0 : 1;
  return new Intl.NumberFormat("en", {
    style: "unit",
    unit: BYTE_UNITS[unitIdx],
    unitDisplay: "narrow",
    maximumFractionDigits: decimals,
  }).format(scaled);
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

const EXTENSIONS_BY_VARIANT: Readonly<Record<Exclude<FileGlyphVariant, "unknown">, readonly string[]>> = {
  pdf: ["pdf"],
  docx: ["doc", "docx", "odt", "pages", "rtf"],
  ppt: ["ppt", "pptx", "odp"],
  keynote: ["key"],
  spreadsheet: ["xls", "xlsx", "csv", "tsv", "ods", "numbers"],
  json: ["json"],
  zip: ["zip", "gz", "tgz", "tar", "7z", "rar"],
  font: ["ttf", "otf", "woff", "woff2"],
  image: ["png", "jpg", "jpeg", "gif", "webp", "heic", "svg", "bmp", "avif", "tif", "tiff"],
  video: ["mp4", "mov", "m4v", "webm", "mkv"],
  audio: ["mp3", "m4a", "wav", "aac", "ogg", "flac", "opus"],
  generic: [
    "md",
    "markdown",
    "txt",
    "log",
    "html",
    "xml",
    "yaml",
    "yml",
    "js",
    "ts",
    "tsx",
    "jsx",
    "py",
    "rs",
    "go",
    "sql",
    "sh",
    "css",
    "toml",
    "swift",
  ],
};

const EXT_TO_VARIANT: ReadonlyMap<string, FileGlyphVariant> = (() => {
  const lookup = new Map<string, FileGlyphVariant>();
  for (const [variant, exts] of Object.entries(EXTENSIONS_BY_VARIANT)) {
    for (const ext of exts) {
      lookup.set(ext, variant as FileGlyphVariant);
    }
  }
  return lookup;
})();

const STRIPED_VARIANTS: ReadonlySet<FileGlyphVariant> = new Set([
  "pdf",
  "docx",
  "keynote",
  "ppt",
  "spreadsheet",
]);

const MEDIA_GLYPH_ICONS: Partial<Record<FileGlyphVariant, LucideIcon>> = {
  image: ImageIcon,
  video: Film,
  audio: Music,
  font: Type,
  unknown: CircleHelp,
};

/** Infers the file glyph variant from the filename extension, falling back to MIME type. */
export function fileGlyphVariant(fileName: string, mimeType = ""): FileGlyphVariant {
  const sep = fileName.lastIndexOf(".");
  if (sep > 0) {
    const ext = fileName.slice(sep + 1).toLowerCase();
    const matched = EXT_TO_VARIANT.get(ext);
    if (matched) return matched;
  }
  const normalizedMime = mimeType.toLowerCase();
  if (normalizedMime === "application/pdf") return "pdf";
  if (normalizedMime.startsWith("image/")) return "image";
  if (normalizedMime.startsWith("video/")) return "video";
  if (normalizedMime.startsWith("audio/")) return "audio";
  if (normalizedMime.startsWith("text/")) return "generic";
  return "unknown";
}

function renderPaperBody(variant: FileGlyphVariant, hasStripe: boolean) {
  const IconComp = MEDIA_GLYPH_ICONS[variant];
  if (IconComp) {
    return (
      <span className="bs-file-glyph-icon">
        {variant === "unknown" ? (
          <span className="text-[17px] font-normal leading-none">?</span>
        ) : (
          <IconComp className="size-4" strokeWidth={1.8} />
        )}
      </span>
    );
  }

  if (variant === "zip") {
    return (
      <span className="flex flex-1 flex-col items-center gap-[3px] pt-1">
        {[0, 1, 2, 3, 4].map((tooth) => (
          <span
            key={tooth}
            className={cn(
              "bs-file-glyph-ink h-[3px] w-[5px]",
              tooth % 2 ? "translate-x-[2.5px]" : "-translate-x-[2.5px]",
            )}
          />
        ))}
      </span>
    );
  }

  return (
    <span className={cn("flex flex-col gap-[3px] p-1", hasStripe ? "h-7" : "flex-1")}>
      <span className="bs-file-glyph-ink h-1 w-6" />
      {hasStripe ? (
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
  );
}

/** Paper sheet file thumbnail with type-specific ink graphics and optional color stripe. */
export function FileGlyph({
  variant,
  className,
}: {
  variant: FileGlyphVariant;
  className?: string;
}) {
  const hasStripe = STRIPED_VARIANTS.has(variant);
  return (
    <span className={cn("bs-file-glyph", className)} data-variant={variant} aria-hidden>
      <span className="bs-file-glyph-paper">
        {renderPaperBody(variant, hasStripe)}
        {hasStripe ? <span className="bs-file-glyph-stripe" data-variant={variant} /> : null}
      </span>
    </span>
  );
}
