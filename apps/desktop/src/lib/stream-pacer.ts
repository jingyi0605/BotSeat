/**
 * Frame-paced reveal of streamed assistant text.
 *
 * Reply previews arrive in bursts: the worker coalesces model deltas (>= 120 ms) and the client
 * long-polls, so rendering every snapshot verbatim makes text jump forward in chunks and then
 * freeze. The pacer decouples arrival cadence from render cadence: it measures the arrival
 * interval and reveals the backlog at a near-constant velocity sized so the next burst lands just
 * as the previous one finishes. The reveal therefore flows continuously with a bounded lag
 * (about one arrival interval), eases in at the start, and flushes quickly once the stream ends.
 *
 * Reveal positions are snapped to grapheme boundaries (no half emoji) and skip Markdown syntax
 * that renders invisibly (list markers, link destinations, fence lines, rich block bodies) so the
 * visible text keeps moving at a steady pace instead of stalling on hidden characters.
 */

export interface StreamPacerOptions {
  /** Assumed interval between snapshots before one has been measured. */
  initialIntervalMs?: number;
  /** The backlog drains over `interval * drainFactor`; values > 1 keep a small jitter buffer. */
  drainFactor?: number;
  /** Upper bound on how far the reveal may trail the received text. */
  maxLagMs?: number;
  /** Speed floor so short tails never crawl. */
  minCharsPerSecond?: number;
  /**
   * Once the producer is finished the remainder keeps flowing at a constant, slightly faster
   * pace (1.5x the current velocity) and completes within at most this window.
   */
  finishDrainMs?: number;
  /** Time constant for velocity changes between bursts (avoids visible speed steps). */
  velocityTauMs?: number;
}

const DEFAULTS: Required<StreamPacerOptions> = {
  initialIntervalMs: 180,
  drainFactor: 1.25,
  maxLagMs: 700,
  minCharsPerSecond: 24,
  finishDrainMs: 500,
  velocityTauMs: 90,
};

const MIN_INTERVAL_MS = 40;
const MAX_INTERVAL_MS = 1_000;
const INTERVAL_EMA_ALPHA = 0.3;
const MAX_FRAME_MS = 250;
const FINISH_BOOST = 1.5;
const IDLE_FRAME_MS = 16;

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function commonPrefixLength(a: string, b: string, maxLen: number): number {
  let common = 0;
  const limit = Math.min(maxLen, a.length, b.length);
  while (common < limit && a.charCodeAt(common) === b.charCodeAt(common)) {
    common += 1;
  }
  return common;
}

export class StreamPacer {
  private target: string;
  private shown: number;
  private position: number;
  private velocity = 0;
  private commanded = 0;
  private intervalMs: number;
  private lastArrivalAt: number | null;
  private lastTickAt: number | null = null;
  private live = true;
  private readonly opts: Required<StreamPacerOptions>;

  constructor(
    initialText: string,
    now: number,
    options: StreamPacerOptions & { revealed?: boolean } = {},
  ) {
    const { revealed = false, ...rest } = options;
    this.opts = { ...DEFAULTS, ...rest };
    this.intervalMs = this.opts.initialIntervalMs;
    this.target = initialText;
    this.shown = revealed ? initialText.length : 0;
    this.position = this.shown;
    this.lastArrivalAt = now;
    this.recompute();
  }

  /** Currently visible prefix of the received text. */
  get text(): string {
    return this.target.slice(0, this.shown);
  }

  get shownLength(): number {
    return this.shown;
  }

  /** True once every received character is visible. */
  get caughtUp(): boolean {
    return this.shown >= this.target.length;
  }

  /** Marks whether the producer may still append; a finished stream flushes its tail quickly. */
  setLive(live: boolean): void {
    if (this.live === live) return;
    this.live = live;
    this.recompute();
  }

