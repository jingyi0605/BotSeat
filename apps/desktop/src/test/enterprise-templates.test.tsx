import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { createEnterpriseClient } from "../features/enterprise/client";
import { TemplateCenterPanel } from "../features/enterprise/TemplateCenterPanel";
import { entTranslate } from "../i18n/enterprise";
import { T, apiError, fakeEnterpriseApi, type RouteHandler } from "./enterprise-fixtures";

const BASE = "/api/enterprise/templates";
const role = { id: "tpl-role", name: "Support Agent", kind: "bot_role", version: "1.2.0", versions: ["1.1.0", "1.2.0"], description: "Answers tickets" };
const workflow = { id: "tpl-flow", name: "Weekly Report", kind: "outcome_workflow", version: "2.0.0", description: "Reports", requiredPlugins: ["github"] };

function mount(routes: Record<string, RouteHandler | unknown>, props: { paused?: boolean; onOpenBot?: (id: string) => void } = {}) {
  const fake = fakeEnterpriseApi({
    [`GET ${BASE}/catalog`]: { items: [role, workflow] },
    [`GET ${BASE}/provenance`]: { provenance: [] },
    "GET /api/enterprise/projects": {
      projects: [
        { projectId: "proj-1", enterpriseId: "ent-1", name: "Alpha Project", status: "ACTIVE", participation: "member" },
        { projectId: "proj-2", enterpriseId: "ent-1", name: "Beta Project", status: "ACTIVE", participation: "member" },
      ],
    },
    ...routes,
  });
  render(
    <TooltipProvider>
      <TemplateCenterPanel
        client={createEnterpriseClient(fake.api)!}
        t={(k, v) => entTranslate("en-US", k, v)}
        locale="en-US"
        paused={props.paused ?? false}
        onOpenBot={props.onOpenBot ?? (() => {})}
        onChanged={() => {}}
      />
    </TooltipProvider>,
  );
  return fake;
}

async function openTemplate(id: string) {
  const card = await screen.findByTestId(`template-${id}`);
  fireEvent.click(within(card).getByRole("button", { name: T("useTemplate") }));
  return screen.findByTestId("use-template-form");
}

