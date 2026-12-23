import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { MarkdownText } from "../components/ui";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import { StreamPacer, revealBoundary, skipHiddenSyntax } from "../lib/stream-pacer";
import { healStreamingMarkdown } from "../lib/streaming-markdown";

const FRAME = 16;

/** Feeds `chunks` every `intervalMs` and ticks at 60 fps; returns visible lengths per frame. */
function simulate(chunks: string[], intervalMs: number, finishAfterMs = 0) {
  let received = chunks[0]!;
  const pacer = new StreamPacer(received, 0);
  const frames: Array<{ t: number; shown: number; received: number }> = [];
  let next = 1;
  const end = chunks.length * intervalMs + finishAfterMs + 1_000;
  for (let t = FRAME; t <= end; t += FRAME) {
    while (next < chunks.length && next * intervalMs <= t) {
      received += chunks[next]!;
      pacer.update(received, next * intervalMs);
      next += 1;
    }
    if (next >= chunks.length && t >= chunks.length * intervalMs + finishAfterMs) {
      pacer.setLive(false);
    }
    pacer.tick(t);
    frames.push({ t, shown: pacer.shownLength, received: received.length });
  }
  return { frames, pacer, text: received };
}

describe("Spec 016.1 — StreamPacer", () => {
  it("turns bursty snapshots into a continuous, monotonic reveal with bounded lag", () => {
    const chunk = "streaming ";
    const chunks = Array.from({ length: 30 }, () => chunk);
    const { frames, pacer, text } = simulate(chunks, 150);

    let maxStep = 0;
    let stalledFrames = 0;
    for (let i = 1; i < frames.length; i += 1) {
      const step = frames[i]!.shown - frames[i - 1]!.shown;
      expect(step).toBeGreaterThanOrEqual(0);
      maxStep = Math.max(maxStep, step);
      // Mid-stream (after warm-up, before the end) the reveal should practically never stall.
      if (frames[i]!.t > 600 && frames[i]!.t < 4_200 && step === 0) stalledFrames += 1;
    }
    // A 10-char burst every 150 ms is ~1.1 chars per frame: no visible chunk jumps.
    expect(maxStep).toBeLessThanOrEqual(4);
    expect(stalledFrames).toBeLessThan(25);
    // Lag stays within ~2 bursts of the received text while streaming.
    for (const f of frames.filter((f) => f.t > 600 && f.t < 4_200)) {
      expect(f.received - f.shown).toBeLessThanOrEqual(chunk.length * 3);
    }
    expect(pacer.text).toBe(text);
  });

  it("flushes the remaining backlog quickly once the stream is finished", () => {
    const pacer = new StreamPacer("", 0);
    const full = "x".repeat(300);
    pacer.update(full, 10);
    pacer.setLive(false);
    let t = 10;
    while (!pacer.caughtUp && t < 2_000) {
      t += FRAME;
      pacer.tick(t);
    }
    expect(pacer.caughtUp).toBe(true);
    // Constant finishing pace: done within the finish window plus the velocity ramp.
    expect(t).toBeLessThan(700);
  });

  it("finishes at a steady pace instead of rushing the tail", () => {
    // A fast model leaves a backlog when it stops; the tail must not be flushed in a burst.
    const chunks = Array.from({ length: 12 }, () => "x".repeat(60));
    const { frames } = simulate(chunks, 170);
    const finishAt = chunks.length * 170;
    const before = frames
      .filter((f, i) => i > 0 && f.t > 600 && f.t <= finishAt)
      .map((f) => f.shown - frames[frames.indexOf(f) - 1]!.shown)
      .sort((a, b) => a - b);
    const median = before[Math.floor(before.length / 2)]!;
    let maxAfter = 0;
    for (let i = 1; i < frames.length; i += 1) {
      if (frames[i]!.t > finishAt) maxAfter = Math.max(maxAfter, frames[i]!.shown - frames[i - 1]!.shown);
    }
    expect(maxAfter).toBeLessThanOrEqual(Math.ceil(median * 2));
    expect(frames.at(-1)!.shown).toBe(frames.at(-1)!.received);
  });

  it("never splits a grapheme cluster", () => {
    const text = "Family 👨‍👩‍👧 waves 👋🏽 and flags 🇨🇳🇺🇸 e\u0301 done";
    const pacer = new StreamPacer(text, 0);
    const segmenter = new Intl.Segmenter(undefined, { granularity: "grapheme" });
    const boundaries = new Set<number>([0, text.length]);
    for (const seg of segmenter.segment(text)) boundaries.add(seg.index);
    for (let t = FRAME; !pacer.caughtUp; t += FRAME) {
      pacer.tick(t);
      expect(boundaries.has(pacer.shownLength)).toBe(true);
    }
  });

  it("rewinds to the common prefix when the received text is rewritten", () => {
    const pacer = new StreamPacer("Hello world", 0, { revealed: true });
    pacer.update("Hello there", 100);
    expect("Hello there".startsWith(pacer.text)).toBe(true);
    expect(pacer.shownLength).toBeLessThanOrEqual("Hello ".length);
  });

  it("does not spend reveal time on syntax that renders invisibly", () => {
    // List markers are revealed together with the first visible character.
    expect(skipHiddenSyntax("Intro\n- item", 7)).toBe("Intro\n- ".length);
    // Link destinations are skipped up to the closing parenthesis.
    const link = "See [docs](https://example.com/a/b) now";
    expect(skipHiddenSyntax(link, link.indexOf("(") + 2)).toBe(link.indexOf(")") + 1);
    // Table separator rows are revealed at once.
    const table = "| a | b |\n| --- | --- |\n| 1 | 2 |";
    expect(skipHiddenSyntax(table, table.indexOf("---") + 1)).toBe(table.indexOf("\n| 1"));
    // ...including when the reveal stops exactly between `]` and `(`.
    expect(skipHiddenSyntax(link, link.indexOf("]") + 1)).toBe(link.indexOf(")") + 1);
    // A list item after a line containing `|` is not mistaken for a table separator.
    const list = "a | b\n- item";
    expect(skipHiddenSyntax(list, list.indexOf("-"))).toBe(list.indexOf("item"));
    // Rich blocks render as a skeleton while open: their body is revealed in one step.
    const chart = 'Intro\n```chart\n{"type":"bar"}\n```\nAfter';
    expect(revealBoundary(chart, chart.indexOf("```") + 1)).toBe(chart.indexOf("After"));
    // Ordinary code is visible and keeps its character-by-character reveal.
    const code = "```js\nconst a = 1;\n";
    expect(skipHiddenSyntax(code, code.indexOf("const") + 3)).toBe(code.indexOf("const") + 3);
  });
});

