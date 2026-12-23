/**
 * Completes the unfinished tail of streaming Markdown so a partially received reply renders as
 * the formatting it is about to become instead of flashing raw syntax that later snaps into
 * place (`**bo` -> bold "bo", a typed table header -> a table, a lone `-` -> nothing yet).
 *
 * Only the trailing partial line (plus the table or fence it belongs to) is adjusted; completed
 * lines are never rewritten. Persisted messages must render their source verbatim and never go
 * through this function.
 */

const OPENING_FENCE_RE = /^( {0,3})(`{3,}|~{3,})(.*)$/;
const CLOSING_FENCE_RE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;
const PARTIAL_FENCE_LINE_RE = /^ {0,3}(`+|~+)[ \t]*$/;
/** A trailing line holding only a block marker (or the start of a fence/rule/table row). */
const MARKER_ONLY_RE =
  /^[ \t]*(?:#{1,6}|[-*+](?:[ \t]+\[[ xX]?\]?)?|\d{1,9}[.)]|>|([-*_])\1|`{1,2}|~{1,2}|\|)[ \t]*$/;
const SEPARATOR_LIKE_RE = /^[ \t]*\|[ \t:|-]*$/;
const SEPARATOR_CELL_RE = /^:?-{3,}:?$/;
const SAFE_LINK_PREFIX_RE = /^(https?:\/\/[^/\s]+|mailto:\S+)/i;

interface OpenBlock {
  fence: { line: number; char: string; len: number } | null;
  math: boolean;
}

/** Mirrors the fence / block-math scanning of `splitRichSegments` to find what is still open. */
function scanOpenBlocks(lines: string[]): OpenBlock {
  let fence: OpenBlock["fence"] = null;
  let mathClose: string | null = null;
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (fence) {
      const close = line.match(CLOSING_FENCE_RE);
      if (close && close[1]![0] === fence.char && close[1]!.length >= fence.len) fence = null;
      continue;
    }
    const trimmed = line.trim();
    if (mathClose) {
      if (trimmed.startsWith(mathClose)) mathClose = null;
      continue;
    }
    if (trimmed.startsWith("$$") || trimmed.startsWith("\\[")) {
      const open = trimmed.startsWith("\\[") ? "\\[" : "$$";
      const close = open === "\\[" ? "\\]" : "$$";
      const singleLine = trimmed.length > open.length + close.length && trimmed.endsWith(close);
      if (!singleLine) mathClose = close;
      continue;
    }
    const m = line.match(OPENING_FENCE_RE);
    if (m && !(m[2]![0] === "`" && (m[3] ?? "").includes("`"))) {
      fence = { line: i, char: m[2]![0]!, len: m[2]!.length };
    }
  }
  return { fence, math: mathClose !== null };
}

