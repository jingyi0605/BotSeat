import { useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";

const GROUP_NAME = "星河项目作战室";

function DemoLogin() {
  const { session, enterDemoMode } = useAuth();
  useEffect(() => {
    if (!session) void enterDemoMode("personal");
  }, [session, enterDemoMode]);
  return null;
}

function renderShell() {
  return render(
    <TooltipProvider>
      <AuthProvider>
        <DemoLogin />
        <WorkspaceProvider>
          <WorkspaceShell
            locale="zh-CN"
            appearance="light"
            accent="blue"
            glassDisabled={false}
            glassBackend="css-fallback"
            desktopHost
            onChangeLocale={vi.fn()}
            onChangeAppearance={vi.fn()}
            onChangeAccent={vi.fn()}
            onToggleGlassDisabled={vi.fn()}
          />
        </WorkspaceProvider>
      </AuthProvider>
    </TooltipProvider>,
  );
}

const groupRow = () =>
  within(screen.getByTestId("sidebar-bot-list")).queryByRole("button", {
    name: new RegExp(GROUP_NAME),
  });

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("Disband group chat", () => {
  it("calls DELETE /api/v0/channels/:id", async () => {
    const fetchImpl = vi.fn(
      async () => new Response(JSON.stringify({ ok: true }), { status: 200 }),
    );
    const api = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8985",
      getToken: () => "t",
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    await api.deleteGroup("chan-1");
    expect(fetchImpl).toHaveBeenCalledWith(
      "http://127.0.0.1:8985/api/v0/channels/chan-1",
      expect.objectContaining({ method: "DELETE" }),
    );
  });

  it("disbands a group from the sidebar context menu after confirmation", async () => {
    const del = vi.spyOn(DemoWorkspaceApi.prototype, "deleteGroup");
    const { unmount } = renderShell();
    await screen.findByTestId("sidebar-bot-list");
    const row = await waitFor(() => {
      const r = groupRow();
      expect(r).not.toBeNull();
      return r!;
    });

    // Bots do not offer disband; groups do.
    fireEvent.contextMenu(
      within(screen.getByTestId("sidebar-bot-list")).getByRole("button", { name: /合同审阅 Lex/ }),
    );
    expect(screen.queryByRole("menuitem", { name: "解散群聊" })).toBeNull();

    fireEvent.contextMenu(row);
    fireEvent.click(await screen.findByRole("menuitem", { name: "解散群聊" }));
    let dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(new RegExp(`确认解散群聊「${GROUP_NAME}」`))).toBeInTheDocument();

    // Cancel keeps the group.
    fireEvent.click(within(dialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(del).not.toHaveBeenCalled();
    expect(groupRow()).not.toBeNull();

    fireEvent.contextMenu(groupRow()!);
    fireEvent.click(await screen.findByRole("menuitem", { name: "解散群聊" }));
    dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "确认解散" }));

    await waitFor(() => expect(groupRow()).toBeNull());
    expect(del).toHaveBeenCalledWith("chan-warroom");
    expect(screen.queryByRole("dialog")).toBeNull();
    unmount();
  });

  it("disbands the open group from its settings panel and falls back to a bot", async () => {
    const { unmount } = renderShell();
    await screen.findByTestId("sidebar-bot-list");
    const row = await waitFor(() => {
      const r = groupRow();
      expect(r).not.toBeNull();
      return r!;
    });
    fireEvent.click(row);
    const pill = await screen.findByTestId("chat-bot-pill");
    expect(pill).toHaveAccessibleName(GROUP_NAME);
    fireEvent.click(pill);
    fireEvent.click(await screen.findByTestId("inspector-settings-btn"));
    const panel = await screen.findByTestId("group-settings-panel");
    fireEvent.click(within(panel).getByTestId("group-disband-btn"));

    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "确认解散" }));

    await waitFor(() => expect(groupRow()).toBeNull());
    await waitFor(() => expect(screen.queryByTestId("group-settings-panel")).toBeNull());
    const inspector = screen.getByTestId("workspace-inspector");
    fireEvent.click(within(inspector).getByRole("button", { name: "关闭" }));
    expect(await screen.findByTestId("chat-bot-pill")).toHaveAccessibleName(/项目管家 Atlas/);
    unmount();
  });
});