describe("TemplateCenterPanel", () => {
  it("filters the catalog by kind and search", async () => {
    mount({});
    await screen.findByTestId("template-tpl-role");
    fireEvent.click(screen.getByRole("radio", { name: T("kindWorkflow") }));
    expect(screen.queryByTestId("template-tpl-role")).toBeNull();
    expect(screen.getByTestId("template-tpl-flow")).toBeVisible();
    fireEvent.click(screen.getByRole("radio", { name: T("kindAll") }));
    fireEvent.change(screen.getByLabelText(T("searchTemplates")), { target: { value: "tickets" } });
    expect(screen.getByTestId("template-tpl-role")).toBeVisible();
    expect(screen.queryByTestId("template-tpl-flow")).toBeNull();
  });

  it("requires a passing preflight before creating a bot, then opens its chat", async () => {
    const onOpenBot = vi.fn();
    const { find } = mount(
      {
        [`POST ${BASE}/tpl-role/preflight`]: { allowed: true, passed: true, reason: null, policyVersion: "p1" },
        [`POST ${BASE}/tpl-role/import-bot`]: { bot: { id: "bot-9", name: "Support Agent" }, dmChannelId: "dm-1", provenance: { id: "a1", asset_key: "tpl-role", asset_version: "1.2.0" } },
      },
      { onOpenBot },
    );
    const form = await openTemplate("tpl-role");
    const create = within(form).getByRole("button", { name: T("createBot") });
    expect(create).toBeDisabled();
    expect(within(form).getByText(T("preflightFirst"))).toBeVisible();
    fireEvent.click(within(form).getByRole("button", { name: T("runPreflight") }));
    expect(await within(form).findByText(T("preflightPassed"))).toBeVisible();
    expect(find("POST", `${BASE}/tpl-role/preflight`)[0].body).toEqual({ version: "1.2.0", kind: "bot_role" });
    expect(create).toBeEnabled();
    fireEvent.click(create);
    await waitFor(() => expect(find("POST", `${BASE}/tpl-role/import-bot`)).toHaveLength(1));
    expect(find("POST", `${BASE}/tpl-role/import-bot`)[0].body).toEqual({ version: "1.2.0", name: "Support Agent" });
    fireEvent.click(await screen.findByRole("button", { name: T("openBotChat") }));
    expect(onOpenBot).toHaveBeenCalledWith("bot-9");
  });

  it("keeps creation locked when preflight is refused, with the reason shown", async () => {
    mount({ [`POST ${BASE}/tpl-role/preflight`]: { allowed: false, passed: false, reason: "plugin not authorized" } });
    const form = await openTemplate("tpl-role");
    fireEvent.click(within(form).getByRole("button", { name: T("runPreflight") }));
    expect(await within(form).findByRole("alert")).toHaveTextContent("plugin not authorized");
    expect(within(form).getByRole("button", { name: T("createBot") })).toBeDisabled();
  });

  it("invalidates a passed preflight as soon as any checked input changes", async () => {
    mount({ [`POST ${BASE}/tpl-flow/preflight`]: { allowed: true, passed: true } });
    const form = await openTemplate("tpl-flow");
    fireEvent.click(within(form).getByRole("combobox", { name: T("projectId") }));
    fireEvent.click(await screen.findByRole("option", { name: /Alpha Project/ }));
    fireEvent.click(within(form).getByRole("button", { name: T("runPreflight") }));
    await within(form).findByText(T("preflightPassed"));
    fireEvent.click(within(form).getByRole("combobox", { name: T("projectId") }));
    fireEvent.click(await screen.findByRole("option", { name: /Beta Project/ }));
    expect(await within(form).findByText(T("preflightStale"))).toBeVisible();
    expect(within(form).getByRole("button", { name: T("instantiateWorkflow") })).toBeDisabled();
  });

  it("rejects unsafe knowledge mount paths", async () => {
    mount({});
    const form = await openTemplate("tpl-role");
    fireEvent.click(within(form).getByRole("button", { name: T("addKnowledgeMount") }));
    fireEvent.change(within(form).getByLabelText(T("knowledgeFileId")), { target: { value: "kf-1" } });
    fireEvent.change(within(form).getByLabelText(T("mountPath")), { target: { value: "../escape.txt" } });
    expect(within(form).getByText(T("errMountPath"))).toBeVisible();
    expect(within(form).getByRole("button", { name: T("runPreflight") })).toBeDisabled();
    fireEvent.change(within(form).getByLabelText(T("mountPath")), { target: { value: "knowledge/handbook.pdf" } });
    expect(within(form).getByRole("button", { name: T("runPreflight") })).toBeEnabled();
  });

  it("needs approval, project, environment and a role slot before instantiating a workflow", async () => {
    const { find } = mount({
      [`POST ${BASE}/tpl-flow/preflight`]: { allowed: true, passed: true },
      [`POST ${BASE}/tpl-flow/instantiate-outcome`]: { outcome: { id: "oc-1", title: "Weekly Report" }, provenance: null },
    });
    const form = await openTemplate("tpl-flow");
    const preflight = within(form).getByRole("button", { name: T("runPreflight") });
    expect(preflight).toBeDisabled();
    fireEvent.click(within(form).getByRole("combobox", { name: T("projectId") }));
    fireEvent.click(await screen.findByRole("option", { name: /Alpha Project/ }));
    expect(preflight).toBeEnabled();
    fireEvent.click(preflight);
    await within(form).findByText(T("preflightPassed"));
    expect(find("POST", `${BASE}/tpl-flow/preflight`)[0].body).toEqual({
      version: "2.0.0",
      kind: "outcome_workflow",
      projectId: "proj-1",
      executionEnvironmentId: "",
      authorizedPlugins: ["github"],
    });
    const instantiate = within(form).getByRole("button", { name: T("instantiateWorkflow") });
    expect(instantiate).toBeDisabled();
  });

  it("instantiates a workflow with explicit approval and role mappings", async () => {
    const { find } = mount({
      [`POST ${BASE}/tpl-flow/preflight`]: { allowed: true, passed: true },
      [`POST ${BASE}/tpl-flow/instantiate-outcome`]: { outcome: { id: "oc-1", title: "Weekly Report" }, provenance: null },
    });
    const form = await openTemplate("tpl-flow");
    fireEvent.click(within(form).getByRole("combobox", { name: T("projectId") }));
    fireEvent.click(await screen.findByRole("option", { name: /Alpha Project/ }));
    fireEvent.change(within(form).getByLabelText(T("executionEnvironmentId")), { target: { value: "env-1" } });
    fireEvent.change(within(form).getByLabelText(T("roleSlotName")), { target: { value: "author" } });
    fireEvent.change(within(form).getByLabelText(T("roleSlotAssignee")), { target: { value: "bob" } });
    fireEvent.click(within(form).getByRole("switch", { name: T("reauthConfirm") }));
    fireEvent.click(within(form).getByRole("button", { name: T("runPreflight") }));
    await within(form).findByText(T("preflightPassed"));
    fireEvent.click(within(form).getByRole("button", { name: T("instantiateWorkflow") }));
    await waitFor(() => expect(find("POST", `${BASE}/tpl-flow/instantiate-outcome`)).toHaveLength(1));
    expect(find("POST", `${BASE}/tpl-flow/instantiate-outcome`)[0].body).toMatchObject({
      version: "2.0.0",
      approvalConfirmed: true,
      projectId: "proj-1",
      executionEnvironmentId: "env-1",
      roleSlotMappings: { author: "bob" },
      authorizedPlugins: ["github"],
    });
    expect(await screen.findByText(new RegExp(T("outcomeCreated")))).toBeVisible();
  });

  it("shows a server-side template block after preflight as an error without creating anything", async () => {
    mount({
      [`POST ${BASE}/tpl-role/preflight`]: { allowed: true, passed: true },
      [`POST ${BASE}/tpl-role/import-bot`]: () => {
        throw apiError(403, "enterprise_template_blocked", "template revoked");
      },
    });
    const form = await openTemplate("tpl-role");
    fireEvent.click(within(form).getByRole("button", { name: T("runPreflight") }));
    await within(form).findByText(T("preflightPassed"));
    fireEvent.click(within(form).getByRole("button", { name: T("createBot") }));
    expect(await within(form).findByRole("alert")).toHaveTextContent(T("errTemplateBlocked"));
  });

  it("offers reauthorization only for paused provenance and calls the reauthorize route", async () => {
    const { find } = mount({
      [`GET ${BASE}/provenance`]: {
        provenance: [
          { id: "p1", asset_key: "tpl-flow", asset_version: "2.0.0", policy_status: "paused", entity_type: "outcome", entity_id: "oc-1" },
          { id: "p2", asset_key: "tpl-role", asset_version: "1.2.0", policy_status: "active", entity_type: "bot", entity_id: "bot-1" },
        ],
      },
      [`POST ${BASE}/provenance/outcome/oc-1/reauthorize`]: { provenance: { id: "p1", policy_status: "active" } },
    });
    const paused = await screen.findByTestId("provenance-p1");
    expect(within(screen.getByTestId("provenance-p2")).queryByRole("button", { name: T("reauthorize") })).toBeNull();
    fireEvent.click(within(paused).getByRole("button", { name: T("reauthorize") }));
    const dialog = await screen.findByRole("dialog");
    const confirm = within(dialog).getAllByRole("button", { name: T("reauthorize") }).at(-1)!;
    expect(confirm).toBeDisabled();
    expect(find("POST", `${BASE}/provenance/outcome/oc-1/reauthorize`)).toHaveLength(0);
    fireEvent.click(within(dialog).getByRole("switch", { name: T("reauthConfirm") }));
    fireEvent.click(confirm);
    await waitFor(() => expect(find("POST", `${BASE}/provenance/outcome/oc-1/reauthorize`)).toHaveLength(1));
    expect(find("POST", `${BASE}/provenance/outcome/oc-1/reauthorize`)[0].body).toEqual({ approvalConfirmed: true });
  });

  it("locks the use buttons and explains when the Hub denies template use", async () => {
    mount({ [`GET ${BASE}/permissions`]: { canInstantiate: false } });
    const card = await screen.findByTestId("template-tpl-role");
    expect(await screen.findByTestId("templates-use-denied")).toHaveTextContent(T("useNotPermitted"));
    expect(within(card).getByRole("button", { name: T("useTemplate") })).toBeDisabled();
  });

  it("disables using templates while paused", async () => {
    mount({}, { paused: true });
    const card = await screen.findByTestId("template-tpl-role");
    expect(within(card).getByRole("button", { name: T("useTemplate") })).toBeDisabled();
  });
});
