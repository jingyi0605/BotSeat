import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { AutoAcceptPanel } from "../features/enterprise/AutoAcceptPanel";
import { ChannelsPanel } from "../features/enterprise/ChannelsPanel";
import { createEnterpriseClient } from "../features/enterprise/client";
import { DirectoryPanel } from "../features/enterprise/DirectoryPanel";
import { entTranslate } from "../i18n/enterprise";
import { T, apiError, fakeEnterpriseApi, type RouteHandler } from "./enterprise-fixtures";

const t = (k: Parameters<typeof entTranslate>[1], v?: Record<string, string | number>) => entTranslate("en-US", k, v);
const C = "/api/enterprise/collab";

function wrap(node: React.ReactNode) {
  render(<TooltipProvider>{node}</TooltipProvider>);
}

describe("DirectoryPanel", () => {
  const members = {
    members: [
      { userId: "carol", displayName: "Carol", memberType: "member", delegatable: true, title: "Designer", instanceStatus: "working", botId: "secret-bot", instanceUrl: "https://hub.invalid" },
      { userId: "guest-1", displayName: "Visitor", memberType: "guest", delegatable: true },
    ],
  };

  it("lists colleagues, disables delegation to guests and never renders bot or instance fields", async () => {
    const fake = fakeEnterpriseApi({ [`GET ${C}/directory`]: members });
    const onDelegate = vi.fn();
    wrap(<DirectoryPanel client={createEnterpriseClient(fake.api)!} t={t} paused={false} onDelegate={onDelegate} />);
    const carol = await screen.findByTestId("member-carol");
    expect(carol).toHaveTextContent("Designer");
    expect(within(carol).getByTitle(T("instanceWorking"))).toBeVisible();
    expect(carol.textContent).not.toMatch(/secret-bot|hub\.invalid/);
    fireEvent.click(within(carol).getByRole("button", { name: T("delegateToThem") }));
    expect(onDelegate).toHaveBeenCalledWith("carol");
    const guest = screen.getByTestId("member-guest-1");
    expect(within(guest).getByRole("button", { name: T("delegateToThem") })).toBeDisabled();
    expect(guest).toHaveTextContent(T("guestCannotDelegate"));
    expect(within(guest).queryByRole("img")).toBeNull();
  });

  it("debounces the search and sends it as the q parameter", async () => {
    const fake = fakeEnterpriseApi({ [`GET ${C}/directory`]: members });
    wrap(<DirectoryPanel client={createEnterpriseClient(fake.api)!} t={t} paused={false} onDelegate={() => {}} />);
    await screen.findByTestId("member-carol");
    fireEvent.change(screen.getByLabelText(T("searchColleagues")), { target: { value: "ca" } });
    fireEvent.change(screen.getByLabelText(T("searchColleagues")), { target: { value: "car" } });
    await waitFor(() => expect(fake.find("GET", `${C}/directory?q=car`)).toHaveLength(1), { timeout: 2000 });
    expect(fake.find("GET", `${C}/directory?q=ca`).filter((c) => c.path.endsWith("q=ca"))).toHaveLength(0);
  });

  it("disables delegation while paused", async () => {
    const fake = fakeEnterpriseApi({ [`GET ${C}/directory`]: members });
    wrap(<DirectoryPanel client={createEnterpriseClient(fake.api)!} t={t} paused onDelegate={() => {}} />);
    const carol = await screen.findByTestId("member-carol");
    expect(within(carol).getByTitle(T("instanceOffline"))).toBeVisible();
    expect(within(carol).getByRole("button", { name: T("delegateToThem") })).toBeDisabled();
  });
});

