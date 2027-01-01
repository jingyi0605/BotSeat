import { useEffect } from "react";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { EnterpriseCenterModal } from "../features/enterprise/EnterpriseCenterModal";
import * as enterpriseBadgeModule from "../features/enterprise/useEnterpriseBadge";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";
import { T, apiError, delegationRow, fakeEnterpriseApi } from "./enterprise-fixtures";

afterEach(() => vi.restoreAllMocks());

const emptyRoutes = {
  "GET /api/enterprise/projects": { projects: [] },
  "GET /api/enterprise/collab/delegations": { delegations: [] },
  "GET /api/enterprise/collab/directory": { members: [] },
  "GET /api/enterprise/collab/channels": { channels: [] },
  "GET /api/enterprise/collab/auto-accept-rules": { rules: [] },
  "GET /api/enterprise/templates/catalog": { items: [] },
  "GET /api/enterprise/templates/provenance": { provenance: [] },
  "GET /api/enterprise/templates/permissions": { canSubmit: true },
  "GET /api/enterprise/templates/submissions/mine": { items: [] },
  "GET /api/enterprise/skills/catalog": { catalog: { items: [] }, installed: [] },
  "GET /api/enterprise/handover/incoming": { handovers: [] },
};

function modal(props: Partial<React.ComponentProps<typeof EnterpriseCenterModal>> & { api: never }) {
  return (
    <TooltipProvider>
      <EnterpriseCenterModal
        open
        onOpenChange={() => {}}
        isEnterprise
        locale="en-US"
        bots={[]}
        enterprisePaused={false}
        refreshSeq={0}
        onOpenBot={() => {}}
        {...props}
      />
    </TooltipProvider>
  );
}

