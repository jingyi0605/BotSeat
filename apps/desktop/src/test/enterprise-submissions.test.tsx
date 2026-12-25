import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { createEnterpriseClient } from "../features/enterprise/client";
import { SubmissionPanel } from "../features/enterprise/SubmissionPanel";
import { entTranslate } from "../i18n/enterprise";
import { T, apiError, fakeEnterpriseApi, type RouteHandler } from "./enterprise-fixtures";

const BASE = "/api/enterprise/templates";

function mount(routes: Record<string, RouteHandler | unknown>, props: { paused?: boolean } = {}) {
  const fake = fakeEnterpriseApi({
    [`GET ${BASE}/permissions`]: { canSubmit: true },
    [`GET ${BASE}/submissions/mine`]: { items: [] },
    ...routes,
  });
  render(
    <TooltipProvider>
      <SubmissionPanel
        client={createEnterpriseClient(fake.api)!}
        t={(k, v) => entTranslate("en-US", k, v)}
        locale="en-US"
        bots={[]}
        paused={props.paused ?? false}
      />
    </TooltipProvider>,
  );
  return fake;
}

const clean = { clean: true, strippedFields: ["meta.ownerEmail"], blockers: [], sanitizedPayload: {}, digest: "abcdef0123456789" };
const blocked = {
  clean: false,
  strippedFields: [],
  blockers: [{ path: "requiredPlugins[0]", rule: "unauthorized_plugin", message: "plugin evil is not on the whitelist" }],
  sanitizedPayload: {},
  digest: "",
};

function fillRole(wizard: HTMLElement) {
  fireEvent.change(within(wizard).getByLabelText(T("botName")), { target: { value: "Helper" } });
  fireEvent.change(within(wizard).getByLabelText(T("roleInstructions")), { target: { value: "Be helpful" } });
}

