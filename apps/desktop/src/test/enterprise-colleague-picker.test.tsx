import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import type { ChatMessage } from "../lib/types";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import { ChatView } from "../features/chat/ChatView";
import { indexColleagues, searchColleagues } from "../features/enterprise/colleagueSearch";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { apiError, delegationRow } from "./enterprise-fixtures";
import { readChatDraft, writeChatDraft } from "../lib/chat-drafts";

const people = [
  { userId: "sales-01", displayName: "张伟", jobTitle: "Sales", instanceStatus: "online" },
  { userId: "finance-02", displayName: "张伟", jobTitle: "Finance", instanceStatus: "working" },
  { userId: "guest", displayName: "张伟", memberType: "guest" },
  { userId: "blocked", displayName: "张伟", delegatable: false },
  { userId: "writer", displayName: "吕布" },
  { userId: "legal", displayName: "单明" },
];

function setup({ primary = true, enterprise = true, kind = "bot_dm", paused = false,
  messages = [] as ChatMessage[], rich = false,
  initial = "", tasks = [] as unknown[], queued = undefined as React.ComponentProps<typeof ChatView>["queuedPrompt"],
} = {}) {
  const api = new DemoWorkspaceApi(enterprise ? "enterprise" : "personal");
  const scope = crypto.randomUUID();
  if (initial) writeChatDraft(scope, "bot:primary", { text: initial });
  const directory = vi.fn(async (_url: string, _init?: RequestInit): Promise<{ members: unknown[] }> => ({ members: people }));
  const delegations = vi.fn(async (_url: string, _init?: RequestInit): Promise<{ delegations: unknown[] }> => ({ delegations: tasks }));
  const post = vi.fn(async (_url: string, _body: unknown) => ({ delegation: delegationRow({ status: "in_progress" }) }));
  Object.assign(api, {
    requestJson: (path: string, init?: RequestInit) => {
      if (init?.method === "POST") return post(path, JSON.parse(String(init.body)));
      if (path === "/api/enterprise/collab/delegations") return delegations(path, init);
      return directory(path, init);
    },
    requestRaw: vi.fn(),
  });
  const originalSend = api.sendChannelMessage.bind(api);
  const send = vi.spyOn(api, "sendChannelMessage");
  vi.spyOn(api, "getChannelActivity").mockResolvedValue([]);
  vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "dm", messages });
  const view = (authScope: string) => <TooltipProvider>
    <ChatView api={api} queuedPrompt={queued} authScope={authScope} channelId="dm" channelKind={kind} defaultBotId="primary"
      renderRichContent={rich ? (content, compact) =>
        <RichMarkdown content={content} locale="en-US" appearance="light" compact={compact} /> : undefined}
      channelTitle="Writer" locale="en-US" enterprisePaused={paused} isEnterprise={enterprise}
      bots={[{ id: "primary", isPrimary: primary, name: "Writer", status: "idle",
        spaceType: enterprise ? "enterprise" : "personal", enterpriseLifecycle: "active",
        ownershipEpoch: 1, notifyLevel: "every_message", updatedAt: "2026-12-31T00:00:00Z" }]} />
  </TooltipProvider>;
  const chat = render(view(scope));
  const input = screen.getByRole("textbox");
  const paste = (value: string) => fireEvent.paste(input, {
    clipboardData: { files: [], items: [], getData: (format: string) => format === "text/plain" ? value : "" },
  });
  const type = (value: string) => {
    if (input instanceof HTMLTextAreaElement) return fireEvent.change(input, { target: { value } });
    input.focus();
    fireEvent.keyDown(input, { key: "a", ctrlKey: true });
    return paste(value);
  };
  return { input, scope, type, paste, send, originalSend, directory, delegations, post, switchTo: (key: string) => chat.rerender(view(key)) };
}

