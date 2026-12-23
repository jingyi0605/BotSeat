import { fireEvent, render, screen, within } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

async function openGroup(api: DemoWorkspaceApi) {
  const { bots } = await api.getClientBootstrap();
  render(
    <TooltipProvider>
      <ChatView
        api={api}
        channelId="chan-warroom"
        channelKind="group"
        channelTitle="War room"
        bots={bots}
        locale="en-US"
        enterprisePaused={false}
        isEnterprise={false}
      />
    </TooltipProvider>,
  );
  return screen.findByPlaceholderText(/War room/);
}

it("lists only current members for @ and keeps nonmembers out of name searches", async () => {
  const api = new DemoWorkspaceApi("personal");
  // Lex has never posted in this channel. Atlas has posted but is no longer a member.
  const members = vi.spyOn(api, "getGroupMemberBotIds").mockResolvedValue(["bot-lex", "bot-ledger"]);
  const input = await openGroup(api);
  const type = (value: string) => fireEvent.change(input, { target: { value } });
  type("@");
  const menu = within(screen.getByTestId("composer-mention-popover"));
  const options = await menu.findAllByRole("option");
  expect(options).toHaveLength(2);
  expect(options[0]).toHaveTextContent("Lex");
  expect(options[1]).toHaveTextContent("Ledger");
  type("@Atlas");
  expect(menu.queryAllByRole("option")).toHaveLength(0);
  type("@weekly");
  expect(await menu.findByRole("option", { name: /Weekly Report/ })).toBeVisible();
  type("@ledg");
  fireEvent.keyDown(input, { key: "Enter" });
  expect(input).toHaveValue("@财务分析师 Ledger ");
  expect(members).toHaveBeenCalledTimes(1);

  members.mockResolvedValue(["bot-nova"]);
  type("@");
  expect(await screen.findByRole("option", { name: /Nova/ })).toBeVisible();
  expect(screen.getAllByRole("option")).toHaveLength(1);
});

it("keeps the group-wide shortcut searchable and inserts the server's @all token", async () => {
  const input = await openGroup(new DemoWorkspaceApi("personal"));
  fireEvent.change(input, { target: { value: "@everyone" } });
  fireEvent.mouseDown(await screen.findByRole("option", { name: /everyone/ }));
  expect(input).toHaveValue("@all ");
});

it("never falls back to workspace bots while loading or after a roster error", async () => {
  const api = new DemoWorkspaceApi("personal");
  vi.spyOn(api, "getGroupMemberBotIds").mockRejectedValue(new Error("offline"));
  const send = vi.spyOn(api, "sendChannelMessage");
  const input = await openGroup(api);
  fireEvent.change(input, { target: { value: "@" } });
  expect(screen.queryByRole("option")).toBeNull();
  fireEvent.keyDown(input, { key: "Enter" });
  expect(await screen.findByText(/load group members/)).toBeVisible();
  expect(screen.queryByRole("option")).toBeNull();
  expect(send).not.toHaveBeenCalled();
});

it("reads member IDs in roster order from the selected channel", async () => {
  const fetchImpl = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) =>
    Response.json({ members: [{ botId: "b" }, { botId: "a" }] }));
  const api = new HttpWorkspaceApi({ baseUrl: "http://localhost", getToken: () => null, fetchImpl });
  expect(await api.getGroupMemberBotIds("g/1")).toEqual(["b", "a"]);
  expect(fetchImpl.mock.calls[0][0]).toBe("http://localhost/api/v0/channels/g%2F1");
});
