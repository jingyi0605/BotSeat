export const MAX_ATTACHMENTS_PER_MESSAGE = 20;
export const MAX_FILE_OR_IMAGE_BYTES = 25 * 1024 * 1024; // 25 MiB
export const MAX_VIDEO_BYTES = 200 * 1024 * 1024; // 200 MiB

export type AttachmentMediaKind =
  | "pdf"
  | "spreadsheet"
  | "docx"
  | "slides"
  | "markdown"
  | "image"
  | "audio"
  | "video"
  | "code"
  | "other";

export interface AttachmentValidationError {
  code: "TOO_MANY_ATTACHMENTS" | "FILE_TOO_LARGE" | "VIDEO_TOO_LARGE";
  fileName?: string;
  limitBytes?: number;
  actualBytes?: number;
}

export interface AttachmentValidationResult {
  ok: boolean;
  errors: AttachmentValidationError[];
}

export function classifyAttachmentKind(fileName: string, mimeType = ""): AttachmentMediaKind {
  const lowerName = fileName.toLowerCase();
  const lowerMime = mimeType.toLowerCase();
  const mime = lowerMime.split(";")[0].trim();
  if (/\.(md|markdown|mdx)$/.test(lowerName) || /^text\/(x-)?markdown$/.test(mime)) return "markdown";
  if (lowerName.endsWith(".pptx") || mime.endsWith("presentationml.presentation")) return "slides";

  if (lowerMime === "application/pdf" || lowerName.endsWith(".pdf")) return "pdf";
  if (
    lowerName.endsWith(".xlsx") ||
    lowerName.endsWith(".xls") ||
    lowerName.endsWith(".csv") ||
    lowerName.endsWith(".tsv") ||
    lowerMime.includes("spreadsheet") ||
    lowerMime === "text/csv" ||
    lowerMime === "text/tab-separated-values"
  ) {
    return "spreadsheet";
  }
  if (
    lowerName.endsWith(".docx") ||
    lowerMime === "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
  ) {
    return "docx";
  }
  if (
    lowerMime.startsWith("image/") ||
    /\.(png|jpe?g|gif|webp|svg|bmp|avif|heic|tiff?)$/.test(lowerName)
  ) {
    return "image";
  }
  if (
    mime === "application/json" ||
    /\.(ts|tsx|js|jsx|mjs|cjs|rs|py|go|json|yaml|yml|sql|sh|bash|css|html?|toml|txt|log|diff|patch|xml|ini|env|c|h|cpp|java|swift|rb)$/.test(
      lowerName,
    )
  ) {
    return "code";
  }
  if (lowerMime.startsWith("audio/")) {
    return "audio";
  }
  if (lowerMime.startsWith("video/")) {
    return "video";
  }
  if (/\.(mp3|wav|ogg|m4a|flac|opus|aac)$/.test(lowerName)) {
    return "audio";
  }
  if (/\.(mp4|webm|mov|mkv|m4v|avi)$/.test(lowerName)) {
    return "video";
  }
  return mime.startsWith("text/") ? "code" : "other";
}

/**
 * Enforces Spec 012 Requirement 3.1 attachment limits:
 * - Max 20 attachments per message
 * - Max 25 MiB per file/image/audio
 * - Max 200 MiB per video
 */
export function validateAttachmentBatch(
  existingCount: number,
  incoming: Array<{ name: string; size: number; type?: string }>,
): AttachmentValidationResult {
  const errors: AttachmentValidationError[] = [];

  if (existingCount + incoming.length > MAX_ATTACHMENTS_PER_MESSAGE) {
    errors.push({ code: "TOO_MANY_ATTACHMENTS" });
  }

  for (const item of incoming) {
    const kind = classifyAttachmentKind(item.name, item.type ?? "");
    const limit = kind === "video" ? MAX_VIDEO_BYTES : MAX_FILE_OR_IMAGE_BYTES;
    if (item.size > limit) {
      errors.push({
        code: kind === "video" ? "VIDEO_TOO_LARGE" : "FILE_TOO_LARGE",
        fileName: item.name,
        limitBytes: limit,
        actualBytes: item.size,
      });
    }
  }

  return { ok: errors.length === 0, errors };
}

export function formatByteSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function createUuidV4(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < 16; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}
