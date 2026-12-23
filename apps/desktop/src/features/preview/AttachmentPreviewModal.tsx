import { lazy, Suspense, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  ChevronLeft,
  ChevronRight,
  Download,
  FileText,
  RotateCw,
  Send,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import pdfWorkerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import { Badge, Button, Input, Modal, Spinner } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { classifyAttachmentKind } from "../../lib/attachments";
import type { HostBridge } from "../../lib/host-bridge";
import type { AppearanceMode, Locale } from "../../lib/theme";
import type { PreviewDocumentTarget } from "../../lib/types";
import { AssetActions } from "./AssetActions";
import { RichMarkdown } from "./RichMarkdown";

const LazyHtmlPreviewBlock = lazy(() =>
  import("../rich/HtmlPreviewBlock").then((m) => ({ default: m.HtmlPreviewBlock })),
);

const SHEET_PAGE_SIZE = 200;

export const PDF_WORKER_SRC = pdfWorkerUrl;

export interface AttachmentPreviewModalProps {
  doc: PreviewDocumentTarget | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  locale: Locale;
  appearance: AppearanceMode;
  api?: WorkspaceApi | null;
  bridge?: HostBridge;
  onFollowUp?: (doc: PreviewDocumentTarget, question: string) => void;
}

interface ParsedSheet {
  name: string;
  headers: string[];
  rows: string[][];
  totalRows: number;
}

interface PdfDocumentLike {
  numPages: number;
  getPage(pageNumber: number): Promise<{
    getViewport(opts: { scale: number }): { width: number; height: number };
    render(opts: {
      canvasContext: CanvasRenderingContext2D;
      viewport: { width: number; height: number };
      canvas: HTMLCanvasElement;
    }): { promise: Promise<void>; cancel?: () => void };
  }>;
  destroy?: () => Promise<void> | void;
}

const ALLOWED_DOCX_TAGS = new Set([
  "p",
  "h1",
  "h2",
  "h3",
  "h4",
  "ul",
  "ol",
  "li",
  "strong",
  "em",
  "b",
  "i",
  "u",
  "br",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
  "blockquote",
  "code",
  "pre",
  "a",
]);

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function isSafeHref(raw: string): boolean {
  const trimmed = raw.trim();
  return /^(https?:\/\/|mailto:)/i.test(trimmed);
}

/**
 * Strict DOM whitelist sanitizer for `mammoth.convertToHtml` output.
 * Preserves structural headings, lists, emphasis, and tables while stripping
 * scripts, styles, iframes, images with arbitrary schemes, and all event handlers.
 */
export function sanitizeDocxHtml(rawHtml: string): string {
  if (typeof DOMParser === "undefined") {
    return `<p>${escapeHtml(rawHtml.replace(/<[^>]+>/g, " ").trim())}</p>`;
  }
  const parser = new DOMParser();
  const doc = parser.parseFromString(rawHtml, "text/html");

  const serializeNode = (node: Node): string => {
    if (node.nodeType === Node.TEXT_NODE) {
      return escapeHtml(node.textContent ?? "");
    }
    if (node.nodeType !== Node.ELEMENT_NODE) {
      return "";
    }
    const el = node as HTMLElement;
    const tag = el.tagName.toLowerCase();
    if (tag === "script" || tag === "style" || tag === "iframe" || tag === "object") {
      return "";
    }
    const childrenHtml = Array.from(el.childNodes).map(serializeNode).join("");
    if (!ALLOWED_DOCX_TAGS.has(tag)) {
      return childrenHtml;
    }
    if (tag === "br") {
      return "<br />";
    }
    if (tag === "a") {
      const href = el.getAttribute("href") ?? "";
      if (isSafeHref(href)) {
        return `<a href="${escapeHtml(href)}" target="_blank" rel="noopener noreferrer">${childrenHtml}</a>`;
      }
      return childrenHtml;
    }
    return `<${tag}>${childrenHtml}</${tag}>`;
  };

  return Array.from(doc.body.childNodes).map(serializeNode).join("");
}

/**
 * Full-format lazy-loaded document & media preview workbench (Spec 012 Task 3.1):
 * - Fetches remote/authenticated assets via `api.downloadAsset` (Bearer token)
 * - PDF: configures local `pdf.worker.min.mjs`, keeps `<canvas>` mounted permanently,
 *   loads `PDFDocumentProxy` once per document, cancels stale renders, and destroys on unmount
 * - Excel / CSV / TSV: multi-sheet grid via dynamic `xlsx` with UTF-8 `codepage: 65001`,
 *   full column discovery, frozen headers, 200-row pagination, and click-to-copy cell
 * - DOCX: structured HTML via dynamic `mammoth.convertToHtml` + strict DOM whitelist sanitizer
 * - Image: zoom + 90-degree rotation + reset
 * - Audio / Video: native media playback via ObjectURL
 * - Code / Text / Markdown: syntax highlighted via `RichMarkdown`
 */
export function AttachmentPreviewModal({
  doc,
  open,
  onOpenChange,
  locale,
  appearance,
  api = null,
  bridge,
  onFollowUp,
}: AttachmentPreviewModalProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [followUp, setFollowUp] = useState("");
  const [copiedCell, setCopiedCell] = useState<string | null>(null);

  // Resolved binary & text payloads keyed strictly to the current `doc` reference
  const [resolvedBytesState, setResolvedBytesState] = useState<{
    doc: PreviewDocumentTarget;
    bytes: Uint8Array;
  } | null>(null);
  const [resolvedTextState, setResolvedTextState] = useState<{
    doc: PreviewDocumentTarget;
    text: string;
  } | null>(null);
  const resolvedBytes =
    doc && resolvedBytesState?.doc === doc ? resolvedBytesState.bytes : (doc?.bytes ?? null);
  const resolvedText =
    doc && resolvedTextState?.doc === doc ? resolvedTextState.text : (doc?.textContent ?? null);

  // Image / PDF zoom & rotation state
  const [zoom, setZoom] = useState(1);
  const [rotation, setRotation] = useState(0);

  // PDF document & pagination state
  const [pdfDoc, setPdfDoc] = useState<PdfDocumentLike | null>(null);
  const [pdfPage, setPdfPage] = useState(1);
  const [pdfPageCount, setPdfPageCount] = useState(1);
  const [pdfFallbackText, setPdfFallbackText] = useState<string | null>(null);
  const pdfCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const activeRenderTaskRef = useRef<{ cancel?: () => void } | null>(null);

  // Spreadsheet multi-sheet + pagination state
  const [sheets, setSheets] = useState<ParsedSheet[]>([]);
  const [activeSheetIdx, setActiveSheetIdx] = useState(0);
  const [sheetPage, setSheetPage] = useState(0);

  // DOCX sanitized structural HTML or text paragraphs
  const [docxHtml, setDocxHtml] = useState<string | null>(null);
  const [docxParagraphs, setDocxParagraphs] = useState<string[]>([]);

  // Object URL for binary media preview & download
  const [objectUrl, setObjectUrl] = useState<string | null>(null);

  const mediaKind = useMemo(
    () => (doc ? classifyAttachmentKind(doc.name, doc.mimeType) : "other"),
    [doc],
  );

  // Step 1: Reset view state & resolve authenticated asset bytes when `doc` or `open` changes
  useEffect(() => {
    setZoom(1);
    setRotation(0);
    setPdfDoc(null);
    setPdfPage(1);
    setPdfPageCount(1);
    setPdfFallbackText(null);
    setSheets([]);
    setActiveSheetIdx(0);
    setSheetPage(0);
    setDocxHtml(null);
    setDocxParagraphs([]);
    setFollowUp("");
    setCopiedCell(null);
    setLoadError(null);
    setResolvedBytesState(null);
    setResolvedTextState(null);

    if (!doc || !open) return;

    // Raw HTML preview target uses `/api/v0/html-shell` directly without downloading assets.
    if (typeof doc.htmlSource === "string") {
      return;
    }

    let cancelled = false;
    const assetKey =
      doc.assetSha256 ??
      (doc.url && !doc.url.startsWith("data:") && !doc.url.startsWith("blob:") ? doc.url : null);

    if (doc.bytes) {
      setResolvedBytesState({ doc, bytes: doc.bytes });
      return;
    }

    if (assetKey && api) {
      setLoading(true);
      void api
        .downloadAsset(assetKey)
        .then((bytes) => {
          if (cancelled) return;
          setResolvedBytesState({ doc, bytes });
          if (mediaKind === "code" && !doc.textContent) {
            setResolvedTextState({ doc, text: new TextDecoder().decode(bytes) });
          }
        })
        .catch(() => {
          if (!cancelled) {
            if (!doc.textContent && !doc.url) {
              setLoadError(t("previewLoadFailed"));
            }
          }
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }

    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [doc, open, api, mediaKind]);

  // Step 2: Manage ObjectURL lifecycle for binary media and downloads
  useEffect(() => {
    if (!doc || !open) {
      setObjectUrl(null);
      return;
    }
    let revokedUrl: string | null = null;
    if (resolvedBytes && typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
      const copy = new Uint8Array(resolvedBytes.byteLength);
      copy.set(resolvedBytes);
      revokedUrl = URL.createObjectURL(new Blob([copy], { type: doc.mimeType }));
      setObjectUrl(revokedUrl);
    } else if (doc.url && (doc.url.startsWith("data:") || doc.url.startsWith("blob:"))) {
      setObjectUrl(doc.url);
    } else {
      setObjectUrl(null);
    }
    return () => {
      if (revokedUrl) URL.revokeObjectURL(revokedUrl);
    };
  }, [doc, open, resolvedBytes]);

  // Step 3: Lazy-load format parsers (Spreadsheet, DOCX, PDF document load — NOT per-page)
  useEffect(() => {
    if (!doc || !open) return;
    let cancelled = false;
    let loadedPdf: PdfDocumentLike | null = null;

    const loadFormat = async () => {
      if (mediaKind === "spreadsheet") {
        if (!resolvedBytes && !resolvedText) return;
        setLoading(true);
        try {
          const XLSX = await import("xlsx");
          const wb = resolvedBytes
            ? XLSX.read(resolvedBytes, { type: "array", codepage: 65001 })
            : XLSX.read(resolvedText ?? "", { type: "string", codepage: 65001 });
          const parsed: ParsedSheet[] = wb.SheetNames.map((name) => {
            const sheet = wb.Sheets[name];
            const matrix = XLSX.utils.sheet_to_json<unknown[]>(sheet, {
              header: 1,
              defval: "",
            });
            const rawHeaders = (matrix[0] ?? []).map((cell) => String(cell ?? ""));
            const allRows = matrix.slice(1).map((row) => row.map((cell) => String(cell ?? "")));
            const maxCols = Math.max(
              rawHeaders.length,
              ...allRows.map((row) => row.length),
              0,
            );
            const headers = Array.from({ length: maxCols }, (_, i) => rawHeaders[i] || `Col ${i + 1}`);
            return {
              name,
              headers,
              rows: allRows,
              totalRows: allRows.length,
            };
          });
          if (!cancelled) {
            setSheets(parsed);
            setSheetPage(0);
          }
        } catch {
          if (!cancelled) {
            setSheets([]);
            setLoadError(t("previewLoadFailed"));
          }
        } finally {
          if (!cancelled) setLoading(false);
        }
      } else if (mediaKind === "docx") {
        if (!resolvedBytes && !resolvedText) return;
        setLoading(true);
        try {
          if (resolvedBytes) {
            const mammoth = await import("mammoth");
            const copy = new Uint8Array(resolvedBytes.byteLength);
            copy.set(resolvedBytes);
            const result = await mammoth.convertToHtml({ arrayBuffer: copy.buffer });
            const safeHtml = sanitizeDocxHtml(result.value);
            if (!cancelled) {
              setDocxHtml(safeHtml);
              setDocxParagraphs([]);
            }
          } else if (resolvedText) {
            const lines = resolvedText
              .split(/\r?\n/)
              .map((l) => l.trim())
              .filter(Boolean);
            if (!cancelled) {
              setDocxHtml(null);
              setDocxParagraphs(lines);
            }
          }
        } catch {
          if (!cancelled) {
            if (resolvedText) {
              setDocxParagraphs(
                resolvedText
                  .split(/\r?\n/)
                  .map((l) => l.trim())
                  .filter(Boolean),
              );
            } else {
              setLoadError(t("previewLoadFailed"));
            }
          }
        } finally {
          if (!cancelled) setLoading(false);
        }
      } else if (mediaKind === "pdf") {
        if (!resolvedBytes) {
          if (resolvedText) {
            setPdfPageCount(1);
            setPdfFallbackText(resolvedText);
          }
          return;
        }
        setLoading(true);
        try {
          const pdfjs = await import("pdfjs-dist");
          if (pdfjs.GlobalWorkerOptions) {
            pdfjs.GlobalWorkerOptions.workerSrc = PDF_WORKER_SRC;
          }
          // Pass a fresh slice so transferring the ArrayBuffer to the PDF worker never detaches `resolvedBytes`
          const loadingTask = pdfjs.getDocument({ data: resolvedBytes.slice() });
          const pdf = (await loadingTask.promise) as unknown as PdfDocumentLike;
          if (cancelled) {
            void pdf.destroy?.();
            return;
          }
          loadedPdf = pdf;
          setPdfDoc(pdf);
          setPdfPageCount(pdf.numPages);
          setPdfFallbackText(null);
        } catch {
          if (!cancelled) {
            setPdfDoc(null);
            if (resolvedText) {
              setPdfFallbackText(resolvedText);
            } else {
              setLoadError(t("previewLoadFailed"));
            }
          }
        } finally {
          if (!cancelled) setLoading(false);
        }
      }
    };

    void loadFormat();
    return () => {
      cancelled = true;
      if (loadedPdf) {
        void loadedPdf.destroy?.();
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [doc, open, mediaKind, resolvedBytes, resolvedText]);

  // Step 4: Render current PDF page onto the always-mounted `<canvas>` with renderTask cancellation
  useEffect(() => {
    if (!open || mediaKind !== "pdf" || !pdfDoc) return;
    let cancelled = false;

    const renderPage = async () => {
      activeRenderTaskRef.current?.cancel?.();
      activeRenderTaskRef.current = null;
      const canvas = pdfCanvasRef.current;
      if (!canvas) return;

      try {
        const page = await pdfDoc.getPage(Math.min(pdfPage, pdfDoc.numPages));
        if (cancelled) return;
        const viewport = page.getViewport({ scale: zoom });
        const ctx = canvas.getContext("2d");
        if (!ctx) return;
        canvas.width = viewport.width;
        canvas.height = viewport.height;
        const task = page.render({ canvasContext: ctx, viewport, canvas });
        activeRenderTaskRef.current = task;
        await task.promise;
      } catch (err) {
        const name = err instanceof Error ? err.name : "";
        if (!cancelled && name !== "RenderingCancelledException") {
          setLoadError(t("previewLoadFailed"));
        }
      } finally {
        if (!cancelled) activeRenderTaskRef.current = null;
      }
    };

    void renderPage();
    return () => {
      cancelled = true;
      activeRenderTaskRef.current?.cancel?.();
      activeRenderTaskRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, mediaKind, pdfDoc, pdfPage, zoom]);

  const handleDownload = () => {
    if (!doc) return;
    const href = objectUrl ?? doc.url;
    if (!href) return;
    const a = document.createElement("a");
    a.href = href;
    a.download = doc.name;
    a.click();
  };

  const handleFollowUpSubmit = (e: FormEvent) => {
    e.preventDefault();
    if (!doc || !followUp.trim()) return;
    onFollowUp?.(doc, followUp.trim());
    setFollowUp("");
    onOpenChange(false);
  };

  const activeSheet = sheets[activeSheetIdx] ?? null;
  const sheetPageCount = activeSheet
    ? Math.max(1, Math.ceil(activeSheet.totalRows / SHEET_PAGE_SIZE))
    : 1;
  const visibleSheetRows = activeSheet
    ? activeSheet.rows.slice(sheetPage * SHEET_PAGE_SIZE, (sheetPage + 1) * SHEET_PAGE_SIZE)
    : [];
  const rowWindowStart = activeSheet && activeSheet.totalRows > 0 ? sheetPage * SHEET_PAGE_SIZE + 1 : 0;
  const rowWindowEnd = activeSheet
    ? Math.min(activeSheet.totalRows, (sheetPage + 1) * SHEET_PAGE_SIZE)
    : 0;

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={doc?.name ?? t("previewOpenBtn")}
      maxWidthClass="max-w-[880px]"
      fullScreenOnMobile
    >
      {doc && (
        <div className="space-y-4" data-testid="attachment-preview-modal">
          {/* Top toolbar */}
          <div className="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-[var(--border-hairline)]">
            <div className="flex items-center gap-2 text-caption text-[var(--text-secondary)]">
              <FileText className="w-4 h-4 shrink-0" strokeWidth={1.75} />
              <Badge tone="neutral" size="sm">
                {typeof doc.htmlSource === "string" ? "HTML" : mediaKind.toUpperCase()}
              </Badge>
              {doc.sizeLabel && <span className="tabular-nums">{doc.sizeLabel}</span>}
              {doc.sourceLabel && <span>· {doc.sourceLabel}</span>}
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              {(mediaKind === "image" || mediaKind === "pdf") && (
                <>
                  <Button
                    variant="secondary"
                    size="xs"
                    leftIcon={<ZoomOut strokeWidth={1.75} />}
                    onClick={() => setZoom((z) => Math.max(0.5, Number((z - 0.25).toFixed(2))))}
                  >
                    {t("previewZoomOut")}
                  </Button>
                  <Button
                    variant="secondary"
                    size="xs"
                    leftIcon={<ZoomIn strokeWidth={1.75} />}
                    onClick={() => setZoom((z) => Math.min(3, Number((z + 0.25).toFixed(2))))}
                  >
                    {t("previewZoomIn")}
                  </Button>
                </>
              )}
              {mediaKind === "image" && (
                <Button
                  variant="secondary"
                  size="xs"
                  leftIcon={<RotateCw strokeWidth={1.75} />}
                  onClick={() => setRotation((r) => (r + 90) % 360)}
                >
                  {t("previewRotate")}
                </Button>
              )}
              {(zoom !== 1 || rotation !== 0) && (
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => {
                    setZoom(1);
                    setRotation(0);
                  }}
                >
                  {t("previewReset")}
                </Button>
              )}
              {(objectUrl || doc.url) && (
                <Button
                  variant="secondary"
                  size="xs"
                  leftIcon={<Download strokeWidth={1.75} />}
                  onClick={handleDownload}
                >
                  {t("previewDownloadBtn")}
                </Button>
              )}
              <AssetActions fileName={doc.name} bytes={resolvedBytes} locale={locale} />
            </div>
          </div>

          {/* Preview Body (loading renders as an overlay so `<canvas>` stays mounted) */}
          <div className="relative min-h-[260px] max-h-[52vh] overflow-auto rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-canvas)] p-3">
            {loading && (
              <div
                data-testid="preview-loading-overlay"
                className="absolute inset-0 z-20 flex items-center justify-center gap-2 bg-[var(--bg-canvas)]/80 backdrop-blur-[2px] text-body-sm text-[var(--text-secondary)]"
              >
                <Spinner size={16} />
                <span>{t("previewLoading")}</span>
              </div>
            )}

            {loadError ? (
              <div className="py-10 text-center text-body-sm text-[var(--text-secondary)]">
                {loadError}
              </div>
            ) : mediaKind === "pdf" ? (
              <div className="space-y-3" data-testid="preview-pdf-view">
                <div className="flex items-center justify-between text-caption text-[var(--text-secondary)]">
                  <span className="tabular-nums">
                    {t("previewPageLabel")} {pdfPage} / {pdfPageCount} ({Math.round(zoom * 100)}%)
                  </span>
                  <div className="flex items-center gap-1.5">
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={pdfPage <= 1}
                      leftIcon={<ChevronLeft strokeWidth={1.75} />}
                      onClick={() => setPdfPage((p) => Math.max(1, p - 1))}
                    >
                      {t("previewPrevPage")}
                    </Button>
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={pdfPage >= pdfPageCount}
                      rightIcon={<ChevronRight strokeWidth={1.75} />}
                      onClick={() => setPdfPage((p) => Math.min(pdfPageCount, p + 1))}
                    >
                      {t("previewNextPage")}
                    </Button>
                  </div>
                </div>
                <canvas
                  ref={pdfCanvasRef}
                  data-testid="preview-pdf-canvas"
                  className={`mx-auto rounded-[var(--radius-sm)] ${pdfDoc ? "block" : "hidden"}`}
                />
                {!pdfDoc && pdfFallbackText && (
                  <div className="p-4 rounded-[var(--radius-sm)] bg-[var(--bg-canvas-elevated)] border border-[var(--border-hairline)] text-body-sm text-[var(--text-primary)] whitespace-pre-wrap">
                    {pdfFallbackText}
                  </div>
                )}
              </div>
            ) : mediaKind === "spreadsheet" && activeSheet ? (
              <div className="space-y-3" data-testid="preview-spreadsheet-view">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-micro text-[var(--text-tertiary)]">
                      {t("previewSheetLabel")}:
                    </span>
                    {sheets.map((s, idx) => (
                      <Button
                        key={s.name}
                        size="xs"
                        variant={idx === activeSheetIdx ? "primary" : "secondary"}
                        onClick={() => {
                          setActiveSheetIdx(idx);
                          setSheetPage(0);
                        }}
                      >
                        {s.name}
                      </Button>
                    ))}
                  </div>
                  {copiedCell && (
                    <Badge tone="success" size="sm">
                      {t("previewCellCopied")}: {copiedCell}
                    </Badge>
                  )}
                </div>

                {activeSheet.totalRows > SHEET_PAGE_SIZE && (
                  <div className="flex items-center justify-between gap-2 text-micro text-[var(--text-tertiary)] tabular-nums">
                    <span>
                      {t("previewRowsRangeLabel")}: {rowWindowStart}-{rowWindowEnd} /{" "}
                      {activeSheet.totalRows}
                    </span>
                    <div className="flex items-center gap-1">
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={sheetPage <= 0}
                        onClick={() => setSheetPage((p) => Math.max(0, p - 1))}
                      >
                        {t("previewPrevPage")}
                      </Button>
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={sheetPage + 1 >= sheetPageCount}
                        onClick={() => setSheetPage((p) => Math.min(sheetPageCount - 1, p + 1))}
                      >
                        {t("previewNextPage")}
                      </Button>
                    </div>
                  </div>
                )}

                <div className="max-h-[340px] overflow-auto rounded-[var(--radius-sm)] border border-[var(--border-subtle)]">
                  <table className="w-full border-collapse text-body-sm tabular-nums">
                    <thead className="sticky top-0 z-10 bg-[var(--bg-canvas-elevated)] border-b border-[var(--border-subtle)]">
                      <tr>
                        {activeSheet.headers.map((h, hi) => (
                          <th
                            key={`h-${hi}`}
                            className="px-3 py-2 text-left font-medium text-[var(--text-secondary)] whitespace-nowrap"
                          >
                            {h}
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--border-hairline)]">
                      {visibleSheetRows.map((row, ri) => (
                        <tr key={`r-${ri}`} className="hover:bg-[var(--bg-surface-subtle)]">
                          {activeSheet.headers.map((_, ci) => {
                            const val = row[ci] ?? "";
                            return (
                              <td
                                key={`c-${ri}-${ci}`}
                                onClick={() => {
                                  void navigator.clipboard?.writeText(val).catch(() => {});
                                  setCopiedCell(val.slice(0, 32));
                                }}
                                className="px-3 py-1.5 text-[var(--text-primary)] whitespace-nowrap cursor-copy"
                              >
                                {val}
                              </td>
                            );
                          })}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            ) : mediaKind === "docx" ? (
              <div
                className="space-y-2.5 p-3 bg-[var(--bg-canvas-elevated)] rounded-[var(--radius-sm)]"
                data-testid="preview-docx-view"
              >
                {docxHtml ? (
                  <div
                    className="space-y-2 text-body text-[var(--text-primary)] leading-relaxed [&_h1]:text-h1 [&_h2]:text-h2 [&_h3]:text-h3 [&_ul]:list-disc [&_ul]:pl-5 [&_ol]:list-decimal [&_ol]:pl-5 [&_table]:w-full [&_table]:border-collapse [&_th]:border [&_th]:border-[var(--border-subtle)] [&_th]:px-2 [&_th]:py-1 [&_td]:border [&_td]:border-[var(--border-hairline)] [&_td]:px-2 [&_td]:py-1"
                    dangerouslySetInnerHTML={{ __html: docxHtml }}
                  />
                ) : (
                  docxParagraphs.map((para, idx) => (
                    <p
                      key={`doc-${idx}`}
                      className="text-body text-[var(--text-primary)] leading-relaxed"
                    >
                      {para}
                    </p>
                  ))
                )}
              </div>
            ) : mediaKind === "image" ? (
              <div
                className="flex items-center justify-center min-h-[220px] overflow-auto"
                data-testid="preview-image-view"
              >
                {objectUrl ? (
                  <img
                    src={objectUrl}
                    alt={doc.name}
                    style={{
                      transform: `scale(${zoom}) rotate(${rotation}deg)`,
                      transition: "transform 160ms ease",
                    }}
                    className="max-w-full max-h-[360px] object-contain rounded-[var(--radius-sm)]"
                  />
                ) : (
                  <span className="text-caption text-[var(--text-tertiary)]">
                    {t("previewLoadFailed")}
                  </span>
                )}
              </div>
            ) : mediaKind === "audio" ? (
              <div className="py-8 flex flex-col items-center gap-3" data-testid="preview-audio-view">
                <audio controls src={objectUrl ?? undefined} className="w-full max-w-[480px]" />
              </div>
            ) : mediaKind === "video" ? (
              <div className="flex justify-center" data-testid="preview-video-view">
                <video
                  controls
                  src={objectUrl ?? undefined}
                  className="max-h-[360px] max-w-full rounded-[var(--radius-sm)]"
                />
              </div>
            ) : typeof doc.htmlSource === "string" ? (
              <div data-testid="preview-html-shell-view">
                <Suspense fallback={<Spinner size={18} />}>
                  <LazyHtmlPreviewBlock
                    html={doc.htmlSource}
                    locale={locale}
                    api={api}
                    bridge={bridge}
                    fullscreen
                  />
                </Suspense>
              </div>
            ) : mediaKind === "code" ? (
              <RichMarkdown
                content={`\`\`\`${doc.name.split(".").pop() ?? "text"}\n${resolvedText ?? ""}\n\`\`\``}
                locale={locale}
                appearance={appearance}
              />
            ) : (
              <div className="py-10 text-center text-body-sm text-[var(--text-secondary)]">
                {t("previewUnsupportedFormat")}
              </div>
            )}
          </div>

          {/* Preview-side Follow-Up Composer */}
          {onFollowUp && (
            <form onSubmit={handleFollowUpSubmit} className="flex items-center gap-2 pt-1">
              <Input
                value={followUp}
                onChange={(e) => setFollowUp(e.target.value)}
                placeholder={t("previewFollowUpPlaceholder")}
                className="flex-1"
              />
              <Button
                type="submit"
                variant="primary"
                size="md"
                disabled={!followUp.trim()}
                leftIcon={<Send strokeWidth={1.75} />}
              >
                {t("previewFollowUpSendBtn")}
              </Button>
            </form>
          )}
        </div>
      )}
    </Modal>
  );
}
