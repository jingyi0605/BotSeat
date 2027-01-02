// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { readFileSync } from "node:fs";
// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { resolve } from "node:path";
import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { A2AExchangeSheet, MessageBubbleRow } from "../features/chat/ChatTranscript";
import { formatMessageTime } from "../features/chat/transcript";

declare const __dirname: string;

it("keeps one avatar beside the bot name as a group reply grows into several messages", () => {
  const sender = { kind: "group", name: "Atlas" } as const;
  const { container, rerender } = render(
    <MessageBubbleRow from="assistant" gutter={sender} groupPosition="single" bubble="Hello" />,
  );
  const avatar = screen.getByText("Atlas").previousElementSibling;
  expect(avatar).toHaveClass("bs-chat-avatar");

  rerender(
    <>
      <MessageBubbleRow
        from="assistant"
        gutter={sender}
        groupPosition="first"
        header={<div>Quoted message</div>}
        bubble={"Hello\nHere is the plan"}
      />
      <MessageBubbleRow from="assistant" gutter={sender} groupPosition="middle" bubble="Details" />
      <MessageBubbleRow from="assistant" gutter={sender} groupPosition="last" bubble="Done" />
    </>,
  );
  expect(screen.getByText("Atlas").previousElementSibling).toBe(avatar);
  expect(container.querySelectorAll(".bs-chat-avatar")).toHaveLength(1);
});

it("keeps one avatar aligned beside the bot name for bot-to-bot exchanges", () => {
  const sender = { kind: "exchange", name: "Atlas" } as const;
  const { container } = render(
    <>
      <MessageBubbleRow from="assistant" gutter={sender} groupPosition="first" bubble="Hello" />
      <MessageBubbleRow from="assistant" gutter={sender} groupPosition="last" bubble="Done" />
    </>,
  );
  const avatar = screen.getByText("Atlas").previousElementSibling;
  expect(avatar).toHaveClass("bs-chat-avatar");
  expect(container.querySelectorAll(".bs-chat-avatar")).toHaveLength(1);
  expect(container.querySelector("[data-message-agent-gutter] .bs-chat-avatar")).toBeNull();
});

it("renders a persistent bottom action + timestamp bar under each consecutive assistant message", () => {
  const createdAt = "2026-12-30T16:34:00.000Z";
  const timeLabel = formatMessageTime(createdAt, "zh-CN");
  expect(timeLabel).toMatch(/^\d{2}:\d{2}$/);

  const { container } = render(
    <>
      <MessageBubbleRow
        from="assistant"
        groupPosition="first"
        bubble="第一条回复：未安装 Thunderbird"
        actions={<button type="button">Copy</button>}
        timestamp={{ createdAt, label: timeLabel, title: "full-time" }}
      />
      <MessageBubbleRow
        from="assistant"
        groupPosition="last"
        bubble="第二条回复：Notion 需要重新授权"
        actions={<button type="button">Copy</button>}
        timestamp={{ createdAt, label: timeLabel, title: "full-time" }}
      />
      <MessageBubbleRow
        from="assistant"
        groupPosition="single"
        bubble="正在流式输出中..."
      />
    </>,
  );

  const actionBars = container.querySelectorAll('.bs-message-actions[data-role="assistant"]');
  expect(actionBars).toHaveLength(2);
  for (const bar of actionBars) {
    // Placed directly in .bs-message-row-content beneath the bubble, not inside .bs-message-with-actions
    expect(bar.parentElement).toHaveClass("bs-message-row-content");
    const timeEl = bar.querySelector("time.bs-message-action-time");
    expect(timeEl).not.toBeNull();
    expect(timeEl?.textContent).toBe(timeLabel);
    expect(timeEl?.getAttribute("datetime")).toBe(createdAt);
  }

  // Streaming assistant row without actions/timestamp does not render a bottom bar
  const rows = container.querySelectorAll('.bs-message-row[data-role="assistant"]');
  expect(rows[2]?.querySelector(".bs-message-actions")).toBeNull();

  // CSS rules keep assistant action bars visible by default and widen consecutive assistant spacing
  const css = readFileSync(resolve(__dirname, "../styles/chat-transcript.css"), "utf8");
  expect(css).toContain('.bs-message-row[data-role="assistant"] + .bs-message-row[data-role="assistant"]:not([data-group-start="true"])');
  expect(css).toContain('.bs-message-actions[data-role="assistant"]');
  expect(css).toContain('.bs-message-bubble[data-role="user"] .bs-message-mention');
  expect(css).toContain("var(--message-user-mention-bg)");
  expect(css).toContain("var(--message-user-mention-fg)");
});

