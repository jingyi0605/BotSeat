import * as Dialog from "@radix-ui/react-dialog";
import { Suspense, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ChevronLeft,
  ChevronRight,
  Download,
  Maximize2,
  Reply,
  RotateCw,
  RotateCcw,
  Send,
  X,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { Button, Input, lazyWithRetry, Spinner } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { classifyAttachmentKind } from "../../lib/attachments";
import type { HostBridge } from "../../lib/host-bridge";
import type { AppearanceMode, Locale } from "../../lib/theme";
import type { PreviewDocumentTarget as Target } from "../../lib/types";
import { AssetActions, bytesToBase64 } from "./AssetActions";
import { RichMarkdown } from "./RichMarkdown";
import { OfficeView } from "./OfficeView";
import { PdfView } from "./PdfView";
import "./preview.css";

export { PDF_WORKER_SRC } from "./PdfView";
export { sanitizeDocxHtml } from "./docx-html";

const HtmlView = lazyWithRetry(() =>
  import("../rich/HtmlPreviewBlock").then((m) => ({ default: m.HtmlPreviewBlock })),
);

export interface AttachmentPreviewModalProps {
  doc: Target | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  locale: Locale;
  appearance: AppearanceMode;
  api?: WorkspaceApi | null;
  bridge?: HostBridge;
  onFollowUp?: (doc: Target, question: string) => void;
}

interface Resource {
  bytes?: Uint8Array;
  url?: string;
  failure?: { key: AppMessageKey; status?: number };
  librarySha?: string;
}
type Load = (doc: Target, refresh?: boolean) => Promise<Resource>;

function downloadFailure(error: unknown): Resource {
  const { status, code } = (error ?? {}) as { status?: number; code?: string };
  const key = code === "untrusted_asset_url" ? "previewUntrustedUrl"
    : status === 401 ? "previewSessionExpired"
    : status === 403 ? "previewAccessDenied"
    : status === 404 ? "previewAssetMissing"
    : "previewDownloadFailed";
  return { failure: { key, status } };
}

function useResource(doc: Target, load: Load, attempt = 0) {
  const [resource, setResource] = useState<Resource>();
  const lastAttempt = useRef(0);
  useEffect(() => {
    let active = true;
    const refresh = lastAttempt.current !== attempt;
    lastAttempt.current = attempt;
    if (refresh) setResource(undefined);
    void load(doc, refresh).then((value) => {
      if (active) setResource(value);
    });
    return () => {
      active = false;
    };
  }, [doc, load, attempt]);
  return resource;
}

function Thumbnail({
  doc,
  load,
  current,
  select,
  label,
}: {
  doc: Target;
  load: Load;
  current: boolean;
  select: () => void;
  label: string;
}) {
  const resource = useResource(doc, load);
  const ref = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (current) ref.current?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [current]);
  return (
    <button type="button" ref={ref} aria-current={current} aria-label={label} title={doc.name} onClick={select}>
      {resource?.url ? <img src={resource.url} alt="" /> : <span>…</span>}
    </button>
  );
}

/** Flags which edges of the filmstrip still have hidden thumbnails so CSS can fade them. */
function useScrollOverflow(count: number) {
  const ref = useRef<HTMLDivElement>(null);
  const [edges, setEdges] = useState({ start: false, end: false });
  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const measure = () => {
      const start = node.scrollLeft > 1;
      const end = node.scrollLeft + node.clientWidth < node.scrollWidth - 1;
      setEdges((prev) => (prev.start === start && prev.end === end ? prev : { start, end }));
    };
    measure();
    node.addEventListener("scroll", measure, { passive: true });
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(node);
    return () => {
      node.removeEventListener("scroll", measure);
      observer?.disconnect();
    };
  }, [count]);
  return { ref, edges };
}

function Tool({ label, onClick, children }: { label: string; onClick: () => void; children: ReactNode }) {
  return (
    <button type="button" className="bs-view-tool" title={label} aria-label={label} onClick={onClick}>
      {children}
    </button>
  );
}

