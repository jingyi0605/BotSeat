import { X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import { classifyAttachmentKind } from "../../lib/attachments";
import { cn } from "../../lib/cn";
import type { ChatAttachmentRef } from "../../lib/types";
import {
  getIncomingAttachmentByteSize,
  type IncomingAttachmentFile,
} from "../../stores/durable-send";
import {
  FileGlyph,
  fileGlyphVariant,
  formatAttachmentSize,
  imageRowWidth,
  planImageRows,
  type ImageSize,
} from "./attachment-visuals";

export interface AttachmentLabels {
  open: (name: string) => string;
  remove: (name: string) => string;
}

export const isImageAttachment = (name: string, mimeType: string) =>
  classifyAttachmentKind(name, mimeType) === "image";

/** Older messages use the attachment name as their searchable fallback text. */
export function attachmentCaption(text: string, files?: readonly { name: string }[]) {
  if (!files?.length) return text;
  const names = new Set(files.map(({ name }) => name.trim().normalize()));
  const caption = text.trim().normalize();
  if (names.has(caption)) return "";
  const lines = caption.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  return lines.every((line) => names.has(line)) ? "" : text;
}

/** Object URL for local bytes, revoked when the bytes change or the owner unmounts. */
function useObjectUrl(bytes: Uint8Array | undefined, mimeType: string): string | null {
  const [url, setUrl] = useState<string | null>(null);
  // Created inside the effect so StrictMode's mount/unmount/mount cycle never shows a revoked URL.
  useEffect(() => {
    if (!bytes || typeof URL.createObjectURL !== "function") {
      setUrl(null);
      return;
    }
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const next = URL.createObjectURL(new Blob([copy], { type: mimeType }));
    setUrl(next);
    return () => URL.revokeObjectURL(next);
  }, [bytes, mimeType]);
  return url;
}

// ---------------------------------------------------------------------------
// Composer tray
// ---------------------------------------------------------------------------

function RemoveAttachmentButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <button
      aria-label={label}
      title={label}
      className="bs-attachment-remove"
      onClick={(event) => {
        event.stopPropagation();
        onClick();
      }}
      type="button"
    >
      <X className="size-3" strokeWidth={2.4} />
    </button>
  );
}

function ComposerImageAttachment({
  file,
  labels,
  onOpen,
  onRemove,
}: {
  file: IncomingAttachmentFile & { bytes: Uint8Array };
  labels: AttachmentLabels;
  onOpen?: () => void;
  onRemove: () => void;
}) {
  const url = useObjectUrl(file.bytes, file.mimeType);
  return (
    <div className="bs-composer-image group/image" data-composer-image="">
      <button
        aria-label={labels.open(file.name)}
        className="bs-composer-image-open"
        onClick={onOpen}
        type="button"
      >
        {url ? <img alt={file.name} className="size-full object-cover" src={url} /> : null}
      </button>
      <RemoveAttachmentButton label={labels.remove(file.name)} onClick={onRemove} />
    </div>
  );
}

function ComposerFileAttachment({
  file,
  labels,
  onOpen,
  onRemove,
}: {
  file: IncomingAttachmentFile;
  labels: AttachmentLabels;
  onOpen?: () => void;
  onRemove: () => void;
}) {
  const size = formatAttachmentSize(getIncomingAttachmentByteSize(file));
  const source = file.kind === "preuploaded" ? file.sourceLabel : undefined;
  return (
    <div className="bs-composer-file group/file" data-composer-file="">
      <button className="flex items-center gap-2 text-left min-w-0 flex-1" type="button" disabled={!onOpen} onClick={onOpen} aria-label={labels.open(file.name)}>
      <FileGlyph variant={fileGlyphVariant(file.name, file.mimeType)} />
      <div className="flex min-w-0 flex-1 flex-col gap-px">
        <div className="bs-attachment-name">{file.name}</div>
        <div className="bs-attachment-meta">{source ? `${size} · ${source}` : size}</div>
      </div>
      </button>
      <RemoveAttachmentButton label={labels.remove(file.name)} onClick={onRemove} />
    </div>
  );
}

