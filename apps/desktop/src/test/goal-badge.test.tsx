import { useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { outcomeRecord, type OutcomeWire } from "../lib/outcome-wire";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";

function DemoLogin() {
  const { session, enterDemoMode } = useAuth();
  useEffect(() => {
    if (!session) void enterDemoMode("personal");
  }, [session, enterDemoMode]);
  return null;
}

afterEach(() => vi.restoreAllMocks());

it("counts actionable records in chat, ignores filters and clears the Goals badge after completion", async () => {
  function record(title: string, status: string, extra: Partial<OutcomeWire> = {}) {
    return outcomeRecord({
      id: title, title, status, kind: "standard", currentContractRevision: 1, revision: 1, ...extra,
    });
  }
  const todo = record("Send report", "open", { kind: "todo", dueAt: "2020-01-01T12:00:00Z" });
  const blocked = record("Waiting", "human_action_pending", { actionableHumanCount: 0 });
  const done = record("Delivered", "accepted");
  let rows = [todo, blocked, done, record("Review", "review_pending"), record("Proposal", "pending_approval")];
  const writeOutcome = vi.fn(async () => {
    rows = [done, blocked];
    return { ...todo, status: "accepted" };
  });
  vi.spyOn(DemoWorkspaceApi.prototype, "listOutcomes").mockImplementation(async function (this: DemoWorkspaceApi) {
    Object.assign(this, { writeOutcome });
    return rows;
  });
  vi.spyOn(DemoWorkspaceApi.prototype, "getActivityPanel").mockResolvedValue({
    items: [], needsMeCount: 0, runningCount: 0,
  });
  render(
    <TooltipProvider>
      <AuthProvider>
        <DemoLogin />
        <WorkspaceProvider>
          <WorkspaceShell locale="en-US" appearance="light" accent="black"
            glassDisabled={false} glassBackend="css-fallback" desktopHost
            onChangeLocale={vi.fn()} onChangeAppearance={vi.fn()}
            onChangeAccent={vi.fn()} onToggleGlassDisabled={vi.fn()} />
        </WorkspaceProvider>
      </AuthProvider>
    </TooltipProvider>,
  );
  await screen.findByTestId("sidebar-bot-list");
  const target = await screen.findByRole("button", { name: "Goals" });
  expect(await within(target).findByText("3")).toBeVisible();
  rows = [todo, blocked, done];
  fireEvent(window, new Event("focus"));
  expect(await within(target).findByText("1")).toBeVisible();
  fireEvent.click(target);
  await screen.findByText("Send report");
  fireEvent.click(screen.getByRole("button", { name: "All Records" }));
  const list = within(screen.getByRole("region", { name: "All Records" }));
  fireEvent.click(list.getByRole("button", { name: "Goals" }));
  expect(list.queryByText("Send report")).toBeNull();
  expect(within(target).getByText("1")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Overview" }));
  fireEvent.click(screen.getByRole("button", { name: "Complete" }));
  expect(writeOutcome).toHaveBeenCalledOnce();
  await waitFor(() => expect(target).toHaveTextContent(/^$/));
});