describe("ChannelsPanel", () => {
  const binding = (over: Record<string, unknown> = {}) => ({
    id: "b1", name: "general", channel_id: "local-1", hub_channel_id: "hub-c1", after_sequence: 0, member_role: "member", permissions: { canPost: true }, ...over,
  });

  function mount(routes: Record<string, RouteHandler | unknown>, paused = false) {
    const fake = fakeEnterpriseApi(routes);
    wrap(<ChannelsPanel client={createEnterpriseClient(fake.api)!} t={t} locale="en-US" paused={paused} />);
    return fake;
  }

  it("shows channel names from the hub and opens a room with its messages", async () => {
    mount({
      [`GET ${C}/channels`]: { channels: [binding()] },
      [`GET ${C}/channels/hub-c1/messages`]: { binding: { after_sequence: 2 }, messages: [{ id: "m1", sequence: 1, content: "hello team", senderUserId: "alice" }, { id: "m2", sequence: 2, content: "welcome", senderUserId: "bob" }] },
    });
    fireEvent.click(await screen.findByTestId("channel-hub-c1"));
    const room = await screen.findByTestId("enterprise-channel-room");
    expect(await within(room).findByText("hello team")).toBeVisible();
    expect(within(room).getByText("welcome")).toBeVisible();
  });

  it("replays history from sequence 0 on entry and never skips messages after sending", async () => {
    let call = 0;
    const { find } = mount({
      [`GET ${C}/channels`]: { channels: [binding()] },
      [`GET ${C}/channels/hub-c1/messages?afterSequence=0`]: () => {
        call += 1;
        return { messages: [{ id: "m1", sequence: 1, content: "old" }, { id: "m2", sequence: 2, content: "someone else" }] };
      },
      [`GET ${C}/channels/hub-c1/messages?afterSequence=2`]: { messages: [] },
      [`POST ${C}/channels/hub-c1/messages`]: { id: "m9", sequence: 5 },
    });
    fireEvent.click(await screen.findByTestId("channel-hub-c1"));
    const room = await screen.findByTestId("enterprise-channel-room");
    expect(await within(room).findByText("old")).toBeVisible();
    expect(call).toBe(1);
    fireEvent.change(within(room).getByLabelText(T("messagePlaceholder")), { target: { value: "mine" } });
    fireEvent.click(within(room).getByRole("button", { name: T("send") }));
    await within(room).findByText("mine");
    fireEvent.click(within(room).getByRole("button", { name: T("refresh") }));
    await waitFor(() => expect(find("GET", `${C}/channels/hub-c1/messages?afterSequence=2`).length).toBeGreaterThan(0));
    expect(find("GET", `${C}/channels/hub-c1/messages?afterSequence=5`)).toHaveLength(0);
  });

  it("sends a message with a client request id and appends it once", async () => {
    const { find } = mount({
      [`GET ${C}/channels`]: { channels: [binding()] },
      [`GET ${C}/channels/hub-c1/messages`]: { messages: [] },
      [`POST ${C}/channels/hub-c1/messages`]: { id: "m9", sequence: 3 },
    });
    fireEvent.click(await screen.findByTestId("channel-hub-c1"));
    const room = await screen.findByTestId("enterprise-channel-room");
    fireEvent.change(await within(room).findByLabelText(T("messagePlaceholder")), { target: { value: "ship it" } });
    fireEvent.click(within(room).getByRole("button", { name: T("send") }));
    await waitFor(() => expect(find("POST", `${C}/channels/hub-c1/messages`)).toHaveLength(1));
    const body = find("POST", `${C}/channels/hub-c1/messages`)[0].body as Record<string, unknown>;
    expect(body.content).toBe("ship it");
    expect(typeof body.clientRequestId).toBe("string");
    expect(await within(room).findByText("ship it")).toBeVisible();
    expect(within(room).getAllByText("ship it")).toHaveLength(1);
  });

  it("is read-only for revoked channels", async () => {
    mount({
      [`GET ${C}/channels`]: { channels: [binding({ permissions: { revoked: true } })] },
      [`GET ${C}/channels/hub-c1/messages`]: { messages: [] },
    });
    fireEvent.click(await screen.findByTestId("channel-hub-c1"));
    const room = await screen.findByTestId("enterprise-channel-room");
    expect(await within(room).findByText(T("channelRevoked"))).toBeVisible();
    expect(within(room).queryByLabelText(T("messagePlaceholder"))).toBeNull();
  });

  it("keeps showing an outbound privacy refusal without losing the draft", async () => {
    mount({
      [`GET ${C}/channels`]: { channels: [binding()] },
      [`GET ${C}/channels/hub-c1/messages`]: { messages: [] },
      [`POST ${C}/channels/hub-c1/messages`]: () => {
        throw apiError(400, "outbound_privacy_violation");
      },
    });
    fireEvent.click(await screen.findByTestId("channel-hub-c1"));
    const room = await screen.findByTestId("enterprise-channel-room");
    const input = await within(room).findByLabelText(T("messagePlaceholder"));
    fireEvent.change(input, { target: { value: "secret stuff" } });
    fireEvent.click(within(room).getByRole("button", { name: T("send") }));
    expect(await within(room).findByRole("alert")).toHaveTextContent(T("errPrivacy"));
    expect(input).toHaveValue("secret stuff");
  });
});