function ReadText({
  bytes,
  doc,
  locale,
  appearance,
  bridge,
  api,
}: AttachmentPreviewModalProps & { doc: Target; bytes?: Uint8Array }) {
  const kind = classifyAttachmentKind(doc.name, doc.mimeType);
  const value = useMemo(() => {
    const text = bytes ? new TextDecoder().decode(bytes.subarray(0, 6000004)) : (doc.textContent ?? "");
    if ((/\.json$/i.test(doc.name) || doc.mimeType.startsWith("application/json")) && text.length <= 200000) {
      try {
        return JSON.stringify(JSON.parse(text), null, 2);
      } catch {
        return text;
      }
    }
    return text;
  }, [bytes, doc]);
  const content = value.slice(0, 1500000);
  const source = /\.(ts|tsx|js|jsx|py|rs|go|sql|html?|css|yaml|xml|java|cpp|sh)$/i.exec(doc.name)?.[1];
  return (
    <article className="bs-view-paper" data-testid={"preview-" + kind + "-view"}>
      {value.length > content.length && <p role="status">{translate(locale, "previewClipped")}</p>}
      {kind === "markdown" ? (
        <RichMarkdown content={content} locale={locale} appearance={appearance} bridge={bridge} api={api} />
      ) : source && content.length <= 200000 && !content.includes("```") ? (
        <RichMarkdown
          content={"```" + source + "\n" + content + "\n```"}
          locale={locale}
          appearance={appearance}
          bridge={bridge}
        />
      ) : (
        <pre>{content}</pre>
      )}
    </article>
  );
}

export function imageBounds(
  width: number,
  height: number,
  maxWidth: number,
  maxHeight: number,
  rotation: number,
  zoom: number,
) {
  const swap = rotation % 180 !== 0;
  const w = swap ? height : width;
  const h = swap ? width : height;
  const scale = zoom * Math.min(1, maxWidth / w, maxHeight / h);
  return { boxWidth: w * scale, boxHeight: h * scale, width: width * scale, height: height * scale };
}

