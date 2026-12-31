import { createContext, Fragment, memo, useContext, useState, type ReactNode } from "react";
import { Check, Copy } from "lucide-react";
import { cn } from "../../lib/cn";

// Decorate plain text inside Markdown without rewriting links, code, math or the source.
type TextDecorator = (text: string) => ReactNode;
export const MarkdownTextDecorator = createContext<TextDecorator | undefined>(undefined);

export interface MarkdownTextProps {
  content: string;
  className?: string;
  compact?: boolean;
  copyLabel?: string;
  copiedLabel?: string;
  /** Optional lazy inline-math renderer (`$...$` / `\(...\)`) injected by `RichMarkdown`. */
  renderInlineMath?: (tex: string, key: string) => ReactNode;
  /**
   * Streaming mode: text is emitted as offset-keyed word spans that fade in when they mount, so
   * words already on screen keep their DOM nodes while new ones animate in.
   */
  animate?: boolean;
  /** Marks this root as the live end of a streaming reply (CSS places the caret after it). */
  streamTail?: boolean;
}

type CellAlign = "left" | "center" | "right";

type Block =
  | { type: "heading"; level: 1 | 2 | 3 | 4; text: string }
  | { type: "code"; lang: string; code: string }
  | { type: "blockquote"; lines: string[] }
  | { type: "ul"; items: Array<{ checked?: boolean; text: string }> }
  | { type: "ol"; start: number; items: string[] }
  | { type: "table"; headers: string[]; aligns: CellAlign[]; rows: string[][] }
  | { type: "hr" }
  | { type: "paragraph"; lines: string[] };

const SAFE_LINK_RE = /^(https?:\/\/|mailto:)/i;

function isTableSeparator(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return false;
  const cells = splitTableRow(trimmed);
  return cells.length > 0 && cells.every((c) => /^:?-{3,}:?$/.test(c.trim()));
}

function splitTableRow(line: string): string[] {
  let trimmed = line.trim();
  if (trimmed.startsWith("|")) trimmed = trimmed.slice(1);
  if (trimmed.endsWith("|") && !trimmed.endsWith("\\|")) trimmed = trimmed.slice(0, -1);

  const cells: string[] = [];
  let current = "";
  let inCode = false;
  for (let i = 0; i < trimmed.length; i += 1) {
    const ch = trimmed[i];
    if (ch === "\\" && trimmed[i + 1] === "|") {
      current += "|";
      i += 1;
      continue;
    }
    if (ch === "`") {
      inCode = !inCode;
      current += ch;
      continue;
    }
    if (ch === "|" && !inCode) {
      cells.push(current.trim());
      current = "";
      continue;
    }
    current += ch;
  }
  cells.push(current.trim());
  return cells;
}

function parseTableAligns(line: string): CellAlign[] {
  return splitTableRow(line).map((cell) => {
    const t = cell.trim();
    const left = t.startsWith(":");
    const right = t.endsWith(":");
    if (left && right) return "center";
    if (right) return "right";
    return "left";
  });
}

