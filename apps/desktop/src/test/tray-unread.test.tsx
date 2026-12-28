import { useEffect } from "react";
import { render, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { hostBridge } from "../lib/host-bridge";
import { AuthProvider, useAuth } from "../stores/auth";
import * as workspace from "../stores/workspace";

function DemoLogin() {
  const { session, enterDemoMode } = useAuth();
  useEffect(() => {
    if (!session) void enterDemoMode("personal");
  }, [session, enterDemoMode]);
  return null;
}

afterEach(() => vi.restoreAllMocks());

it("publishes unmuted direct and group unread totals and resets on leaving the workspace", async () => {
  const setTrayUnreadCount = vi.fn(async (_count: number) => {});
  const bridge = { ...hostBridge, setTrayUnreadCount };
  const bootstrap = DemoWorkspaceApi.prototype.getClientBootstrap;
  vi.spyOn(DemoWorkspaceApi.prototype, "getClientBootstrap").mockImplementation(async function (this: DemoWorkspaceApi) {
    const snapshot = await bootstrap.call(this);
    snapshot.channels.find((channel) => channel.id === "chan-ledger")!.notificationsMuted = true;
    return snapshot;
  });
  const useWorkspace = workspace.useWorkspace;
  let unreadByChannel: Record<string, number> = {
    "chan-atlas": 2, "chan-warroom": 3, "chan-ledger": 7, "removed": 9,
  };
  vi.spyOn(workspace, "useWorkspace").mockImplementation(() => ({ ...useWorkspace(), unreadByChannel }));
  const shell = () => (
    <TooltipProvider>
      <AuthProvider bridge={bridge}>
        <DemoLogin />
        <workspace.WorkspaceProvider>
          <WorkspaceShell locale="en-US" appearance="light" accent="black"
            glassDisabled={false} glassBackend="css-fallback" desktopHost
            onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()}
            onChangeAccent={vi.fn()} onToggleGlassDisabled={vi.fn()} />
        </workspace.WorkspaceProvider>
      </AuthProvider>
    </TooltipProvider>
  );
  const { rerender, unmount } = render(shell());
  await waitFor(() => expect(setTrayUnreadCount).toHaveBeenLastCalledWith(5));
  unreadByChannel = {};
  rerender(shell());
  expect(setTrayUnreadCount).toHaveBeenLastCalledWith(0);
  unreadByChannel = { "chan-warroom": 1 };
  rerender(shell());
  expect(setTrayUnreadCount).toHaveBeenLastCalledWith(1);
  unmount();
  expect(setTrayUnreadCount).toHaveBeenLastCalledWith(0);
});