/** Splits a table row into cells (leading/trailing pipes dropped, escaped pipes and code kept). */
function tableCells(line: string): string[] {
  let body = line.trim();
  if (body.startsWith("|")) body = body.slice(1);
  if (body.endsWith("|") && !body.endsWith("\\|")) body = body.slice(0, -1);
  const cells: string[] = [];
  let current = "";
  let inCode = false;
  for (let i = 0; i < body.length; i += 1) {
    const ch = body[i]!;
    if (ch === "\\" && body[i + 1] === "|") {
      current += "\\|";
      i += 1;
      continue;
    }
    if (ch === "`") inCode = !inCode;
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

function isTableLine(line: string | undefined): boolean {
  return line !== undefined && line.trim() !== "" && line.includes("|");
}

function isHeaderCandidate(line: string, previous: string | undefined): boolean {
  const trimmed = line.trim();
  return trimmed.startsWith("|") && !SEPARATOR_LIKE_RE.test(line) && !isTableLine(previous);
}

/** A separator row matching the header's column count, keeping alignment cells already typed. */
function separatorFor(header: string, partial = ""): string {
  const count = Math.max(1, tableCells(header).length);
  const typed = partial.trim() ? tableCells(partial) : [];
  const cells: string[] = [];
  for (let i = 0; i < count; i += 1) {
    const cell = (typed[i] ?? "").trim();
    cells.push(SEPARATOR_CELL_RE.test(cell) ? cell : "---");
  }
  return `| ${cells.join(" | ")} |`;
}

/** Renders a table as soon as its header row starts instead of showing raw pipes. */
function healTable(lines: string[]): void {
  const last = lines.length - 1;
  const endsWithNewline = lines[last] === "";
  const k = endsWithNewline ? last - 1 : last;
  if (k < 0) return;
  const current = lines[k]!;
  const previous = lines[k - 1];

  if (!endsWithNewline && SEPARATOR_LIKE_RE.test(current) && previous !== undefined) {
    if (isHeaderCandidate(previous, lines[k - 2])) lines[k] = separatorFor(previous, current);
    return;
  }
  if (isHeaderCandidate(current, previous)) {
    lines.splice(k + 1, 0, separatorFor(current));
  }
}

/** Number of unescaped backticks before `index` is even (i.e. `index` is outside code). */
function outsideCode(line: string, index: number): boolean {
  let ticks = 0;
  for (let i = 0; i < index; i += 1) {
    if (line[i] === "\\") {
      i += 1;
      continue;
    }
    if (line[i] === "`") ticks += 1;
  }
  return ticks % 2 === 0;
}

/** `[label](partial` -> label (a link once the destination is usable); `[label` -> label. */
function healLinkTail(line: string): string {
  const open = line.match(/\[([^[\]\n]*)\]\(([^)\s]*)$/);
  if (open && open.index !== undefined && outsideCode(line, open.index)) {
    const [, label = "", href = ""] = open;
    const head = line.slice(0, open.index);
    if (!label) return head;
    return SAFE_LINK_PREFIX_RE.test(href) ? `${head}[${label}](${href})` : `${head}${label}`;
  }
  // Only a still-open `[` may be the start of a link; a closed `[1]` is ordinary text.
  const bracket = line.match(/\[([^[\]\n]*)$/);
  if (bracket && bracket.index !== undefined && outsideCode(line, bracket.index)) {
    return line.slice(0, bracket.index) + (bracket[1] ?? "");
  }
  return line;
}

type OpenMarker = { marker: string; at: number };

/** Closes (or, when nothing follows yet, drops) unterminated `**`, `~~`, `*` and `` ` `` spans. */
function healEmphasis(line: string): string {
  const open: OpenMarker[] = [];
  let code: OpenMarker | null = null;
  const toggle = (marker: string, at: number) => {
    for (let j = open.length - 1; j >= 0; j -= 1) {
      if (open[j]!.marker === marker) {
        open.splice(j, 1);
        return;
      }
    }
    open.push({ marker, at });
  };
  for (let i = 0; i < line.length; ) {
    const ch = line[i]!;
    if (ch === "\\") {
      i += 2;
      continue;
    }
    if (ch === "`") {
      code = code ? null : { marker: "`", at: i };
      i += 1;
      continue;
    }
    if (code) {
      i += 1;
      continue;
    }
    if (line.startsWith("**", i) || line.startsWith("~~", i)) {
      toggle(line.slice(i, i + 2), i);
      i += 2;
      continue;
    }
    if (ch === "*") {
      const prev = line[i - 1];
      const next = line[i + 1];
      const hasOpen = open.some((o) => o.marker === "*");
      if (hasOpen && prev !== undefined && !/\s/.test(prev)) {
        toggle("*", i);
      } else if (!hasOpen && next !== undefined && !/\s/.test(next) && !/[A-Za-z0-9]/.test(prev ?? "")) {
        // `5*3` / `a*b` are arithmetic or identifiers far more often than intraword emphasis.
        open.push({ marker: "*", at: i });
      }
      i += 1;
      continue;
    }
    i += 1;
  }

  const pending = code ? [...open, code] : open;
  let out = line;
  let closers = "";
  for (let j = pending.length - 1; j >= 0; j -= 1) {
    const { marker, at } = pending[j]!;
    if (!closers && out.slice(at + marker.length).trim() === "") {
      out = out.slice(0, at) + out.slice(at + marker.length);
    } else {
      closers += marker;
    }
  }
  return out + closers;
}

function healInline(line: string): string {
  if (!line.trim()) return line;
  // In a table row only the last (still growing) cell is unfinished.
  if (line.trim().startsWith("|")) {
    let split = -1;
    for (let i = line.length - 1; i >= 0; i -= 1) {
      if (line[i] === "|" && line[i - 1] !== "\\" && outsideCode(line, i)) {
        split = i;
        break;
      }
    }
    if (split !== -1) return line.slice(0, split + 1) + healEmphasis(healLinkTail(line.slice(split + 1)));
  }
  return healEmphasis(healLinkTail(line));
}

export function healStreamingMarkdown(source: string): string {
  if (!source) return source;
  const lines = source.replace(/\r\n?/g, "\n").split("\n");
  const last = lines.length - 1;
  const open = scanOpenBlocks(lines);

  if (open.fence) {
    const tail = lines[last]!;
    if (open.fence.line === last) {
      // Opening fence whose info string is still arriving: show the block once the line ends.
      lines.pop();
    } else if (PARTIAL_FENCE_LINE_RE.test(tail) && tail.trim()[0] === open.fence.char) {
      // A closing fence being typed must not appear as code.
      lines.pop();
    }
    return lines.join("\n");
  }
  if (open.math) return lines.join("\n");

  if (MARKER_ONLY_RE.test(lines[last]!)) lines[last] = "";
  const tail = lines[last]!;
  if (tail && !SEPARATOR_LIKE_RE.test(tail)) lines[last] = healInline(tail);
  healTable(lines);
  return lines.join("\n");
}
