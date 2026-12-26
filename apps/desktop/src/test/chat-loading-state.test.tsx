import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { clearWorkspaceCacheForScope, writeCachedChannelDetail } from "../lib/workspace-cache";
import type { BotSummary, ChannelActivityRun, ChannelDetailSnapshot } from "../lib/types";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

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
    updatedAt: "2026-12-23T00:00:00Z",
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
    updatedAt: "2026-12-23T00:00:00Z",
  },
];

describe("ChatView history loading state", () => {
  const scope = "test-chat-loading-scope";

  beforeEach(() => {
    clearWorkspaceCacheForScope(scope);
  });

  it.each(["bot_dm", "group"])("keeps %s activity visible across live refreshes until the run ends", async (channelKind) => {
    const api = new DemoWorkspaceApi("personal");
    const channelId = "chan-alpha";
    const run = {
      channelId, botId: "bot-alpha", runId: "run-alpha", status: "running",
      committed: true, createdAt: "2026-12-23T00:00:00Z",
    };
    const refresh = deferred<ChannelActivityRun[]>();
    const activity = vi.spyOn(api, "getChannelActivity").mockResolvedValue([run]);
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId, messages: [] });
    const chat = (refreshSeq: number) => (
      <TooltipProvider>
        <ChatView
          api={api} channelId={channelId} channelKind={channelKind} channelTitle="Alpha"
          bots={BOTS} locale="en-US" enterprisePaused={false} isEnterprise={false}
          refreshSeq={refreshSeq}
        />
      </TooltipProvider>
    );
    const view = render(chat(0));
    const slot = await screen.findByTestId("bot-thinking-slot");
    activity.mockReturnValueOnce(refresh.promise);
    await act(async () => view.rerender(chat(1)));
    expect(slot).toHaveAttribute("data-phase", "visible");
    expect(screen.getByRole("button", { name: "Stop reply" })).toBeEnabled();

    await act(async () => refresh.reject(new Error("offline")));
    expect(screen.getByTestId("bot-thinking-slot")).toBe(slot);
    expect(slot).toHaveAttribute("data-phase", "visible");

    activity.mockResolvedValue([]);
    await act(async () => view.rerender(chat(2)));
    await waitFor(() => expect(screen.queryByTestId("bot-thinking-slot")).toBeNull());
  });

  it("shows loading animation immediately on initial open and when switching bots, never flashing empty state", async () => {
    const api = new DemoWorkspaceApi("personal");
    const alphaReq = deferred<ChannelDetailSnapshot>();
    const betaReq = deferred<ChannelDetailSnapshot>();

    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockImplementation((channelId) => {
      if (channelId === "chan-alpha") return alphaReq.promise;
      if (channelId === "chan-beta") return betaReq.promise;
      return Promise.resolve({ channelId, messages: [] });
    });

    const view = render(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope={scope}
          channelId="chan-alpha"
          channelTitle="Alpha"
          defaultBotId="bot-alpha"
          bots={BOTS}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    // Frame 1 before fetch resolves: loading skeleton + spinner shown, empty state absent
    expect(screen.getByTestId("chat-loading-state")).toBeInTheDocument();
    expect(screen.getByTestId("chat-loading-state").querySelector(".bs-spinner")).toBeTruthy();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();

    // Resolve Alpha's history with real messages
    await act(async () => {
      alphaReq.resolve({
        channelId: "chan-alpha",
        messages: [
          {
            id: "msg-alpha-1",
            channelId: "chan-alpha",
            senderKind: "bot",
            senderBotId: "bot-alpha",
            senderName: "Alpha",
            content: "Alpha 的历史消息",
            createdAt: "2026-12-23T01:00:00Z",
          },
        ],
      });
    });

    await screen.findByText("Alpha 的历史消息");
    expect(screen.queryByTestId("chat-loading-state")).toBeNull();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();

    // Switch to Beta (even with refreshSeq > 0 from SSE/reconnect):
    // must immediately show loading animation, never Alpha's messages or empty state
    view.rerender(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope={scope}
          channelId="chan-beta"
          channelTitle="Beta"
          defaultBotId="bot-beta"
          bots={BOTS}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
          refreshSeq={12}
        />
      </TooltipProvider>,
    );

    expect(screen.getByTestId("chat-loading-state")).toBeInTheDocument();
    expect(screen.queryByText("Alpha 的历史消息")).toBeNull();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();

    await act(async () => {
      betaReq.resolve({
        channelId: "chan-beta",
        messages: [
          {
            id: "msg-beta-1",
            channelId: "chan-beta",
            senderKind: "bot",
            senderBotId: "bot-beta",
            senderName: "Beta",
            content: "Beta 的历史消息",
            createdAt: "2026-12-23T02:00:00Z",
          },
        ],
      });
    });

    await screen.findByText("Beta 的历史消息");
    expect(screen.queryByTestId("chat-loading-state")).toBeNull();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();
  });

  it("only renders ChatEmptyState after server confirms zero messages, and ignores stale empty cache while loading", async () => {
    const api = new DemoWorkspaceApi("personal");
    const emptyReq = deferred<ChannelDetailSnapshot>();
    const staleCacheReq = deferred<ChannelDetailSnapshot>();

    writeCachedChannelDetail(scope, { channelId: "chan-beta", messages: [] });

    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockImplementation((channelId) => {
      if (channelId === "chan-alpha") return emptyReq.promise;
      if (channelId === "chan-beta") return staleCacheReq.promise;
      return Promise.resolve({ channelId, messages: [] });
    });

    const view = render(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope={scope}
          channelId="chan-alpha"
          channelTitle="Alpha"
          defaultBotId="bot-alpha"
          bots={BOTS}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
        />
      </TooltipProvider>,
    );

    expect(screen.getByTestId("chat-loading-state")).toBeInTheDocument();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();

    await act(async () => {
      emptyReq.resolve({ channelId: "chan-alpha", messages: [] });
    });

    await waitFor(() => {
      expect(screen.getByTestId("chat-empty-state")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("chat-loading-state")).toBeNull();

    // Switching to Beta with a stale empty cache must show loading until server responds
    view.rerender(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope={scope}
          channelId="chan-beta"
          channelTitle="Beta"
          defaultBotId="bot-beta"
          bots={BOTS}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
        />
      </TooltipProvider>,
    );

    expect(screen.getByTestId("chat-loading-state")).toBeInTheDocument();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();

    await act(async () => {
      staleCacheReq.resolve({
        channelId: "chan-beta",
        messages: [
          {
            id: "msg-beta-fresh",
            channelId: "chan-beta",
            senderKind: "bot",
            senderBotId: "bot-beta",
            senderName: "Beta",
            content: "刚刚同步回来的历史记录",
            createdAt: "2026-12-23T03:00:00Z",
          },
        ],
      });
    });

    await screen.findByText("刚刚同步回来的历史记录");
    expect(screen.queryByTestId("chat-loading-state")).toBeNull();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();
  });

  it("shows loading animation while workspace bootstrap is in flight before channelId resolves", () => {
    const api = new DemoWorkspaceApi("personal");
    render(
      <TooltipProvider>
        <ChatView
          api={api}
          authScope={scope}
          channelId={null}
          channelTitle="对话"
          bots={[]}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
          workspaceLoading
        />
      </TooltipProvider>,
    );

    expect(screen.getByTestId("chat-loading-state")).toBeInTheDocument();
    expect(screen.queryByTestId("chat-empty-state")).toBeNull();
  });
});
