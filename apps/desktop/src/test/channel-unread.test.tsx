import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import type { EventStreamCallbacks, EventStreamOptions } from "../lib/event-stream";
import type { ChannelUnread } from "../lib/types";
import { useChannelUnread } from "../stores/channel-unread";
import { WorkspaceProvider, useWorkspace } from "../stores/workspace";

const streams: EventStreamCallbacks[] = [];
vi.mock("../lib/event-stream", () => ({
  EventStreamClient: class {
    constructor(options: EventStreamOptions) { streams.push(options.callbacks); }
    start() {}
    stop() {}
    updateCursor() {}
    nudgeReconnect() {}
  },
}));

const state = { count: 4, throughSequence: "22", throughNotificationSequence: "9007199254740993" };
let channels: Record<string, ChannelUnread>;
const api = {
  getClientBootstrap: async () => ({
    cursor: "10", bots: [], channels: [{ id: "dm" }], latestMessages: [], activeRuns: [],
    workspace: { userId: "owner" },
  }),
  getActivityPanel: async () => null,
  getSettingsWorkspace: async () => ({ notifications: { enabled: false } }),
  getChannelUnread: vi.fn(async () => channels),
  getChannelDetail: async () => ({
    channelId: "dm",
    messages: [{ id: "reply", channelId: "dm", sequence: 22, senderKind: "bot",
      senderName: "Bot", content: "Hello", createdAt: "2026-12-25T10:00:00Z" }],
  }),
  markChannelRead: vi.fn(async () => { channels = {}; }),
};
const session = { mode: "live", authScope: "test-unread" };
vi.mock("../stores/auth", () => ({ useAuth: () => ({ api, session }) }));

function Client({ name, chat = false }: { name: string; chat?: boolean }) {
  const workspace = useWorkspace();
  return (
    <>
      <output data-testid={name}>{workspace.unreadByChannel.dm ?? 0}</output>
      {chat && workspace.snapshot && (
        <TooltipProvider>
          <ChatView
            api={api as unknown as WorkspaceApi}
            channelId="dm"
            channelTitle="Conversation"
            bots={[]}
            enterprisePaused={false}
            isEnterprise={false}
            unread={workspace.serverUnread?.dm}
            onChannelRead={workspace.refreshUnread}
          />
        </TooltipProvider>
      )}
    </>
  );
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  streams.length = 0;
});

it("syncs two clients on focus, server read events, message replay and reconnect", async () => {
  channels = { dm: state };
  const focus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
  render(
    <>
      <WorkspaceProvider><Client name="web" chat /></WorkspaceProvider>
      <WorkspaceProvider><Client name="desktop" /></WorkspaceProvider>
    </>,
  );
  await screen.findByTestId("chat-message-reply");
  const badge = async (name: string, count: number) =>
    waitFor(() => expect(screen.getByTestId(name)).toHaveTextContent(String(count)));
  await badge("web", 4);
  await badge("desktop", 4);
  expect(api.markChannelRead).not.toHaveBeenCalled();
  focus.mockReturnValue(true);
  fireEvent.focus(window);
  await badge("web", 0);
  expect(api.markChannelRead).toHaveBeenCalledExactlyOnceWith("dm", "22", "9007199254740993");
  const desktop = streams[1]!;
  const event = { sequence: "11", payload: { channelId: "dm" }, createdAt: "2026-12-25T10:01:00Z" };
  act(() => desktop.onEvents([{ ...event, topic: "channel.read" }]));
  await badge("desktop", 0);
  channels = { dm: { ...state, count: 1 } };
  const reply = { ...event, sequence: "12", topic: "channel.message.created" };
  act(() => desktop.onEvents([reply, reply]));
  await badge("desktop", 1);
  channels = {};
  act(() => {
    desktop.onTransportChange?.("sse");
    desktop.onTransportChange?.("disconnected");
    desktop.onTransportChange?.("sse");
  });
  await badge("desktop", 0);
});

it("does not acknowledge a reply missing from this client's history", async () => {
  channels = { dm: { ...state, throughSequence: "23" } };
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  render(<WorkspaceProvider><Client name="web" chat /></WorkspaceProvider>);
  await screen.findByTestId("chat-message-reply");
  await waitFor(() => expect(screen.getByTestId("web")).toHaveTextContent("4"));
  fireEvent.focus(window);
  expect(api.markChannelRead).not.toHaveBeenCalled();
});

it("coalesces reads in flight and discards responses from the previous space", async () => {
  function pending() {
    let resolve!: (channels: Record<string, ChannelUnread>) => void;
    const promise = new Promise<Record<string, ChannelUnread>>((done) => { resolve = done; });
    return { promise, resolve };
  }
  const first = pending();
  const second = pending();
  const load = vi.fn(async () => ({}))
    .mockImplementationOnce(() => first.promise)
    .mockImplementationOnce(() => second.promise);
  const client = { getChannelUnread: load } as unknown as WorkspaceApi;
  const { result, rerender } = renderHook((scope) => useChannelUnread(client, scope), {
    initialProps: "personal",
  });
  act(() => {
    result.current.refreshUnread();
    result.current.refreshUnread();
    result.current.refreshUnread();
  });
  expect(load).toHaveBeenCalledTimes(1);
  await act(async () => first.resolve({ dm: state }));
  expect(load).toHaveBeenCalledTimes(2);
  rerender("enterprise");
  await act(async () => result.current.refreshUnread());
  await act(async () => second.resolve({ dm: state }));
  expect(result.current.channels).toEqual({});
});

it("uses the compact endpoint and preserves both decimal cursors on the wire", async () => {
  const fetchImpl = vi.fn<typeof fetch>(async () => Response.json({ unreadByChannel: { dm: state } }));
  const http = new HttpWorkspaceApi({ baseUrl: "https://test.invalid", getToken: () => null, fetchImpl });
  expect(await http.getChannelUnread()).toEqual({ dm: state });
  expect(fetchImpl.mock.calls[0]?.[0]).toBe("https://test.invalid/api/v0/notification-state?unreadOnly=true");
  await http.markChannelRead("dm", state.throughSequence, state.throughNotificationSequence);
  const [url, init] = fetchImpl.mock.calls[1]!;
  expect(url).toBe("https://test.invalid/api/v0/channels/dm/read");
  expect(init?.method).toBe("POST");
  expect(JSON.parse(String(init?.body))).toEqual({
    throughSequence: "22", throughNotificationSequence: "9007199254740993",
  });
});
