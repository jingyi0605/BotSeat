import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import { MessageBubbleRow } from "../features/chat/ChatTranscript";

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
