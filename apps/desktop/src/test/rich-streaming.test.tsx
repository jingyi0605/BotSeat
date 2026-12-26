import { Suspense } from "react";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChunkErrorBoundary, lazyWithRetry } from "../components/ui/ChunkErrorBoundary";
import {
  applyReplyPreviewSnapshot,
  createInitialReplyPreviewState,
  pruneExpiredDeliveredPreviews,
  reconcilePreviewsWithMessages,
} from "../features/chat/useReplyPreview";
import {
  highlightCodeWithShiki,
  RichMarkdown,
  SHIKI_LANG_LOADERS,
  splitRichSegments,
} from "../features/preview/RichMarkdown";
import type { ChatMessage, ReplyPreviewSnapshot } from "../lib/types";

vi.mock("../features/rich/echartsRuntime", () => ({
  createSvgChart: vi.fn((container: HTMLElement) => {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    container.appendChild(svg);
    return {
      setOption: vi.fn(),
      resize: vi.fn(),
      dispose: vi.fn(),
    };
  }),
}));

function makeMsg(overrides: Partial<ChatMessage>): ChatMessage {
  return {
    id: "m1",
    channelId: "ch1",
    senderKind: "bot",
    senderBotId: "bot1",
    senderName: "Bot 1",
    content: "Final text",
    createdAt: "2026-12-23T00:00:00Z",
    ...overrides,
  };
}

function makeSnap(overrides: Partial<ReplyPreviewSnapshot>): ReplyPreviewSnapshot {
  return {
    channelId: "ch1",
    revision: 1,
    active: true,
    clientId: "text:run-1",
    botId: "bot1",
    runId: "run-1",
    text: "Streaming...",
    retracted: false,
    reason: null,
    updatedAt: "2026-12-23T00:00:00Z",
    ...overrides,
  };
}

