import { useState } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { createEnterpriseClient } from "../features/enterprise/client";
import { DelegationsPanel, groupDelegation } from "../features/enterprise/DelegationsPanel";
import { entTranslate } from "../i18n/enterprise";
import { TooltipProvider } from "../components/ui/Tooltip";
import { T, apiError, delegationRow, fakeEnterpriseApi, type RouteHandler } from "./enterprise-fixtures";
import { normalizeDelegation } from "../features/enterprise/client";

const BASE = "/api/enterprise/collab/delegations";

function mount(
  routes: Record<string, RouteHandler | unknown>,
  props: Partial<React.ComponentProps<typeof DelegationsPanel>> = {},
) {
  const fake = fakeEnterpriseApi(routes);
  const client = createEnterpriseClient(fake.api)!;
  const onChanged = () => {};
  // Mirrors the center modal: the directory hand-off is cleared once the dialog closes.
  function Host() {
    const [composeFor, setComposeFor] = useState<string | null>(props.composeFor ?? null);
    return (
      <DelegationsPanel
        client={client}
        t={(k, v) => entTranslate("en-US", k, v)}
        locale="en-US"
        bots={[]}
        paused={false}
        refreshSeq={0}
        onChanged={onChanged}
        {...props}
        composeFor={composeFor}
        onComposeHandled={() => setComposeFor(null)}
      />
    );
  }
  render(
    <TooltipProvider>
      <Host />
    </TooltipProvider>,
  );
  return fake;
}

const inboundPending = delegationRow();
const outboundDelivered = delegationRow({
  id: "d-2",
  direction: "outbound",
  status: "delivered",
  sender_user_id: "bob",
  recipient_user_id: "carol",
  acceptance_lock_version: 5,
  payload: { title: "Audit", instructions: "Check", riskLevel: "low", delivery: { summaryText: "All good" } },
});