function ZoomImage({
  name,
  src,
  zoom,
  rotation,
  toggle,
  fail,
}: {
  name: string;
  src: string;
  zoom: number;
  rotation: number;
  toggle: () => void;
  fail: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [view, setView] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const node = ref.current!;
    const resize = () => setView({ width: node.clientWidth, height: node.clientHeight });
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  const dimensions =
    size.width && view.width
      ? imageBounds(size.width, size.height, view.width, view.height, rotation, zoom)
      : undefined;
  useLayoutEffect(() => {
    const node = ref.current!;
    node.scrollLeft = (node.scrollWidth - node.clientWidth) / 2;
    node.scrollTop = (node.scrollHeight - node.clientHeight) / 2;
  }, [zoom, rotation, size]);
  return (
    <div ref={ref} data-testid="preview-image-view" className="bs-image-fit">
      <div style={{ width: dimensions?.boxWidth, height: dimensions?.boxHeight }}>
        <img
          src={src}
          alt={name}
          onError={fail}
          onDoubleClick={toggle}
          onLoad={({ currentTarget }) =>
            setSize({ width: currentTarget.naturalWidth, height: currentTarget.naturalHeight })
          }
          style={{
            width: dimensions?.width,
            height: dimensions?.height,
            transform: "translate(-50%, -50%) rotate(" + rotation + "deg)",
          }}
        />
      </div>
    </div>
  );
}

function Viewer(
  props: AttachmentPreviewModalProps & {
    doc: Target;
    load: Load;
    gallery: Target[];
    index: number;
    select: (index: number) => void;
  },
) {
  const { doc, locale, api, bridge, gallery, index, select, onOpenChange, onFollowUp, load } = props;
  const [attempt, setAttempt] = useState(0);
  const resource = useResource(doc, load, attempt);
  const downloadLink = useRef<HTMLAnchorElement>(null);
  const downloadOnSuccess = useRef(false);
  useEffect(() => {
    if (!resource || !downloadOnSuccess.current) return;
    downloadOnSuccess.current = false;
    if (resource.url) downloadLink.current?.click();
  }, [resource]);
  const t = (key: AppMessageKey) => translate(locale, key);
  const [zoom, setZoom] = useState(1);
  const [rotation, setRotation] = useState(0);
  const [question, setQuestion] = useState("");
  const [mediaError, setMediaError] = useState(false);
  const kind = classifyAttachmentKind(doc.name, doc.mimeType);
  const image = kind === "image";
  const move = (step: number) => select((index + step + gallery.length) % gallery.length);
  const close = () => onOpenChange(false);
  const src = resource?.url;
  const bytes = resource?.bytes;
  const shell = useRef<HTMLDivElement>(null);
  const strip = useScrollOverflow(gallery.length);

  useEffect(() => {
    if (gallery.length < 2) return;
    const keydown = (e: KeyboardEvent) => {
      if (
        e.defaultPrevented ||
        e.altKey ||
        e.ctrlKey ||
        e.metaKey ||
        (e.target as HTMLElement)?.closest?.("input,textarea,[role=menu]")
      )
        return;
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        move(e.key === "ArrowLeft" ? -1 : 1);
      }
    };
    window.addEventListener("keydown", keydown);
    return () => window.removeEventListener("keydown", keydown);
  });

  function body() {
    if (doc.htmlSource != null)
      return (
        <div data-testid="preview-html-shell-view">
          <Suspense fallback={<Spinner size={18} />}>
            <HtmlView html={doc.htmlSource} locale={locale} api={api} bridge={bridge} fullscreen />
          </Suspense>
        </div>
      );
    if (!resource)
      return (
        <div className="bs-view-status" data-testid="preview-loading-overlay">
          <Spinner size={20} />
          {t("previewLoading")}
        </div>
      );
    if (resource.failure) {
      const { key, status } = resource.failure;
      return (
        <div className="bs-view-status" role="alert">
          {t(key)}{status ? ` (HTTP ${status})` : ""}
          <Button size="sm" variant="secondary" onClick={() => setAttempt((n) => n + 1)}>
            {t("retry")}
          </Button>
        </div>
      );
    }
    if (mediaError)
      return (
        <div className="bs-view-status" role="alert">
          {t("previewLoadFailed")}
        </div>
      );
    if (kind === "pdf")
      return <PdfView bytes={bytes} fallback={doc.textContent} locale={locale} zoom={zoom} />;
    if (kind === "markdown" || kind === "code") return <ReadText {...props} bytes={bytes} />;
    if (kind === "docx" && !bytes && doc.textContent)
      return <article className="bs-view-paper bs-office-word">{doc.textContent}</article>;
    if ((kind === "docx" || kind === "slides" || kind === "spreadsheet") && bytes)
      return <OfficeView kind={kind} bytes={bytes} locale={locale} />;
    if (image && src)
      return (
        <ZoomImage
          name={doc.name}
          src={src}
          zoom={zoom}
          rotation={rotation}
          toggle={() => setZoom(zoom === 1 ? 2 : 1)}
          fail={() => setMediaError(true)}
        />
      );
    if (kind === "audio" && src)
      return (
        <div className="bs-view-status" data-testid="preview-audio-view">
          <audio controls preload="metadata" src={src} onError={() => setMediaError(true)} />
        </div>
      );
    if (kind === "video" && src)
      return (
        <div className="bs-view-status" data-testid="preview-video-view">
          <video controls playsInline preload="metadata" src={src} onError={() => setMediaError(true)} />
        </div>
      );
    return <div className="bs-view-status">{t("previewUnsupportedFormat")}</div>;
  }

  return (
    <div className="bs-viewer" data-kind={kind} data-testid="attachment-preview-modal" ref={shell}>
      <header>
        <Dialog.Title title={doc.name}>{doc.name}</Dialog.Title>
        {doc.sizeLabel && <small>{doc.sizeLabel}</small>}
        <div className="bs-view-tools">
          {(image || kind === "pdf") && (
            <>
              <Tool label={t("previewZoomOut")} onClick={() => setZoom(Math.max(0.25, zoom - 0.25))}>
                <ZoomOut />
              </Tool>
              <Tool label={t("previewZoomIn")} onClick={() => setZoom(Math.min(4, zoom + 0.25))}>
                <ZoomIn />
              </Tool>
              {image && (
                <Tool label={t("previewRotate")} onClick={() => setRotation(rotation + 90)}>
                  <RotateCw />
                </Tool>
              )}
              {(zoom !== 1 || rotation !== 0) && (
                <Tool
                  label={t("previewReset")}
                  onClick={() => {
                    setZoom(1);
                    setRotation(0);
                  }}
                >
                  <RotateCcw />
                </Tool>
              )}
            </>
          )}
          {doc.onReply && (
            <Tool
              label={t("chatMenuReply")}
              onClick={() => {
                close();
                doc.onReply?.();
              }}
            >
              <Reply />
            </Tool>
          )}
          <AssetActions fileName={doc.name} bytes={bytes ?? null} locale={locale} bridge={bridge} />
          {src && (
            <a
              ref={downloadLink}
              className="bs-view-tool"
              title={t("previewDownloadBtn")}
              aria-label={t("previewDownloadBtn")}
              href={src}
              download={doc.name}
            >
              <Download />
            </a>
          )}
          {resource?.failure && resource.failure.key !== "previewUntrustedUrl" && (
            <Tool label={t("previewDownloadBtn")} onClick={() => {
              downloadOnSuccess.current = true;
              setAttempt((n) => n + 1);
            }}>
              <Download />
            </Tool>
          )}
          {(kind === "pdf" || kind === "video") && (
            <Tool
              label={t("previewFullScreen")}
              onClick={() => {
                if (document.fullscreenElement) void document.exitFullscreen();
                else void shell.current?.requestFullscreen?.().catch(() => {});
              }}
            >
              <Maximize2 />
            </Tool>
          )}
          <Tool label={t("close")} onClick={close}>
            <X />
          </Tool>
        </div>
      </header>
      <div className="bs-view-body">{body()}</div>
      {image && gallery.length > 1 && (
        <>
          <div className="bs-filmstrip" data-media-filmstrip="">
            <Tool label={t("previewPreviousImage")} onClick={() => move(-1)}>
              <ChevronLeft />
            </Tool>
            <div
              ref={strip.ref}
              data-overflow-start={strip.edges.start || undefined}
              data-overflow-end={strip.edges.end || undefined}
            >
              {gallery.map((item, i) => (
                <Thumbnail
                  key={i}
                  current={i === index}
                  doc={item}
                  load={load}
                  label={translateVars(locale, "previewViewMedia", { index: i + 1, total: gallery.length })}
                  select={() => select(i)}
                />
              ))}
            </div>
            <span>
              {index + 1} / {gallery.length}
            </span>
            <Tool label={t("previewNextImage")} onClick={() => move(1)}>
              <ChevronRight />
            </Tool>
          </div>
        </>
      )}
      {!image && onFollowUp && (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (question.trim()) {
              onFollowUp(
                doc.libraryItemId ? { ...doc, assetSha256: resource?.librarySha, bytes } : doc,
                question.trim(),
              );
              close();
            }
          }}
        >
          <Input
            value={question}
            onChange={(e) => setQuestion(e.target.value)}
            placeholder={t("previewFollowUpPlaceholder")}
            className="flex-1"
          />
          <Button
            type="submit"
            variant="primary"
            disabled={!question.trim() || Boolean(doc.libraryItemId && !bytes)}
            leftIcon={<Send />}
          >
            {t("previewFollowUpSendBtn")}
          </Button>
        </form>
      )}
    </div>
  );
}

