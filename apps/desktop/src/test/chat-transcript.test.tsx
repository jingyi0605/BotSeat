import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { A2AExchangeSheet, MessageBubbleRow } from "../features/chat/ChatTranscript";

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

it("keeps the avatar in the bubble gutter for bot-to-bot exchanges", () => {
  const { container } = render(
    <MessageBubbleRow
      from="assistant"
      gutter={{ kind: "exchange", name: "Atlas" }}
      groupPosition="single"
      bubble="Hello"
    />,
  );
  expect(container.querySelector("[data-message-agent-gutter] .bs-chat-avatar")).toBeInTheDocument();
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
