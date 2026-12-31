import { useEffect } from "react";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { EnterpriseCenterModal } from "../features/enterprise/EnterpriseCenterModal";
import { useEnterpriseBadge } from "../features/enterprise/useEnterpriseBadge";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";
import { T, delegationRow, fakeEnterpriseApi } from "./enterprise-fixtures";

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

  it("shows the eight panels in an enterprise space and loads delegations first", async () => {
    const { api, find } = fakeEnterpriseApi(emptyRoutes);
    render(modal({ api: api as never }));
    for (const id of ["projects", "delegations", "directory", "channels", "templates", "submit", "skills", "handover"]) {
      expect(screen.getByTestId(`enterprise-tab-${id}`)).toBeVisible();
    }
    await screen.findByTestId("enterprise-delegations");
    await waitFor(() => expect(find("GET", "/api/enterprise/collab/delegations").length).toBeGreaterThan(0));
    fireEvent.click(screen.getByTestId("enterprise-tab-projects"));
    await screen.findByTestId("enterprise-project-spaces");
    await screen.findByTestId("enterprise-rules");
    fireEvent.click(screen.getByTestId("enterprise-tab-skills"));
    await screen.findByTestId("enterprise-skills");
    fireEvent.click(screen.getByTestId("enterprise-tab-handover"));
    await screen.findByTestId("enterprise-handover");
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
  const n = useEnterpriseBadge(api, enabled, 0);
  return <span data-testid="badge">{n}</span>;
}

describe("useEnterpriseBadge", () => {
  it("counts inbound delegations waiting for a decision", async () => {
    const { api } = fakeEnterpriseApi({
      "GET /api/enterprise/collab/delegations?direction=inbound": {
        delegations: [
          delegationRow({ id: "a" }),
          delegationRow({ id: "b", status: "accepted" }),
          delegationRow({ id: "c" }),
        ],
      },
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

async function openAccountMenu() {
  const list = await screen.findByTestId("sidebar-bot-list");
  await waitFor(() => expect(list.querySelectorAll("button").length).toBeGreaterThan(0));
  const trigger = await screen.findByTestId("sidebar-account-trigger");
  fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
  fireEvent.keyDown(trigger, { key: "Enter" });
  await screen.findByRole("menuitem", { name: "Settings" });
  expect(screen.queryByRole("menuitem", { name: /Refresh Snapshot|Decision Inbox|Library/ })).toBeNull();
}

describe("account menu entry", () => {
  it("is absent in a personal space", async () => {
    shell("personal");
    await openAccountMenu();
    expect(screen.queryByTestId("account-menu-enterprise")).toBeNull();
  });

  it("opens the enterprise center from an enterprise space", async () => {
    shell("enterprise");
    await openAccountMenu();
    fireEvent.click(await screen.findByTestId("account-menu-enterprise"));
    expect(await screen.findByTestId("enterprise-center-modal")).toBeVisible();
    // Demo transport has no enterprise routes: the modal explains instead of failing.
    expect(screen.getByTestId("enterprise-demo-unsupported")).toBeVisible();
  });
});
