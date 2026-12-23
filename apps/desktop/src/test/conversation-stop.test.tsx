import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { conversationTargets } from "../features/chat/ConversationStop";
import { collapseA2ATimeline } from "../features/chat/transcript";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { ChannelActivityRun, ChatStopResult } from "../lib/types";

const run: ChannelActivityRun = {
  channelId: "chat", botId: "atlas", runId: "r1", status: "running",
  createdAt: "2026-12-23T00:00:00Z",
};
const queued = { ...run, runId: "queued", status: "queued" };
const bot = (api: DemoWorkspaceApi, channelKind = "bot_dm", channelId = "chat") => (
  <TooltipProvider>
    <ChatView
      api={api} channelId={channelId} channelKind={channelKind} channelTitle="Atlas"
      bots={[]} locale="en-US" enterprisePaused={false} isEnterprise={false}
    />
  </TooltipProvider>
);
const stopButton = () => screen.findByRole("button", { name: "Stop reply" });

describe("Conversation stop", () => {
  it("selects the newest running reply in the channel, excluding projected and scheduled work", () => {
    const runs = [
      queued, { ...run, origin: "routine" }, { ...run, routine: true },
      { ...run, origin: "voice_digest_silent", runId: "silent", createdAt: "2026-12-23T00:00:02Z" },
      { ...run, origin: "voice_background", runId: "voice", createdAt: "2026-12-23T00:00:03Z" },
      { ...run, origin: "subagent" }, { ...run, channelId: "agent_dm" },
    ];
    expect(conversationTargets(runs, "chat").current).toBeUndefined();
    const newer = { ...run, runId: "r2", createdAt: "2026-12-23T00:00:01Z" };
    expect(conversationTargets([...runs, newer, run], "chat")).toEqual({
      current: "r2", running: ["r2", "r1"], expected: ["queued", "r2", "r1"],
    });
  });

  it("prioritizes drafts, blocks repeat cancellation and isolates pending stops by channel", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getChannelActivity").mockImplementation(async (channelId) =>
      [{ ...run, channelId, runId: channelId }]);
    let resolve!: (result: ChatStopResult) => void;
    const cancel = vi.spyOn(api, "cancelRun").mockReturnValue(new Promise((done) => { resolve = done; }));
    const view = render(bot(api));
    await stopButton();
    const input = screen.getByRole("textbox");
    fireEvent.change(input, { target: { value: "more" } });
    expect(screen.getByRole("button", { name: "Send message" })).toBeEnabled();
    fireEvent.change(input, { target: { value: "" } });
    fireEvent.click(await stopButton());
    expect(screen.getByRole("button", { name: "Stopping…" })).toBeDisabled();
    expect(cancel).toHaveBeenCalledWith("chat");
    view.rerender(bot(api, "bot_dm", "other"));
    expect(await stopButton()).toBeEnabled();
    resolve({ status: "cancelled", backgroundWorkPending: true });
    await waitFor(() => expect(screen.queryByText(/background tasks/)).toBeNull());
    expect(cancel).toHaveBeenCalledTimes(1);
  });

  it.each(["current", "all"])("routes group choice %s to the original targets", async (choice) => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([run, queued]);
    const cancel = vi.spyOn(api, "cancelRun").mockResolvedValue({ status: "cancelled" });
    const round = vi.spyOn(api, "stopChannelRound").mockResolvedValue({ stale: true });
    render(bot(api, "group"));
    fireEvent.keyDown(await stopButton(), { key: "Enter" });
    const label = choice === "all" ? "Stop all bots in this round" : "Stop current bot";
    const option = await screen.findByRole("menuitem", { name: label });
    await act(async () => { fireEvent.click(option); });
    if (choice === "all") {
      expect(round).toHaveBeenCalledWith("chat", ["r1", "queued"]);
      expect(cancel).not.toHaveBeenCalled();
      expect(screen.queryByText("Stopped by you")).toBeNull();
    } else {
      expect(cancel).toHaveBeenCalledWith("r1");
      expect(round).not.toHaveBeenCalled();
    }
  });

  it("retries the same run after a transport failure and reloads confirmed stop history", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getChannelActivity").mockResolvedValueOnce([run]).mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail")
      .mockResolvedValueOnce({ channelId: "chat", messages: [] })
      .mockResolvedValue({ channelId: "chat", messages: [], stoppedAt: [run.createdAt] });
    const cancel = vi.spyOn(api, "cancelRun").mockRejectedValueOnce(new Error("503"))
      .mockResolvedValue({ status: "cancelled", backgroundWorkPending: true });
    render(bot(api));
    fireEvent.click(await stopButton());
    fireEvent.click(await screen.findByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Stopped by you")).toBeVisible();
    expect(screen.getByText(/background tasks/)).toBeVisible();
    expect(cancel.mock.calls).toEqual([["r1"], ["r1"]]);
  });

  it("collapses multiple stops only when no message separates them", () => {
    const entries = collapseA2ATimeline([{
      id: "m", channelId: "chat", senderKind: "user", senderName: "Me",
      createdAt: "2026-12-23T00:00:01Z", content: "again",
    }], [run.createdAt, "2026-12-23T00:00:02Z", run.createdAt]);
    expect(entries.map((entry) => entry.type)).toEqual(["stopped", "message", "stopped"]);
  });

  it("sends POST requests with encoded identifiers and expected run IDs", async () => {
    const fetchImpl = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) =>
      Response.json({ ok: true }));
    const api = new HttpWorkspaceApi({ baseUrl: "http://localhost", getToken: () => null, fetchImpl });
    await api.cancelRun("r/1");
    await api.stopChannelRound("c/1", ["r1"]);
    expect(fetchImpl.mock.calls[0][0].toString()).toContain("/api/v0/runs/r%2F1/cancel");
    expect(fetchImpl.mock.calls[1][0].toString()).toContain("/api/v0/channels/c%2F1/round/stop");
    expect(fetchImpl.mock.calls[1][1]).toMatchObject({
      method: "POST", body: JSON.stringify({ expectedRunIds: ["r1"] }),
    });
  });

  it("switches to Stop immediately when the user sends a message and cancels once the run appears", async () => {
    const api = new DemoWorkspaceApi("personal");
    let currentRuns: ChannelActivityRun[] = [];
    vi.spyOn(api, "getChannelActivity").mockImplementation(async () => currentRuns);
    const realSend = api.sendChannelMessage.bind(api);
    let resolveSend: (() => void) | null = null;
    vi.spyOn(api, "sendChannelMessage").mockImplementation(
      (channelId, content, replyToId, options) =>
        new Promise((resolve, reject) => {
          resolveSend = () => {
            realSend(channelId, content, replyToId, options).then(resolve, reject);
          };
        }),
    );
    const cancel = vi.spyOn(api, "cancelRun").mockImplementation(async () => {
      currentRuns = [];
      return { status: "cancelled" };
    });

    render(bot(api, "bot_dm", "chat"));
    const input = await screen.findByRole("textbox");
    expect(screen.getByRole("button", { name: "Send message" })).toBeDisabled();

    fireEvent.change(input, { target: { value: "Create two more" } });
    fireEvent.keyDown(input, { key: "Enter" });

    // Stop button appears immediately on submit while sendChannelMessage is still in flight.
    const earlyStop = screen.getByRole("button", { name: "Stop reply" });
    expect(earlyStop).toBeEnabled();

    // Clicking Stop before delivery/run creation enters pending state and cancels once the run arrives.
    fireEvent.click(earlyStop);
    expect(screen.getByRole("button", { name: "Stopping…" })).toBeDisabled();

    await waitFor(() => expect(resolveSend).not.toBeNull());
    currentRuns = [run];
    resolveSend!();

    await waitFor(() => expect(cancel).toHaveBeenCalledWith("r1"));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Send message" })).toBeInTheDocument(),
    );
  });

  it("stops the whole round in a group chat when clicked early right after sending", async () => {
    const api = new DemoWorkspaceApi("personal");
    let currentRuns: ChannelActivityRun[] = [];
    vi.spyOn(api, "getChannelActivity").mockImplementation(async () => currentRuns);
    const realSend = api.sendChannelMessage.bind(api);
    let resolveSend: (() => void) | null = null;
    vi.spyOn(api, "sendChannelMessage").mockImplementation(
      (channelId, content, replyToId, options) =>
        new Promise((resolve, reject) => {
          resolveSend = () => {
            realSend(channelId, content, replyToId, options).then(resolve, reject);
          };
        }),
    );
    const round = vi.spyOn(api, "stopChannelRound").mockImplementation(async () => {
      currentRuns = [];
      return { status: "cancelled", stoppedRunIds: ["r1", "queued"] };
    });

    render(bot(api, "group", "chat"));
    const input = await screen.findByRole("textbox");
    fireEvent.change(input, { target: { value: "Group task" } });
    fireEvent.keyDown(input, { key: "Enter" });

    const earlyStop = screen.getByRole("button", { name: "Stop reply" });
    fireEvent.click(earlyStop);
    expect(screen.getByRole("button", { name: "Stopping…" })).toBeDisabled();

    await waitFor(() => expect(resolveSend).not.toBeNull());
    currentRuns = [run, queued];
    resolveSend!();

    await waitFor(() => expect(round).toHaveBeenCalledWith("chat", ["r1", "queued"]));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Send message" })).toBeInTheDocument(),
    );
  });

  it("reverts from Stop back to Send if an in-flight message fails to deliver", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "sendChannelMessage").mockRejectedValue(new Error("Network offline"));

    render(bot(api, "bot_dm", "chat"));
    const input = await screen.findByRole("textbox");
    fireEvent.change(input, { target: { value: "Offline message" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(screen.getByRole("button", { name: "Stop reply" })).toBeEnabled();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Send message" })).toBeInTheDocument(),
    );
  });
});