describe("Spec 016.1 — healStreamingMarkdown", () => {
  it.each([
    ["Hello **wor", "Hello **wor**"],
    ["Hello **", "Hello "],
    ["Use `npm i", "Use `npm i`"],
    ["Mix **bold `co", "Mix **bold `co`**"],
    ["An *ital", "An *ital*"],
    ["2 * 3", "2 * 3"],
    ["See [docs](https://exa", "See [docs](https://exa)"],
    ["See [docs](ht", "See docs"],
    ["See [do", "See do"],
    ["Steps:\n- one\n- ", "Steps:\n- one\n"],
    ["Title\n##", "Title\n"],
    ["Done.", "Done."],
    ["See [1]", "See [1]"],
    ["a[i]", "a[i]"],
    ["5*3", "5*3"],
    ["5*3=15", "5*3=15"],
    ["这是*斜", "这是*斜*"],
  ])("heals %j", (input, expected) => {
    expect(healStreamingMarkdown(input)).toBe(expected);
  });

  it("renders a table as soon as its header row starts", () => {
    expect(healStreamingMarkdown("Intro\n| Name | Ag")).toBe("Intro\n| Name | Ag\n| --- | --- |");
    expect(healStreamingMarkdown("| Name | Age |\n")).toBe("| Name | Age |\n| --- | --- |\n");
    expect(healStreamingMarkdown("| Name | Age |\n| :-- | -")).toBe("| Name | Age |\n| --- | --- |");
    expect(healStreamingMarkdown("| Name | Age |\n| :---: | -")).toBe("| Name | Age |\n| :---: | --- |");
    expect(healStreamingMarkdown("| a | b |\n| --- | --- |\n| **x")).toBe(
      "| a | b |\n| --- | --- |\n| **x**",
    );
  });

  it("hides fence lines that are still being typed and leaves code untouched", () => {
    expect(healStreamingMarkdown("Intro\n```pyth")).toBe("Intro");
    expect(healStreamingMarkdown("```python\nprint(1)\n``")).toBe("```python\nprint(1)");
    expect(healStreamingMarkdown("```js\nconst a = **b")).toBe("```js\nconst a = **b");
    expect(healStreamingMarkdown("$$\n\\frac{a}{")).toBe("$$\n\\frac{a}{");
  });
});

describe("Spec 016.1 — streaming Markdown keeps DOM stable", () => {
  it("keeps already revealed word nodes when more text arrives", () => {
    const { container, rerender } = render(<MarkdownText content="Hello wor" animate streamTail />);
    const hello = screen.getByText("Hello");
    expect(hello).toHaveClass("bs-stream-word");
    rerender(<MarkdownText content={"Hello world, again\n\nNext 段落"} animate streamTail />);
    expect(screen.getByText("Hello")).toBe(hello);
    expect(screen.getByText("world,")).toHaveClass("bs-stream-word");
    expect(screen.getByText("段")).toHaveClass("bs-stream-word");
    expect(container.querySelector("[data-stream-tail]")).not.toBeNull();
  });

  it("does not remount text above a fence that starts mid-stream", () => {
    const { rerender } = render(
      <RichMarkdown content="Intro text" locale="en-US" appearance="light" richBlocks streaming />,
    );
    const intro = screen.getByText("Intro");
    rerender(
      <RichMarkdown
        content={"Intro text\n```js\nconst a = 1"}
        locale="en-US"
        appearance="light"
        richBlocks
        streaming
      />,
    );
    expect(screen.getByText("Intro")).toBe(intro);
    expect(screen.getByTestId("rich-shiki-block")).toBeInTheDocument();
  });

  it("renders plain text without word spans once the reply is final", () => {
    const { container } = render(<MarkdownText content="Final reply" />);
    expect(container.querySelector(".bs-stream-word")).toBeNull();
    expect(screen.getByText("Final reply")).toBeInTheDocument();
  });
});