describe("EnterpriseCenterModal", () => {
  it("renders nothing and never fetches in a personal space", () => {
    const { api, calls } = fakeEnterpriseApi(emptyRoutes);
    const { container } = render(modal({ api: api as never, isEnterprise: false }));
    expect(container.firstChild).toBeNull();
    expect(screen.queryByTestId("enterprise-center-modal")).toBeNull();
    expect(calls).toHaveLength(0);
  });

  it("shows the consolidated enterprise panels and opens rules/submit from their parent panels", async () => {
    const { api, find } = fakeEnterpriseApi(emptyRoutes);
    const onOpenChange = vi.fn();
    render(modal({ api: api as never, onOpenChange }));
    for (const id of [
      "delegations",
      "projects",
      "directory",
      "channels",
      "templates",
      "handover",
    ]) {
      expect(screen.getByTestId(`enterprise-tab-${id}`)).toBeVisible();
    }
    expect(screen.queryByTestId("enterprise-tab-skills")).toBeNull();
    expect(screen.queryByTestId("enterprise-tab-rules")).toBeNull();
    expect(screen.queryByTestId("enterprise-tab-submit")).toBeNull();
    expect(screen.queryByTestId("enterprise-tab-project-spaces")).toBeNull();
    await screen.findByTestId("enterprise-delegations");
    await waitFor(() => expect(find("GET", "/api/enterprise/collab/delegations").length).toBeGreaterThan(0));

    // Auto-accept rules live behind a button inside Delegations
    fireEvent.click(screen.getByTestId("open-auto-accept-rules-btn"));
    await screen.findByTestId("enterprise-rules");
    fireEvent.click(screen.getByRole("button", { name: T("back") }));
    await screen.findByTestId("enterprise-delegations");

    // Project collaboration tab renders the unified ProjectSpacesCenter
    fireEvent.click(screen.getByTestId("enterprise-tab-projects"));
    await screen.findByTestId("enterprise-project-spaces");

    // Template submission lives behind a button inside Template Center
    fireEvent.click(screen.getByTestId("enterprise-tab-templates"));
    await screen.findByTestId("enterprise-templates");
    fireEvent.click(screen.getByTestId("open-template-submit-btn"));
    await screen.findByTestId("enterprise-submissions");
    fireEvent.click(screen.getByRole("button", { name: T("back") }));
    await screen.findByTestId("enterprise-templates");

    fireEvent.click(screen.getByTestId("enterprise-tab-handover"));
    await screen.findByTestId("enterprise-handover");

    // Aligned close button inside PanelHeader closes the modal
    fireEvent.click(screen.getByRole("button", { name: T("closeCenter") }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("shows the paused banner and disables writes", async () => {
    const { api } = fakeEnterpriseApi(emptyRoutes);
    render(modal({ api: api as never, enterprisePaused: true }));
    expect(await screen.findByTestId("enterprise-paused-banner")).toHaveTextContent(T("pausedBanner"));
    expect(await screen.findByRole("button", { name: T("newDelegation") })).toBeDisabled();
  });

  it("shows an unsupported notice when the api has no request helpers (demo)", () => {
    render(modal({ api: new DemoWorkspaceApi("enterprise") as never }));
    expect(screen.getByTestId("enterprise-demo-unsupported")).toHaveTextContent(T("demoUnsupported"));
  });

  it("jumps from the directory to a prefilled delegation dialog", async () => {
    const routes = {
      ...emptyRoutes,
      "GET /api/enterprise/collab/directory": {
        members: [{ userId: "carol", displayName: "Carol", memberType: "member", delegatable: true }],
      },
    };
    const { api } = fakeEnterpriseApi(routes);
    render(modal({ api: api as never }));
    fireEvent.click(screen.getByTestId("enterprise-tab-directory"));
    const row = await screen.findByTestId("member-carol");
    fireEvent.click(row.querySelector("button")!);
    await screen.findByRole("dialog", { name: T("newDelegation") });
  });
});

function Badge({ api, enabled }: { api: never; enabled: boolean }) {
  const n = enterpriseBadgeModule.useEnterpriseBadge(api, enabled, 0);
  return <span data-testid="badge">{n}</span>;
}

describe("useEnterpriseBadge", () => {
  it("counts all unhandled enterprise events across delegations, handovers, and provenance", async () => {
    const { api } = fakeEnterpriseApi({
      "GET /api/enterprise/collab/delegations": {
        delegations: [
          delegationRow({ id: "in-pending", direction: "inbound", status: "pending_acceptance" }),
          delegationRow({ id: "in-accepted", direction: "inbound", status: "accepted" }),
          delegationRow({ id: "out-delivered", direction: "outbound", status: "delivered" }),
          delegationRow({ id: "out-done", direction: "outbound", status: "verified_accepted" }),
        ],
      },
      "GET /api/enterprise/handover/incoming": {
        handovers: [
          { handover_id: "h-1", bot_id: "b-1", status: "staged", source_owner_user_id: "u1" },
          { handover_id: "h-2", bot_id: "b-2", status: "activated", source_owner_user_id: "u2" },
        ],
      },
      "GET /api/enterprise/templates/provenance": {
        provenance: [
          { id: "p-1", asset_key: "tpl-a", asset_version: "1.0", policy_status: "paused_pending_reauth" },
          { id: "p-2", asset_key: "tpl-b", asset_version: "1.0", policy_status: "active" },
        ],
      },
    });
    render(<Badge api={api as never} enabled />);
    await waitFor(() => expect(screen.getByTestId("badge")).toHaveTextContent("4"));
  });

  it("degrades gracefully when one endpoint fails", async () => {
    const { api } = fakeEnterpriseApi({
      "GET /api/enterprise/collab/delegations": {
        delegations: [
          delegationRow({ id: "a" }),
          delegationRow({ id: "b", status: "accepted" }),
          delegationRow({ id: "c" }),
        ],
      },
      "GET /api/enterprise/handover/incoming": () => {
        throw apiError(500, "internal_error");
      },
      "GET /api/enterprise/templates/provenance": { provenance: [] },
    });
    render(<Badge api={api as never} enabled />);
    await waitFor(() => expect(screen.getByTestId("badge")).toHaveTextContent("2"));
  });

  it("stays at zero and silent when disabled", () => {
    const { api, calls } = fakeEnterpriseApi({});
    render(<Badge api={api as never} enabled={false} />);
    expect(screen.getByTestId("badge")).toHaveTextContent("0");
    expect(calls).toHaveLength(0);
  });
});

function DemoLogin({ space }: { space: "personal" | "enterprise" }) {
  const { session, enterDemoMode } = useAuth();
  useEffect(() => {
    if (!session) void enterDemoMode(space);
  }, [session, enterDemoMode, space]);
  return null;
}

function shell(space: "personal" | "enterprise") {
  render(
    <TooltipProvider>
      <AuthProvider>
        <DemoLogin space={space} />
        <WorkspaceProvider>
          <WorkspaceShell
            locale="en-US"
            appearance="light"
            accent="black"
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

async function waitForSidebarReady() {
  const list = await screen.findByTestId("sidebar-bot-list");
  await waitFor(() => expect(list.querySelectorAll("button").length).toBeGreaterThan(0));
}

async function openAccountMenu() {
  await waitForSidebarReady();
  const trigger = await screen.findByTestId("sidebar-account-trigger");
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  fireEvent.keyDown(trigger, { key: "Enter" });
  await screen.findByRole("menuitem", { name: "Settings" });
  expect(screen.queryByRole("menuitem", { name: /Refresh Snapshot|Decision Inbox|Library/ })).toBeNull();
}

describe("sidebar enterprise collaboration entry", () => {
  it("is absent in a personal space", async () => {
    shell("personal");
    await openAccountMenu();
    expect(screen.queryByTestId("sidebar-enterprise-collab")).toBeNull();
    expect(screen.queryByTestId("account-menu-enterprise")).toBeNull();
  });

  it("renders above the bottom account/plugin bar in an enterprise space and opens the modal", async () => {
    shell("enterprise");
    await waitForSidebarReady();

    const entry = await screen.findByTestId("sidebar-enterprise-collab");
    const accountTrigger = screen.getByTestId("sidebar-account-trigger");
    const connectApps = screen.getByTestId("sidebar-connect-apps");
    const footer = entry.closest(".bs-sidebar-footer");
    expect(footer).not.toBeNull();
    expect(entry.className).toContain("bs-touch-target");
    // Entry sits directly above the bottom account & plugin bar inside `.bs-sidebar-footer`.
    expect(entry.compareDocumentPosition(accountTrigger) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(entry.compareDocumentPosition(connectApps) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByTestId("sidebar-enterprise-badge")).toBeNull();

    // Not duplicated inside the account dropdown menu.
    await openAccountMenu();
    expect(screen.queryByTestId("account-menu-enterprise")).toBeNull();

    fireEvent.click(entry);
    expect(await screen.findByTestId("enterprise-center-modal")).toBeVisible();
    // Demo transport has no enterprise routes: the modal explains instead of failing.
    expect(screen.getByTestId("enterprise-demo-unsupported")).toBeVisible();
  });

  it("shows the unhandled events count badge on the sidebar enterprise button", async () => {
    vi.spyOn(enterpriseBadgeModule, "useEnterpriseBadge").mockReturnValue(7);
    shell("enterprise");
    await waitForSidebarReady();

    const entry = await screen.findByTestId("sidebar-enterprise-collab");
    const badge = await screen.findByTestId("sidebar-enterprise-badge");
    expect(entry).toContainElement(badge);
    expect(badge).toHaveTextContent("7");
  });
});