function parseBlocks(source: string): Block[] {
  const normalized = source.replace(/\r\n?/g, "\n");
  const lines = normalized.split("\n");
  const blocks: Block[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      i += 1;
      continue;
    }

    // Fenced code block ```lang or ~~~lang
    const fenceMatch = trimmed.match(/^(```|~~~)([^\n]*)$/);
    if (fenceMatch) {
      const fence = fenceMatch[1];
      const lang = (fenceMatch[2] ?? "").trim();
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !lines[i].trim().startsWith(fence)) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1; // skip closing fence
      blocks.push({ type: "code", lang, code: codeLines.join("\n") });
      continue;
    }

    // Horizontal rule
    if (/^([-*_])\1{2,}\s*$/.test(trimmed)) {
      blocks.push({ type: "hr" });
      i += 1;
      continue;
    }

    // ATX Heading (# .. ####)
    const headingMatch = trimmed.match(/^(#{1,4})\s+(.+)$/);
    if (headingMatch) {
      blocks.push({
        type: "heading",
        level: headingMatch[1].length as 1 | 2 | 3 | 4,
        text: headingMatch[2].replace(/\s+#+\s*$/, ""),
      });
      i += 1;
      continue;
    }

    // GFM Table (header + separator row)
    if (
      trimmed.includes("|") &&
      i + 1 < lines.length &&
      isTableSeparator(lines[i + 1])
    ) {
      const headers = splitTableRow(trimmed);
      const aligns = parseTableAligns(lines[i + 1]);
      const rows: string[][] = [];
      i += 2;
      while (i < lines.length && lines[i].trim().includes("|")) {
        rows.push(splitTableRow(lines[i]));
        i += 1;
      }
      blocks.push({ type: "table", headers, aligns, rows });
      continue;
    }

    // Blockquote
    if (trimmed.startsWith(">")) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].trim().startsWith(">")) {
        quoteLines.push(lines[i].trim().replace(/^>\s?/, ""));
        i += 1;
      }
      blocks.push({ type: "blockquote", lines: quoteLines });
      continue;
    }

    // Unordered list (with optional GFM task checkbox)
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: Array<{ checked?: boolean; text: string }> = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        const body = lines[i].replace(/^\s*[-*+]\s+/, "");
        const taskMatch = body.match(/^\[( |x|X)\]\s+(.*)$/);
        if (taskMatch) {
          items.push({
            checked: taskMatch[1].toLowerCase() === "x",
            text: taskMatch[2],
          });
        } else {
          items.push({ text: body });
        }
        i += 1;
      }
      blocks.push({ type: "ul", items });
      continue;
    }

    // Ordered list
    const olFirst = line.match(/^\s*(\d+)\.\s+(.*)$/);
    if (olFirst) {
      const start = Number(olFirst[1]) || 1;
      const items: string[] = [];
      while (i < lines.length) {
        const m = lines[i].match(/^\s*\d+\.\s+(.*)$/);
        if (!m) break;
        items.push(m[1]);
        i += 1;
      }
      blocks.push({ type: "ol", start, items });
      continue;
    }

    // Paragraph (coalesce contiguous plain lines; always consume >= 1 line for guaranteed O(N) termination)
    const paraLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i];
      const curTrimmed = cur.trim();
      if (paraLines.length > 0) {
        if (
          curTrimmed === "" ||
          curTrimmed.startsWith("```") ||
          curTrimmed.startsWith("~~~") ||
          /^(#{1,4})\s+/.test(curTrimmed) ||
          /^([-*_])\1{2,}\s*$/.test(curTrimmed) ||
          curTrimmed.startsWith(">") ||
          /^\s*[-*+]\s+/.test(cur) ||
          /^\s*\d+\.\s+/.test(cur) ||
          (curTrimmed.includes("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1]))
        ) {
          break;
        }
      }
      paraLines.push(cur);
      i += 1;
    }
    if (paraLines.length > 0) {
      blocks.push({ type: "paragraph", lines: paraLines });
    }
  }

  return blocks;
}

function isCurrencySnippet(tex: string): boolean {
  // Reject currency ranges/text like `$100/月 and $200` or `$10 and $20`
  return /^\d[\d,.]*(?:\/[^\s]+)?\s/.test(tex) || /^\d[\d,.]*$/.test(tex);
}

const CJK_SCRIPTS = "\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}\\p{Script=Hangul}";
/** Whitespace runs, single CJK characters, or runs of other non-space characters (words). */
const STREAM_TOKEN_RE = new RegExp(`\\s+|[${CJK_SCRIPTS}]|[^\\s${CJK_SCRIPTS}]+`, "gu");

/**
 * Appends plain text. In streaming mode each word (or CJK character) becomes a span keyed by its
 * offset within the line, so React keeps the nodes already on screen and only newly revealed
 * words mount (and play the fade-in). A word that is still growing keeps its key and node.
 */
function pushText(
  nodes: ReactNode[],
  text: string,
  offset: number,
  keyPrefix: string,
  animate: boolean,
  decorate?: TextDecorator,
): void {
  if (!text) return;
  if (!animate) {
    nodes.push(decorate ? <Fragment key={keyPrefix + "-t" + offset}>{decorate(text)}</Fragment> : text);
    return;
  }
  for (const match of text.matchAll(STREAM_TOKEN_RE)) {
    const piece = match[0];
    if (piece.trim() === "") {
      nodes.push(piece);
    } else {
      nodes.push(
        <span key={`${keyPrefix}-w${offset + (match.index ?? 0)}`} className="bs-stream-word">
          {piece}
        </span>,
      );
    }
  }
}

/**
 * Parses inline markdown tokens safely into React nodes (never raw HTML).
 * Supports: `code`, optional inline math (`$...$` / `\(...\)`), links, bold, strike, italic.
 */
function renderInline(
  text: string,
  keyPrefix: string,
  renderInlineMath?: (tex: string, key: string) => ReactNode,
  animate = false,
  decorate?: TextDecorator,
): ReactNode[] {
  const nodes: ReactNode[] = [];
  // Order matters: inline code first, then inline math, links, bold, strike, italic (*text* or _text_)
  const tokenRe = renderInlineMath
    ? /(`[^`\n]+`)|(\\\((.+?)\\\))|((?<!\\)\$(?!\s|\$)([^$\n]+?)(?<!\s|\\)\$(?!\$))|(\[([^\]\n]+)\]\(([^)\s]+)\))|(\*\*([\s\S]+?)\*\*)|(__([\s\S]+?)__)|(~~([\s\S]+?)~~)|(\*([^*\n]+?)\*)|(_([^_\n]+?)_)/g
    : /(`[^`\n]+`)|(\[([^\]\n]+)\]\(([^)\s]+)\))|(\*\*([\s\S]+?)\*\*)|(__([\s\S]+?)__)|(~~([\s\S]+?)~~)|(\*([^*\n]+?)\*)|(_([^_\n]+?)_)/g;

  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let idx = 0;

  while ((match = tokenRe.exec(text)) !== null) {
    if (match.index > lastIndex) {
      pushText(nodes, text.slice(lastIndex, match.index), lastIndex, keyPrefix, animate, decorate);
    }

    const key = `${keyPrefix}-${idx++}`;

    if (match[1]) {
      // Inline code
      const codeText = match[1].slice(1, -1);
      nodes.push(
        <code
          key={key}
          className={cn(
            "px-1.5 py-0.5 rounded-[var(--radius-xs)] font-mono text-[0.9em] text-[var(--text-primary)]",
            animate && "bs-stream-fade",
          )}
          style={{ background: "var(--inline-code-bg)" }}
        >
          {codeText}
        </code>,
      );
    } else if (renderInlineMath && (match[2] || match[4])) {
      const tex = (match[3] ?? match[5] ?? "").trim();
      if (tex && !isCurrencySnippet(tex)) {
        nodes.push(renderInlineMath(tex, key));
      } else {
        pushText(nodes, match[0], match.index, keyPrefix, animate);
      }
    } else {
      const offset = renderInlineMath ? 4 : 0;
      const linkMatch = match[2 + offset];
      const linkLabel = match[3 + offset];
      const linkHref = match[4 + offset];
      const boldStar = match[5 + offset];
      const boldStarInner = match[6 + offset];
      const boldUnder = match[7 + offset];
      const boldUnderInner = match[8 + offset];
      const strikeMatch = match[9 + offset];
      const strikeInner = match[10 + offset];
      const italicStar = match[11 + offset];
      const italicStarInner = match[12 + offset];
      const italicUnder = match[13 + offset];
      const italicUnderInner = match[14 + offset];

      if (linkMatch) {
        if (SAFE_LINK_RE.test(linkHref)) {
          nodes.push(
            <a
              key={key}
              href={linkHref}
              target="_blank"
              rel="noopener noreferrer"
              className="text-[var(--accent-text)] underline underline-offset-2 decoration-[var(--border-strong)] hover:decoration-current transition-colors"
            >
              {renderInline(linkLabel, `${key}-a`, renderInlineMath, animate)}
            </a>,
          );
        } else {
          pushText(nodes, linkLabel, match.index + 1, keyPrefix, animate);
        }
      } else if (boldStar || boldUnder) {
        const inner = boldStarInner ?? boldUnderInner ?? "";
        nodes.push(
          <strong key={key} className="font-semibold text-[var(--text-primary)]">
            {renderInline(inner, `${key}-b`, renderInlineMath, animate, decorate)}
          </strong>,
        );
      } else if (strikeMatch) {
        nodes.push(
          <del key={key} className="line-through text-[var(--text-tertiary)]">
            {renderInline(strikeInner, `${key}-s`, renderInlineMath, animate, decorate)}
          </del>,
        );
      } else if (italicStar || italicUnder) {
        const inner = italicStarInner ?? italicUnderInner ?? "";
        nodes.push(
          <em key={key} className="italic">
            {renderInline(inner, `${key}-i`, renderInlineMath, animate, decorate)}
          </em>,
        );
      }
    }

    lastIndex = tokenRe.lastIndex;
  }

  if (lastIndex < text.length) {
    pushText(nodes, text.slice(lastIndex), lastIndex, keyPrefix, animate, decorate);
  }

  return nodes;
}