describe("DelegationsPanel", () => {
  it("groups needs-me work first and keeps terminal states in done", () => {
    expect(groupDelegation(normalizeDelegation(inboundPending))).toBe("attention");
    expect(groupDelegation(normalizeDelegation(outboundDelivered))).toBe("attention");
    expect(groupDelegation(normalizeDelegation(delegationRow({ status: "in_progress" })))).toBe("active");
    expect(groupDelegation(normalizeDelegation(delegationRow({ status: "verified_accepted" })))).toBe("done");
    expect(groupDelegation(normalizeDelegation(delegationRow({ status: "revoked_aborted" })))).toBe("done");
  });

  it("shows inbound items by default and switches to sent ones", async () => {
    mount({ [`GET ${BASE}`]: { delegations: [inboundPending, outboundDelivered] } });
    expect(await screen.findByText("Prepare report")).toBeVisible();
    expect(screen.queryByText("Audit")).toBeNull();
    fireEvent.click(screen.getByRole("radio", { name: /Sent/ }));
    expect(await screen.findByText("Audit")).toBeVisible();
  });

  it("accepts an inbound delegation with the selected executor and swaps in the server record", async () => {
    const { find } = mount({
      [`GET ${BASE}`]: { delegations: [inboundPending] },
      [`POST ${BASE}/d-1/decision`]: { delegation: delegationRow({ status: "accepted", acceptance_lock_version: 2 }) },
    });
    const card = await screen.findByTestId("delegation-d-1");
    fireEvent.click(within(card).getByRole("button", { name: T("accept") }));
    await waitFor(() => expect(within(screen.getByTestId("delegation-d-1")).getByText(T("status_accepted"))).toBeVisible());
    expect(find("POST", `${BASE}/d-1/decision`)[0].body).toEqual({ decision: "accept" });
  });

  it("rejects with an optional reason", async () => {
    const { find } = mount({
      [`GET ${BASE}`]: { delegations: [inboundPending] },
      [`POST ${BASE}/d-1/decision`]: { delegation: delegationRow({ status: "rejected" }) },
    });
    const card = await screen.findByTestId("delegation-d-1");
    fireEvent.click(within(card).getByRole("button", { name: T("reject") }));
    fireEvent.change(within(card).getByLabelText(T("reasonOptional")), { target: { value: "no capacity" } });
    fireEvent.click(within(card).getAllByRole("button", { name: T("reject") }).at(-1)!);
    await waitFor(() => expect(find("POST", `${BASE}/d-1/decision`)).toHaveLength(1));
    expect(find("POST", `${BASE}/d-1/decision`)[0].body).toEqual({ decision: "reject", reason: "no capacity" });
  });

  it("reports progress and delivers with a required summary", async () => {
    const { find } = mount({
      [`GET ${BASE}`]: { delegations: [delegationRow({ status: "accepted" })] },
      [`POST ${BASE}/d-1/progress`]: { delegation: delegationRow({ status: "in_progress" }) },
      [`POST ${BASE}/d-1/deliver`]: { delegation: delegationRow({ status: "delivered" }), delivery: {} },
    });
    const card = await screen.findByTestId("delegation-d-1");
    fireEvent.click(within(card).getByRole("button", { name: T("reportProgress") }));
    expect(within(card).getAllByRole("textbox")).toHaveLength(1);
    const send = within(card).getByRole("button", { name: T("send") });
    expect(send).toBeDisabled();
    fireEvent.change(within(card).getByLabelText(T("summaryRequired")), { target: { value: "Halfway" } });
    expect(send).toBeEnabled();
    fireEvent.click(send);
    await waitFor(() => expect(find("POST", `${BASE}/d-1/progress`)).toHaveLength(1));
    expect(find("POST", `${BASE}/d-1/progress`)[0].body).toEqual({ summaryText: "Halfway" });
    // After progress the card is in_progress; delivery is still available.
    fireEvent.click(await within(screen.getByTestId("delegation-d-1")).findByRole("button", { name: T("deliver") }));
    const deliverCard = screen.getByTestId("delegation-d-1");
    expect(within(deliverCard).getAllByRole("textbox")).toHaveLength(1);
    fireEvent.change(within(deliverCard).getByLabelText(T("summaryRequired")), { target: { value: "Done" } });
    fireEvent.click(within(deliverCard).getAllByRole("button", { name: T("deliver") }).at(-1)!);
    await waitFor(() => expect(find("POST", `${BASE}/d-1/deliver`)).toHaveLength(1));
    expect(find("POST", `${BASE}/d-1/deliver`)[0].body).toMatchObject({
      summaryText: "Done",
      authorizedEvidenceRefs: [],
      uncoveredGaps: [],
      needsVerification: false,
    });
  });

  it("surfaces an outbound privacy violation and keeps the form so nothing is lost", async () => {
    mount({
      [`GET ${BASE}`]: { delegations: [delegationRow({ status: "accepted" })] },
      [`POST ${BASE}/d-1/progress`]: () => {
        throw apiError(400, "outbound_privacy_violation", "field transcript is not allowed");
      },
    });
    const card = await screen.findByTestId("delegation-d-1");
    fireEvent.click(within(card).getByRole("button", { name: T("reportProgress") }));
    fireEvent.change(within(card).getByLabelText(T("summaryRequired")), { target: { value: "x" } });
    fireEvent.click(within(card).getByRole("button", { name: T("send") }));
    expect(await within(card).findByRole("alert")).toHaveTextContent(T("errPrivacy"));
    expect(within(card).getByLabelText(T("summaryRequired"))).toHaveValue("x");
  });

  it("accepts a delivery with the lock version read from the list, and reloads when it is stale", async () => {
    let listCalls = 0;
    const { find } = mount({
      [`GET ${BASE}`]: () => {
        listCalls += 1;
        return { delegations: [outboundDelivered] };
      },
      [`POST ${BASE}/d-2/acceptance`]: () => {
        throw apiError(409, "delegation_late_receipt_rejected");
      },
    });
    fireEvent.click(await screen.findByRole("radio", { name: /Sent/ }));
    const card = await screen.findByTestId("delegation-d-2");
    fireEvent.click(within(card).getByRole("button", { name: T("acceptDelivery") }));
    expect(await within(card).findByRole("alert")).toHaveTextContent(T("errStale"));
    expect(find("POST", `${BASE}/d-2/acceptance`)[0].body).toEqual({ decision: "accept", expectedAcceptanceLockVersion: 5 });
    await waitFor(() => expect(listCalls).toBeGreaterThan(1));
  });

  it("requests rework with feedback", async () => {
    const { find } = mount({
      [`GET ${BASE}`]: { delegations: [outboundDelivered] },
      [`POST ${BASE}/d-2/acceptance`]: { delegation: delegationRow({ id: "d-2", direction: "outbound", status: "rework_requested" }) },
    });
    fireEvent.click(await screen.findByRole("radio", { name: /Sent/ }));
    const card = await screen.findByTestId("delegation-d-2");
    fireEvent.click(within(card).getByRole("button", { name: T("requestRework") }));
    fireEvent.change(within(card).getByLabelText(T("reworkFeedback")), { target: { value: "Add numbers" } });
    fireEvent.click(within(card).getAllByRole("button", { name: T("requestRework") }).at(-1)!);
    await waitFor(() => expect(find("POST", `${BASE}/d-2/acceptance`)).toHaveLength(1));
    expect(find("POST", `${BASE}/d-2/acceptance`)[0].body).toEqual({
      decision: "rework",
      expectedAcceptanceLockVersion: 5,
      feedback: "Add numbers",
    });
  });

  it("lets the sender cancel a pending outbound delegation", async () => {
    const pending = delegationRow({ id: "d-3", direction: "outbound", payload: { title: "Mine", instructions: "i", riskLevel: "low" } });
    const { find } = mount({
      [`GET ${BASE}`]: { delegations: [pending] },
      [`POST ${BASE}/d-3/decision`]: { delegation: { ...pending, status: "cancelled" } },
    });
    fireEvent.click(await screen.findByRole("radio", { name: /Sent/ }));
    fireEvent.click(await screen.findByRole("button", { name: T("cancelDelegation") }));
    await waitFor(() => expect(find("POST", `${BASE}/d-3/decision`)).toHaveLength(1));
    expect(find("POST", `${BASE}/d-3/decision`)[0].body).toEqual({ decision: "cancel" });
  });

  it("does not offer the initiator or already-handled colleagues as forward targets, and clears forms after success", async () => {
    const accepted = delegationRow({
      status: "accepted",
      origin_scope_ceiling: {
        originInitiatorUserId: "alice",
        originOutcomeRef: "oc-1",
        originScopeCeiling: { allowedResources: [], maxForwardDepth: 3 },
        hopCount: 1,
        visitedUserIds: ["alice", "dave"],
      },
    });
    mount({
      [`GET ${BASE}`]: { delegations: [accepted] },
      "GET /api/enterprise/collab/directory": {
        members: ["alice", "dave", "erin"].map((u) => ({ userId: u, displayName: u.toUpperCase(), memberType: "member", delegatable: true })),
      },
      [`POST ${BASE}/d-1/progress`]: { delegation: delegationRow({ status: "in_progress" }) },
    });
    const card = await screen.findByTestId("delegation-d-1");
    fireEvent.click(within(card).getByRole("button", { name: T("forward") }));
    fireEvent.click(await within(card).findByRole("combobox", { name: T("forwardTo") }));
    expect(await screen.findByRole("option", { name: /ERIN/ })).toBeVisible();
    expect(screen.queryByRole("option", { name: /ALICE/ })).toBeNull();
    expect(screen.queryByRole("option", { name: /DAVE/ })).toBeNull();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });

    // Progress text is cleared after success so the next form starts clean.
    fireEvent.click(within(card).getByRole("button", { name: T("reportProgress") }));
    fireEvent.change(within(card).getByLabelText(T("summaryRequired")), { target: { value: "Halfway" } });
    fireEvent.click(within(card).getByRole("button", { name: T("send") }));
    await waitFor(() => expect(within(screen.getByTestId("delegation-d-1")).getByText(T("status_in_progress"))).toBeVisible());
    fireEvent.click(within(screen.getByTestId("delegation-d-1")).getByRole("button", { name: T("deliver") }));
    expect(within(screen.getByTestId("delegation-d-1")).getByLabelText(T("summaryRequired"))).toHaveValue("");
  });

  it("reloads the list when refreshSeq changes (enterprise.* events / reconnect)", async () => {
    let calls = 0;
    const fake = fakeEnterpriseApi({
      [`GET ${BASE}`]: () => {
        calls += 1;
        return { delegations: [inboundPending] };
      },
    });
    const client = createEnterpriseClient(fake.api)!;
    const ui = (seq: number) => (
      <TooltipProvider>
        <DelegationsPanel
          client={client}
          t={(k, v) => entTranslate("en-US", k, v)}
          locale="en-US"
          bots={[]}
          paused={false}
          refreshSeq={seq}
          composeFor={null}
          onComposeHandled={() => {}}
          onChanged={() => {}}
        />
      </TooltipProvider>
    );
    const view = render(ui(0));
    await screen.findByTestId("delegation-d-1");
    expect(calls).toBe(1);
    view.rerender(ui(1));
    await waitFor(() => expect(calls).toBe(2));
  });

  it("refreshes silently on background refreshSeq without flashing a spinner, and spins only on manual refresh", async () => {
    const pending: { resolve: ((v: unknown) => void) | null } = { resolve: null };
    let calls = 0;
    const fake = fakeEnterpriseApi({
      [`GET ${BASE}`]: () => {
        calls += 1;
        if (calls === 1) return { delegations: [inboundPending] };
        return new Promise((resolve) => {
          pending.resolve = resolve;
        });
      },
    });
    const client = createEnterpriseClient(fake.api)!;
    const ui = (seq: number) => (
      <TooltipProvider>
        <DelegationsPanel
          client={client}
          t={(k, v) => entTranslate("en-US", k, v)}
          locale="en-US"
          bots={[]}
          paused={false}
          refreshSeq={seq}
          composeFor={null}
          onComposeHandled={() => {}}
          onChanged={() => {}}
        />
      </TooltipProvider>
    );
    const view = render(ui(0));
    await screen.findByTestId("delegation-d-1");
    const refreshBtn = screen.getByRole("button", { name: T("refresh") });
    expect(view.container.querySelector(".animate-spin")).toBeNull();

    // Background refreshSeq change fetches silently without flashing any spinner.
    view.rerender(ui(1));
    await waitFor(() => expect(calls).toBe(2));
    expect(view.container.querySelector(".animate-spin")).toBeNull();
    pending.resolve?.({ delegations: [inboundPending] });

    // Explicit manual refresh spins the refresh button icon until complete.
    fireEvent.click(refreshBtn);
    await waitFor(() => expect(calls).toBe(3));
    expect(refreshBtn.querySelector(".animate-spin")).not.toBeNull();
    pending.resolve?.({ delegations: [inboundPending] });
    await waitFor(() => expect(refreshBtn.querySelector(".animate-spin")).toBeNull());
  });

  it("disables every write while enterprise access is paused", async () => {
    mount({ [`GET ${BASE}`]: { delegations: [inboundPending] } }, { paused: true });
    const card = await screen.findByTestId("delegation-d-1");
    for (const name of [T("accept"), T("narrowAccept"), T("reject")]) {
      expect(within(card).getByRole("button", { name })).toBeDisabled();
    }
    expect(screen.getByRole("button", { name: T("newDelegation") })).toBeDisabled();
  });

  it("shows the handoff count without a numeric ceiling and still allows forwarding", async () => {
    const received = delegationRow({
      status: "accepted",
      origin_scope_ceiling: {
        originInitiatorUserId: "alice", originOutcomeRef: "oc-1", visitedUserIds: ["alice"],
        originScopeCeiling: { allowedResources: [], maxForwardDepth: 0xffff_ffff }, hopCount: 14,
      },
    });
    mount({ [`GET ${BASE}`]: { delegations: [received] } });
    const card = await screen.findByTestId("delegation-d-1");
    fireEvent.click(within(card).getByRole("button", { name: T("expand") }));
    expect(within(card).getByText("14")).toBeVisible();
    expect(card).not.toHaveTextContent("4294967295");
    expect(within(card).getByRole("button", { name: T("forward") })).toBeEnabled();
  });

  it("reveals the origin chain details only when the card is expanded", async () => {
    mount({ [`GET ${BASE}`]: { delegations: [inboundPending] } });
    const card = await screen.findByTestId("delegation-d-1");
    expect(within(card).queryByText(T("originInitiator"))).toBeNull();
    fireEvent.click(within(card).getByRole("button", { name: T("expand") }));
    expect(within(card).getByText(T("originInitiator"))).toBeVisible();
    expect(within(card).getByText("Summarize Q3")).toBeVisible();
  });

  it("shortens long single-line titles without cutting the instructions or splitting Unicode", async () => {
    const { find } = mount({
      [`GET ${BASE}`]: { delegations: [] },
      "GET /api/enterprise/collab/directory": {
        members: [{ userId: "carol", displayName: "Carol", memberType: "member", delegatable: true }],
      },
      [`POST ${BASE}`]: { delegation: delegationRow({ direction: "outbound" }) },
    }, { composeFor: "carol" });
    const dialog = await screen.findByRole("dialog");
    const instructions = "🌍".repeat(51);
    fireEvent.change(within(dialog).getByRole("textbox"), { target: { value: instructions } });
    const submit = within(dialog).getByRole("button", { name: T("sendDelegation") });
    await waitFor(() => expect(submit).toBeEnabled());
    fireEvent.click(submit);
    await waitFor(() => expect(find("POST", BASE)[0].body).toMatchObject({
      title: "🌍".repeat(47) + "…", instructions,
    }));
  });

  it("creates a delegation with one idempotency key and switches to Sent", async () => {
    const created = delegationRow({
      id: "d-9",
      direction: "outbound",
      sender_user_id: "bob",
      recipient_user_id: "carol",
      payload: { title: "Brand new", instructions: "Do it", riskLevel: "medium" },
    });
    let rows: unknown[] = [];
    const { find } = mount(
      {
        [`GET ${BASE}`]: () => ({ delegations: rows }),
        "GET /api/enterprise/collab/directory": {
          members: [{ userId: "carol", displayName: "Carol", memberType: "member", delegatable: true }],
        },
        [`POST ${BASE}`]: () => {
          rows = [created];
          return { delegation: created };
        },
      },
      { composeFor: "carol" },
    );
    const dialog = await screen.findByRole("dialog", { name: T("newDelegation") });
    expect(dialog).not.toHaveTextContent(T("risk"));
    expect(dialog).not.toHaveTextContent("No extra resource access");
    expect(dialog).not.toHaveTextContent(T("maxForwardDepth"));
    expect(within(dialog).getAllByRole("textbox")).toHaveLength(1);
    expect(find("GET", "/api/enterprise/collab/directory?forDelegation=true")).toHaveLength(1);
    const recipient = within(dialog).getByRole("combobox", { name: T("recipient") });
    await waitFor(() => expect(recipient).toHaveClass("bs-colleague-select"));
    expect(recipient.querySelector(".bs-colleague-avatar")).toHaveTextContent("C");
    const input = within(dialog).getByLabelText(T("delegationInstructions"));
    fireEvent.change(input, { target: { value: "   " } });
    expect(within(dialog).getByRole("button", { name: T("sendDelegation") })).toBeDisabled();
    fireEvent.change(input, { target: { value: "  Brand new\nDo it  " } });
    fireEvent.click(within(dialog).getByRole("button", { name: T("sendDelegation") }));
    await waitFor(() => expect(find("POST", BASE)).toHaveLength(1));
    const body = find("POST", BASE)[0].body as Record<string, unknown>;
    expect(body).toMatchObject({
      recipientUserId: "carol", title: "Brand new", instructions: "Brand new\nDo it", riskLevel: "medium",
      scopeCeiling: { allowedResources: [] },
    });
    expect(body.scopeCeiling).not.toHaveProperty("maxForwardDepth");
    expect(typeof body.idempotencyKey).toBe("string");
    await waitFor(() => expect(screen.getByText("Brand new")).toBeVisible());
    await waitFor(() => expect(screen.getByRole("radio", { name: /Sent/ })).toBeChecked());
  });
});
