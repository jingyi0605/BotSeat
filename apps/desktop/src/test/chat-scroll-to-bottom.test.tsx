import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import {
  ATTACH_THRESHOLD_PX,
  SCROLL_TO_BOTTOM_THRESHOLD_PX,
} from "../features/chat/useStickToBottom";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { BotSummary, ChatMessage } from "../lib/types";

const BOTS: BotSummary[] = [
  {
    id: "bot-alpha",
    dmChannelId: "chan-alpha",
    name: "Alpha",
    title: "Assistant Alpha",
    status: "idle",
    spaceType: "personal",
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    notifyLevel: "every_message",
    updatedAt: "2026-12-25T00:00:00Z",
  },
  {
    id: "bot-beta",
    dmChannelId: "chan-beta",
    name: "Beta",
    title: "Assistant Beta",
    status: "idle",
    spaceType: "personal",
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    notifyLevel: "every_message",
    updatedAt: "2026-12-25T00:00:00Z",
  },
];

function makeMessages(channelId: string, count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, idx) => ({
    id: `${channelId}-msg-${idx}`,
    channelId,
    senderKind: idx % 2 === 0 ? "user" : "bot",
    senderBotId: idx % 2 === 0 ? null : "bot-alpha",
    senderName: idx % 2 === 0 ? "Me" : "Alpha",
    content: `Message ${idx}`,
    createdAt: new Date(Date.UTC(2026, 11, 25, 0, idx)).toISOString(),
  }));
}

function mockScrollMetrics(el: HTMLElement, scrollHeight: number, clientHeight: number) {
  Object.defineProperty(el, "scrollHeight", { value: scrollHeight, configurable: true });
  Object.defineProperty(el, "clientHeight", { value: clientHeight, configurable: true });
}

describe("ChatView return-to-bottom button", () => {
  it("appears after scrolling up past the threshold, hides near the bottom, and jumps to bottom on click", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockImplementation(async (channelId) => ({
      channelId,
      messages: makeMessages(channelId, 24),
    }));

    // Disable rAF so scrollToBottom jumps deterministically in jsdom.
    const origRaf = window.requestAnimationFrame;
    vi.stubGlobal("requestAnimationFrame", undefined);

    try {
      const view = render(
        <TooltipProvider>
          <ChatView
            api={api}
            authScope="test-scroll-to-bottom"
            channelId="chan-alpha"
            channelTitle="Alpha"
            defaultBotId="bot-alpha"
            bots={BOTS}
            locale="en-US"
            enterprisePaused={false}
            isEnterprise={false}
            refreshSeq={0}
          />
        </TooltipProvider>,
      );

      await screen.findByText("Message 23");
      const stream = screen.getByTestId("chat-message-stream");
      const scrollHeight = 2000;
      const clientHeight = 500;
      const maxScrollTop = scrollHeight - clientHeight;
      mockScrollMetrics(stream, scrollHeight, clientHeight);

      // Start at the bottom: button stays hidden.
      stream.scrollTop = maxScrollTop;
      fireEvent.scroll(stream);
      expect(screen.queryByTestId("chat-scroll-to-bottom")).toBeNull();

      // Scroll up less than the show threshold: still hidden.
      stream.scrollTop = maxScrollTop - (SCROLL_TO_BOTTOM_THRESHOLD_PX - 40);
      fireEvent.scroll(stream);
      expect(screen.queryByTestId("chat-scroll-to-bottom")).toBeNull();

      // Scroll up past the threshold: button appears.
      stream.scrollTop = maxScrollTop - (SCROLL_TO_BOTTOM_THRESHOLD_PX + 80);
      fireEvent.scroll(stream);
      const button = screen.getByTestId("chat-scroll-to-bottom");
      expect(button).toBeInTheDocument();
      expect(button).toHaveAccessibleName("Scroll to bottom");

      // Scroll down slightly into the hysteresis band: button remains visible.
      stream.scrollTop = maxScrollTop - (ATTACH_THRESHOLD_PX + 40);
      fireEvent.scroll(stream);
      expect(screen.getByTestId("chat-scroll-to-bottom")).toBeInTheDocument();

      // Scroll back within the attach threshold: button hides.
      stream.scrollTop = maxScrollTop - (ATTACH_THRESHOLD_PX - 20);
      fireEvent.scroll(stream);
      expect(screen.queryByTestId("chat-scroll-to-bottom")).toBeNull();

      // Scroll up again and click the button: jumps to bottom and hides immediately.
      stream.scrollTop = 200;
      fireEvent.scroll(stream);
      fireEvent.click(screen.getByTestId("chat-scroll-to-bottom"));
      expect(stream.scrollTop).toBe(maxScrollTop);
      expect(screen.queryByTestId("chat-scroll-to-bottom")).toBeNull();

      // Scroll up again, then switch channel: button hides immediately.
      stream.scrollTop = 100;
      fireEvent.scroll(stream);
      expect(screen.getByTestId("chat-scroll-to-bottom")).toBeInTheDocument();

      view.rerender(
        <TooltipProvider>
          <ChatView
            api={api}
            authScope="test-scroll-to-bottom"
            channelId="chan-beta"
            channelTitle="Beta"
            defaultBotId="bot-beta"
            bots={BOTS}
            locale="en-US"
            enterprisePaused={false}
            isEnterprise={false}
            refreshSeq={0}
          />
        </TooltipProvider>,
      );

      await screen.findByText("Message 0");
      expect(screen.queryByTestId("chat-scroll-to-bottom")).toBeNull();
    } finally {
      vi.stubGlobal("requestAnimationFrame", origRaf);
    }
  });
});