describe("Spec 016 Task 2.4 — useReplyPreview state machine", () => {
  it("keeps a post-file preview until the same run's text arrives, in either arrival order", () => {
    const file = makeMsg({
      id: "file",
      sourceRunId: "run-1",
      content: "Report attached",
      attachments: [{ id: "a", name: "report.md", mimeType: "text/markdown", byteSize: 20 }],
    });
    let state = reconcilePreviewsWithMessages(createInitialReplyPreviewState(), [file]);
    state = applyReplyPreviewSnapshot(state, makeSnap({ text: "Updated totals" })).next;
    expect(state.previews["run-1"]?.text).toBe("Updated totals");
    state = reconcilePreviewsWithMessages(state, [file]);
    expect(state.previews["run-1"]?.text).toBe("Updated totals");
    state = reconcilePreviewsWithMessages(state, [file, makeMsg({ sourceRunId: "run-1" })]);
    expect(state.previews["run-1"]).toBeUndefined();
    expect(state.completedRunIds.has("run-1")).toBe(true);
  });

  it("handles persisted-first and delivered-retract-first arrival orders without duplicates", () => {
    // Case A: delivered retract arrives BEFORE persisted message
    let state = createInitialReplyPreviewState();
    let res = applyReplyPreviewSnapshot(state, makeSnap({ revision: 1, text: "Hello world" }));
    state = res.next;
    expect(state.previews["run-1"]?.text).toBe("Hello world");

    res = applyReplyPreviewSnapshot(
      state,
      makeSnap({ revision: 2, active: false, retracted: true, reason: "delivered", text: "" }),
      1000,
    );
    state = res.next;
    expect(res.shouldRefreshHistory).toBe(true);
    // Bubble stays visible while waiting for history refresh
    expect(state.previews["run-1"]?.awaitingDelivery).toBe(true);

    // Persisted message with matching sourceRunId replaces bubble in-place
    state = reconcilePreviewsWithMessages(state, [makeMsg({ sourceRunId: "run-1" })]);
    expect(state.previews["run-1"]).toBeUndefined();
    expect(state.completedRunIds.has("run-1")).toBe(true);

    // Late/stale snapshot for completed run-1 MUST NOT resurrect the bubble
    res = applyReplyPreviewSnapshot(state, makeSnap({ revision: 3, text: "Late ghost" }));
    expect(res.next.previews["run-1"]).toBeUndefined();

    // Case B: delivered retract never matched within 5s expires cleanly
    let s2 = createInitialReplyPreviewState();
    s2 = applyReplyPreviewSnapshot(s2, makeSnap({ revision: 1, runId: "run-2", clientId: "text:run-2" })).next;
    s2 = applyReplyPreviewSnapshot(
      s2,
      makeSnap({
        revision: 2,
        runId: "run-2",
        clientId: "text:run-2",
        active: false,
        retracted: true,
        reason: "delivered",
      }),
      1000,
    ).next;
    expect(pruneExpiredDeliveredPreviews(s2, 5999).previews["run-2"]).toBeDefined();
    expect(pruneExpiredDeliveredPreviews(s2, 6000).previews["run-2"]).toBeUndefined();
  });

  it("discards stale revisions, supports tool-retract continuation, consecutive turns, and unrelated bot messages", () => {
    let state = createInitialReplyPreviewState();
    state = applyReplyPreviewSnapshot(state, makeSnap({ revision: 5, text: "Step 1 text" })).next;

    // Older revision is discarded
    const stale = applyReplyPreviewSnapshot(state, makeSnap({ revision: 4, text: "Old text" }));
    expect(stale.next.previews["run-1"]?.text).toBe("Step 1 text");

    // Tool switch retracts bubble immediately WITHOUT banning run-1
    state = applyReplyPreviewSnapshot(
      state,
      makeSnap({ revision: 6, active: false, retracted: true, reason: "tool", text: "" }),
    ).next;
    expect(state.previews["run-1"]).toBeUndefined();
    expect(state.completedRunIds.has("run-1")).toBe(false);

    // Next text step in the same run-1 resumes streaming
    state = applyReplyPreviewSnapshot(state, makeSnap({ revision: 7, text: "After tool result" })).next;
    expect(state.previews["run-1"]?.text).toBe("After tool result");

    // Unrelated message from the same bot (e.g., interactive card with no matching sourceRunId) does NOT clear bubble
    state = reconcilePreviewsWithMessages(state, [makeMsg({ id: "card-1", sourceRunId: "other-run" })]);
    expect(state.previews["run-1"]?.text).toBe("After tool result");

    // Consecutive turn (run-2) streams independently after run-1 stops
    state = applyReplyPreviewSnapshot(
      state,
      makeSnap({ revision: 8, active: false, retracted: true, reason: "stopped", text: "" }),
    ).next;
    expect(state.previews["run-1"]).toBeUndefined();
    state = applyReplyPreviewSnapshot(
      state,
      makeSnap({ revision: 9, runId: "run-2", clientId: "text:run-2", text: "Second turn" }),
    ).next;
    expect(state.previews["run-2"]?.text).toBe("Second turn");
  });
});