/** Files staged in the composer: images as square thumbnails, other files as glyph cards. */
export function ComposerAttachmentTray({
  files,
  labels,
  onOpen,
  onRemove,
}: {
  files: readonly IncomingAttachmentFile[];
  labels: AttachmentLabels;
  onOpen?: (file: IncomingAttachmentFile, index: number) => void;
  onRemove: (index: number) => void;
}) {
  if (files.length === 0) return null;
  return (
    <div className="bs-composer-attachments" data-testid="composer-attachment-tray">
      {files.map((file, index) =>
        file.kind !== "preuploaded" && isImageAttachment(file.name, file.mimeType) ? (
          <ComposerImageAttachment
            file={file}
            key={`${file.name}-${index}`}
            labels={labels}
            onOpen={onOpen ? () => onOpen(file, index) : undefined}
            onRemove={() => onRemove(index)}
          />
        ) : (
          <ComposerFileAttachment
            file={file}
            onOpen={onOpen ? () => onOpen(file, index) : undefined}
            key={`${file.name}-${index}`}
            labels={labels}
            onRemove={() => onRemove(index)}
          />
        ),
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Message attachments
// ---------------------------------------------------------------------------

interface LoadedImage {
  url: string;
  width?: number;
  height?: number;
}

const IMAGE_CACHE_LIMIT = 96;
const imageCache = new Map<string, Promise<LoadedImage | null>>();

const imageCacheKey = (attachment: ChatAttachmentRef) =>
  attachment.sha256 ?? attachment.url ?? attachment.id;

async function decodeImage(url: string): Promise<LoadedImage> {
  if (typeof Image === "undefined") return { url };
  const image = new Image();
  image.src = url;
  try {
    if (typeof image.decode === "function") await image.decode();
  } catch {
    return { url };
  }
  return image.naturalWidth > 0 && image.naturalHeight > 0
    ? { url, width: image.naturalWidth, height: image.naturalHeight }
    : { url };
}

/** Fetches a sent image once (with the session's auth) and keeps it for later remounts. */
function loadAttachmentImage(
  api: WorkspaceApi | null | undefined,
  attachment: ChatAttachmentRef,
): Promise<LoadedImage | null> {
  const key = imageCacheKey(attachment);
  const cached = imageCache.get(key);
  if (cached) return cached;
  const source = attachment.sha256 ?? attachment.url;
  if (!attachment.bytes && (!api || !source)) return Promise.resolve(null);
  const pending = (async () => {
    const bytes = attachment.bytes ?? (await api!.downloadAsset(source!));
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    const url = URL.createObjectURL(new Blob([copy], { type: attachment.mimeType }));
    return decodeImage(url);
  })().catch(() => {
    imageCache.delete(key);
    return null;
  });
  imageCache.set(key, pending);
  if (imageCache.size > IMAGE_CACHE_LIMIT) {
    const oldest = imageCache.keys().next().value;
    if (oldest !== undefined) {
      const evicted = imageCache.get(oldest);
      imageCache.delete(oldest);
      void evicted?.then((image) => {
        if (image) URL.revokeObjectURL(image.url);
      });
    }
  }
  return pending;
}

/** Tracks the width of the enclosing message body column so image rows size to fit. */
function useChatColumnWidth(ref: RefObject<HTMLElement | null>) {
  const [width, setWidth] = useState(640);
  useLayoutEffect(() => {
    const column =
      ref.current?.closest<HTMLElement>(".bs-message-body") ?? ref.current?.parentElement;
    if (!column) return;
    const measure = () => {
      const next = column.getBoundingClientRect().width;
      if (next > 0) setWidth(next);
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(column);
    return () => observer.disconnect();
  }, [ref]);
  return width;
}

function MessageImageTile({
  api,
  attachment,
  label,
  width,
  height,
  onLoaded,
  onFailed,
  onOpen,
}: {
  api: WorkspaceApi | null | undefined;
  attachment: ChatAttachmentRef;
  label: string;
  width: number;
  height: number;
  onLoaded: (size: ImageSize) => void;
  onFailed: () => void;
  onOpen?: () => void;
}) {
  const [image, setImage] = useState<LoadedImage | null>(null);
  const onLoadedRef = useRef(onLoaded);
  onLoadedRef.current = onLoaded;
  const onFailedRef = useRef(onFailed);
  onFailedRef.current = onFailed;
  const key = imageCacheKey(attachment);
  useEffect(() => {
    let cancelled = false;
    void loadAttachmentImage(api, attachment).then((loaded) => {
      if (cancelled) return;
      if (!loaded) {
        onFailedRef.current();
        return;
      }
      setImage(loaded);
      if (loaded.width && loaded.height) {
        onLoadedRef.current({ width: loaded.width, height: loaded.height });
      }
    });
    return () => {
      cancelled = true;
    };
    // The cache key identifies the asset; the rest of the attachment object churns on refresh.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, key]);
  return (
    <div
      className="bs-message-image-tile"
      data-image-tile=""
      data-loaded={image ? "true" : undefined}
      style={{ width, height }}
    >
      <button
        aria-label={label}
        className="absolute inset-0 block size-full overflow-hidden"
        onClick={onOpen}
        type="button"
      >
        {image ? (
          <img
            alt={attachment.name}
            className="size-full object-cover"
            decoding="async"
            draggable={false}
            onError={() => onFailedRef.current()}
            onLoad={(event) => {
              const { naturalWidth, naturalHeight } = event.currentTarget;
              if (naturalWidth > 0 && naturalHeight > 0 && !(image.width && image.height)) {
                onLoadedRef.current({ width: naturalWidth, height: naturalHeight });
              }
            }}
            src={image.url}
          />
        ) : null}
      </button>
    </div>
  );
}

function MessageFileCard({
  attachment,
  label,
  onOpen,
}: {
  attachment: Pick<ChatAttachmentRef, "name" | "mimeType" | "byteSize">;
  label: string;
  onOpen?: () => void;
}) {
  const body = (
    <>
      <FileGlyph variant={fileGlyphVariant(attachment.name, attachment.mimeType)} />
      <span className="flex min-w-0 flex-1 flex-col gap-px">
        <span className="bs-attachment-name">{attachment.name}</span>
        <span className="bs-attachment-meta">{formatAttachmentSize(attachment.byteSize)}</span>
      </span>
    </>
  );
  return (
    <article className="bs-message-file-card" data-file-attachment-card="">
      {onOpen ? (
        <button aria-label={label} className="bs-message-file-card-body" onClick={onOpen} type="button">
          {body}
        </button>
      ) : (
        <div className="bs-message-file-card-body">{body}</div>
      )}
    </article>
  );
}

/**
 * A sent message's attachments: photos share one-height rows, every other file is a glyph card.
 * When `renderBubble` is supplied (the message also carries a text caption), loadable photos are
 * placed inside the bubble right above the caption so image + text read as one combined message,
 * while non-image files (and photos that fall back on load failure) remain file cards above it.
 */
export function MessageAttachments({
  api,
  attachments,
  labels,
  onOpen,
  role,
  renderBubble,
}: {
  api: WorkspaceApi | null | undefined;
  attachments: readonly ChatAttachmentRef[];
  labels: AttachmentLabels;
  onOpen?: (attachment: ChatAttachmentRef) => void;
  role?: "user" | "assistant" | "system";
  renderBubble?: (media: ReactNode | null) => ReactNode;
}) {
  const [failed, setFailed] = useState<ReadonlySet<string>>(() => new Set());
  const [sizes, setSizes] = useState<Record<string, ImageSize>>({});
  const rowRef = useRef<HTMLDivElement>(null);
  const columnWidth = useChatColumnWidth(rowRef);
  const images = attachments.filter(
    (attachment) =>
      isImageAttachment(attachment.name, attachment.mimeType) &&
      !failed.has(imageCacheKey(attachment)) &&
      Boolean(attachment.bytes || ((attachment.sha256 || attachment.url) && api)),
  );
  const files = attachments.filter((attachment) => !images.includes(attachment));
  // Combined bubbles add 4px padding on each side around the photo grid.
  const availableWidth = Math.max(0, imageRowWidth(columnWidth) - (renderBubble ? 8 : 0));
  const rows = planImageRows(
    images.map((image) => sizes[imageCacheKey(image)]),
    availableWidth,
  );
  const imageRows = rows.map((row) => (
    <div className="bs-message-image-row" data-image-row="" key={`row-${row.start}`}>
      {row.widths.map((width, offset) => {
        const attachment = images[row.start + offset]!;
        const key = imageCacheKey(attachment);
        return (
          <MessageImageTile
            api={api}
            attachment={attachment}
            height={row.height}
            key={`${key}-${row.start + offset}`}
            label={labels.open(attachment.name)}
            onFailed={() =>
              setFailed((current) => (current.has(key) ? current : new Set(current).add(key)))
            }
            onLoaded={(size) =>
              setSizes((current) =>
                current[key]?.width === size?.width && current[key]?.height === size?.height
                  ? current
                  : { ...current, [key]: size },
              )
            }
            onOpen={onOpen ? () => onOpen(attachment) : undefined}
            width={width}
          />
        );
      })}
    </div>
  ));
  const fileCards = files.map((attachment, index) => (
    <MessageFileCard
      attachment={attachment}
      key={`${attachment.id}-${index}`}
      label={labels.open(attachment.name)}
      onOpen={onOpen ? () => onOpen(attachment) : undefined}
    />
  ));
  if (renderBubble) {
    return (
      <div className="bs-message-combined-group" data-role={role} ref={rowRef}>
        {fileCards.length > 0 && (
          <div className="bs-message-attachments" data-role={role}>
            <div className="bs-message-attachment-stack">{fileCards}</div>
          </div>
        )}
        {renderBubble(imageRows.length > 0 ? imageRows : null)}
      </div>
    );
  }
  return (
    <div className="bs-message-attachment-stack" ref={rowRef}>
      {imageRows}
      {fileCards}
    </div>
  );
}

/** Attachments of a message still on its way to the server: glyph cards, not yet openable. */
export function PendingMessageAttachments({
  attachments,
  className,
}: {
  attachments: ReadonlyArray<{ name: string; mimeType: string; byteSize: number }>;
  className?: string;
}) {
  return (
    <div className={cn("bs-message-attachment-stack", className)}>
      {attachments.map((attachment, index) => (
        <MessageFileCard attachment={attachment} key={`${attachment.name}-${index}`} label={attachment.name} />
      ))}
    </div>
  );
}
