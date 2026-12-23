import { useEffect, useRef, useState } from "react";
import type { PDFDocumentProxy } from "pdfjs-dist";
import worker from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import { translate } from "../../i18n";
import type { Locale } from "../../lib/theme";

export const PDF_WORKER_SRC = worker;

function Page({
  pdf,
  page,
  zoom,
  error,
}: {
  pdf: PDFDocumentProxy;
  page: number;
  zoom: number;
  error: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [visible, setVisible] = useState(page === 1);
  const [ratio, setRatio] = useState(1.414);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!ref.current || typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return;
    }
    const observer = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting), {
      rootMargin: "700px",
    });
    observer.observe(ref.current);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (!visible || !ref.current) return;
    const container = ref.current;
    const canvas = document.createElement("canvas");
    canvas.dataset.testid = "preview-pdf-canvas";
    container.append(canvas);
    let stale = false;
    let render: ReturnType<Awaited<ReturnType<PDFDocumentProxy["getPage"]>>["render"]> | undefined;
    void pdf
      .getPage(page)
      .then(async (source) => {
        if (stale) return;
        const base = source.getViewport({ scale: 1 });
        setRatio(base.height / base.width);
        const scale = Math.min(2 * zoom, 4096 / Math.max(base.width, base.height));
        const viewport = source.getViewport({ scale });
        canvas.width = Math.ceil(viewport.width);
        canvas.height = Math.ceil(viewport.height);
        render = source.render({ canvas, viewport });
        await render.promise;
      })
      .catch(() => {
        if (!stale) setFailed(true);
      });
    return () => {
      stale = true;
      render?.cancel();
      canvas.remove();
    };
  }, [pdf, visible, page, zoom]);

  return (
    <div ref={ref} className="bs-pdf-page" style={{ aspectRatio: 1 / ratio }} data-page={page}>
      {failed && <span role="alert">{error}</span>}
    </div>
  );
}

export function PdfView({
  bytes,
  fallback,
  zoom,
  locale,
}: {
  bytes?: Uint8Array;
  fallback?: string;
  zoom: number;
  locale: Locale;
}) {
  const [pdf, setPdf] = useState<PDFDocumentProxy>();
  const [failed, setFailed] = useState(false);
  const error = translate(locale, "previewLoadFailed");
  useEffect(() => {
    if (!bytes) return;
    let stopped = false;
    let dispose: (() => void) | undefined;
    void import("pdfjs-dist")
      .then(async (lib) => {
        if (stopped) return;
        lib.GlobalWorkerOptions.workerSrc = PDF_WORKER_SRC;
        const task = lib.getDocument({ data: new Uint8Array(bytes) });
        dispose = () => {
          void task.destroy();
        };
        const source = await task.promise;
        if (!stopped) setPdf(source);
      })
      .catch(() => {
        if (!stopped) setFailed(true);
      });
    return () => {
      stopped = true;
      dispose?.();
    };
  }, [bytes]);
  return (
    <div
      data-testid="preview-pdf-view"
      className="bs-pdf-stack"
      style={{ width: zoom * 100 + "%", maxWidth: zoom * 900 }}
    >
      {pdf ? (
        Array.from({ length: pdf.numPages }, (_, i) => (
          <div key={i}>
            <Page pdf={pdf} page={i + 1} zoom={zoom} error={error} />
            <small>
              {translate(locale, "previewPageLabel")} {i + 1} / {pdf.numPages}
            </small>
          </div>
        ))
      ) : failed && !fallback ? (
        <p role="alert">{error}</p>
      ) : (
        <>
          <canvas data-testid="preview-pdf-canvas" hidden />
          {fallback ? (
            <>
              <small>{translate(locale, "previewPageLabel")} 1 / 1</small>
              <pre>{fallback}</pre>
            </>
          ) : (
            translate(locale, "previewLoading")
          )}
        </>
      )}
    </div>
  );
}