describe("Spec 016 Task 3.3 — RichMarkdown fence scanner, richBlocks gate, skeleton & isolation", () => {
  it("parses CommonMark backtick/tilde fences, nested fences, and closed status accurately", () => {
    const md = [
      "Intro",
      "````markdown",
      "```chart",
      '{"type":"bar"}',
      "```",
      "````",
      "~~~datatable",
      '{"columns":[{"key":"a","label":"A"}],"rows":[]}',
      "~~~",
      "```chart",
      '{"type":"hbar","data":[',
    ].join("\n");

    const segs = splitRichSegments(md);
    expect(segs.some((s) => s.kind === "code" && s.lang === "markdown" && s.closed)).toBe(true);
    expect(segs.some((s) => s.kind === "rich" && s.richKind === "datatable" && s.closed)).toBe(true);
    expect(segs.some((s) => s.kind === "rich" && s.richKind === "chart" && !s.closed)).toBe(true);
  });

  it("renders rich fences strictly as source when richBlocks=false (user/pending/attachment)", () => {
    const md = '```chart\n{"type":"hbar","data":[{"label":"A","value":10}]}\n```';
    render(<RichMarkdown content={md} locale="zh-CN" appearance="light" />);
    expect(screen.queryByTestId("rich-chart-block")).toBeNull();
    expect(screen.getByTestId("rich-shiki-block")).toBeInTheDocument();
  });

  it("shows skeleton while streaming unclosed rich block and source for historical unclosed block", async () => {
    const unclosed = '分析中：\n```chart\n{"type":"hbar","data":[{"label":"A"';
    const { rerender } = render(
      <RichMarkdown content={unclosed} locale="zh-CN" appearance="light" richBlocks streaming />,
    );
    expect(screen.getByTestId("rich-block-skeleton")).toHaveAttribute("data-block-kind", "chart");
    expect(await screen.findByText("正在生成图表…")).toBeInTheDocument();

    // Historical message (streaming=false) shows source instead of skeleton
    rerender(
      <RichMarkdown
        content={unclosed}
        locale="zh-CN"
        appearance="light"
        richBlocks
        streaming={false}
      />,
    );
    expect(screen.queryByTestId("rich-block-skeleton")).toBeNull();
    expect(screen.getByTestId("rich-shiki-block")).toBeInTheDocument();
  });

  it("isolates a broken rich block while rendering sibling blocks and excludes rich block URLs from favicon chips", async () => {
    const md = [
      "结论如下：",
      "```chart",
      "{invalid json",
      "```",
      "```datatable",
      '{"title":"汇总","columns":[{"key":"k","label":"项"},{"key":"v","label":"状态","type":"badge"}],"rows":[{"k":"部署","v":{"text":"通过","tone":"success"}}]}',
      "```",
      "```html-preview",
      '<a href="https://inside-rich-block.example.com">link</a>',
      "```",
    ].join("\n");

    const fetchFavicon = vi.fn().mockResolvedValue({ cachePath: null });
    render(
      <RichMarkdown
        content={md}
        locale="zh-CN"
        appearance="light"
        richBlocks
        bridge={{ isDesktop: true, fetchLinkFavicon: fetchFavicon } as never}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("rich-chart-fallback")).toBeInTheDocument();
      expect(screen.getByTestId("rich-datatable-block")).toBeInTheDocument();
      expect(screen.getByText("通过")).toBeInTheDocument();
    });
    expect(fetchFavicon).not.toHaveBeenCalled();
  });

  it("highlights all 52 SHIKI_LANG_LOADERS keys (including terraform/hcl and shell aliases) without throwing", async () => {
    const keys = Object.keys(SHIKI_LANG_LOADERS);
    expect(keys.length).toBe(52);
    for (const key of keys) {
      const html = await highlightCodeWithShiki("x = 1", key, "github-light");
      expect(html, `Shiki highlight failed for key "${key}"`).toContain('class="shiki');
    }
  }, 30_000);

  it("recovers cleanly via ChunkErrorBoundary when a React.lazy dynamic import rejects", async () => {
    const consoleErrorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      let shouldFail = true;
      const FlakyLazy = lazyWithRetry(() => {
        if (shouldFail) {
          return Promise.reject(new Error("Simulated chunk fetch failure"));
        }
        return Promise.resolve({
          default: () => <div data-testid="recovered-lazy-view">Recovered</div>,
        });
      });

      render(
        <ChunkErrorBoundary locale="en-US">
          <Suspense fallback={<div>Loading...</div>}>
            <FlakyLazy />
          </Suspense>
        </ChunkErrorBoundary>,
      );

      expect(await screen.findByTestId("chunk-error-boundary")).toBeInTheDocument();
      expect(screen.getByText("View failed to load")).toBeInTheDocument();

      shouldFail = false;
      fireEvent.click(screen.getByRole("button", { name: "Retry" }));
      expect(await screen.findByTestId("recovered-lazy-view")).toHaveTextContent("Recovered");
    } finally {
      consoleErrorSpy.mockRestore();
    }
  });
});
