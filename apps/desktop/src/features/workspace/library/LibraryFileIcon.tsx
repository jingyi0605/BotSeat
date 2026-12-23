import { FileText, Image as ImageIcon } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { FileGlyph, fileGlyphVariant } from "../../../components/ui/FileGlyph";
import type { WorkspaceApi } from "../../../lib/api-client";
import { cn } from "../../../lib/cn";
import type { LibraryEntryView } from "../../../lib/types";

const MAX_THUMBNAIL_BYTES = 10 * 1024 * 1024;
const MAX_THUMBNAIL_REQUESTS = 6;
let activeThumbnailRequests = 0;
const thumbnailQueue: Array<() => void> = [];

function pumpThumbnailQueue() {
  while (activeThumbnailRequests < MAX_THUMBNAIL_REQUESTS && thumbnailQueue.length > 0) {
    activeThumbnailRequests += 1;
    thumbnailQueue.shift()!();
  }
}

function useThumbnail(
  api: WorkspaceApi | null,
  entry: LibraryEntryView,
  enabled: boolean,
): string | null {
  const [source, setSource] = useState<string | null>(null);
  const sha = entry.assetSha256;
  const isImage = entry.systemTags.includes("sys:image");
  const byteSize = entry.file?.byteSize;

  useEffect(() => {
    if (
      !enabled ||
      !api ||
      entry.kind !== "file" ||
      !sha ||
      !isImage ||
      (typeof byteSize === "number" && byteSize > MAX_THUMBNAIL_BYTES) ||
      typeof URL.createObjectURL !== "function"
    ) {
      setSource(null);
      return;
    }

    let cancelled = false;
    let objectUrl: string | null = null;
    let started = false;

    const start = () => {
      started = true;
      void api
        .downloadAsset(sha)
        .then((bytes) => {
          if (cancelled || bytes.byteLength === 0) return;
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          const blob = new Blob([copy], {
            type: entry.file?.mimeType || "image/png",
          });
          objectUrl = URL.createObjectURL(blob);
          setSource(objectUrl);
        })
        .catch(() => undefined)
        .finally(() => {
          activeThumbnailRequests = Math.max(0, activeThumbnailRequests - 1);
          pumpThumbnailQueue();
        });
    };

    thumbnailQueue.push(start);
    pumpThumbnailQueue();

    return () => {
      cancelled = true;
      if (!started) {
        const idx = thumbnailQueue.indexOf(start);
        if (idx >= 0) thumbnailQueue.splice(idx, 1);
      }
      if (objectUrl && typeof URL.revokeObjectURL === "function") {
        URL.revokeObjectURL(objectUrl);
      }
    };
  }, [api, byteSize, enabled, entry.file?.mimeType, entry.kind, isImage, sha]);

  return source;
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
  const [visible, setVisible] = useState(false);
  const containerRef = useRef<HTMLSpanElement>(null);
  const thumbnail = useThumbnail(api, entry, visible);

  useEffect(() => {
    const element = containerRef.current;
    if (!element || typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return;
    }
    const observer = new IntersectionObserver(
      ([record]) => {
        if (record?.isIntersecting) {
          setVisible(true);
          observer.disconnect();
        }
      },
      { rootMargin: "120px" },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  if (thumbnail) {
    return (
      <span
        ref={containerRef}
        aria-hidden="true"
        className={cn(
          "library-file-icon library-file-icon-thumb",
          size === "sm" && "size-8",
          size === "md" && "size-10",
          size === "lg" && "size-16",
        )}
      >
        <img alt="" className="size-full object-cover" src={thumbnail} />
      </span>
    );
  }

  if (entry.kind === "note") {
    return (
      <span
        ref={containerRef}
        aria-hidden="true"
        className={cn(
          "library-file-icon library-file-icon-note",
          size === "sm" && "size-8",
          size === "md" && "size-10",
          size === "lg" && "size-16",
        )}
      >
        <FileText className={size === "lg" ? "size-7" : "size-5"} strokeWidth={1.6} />
      </span>
    );
  }

  return (
    <span ref={containerRef} className="library-file-icon inline-flex shrink-0">
      <FileGlyph
        variant={fileGlyphVariant(entry.file?.fileName ?? entry.title, entry.file?.mimeType ?? "")}
        className={cn(size === "sm" && "scale-90", size === "lg" && "scale-125")}
      />
      <ImageIcon className="sr-only" aria-hidden="true" />
    </span>
  );
}
