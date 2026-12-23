import { useEffect, useRef, useState } from "react";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import { Button, Spinner } from "../../components/ui";
import { Copy, ChevronsUpDown } from "lucide-react";
import { sanitizeDocxHtml } from "./docx-html";
import type { OfficeKind, OfficePreview } from "./office";
import { OfficeTimeoutError, OfficeWorkerError, readOffice } from "./parse-office";

type Workbook = Extract<OfficePreview, { kind: "spreadsheet" }>;
const PAGE_SIZE = 200;
type Cell = { row: number; col: number };
const first = { row: 0, col: 0 };

function SheetView({ book, locale }: { book: Workbook; locale: Locale }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [sheet, setSheet] = useState(0);
  const [page, setPage] = useState(0);
  const [notice, setNotice] = useState("");
  const [expanded, setExpanded] = useState(false);
  const [anchor, setAnchor] = useState(first);
  const [focus, setFocus] = useState(first);
  const dragging = useRef(false);
  const moved = useRef(false);
  const table = useRef<HTMLTableElement>(null);
  useEffect(() => {
    const stop = () => {
      dragging.current = false;
    };
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
    return () => {
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
    };
  }, []);
  const { rows } = book.sheets[sheet];
  const start = 1 + page * PAGE_SIZE;
  const end = Math.min(rows.length, start + PAGE_SIZE);
  const left = Math.min(anchor.col, focus.col),
    right = Math.max(anchor.col, focus.col);
  const top = Math.min(anchor.row, focus.row),
    bottom = Math.max(anchor.row, focus.row);
  const selectedText = () => {
    const visible = rows.slice(Math.max(top, start), bottom + 1);
    if (!top && rows[0]) visible.unshift(rows[0]);
    return visible.map((row) => row.slice(left, right + 1).join("\t")).join("\n");
  };
  function select(cell: Cell, extend = false) {
    if (!extend) setAnchor(cell);
    setFocus(cell);
    setNotice("");
  }
  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      setNotice(t("previewCellCopied") + ": " + text.slice(0, 40));
    } catch {
      setNotice(t("previewCopyError"));
    }
  }
  function renderCell(value: string, row: number, col: number) {
    const Tag = row ? "td" : "th";
    const selected = top <= row && row <= bottom && left <= col && col <= right;
    return (
      <Tag
        key={col}
        aria-selected={selected}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          dragging.current = true;
          moved.current = false;
          select({ row, col }, e.shiftKey);
          table.current?.focus({ preventScroll: true });
        }}
        onPointerEnter={() => {
          if (dragging.current) {
            moved.current = true;
            select({ row, col }, true);
          }
        }}
        onClick={(e) => {
          if (!moved.current && !e.shiftKey) {
            select({ row, col });
          }
          moved.current = false;
        }}
        title={value}
      >
        {value}
      </Tag>
    );
  }
  return (
    <div data-testid="preview-spreadsheet-view" className="bs-sheet">
      <div className="bs-sheet-bar">
        <div role="tablist" aria-label={t("previewSheetLabel")}>
          {book.sheets.map(({ name }, i) => (
            <button
              type="button"
              role="tab"
              aria-selected={sheet === i}
              key={name}
              onClick={() => {
                setSheet(i);
                setPage(0);
                select(first);
              }}
            >
              {name}
            </button>
          ))}
        </div>
        {rows.length > PAGE_SIZE + 1 && (
          <>
            <button
              disabled={!page}
              onClick={() => {
                setPage(page - 1);
                select(first);
              }}
            >
              {t("previewPrevPage")}
            </button>
            <span>
              {start}–{end - 1} / {rows.length - 1}
            </span>
            <button
              disabled={end === rows.length}
              onClick={() => {
                setPage(page + 1);
                select(first);
              }}
            >
              {t("previewNextPage")}
            </button>
          </>
        )}
        {notice && <span role="status">{notice}</span>}
      </div>
      <div className="bs-sheet-formula">
        <span className={expanded ? "" : "truncate"}>{rows[focus.row]?.[focus.col]}</span>
        <button
          className="bs-view-tool"
          aria-expanded={expanded}
          aria-label={t("previewExpand")}
          onClick={() => setExpanded(!expanded)}
        >
          <ChevronsUpDown />
        </button>
        <button
          className="bs-view-tool"
          aria-label={t("previewCopyRange")}
          onClick={() => void copy(selectedText())}
        >
          <Copy />
        </button>
      </div>
      {book.clipped && <p>{t("previewClipped")}</p>}
      <div className="bs-sheet-scroll">
        <table
          ref={table}
          tabIndex={0}
          aria-label={book.sheets[sheet].name}
          onCopy={(e) => {
            e.preventDefault();
            e.clipboardData.setData("text/plain", selectedText());
          }}
          onKeyDown={(e) => {
            if (!rows.length || !["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].includes(e.key)) return;
            e.preventDefault();
            const delta = e.key === "ArrowUp" ? -1 : e.key === "ArrowDown" ? 1 : 0;
            const row =
              delta && !focus.row
                ? delta > 0
                  ? start
                  : 0
                : Math.min(end - 1, Math.max(0, focus.row + delta));
            const next = row < start ? 0 : row;
            const col = Math.max(
              0,
              Math.min(
                (rows[next]?.length ?? 1) - 1,
                focus.col + (e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : 0),
              ),
            );
            select({ row: next, col }, e.shiftKey);
            table.current?.rows[next ? next - start + 1 : 0]?.cells[col]?.scrollIntoView({
              block: "nearest",
              inline: "nearest",
            });
          }}
        >
          <thead>
            <tr>{rows[0]?.map((value, col) => renderCell(value, 0, col))}</tr>
          </thead>
          <tbody>
            {rows.slice(start, end).map((row, index) => (
              <tr key={index}>{row.map((value, col) => renderCell(value, start + index, col))}</tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

export function OfficeView({ kind, bytes, locale }: { kind: OfficeKind; bytes: Uint8Array; locale: Locale }) {
  const [result, setResult] = useState<OfficePreview | AppMessageKey>();
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const abort = new AbortController();
    setResult(undefined);
    void readOffice(kind, bytes, abort.signal)
      .then((value) => {
        if (abort.signal.aborted) return;
        setResult(value.kind === "docx" ? { ...value, html: sanitizeDocxHtml(value.html, value.legacyReport) } : value);
      })
      .catch((error) => {
        if (abort.signal.aborted) return;
        setResult(error instanceof OfficeTimeoutError ? "previewOfficeTimeout"
          : error instanceof OfficeWorkerError ? "previewWorkerFailed" : "previewOfficeFailed");
      });
    return () => abort.abort();
  }, [bytes, kind, attempt]);
  if (result === undefined)
    return (
      <div className="bs-view-status">
        <Spinner size={22} />
        {translate(locale, "previewLoading")}
      </div>
    );
  if (typeof result === "string")
    return (
      <div className="bs-view-status" role="alert">
        {translate(locale, result)}
        <Button size="sm" variant="secondary" onClick={() => setAttempt((n) => n + 1)}>
          {translate(locale, "retry")}
        </Button>
      </div>
    );
  if (result.kind === "spreadsheet") return <SheetView book={result} locale={locale} />;
  if (result.kind === "slides")
    return (
      <div className="bs-slide-list" data-testid="preview-slide-view">
        {result.slides.map(([title, ...lines], index) => (
          <article key={index}>
            <small>
              {translate(locale, "previewSlides")} · {index + 1} / {result.slides.length}
            </small>
            <h2>{title ?? translate(locale, "previewUnsupportedFormat")}</h2>
            {lines.map((line, i) => (
              <p key={i}>{line}</p>
            ))}
          </article>
        ))}
      </div>
    );
  return (
    <article
      data-testid="preview-docx-view"
      className="bs-view-paper bs-office-word"
      dangerouslySetInnerHTML={{ __html: result.html }}
    />
  );
}
