import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { GoalsSection } from "../features/settings/GoalsSection";
import { TooltipProvider } from "../components/ui";
import { CalendarSubscriptions } from "../components/CalendarSubscriptions";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

const baseUrl = "https://example.invalid";
const http = (fetchImpl: typeof fetch) =>
  new HttpWorkspaceApi({ baseUrl, getToken: () => null, fetchImpl });
const button = (name: string) => screen.getByRole("button", { name });
const typeName = async () => {
  const name = await screen.findByLabelText("Subscription name");
  await waitFor(() => expect(name).toBeEnabled());
  fireEvent.change(name, { target: { value: "Travel" } });
};
describe("Goal connections", () => {
  it("writes one due date and places the to-do on that local calendar day", async () => {
    const task = {
      id: "report",
      title: "Check report",
      kind: "todo",
      status: "open",
      dueAt: "2020-01-01",
      followUpAt: "2020-01-02",
      snoozeUntil: "2099-01-01",
    };
    const writes: unknown[] = [];
    const api = http(async (url, init) => {
      const path = new URL(String(url)).pathname;
      if (init?.method === "PUT" || init?.method === "POST") {
        const body = JSON.parse(String(init.body));
        writes.push([init.method, path, body]);
        task.dueAt = body.dueAt;
      }
      return Response.json(
        path.includes("/report") ? task : { items: path.endsWith("/outcomes") ? [task] : [] },
      );
    });
    render(<OutcomesView api={api} locale="en-US" enterprisePaused={false} />);
    fireEvent.click(await screen.findByRole("button", { name: "Postpone" }));
    fireEvent.click(button("Custom"));
    fireEvent.change(screen.getByLabelText("Due date"), { target: { value: "2032-03-14" } });
    fireEvent.click(button("Save"));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Postpone" })).toBeNull());
    expect(writes).toEqual([
      [
        "PUT",
        "/api/v0/outcomes/report/due",
        {
          dueAt: new Date(2032, 2, 14, 23, 59, 59).toISOString(),
          clientRequestId: expect.any(String),
        },
      ],
    ]);
    fireEvent.click(button("Calendar"));
    fireEvent.click(button("Agenda"));
    const row = button("Check report").closest("li")!;
    const date = row.querySelector("time")!;
    expect(date).toHaveAttribute("datetime", "2032-03-14");
    expect(date).not.toHaveTextContent(":");
    fireEvent.click(within(row).getByRole("button", { name: "Postpone" }));
    expect(button("Tomorrow")).toBeDisabled();
    expect(button("Custom")).toBeEnabled();
  });
  it("keeps calendar controls and requests out of general goal settings", async () => {
    const api = new DemoWorkspaceApi("personal");
    const feeds = vi.spyOn(api, "listCalendarFeeds");
    const accounts = vi.spyOn(api, "listCalendarSyncAccounts");
    const plugins = vi.spyOn(api, "getPluginManagement");
    render(
      <TooltipProvider>
        <GoalsSection api={api} locale="en-US" isEnterprise={false} bots={[]} />
      </TooltipProvider>,
    );
    await waitFor(() => expect(screen.getByRole("switch", { name: "Enable goal management for bots" })).toBeEnabled());
    expect(screen.getByText("Auto-accept rules")).toBeInTheDocument();
    expect(screen.queryByLabelText("Subscription name")).toBeNull();
    expect(screen.queryByText("External Google Calendar overlay")).toBeNull();
    expect(feeds).not.toHaveBeenCalled();
    expect(accounts).not.toHaveBeenCalled();
    expect(plugins).not.toHaveBeenCalled();
  });
  it("opens subscriptions inside the calendar, reveals the issued link once and confirms changes", async () => {
    const feed = { id: "first", name: "Travel", created_at: new Date().toISOString() };
    let exists = false;
    const writes: string[] = [];
    const api = http(async (url, init) => {
      const path = new URL(String(url)).pathname;
      if (path.endsWith("/sync-accounts")) return Response.json({ accounts: [] });
      if (path.endsWith("/plugin-management")) return Response.json({ connections: [] });
      if (path.includes("/outcomes")) return Response.json({ items: [] });
      if (!init?.method) return Response.json({ feeds: exists ? [feed] : [] });
      writes.push(init.method + " " + path);
      exists = init.method !== "DELETE";
      return Response.json({ feed, feedPath: "/calendar/feed/example.ics" });
    });
    render(
      <OutcomesView initialTab="goalCalendar" api={api} locale="en-US" enterprisePaused={false} />,
    );
    const trigger = button("Calendar settings");
    fireEvent.click(trigger);
    const dialog = screen.getByRole("dialog", { name: "Calendar settings" });
    expect(dialog).toHaveClass("bs-dialog", "go-modal");
    expect(within(dialog).getByText("iCal subscription feeds")).toBeInTheDocument();
    expect(within(dialog).getByText("CalDAV sync accounts")).toBeInTheDocument();
    expect(within(dialog).getByLabelText("External Google Calendar overlay")).toHaveTextContent("Off");
    await typeName();
    fireEvent.click(button("New feed"));
    const url = baseUrl + "/calendar/feed/example.ics";
    expect(await screen.findByDisplayValue(url)).toHaveAttribute("readonly");
    fireEvent.click(button("Done"));
    fireEvent.click(await screen.findByRole("button", { name: "Regenerate" }));
    expect(screen.queryByDisplayValue(url)).toBeNull();
    expect(writes).toHaveLength(1);
    fireEvent.click(button("Regenerate"));
    await screen.findByDisplayValue(url);
    fireEvent.click(button("Done"));
    await waitFor(() => expect(button("Revoke")).toBeEnabled());
    fireEvent.click(button("Revoke"));
    fireEvent.click(button("Cancel"));
    expect(writes).toHaveLength(2);
    fireEvent.click(button("Revoke"));
    fireEvent.click(button("Revoke"));
    await waitFor(() => expect(screen.queryByText("Travel")).toBeNull());
    expect(writes).toEqual([
      "POST /api/v0/calendar/feeds",
      "POST /api/v0/calendar/feeds/first/rotate",
      "DELETE /api/v0/calendar/feeds/first",
    ]);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(trigger).toHaveFocus());
  });
  it("keeps CalDAV read-only by default, supports explicit writes and drops one-time passwords", async () => {
    const account = {
      id: "123",
      label: "Travel",
      username: "calendar-test",
      insecureTransport: false,
    };
    const bodies: unknown[] = [];
    const api = http(async (url, init) => {
      if (init?.method === "POST") {
        if (init.body) bodies.push(JSON.parse(String(init.body)));
        return Response.json({
          account,
          password: String(url).endsWith("rotate") ? "test-rotated" : "test-once",
        });
      }
      return Response.json({ feeds: [], accounts: bodies.length ? [account] : [] });
    });
    render(<CalendarSubscriptions api={api} locale="en-US" />);
    await typeName();
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(button("New CalDAV account"));
    await screen.findByDisplayValue("test-once");
    expect(screen.getByDisplayValue(baseUrl + "/caldav/")).toBeInTheDocument();
    fireEvent.click(button("Done"));
    await typeName();
    expect(screen.queryByDisplayValue("test-once")).toBeNull();
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(button("New CalDAV account"));
    await screen.findByDisplayValue("test-once");
    expect(bodies).toEqual([
      { label: "Travel", writable: false },
      { label: "Travel", writable: true },
    ]);
    fireEvent.click(button("Done"));
    await waitFor(() => expect(button("Regenerate")).toBeEnabled());
    fireEvent.click(button("Regenerate"));
    fireEvent.click(button("Regenerate"));
    await screen.findByDisplayValue("test-rotated");
    fireEvent.click(button("Done"));
    expect((await api.listCalendarSyncAccounts())[0].passwordOnce).toBeNull();
    await waitFor(() => expect(button("Revoke")).toBeEnabled());
  });
  it("does not carry a subscription name or write access between workspaces", async () => {
    const workspace = () => http(async () => Response.json({ feeds: [], accounts: [] }));
    const { rerender } = render(<CalendarSubscriptions api={workspace()} locale="en-US" />);
    await typeName();
    fireEvent.click(screen.getByRole("checkbox"));
    rerender(<CalendarSubscriptions api={workspace()} locale="en-US" />);
    await waitFor(() => expect(screen.getByLabelText("Subscription name")).toBeEnabled());
    expect(screen.getByLabelText("Subscription name")).toHaveValue("");
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    expect(button("New CalDAV account")).toBeDisabled();
  });
  it("keeps the dashboard usable when a plugin is unavailable and recovers on reconnect", async () => {
    const listPluginWork = vi
      .fn()
      .mockRejectedValueOnce(new Error("unavailable"))
      .mockResolvedValue([]);
    const api = Object.assign(new DemoWorkspaceApi("personal"), { listPluginWork });
    render(<OutcomesView api={api} locale="en-US" enterprisePaused={false} />);
    const error = await screen.findByText("Could not update external tasks.");
    await screen.findByText("Recently completed");
    fireEvent(window, new Event("online"));
    await waitFor(() => expect(error).not.toBeInTheDocument());
    expect(listPluginWork).toHaveBeenCalledTimes(2);
  });
  it("groups work by source, deduplicates local runs and acknowledges only the displayed revision", async () => {
    const base = {
      plugin: "dsh-web",
      connectionId: "c",
      agentType: "Test agent",
      updatedAt: new Date().toISOString(),
    };
    const items = [
      {
        ...base,
        id: "1",
        state: "working",
        summary: { title: "Compile client", workspace: "Desktop", requestRunId: "r" },
      },
      { ...base, id: "2", state: "completed", summary: { title: "Finished task" } },
      {
        ...base,
        id: "3",
        state: "waiting_owner",
        attention: "permission",
        summary: { title: "Open report", revision: 5 },
      },
      {
        ...base,
        id: "4",
        state: "waiting_owner",
        attention: "question",
        summary: { title: "Seen", revision: 4, acknowledgedRevision: 4 },
      },
    ];
    const posts: unknown[] = [];
    const api = http(async (url, init) => {
      const path = new URL(String(url));
      if (path.pathname.includes("/outcomes")) return Response.json({ items: [] });
      if (init?.method === "POST") {
        posts.push([path.pathname, JSON.parse(String(init.body))]);
        return Response.json({ ok: true });
      }
      expect(path.search).toBe("?includeAll=true");
      return Response.json({ items: posts.length ? items.slice(0, 2) : items });
    });
    const onPendingChange = vi.fn();
    render(
      <OutcomesView
        api={api}
        onPendingChange={onPendingChange}
        locale="en-US"
        enterprisePaused={false}
        activity={[
          { id: "r", bot: "Bot", title: "Duplicate", open: vi.fn(), date: base.updatedAt },
        ]}
      />,
    );
    await screen.findByText("Compile client");
    expect(screen.getByText("DSH-WEB · Desktop")).toBeInTheDocument();
    expect(screen.queryByText("Duplicate")).toBeNull();
    expect(screen.queryByText("Seen")).toBeNull();
    expect(screen.queryByText("Finished task")).toBeNull();
    fireEvent.click(button("Expand"));
    expect(screen.getByText("Finished task")).toBeInTheDocument();
    fireEvent.click(button("Needs me"));
    const search = screen.getByRole("textbox");
    fireEvent.change(search, { target: { value: "xyz" } });
    expect(screen.queryByText("Open report")).toBeNull();
    expect(onPendingChange).toHaveBeenLastCalledWith({ goals: 0, plugins: 1 });
    fireEvent.change(search, { target: { value: "Report" } });
    const card = screen.getByRole("article");
    expect(within(card).getByText("Waiting for permission")).toBeInTheDocument();
    fireEvent.click(button("Mark as read"));
    await waitFor(() => expect(screen.queryByText("Open report")).toBeNull());
    expect(onPendingChange).toHaveBeenLastCalledWith({ goals: 0, plugins: 0 });
    expect(posts).toEqual([["/api/v0/plugin-work/3/acknowledge", { revision: 5 }]]);
  });
  it("updates the sidebar on external work events while All Records is open", async () => {
    const api = Object.assign(new DemoWorkspaceApi("personal"), {
      listPluginWork: vi.fn().mockResolvedValue([]),
    });
    vi.spyOn(api, "listOutcomes").mockResolvedValue([]);
    const onPendingChange = vi.fn();
    const view = (refreshSeq: number) => <OutcomesView
      api={api} locale="en-US" enterprisePaused={false}
      refreshSeq={refreshSeq} onPendingChange={onPendingChange}
    />;
    const { rerender } = render(view(0));
    await waitFor(() => expect(onPendingChange).toHaveBeenLastCalledWith({ goals: 0, plugins: 0 }));
    fireEvent.click(button("All Records"));
    api.listPluginWork.mockResolvedValue([
      { attention: "permission", summary: { title: "Review report", revision: 1 } },
    ]);
    rerender(view(1));
    await waitFor(() => expect(onPendingChange).toHaveBeenLastCalledWith({ goals: 0, plugins: 1 }));
    expect(screen.queryByText("Review report")).toBeNull();
  });
  it("does not request external work when paused or fall back to unscoped legacy data", async () => {
    const api = Object.assign(new DemoWorkspaceApi("personal"), {
      listPluginWork: vi.fn().mockResolvedValue([]),
    });
    render(<OutcomesView api={api} locale="en-US" enterprisePaused />);
    await screen.findByText("Recently completed");
    expect(api.listPluginWork).not.toHaveBeenCalled();
    const fetchImpl = vi.fn(async () =>
      Response.json({ error: { code: "invalid_query_parameter" } }, { status: 400 }),
    );
    expect(await http(fetchImpl).listPluginWork()).toEqual([]);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
  });
});