  /** Replaces the received text (snapshots carry the full text, not a delta). */
  update(text: string, now: number): void {
    if (text === this.target) return;
    // A rewritten source (truncation, re-render, or leading-whitespace trim on final persistence)
    // rewinds only to the longest common visible prefix instead of restarting from 0.
    if (!text.startsWith(this.target.slice(0, this.shown))) {
      let common = commonPrefixLength(text, this.target, this.shown);
      if (common === 0) {
        const trimmedTarget = this.target.trimStart();
        const leadTrimmed = this.target.length - trimmedTarget.length;
        if (leadTrimmed > 0 && this.shown > leadTrimmed) {
          common = commonPrefixLength(text, trimmedTarget, this.shown - leadTrimmed);
        }
      }
      this.shown = graphemeBoundaryAtOrBefore(text, common);
      this.position = this.shown;
    }
    const grew = text.length > this.target.length;
    this.target = text;
    if (grew) {
      if (this.lastArrivalAt !== null) {
        const interval = clamp(now - this.lastArrivalAt, MIN_INTERVAL_MS, MAX_INTERVAL_MS);
        this.intervalMs += (interval - this.intervalMs) * INTERVAL_EMA_ALPHA;
      }
      this.lastArrivalAt = now;
    }
    this.recompute();
  }

  /** Advances the reveal to `now`; returns true when the visible prefix changed. */
  tick(now: number): boolean {
    const backlog = this.target.length - this.position;
    if (backlog <= 0) {
      // Idle: the next burst starts from a fresh frame instead of a long catch-up step.
      this.lastTickAt = null;
      this.velocity = 0;
      return false;
    }
    const dt =
      this.lastTickAt === null ? IDLE_FRAME_MS : clamp(now - this.lastTickAt, 0, MAX_FRAME_MS);
    this.lastTickAt = now;

    const alpha = 1 - Math.exp(-dt / this.opts.velocityTauMs);
    this.velocity += (this.commanded - this.velocity) * alpha;
    const speed = Math.max(
      this.velocity,
      backlog / this.opts.maxLagMs,
      this.opts.minCharsPerSecond / 1_000,
    );

    this.position = Math.min(this.target.length, this.position + speed * dt);
    const next = revealBoundary(this.target, Math.floor(this.position));
    if (next <= this.shown) return false;
    this.shown = next;
    this.position = Math.max(this.position, next);
    return true;
  }

  private recompute(): void {
    const backlog = this.target.length - this.position;
    if (backlog <= 0) {
      this.commanded = 0;
    } else if (this.live) {
      const window = clamp(this.intervalMs * this.opts.drainFactor, 60, this.opts.maxLagMs);
      this.commanded = backlog / window;
    } else {
      // Finish at a constant pace: no end-of-reply rush, no exponential crawl either.
      this.commanded = Math.max(
        this.velocity * FINISH_BOOST,
        backlog / this.opts.finishDrainMs,
      );
    }
  }
}

// ---------------------------------------------------------------------------
// Grapheme boundaries
// ---------------------------------------------------------------------------

type GraphemeSegmenter = {
  segment(input: string): Iterable<{ segment: string; index: number }>;
};

const graphemeSegmenter: GraphemeSegmenter | null = (() => {
  const Ctor = (Intl as unknown as { Segmenter?: new (locale?: string, opts?: object) => GraphemeSegmenter })
    .Segmenter;
  if (typeof Ctor !== "function") return null;
  try {
    return new Ctor(undefined, { granularity: "grapheme" });
  } catch {
    return null;
  }
})();

const SEGMENT_WINDOW = 32;

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

/** Code points that extend the previous grapheme (fallback when `Intl.Segmenter` is missing). */
function extendsPrevious(text: string, index: number): boolean {
  const code = text.codePointAt(index);
  if (code === undefined) return false;
  if (isLowSurrogate(text.charCodeAt(index))) return true;
  if (text.charCodeAt(index - 1) === 0x200d) return true; // after ZWJ
  return (
    (code >= 0x0300 && code <= 0x036f) ||
    code === 0x200d ||
    code === 0x20e3 ||
    (code >= 0xfe00 && code <= 0xfe0f) ||
    (code >= 0x1f3fb && code <= 0x1f3ff) ||
    (code >= 0xe0020 && code <= 0xe007f)
  );
}

