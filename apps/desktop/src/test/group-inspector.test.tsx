import { useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";

function DemoLogin() {
  const { session, enterDemoMode } = useAuth();
  useEffect(() => {
    if (!session) void enterDemoMode("personal");
  }, [session, enterDemoMode]);
  return null;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each(["workspace-inspector", "inspector-mobile-drawer"])(
  "opens the group in %s and keeps private chat data out",
  async (panelId) => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: panelId === "inspector-mobile-drawer" && query.includes("1023px"),
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    }));
    const library = vi.spyOn(DemoWorkspaceApi.prototype, "listGroupLibrary").mockResolvedValue([{
      id: "team-file", name: "Team.pdf", kind: "pdf", sizeLabel: "1 MB",
      pinned: false, trashed: false, sourceLabel: "Team", updatedAt: "",
    }]);
    const { unmount } = render(
      <TooltipProvider>
        <AuthProvider>
          <DemoLogin />
          <WorkspaceProvider>
            <WorkspaceShell locale="en-US" appearance="dark" accent="black"
              glassDisabled={false} glassBackend="liquid-glass" desktopHost
              onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()}
              onChangeAccent={vi.fn()} onToggleGlassDisabled={vi.fn()} />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );
    const roster = within(await screen.findByTestId("sidebar-bot-list"));
    fireEvent.click(await roster.findByText("星河项目作战室"));
    const pill = await screen.findByTestId("chat-bot-pill");
    expect(pill).toHaveAccessibleName("星河项目作战室");
    fireEvent.click(pill);
    const panel = within(await screen.findByTestId(panelId));
    expect(screen.queryByTestId("chat-bot-pill")).toBeNull();
    expect(panel.queryByTestId("vnc-takeover-panel")).toBeNull();
    const members = await panel.findByRole("list", { name: "Group members" });
    expect(members).toHaveTextContent(/You.*Atlas.*Ledger.*Nova/);
    expect(members).not.toHaveTextContent("Lex");
    expect(await panel.findByText("同步项目进度")).toBeVisible();
    fireEvent.click(panel.getByTestId("inspector-run-log-toggle"));
    expect(await panel.findByText("整理本周项目周报并同步到项目群")).toBeVisible();
    expect(panel.queryByText("每日 9:00 汇总预算消耗")).toBeNull();
    fireEvent.click(panel.getByRole("radio", { name: "Library" }));
    expect(await panel.findByText("Team.pdf")).toBeVisible();
    expect(library).toHaveBeenCalledWith("chan-warroom");
    expect(panel.queryByText("Q4-交付验收报告.pdf")).toBeNull();
    fireEvent.click(panel.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId(panelId)).toBeNull());
    expect(screen.getByTestId("chat-bot-pill")).toHaveAccessibleName("星河项目作战室");
    fireEvent.click(roster.getByText("项目管家 Atlas"));
    fireEvent.click(screen.getByTestId("chat-bot-pill"));
    expect(await screen.findByTestId("vnc-takeover-panel")).toBeTruthy();
    expect(screen.queryByTestId("group-inspector-body")).toBeNull();
    unmount();
  },
);

it.each([
  ["floats", "(max-width: 1416.98px)", "inspector-mobile-drawer"],
  ["docks", "none", "workspace-inspector"],
])(
  "%s the inspector on a desktop-width window depending on whether the chat column still fits",
  async (_label, squeezedQuery, panelId) => {
    // Only the "docked inspector would squeeze the chat column" query matches: the window is
    // wider than the drawer breakpoint, yet too narrow for sidebar + 760px column + inspector.
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === squeezedQuery || query.includes("min-width: 768px"),
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    }));
    const { unmount } = render(
      <TooltipProvider>
        <AuthProvider>
          <DemoLogin />
          <WorkspaceProvider>
            <WorkspaceShell locale="en-US" appearance="dark" accent="black"
              glassDisabled={false} glassBackend="liquid-glass" desktopHost
              onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()}
              onChangeAccent={vi.fn()} onToggleGlassDisabled={vi.fn()} />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );
    fireEvent.click(await screen.findByTestId("chat-bot-pill"));
    expect(await screen.findByTestId(panelId)).toBeTruthy();
    expect(
      screen.queryByTestId(
        panelId === "workspace-inspector" ? "inspector-mobile-drawer" : "workspace-inspector",
      ),
    ).toBeNull();
    unmount();
  },
);

it("requests the selected group's schedules, history and library", async () => {
  const fetchImpl = vi.fn(async (url: RequestInfo | URL) => {
    if (String(url).endsWith("/library")) return Response.json({ items: [{ id: "1", fileName: "group.pdf" }] });
    if (String(url).endsWith("/routines")) return Response.json({ routines: [{ id: "2", name: "Daily", schedule_kind: "cron", cron_expression: "0 9 * * *" }] });
    return Response.json({ today: [{ id: "3", channelId: "g/1", botId: "one" }] });
  });
  const api = new HttpWorkspaceApi({ baseUrl: "http://localhost", getToken: () => null, fetchImpl });
  expect(await api.listGroupLibrary("g/1")).toMatchObject([{ name: "group.pdf" }]);
  expect(await api.listGroupRoutines("g/1")).toMatchObject([{ cronExpressions: ["0 9 * * *"] }]);
  expect(await api.getGroupActivityTasks("g/1")).toMatchObject([{ channelId: "g/1", botId: "one" }]);
  expect(fetchImpl.mock.calls.map(([url]) => url)).toEqual([
    "http://localhost/api/v0/channels/g%2F1/library",
    "http://localhost/api/v0/channels/g%2F1/routines",
    "http://localhost/api/v0/activity/panel/groups/g%2F1",
  ]);
});
