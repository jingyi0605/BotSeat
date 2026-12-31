import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { ChatView } from "../features/chat/ChatView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DelegationChatCard } from "../features/enterprise/DelegationChatCard";
import { EnterpriseCenterModal } from "../features/enterprise/EnterpriseCenterModal";
import { T, apiError, delegationRow, fakeEnterpriseApi } from "./enterprise-fixtures";

const draft = {
  state: "pending",
  proposal: { action: "send", title: "Report", text: "Check the totals", riskLevel: "medium" },
  recipient: { userId: "peer", displayName: "Ana", department: "Finance", jobTitle: "Analyst" },
  scope: { allowedResources: [], maxForwardDepth: 0xffff_ffff },
};

const path = "/api/enterprise/collab/chat/local-id";
function card(data: unknown, paused = false) {
  const { api, calls } = fakeEnterpriseApi({ ["POST " + path]: { state: "confirmed" } });
  const onReply = vi.fn();
  const refresh = vi.fn();
  render(<TooltipProvider>
    <DelegationChatCard api={api} messageId="local-id" data={data} locale="en-US"
      paused={paused} onReply={onReply} refresh={refresh} />
  </TooltipProvider>);
  return { api, calls, onReply, refresh };
}

describe("Employee delegation in primary chat", () => {
  it("opens the primary chat with an editable prompt for new and existing work", async () => {
    const { api, calls } = fakeEnterpriseApi({
      "GET /api/enterprise/collab/delegations": { delegations: [delegationRow()] },
      "GET /api/enterprise/collab/directory": {
        members: [{ userId: "peer", displayName: "Ana", memberType: "member", delegatable: true }],
      },
    });
    const open = vi.fn();
    render(<TooltipProvider>
      <EnterpriseCenterModal open onOpenChange={() => {}} isEnterprise locale="en-US"
        bots={[{ id: "other" }, { id: "primary", isPrimary: true }] as never}
        enterprisePaused={false} api={api} refreshSeq={0} onOpenBot={open} />
    </TooltipProvider>);
    fireEvent.click(await screen.findByRole("button", { name: T("chatDelegate") }));
    expect(open).toHaveBeenCalledWith("primary", T("chatPrompt"));
    fireEvent.click(await screen.findByRole("button", { name: T("chatFollowUp") }));
    expect(open).toHaveBeenCalledWith("primary", expect.stringContaining("d-1"));
    fireEvent.click(screen.getByTestId("enterprise-tab-directory"));
    const row = await screen.findByTestId("member-peer");
    fireEvent.click(row.querySelector("button")!);
    expect(open).toHaveBeenCalledWith("primary", expect.stringContaining("#Ana"),
      expect.objectContaining({ userId: "peer", displayName: "Ana" }));
    expect(calls.every((call) => call.method === "GET")).toBe(true);
  });

  it("renders the card in primary chat and never offers it in a personal space", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const channelId = "chat-primary";
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({
      channelId,
      messages: [{
        channelId, id: "local-id", senderKind: "bot", senderBotId: "primary", senderName: "Writer",
        content: "Review the proposed action", createdAt: "2026-12-30T12:00:00Z",
        metadata: { delegationChat: draft },
      }],
    });
    const view = (enterprise: boolean) => <TooltipProvider>
      <ChatView api={api} channelId={channelId} channelTitle="Writer" channelKind="bot_dm"
        defaultBotId="primary" bots={[]} locale="en-US" enterprisePaused={false} isEnterprise={enterprise} />
    </TooltipProvider>;
    const chat = render(view(true));
    expect(await screen.findByRole("button", { name: T("sendDelegation") })).toBeVisible();
    await act(async () => chat.rerender(view(false)));
    expect(screen.queryByRole("button", { name: T("sendDelegation") })).toBeNull();
  });

  it("keeps the complete proposal, scope and actions in a compact draft", () => {
    const text = "Verify the quarterly report.\nInclude the original totals and corrections.";
    card({ ...draft, proposal: { ...draft.proposal, text, riskLevel: "high" } });
    const record = screen.getByRole("region", { name: "Report" });
    const header = record.querySelector("header")!;
    expect(within(header).getByRole("heading", { name: "Report" })).toBeVisible();
    expect(within(header).getByText(T("chatDraft"))).toBeVisible();
    expect(within(record).getByRole("textbox", { name: T("delegationInstructions") })).toHaveValue(text);
    expect(record).not.toHaveTextContent(T("risk"));
    expect(record).not.toHaveTextContent("No extra resource access");
    expect(record).not.toHaveTextContent(T("scopeResources"));
    expect(record).not.toHaveTextContent(T("maxForwardDepth"));
    const footer = within(record.querySelector("footer")!);
    expect(footer.queryByText(/30 min|latest draft/i)).toBeNull();
    expect(footer.queryByRole("combobox")).toBeNull();
    expect(footer.getAllByRole("button")).toHaveLength(1);
    expect(footer.getByRole("button", { name: T("sendDelegation") })).toHaveAttribute("data-size", "xs");
  });

  it("allows revision without writing, then confirms only the stored draft once", async () => {
    const { calls, onReply, refresh } = card(draft);
    const tag = screen.getByTitle("Ana · Finance / Analyst · peer");
    expect(tag).toHaveClass("bs-colleague-tag");
    expect(within(tag).getByText("Ana")).toBeVisible();
    expect(within(tag).getByText("Finance / Analyst")).toBeVisible();
    expect(tag).not.toHaveTextContent("#peer");
    expect(tag.querySelector(".bs-colleague-avatar")).toHaveTextContent("A");
    expect(screen.getByDisplayValue("Check the totals")).toBeVisible();
    expect(screen.queryByRole("combobox", { name: T("risk") })).toBeNull();
    screen.getByDisplayValue("Check the totals").focus();
    expect(screen.queryByRole("button", { name: T("chatRestore") })).toBeNull();
    expect(onReply).not.toHaveBeenCalled();
    expect(calls).toHaveLength(0);
    const confirm = screen.getByRole("button", { name: T("sendDelegation") });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    const result = await screen.findByText(T("chatConfirmed"));
    expect(result.closest("header")).toBeVisible();
    expect(result.closest("section")?.querySelector("footer")).toBeNull();
    expect(calls).toEqual([{ method: "POST", path, body: { confirm: true } }]);
    expect(refresh).toHaveBeenCalledOnce();
    expect(screen.queryByRole("button", { name: T("sendDelegation") })).toBeNull();
  });

  it("edits the outgoing title and body inline, only sending on explicit confirmation", async () => {
    const { calls, onReply } = card(draft);
    const title = screen.getByRole("textbox", { name: T("delegationTitle") });
    const text = screen.getByRole("textbox", { name: T("delegationInstructions") });
    const confirm = screen.getByRole("button", { name: T("sendDelegation") });
    fireEvent.change(title, { target: { value: "  " } });
    expect(confirm).toBeDisabled();
    fireEvent.change(title, { target: { value: "New title" } });
    fireEvent.change(text, { target: { value: "" } });
    expect(confirm).toBeDisabled();
    fireEvent.change(text, { target: { value: "New text\nMore detail" } });
    fireEvent.keyDown(text, { key: "Enter" });
    fireEvent.blur(text);
    expect(calls).toEqual([]);
    expect(onReply).not.toHaveBeenCalled();
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    expect(await screen.findByText(T("chatConfirmed"))).toBeVisible();
    expect(calls).toEqual([{ method: "POST", path, body: {
      confirm: true, edits: { title: "New title", text: "New text\nMore detail" },
    } }]);
    expect(screen.getByRole("heading", { name: "New title" })).toBeVisible();
    expect(screen.getByText(/New text/)).toBeVisible();
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("shows restore only while the title or body differs and resets both without sending", () => {
    const { calls } = card(draft);
    const title = screen.getByDisplayValue("Report");
    const text = screen.getByDisplayValue("Check the totals");
    const restore = () => screen.queryByRole("button", { name: T("chatRestore") });
    expect(restore()).toBeNull();
    fireEvent.change(text, { target: { value: "Unsaved" } });
    expect(restore()).toBeVisible();
    fireEvent.change(text, { target: { value: "Check the totals" } });
    expect(restore()).toBeNull();
    fireEvent.change(title, { target: { value: "Updated title" } });
    expect(restore()).toBeEnabled();
    fireEvent.change(text, { target: { value: "Updated instructions" } });
    expect(screen.getAllByRole("button")).toHaveLength(2);
    fireEvent.click(restore()!);
    expect(title).toHaveValue("Report");
    expect(text).toHaveValue("Check the totals");
    expect(restore()).toBeNull();
    expect(calls).toHaveLength(0);
  });

  it("keeps the scope of a pending old draft read-only and submits only the revised text", async () => {
    const { calls } = card({ ...draft, scope: { projectId: "north", allowedResources: ["table A"], maxForwardDepth: 0 } });
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(screen.queryByText(/Max forward depth/)).toBeNull();
    expect(screen.getByText(T("scopeResources") + " · table A")).toBeVisible();
    expect(screen.getByText(/north/)).toBeVisible();
    fireEvent.change(screen.getByDisplayValue("Check the totals"), { target: { value: "Revised" } });
    expect(calls).toEqual([]);
    fireEvent.click(screen.getByRole("button", { name: T("sendDelegation") }));
    expect(await screen.findByText(T("chatConfirmed"))).toBeVisible();
    expect(calls[0].body).toEqual({ confirm: true, edits: { text: "Revised" } });
  });

  it("never displays a numeric limit on an unbounded forward", async () => {
    const { calls } = card({ ...draft, proposal: { action: "forward", text: "Please take this" }, task: "Report" });
    const record = screen.getByRole("region", { name: "Report" });
    expect(record).not.toHaveTextContent(T("maxForwardDepth"));
    expect(record).not.toHaveTextContent("4294967295");
    expect(screen.queryByRole("combobox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: T("forward") }));
    expect(await screen.findByText(T("chatConfirmed"))).toBeVisible();
    expect(calls[0].body).toEqual({ confirm: true });
  });

  it("still displays previously discarded cards as read-only history", () => {
    card({ ...draft, state: "discarded" });
    expect(screen.getByText(T("chatDiscarded"))).toBeVisible();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("keeps original instructions read-only and edits only the outgoing delivery", async () => {
    const { calls } = card({ state: "pending", task: "Report", instructions: "Original request",
      proposal: { action: "deliver", text: "First draft" } });
    expect(screen.getAllByRole("textbox")).toHaveLength(1);
    expect(screen.getByText(/Original request/)).toBeVisible();
    fireEvent.change(screen.getByDisplayValue("First draft"), { target: { value: "Final text" } });
    fireEvent.click(screen.getByRole("button", { name: T("deliver") }));
    expect(await screen.findByText(T("chatConfirmed"))).toBeVisible();
    expect(calls[0].body).toEqual({ confirm: true, edits: { text: "Final text" } });
  });

  it("keeps the draft on a legacy instance and never falls back to the original", async () => {
    const { api } = card(draft);
    const request = vi.mocked(api.requestJson!).mockRejectedValueOnce(apiError(422, "http_422"));
    fireEvent.change(screen.getByDisplayValue("Check the totals"), { target: { value: "Edited" } });
    fireEvent.click(screen.getByRole("button", { name: T("sendDelegation") }));
    expect(await screen.findByText(T("chatUpgradeToEdit"))).toBeVisible();
    expect(screen.getByDisplayValue("Edited")).toBeEnabled();
    expect(request).toHaveBeenCalledOnce();
  });

  it("only adds a short account ID to distinguish matching names and positions", () => {
    const { api } = fakeEnterpriseApi({});
    const contacts = new Map([["peer", { userId: "peer", displayName: "Ana", description: "Finance / Analyst · peer", ambiguous: true }]]);
    render(<TooltipProvider><DelegationChatCard api={api} data={draft} messageId="duplicate"
      locale="en-US" contacts={contacts} paused={false} onReply={vi.fn()} refresh={vi.fn()} /></TooltipProvider>);
    expect(screen.getByText("#peer")).toBeVisible();
  });

  it("shows the instructions and effective scope with only the acceptance action", async () => {
    const { calls } = card({
      state: "pending", task: "Forecast", instructions: "Check amounts",
      proposal: { action: "accept" }, scope: { projectId: "north", allowedResources: ["table A"], maxForwardDepth: 2 },
    });
    expect(screen.getByText(/Check amounts/)).toBeVisible();
    expect(screen.getByText(/north/)).toBeVisible();
    expect(screen.getByText(/table A/)).toBeVisible();
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(screen.getByText(T("maxForwardDepth") + " · 2")).toBeVisible();
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: T("accept") }));
    expect(await screen.findByText(T("chatConfirmed"))).toBeVisible();
    expect(screen.getByRole("region", { name: "Forecast" }).querySelector("footer")).toBeNull();
    expect(calls).toEqual([{ method: "POST", path, body: { confirm: true } }]);
  });

  it("blocks all actions while the enterprise session is paused", () => {
    const { calls } = card(draft, true);
    for (const button of screen.getAllByRole("button")) expect(button).toBeDisabled();
    for (const input of screen.getAllByRole("textbox")) expect(input).toBeDisabled();
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(calls).toHaveLength(0);
  });

  it("shows the employee name for multiple updates with one lookup scoped to the active conversation", async () => {
    const peer = "7666dfd4-dc17-4898-ae58-f46029eebecc";
    const api = new DemoWorkspaceApi("enterprise");
    const directory = vi.fn().mockResolvedValue({ members: [
      { userId: peer, displayName: "张明远", department: "研发部", jobTitle: "副总裁" },
    ] });
    Object.assign(api, { requestJson: directory });
    vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({
      channelId: "dm",
      messages: ["Forecast", "Quarterly review"].map((task, idx) => ({
        id: "record-" + idx, channelId: "dm", senderKind: "bot" as const, senderBotId: "primary", senderName: "Writer",
        content: "Delegation notice", createdAt: "2026-12-30T12:00:00Z",
        metadata: { delegationChat: {
          state: "notice", task, status: "accepted", counterpart: peer,
          direction: idx === 0 ? "inbound" : "outbound", instructions: "Check amounts",
        } },
      })),
    });
    const view = (paused: boolean) => <TooltipProvider>
      <ChatView api={api} authScope="cards" channelId="dm" channelTitle="Writer" channelKind="bot_dm"
        defaultBotId="primary" bots={[{ id: "primary", name: "Writer", isPrimary: true }] as never}
        locale="en-US" enterprisePaused={paused} isEnterprise />
    </TooltipProvider>;
    const chat = render(view(false));
    await waitFor(() => expect(screen.getAllByText("张明远")).toHaveLength(2));
    expect(directory).toHaveBeenCalledOnce();
    expect(directory).toHaveBeenCalledWith("/api/enterprise/collab/directory?forDelegation=true",
      expect.objectContaining({ method: "GET" }));
    const received = within(screen.getByRole("region", { name: "Forecast" }));
    expect(received.getByText("From")).toBeVisible();
    expect(received.getByText("研发部 / 副总裁")).toBeVisible();
    expect(received.getByText("Accepted")).toBeVisible();
    expect(screen.getByRole("region", { name: "Quarterly review" })).toHaveTextContent("To");
    expect(screen.queryByText(peer)).toBeNull();
    await act(async () => chat.rerender(view(true)));
    expect(screen.queryByText("张明远")).toBeNull();
    expect(directory).toHaveBeenCalledOnce();
  });

  it("shortens an unresolved ID and keeps the exact identity available without exposing a raw UUID in the body", () => {
    const id = "7666dfd4-dc17-4898-ae58-f46029eebecc";
    card({ state: "notice", status: "accepted", task: "Budget", counterpart: id, direction: "inbound" });
    const record = screen.getByRole("region", { name: "Budget" });
    expect(record).toHaveClass("bs-delegation-record");
    expect(record).not.toHaveTextContent(id);
    expect(within(record).getByTitle(id)).toHaveTextContent("#29eebecc");
  });

  it("displays an incoming update and starts a reply without submitting", () => {
    const { onReply, calls } = card({
      state: "notice", status: "rework_requested", task: "Report",
      feedback: "Add receipts", delivery: { summaryText: "Totals ready" },
    });
    expect(screen.getByText(/Add receipts/)).toBeVisible();
    expect(screen.getByText(/Totals ready/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: T("chatFollowUp") }));
    expect(onReply).toHaveBeenCalledOnce();
    expect(calls).toHaveLength(0);
  });
});