describe("Enterprise employee picker", () => {
  it("matches Han characters, Pinyin, initials, surname pronunciation, and ü aliases", () => {
    const index = indexColleagues(people);
    const ids = (term: string) => searchColleagues(index, term).map((m) => m.userId);
    for (const term of ["张", "张伟", "zhangwei", "ZHANG WEI", "zw", "Zhāng Wěi"]) {
      expect(ids(term)).toEqual(["sales-01", "finance-02"]);
    }
    for (const term of ["lvbu", "lübu", "lubu"]) expect(ids(term)).toEqual(["writer"]);
    expect(ids("sm")).toEqual(["legal"]);
    expect(ids("finance")).toEqual(["finance-02"]);
  });

  it("shows one instance dot per colleague and keeps status out of drafts", async () => {
    const { type, scope } = setup();
    type("#");
    const options = await screen.findAllByRole("option");
    expect(options).toHaveLength(4);
    const expected = ["online", "working", "offline", "offline"];
    options.forEach((option, i) => {
      const dot = within(option).getByRole("img", { name: "Robot instance " + expected[i] });
      expect(dot).toHaveAttribute("title", "Robot instance " + expected[i]);
      expect(dot.previousElementSibling).toHaveTextContent(i < 2 ? "张伟" : i === 2 ? "吕布" : "单明");
      expect(dot.querySelector(".bs-status-pulse") !== null).toBe(i === 1);
    });
    fireEvent.mouseDown(options[2]);
    const selected = readChatDraft(scope, "bot:primary")?.colleague;
    expect(selected?.userId).toBe("writer");
    expect(selected).not.toHaveProperty("instanceStatus");
  });

  it("keeps the same avatar on the directory option and the removable recipient capsule", async () => {
    const { type, scope, input } = setup();
    type("#zw");
    const option = await screen.findByRole("option", { name: /Finance/ });
    const avatar = option.querySelector<HTMLElement>(".bs-colleague-avatar")!;
    expect(avatar).toHaveTextContent("张");
    expect(avatar.style.background).toContain("var(--avatar-");
    expect(avatar.closest(".bs-colleague-tag")).toHaveTextContent("Finance");
    fireEvent.mouseDown(option);
    const remove = screen.getByRole("button", { name: "Remove colleague" });
    const tag = remove.closest(".bs-colleague-tag")!;
    expect(tag).toHaveTextContent("张伟");
    expect(tag).toHaveTextContent("Finance");
    expect(tag.querySelector<HTMLElement>(".bs-colleague-avatar")!.style.background).toEqual(avatar.style.background);
    expect(readChatDraft(scope, "bot:primary")?.colleague?.userId).toBe("finance-02");
    fireEvent.click(remove);
    expect(input).toHaveFocus();
    expect(input.querySelector(".bs-colleague-tag")).toBeNull();
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
  });

  it("keeps long names and duplicate roles identifiable when the capsule truncates", async () => {
    const { type, directory } = setup();
    const displayName = "Marie Alexandra Theresa de la Cruz";
    directory.mockResolvedValueOnce({ members: ["member-22222222", "member-33333333"].map((userId) => ({
      userId, displayName, department: "Business development", jobTitle: "Account manager",
    })) });
    type("#marie");
    const selected = await screen.findByRole("option", { name: /33333333/ });
    fireEvent.click(selected);
    const capsule = screen.getByRole("button", { name: "Remove colleague" }).closest(".bs-colleague-tag")!;
    expect(capsule).toHaveAttribute("title", displayName + " · Business development / Account manager · 33333333 · member-33333333");
    expect(capsule.querySelector(".bs-colleague-avatar")).toHaveTextContent("M");
    expect(capsule.querySelector(".bs-colleague-position")).toHaveClass("truncate");
  });

  it("refreshes the open picker without clearing the search and stops on dismissal", async () => {
    const { type, input, directory } = setup();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      await act(async () => type("#zw"));
      expect(screen.getByTitle("Robot instance working")).toBeVisible();
      directory.mockResolvedValueOnce({ members: people.map(m =>
        m.userId === "finance-02" ? { ...m, instanceStatus: "offline" } : m) });
      await act(async () => vi.advanceTimersByTimeAsync(15_000));
      expect(screen.getByTitle("Robot instance offline")).toBeVisible();
      expect(screen.queryByTitle("Robot instance working")).toBeNull();
      expect(input.textContent).toBe("#zw");
      fireEvent.keyDown(input, { key: "Escape" });
      await act(async () => vi.advanceTimersByTimeAsync(30_000));
      expect(directory).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("formats department and job title, and reserves ID suffixes for indistinguishable rows", () => {
    const index = indexColleagues([
      { userId: "a", displayName: "李宁", department: " 研发部 ", jobTitle: " 工程师 " },
      { userId: "b", displayName: "李宁", department: "运营部", jobTitle: "工程师" },
      { userId: "c", displayName: "Lee", department: "Sales" },
      { userId: "d", displayName: "Sam", jobTitle: "Designer" },
      { userId: "e", displayName: "Sam", jobTitle: "Designer" },
      { userId: "f", displayName: "Alex", jobTitle: "", department: null },
    ]);
    expect(searchColleagues(index, "ln").map((m) => m.description)).toEqual(["研发部 / 工程师", "运营部 / 工程师"]);
    expect(searchColleagues(index, "研发部").map((m) => m.userId)).toEqual(["a"]);
    expect(searchColleagues(index, "Lee")[0].description).toBe("Sales");
    expect(searchColleagues(index, "Sam").map((m) => m.description)).toEqual(["Designer · d", "Designer · e"]);
    expect(searchColleagues(index, "Alex")[0].description).toBe("");
  });

  it("keeps search outside the scroll area and lets the user filter, clear and choose from the field", async () => {
    const { input, type, directory, send } = setup();
    input.focus();
    type("请#ZW");
    const picker = screen.getByTestId("composer-mention-popover");
    const results = screen.getByRole("listbox");
    const field = screen.getByRole("searchbox");
    expect(picker).toHaveClass("bs-colleague-picker");
    expect(picker).not.toHaveClass("bs-glass-overlay");
    expect(results).toHaveClass("bs-mention-results");
    expect(results).not.toContainElement(field);
    expect(field).toHaveValue("ZW");
    await act(async () => field.focus());
    expect(await screen.findAllByRole("option")).toHaveLength(2);
    fireEvent.keyDown(field, { key: "ArrowLeft" });
    fireEvent.change(field, { target: { value: "finance" } });
    const option = screen.getByRole("option");
    expect(option).toHaveTextContent("Finance");
    expect(option).not.toHaveTextContent("finance-02");
    expect(field).toHaveAttribute("aria-activedescendant", option.id);
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(field).toHaveValue("");
    expect(screen.getAllByRole("option")).toHaveLength(4);
    expect(screen.getAllByText("No department or job title listed")).toHaveLength(2);
    fireEvent.change(field, { target: { value: "lvbu" } });
    fireEvent.keyDown(field, { key: "Enter" });
    expect(input).toHaveTextContent("请");
    expect(within(input).getByText("吕布")).toBeVisible();
    expect(screen.queryByRole("searchbox")).toBeNull();
    expect(send).not.toHaveBeenCalled();
    expect(directory).toHaveBeenCalledOnce();
  });

  it("scrolls only the result rows when keyboard navigation wraps to the end", async () => {
    const { input, type } = setup();
    type("#");
    const options = await screen.findAllByRole("option");
    const picker = screen.getByTestId("composer-mention-popover");
    const list = screen.getByRole("listbox");
    // Simulate a short viewport. The DOM test environment has no layout engine.
    Object.defineProperty(list, "clientHeight", { value: 96 });
    options.forEach((option, i) => Object.defineProperties(option, {
      offsetTop: { value: 48 * i }, offsetHeight: { value: 48 },
    }));
    fireEvent.keyDown(input, { key: "ArrowUp" });
    expect(list.scrollTop).toBe(96);
    expect(picker.scrollTop).toBe(0);
    expect(list).not.toContainElement(screen.getByRole("searchbox"));
    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(list.scrollTop).toBe(0);
  });

  it("keeps the draft and returns focus to the composer on Escape from the search field", async () => {
    const { input, type, send } = setup();
    type("#zw");
    const field = screen.getByRole("searchbox");
    await act(async () => field.focus());
    fireEvent.change(field, { target: { value: "unknown" } });
    fireEvent.keyDown(field, { key: "Enter" });
    expect(send).not.toHaveBeenCalled();
    fireEvent.keyDown(field, { key: "Escape" });
    expect(screen.queryByRole("searchbox")).toBeNull();
    expect(input).toHaveFocus();
    expect(input.textContent).toBe("#zw");
  });

  it("keeps duplicate names separate, handles IME, and sends the chosen ID through the durable queue", async () => {
    const { scope, type, paste, input, directory, send } = setup();
    type("请#");
    expect(await screen.findAllByRole("option")).toHaveLength(4);
    type("请#zw");
    expect(screen.getAllByRole("option")).toHaveLength(2);
    expect(screen.getByRole("option", { name: /Sales/ })).toBeVisible();
    expect(screen.getByRole("option", { name: /Finance/ })).toBeVisible();
    fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
    expect(input.textContent).toBe("请#zw");
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(input.firstChild?.textContent).toBe("请");
    expect(within(input).getByText("张伟")).toBeVisible();
    expect(input).not.toHaveTextContent("#张伟");
    expect(readChatDraft(scope, "bot:primary")?.colleague?.userId).toBe("finance-02");
    expect(directory).toHaveBeenCalledOnce();
    expect(directory).toHaveBeenCalledWith("/api/enterprise/collab/directory?forDelegation=true", expect.anything());
    expect(send).not.toHaveBeenCalled();
    paste("核对报表");
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(send).toHaveBeenCalledWith("dm", "请#张伟 核对报表", null,
      expect.objectContaining({ delegationRecipientId: "finance-02" })));
  });

  it("preserves selected identity across draft switches and drops it on edits or removal", async () => {
    const { type, input, scope, switchTo } = setup();
    type("#zhangwei");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Finance/ }));
    expect(within(input).getByText("张伟")).toBeVisible();
    await act(async () => switchTo(scope + "-other"));
    expect(input.textContent).toBe("");
    expect(screen.queryByText(/Finance/)).toBeNull();
    await act(async () => switchTo(scope));
    expect(screen.getByText(/Finance/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Remove colleague" }));
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
    type("#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Sales/ }));
    type("#张伟明 核对报表");
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
  });

  it("replaces a selection and unbinds an ID if the name becomes a URL fragment", async () => {
    const { type, input, scope, paste } = setup();
    type("#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Sales/ }));
    paste("#sm");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /单明/ }));
    expect(within(input).getByText("单明")).toBeVisible();
    expect(readChatDraft(scope, "bot:primary")?.colleague?.userId).toBe("legal");
    type("https://example.org/#单明 ");
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
  });

  it("prevents sending while picking and closes on caret movement", async () => {
    const { type, input, send } = setup();
    type("#zw");
    await screen.findByRole("option", { name: /Finance/ });
    fireEvent.submit(input.closest("form")!);
    expect(send).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "ArrowLeft" });
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it.each([{ primary: false }, { enterprise: false }, { kind: "group" }, { kind: "bot_side_chat" }, { paused: true }])(
    "does not fetch the enterprise directory outside an active enterprise primary DM %j", async (settings) => {
      const { directory, delegations, type } = setup(settings);
      await act(async () => type("#zw"));
      expect(screen.queryByRole("listbox")).toBeNull();
      expect(directory).not.toHaveBeenCalled();
      expect(delegations).not.toHaveBeenCalled();
    },
  );

  it("does not submit a failed lookup, interfere with @, or open on URL fragments", async () => {
    const { type, directory, input, send } = setup();
    type("https://example.org/#zw");
    expect(directory).not.toHaveBeenCalled();
    directory.mockRejectedValueOnce(new Error("offline"));
    type("#zw");
    expect(await screen.findByText(/load colleagues/)).toBeVisible();
    fireEvent.keyDown(input, { key: "Enter" });
    expect(send).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    type("@Writer");
    fireEvent.keyDown(input, { key: "Tab" });
    expect(input.textContent).toBe("@Writer ");
    expect(directory).toHaveBeenCalledOnce();
  });

  it("sends a structured ID to the employee instance without changing the message text", async () => {
    const fetchImpl = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) =>
      Response.json({ id: "m", senderKind: "user", content: "#张伟 核对报表" }));
    const api = new HttpWorkspaceApi({ baseUrl: "http://localhost", getToken: () => null, fetchImpl });
    await api.sendChannelMessage("dm", "#张伟 核对报表", null, { delegationRecipientId: "finance-02" });
    const body = JSON.parse(String(fetchImpl.mock.calls[0][1]?.body));
    expect(body.content).toBe("#张伟 核对报表");
    expect(body.metadata.delegationRecipientId).toBe("finance-02");
  });
});