function Session(props: AttachmentPreviewModalProps & { doc: Target }) {
  const { doc, api } = props;
  const gallery = doc.gallery?.length ? doc.gallery : [doc];
  const [index, select] = useState(() =>
    Math.max(
      0,
      gallery.findIndex((item) => item.id === doc.id),
    ),
  );
  const active = gallery[index] ?? doc;
  const cache = useMemo(() => new Map<string, Promise<Resource>>(), [api, doc]);
  useEffect(
    () => () => {
      for (const promise of cache.values())
        void promise.then(({ url }) => {
          if (url?.startsWith("blob:") && !gallery.some((item) => item.url === url))
            URL.revokeObjectURL?.(url);
        });
      cache.clear();
    },
    [cache],
  );

  async function resolve(target: Target, refresh: boolean): Promise<Resource> {
    if (target.htmlSource != null) return {};
    const direct = target.url && /^(data|blob):/.test(target.url) ? target.url : undefined;
    let key = target.assetSha256 ?? (direct ? undefined : target.url);
    if (!key && target.libraryItemId && api) {
      const materialized = await api.materializeLibraryItem?.(target.libraryItemId).catch(() => null);
      key = materialized?.assetSha256 ?? target.libraryItemId;
    }
    let bytes = target.bytes;
    if (!bytes && api && key) {
      try {
        bytes = refresh ? await api.downloadAsset(key, { refresh: true }) : await api.downloadAsset(key);
      } catch (error) {
        if (target.textContent == null) return downloadFailure(error);
      }
    }
    if (
      !bytes &&
      target.textContent != null &&
      ["code", "markdown", "spreadsheet"].includes(classifyAttachmentKind(target.name, target.mimeType))
    ) {
      bytes = new TextEncoder().encode(target.textContent);
    }
    let url = direct;
    if (bytes) {
      try {
        url = URL.createObjectURL?.(new Blob([new Uint8Array(bytes)], { type: target.mimeType })) ?? direct;
      } catch {
        // Byte-based previews can still open when a browser blocks object URLs.
        url = direct;
      }
      if (!url) {
        const kind = classifyAttachmentKind(target.name, target.mimeType);
        if (kind === "docx" && bytes.byteLength <= 1024 * 1024) {
          url = "data:application/octet-stream;base64," + bytesToBase64(bytes);
        }
        if (["image", "video", "audio"].includes(kind)) return { failure: { key: "previewLoadFailed" } };
      }
    }
    return { bytes, url, librarySha: target.libraryItemId && key !== target.libraryItemId ? key : undefined };
  }
  const load: Load = (item, refresh = false) => {
    const key = item.assetSha256 ?? item.id;
    const existing = cache.get(key);
    if (existing && !refresh) return existing;
    const pending = resolve(item, refresh).catch(downloadFailure);
    cache.set(key, pending);
    return pending;
  };

  return (
    <Viewer
      {...props}
      key={index}
      doc={active === doc ? doc : { ...active, onReply: active.onReply ?? doc.onReply }}
      gallery={gallery}
      index={index}
      select={select}
      load={load}
    />
  );
}

export function AttachmentPreviewModal(props: AttachmentPreviewModalProps) {
  const { doc, open, onOpenChange } = props;
  const origin = useRef<HTMLElement | null>(null);
  if (!doc || !open) return null;
  return (
    <Dialog.Root open onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Overlay className="bs-preview-shade" />
        <Dialog.Content
          className="bs-preview-window"
          aria-describedby={undefined}
          onOpenAutoFocus={(event) => {
            origin.current = document.activeElement as HTMLElement;
            event.preventDefault();
            (event.target as HTMLElement)?.focus?.({ preventScroll: true });
          }}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            if (origin.current?.isConnected) origin.current.focus({ preventScroll: true });
          }}
        >
          <Session {...props} doc={doc} key={doc.id} />
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
