import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { createEnterpriseClient } from "../features/enterprise/client";
import { HandoverPanel } from "../features/enterprise/HandoverPanel";
import { SkillsPanel } from "../features/enterprise/SkillsPanel";
import { entTranslate } from "../i18n/enterprise";
import type { BotSummary } from "../lib/types";
import { T, apiError, fakeEnterpriseApi, type RouteHandler } from "./enterprise-fixtures";

const t = (k: Parameters<typeof entTranslate>[1], v?: Record<string, string | number>) => entTranslate("en-US", k, v);
const bots = [{ id: "bot-1", name: "Atlas" }] as unknown as BotSummary[];

describe("SkillsPanel", () => {
  const BASE = "/api/enterprise/skills";
  const catalog = {
    catalog: { items: [{ id: "skill-a", name: "Report Writer", description: "Writes reports", version: "1.0.0" }, { id: "skill-b", name: "Audit Helper", version: "2.0.0" }] },
    installed: [
      { id: "i1", asset_kind: "skill", bot_id: "bot-1", asset_key: "skill-b", asset_version: "2.0.0", policy_status: "active", metadata: { name: "Audit Helper" } },
      { id: "i2", asset_kind: "skill", asset_key: "skill-c", asset_version: "1.0.0", policy_status: "paused", metadata: { name: "Old Skill" } },
    ],
  };

  function mount(routes: Record<string, RouteHandler | unknown>, paused = false) {
    const fake = fakeEnterpriseApi({ [`GET ${BASE}/catalog`]: catalog, ...routes });
    render(
      <TooltipProvider>
        <SkillsPanel client={createEnterpriseClient(fake.api)!} t={t} bots={bots} paused={paused} onChanged={() => {}} />
      </TooltipProvider>,
    );
    return fake;
  }

  it("lists the catalog with installed state and per-bot / workspace scope", async () => {
    mount({});
    const a = await screen.findByTestId("catalog-skill-skill-a");
    expect(within(a).getByRole("button", { name: T("install") })).toBeVisible();
    const b = screen.getByTestId("catalog-skill-skill-b");
    expect(within(b).getByText(T("installed"))).toBeVisible();
    expect(within(b).getByRole("button", { name: T("reinstall") })).toBeVisible();
    expect(screen.getByTestId("installed-skill-skill-b")).toHaveTextContent("Atlas");
    expect(screen.getByTestId("installed-skill-skill-c")).toHaveTextContent(T("workspaceWide"));
    expect(screen.getByTestId("installed-skill-skill-c")).toHaveTextContent(T("skillSuspended"));
  });

  it("installs workspace-wide by default and reloads the lists", async () => {
    let installed = false;
    const { find } = mount({
      [`GET ${BASE}/catalog`]: () => (installed ? { ...catalog, installed: [...catalog.installed, { id: "i3", asset_key: "skill-a", asset_version: "1.0.0", policy_status: "active", metadata: { name: "Report Writer" } }] } : catalog),
      [`POST ${BASE}/skill-a/install`]: () => {
        installed = true;
        return { skill: { id: "i3", asset_key: "skill-a", asset_version: "1.0.0", policy_status: "active", metadata: { name: "Report Writer" } } };
      },
    });
    const a = await screen.findByTestId("catalog-skill-skill-a");
    fireEvent.click(within(a).getByRole("button", { name: T("install") }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: T("install") }));
    await waitFor(() => expect(find("POST", `${BASE}/skill-a/install`)).toHaveLength(1));
    expect(find("POST", `${BASE}/skill-a/install`)[0].body).toEqual({});
    expect(await screen.findByText(new RegExp(T("skillInstalled")))).toBeVisible();
    await waitFor(() => expect(screen.getByTestId("catalog-skill-skill-a")).toHaveTextContent(T("installed")));
  });

  it("shows the policy refusal when the skill is not authorized", async () => {
    mount({
      [`POST ${BASE}/skill-a/install`]: () => {
        throw apiError(403, "enterprise_skill_not_authorized");
      },
    });
    const a = await screen.findByTestId("catalog-skill-skill-a");
    fireEvent.click(within(a).getByRole("button", { name: T("install") }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: T("install") }));
    expect(await screen.findByRole("alert")).toHaveTextContent(T("errSkillDenied"));
  });

  it("refuses a package whose digest does not match", async () => {
    mount({
      [`POST ${BASE}/skill-a/install`]: () => {
        throw apiError(409, "enterprise_skill_sha256_mismatch");
      },
    });
    const a = await screen.findByTestId("catalog-skill-skill-a");
    fireEvent.click(within(a).getByRole("button", { name: T("install") }));
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: T("install") }));
    expect(await screen.findByRole("alert")).toHaveTextContent(T("errSkillSha"));
  });

  it("asks for confirmation before uninstalling", async () => {
    const { find } = mount({ [`DELETE ${BASE}/skill-b/install`]: { uninstalled: true, assetId: "skill-b" } });
    const row = await screen.findByTestId("installed-skill-skill-b");
    fireEvent.click(within(row).getByRole("button", { name: T("uninstall") }));
    expect(find("DELETE", `${BASE}/skill-b/install`)).toHaveLength(0);
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: T("uninstall") }));
    await waitFor(() => expect(find("DELETE", `${BASE}/skill-b/install`)).toHaveLength(1));
    expect(await screen.findByText(T("skillUninstalled"))).toBeVisible();
  });

  it("syncs the policy and reports applied and paused counts", async () => {
    mount({ [`POST ${BASE}/sync-policy`]: { appliedCount: 3, pausedAssets: 1, revokedPluginConnections: 0, policyState: "ok" } });
    await screen.findByTestId("catalog-skill-skill-a");
    fireEvent.click(screen.getByRole("button", { name: T("syncPolicy") }));
    const note = await screen.findByText(new RegExp(T("policySynced")));
    expect(note).toHaveTextContent("3");
    expect(note).toHaveTextContent("1");
  });

  it("disables installing and uninstalling while paused", async () => {
    mount({}, true);
    const a = await screen.findByTestId("catalog-skill-skill-a");
    expect(within(a).getByRole("button", { name: T("install") })).toBeDisabled();
    expect(within(screen.getByTestId("installed-skill-skill-b")).getByRole("button", { name: T("uninstall") })).toBeDisabled();
  });
});