/** Smallest grapheme boundary >= `index`. */
export function graphemeBoundaryAtOrAfter(text: string, index: number): number {
  if (index <= 0) return 0;
  if (index >= text.length) return text.length;
  if (graphemeSegmenter) {
    const start = Math.max(0, index - SEGMENT_WINDOW);
    const end = Math.min(text.length, index + SEGMENT_WINDOW);
    for (const seg of graphemeSegmenter.segment(text.slice(start, end))) {
      const segStart = start + seg.index;
      if (segStart >= index) return segStart;
      const segEnd = segStart + seg.segment.length;
      if (segEnd >= index) return segEnd;
    }
    return end;
  }
  let i = index;
  while (i < text.length && extendsPrevious(text, i)) i += 1;
  return i;
}

/** Largest grapheme boundary <= `index`. */
export function graphemeBoundaryAtOrBefore(text: string, index: number): number {
  if (index <= 0) return 0;
  if (index >= text.length) return text.length;
  if (graphemeSegmenter) {
    const start = Math.max(0, index - SEGMENT_WINDOW);
    const end = Math.min(text.length, index + SEGMENT_WINDOW);
    let best = start;
    for (const seg of graphemeSegmenter.segment(text.slice(start, end))) {
      const segStart = start + seg.index;
      if (segStart > index) break;
      best = segStart;
    }
    return best;
  }
  let i = index;
  while (i > 0 && extendsPrevious(text, i)) i -= 1;
  return i;
}

// ---------------------------------------------------------------------------
// Invisible Markdown syntax
// ---------------------------------------------------------------------------

/** Fenced languages rendered as skeletons while open (see `RichMarkdown`). */
const HIDDEN_BODY_LANGS = new Set(["chart", "datatable", "html-preview"]);