function CodeBlock({
  lang,
  code,
  copyLabel,
  copiedLabel,
  className,
}: {
  lang: string;
  code: string;
  copyLabel: string;
  copiedLabel: string;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    void navigator.clipboard?.writeText(code).catch(() => {});
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  return (
    <div
      className={cn(
        "rounded-[var(--radius-md)] border border-[var(--border-subtle)] overflow-hidden",
        className,
      )}
      style={{ background: "var(--code-block-bg)" }}
    >
      <div className="px-3 py-1.5 border-b border-[var(--border-hairline)] flex items-center justify-between gap-2 bg-[var(--bg-surface-subtle)]">
        <span className="text-micro font-mono text-[var(--text-tertiary)]">
          {lang || "code"}
        </span>
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1 text-micro text-[var(--text-secondary)] hover:text-[var(--text-primary)] cursor-pointer transition-colors"
        >
          {copied ? <Check className="w-3 h-3" strokeWidth={2} /> : <Copy className="w-3 h-3" strokeWidth={1.75} />}
          {copied ? copiedLabel : copyLabel}
        </button>
      </div>
      <pre className="p-3 overflow-x-auto text-code text-[var(--text-primary)]">
        <code>{code}</code>
      </pre>
    </div>
  );
}

interface MarkdownBlockViewProps {
  block: Block;
  blockKey: string;
  /** Structural signature of `block`; equal signatures skip re-rendering the block. */
  signature: string;
  copyLabel: string;
  copiedLabel: string;
  renderInlineMath?: (tex: string, key: string) => ReactNode;
  animate: boolean;
}

/**
 * One rendered block. Memoized by content signature so a streaming reply only re-renders the
 * block that is still growing; finished blocks keep their DOM untouched every frame.
 */
const MarkdownBlockView = memo(
  function MarkdownBlockView({
    block,
    blockKey: key,
    copyLabel,
    copiedLabel,
    renderInlineMath,
    animate,
  }: MarkdownBlockViewProps) {
    const decorate = useContext(MarkdownTextDecorator);
    const inline = (text: string, prefix: string) =>
      renderInline(text, prefix, renderInlineMath, animate, decorate);
    if (block.type === "heading") {
      const headingClass =
        block.level === 1
          ? "text-h1 pt-1"
          : block.level === 2
            ? "text-h2 pt-1"
            : block.level === 3
              ? "text-h3 pt-0.5"
              : "text-body-sm font-semibold pt-0.5";
      return (
        <div role="heading" aria-level={block.level} className={headingClass}>
          {inline(block.text, key)}
        </div>
      );
    }

    if (block.type === "code") {
      return (
        <CodeBlock
          lang={block.lang}
          code={block.code}
          copyLabel={copyLabel}
          copiedLabel={copiedLabel}
          className={animate ? "bs-stream-fade" : undefined}
        />
      );
    }

    if (block.type === "hr") {
      return (
        <hr
          className={cn(
            "border-0 border-t border-[var(--border-hairline)] my-2",
            animate && "bs-stream-fade",
          )}
        />
      );
    }

    if (block.type === "blockquote") {
      return (
        <blockquote className="pl-3.5 border-l-2 border-[var(--border-strong)] text-[var(--text-secondary)] space-y-1">
          {block.lines.map((line, li) => (
            <p key={`${key}-q-${li}`}>
              {inline(line, `${key}-q-${li}`)}
            </p>
          ))}
        </blockquote>
      );
    }

    if (block.type === "ul") {
      return (
        <ul className="space-y-1 pl-5 list-disc marker:text-[var(--text-tertiary)]">
          {block.items.map((item, ii) => (
            <li
              key={`${key}-li-${ii}`}
              className={item.checked !== undefined ? "list-none -ml-5 flex items-start gap-2" : undefined}
            >
              {item.checked !== undefined && (
                <span
                  aria-hidden="true"
                  className={cn(
                    "mt-1 w-3.5 h-3.5 rounded-[4px] border inline-flex items-center justify-center shrink-0",
                    item.checked
                      ? "bg-[var(--accent)] border-transparent text-[var(--accent-fg)]"
                      : "border-[var(--border-strong)] bg-[var(--bg-input)]",
                    animate && "bs-stream-fade",
                  )}
                >
                  {item.checked && <Check className="w-2.5 h-2.5" strokeWidth={2.5} />}
                </span>
              )}
              <span>{inline(item.text, `${key}-ul-${ii}`)}</span>
            </li>
          ))}
        </ul>
      );
    }

    if (block.type === "ol") {
      return (
        <ol
          start={block.start}
          className="space-y-1 pl-5 list-decimal marker:text-[var(--text-tertiary)] marker:tabular-nums"
        >
          {block.items.map((item, ii) => (
            <li key={`${key}-oli-${ii}`}>
              {inline(item, `${key}-ol-${ii}`)}
            </li>
          ))}
        </ol>
      );
    }

    if (block.type === "table") {
      return (
        <div
          className={cn(
            "overflow-x-auto rounded-[var(--radius-md)] border border-[var(--border-subtle)]",
            animate && "bs-stream-fade",
          )}
        >
          <table className="w-full border-collapse text-body-sm tabular-nums">
            <thead>
              <tr className="bg-[var(--bg-surface-subtle)] border-b border-[var(--border-subtle)]">
                {block.headers.map((header, hi) => (
                  <th
                    key={`${key}-th-${hi}`}
                    className="px-3 py-2 font-medium text-[var(--text-secondary)]"
                    style={{ textAlign: block.aligns[hi] ?? "left" }}
                  >
                    {inline(header, `${key}-th-${hi}`)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border-hairline)]">
              {block.rows.map((row, ri) => (
                <tr key={`${key}-tr-${ri}`} className="hover:bg-[var(--bg-surface-subtle)]">
                  {block.headers.map((_, ci) => (
                    <td
                      key={`${key}-td-${ri}-${ci}`}
                      className="px-3 py-2 text-[var(--text-primary)]"
                      style={{ textAlign: block.aligns[ci] ?? "left" }}
                    >
                      {inline(row[ci] ?? "", `${key}-td-${ri}-${ci}`)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    }

    return (
      <p className="leading-[1.65]">
        {block.lines.map((line, li) => (
          <Fragment key={`${key}-p-${li}`}>
            {li > 0 && <br />}
            {inline(line, `${key}-p-${li}`)}
          </Fragment>
        ))}
      </p>
    );
  },
  (prev, next) =>
    prev.signature === next.signature &&
    prev.blockKey === next.blockKey &&
    prev.animate === next.animate &&
    prev.copyLabel === next.copyLabel &&
    prev.copiedLabel === next.copiedLabel &&
    prev.renderInlineMath === next.renderInlineMath,
);

/**
 * Lightweight, zero-dependency, XSS-safe Markdown renderer tailored to
 * BotSeat's Calm Spatial Liquid Glass editorial typography and semantic tokens.
 */
export const MarkdownText = memo(function MarkdownText({
  content,
  className,
  compact = false,
  copyLabel = "Copy",
  copiedLabel = "Copied",
  renderInlineMath,
  animate = false,
  streamTail = false,
}: MarkdownTextProps) {
  const blocks = parseBlocks(content);

  if (blocks.length === 0) {
    return null;
  }

  return (
    <div
      className={cn(
        "bs-markdown text-body text-[var(--text-primary)] break-words",
        compact ? "space-y-1.5" : "space-y-2.5",
        className,
      )}
      data-stream-tail={streamTail ? "" : undefined}
    >
      {blocks.map((block, index) => (
        <MarkdownBlockView
          key={`md-${index}`}
          blockKey={`md-${index}`}
          block={block}
          signature={JSON.stringify(block)}
          copyLabel={copyLabel}
          copiedLabel={copiedLabel}
          renderInlineMath={renderInlineMath}
          animate={animate}
        />
      ))}
    </div>
  );
});
