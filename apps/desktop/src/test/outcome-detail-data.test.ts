import { describe, expect, it } from "vitest";
import { BotSeatApiError, HttpWorkspaceApi } from "../lib/api-client";
import { outcomeRecord, type OutcomeWire } from "../lib/outcome-wire";
import {
  approvalTarget,
  groupGoals,
  needsApproval,
  runningRevision,
  status,
} from "../features/outcomes/goal-model";

type Route = (init?: RequestInit) => Response | Promise<Response>;

/** Minimal HTTP router recording every call so tests can assert request counts. */
function server(routes: Record<string, Route>) {
  const calls: Array<{ method: string; path: string; body?: Record<string, unknown> }> = [];
  const fetchImpl = (async (url: string, init?: RequestInit) => {
    const path = url.replace("https://example.invalid", "");
    const method = init?.method ?? "GET";
    calls.push({ method, path, body: init?.body ? JSON.parse(String(init.body)) : undefined });
    const route = routes[`${method} ${path}`];
    if (!route) return Response.json({ error: { code: "not_found" } }, { status: 404 });
    return route(init);
  }) as typeof fetch;
  const api = new HttpWorkspaceApi({
    baseUrl: "https://example.invalid",
    getToken: () => null,
    fetchImpl,
  });
  return { api, calls };
}

const fail = () => Response.json({ error: { code: "internal" } }, { status: 500 });

const listRow: OutcomeWire = {
  id: "o1",
  kind: "standard",
  title: "Launch pricing page",
  status: "running",
  revision: 4,
  currentContractRevision: 1,
  pendingContractRevision: 2,
  planningFailed: false,
};

const v1 = { id: "r1", revision: 1, status: "approved", goalStatement: "Ship pricing page" };

const detail: OutcomeWire = {
  ...listRow,
  revisionsCount: 2,
  contractRevision: v1,
  criteria: [{ id: "c1", statement: "Page is live", required: true }],
  reviews: [{ criterion_id: "c1", result: "PASS", sequence: 1 }],
  evidence: [{ id: "e1", criterion_id: "c1", source_type: "url", credibility: "human_confirmed" }],
  workItems: [
    {
      id: "w1",
      contractRevisionId: "r1",
      title: "Build page",
      status: "running",
      displayState: "running",
      executorType: "agent",
    },
  ],
  prereviewTurnId: null,
  proposal: {
    id: "r2",
    revision: 2,
    status: "pending_approval",
    goalStatement: "Ship pricing page with Stripe tax",
    deliverables: {
      boundaries: { included: ["Stripe tax"], excluded: ["Invoicing"] },
      changeSummary: "Adds Stripe tax; extends scope to checkout",
      conflicts: [{ code: "budget", blocking: false, message: "Budget exceeds the previous plan" }],
      risks: ["Checkout downtime during rollout"],
      plan: [
        {
          key: "build",
          title: "Build page",
          botId: "b1",
          instructions: "Reuse the pricing grid",
          startAt: "2026-12-26T09:00:00Z",
          dueAt: "2026-12-27T18:00:00Z",
        },
        {
          key: "tax",
          title: "Add tax",
          botId: "b1",
          executorType: "human",
          dependsOn: ["build"],
        },
      ],
    },
    criteria: [
      { id: "c1b", statement: "Page is live", required: true },
      { id: "c2", statement: "Tax is shown at checkout", required: true },
    ],
  },
};

const page = (items: OutcomeWire[]) => () => Response.json({ items, nextCursor: null });