describe("AutoAcceptPanel", () => {
  const rule = {
    id: "r1", name: "Trusted teammates", allowed_sender_user_ids: ["alice"], allowed_project_ids: [], max_risk_level: "low",
    enabled: true, match_count: 4, last_matched_at: null, expires_at: null,
  };

  function mount(routes: Record<string, RouteHandler | unknown>, paused = false) {
    const fake = fakeEnterpriseApi({
      [`GET ${C}/auto-accept-rules`]: { rules: [rule] },
      "GET /api/enterprise/projects": {
        projects: [
          { projectId: "proj-1", enterpriseId: "ent-1", name: "Alpha Project", status: "ACTIVE", participation: "member" },
        ],
      },
      ...routes,
    });
    wrap(<AutoAcceptPanel client={createEnterpriseClient(fake.api)!} t={t} locale="en-US" bots={[]} paused={paused} />);
    return fake;
  }

  it("shows rules as low-risk only with match counts", async () => {
    mount({});
    const card = await screen.findByTestId("rule-r1");
    expect(card).toHaveTextContent("Trusted teammates");
    expect(card).toHaveTextContent(T("riskOnlyLow"));
    expect(card).toHaveTextContent("alice");
    expect(card).toHaveTextContent(`${T("matchCount")}: 4`);
  });

  it("creates a rule that is always low risk", async () => {
    const { find } = mount({ [`POST ${C}/auto-accept-rules`]: { rule: { ...rule, id: "r2", name: "New" } } });
    await screen.findByTestId("rule-r1");
    fireEvent.click(screen.getByRole("button", { name: T("newRule") }));
    const dialog = await screen.findByRole("dialog");
    const save = within(dialog).getByRole("button", { name: T("save") });
    expect(save).toBeDisabled();
    fireEvent.change(within(dialog).getByLabelText(T("ruleName")), { target: { value: "New" } });
    fireEvent.change(within(dialog).getByLabelText(T("allowedSendersHint")), { target: { value: "bob, carol" } });
    fireEvent.click(save);
    await waitFor(() => expect(find("POST", `${C}/auto-accept-rules`)).toHaveLength(1));
    expect(find("POST", `${C}/auto-accept-rules`)[0].body).toMatchObject({
      name: "New",
      allowedSenderUserIds: ["bob", "carol"],
      allowedProjectIds: [],
      maxRiskLevel: "low",
      enabled: true,
    });
  });

  it("keeps the form and explains when enterprise policy forbids auto-accept", async () => {
    mount({
      [`POST ${C}/auto-accept-rules`]: () => {
        throw apiError(403, "enterprise_auto_accept_disabled");
      },
    });
    await screen.findByTestId("rule-r1");
    fireEvent.click(screen.getByRole("button", { name: T("newRule") }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.change(within(dialog).getByLabelText(T("ruleName")), { target: { value: "Keep me" } });
    fireEvent.click(within(dialog).getByRole("button", { name: T("save") }));
    expect(await within(dialog).findByText(T("errAutoAcceptDisabled"))).toBeVisible();
    expect(within(dialog).getByLabelText(T("ruleName"))).toHaveValue("Keep me");
  });

  it("round-trips an expiry date through the local calendar day without drifting", async () => {
    const expiresAt = new Date(2026, 11, 31, 23, 59, 59).toISOString();
    const { find } = mount({
      [`GET ${C}/auto-accept-rules`]: { rules: [{ ...rule, expires_at: expiresAt }] },
      [`PUT ${C}/auto-accept-rules/r1`]: { rule: { ...rule, expires_at: expiresAt } },
    });
    const card = await screen.findByTestId("rule-r1");
    fireEvent.click(within(card).getByRole("button", { name: T("edit") }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByLabelText(T("expiresOptional"))).toHaveValue("2026-12-31");
    fireEvent.click(within(dialog).getByRole("button", { name: T("save") }));
    await waitFor(() => expect(find("PUT", `${C}/auto-accept-rules/r1`)).toHaveLength(1));
    const sent = (find("PUT", `${C}/auto-accept-rules/r1`)[0].body as { expiresAt: string }).expiresAt;
    expect(new Date(sent).getTime()).toBe(new Date(expiresAt).getTime());
  });

  it("toggles enabled with a full PUT body", async () => {
    const { find } = mount({ [`PUT ${C}/auto-accept-rules/r1`]: { rule: { ...rule, enabled: false } } });
    const card = await screen.findByTestId("rule-r1");
    fireEvent.click(within(card).getByRole("switch", { name: new RegExp(`${T("enabled")}: Trusted teammates`) }));
    await waitFor(() => expect(find("PUT", `${C}/auto-accept-rules/r1`)).toHaveLength(1));
    expect(find("PUT", `${C}/auto-accept-rules/r1`)[0].body).toMatchObject({
      name: "Trusted teammates",
      allowedSenderUserIds: ["alice"],
      maxRiskLevel: "low",
      enabled: false,
    });
  });

  it("confirms before deleting", async () => {
    const { find } = mount({ [`DELETE ${C}/auto-accept-rules/r1`]: { deleted: true } });
    const card = await screen.findByTestId("rule-r1");
    fireEvent.click(within(card).getByRole("button", { name: `${T("delete")}: Trusted teammates` }));
    expect(find("DELETE", `${C}/auto-accept-rules/r1`)).toHaveLength(0);
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: T("delete") }));
    await waitFor(() => expect(find("DELETE", `${C}/auto-accept-rules/r1`)).toHaveLength(1));
  });

  it("disables all writes while paused", async () => {
    mount({}, true);
    const card = await screen.findByTestId("rule-r1");
    expect(screen.getByRole("button", { name: T("newRule") })).toBeDisabled();
    expect(within(card).getByRole("button", { name: T("edit") })).toBeDisabled();
    expect(within(card).getByRole("switch")).toBeDisabled();
  });
});
