import { render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MarkdownText, TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { SmoothStreamContent } from "../features/chat/SmoothStreamContent";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import type { WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { StreamPacer, revealBoundary, skipHiddenSyntax } from "../lib/stream-pacer";
import { healStreamingMarkdown } from "../lib/streaming-markdown";
import type { BotSummary, ChatMessage, ReplyPreviewSnapshot } from "../lib/types";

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

  it("preserves revealed progress when persisted text strips leading or trailing whitespace", () => {
    const pacer = new StreamPacer("\n\n好的！  ", 0, { revealed: true });
    pacer.update("好的！", 100);
    expect(pacer.text).toBe("好的！");
    expect(pacer.caughtUp).toBe(true);

    const partial = new StreamPacer("\n\n好的，处理中", 0);
    // Advance until "\n\n好的" (4 chars) is shown.
    let t = 0;
    while (partial.shownLength < 4 && t < 2_000) {
      t += FRAME;
      partial.tick(t);
    }
    const before = partial.text.trimStart();
    partial.update("好的，处理中！", t + 20);
    expect(partial.text.length).toBeGreaterThanOrEqual(before.length);
    expect("好的，处理中！".startsWith(partial.text)).toBe(true);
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

  it("reveals short final text immediately when SmoothStreamContent mounts with live=false", () => {
    const { container } = render(
      <SmoothStreamContent
        text="好的！"
        live={false}
        render={(content, streaming) => <MarkdownText content={content} animate={streaming} />}
      />,
    );
    const root = container.querySelector(".bs-stream-content");
    expect(root).not.toHaveAttribute("data-streaming");
    expect(container.querySelector(".bs-stream-word")).toBeNull();
    expect(screen.getByText("好的！")).toBeInTheDocument();
  });

  it("keeps unclosed html-preview in loading skeleton instead of flashing HTML code while awaiting delivery", async () => {
    const unclosedHtml =
      "上证指数 K 线：\n```html-preview\n<!DOCTYPE html><html><body><canvas id=\"k\"></canvas>";
    const renderRich = (content: string, streaming: boolean) => (
      <RichMarkdown
        content={content}
        locale="zh-CN"
        appearance="light"
        richBlocks
        streaming={streaming}
      />
    );
    const { rerender } = render(
      <SmoothStreamContent text={unclosedHtml} live render={renderRich} />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("rich-block-skeleton")).toHaveAttribute(
        "data-block-kind",
        "html-preview",
      );
    });
    expect(screen.queryByTestId("rich-shiki-block")).toBeNull();
    expect(screen.queryByText(/<!DOCTYPE html>/)).toBeNull();

    // When `delivered` arrives before history replaces the preview, `live` flips to false
    // while `awaitingFinal` remains true: unclosed html-preview must stay in loading skeleton.
    rerender(
      <SmoothStreamContent text={unclosedHtml} live={false} awaitingFinal render={renderRich} />,
    );
    expect(screen.getByTestId("rich-block-skeleton")).toHaveAttribute(
      "data-block-kind",
      "html-preview",
    );
    expect(screen.queryByTestId("rich-shiki-block")).toBeNull();
    expect(screen.queryByText(/<!DOCTYPE html>/)).toBeNull();
  });
});

const BOT: BotSummary = {
  id: "bot-alpha",
  dmChannelId: "chan-alpha",
  name: "Alpha",
  title: "Assistant Alpha",
  status: "idle",
  spaceType: "personal",
  enterpriseLifecycle: "active",
  ownershipEpoch: 1,
  notifyLevel: "every_message",
  updatedAt: "2026-12-23T00:00:00Z",
};

