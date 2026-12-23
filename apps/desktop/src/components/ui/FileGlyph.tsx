import { CircleHelp, Film, Image as ImageIcon, Music, Type } from "lucide-react";
import { cn } from "../../lib/cn";

/** "658B", "74kB", "1.2MB": compact attachment sizes matching OutcomeGo. */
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