const OPENING_FENCE_RE = /^( {0,3})(`{3,}|~{3,})(.*)$/;
const CLOSING_FENCE_RE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;
const LINE_MARKER_RE = /^[ \t]{0,6}(?:#{1,6}[ \t]+|[-*+][ \t]+(?:\[[ xX]\][ \t]+)?|\d{1,9}[.)][ \t]+|>[ \t]?|\|[ \t]*)/;
const TABLE_SEPARATOR_LIKE_RE = /^[ \t]*\|?[ \t:|-]*$/;
const OPEN_LINK_DESTINATION_RE = /\]\([^)\s]*$/;

interface FenceContext {
  /** Line index (character offset) where the open fence's opening line starts. */
  openLineStart: number;
  char: string;
  len: number;
  lang: string;
}

/** Fence open at the start of the line beginning at `lineStart`, or null. */
function openFenceBefore(text: string, lineStart: number): FenceContext | null {
  let open: FenceContext | null = null;
  let pos = 0;
  while (pos < lineStart) {
    const nl = text.indexOf("\n", pos);
    const end = nl === -1 || nl > lineStart ? lineStart : nl;
    const line = text.slice(pos, end);
    if (open) {
      const close = line.match(CLOSING_FENCE_RE);
      if (close && close[1]![0] === open.char && close[1]!.length >= open.len) open = null;
    } else {
      const m = line.match(OPENING_FENCE_RE);
      if (m) {
        const fence = m[2]!;
        const info = (m[3] ?? "").trim();
        if (!(fence[0] === "`" && info.includes("`"))) {
          open = {
            openLineStart: pos,
            char: fence[0]!,
            len: fence.length,
            lang: (info.split(/\s+/)[0] ?? "").toLowerCase(),
          };
        }
      }
    }
    if (nl === -1) break;
    pos = nl + 1;
  }
  return open;
}

/** Offset just past the closing fence matching `fence`, searching from `from`; or null. */
function closingFenceEnd(text: string, from: number, fence: FenceContext): number | null {
  let pos = from;
  while (pos < text.length) {
    const nl = text.indexOf("\n", pos);
    const end = nl === -1 ? text.length : nl;
    const close = text.slice(pos, end).match(CLOSING_FENCE_RE);
    if (close && close[1]![0] === fence.char && close[1]!.length >= fence.len) {
      return nl === -1 ? text.length : nl + 1;
    }
    if (nl === -1) return null;
    pos = nl + 1;
  }
  return null;
}

/**
 * Extends a reveal index past Markdown syntax that renders invisibly, so hidden characters do
 * not consume reveal time. Never moves backwards and never exceeds `text.length`.
 */
export function skipHiddenSyntax(text: string, index: number): number {
  if (index <= 0 || index >= text.length) return Math.min(Math.max(index, 0), text.length);
  const lineStart = text.lastIndexOf("\n", index - 1) + 1;
  const nl = text.indexOf("\n", lineStart);
  const lineEnd = nl === -1 ? text.length : nl;
  const nextLineStart = nl === -1 ? text.length : nl + 1;
  const line = text.slice(lineStart, lineEnd);

  const fence = openFenceBefore(text, lineStart);
  if (fence) {
    if (HIDDEN_BODY_LANGS.has(fence.lang)) {
      return closingFenceEnd(text, lineStart, fence) ?? text.length;
    }
    const close = line.match(CLOSING_FENCE_RE);
    if (close && close[1]![0] === fence.char && close[1]!.length >= fence.len) {
      return Math.max(index, nextLineStart);
    }
    return index;
  }

  const opening = line.match(OPENING_FENCE_RE);
  if (opening && !(opening[2]![0] === "`" && (opening[3] ?? "").includes("`"))) {
    if (nl === -1) return text.length;
    const ctx: FenceContext = {
      openLineStart: lineStart,
      char: opening[2]![0]!,
      len: opening[2]!.length,
      lang: ((opening[3] ?? "").trim().split(/\s+/)[0] ?? "").toLowerCase(),
    };
    if (HIDDEN_BODY_LANGS.has(ctx.lang)) {
      return closingFenceEnd(text, nextLineStart, ctx) ?? text.length;
    }
    return Math.max(index, nextLineStart);
  }

  // Table separator rows (`| --- | :-: |`) are never shown as text. A bare `-` line is a list
  // item, so pipe-less candidates need a full `---` run.
  if (
    lineStart > 0 &&
    line.includes("-") &&
    (line.includes("|") || line.includes("---")) &&
    TABLE_SEPARATOR_LIKE_RE.test(line)
  ) {
    const prevStart = text.lastIndexOf("\n", lineStart - 2) + 1;
    if (text.slice(prevStart, lineStart - 1).includes("|")) return Math.max(index, lineEnd);
  }

  let next = index;
  const marker = line.match(LINE_MARKER_RE);
  if (marker && index < lineStart + marker[0].length) {
    next = Math.min(lineEnd, lineStart + marker[0].length);
  }

  // Link destinations are invisible: also when the reveal stops right between `]` and `(`.
  const probe = text[next - 1] === "]" && text[next] === "(" ? next + 1 : next;
  if (OPEN_LINK_DESTINATION_RE.test(text.slice(lineStart, probe))) {
    const close = text.indexOf(")", probe);
    next = close !== -1 && close < lineEnd ? close + 1 : lineEnd;
  }
  return next;
}

/** Safe reveal end for a raw index: hidden syntax skipped, then snapped to a grapheme boundary. */
export function revealBoundary(text: string, index: number): number {
  return graphemeBoundaryAtOrAfter(text, skipHiddenSyntax(text, index));
}