describe("Spec 016.1 — preview to persisted message hand-off", () => {
  it.each(["plain", "file", "siblings"] as const)(
    "keeps the preview row when final text arrives (same run also persists: %s)",
    async (extra) => {
    const withFile = extra === "file";
    const consoleError = vi.spyOn(console, "error");
    const api = new DemoWorkspaceApi("personal");
    const now = new Date().toISOString();
    const userMessage: ChatMessage = {
      id: "u-1",
      channelId: "chan-alpha",
      senderKind: "user",
      senderName: "Me",
      content: "Say hi",
      createdAt: now,
    };
    const finalText = "Hello there, this is the final streamed reply.";
    const initialMessages: ChatMessage[] = [userMessage];
    if (withFile) {
      initialMessages.push({
        id: "file-1",
        channelId: "chan-alpha",
        senderKind: "bot",
        senderBotId: "bot-alpha",
        senderName: "Alpha",
        content: "report.md",
        attachments: [{ id: "a", name: "report.md", mimeType: "text/markdown", byteSize: 20 }],
        createdAt: now,
        sourceRunId: "run-1",
      });
    }
    let persisted = false;
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockImplementation(async (channelId) => ({
      channelId,
      messages: persisted
        ? [
            ...initialMessages,
            {
              id: "b-1",
              channelId: "chan-alpha",
              senderKind: "bot",
              senderBotId: "bot-alpha",
              senderName: "Alpha",
              content: finalText,
              createdAt: now,
              sourceRunId: "run-1",
            },
          ]
        : initialMessages,
    }));
    if (extra === "siblings") {
      // The same run also persisted an earlier text message and a question card.
      const sibling = (id: string, extraFields: Partial<ChatMessage>): ChatMessage => ({
        id,
        channelId: "chan-alpha",
        senderKind: "bot",
        senderBotId: "bot-alpha",
        senderName: "Alpha",
        content: "",
        createdAt: now,
        sourceRunId: "run-1",
        ...extraFields,
      });
      const siblings = [
        sibling("b-0", { content: "Let me check that first." }),
        sibling("card-1", {
          content: "Pick one",
          card: { kind: "question", cardId: "q-1", prompt: "Pick one", options: ["A", "B"], status: "pending" },
        }),
      ];
      const inner = vi.mocked(api.getChannelDetail).getMockImplementation()!;
      vi.mocked(api.getChannelDetail).mockImplementation(async (...args) => {
        const detail = await inner(...args);
        if (!persisted) return detail;
        const [user, ...rest] = detail.messages;
        return { ...detail, messages: [user!, ...siblings, ...rest] };
      });
    }
    const snapshot = (overrides: Partial<ReplyPreviewSnapshot>): ReplyPreviewSnapshot => ({
      channelId: "chan-alpha",
      revision: 1,
      active: true,
      clientId: "text:run-1",
      botId: "bot-alpha",
      runId: "run-1",
      text: "",
      retracted: false,
      reason: null,
      updatedAt: now,
      ...overrides,
    });
    const script = [
      snapshot({ revision: 1, text: "Hello there," }),
      snapshot({ revision: 2, text: finalText }),
      snapshot({ revision: 3, active: false, retracted: true, reason: "delivered", text: "" }),
    ];
    let served = 0;
    let releaseNext: (() => void) | null = null;
    const gate = () => new Promise<void>((resolve) => (releaseNext = resolve));
    (api as DemoWorkspaceApi & Pick<WorkspaceApi, "getReplyPreview">).getReplyPreview = vi.fn(
      async (_channelId: string, _after: number, _timeout: number, signal?: AbortSignal) => {
        if (served >= script.length) {
          return new Promise<ReplyPreviewSnapshot>((_, reject) =>
            signal?.addEventListener("abort", () => reject(new Error("aborted"))),
          );
        }
        if (served > 0) await gate();
        const snap = script[served]!;
        served += 1;
        if (snap.reason === "delivered") persisted = true;
        return snap;
      },
    );

    render(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope={`test-smooth-streaming-${extra}`}
          channelId="chan-alpha"
          channelTitle="Alpha"
          defaultBotId="bot-alpha"
          bots={[BOT]}
          locale="en-US"
          enterprisePaused={false}
          isEnterprise={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    const row = await screen.findByTestId("chat-streaming-preview");
    const file = withFile ? await screen.findByTestId("chat-message-file-1") : null;
    expect(row.querySelector(".bs-stream-content")).toHaveAttribute("data-streaming", "true");

    releaseNext!();
    await waitFor(() => expect(row.textContent).toContain(finalText));

    releaseNext!();
    await waitFor(() => expect(screen.getByTestId("chat-message-b-1")).toBeInTheDocument());
    expect(screen.getByTestId("chat-message-b-1")).toBe(row);
    if (file) {
      expect(screen.getByTestId("chat-message-file-1")).toBe(file);
      expect(screen.getAllByText("report.md")).toHaveLength(1);
    }
    expect(screen.queryByTestId("chat-streaming-preview")).toBeNull();
    await waitFor(() =>
      expect(row.querySelector(".bs-stream-content")).not.toHaveAttribute("data-streaming"),
    );
    expect(row.querySelector(".bs-stream-word")).toBeNull();
    expect(row.textContent).toContain(finalText);
    if (extra === "siblings") {
      expect(screen.getByTestId("chat-message-b-0")).not.toBe(row);
      expect(screen.getByTestId("chat-message-b-0").querySelector(".bs-stream-content")).toBeNull();
      expect(screen.getAllByText("Let me check that first.")).toHaveLength(1);
    }
    expect(consoleError.mock.calls.some((args) => String(args[0]).includes("same key"))).toBe(false);
    consoleError.mockRestore();
    },
  );

  it("keeps the preview row when a short reply lands in a virtualized transcript (>120 messages)", async () => {
    const consoleError = vi.spyOn(console, "error");
    const api = new DemoWorkspaceApi("personal");
    const baseMs = Date.parse("2026-12-23T00:00:00Z");
    const initialMessages: ChatMessage[] = Array.from({ length: 125 }, (_, i) => ({
      id: `m-${i}`,
      channelId: "chan-alpha",
      senderKind: i % 2 === 0 ? "user" : "bot",
      senderBotId: i % 2 === 0 ? undefined : "bot-alpha",
      senderName: i % 2 === 0 ? "Me" : "Alpha",
      content: `Message ${i}`,
      createdAt: new Date(baseMs + i * 1_000).toISOString(),
    }));
    const finalText = "好的！";
    const finalTime = new Date(baseMs + 126 * 1_000).toISOString();
    let persisted = false;
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockImplementation(async (channelId) => ({
      channelId,
      messages: persisted
        ? [
            ...initialMessages,
            {
              id: "b-short",
              channelId: "chan-alpha",
              senderKind: "bot",
              senderBotId: "bot-alpha",
              senderName: "Alpha",
              content: finalText,
              createdAt: finalTime,
              sourceRunId: "run-virtual-short",
            },
          ]
        : initialMessages,
    }));

    const script: ReplyPreviewSnapshot[] = [
      {
        channelId: "chan-alpha",
        revision: 1,
        active: true,
        clientId: "text:run-virtual-short",
        botId: "bot-alpha",
        runId: "run-virtual-short",
        text: finalText,
        retracted: false,
        reason: null,
        updatedAt: finalTime,
      },
      {
        channelId: "chan-alpha",
        revision: 2,
        active: false,
        clientId: "text:run-virtual-short",
        botId: "bot-alpha",
        runId: "run-virtual-short",
        text: "",
        retracted: true,
        reason: "delivered",
        updatedAt: finalTime,
      },
    ];
    let served = 0;
    let releaseNext: (() => void) | null = null;
    const gate = () => new Promise<void>((resolve) => (releaseNext = resolve));
    (api as DemoWorkspaceApi & Pick<WorkspaceApi, "getReplyPreview">).getReplyPreview = vi.fn(
      async (_channelId: string, _after: number, _timeout: number, signal?: AbortSignal) => {
        if (served >= script.length) {
          return new Promise<ReplyPreviewSnapshot>((_, reject) =>
            signal?.addEventListener("abort", () => reject(new Error("aborted"))),
          );
        }
        if (served > 0) await gate();
        const snap = script[served]!;
        served += 1;
        if (snap.reason === "delivered") persisted = true;
        return snap;
      },
    );

    render(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope="test-smooth-streaming-virtualized"
          channelId="chan-alpha"
          channelTitle="Alpha"
          defaultBotId="bot-alpha"
          bots={[BOT]}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    const row = await screen.findByTestId("chat-streaming-preview");
    expect(screen.getByTestId("chat-transcript")).toHaveAttribute("data-virtualized", "true");
    await waitFor(() => expect(row.textContent).toContain(finalText));

    releaseNext!();
    await waitFor(() => expect(screen.getByTestId("chat-message-b-short")).toBeInTheDocument());
    expect(screen.getByTestId("chat-message-b-short")).toBe(row);
    expect(screen.queryByTestId("chat-streaming-preview")).toBeNull();
    expect(row.querySelector(".bs-stream-content")).not.toHaveAttribute("data-streaming");
    expect(row.textContent).toContain(finalText);
    expect(consoleError.mock.calls.some((args) => String(args[0]).includes("same key"))).toBe(false);
    consoleError.mockRestore();
  });
});