describe("Delegation shortcuts in #", () => {
  const inbound = delegationRow({ sender_user_id: "finance-02", status: "accepted" });
  const outbound = delegationRow({
    id: "d-2", direction: "outbound", status: "delivered", recipient_user_id: "writer",
    updated_at: "2026-12-21T08:00:00Z", acceptance_lock_version: 6,
    payload: { title: "Audit", delivery: { summaryText: "Checked 10 records" } },
  });

  it("shows local work before the directory arrives and then fills in the name", async () => {
    const { type, directory, delegations } = setup();
    let resolveDirectory!: (page: { members: unknown[] }) => void;
    directory.mockReturnValueOnce(new Promise((resolve) => { resolveDirectory = resolve; }));
    delegations.mockResolvedValue({ delegations: [inbound] });
    type("#");
    const task = await screen.findByRole("option", { name: /Prepare report/ });
    expect(task).toHaveTextContent("finance-02");
    await act(async () => resolveDirectory({ members: people }));
    expect(screen.getAllByRole("option")).toHaveLength(5);
    expect(task).toHaveTextContent("张伟");
  });

  it("sorts open delegations above colleagues and matches titles and counterpart Pinyin locally", async () => {
    const { type, delegations } = setup();
    const hidden = ["paused_policy", "revoked_aborted", "rejected", "cancelled", "verified_accepted", "unknown"]
      .map((status) => delegationRow({ id: status, status }));
    delegations.mockResolvedValue({ delegations: [inbound, ...hidden, outbound] });
    type("#");
    const options = await screen.findAllByRole("option");
    expect(options).toHaveLength(6);
    expect(options[0]).toHaveTextContent(/Audit.*Delivered.*吕布.*Sent/);
    expect(options[1]).toHaveTextContent(/Prepare report.*Accepted.*张伟.*Finance.*Received/);
    expect(options[2]).toHaveTextContent("Sales");
    const field = screen.getByRole("searchbox");
    fireEvent.change(field, { target: { value: "audit" } });
    expect(screen.getByRole("option")).toHaveTextContent("Audit");
    fireEvent.change(field, { target: { value: "zw" } });
    expect(screen.getAllByRole("option")).toHaveLength(3);
    expect(screen.getAllByRole("option")[0]).toHaveTextContent("Prepare report");
    expect(delegations).toHaveBeenCalledOnce();
  });

  it.each([
    ["Reply with progress", "progress", "in_progress"],
    ["Deliver", "deliver", "rework_requested"],
  ])("keeps the private draft out of %s and posts only to the selected ID", async (action, route, status) => {
    const { input, type, delegations, send, post } = setup();
    delegations.mockResolvedValue({ delegations: [{ ...inbound, status }] });
    type("private draft #report");
    await screen.findByRole("option", { name: /Prepare report/ });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(post).not.toHaveBeenCalled();
    const modal = within(await screen.findByRole("dialog"));
    const field = modal.getByRole("textbox");
    expect(field).toHaveValue("");
    expect(field).toHaveFocus();
    const button = modal.getByRole("button", { name: action });
    expect(button).toBeDisabled();
    fireEvent.change(field, { target: { value: "  Shared text  " } });
    fireEvent.click(button);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(post).toHaveBeenCalledOnce();
    expect(post).toHaveBeenCalledWith("/api/enterprise/collab/delegations/d-1/" + route, route === "progress"
      ? { summaryText: "Shared text" }
      : { summaryText: "Shared text", needsVerification: false, authorizedEvidenceRefs: [], uncoveredGaps: [] });
    expect(input.textContent).toBe("private draft ");
    expect(send).not.toHaveBeenCalled();
  });

  it("accepts a pending request before enabling a reply and drops the dialog on account switch", async () => {
    const { type, delegations, post, switchTo } = setup();
    delegations.mockResolvedValue({ delegations: [delegationRow()] });
    post.mockResolvedValue({ delegation: inbound });
    type("#");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Prepare report/ }));
    expect(screen.queryByRole("button", { name: "Deliver" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Accept" }));
    expect(await screen.findByRole("button", { name: "Reply with progress" })).toBeDisabled();
    expect(post).toHaveBeenCalledWith("/api/enterprise/collab/delegations/d-1/decision", { decision: "accept" });
    await act(async () => switchTo("other"));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows the delivered summary, submits rework against its lock and refreshes on conflict", async () => {
    const { type, delegations, post } = setup();
    delegations.mockResolvedValueOnce({ delegations: [outbound] })
      .mockResolvedValue({ delegations: [{ ...outbound, status: "verified_accepted" }] });
    post.mockRejectedValueOnce(apiError(409, "delegation_late_receipt_rejected"));
    type("#");
    fireEvent.click(await screen.findByRole("option", { name: /Audit/ }));
    const modal = within(await screen.findByRole("dialog"));
    expect(modal.getByText("Checked 10 records")).toBeVisible();
    expect(modal.queryByRole("button", { name: "Deliver" })).toBeNull();
    fireEvent.click(modal.getByRole("button", { name: "Request rework" }));
    fireEvent.change(modal.getByRole("textbox"), { target: { value: "Include July" } });
    fireEvent.click(modal.getAllByRole("button", { name: "Request rework" }).at(-1)!);
    expect(await modal.findByText("Verified")).toBeVisible();
    expect(post).toHaveBeenCalledWith("/api/enterprise/collab/delegations/d-2/acceptance", {
      decision: "rework", expectedAcceptanceLockVersion: 6, feedback: "Include July",
    });
    expect(modal.queryByRole("button", { name: "Accept delivery" })).toBeNull();
  });

  it("offers an ID-bound chat follow-up for work I sent, even when the directory fails", async () => {
    const { input, type, directory, delegations, post, send } = setup();
    directory.mockRejectedValueOnce(new Error("directory offline"));
    delegations.mockResolvedValue({ delegations: [{ ...outbound, status: "in_progress" }] });
    type("Please check #audit");
    fireEvent.click(await screen.findByRole("option", { name: /Audit/ }));
    fireEvent.click(screen.getByRole("button", { name: "Handle in chat" }));
    expect(input.firstChild?.textContent).toBe("Please check ");
    expect(await within(input).findByText("Audit")).toBeVisible();
    expect(within(input).getByText("In progress")).toBeVisible();
    expect(input).not.toHaveTextContent("d-2");
    expect(post).not.toHaveBeenCalled();
    expect(send).not.toHaveBeenCalled();
  });

  it("still lets me choose a colleague when the delegation list fails", async () => {
    const { input, type, delegations } = setup();
    delegations.mockRejectedValueOnce(new Error("offline"));
    type("#lvbu");
    fireEvent.click(await screen.findByRole("option", { name: /吕布/ }));
    expect(within(input).getByText("吕布")).toBeVisible();
  });
});