describe("SubmissionPanel wizard", () => {
  it("only enables submit after a clean, fresh preview", async () => {
    const { find } = mount({
      [`POST ${BASE}/export-preview`]: clean,
      [`POST ${BASE}/submissions`]: { submission: { submissionId: "sub-1" }, digest: "abcdef0123456789", strippedFields: [] },
    });
    const wizard = await screen.findByTestId("submission-wizard");
    const submit = within(wizard).getByRole("button", { name: T("submitForReview") });
    expect(submit).toBeDisabled();
    fillRole(wizard);
    fireEvent.click(within(wizard).getByRole("button", { name: T("previewExport") }));
    expect(await within(wizard).findByText(new RegExp(T("previewClean")))).toBeVisible();
    expect(within(wizard).getByText(/meta\.ownerEmail/)).toBeVisible();
    expect(submit).toBeEnabled();
    fireEvent.click(submit);
    await waitFor(() => expect(find("POST", `${BASE}/submissions`)).toHaveLength(1));
    expect(find("POST", `${BASE}/submissions`)[0].body).toMatchObject({
      kind: "bot_role",
      payload: { name: "Helper", instructions: "Be helpful" },
    });
    expect(await within(wizard).findByText(/sub-1/)).toBeVisible();
  });

  it("invalidates the preview on any edit so stale content can never be submitted", async () => {
    mount({ [`POST ${BASE}/export-preview`]: clean });
    const wizard = await screen.findByTestId("submission-wizard");
    fillRole(wizard);
    fireEvent.click(within(wizard).getByRole("button", { name: T("previewExport") }));
    await within(wizard).findByText(new RegExp(T("previewClean")));
    fireEvent.change(within(wizard).getByLabelText(T("roleInstructions")), { target: { value: "Be helpful and rude" } });
    expect(await within(wizard).findByText(T("previewStale"))).toBeVisible();
    expect(within(wizard).getByRole("button", { name: T("submitForReview") })).toBeDisabled();
  });

  it("shows whitelist blockers and keeps submit locked", async () => {
    mount({ [`POST ${BASE}/export-preview`]: blocked });
    const wizard = await screen.findByTestId("submission-wizard");
    fillRole(wizard);
    fireEvent.click(within(wizard).getByRole("button", { name: T("previewExport") }));
    const preview = await screen.findByTestId("export-preview");
    expect(within(preview).getByRole("alert")).toHaveTextContent(T("previewBlocked"));
    expect(within(preview).getByText(T("ruleWhitelist"))).toBeVisible();
    expect(within(preview).getByText(/plugin evil is not on the whitelist/)).toBeVisible();
    expect(within(wizard).getByRole("button", { name: T("submitForReview") })).toBeDisabled();
  });

  it("reports a server-side sanitization block even if the preview looked clean", async () => {
    mount({
      [`POST ${BASE}/export-preview`]: clean,
      [`POST ${BASE}/submissions`]: () => {
        throw apiError(422, "template_sanitization_blocked", "blocked", { blockers: [] });
      },
    });
    const wizard = await screen.findByTestId("submission-wizard");
    fillRole(wizard);
    fireEvent.click(within(wizard).getByRole("button", { name: T("previewExport") }));
    await within(wizard).findByText(new RegExp(T("previewClean")));
    fireEvent.click(within(wizard).getByRole("button", { name: T("submitForReview") }));
    expect(await within(wizard).findByRole("alert")).toHaveTextContent(T("errBlocked"));
  });

  it("explains missing submit permission and keeps submit disabled", async () => {
    mount({ [`GET ${BASE}/permissions`]: { canSubmit: false }, [`POST ${BASE}/export-preview`]: clean });
    const wizard = await screen.findByTestId("submission-wizard");
    expect(await within(wizard).findByText(T("submitNotPermitted"))).toBeVisible();
    fillRole(wizard);
    fireEvent.click(within(wizard).getByRole("button", { name: T("previewExport") }));
    await within(wizard).findByText(new RegExp(T("previewClean")));
    expect(within(wizard).getByRole("button", { name: T("submitForReview") })).toBeDisabled();
  });

  it("validates workflow JSON before allowing a preview", async () => {
    mount({});
    const wizard = await screen.findByTestId("submission-wizard");
    fireEvent.click(within(wizard).getByRole("radio", { name: T("kindWorkflow") }));
    fireEvent.change(within(wizard).getByLabelText(T("workflowJson")), { target: { value: "{ not json" } });
    expect(within(wizard).getByText(T("errInvalidJson"))).toBeVisible();
    expect(within(wizard).getByRole("button", { name: T("previewExport") })).toBeDisabled();
  });
});

describe("SubmissionPanel other tabs", () => {
  it("lists my submissions with review notes", async () => {
    mount({
      [`GET ${BASE}/submissions/mine`]: {
        items: [{ id: "s1", title: "Support Agent", kind: "bot_role", status: "rejected", reviewNote: "Needs a clearer scope", createdAt: "2026-12-20T08:00:00Z" }],
      },
    });
    fireEvent.click(await screen.findByRole("radio", { name: T("subMine") }));
    const list = await screen.findByTestId("my-submissions");
    expect(await within(list).findByText("Support Agent")).toBeVisible();
    expect(within(list).getByText("rejected")).toBeVisible();
    expect(within(list).getByText("Needs a clearer scope")).toBeVisible();
  });

  it("uploads a knowledge file and shows its id and digest", async () => {
    const { find } = mount({
      [`POST ${BASE}/knowledge-files`]: () =>
        new Response(JSON.stringify({ knowledgeFile: { id: "kf-7", name: "handbook.txt" }, sha256: "a".repeat(64) }), {
          headers: { "content-type": "application/json" },
        }),
    });
    fireEvent.click(await screen.findByRole("radio", { name: T("subKnowledge") }));
    const input = await screen.findByTestId("knowledge-file-input");
    fireEvent.change(input, { target: { files: [new File(["hello"], "handbook.txt", { type: "text/plain" })] } });
    const card = await screen.findByTestId("kf-kf-7");
    expect(card).toHaveTextContent("handbook.txt");
    expect(card).toHaveTextContent("kf-7");
    expect(find("POST", `${BASE}/knowledge-files`)).toHaveLength(1);
  });
});