describe("HandoverPanel", () => {
  const BASE = "/api/enterprise";
  const row = (over: Record<string, unknown>) => ({
    handoverId: "h1", botId: "bot-9", botName: "Inherited Bot", status: "staged", triggerType: "employee_offboarding",
    sourceOwnerUserId: "alice", sourceEpoch: 3, targetEpoch: 4, botLifecycle: "handover_pending",
    createdAt: "2026-12-20T08:00:00Z", updatedAt: "2026-12-21T08:00:00Z", ...over,
  });

  function mount(routes: Record<string, RouteHandler | unknown>, onOpenBot = vi.fn()) {
    const fake = fakeEnterpriseApi(routes);
    render(
      <TooltipProvider>
        <HandoverPanel client={createEnterpriseClient(fake.api)!} t={t} locale="en-US" paused={false} refreshSeq={0} onOpenBot={onOpenBot} />
      </TooltipProvider>,
    );
    return { ...fake, onOpenBot };
  }

  it("shows a staged handover as waiting, without offering the bot yet", async () => {
    mount({ [`GET ${BASE}/handover/incoming`]: { handovers: [row({})] } });
    const card = await screen.findByTestId("handover-h1");
    expect(card).toHaveTextContent(T("handoverStaged"));
    expect(card).toHaveTextContent(T("handoverStagedDetail"));
    expect(card).toHaveTextContent("alice");
    expect(within(card).queryByRole("button", { name: T("openBotChat") })).toBeNull();
  });

  it("offers the bot chat once the handover is activated and the bot is active", async () => {
    const { onOpenBot } = mount({
      [`GET ${BASE}/handover/incoming`]: { handovers: [row({ status: "activated", botLifecycle: "active" })] },
    });
    const card = await screen.findByTestId("handover-h1");
    expect(card).toHaveTextContent(T("handoverActivated"));
    fireEvent.click(within(card).getByRole("button", { name: T("openBotChat") }));
    expect(onOpenBot).toHaveBeenCalledWith("bot-9");
  });

  it("does not open a bot that was activated but is no longer active", async () => {
    mount({ [`GET ${BASE}/handover/incoming`]: { handovers: [row({ status: "activated", botLifecycle: "archived" })] } });
    const card = await screen.findByTestId("handover-h1");
    expect(within(card).queryByRole("button", { name: T("openBotChat") })).toBeNull();
  });

  it("shows the empty state", async () => {
    mount({ [`GET ${BASE}/handover/incoming`]: { handovers: [] } });
    expect(await screen.findByText(T("emptyHandover"))).toBeVisible();
  });

  it("resumes a handover manifest by outcome reference", async () => {
    const { find } = mount({
      [`GET ${BASE}/handover/incoming`]: { handovers: [] },
      [`POST ${BASE}/collab/handover-manifests/oc-7/resume`]: {
        resumed: true,
        manifest: { outcomeRef: "oc-7", summaryText: "Left off at step 3", uncoveredGaps: ["no tests"], pendingVerificationItems: [{ itemId: "p1", summary: "Check invoice" }], authorizedEvidenceRefs: [], openDelegationIds: ["d-1"] },
      },
    });
    await screen.findByText(T("emptyHandover"));
    fireEvent.change(screen.getByLabelText(T("outcomeRef")), { target: { value: " oc-7 " } });
    fireEvent.click(screen.getByRole("button", { name: T("resumeManifest") }));
    const view = await screen.findByTestId("manifest-view");
    expect(view).toHaveTextContent("Left off at step 3");
    expect(view).toHaveTextContent("no tests");
    expect(view).toHaveTextContent("Check invoice");
    expect(find("POST", `${BASE}/collab/handover-manifests/oc-7/resume`)).toHaveLength(1);
  });
});