describe("Inline enterprise composer", () => {
  const taskId = "01a2cb29-80d6-746e-80e3-bf860447a348";
  const prompt = "请查看企业委派 " + taskId + " 的最新情况，帮我处理。";
  const task = delegationRow({ id: taskId, status: "accepted", payload: { title: "研发进度汇总" } });

  it("displays a restored task and a selected colleague in the sentence and sends their exact references", async () => {
    const { input, paste, send, scope } = setup({ initial: "先处理 " + prompt + "\n然后请", tasks: [task] });
    expect(await within(input).findByText("研发进度汇总")).toBeVisible();
    expect(input).not.toHaveTextContent(taskId);
    expect(within(input).getByText("Accepted")).toBeVisible();
    input.focus();
    paste("#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Finance/ }));
    paste("确认预算");
    expect(input.querySelectorAll(".bs-inline-tag")).toHaveLength(2);
    expect(input.querySelector(".bs-colleague-avatar")).toHaveTextContent("张");
    expect(input).not.toHaveTextContent("#张伟");
    expect(input.lastChild?.textContent).toBe("确认预算");
    expect(readChatDraft(scope, "bot:primary")?.text).toBe("先处理 " + prompt + "\n然后请#张伟 确认预算");
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229, isComposing: true });
    expect(send).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(send).toHaveBeenCalledWith("dm", "先处理 " + prompt + "\n然后请#张伟 确认预算",
      null, expect.objectContaining({ delegationRecipientId: "finance-02" })));
    expect(input.querySelector(".bs-inline-tag")).toBeNull();
  });

  it("inserts an avatar inside a directory prompt and removes it without removing the adjacent text", async () => {
    const { input, scope } = setup({ queued: {
      id: 1, text: "请帮我向 #张伟 发起委派", colleague: { userId: "sales-01", displayName: "张伟", description: "Sales" },
    } });
    const name = await within(input).findByText("张伟");
    const tag = name.closest(".bs-inline-tag");
    expect(tag?.previousSibling?.textContent).toBe("请帮我向 ");
    expect(tag?.nextSibling?.textContent).toBe("发起委派");
    fireEvent.click(within(input).getByRole("button", { name: "Remove colleague" }));
    expect(input.textContent).toBe("请帮我向 发起委派");
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
  });

  it("keeps text on both sides when inserting a person at the caret", async () => {
    const { input, paste, scope } = setup({ initial: "请 确认日期" });
    input.focus();
    await act(async () => {
      const range = document.createRange();
      range.setStart(input.firstChild!, 1);
      range.collapse(true);
      const selection = window.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      document.dispatchEvent(new Event("selectionchange"));
    });
    paste("#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Sales/ }));
    const tag = within(input).getByText("张伟").closest(".bs-inline-tag");
    expect(tag?.previousSibling?.textContent).toBe("请");
    expect(tag?.nextSibling?.textContent).toContain("确认日期");
    expect(readChatDraft(scope, "bot:primary")?.colleague?.userId).toBe("sales-01");
  });

  it("removes a task as one unit without disturbing other draft text", async () => {
    const { input, scope, send } = setup({ initial: "Before " + prompt + " after", tasks: [task] });
    const remove = await within(input).findByRole("button", { name: "Remove delegation" });
    fireEvent.click(remove);
    expect(input.textContent).toBe("Before after");
    expect(readChatDraft(scope, "bot:primary")?.text).toBe("Before after");
    expect(send).not.toHaveBeenCalled();
  });

  it("uses a single backspace for a person and never binds pasted plain text by display name", async () => {
    const { input, type, scope, paste } = setup();
    type("请#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Finance/ }));
    fireEvent.keyDown(input, { key: "Backspace" });
    expect(input.textContent).toBe("请");
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
    paste("#张伟 继续");
    expect(input.querySelector(".bs-inline-tag")).toBeNull();
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
  });

  it("retains the person while inserting a newline and typing on the next line", async () => {
    const { input, type, paste, scope, send } = setup();
    type("请#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Finance/ }));
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true, keyCode: 13 });
    paste("核对");
    expect(readChatDraft(scope, "bot:primary")).toMatchObject({
      text: "请#张伟 \n核对", colleague: { userId: "finance-02" },
    });
    expect(send).not.toHaveBeenCalled();
  });

  it("does not pass a removed recipient to a plain-text replacement of the same name", async () => {
    const { input, type, scope, send } = setup();
    type("请#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Sales/ }));
    type("请#张伟 确认");
    expect(input.querySelector(".bs-colleague-tag")).toBeNull();
    expect(readChatDraft(scope, "bot:primary")?.colleague).toBeUndefined();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(send).toHaveBeenCalledOnce());
    expect(send.mock.calls[0][3]).not.toHaveProperty("delegationRecipientId");
  });

  it("keeps ordinary IDs editable and unformatted", async () => {
    const { input, delegations } = setup({ initial: "Look up " + taskId });
    await act(async () => {});
    expect(input.textContent).toBe("Look up " + taskId);
    expect(delegations).not.toHaveBeenCalled();
  });
});