it("opens A2AExchangeSheet scrolled to the latest message and respects manual scroll-up", () => {
  const origScrollHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollHeight");
  const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origRaf = window.requestAnimationFrame;
  let currentScrollHeight = 1600;
  const clientHeight = 500;

  Object.defineProperty(HTMLElement.prototype, "scrollHeight", {
    configurable: true,
    get() {
      return this.getAttribute("data-testid") === "a2a-exchange-scroll" ? currentScrollHeight : 0;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", {
    configurable: true,
    get() {
      return this.getAttribute("data-testid") === "a2a-exchange-scroll" ? clientHeight : 0;
    },
  });
  vi.stubGlobal("requestAnimationFrame", undefined);

  try {
    const view = render(
      <A2AExchangeSheet
        phase="entering"
        label="Lead ↔ Duoduo"
        self={{ name: "Lead" }}
        peer={{ name: "Duoduo" }}
        viewOnlyLabel="This chat is view-only"
        closeLabel="Close Chat"
        scrollContentKey="2:msg-2:12"
        onClose={() => {}}
        onAnimationEnd={() => {}}
      >
        <div>Latest message</div>
      </A2AExchangeSheet>,
    );

    const scroller = screen.getByTestId("a2a-exchange-scroll");
    expect(scroller.scrollTop).toBe(currentScrollHeight - clientHeight);

    // New message while user stays at the bottom follows to the new bottom.
    currentScrollHeight = 1900;
    view.rerender(
      <A2AExchangeSheet
        phase="open"
        label="Lead ↔ Duoduo"
        self={{ name: "Lead" }}
        peer={{ name: "Duoduo" }}
        viewOnlyLabel="This chat is view-only"
        closeLabel="Close Chat"
        scrollContentKey="3:msg-3:20"
        onClose={() => {}}
        onAnimationEnd={() => {}}
      >
        <div>Newest message</div>
      </A2AExchangeSheet>,
    );
    expect(scroller.scrollTop).toBe(currentScrollHeight - clientHeight);

    // User scrolls up to read older messages; phase or message updates must not yank them down.
    scroller.scrollTop = 240;
    fireEvent.scroll(scroller);

    currentScrollHeight = 2200;
    view.rerender(
      <A2AExchangeSheet
        phase="open"
        label="Lead ↔ Duoduo"
        self={{ name: "Lead" }}
        peer={{ name: "Duoduo" }}
        viewOnlyLabel="This chat is view-only"
        closeLabel="Close Chat"
        scrollContentKey="4:msg-4:28"
        onClose={() => {}}
        onAnimationEnd={() => {}}
      >
        <div>Another message</div>
      </A2AExchangeSheet>,
    );
    expect(scroller.scrollTop).toBe(240);

    // Reopening the same peer mid-exit jumps back to the latest messages.
    view.rerender(
      <A2AExchangeSheet
        phase="exiting"
        label="Lead ↔ Duoduo"
        self={{ name: "Lead" }}
        peer={{ name: "Duoduo" }}
        viewOnlyLabel="This chat is view-only"
        closeLabel="Close Chat"
        scrollContentKey="4:msg-4:28"
        onClose={() => {}}
        onAnimationEnd={() => {}}
      >
        <div>Another message</div>
      </A2AExchangeSheet>,
    );
    expect(scroller.scrollTop).toBe(240);

    view.rerender(
      <A2AExchangeSheet
        phase="entering"
        label="Lead ↔ Duoduo"
        self={{ name: "Lead" }}
        peer={{ name: "Duoduo" }}
        viewOnlyLabel="This chat is view-only"
        closeLabel="Close Chat"
        scrollContentKey="4:msg-4:28"
        onClose={() => {}}
        onAnimationEnd={() => {}}
      >
        <div>Another message</div>
      </A2AExchangeSheet>,
    );
    expect(scroller.scrollTop).toBe(currentScrollHeight - clientHeight);
  } finally {
    vi.stubGlobal("requestAnimationFrame", origRaf);
    if (origScrollHeight) {
      Object.defineProperty(HTMLElement.prototype, "scrollHeight", origScrollHeight);
    } else {
      delete (HTMLElement.prototype as { scrollHeight?: number }).scrollHeight;
    }
    if (origClientHeight) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientHeight);
    } else {
      delete (HTMLElement.prototype as { clientHeight?: number }).clientHeight;
    }
  }
});
