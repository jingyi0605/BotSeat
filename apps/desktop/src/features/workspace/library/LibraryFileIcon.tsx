import { FileText, Image as ImageIcon } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import { FileGlyph, fileGlyphVariant } from "../../../components/ui/FileGlyph";
import type { WorkspaceApi } from "../../../lib/api-client";
import { cn } from "../../../lib/cn";
import type { LibraryEntryView } from "../../../lib/types";

const THUMB_MAX_SIZE_BYTES = 10 * 1024 * 1024;
const THUMB_CONCURRENCY_LIMIT = 6;

const BOX_SIZE_CLASS: Record<"sm" | "md" | "lg", string> = {
  sm: "size-8",
  md: "size-10",
  lg: "size-16",
};

const NOTE_GLYPH_CLASS: Record<"sm" | "md" | "lg", string> = {
  sm: "size-5",
  md: "size-5",
  lg: "size-7",
};

const FILE_GLYPH_SCALE: Record<"sm" | "md" | "lg", string> = {
  sm: "scale-90",
  md: "",
  lg: "scale-125",
};

class ThumbnailQueue {
  private running = 0;
  private waiting: Array<() => void> = [];

  enqueue(job: () => void): () => void {
    let launched = false;
    const wrapped = () => {
      launched = true;
      job();
    };
    this.waiting.push(wrapped);
    this.drain();
    return () => {
      if (launched) return;
      const pos = this.waiting.indexOf(wrapped);
      if (pos !== -1) this.waiting.splice(pos, 1);
    };
  }

  release(): void {
    this.running = Math.max(0, this.running - 1);
    this.drain();
  }

  private drain(): void {
    for (; this.running < THUMB_CONCURRENCY_LIMIT && this.waiting.length > 0; ) {
      const next = this.waiting.shift();
      if (!next) break;
      this.running += 1;
      next();
    }
  }
}

const thumbQueue = new ThumbnailQueue();

function useLazyVisibility(targetRef: RefObject<HTMLElement | null>): boolean {
  const [inView, setInView] = useState(false);

  useEffect(() => {
    const node = targetRef.current;
    if (!node || typeof IntersectionObserver === "undefined") {
      setInView(true);
      return undefined;
    }
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((item) => item.isIntersecting)) {
          setInView(true);
          io.disconnect();
        }
      },
      { rootMargin: "120px" },
    );
    io.observe(node);
    return () => io.disconnect();
  }, [targetRef]);

  return inView;
}

function useImagePreviewUrl(
  api: WorkspaceApi | null,
  entry: LibraryEntryView,
  shouldLoad: boolean,
): string | null {
  const [blobUrl, setBlobUrl] = useState<string | null>(null);
  const digest = entry.assetSha256;
  const hasImageTag = entry.systemTags.includes("sys:image");
  const sizeBytes = entry.file?.byteSize;

  useEffect(() => {
    const oversized = typeof sizeBytes === "number" && sizeBytes > THUMB_MAX_SIZE_BYTES;
    const eligible =
      shouldLoad &&
      Boolean(api) &&
      entry.kind === "file" &&
      Boolean(digest) &&
      hasImageTag &&
      !oversized &&
      typeof URL.createObjectURL === "function";

    if (!eligible || !api || !digest) {
      setBlobUrl(null);
      return undefined;
    }

    let disposed = false;
    let allocatedUrl: string | null = null;

    const cancelQueued = thumbQueue.enqueue(() => {
      void api
        .downloadAsset(digest)
        .then((rawBytes) => {
          if (disposed || rawBytes.byteLength === 0) return;
          const cloned = new Uint8Array(rawBytes.byteLength);
          cloned.set(rawBytes);
          const blob = new Blob([cloned], {
            type: entry.file?.mimeType || "image/png",
          });
          allocatedUrl = URL.createObjectURL(blob);
          setBlobUrl(allocatedUrl);
        })
        .catch(() => undefined)
        .finally(() => {
          thumbQueue.release();
        });
    });

    return () => {
      disposed = true;
      cancelQueued();
      if (allocatedUrl && typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(allocatedUrl);
      }
    };
  }, [api, digest, entry.file?.mimeType, entry.kind, hasImageTag, shouldLoad, sizeBytes]);

  return blobUrl;
}

export function LibraryFileIcon({
  api,
  entry,
  size = "md",
}: {
  api: WorkspaceApi | null;
  entry: LibraryEntryView;
  size?: "sm" | "md" | "lg";
}) {
  const hostRef = useRef<HTMLSpanElement>(null);
  const visible = useLazyVisibility(hostRef);
  const previewSrc = useImagePreviewUrl(api, entry, visible);

  if (previewSrc) {
    return (
      <span
        ref={hostRef}
        aria-hidden="true"
        className={cn("library-file-icon library-file-icon-thumb", BOX_SIZE_CLASS[size])}
      >
        <img alt="" className="size-full object-cover" src={previewSrc} />
      </span>
    );
  }

  if (entry.kind === "note") {
    return (
      <span
        ref={hostRef}
        aria-hidden="true"
        className={cn("library-file-icon library-file-icon-note", BOX_SIZE_CLASS[size])}
      >
        <FileText className={NOTE_GLYPH_CLASS[size]} strokeWidth={1.6} />
      </span>
    );
  }

  return (
    <span ref={hostRef} className="library-file-icon inline-flex shrink-0">
      <FileGlyph
        variant={fileGlyphVariant(entry.file?.fileName ?? entry.title, entry.file?.mimeType ?? "")}
        className={FILE_GLYPH_SCALE[size]}
      />
      <ImageIcon className="sr-only" aria-hidden="true" />
    </span>
  );
}