describe("Sent delegation references", () => {
  const taskId = "01a2cb29-80d6-746e-80e3-bf860447a348";
  const prompt = "请查看企业委派 " + taskId + " 的最新情况，帮我处理。";
  const task = delegationRow({ id: taskId, status: "accepted", payload: { title: "研发进度汇总" } });
  function message(id: string, content: string, recipient?: string): ChatMessage {
    return {
      id, channelId: "dm", senderKind: "user", senderName: "Me", content,
      createdAt: "2026-12-31T09:07:00Z", metadata: recipient ? { delegationRecipientId: recipient } : {},
    };
  }

  it("renders both inline references in saved bubbles, preserving the message and rich text", async () => {
    const content = "请#张伟 **核对** " + prompt + "\n[详情](https://example.com)";
    const messages = [
      message("first", content, "finance-02"),
      message("second", "#张伟 Check the latest status of enterprise delegation " + taskId + " and help me handle it.", "sales-01"),
    ];
    const { directory, delegations, input } = setup({ messages, tasks: [task], initial: prompt, rich: true });
    const first = await screen.findByTestId("chat-message-first");
    const bubble = first.querySelector<HTMLElement>('.bs-message-bubble[data-role="user"]')!;
    expect(await within(bubble).findByText("Finance")).toBeVisible();
    expect(await within(bubble).findByText("研发进度汇总")).toBeVisible();
    expect(bubble.querySelectorAll(".bs-inline-tag")).toHaveLength(2);
    expect(bubble.querySelector(".bs-colleague-avatar")).toHaveTextContent("张");
    expect(bubble.querySelector(".bs-inline-task")).toHaveTextContent("Accepted");
    expect(bubble.querySelector("strong")).toHaveTextContent("核对");
    expect(within(bubble).getByRole("link")).toHaveAttribute("href", "https://example.com");
    expect(bubble).not.toHaveTextContent("#张伟");
    expect(bubble).not.toHaveTextContent(taskId);
    expect(bubble.querySelector("button")).toBeNull();
    const second = screen.getByTestId("chat-message-second");
    expect(second.querySelector(".bs-colleague-position")).toHaveTextContent("Sales");
    expect(second.querySelector(".bs-inline-task")).toHaveTextContent("研发进度汇总");
    expect(within(input).getByRole("button", { name: "Remove delegation" })).toBeVisible();
    expect(directory).toHaveBeenCalledOnce();
    expect(delegations).toHaveBeenCalledOnce();
    expect(messages[0].content).toBe(content);
  });

  it("retains the selected avatar from pending through delivery while the directory is unavailable", async () => {
    const { input, type, paste, send, originalSend, directory } = setup();
    type("#zw");
    fireEvent.mouseDown(await screen.findByRole("option", { name: /Finance/ }));
    const avatar = input.querySelector<HTMLElement>(".bs-colleague-avatar")!.style.background;
    paste("询问研发项目进度");
    directory.mockRejectedValue(new Error("offline"));
    let deliver!: () => void;
    send.mockImplementationOnce(async (...args) => {
      await new Promise<void>((resolve) => { deliver = resolve; });
      return originalSend(...args);
    });
    fireEvent.keyDown(input, { key: "Enter" });
    const pending = await screen.findByTestId(/^chat-pending-(?!spinner)/);
    expect(pending.querySelector(".bs-colleague-tag")).toHaveTextContent("Finance");
    await waitFor(() => expect(send).toHaveBeenCalledOnce());
    await act(async () => deliver());
    const saved = await screen.findByTestId(/^chat-message-msg-/);
    expect(saved.querySelector<HTMLElement>(".bs-colleague-avatar")!.style.background).toBe(avatar);
    expect(saved).toHaveTextContent("询问研发项目进度");
    expect(saved).not.toHaveTextContent("#张伟");
    expect(saved.querySelector(".bs-colleague-remove")).toBeNull();
    expect(send).toHaveBeenCalledOnce();
  });

  it("never guesses an identity or converts code, bare IDs or assistant text", async () => {
    const messages: ChatMessage[] = [
      message("plain", "#张伟 " + taskId),
      message("wrong", "#张伟 继续", "writer"),
      message("code", "`" + prompt + "`"),
      { ...message("bot", "#张伟 " + prompt, "finance-02"), senderKind: "bot", senderBotId: "primary" },
    ];
    const { directory } = setup({ messages, tasks: [task] });
    await screen.findByTestId("chat-message-plain");
    await waitFor(() => expect(directory).toHaveBeenCalledOnce());
    for (const { id } of messages) {
      expect(screen.getByTestId("chat-message-" + id).querySelector(".bs-inline-tag")).toBeNull();
    }
    expect(screen.getByTestId("chat-message-code").querySelector("code")).toHaveTextContent(prompt);
  });

  it.each([{ primary: false }, { enterprise: false }, { paused: true }, { kind: "group" }])(
    "does not resolve enterprise mentions outside an active primary DM %o", async (options) => {
      const content = "#张伟 " + prompt;
      const { directory, delegations } = setup({ ...options, messages: [message("plain", content, "finance-02")] });
      expect(await screen.findByTestId("chat-message-plain")).toHaveTextContent(content);
      expect(directory).not.toHaveBeenCalled();
      expect(delegations).not.toHaveBeenCalled();
    },
  );
});