describe("Goal detail data contract", () => {
  it("sends the owner confirmations and the inspected revision in one acceptance request", async () => {
    const { api, calls } = server({
      "POST /api/v0/outcomes/o1/acceptance": () => Response.json({ status: "accepted" }),
      "GET /api/v0/outcomes/o1": () => Response.json({ ...listRow, pendingContractRevision: null, status: "accepted" }),
    });
    const accepted = await api.decideOutcomeAcceptance("o1", "accept", undefined, 4, ["check1", "check2"]);
    expect(accepted.status).toBe("accepted");
    expect(calls.map((c) => c.method)).toEqual(["POST", "GET"]);
    expect(calls[0].body).toMatchObject({
      decision: "approve", expectedRevision: 4, confirmedCriterionIds: ["check1", "check2"],
    });
  });

  it("accepts a human receipt in the submission request and refreshes the completed task", async () => {
    const { api, calls } = server({
      "POST /api/v0/work-items/w1/receipts": () =>
        Response.json({ receipt: { id: "rec1", status: "accepted" } }, { status: 201 }),
      "GET /api/v0/outcomes/o1": () =>
        Response.json({
          ...listRow,
          pendingContractRevision: null,
          contractRevision: v1,
          workItems: [{
            id: "w1",
            contractRevisionId: "r1",
            title: "Verify delivery",
            executorType: "human",
            status: "accepted",
            displayState: "accepted",
          }],
        }),
    });

    const result = await api.updateHumanAction("o1", "w1", "complete", "Verified", 1);
    expect(calls.map(({ method, path }) => `${method} ${path}`)).toEqual([
      "POST /api/v0/work-items/w1/receipts",
      "GET /api/v0/outcomes/o1",
    ]);
    expect(calls[0].body).toMatchObject({
      text: "Verified",
      expectedContractRevision: 1,
      autoAccept: true,
    });
    expect(result.workItems[0].status).toBe("done");
    expect(result.workItems[0].pendingReceiptId).toBeUndefined();
  });

  it("checks legacy human summaries before grouping, without fetching current summaries", async () => {
    const row = { ...listRow, status: "human_action_pending", pendingContractRevision: null };
    const { api, calls } = server({
      "GET /api/v0/outcomes?includeArchived=true&limit=100": page([
        row,
        { ...row, id: "ready", actionableHumanCount: 1 },
        { ...row, id: "blocked", status: "running", actionableHumanCount: 0 },
        { ...row, id: "unavailable" },
      ]),
      "GET /api/v0/outcomes/o1": () => Response.json({
        ...row, contractRevision: v1,
        workItems: [{
          id: "w1", executorType: "human", title: "Verify", contractRevisionId: "r1",
          status: "queued", displayState: "waiting_dependency",
        }],
      }),
      "GET /api/v0/outcomes/unavailable": () => new Response(null, { status: 404 }),
    });
    const items = await api.listOutcomes();
    const groups = groupGoals(items, new Date());
    expect(groups.goalWork.map((item) => item.id)).toEqual(["o1", "blocked"]);
    expect(groups.goalNeedsMe.map((item) => item.id)).toEqual(["ready", "unavailable"]);
    expect(calls).toHaveLength(3);
    expect(items[0].raw?.workItems).toBeUndefined();
  });

  it.each(["submitted", "review_pending"])("counts %s work only with a live receipt to review", async (state) => {
    const receipts = [{ id: "r", status: "submitted", sequence: 1, payload: { text: "Delivered" } }];
    const { api } = server({
      "GET /api/v0/outcomes/o1": () => Response.json({
        ...listRow, status: "human_action_pending", pendingContractRevision: null, contractRevision: v1,
        workItems: [{
          id: "w1", executorType: "human", title: "Verify", contractRevisionId: "r1",
          status: state, displayState: state,
        }],
      }),
      "GET /api/v0/work-items/w1": () => Response.json({ receipts }),
    });
    const pending = await api.getOutcome("o1");
    expect(pending.status).toBe("human_action_pending");
    expect(pending.workItems[0].pendingReceiptId).toBe("r");
    receipts[0].status = "rejected";
    expect((await api.getOutcome("o1")).status).toBe("running");
  });

  it("keeps a pending v2 visible in list grouping and labels while v1 runs, without detail requests", async () => {
    const { api, calls } = server({
      "GET /api/v0/outcomes?includeArchived=true&limit=100": page([listRow]),
    });
    const [row] = await api.listOutcomes();
    expect(calls).toHaveLength(1);
    expect(row.status).toBe("running");
    expect(row.contractVersion).toBe(2);
    expect(needsApproval(row)).toBe(true);
    expect(status(row)).toBe("goalApproval");
    expect(runningRevision(row)).toBe(1);
    expect(groupGoals([row], new Date()).goalNeedsMe.map((o) => o.id)).toEqual(["o1"]);
    // A list row alone never authorizes approval.
    expect(approvalTarget(row)).toBeNull();

    // Without a proposal the aggregate label is unchanged.
    expect(status({ ...row, raw: { ...row.raw!, pendingContractRevision: null } })).toBe(
      "goalWork",
    );
  });

  it("loads the core detail in one request with the proposal, planned tasks and decision notices", async () => {
    const { api, calls } = server({ "GET /api/v0/outcomes/o1": () => Response.json(detail) });
    const item = await api.getOutcome("o1");
    expect(calls.map((c) => c.path)).toEqual(["/api/v0/outcomes/o1"]);
    expect(item.contractVersion).toBe(2);
    expect(item.raw?.currentContractRevision).toBe(1);
    expect(item.raw?.contractRevision?.id).toBe("r2");
    expect(item.raw?.criteria?.map((c) => c.statement)).toEqual([
      "Page is live",
      "Tax is shown at checkout",
    ]);
    // v1 reviews and evidence must not leak into the v2 decision.
    expect(item.raw?.reviews).toEqual([]);
    expect(item.evidences).toEqual([]);
    expect(item.workItems).toEqual([
      {
        id: "plan:build",
        title: "Build page",
        kind: "bot",
        assignee: "b1",
        status: "todo",
        scheduledAt: "2026-12-26T09:00:00Z",
        dueAt: "2026-12-27T18:00:00Z",
        instructions: "Reuse the pricing grid",
      },
      {
        id: "plan:tax",
        title: "Add tax",
        kind: "human_action",
        assignee: "b1",
        status: "todo",
        prerequisites: ["Build page"],
      },
    ]);
    expect(item.decisionNotices).toEqual([
      "Adds Stripe tax; extends scope to checkout",
      "Checkout downtime during rollout",
      "Budget exceeds the previous plan",
    ]);
    expect(item.planningNotes).toEqual([]);
    expect(approvalTarget(item)).toBe(2);
    expect(runningRevision(item)).toBe(1);
    expect(status(item)).toBe("goalApproval");
  });

  it("reports no decision notices for an approved revision and invents none", async () => {
    const { api } = server({
      "GET /api/v0/outcomes/o2": () =>
        Response.json({
          ...detail,
          id: "o2",
          pendingContractRevision: null,
          proposal: null,
          contractRevision: { ...v1, deliverables: { changeSummary: "Old summary" } },
        }),
    });
    const item = await api.getOutcome("o2");
    expect(item.decisionNotices).toEqual([]);
    expect(approvalTarget(item)).toBeNull();
    expect(needsApproval(item)).toBe(false);
    expect(item.workItems.map((w) => w.id)).toEqual(["w1"]);
  });

  it("carries schedule, instructions and prerequisite titles on materialized work items", async () => {
    const { api } = server({
      "GET /api/v0/outcomes/o5": () =>
        Response.json({
          ...detail,
          id: "o5",
          pendingContractRevision: 2,
          proposal: null,
          contractRevision: { ...detail.proposal!, criteria: undefined },
          workItems: [
            {
              id: "w2",
              contractRevisionId: "r2",
              planKey: "build",
              title: "Build page",
              status: "queued",
              displayState: "queued",
              executorType: "agent",
              scheduledAt: "2026-12-26T09:00:00Z",
              instructions: "Reuse the pricing grid",
              dependsOn: [],
            },
            {
              id: "w3",
              contractRevisionId: "r2",
              planKey: "tax",
              title: "Add tax",
              status: "ready",
              displayState: "waiting_dependency",
              executorType: "human",
              dependsOn: ["build"],
            },
          ],
        }),
    });
    const item = await api.getOutcome("o5");
    expect(approvalTarget(item)).toBe(2);
    expect(item.workItems).toMatchObject([
      { id: "w2", scheduledAt: "2026-12-26T09:00:00Z", instructions: "Reuse the pricing grid" },
      { id: "w3", kind: "human_action", prerequisites: ["Build page"] },
    ]);
    expect(item.workItems[0].prerequisites).toBeUndefined();
  });

  it("approves the verified proposal, reloading detail when given a list row", async () => {
    let approved = false;
    const { api, calls } = server({
      "GET /api/v0/outcomes/o1": () =>
        Response.json(
          approved
            ? { ...detail, pendingContractRevision: null, proposal: null, currentContractRevision: 2 }
            : detail,
        ),
      "POST /api/v0/outcomes/o1/revisions/2/approve": () => {
        approved = true;
        return Response.json({});
      },
    });
    const [row] = await server({
      "GET /api/v0/outcomes?includeArchived=true&limit=100": page([listRow]),
    }).api.listOutcomes();
    const after = await api.approveOutcomeContract("o1", row);
    const post = calls.find((c) => c.method === "POST")!;
    expect(post.path).toBe("/api/v0/outcomes/o1/revisions/2/approve");
    expect(post.body).toMatchObject({ expectedRevision: 4, confirmationText: "Launch pricing page" });
    expect(calls.map((c) => c.method)).toEqual(["GET", "POST", "GET"]);
    expect(needsApproval(after)).toBe(false);
  });

  it("blocks approval when the proposal cannot be confirmed and surfaces stale rejections", async () => {
    // The server reports v3 pending but the snapshot only carries v2: unverified detail fails
    // without reloading, so a different version is never approved silently.
    const mismatched = { ...detail, pendingContractRevision: 3 };
    const { api, calls } = server({
      "GET /api/v0/outcomes/o1": () => Response.json(mismatched),
    });
    const item = await api.getOutcome("o1");
    expect(needsApproval(item)).toBe(true);
    expect(approvalTarget(item)).toBeNull();
    await expect(api.approveOutcomeContract("o1", item)).rejects.toThrow();
    const withdrawn = outcomeRecord({ ...detail, pendingContractRevision: null });
    expect(approvalTarget(withdrawn)).toBeNull();
    await expect(api.approveOutcomeContract("o1", withdrawn)).rejects.toThrow();
    const revising = outcomeRecord({ ...detail, planningActive: true });
    expect(approvalTarget(revising)).toBeNull();
    await expect(api.approveOutcomeContract("o1", revising)).rejects.toThrow();
    expect(calls.map((c) => c.method + " " + c.path)).toEqual(["GET /api/v0/outcomes/o1"]);

    // A list row showing v2 is reloaded; when v3 replaced it meanwhile, approval fails.
    const moved = server({
      "GET /api/v0/outcomes/o1": () =>
        Response.json({
          ...detail,
          pendingContractRevision: 3,
          proposal: { ...detail.proposal!, id: "r3", revision: 3 },
        }),
    });
    const [row] = await server({
      "GET /api/v0/outcomes?includeArchived=true&limit=100": page([listRow]),
    }).api.listOutcomes();
    await expect(moved.api.approveOutcomeContract("o1", row)).rejects.toThrow();
    expect(moved.calls.some((c) => c.method === "POST")).toBe(false);

    // A row that showed no pending proposal never approves one that appeared later.
    await expect(
      moved.api.approveOutcomeContract("o1", {
        ...row,
        raw: { ...row.raw!, pendingContractRevision: null },
      }),
    ).rejects.toThrow();
    expect(moved.calls.some((c) => c.method === "POST")).toBe(false);

    // Legacy server: the proposal request fails, so the detail (and approval) fail.
    const legacy = server({
      "GET /api/v0/outcomes/o1": () =>
        Response.json({ ...detail, pendingContractRevision: undefined, proposal: undefined }),
      "GET /api/v0/outcomes/o1/revisions/2": fail,
    });
    await expect(legacy.api.getOutcome("o1")).rejects.toBeInstanceOf(BotSeatApiError);
    await expect(legacy.api.approveOutcomeContract("o1")).rejects.toBeInstanceOf(BotSeatApiError);
    expect(legacy.calls.some((c) => c.method === "POST")).toBe(false);

    // A stale approval rejected by the server is reported, not treated as success.
    const stale = server({
      "GET /api/v0/outcomes/o1": () => Response.json(detail),
      "POST /api/v0/outcomes/o1/revisions/2/approve": () =>
        Response.json({ error: { code: "superseded_revision" } }, { status: 409 }),
    });
    const loaded = await stale.api.getOutcome("o1");
    await expect(stale.api.approveOutcomeContract("o1", loaded)).rejects.toMatchObject({
      code: "superseded_revision",
    });
  });

  it("falls back to the legacy proposal request and tolerates an unavailable thread", async () => {
    const { pendingContractRevision: _p, proposal: _q, planningFailed: _f, ...legacyDetail } =
      detail;
    const { api, calls } = server({
      "GET /api/v0/outcomes/o1": () => Response.json({ ...legacyDetail, status: "draft" }),
      "GET /api/v0/outcomes/o1/revisions/2": () =>
        Response.json({
          revision: { id: "r2", revision: 2, status: "pending_approval", goal_statement: "v2" },
          criteria: [{ id: "c2", statement: "Tax is shown", required: true }],
        }),
      "GET /api/v0/outcomes/o1/thread": fail,
    });
    const item = await api.getOutcome("o1");
    expect(calls.map((c) => c.path)).toEqual([
      "/api/v0/outcomes/o1",
      "/api/v0/outcomes/o1/revisions/2",
      "/api/v0/outcomes/o1/thread",
    ]);
    expect(approvalTarget(item)).toBe(2);
    expect(item.raw?.planningFailed).toBeUndefined();
  });

  it("loads the conversation and saved revisions independently without calculating a text diff", async () => {
    const thread = {
      plannerTurns: [
        {
          id: "turn-1", sequence: 1, purpose: "plan", status: "completed",
          created_at: "2026-12-24T00:00:00Z",
          payload: { prompt: "Add tax", summary: "Planned tax step" },
        },
        { id: "turn-2", sequence: 2, status: "running", payload: { text: "Revise it" } },
      ],
      reviewerTurns: [],
    };
    const {api,calls} = server({
      "GET /api/v0/outcomes/o1": () => Response.json(detail),
      "GET /api/v0/outcomes/o1/thread": () => Response.json(thread),
      "GET /api/v0/outcomes/o1/revisions": () => Response.json({revisions:[{id:"r2",revision:2}]}),
    });
    const item = await api.getOutcome("o1");
    expect(calls).toHaveLength(1);
    expect(await api.getOutcomeHistory(item)).toEqual({ plannerTurns: thread.plannerTurns });
    expect(calls).toHaveLength(2);
    expect(await api.getOutcomeRevisions("o1")).toEqual([{id:"r2",revision:2}]);
    const first = server({
      "GET /api/v0/outcomes/o3": () =>
        Response.json({
          ...detail,
          id: "o3",
          currentContractRevision: 0,
          contractRevision: null,
          proposal: { ...detail.proposal!, id: "r1", revision: 1 },
          pendingContractRevision: 1,
        }),
      "GET /api/v0/outcomes/o3/thread": () => Response.json(thread),
    });
    const v1Item = await first.api.getOutcome("o3");
    expect(await first.api.getOutcomeHistory(v1Item)).toMatchObject({
      plannerTurns: thread.plannerTurns,
    });
    expect(first.calls.some((c) => c.path.includes("/revisions/"))).toBe(false);

    // History failure rejects only the history call; the loaded proposal stays approvable.
    const broken = server({
      "GET /api/v0/outcomes/o1": () => Response.json(detail),
      "GET /api/v0/outcomes/o1/thread": fail,
      "POST /api/v0/outcomes/o1/revisions/2/approve": () => Response.json({}),
    });
    const loaded = await broken.api.getOutcome("o1");
    await expect(broken.api.getOutcomeHistory(loaded)).rejects.toBeInstanceOf(BotSeatApiError);
    await broken.api.approveOutcomeContract("o1", loaded, "Approved with comment");
    expect(broken.calls.find(c => c.method === "POST")?.body).toMatchObject({ confirmationText: "Approved with comment" });
    expect(broken.calls.filter((c) => c.method === "POST").map((c) => c.path)).toEqual([
      "/api/v0/outcomes/o1/revisions/2/approve",
    ]);
  });

  it("flags planning failure from list rows without loading the thread", async () => {
    const { api, calls } = server({
      "GET /api/v0/outcomes?includeArchived=true&limit=100": page([
        {
          ...listRow,
          id: "o4",
          status: "draft",
          currentContractRevision: 0,
          pendingContractRevision: null,
          planningFailed: true,
        },
      ]),
    });
    const [row] = await api.listOutcomes();
    expect(calls).toHaveLength(1);
    expect(groupGoals([row], new Date()).goalNeedsMe.map((o) => o.id)).toEqual(["o4"]);
    expect(needsApproval(row)).toBe(false);
  });
});
