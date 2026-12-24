import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { displayDate, shift } from "../features/outcomes/goal-model";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { outcomeRecord, type OutcomeWire } from "../lib/outcome-wire";
import type { OutcomeRecord } from "../lib/types";

type Notices = { decisionNotices?: string[] };

const visual = [
  "```chart",
  '{"type":"stat","items":[{"label":"Checks planned","value":5}]}',
  "```",
].join("\n");

const longText =
  "the delivered report must cover every regional ledger and reconcile it with audited totals ";
const criteria = Array.from({ length: 5 }, (_, i) => ({
  id: "c" + i,
  statement: `Criterion ${i + 1}: ${longText.repeat(3).trim()}`,
  required: i < 2,
}));
function goal(
  fields: Partial<OutcomeWire> = {},
  extra: Partial<OutcomeRecord> & Notices = {},
) {
  return {
    ...outcomeRecord({
      id: "g",
      title: "Budget plan",
      kind: "standard",
      status: "running",
      revision: 7,
      currentContractRevision: 1,
      ...fields,
    }),
    ...extra,
  } as OutcomeRecord & Notices;
}
function proposal(version: number, extra: Partial<OutcomeWire> = {}) {
  return goal(
    {
      revisionsCount: version,
      contractRevision: {
        id: "rev-" + version,
        revision: version,
        status: "pending_approval",
        goalStatement: `Rebuild the Q1 budget v${version} with vendor quotes. Then publish it to finance.`,
      },
      criteria,
      dueAt: shift(new Date(), -1).toISOString(),
      workItems: [
        {
          id: "w1",
          contractRevisionId: "rev-" + version,
          title: "Collect vendor quotes",
          status: "queued",
          displayState: "queued",
          executorType: "agent",
          scheduledAt: shift(new Date(), 2).toISOString(),
        },
      ],
      ...extra,
    },
    { decisionNotices: ["Budget cap rises from $10k to $14k."] },
  );
}
const history = {
  plannerTurns: [
    { id: "a", status: "completed", payload: { summary: "v1: first draft" } },
    {
      id: "b",
      status: "completed",
      payload: { summary: "v2: added vendor quotes" },
    },
  ],
};

function setup(item: OutcomeRecord, overrides: Record<string, unknown> = {}) {
  const api = new DemoWorkspaceApi("personal");
  const list = vi.spyOn(api, "listOutcomes").mockResolvedValue([item]);
  const approve = vi
    .spyOn(api, "approveOutcomeContract")
    .mockResolvedValue(item);
  const acceptance = vi
    .spyOn(api, "decideOutcomeAcceptance")
    .mockResolvedValue(item);
  const human = vi.spyOn(api, "updateHumanAction").mockResolvedValue(item);
  const getOutcome = vi.fn().mockResolvedValue(item);
  const writeOutcome = vi.fn().mockResolvedValue(item);
  const getOutcomeHistory = vi.fn().mockResolvedValue(history);
  Object.assign(api, {
    getOutcome,
    writeOutcome,
    getOutcomeHistory,
    ...overrides,
  });
  render(
    <OutcomesView
      api={api}
      enterprisePaused={false}
      locale="en-US"
      initialId={item.id}
    />,
  );
  return {
    api,
    list,
    approve,
    acceptance,
    human,
    getOutcome,
    writeOutcome,
    getOutcomeHistory,
  };
}
const dialog = () => screen.getByRole("dialog");
const primaries = () =>
  Array.from(dialog().querySelectorAll('.bs-btn[data-variant="primary"]')).map(
    (b) => b.textContent,
  );
const toggle = () =>
  within(dialog()).getByRole("button", { name: "More details" });

async function expand(label: string) {
  const summary = await within(dialog()).findByText(label);
  const section = summary.closest("details")!;
  fireEvent.click(summary);
  await waitFor(() => expect(section.open).toBe(true));
  return section;
}
const comments = () =>
  within(dialog()).getByRole("textbox", { name: "Approval comments" });
const yes = () =>
  within(dialog()).getByRole("button", { name: "Yes, approve" });
const message = () =>
  within(dialog()).getByRole("button", { name: "Send to bot" });
const confirmation =
  "I approve the saved goals, acceptance criteria and scope.";

describe("Goal detail progressive disclosure", () => {
  it("holds approval until the queued revision arrives without a manual refresh", async () => {
    const pending = proposal(2, {
      status: "pending_approval",
      planningActive: true,
    });
    const updated = proposal(3, {
      status: "pending_approval",
      planningActive: false,
    });
    const getOutcome = vi
      .fn()
      .mockResolvedValueOnce(pending)
      .mockResolvedValue(updated);
    vi.useFakeTimers();
    try {
      const { approve } = setup(pending, { getOutcome });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      const button = () =>
        within(dialog()).getByRole("button", { name: "Yes, approve" });
      expect(button()).toBeDisabled();
      expect(within(dialog()).getByText("Planning")).toBeVisible();
      expect(screen.getByText(/The bot is working/)).toBeVisible();
      expect(within(dialog()).queryByRole("alert")).toBeNull();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(button()).toBeEnabled();
      expect(within(dialog()).getByText("Awaiting approval")).toBeVisible();
      expect(screen.getByText(/Rebuild the Q1 budget v3/)).toBeVisible();
      expect(approve).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("puts the approval decision before independent facts and keeps records out of the first view", async () => {
    const item = proposal(2);
    const { approve, getOutcomeHistory } = setup(item, {
      getOutcomeBrief: async () => ({
        outcomeId: item.id,
        revisionId: "rev-2",
        sourceKey: "saved",
        prerequisites: [
          {
            title: "Actual vendor quotes available",
            explanation: "Check the quote.",
            quote: "vendor quotes",
          },
        ],
        intent: {
          title: "Rebuild the Q1 budget v2 with vendor quotes.",
          quote: item.contractSummary,
          explanation: item.contractSummary,
        },
      }),
    });
    await screen.findByText("Approve this plan?");
    const overview = within(dialog()).getByRole("region", {
      name: "Goal overview",
    });
    expect(overview.firstElementChild).toHaveAccessibleName(
      "What needs you now",
    );
    expect(
      await within(overview).findByText(
        "Rebuild the Q1 budget v2 with vendor quotes.",
      ),
    ).toBeVisible();
    expect(overview).not.toHaveTextContent("publish it to finance");
    expect(comments()).toHaveAttribute("maxlength", "400");
    expect(comments()).toHaveAttribute("rows", "1");
    expect(message()).toBeDisabled();
    expect(primaries()).toEqual(["Yes, approve"]);
    expect(dialog().querySelector('input[type="date"]')).toBeNull();
    expect(overview).not.toHaveTextContent("Criterion 1");
    expect(overview).not.toHaveTextContent("Collect vendor quotes");
    expect(overview).not.toHaveTextContent("Recorded risks");
    expect(overview).toHaveTextContent(
      "v1 is still running. Approving switches to v2.",
    );
    expect(overview).toHaveTextContent("Budget cap rises");
    expect(overview).toHaveTextContent("Overdue");
    expect(overview.querySelectorAll("details[open]")).toHaveLength(0);
    fireEvent.change(comments(), {
      target: { value: "Only check the budget." },
    });
    expect(message()).toBeEnabled();
    expect(yes()).toBeEnabled();
    const tasks = await expand("Tasks");
    const task = await within(tasks).findByText("Collect vendor quotes");
    const taskRow = within(task.parentElement!);
    expect(taskRow.getByText("Planned")).toBeVisible();
    expect(
      taskRow.getByRole("button", { name: "Source for Collect vendor quotes" }),
    ).toBeVisible();
    expect(overview).not.toHaveTextContent("Criterion 1");
    expect(overview).toHaveTextContent("1 pending · 1 not verified");
    const prerequisites = await expand("Prerequisites");
    const approval = await within(prerequisites).findByText("Plan approval");
    expect(within(approval.parentElement!).getByText("Not met")).toBeVisible();
    const check = within(prerequisites).getByText(
      "Actual vendor quotes available",
    );
    const checkRow = within(check.parentElement!);
    expect(checkRow.getByText("Not verified")).toBeVisible();
    const source = checkRow.getByRole("button", {
      name: "Source for Actual vendor quotes available",
    });
    fireEvent.click(source);
    expect(await screen.findByText("vendor quotes")).toBeVisible();
    fireEvent.click(source);
    expect(tasks.open).toBe(true);
    fireEvent.click(toggle());
    expect(screen.getByText("Task plan").closest("details")).toHaveAttribute(
      "open",
    );
    expect(screen.queryByRole("button", { name: "Submit Receipt" })).toBeNull();
    fireEvent.click(toggle());
    expect(comments()).toHaveValue("Only check the budget.");
    expect(getOutcomeHistory).not.toHaveBeenCalled();
    fireEvent.click(yes());
    await waitFor(() =>
      expect(approve).toHaveBeenCalledWith(
        "g",
        item,
        confirmation + "\n\nOnly check the budget.",
      ),
    );
  });

  it("sends the original text without approving and closes only after success", async () => {
    const item = proposal(2);
    const writeOutcome = vi
      .fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue(item);
    const { approve } = setup(item, { writeOutcome });
    await screen.findByText("Approve this plan?");
    const text = "  Check tax?  ";
    fireEvent.change(comments(), { target: { value: text } });
    fireEvent.click(message());
    await screen.findByText(/offline/);
    expect(comments()).toHaveValue(text);
    fireEvent.click(message());
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(writeOutcome).toHaveBeenCalledWith(item.raw, {
      path: "thread/messages",
      text,
    });
    expect(approve).not.toHaveBeenCalled();
  });

  it("opens revision history only under supporting records and never builds a text diff", async () => {
    const getOutcomeRevisions = vi.fn().mockResolvedValue([
      { id: "r1", revision: 1, status: "approved" },
      {
        id: "r2",
        revision: 2,
        status: "pending_approval",
        deliverables: { changeSummary: "Adds tax" },
      },
    ]);
    setup(proposal(2), { getOutcomeRevisions });
    await screen.findByText("Approve this plan?");
    fireEvent.click(toggle());
    await expand("History and revisions");
    expect(getOutcomeRevisions).not.toHaveBeenCalled();
    await expand("Revisions");
    expect(await screen.findByText("Adds tax")).toBeVisible();
    expect(getOutcomeRevisions).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("outcome-contract-diff")).toBeNull();
  });

  it("keeps visual plan details in the proposal source and the decision concise", async () => {
    setup(proposal(2, {
      contractRevision: { id: "rev-2", revision: 2, status: "pending_approval",
        goalStatement: "Review **five checks**.\n\n" + visual },
    }));
    expect((await screen.findByText("five checks")).tagName).toBe("STRONG");
    expect(screen.queryByTestId("rich-stat-tiles")).toBeNull();
    expect(dialog()).not.toHaveTextContent("```chart");
    fireEvent.click(screen.getByRole("button", { name: "Source for Proposed plan" }));
    expect(await screen.findByTestId("rich-stat-tiles")).toHaveTextContent("Checks planned");
  });

  it("groups prompts and Markdown replies by planning turn in the read-only dialog", async () => {
    const created = "2026-12-24T08:30:00Z";
    const getOutcomeHistory = vi.fn().mockResolvedValue({
      plannerTurns: [
        {
          id: "a",
          sequence: 3,
          purpose: "owner_message",
          status: "completed",
          created_at: created,
          payload: {
            text: "Check the scope",
            summary: [
              "已完成本次 \`contract_plan\` 提案，**未批准**该契约。",
              "## 已提交内容",
              "**契约（5 条必需验收标准）**",
              "| # | 标准 | 必需 |",
              "|---|---|---|",
              "| 1 | 现场验收 | ✅ |",
              "",
              "1. \`manual_check\` — **human**",
              "2. Record results",
              "",
              visual,
            ].join("\n"),
          },
        },
        {
          id: "b",
          sequence: 4,
          purpose: "replan",
          status: "running",
          payload: { prompt: "Update it" },
        },
      ],
    });
    setup(proposal(2), { getOutcomeHistory });
    fireEvent.click(
      await screen.findByRole("button", { name: "Planning history" }),
    );
    const modal = within(
      screen.getByRole("dialog", { name: "Planning history" }),
    );
    const timeline = await modal.findByRole("list", {
      name: "Planning history",
    });
    expect(timeline.children).toHaveLength(2);
    const first = within(timeline.children[0] as HTMLElement);
    expect(first.getByText("Round 3")).toBeVisible();
    expect(first.getByText("Check the scope")).toBeVisible();
    expect(timeline.querySelector("time")).toHaveAttribute("datetime", created);
    expect(
      first.getByRole("heading", { name: "已提交内容", level: 2 }),
    ).toBeVisible();
    expect(first.getByText("未批准").tagName).toBe("STRONG");
    expect(first.getByText("contract_plan").tagName).toBe("CODE");
    expect(first.getByRole("columnheader", { name: "标准" })).toBeVisible();
    expect(first.getByRole("cell", { name: "现场验收" })).toBeVisible();
    expect(first.getByRole("list").tagName).toBe("OL");
    expect(await first.findByTestId("rich-stat-tiles")).toHaveTextContent("Checks planned");
    const next = within(timeline.children[1] as HTMLElement);
    expect(next.getByText("Round 4")).toBeVisible();
    expect(next.getByText("Update it")).toBeVisible();
    expect(next.getByRole("status")).toBeVisible();
    expect(modal.queryByRole("textbox")).toBeNull();
  });

  it("retries a failed history load in place while the confirmed proposal stays approvable", async () => {
    const item = proposal(2);
    const getOutcomeHistory = vi
      .fn()
      .mockRejectedValueOnce(new Error("history down"))
      .mockResolvedValueOnce(history);
    const { approve, list } = setup(item, { getOutcomeHistory });
    fireEvent.click(
      await screen.findByRole("button", { name: "Planning history" }),
    );
    const error = await screen.findByRole("alert");
    expect(error).toHaveTextContent("Couldn't load the planning history.");
    const loads = list.mock.calls.length;
    fireEvent.click(within(error).getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("v2: added vendor quotes")).toBeVisible();
    expect(list.mock.calls.length).toBe(loads);
    fireEvent.click(
      within(
        screen.getByRole("dialog", { name: "Planning history" }),
      ).getByRole("button", { name: "Close" }),
    );
    await waitFor(() => expect(yes()).toBeEnabled());
    fireEvent.click(yes());
    await waitFor(() =>
      expect(approve).toHaveBeenCalledWith("g", item, confirmation),
    );
  });

  it("hides outdated actions when the current proposal cannot be confirmed and retries only the detail", async () => {
    const item = proposal(2);
    const getOutcome = vi
      .fn()
      .mockResolvedValueOnce(item)
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue(item);
    const { list } = setup(item, { getOutcome });
    expect(
      await screen.findByRole("button", { name: "Yes, approve" }),
    ).toBeVisible();
    fireEvent.focus(window);
    const alert = await within(dialog()).findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't confirm the latest status");
    expect(
      within(dialog()).queryByRole("button", { name: "Yes, approve" }),
    ).toBeNull();
    expect(
      within(dialog()).queryByRole("button", { name: "More details" }),
    ).toBeNull();
    await waitFor(() => expect(list).toHaveBeenCalledTimes(2));
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("button", { name: "Yes, approve" }),
    ).toBeEnabled();
    expect(getOutcome).toHaveBeenCalledTimes(3);
    expect(list).toHaveBeenCalledTimes(2);
  });

  it("disables approval when the snapshot cannot confirm the awaited proposal", async () => {
    const stale = proposal(2, { pendingContractRevision: 3 });
    const fresh = proposal(3);
    const getOutcome = vi
      .fn()
      .mockResolvedValueOnce(stale)
      .mockResolvedValue(fresh);
    const { approve } = setup(stale, { getOutcome });
    const alert = await within(await screen.findByRole("dialog")).findByRole(
      "alert",
    );
    expect(alert).toHaveTextContent("Couldn't confirm the latest status");
    expect(
      within(dialog()).getByRole("button", { name: "Yes, approve" }),
    ).toBeDisabled();
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByText(
        "Rebuild the Q1 budget v3 with vendor quotes. Then publish it to finance.",
      ),
    ).toBeVisible();
    expect(within(dialog()).queryByRole("alert")).toBeNull();
    fireEvent.click(
      within(dialog()).getByRole("button", { name: "Yes, approve" }),
    );
    await waitFor(() =>
      expect(approve).toHaveBeenCalledWith("g", fresh, confirmation),
    );
  });

  it("offers a retry when the first detail load fails", async () => {
    const item = proposal(2);
    const getOutcome = vi
      .fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValue(item);
    setup(item, { getOutcome });
    const alert = await within(await screen.findByRole("dialog")).findByRole(
      "alert",
    );
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("button", { name: "Yes, approve" }),
    ).toBeVisible();
  });

  it("resets drafts and sections on revision change and ignores a late brief", async () => {
    const v2 = proposal(2);
    const v3 = proposal(3);
    let release!: (value: unknown) => void;
    const getOutcomeBrief = vi
      .fn()
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            release = resolve;
          }),
      )
      .mockResolvedValue({
        outcomeId: "g",
        sourceKey: "v3",
        revisionId: "rev-3",
        intent: { title: "Updated summary" },
        risks: [
          {
            title: "Recorded budget risk",
            explanation: "The vendor price may rise.",
          },
        ],
      });
    const getOutcome = vi.fn().mockResolvedValueOnce(v2).mockResolvedValue(v3);
    const { approve } = setup(v2, { getOutcome, getOutcomeBrief });
    await screen.findByText("Approve this plan?");
    expect(screen.getByText("Preparing a short overview…")).toBeVisible();
    expect(screen.getByRole("button", { name: "Yes, approve" })).toBeEnabled();
    fireEvent.click(toggle());
    await expand("Tasks");
    fireEvent.change(comments(), { target: { value: "old feedback" } });
    fireEvent.focus(window);
    await screen.findByText("Updated summary");
    await act(async () =>
      release({
        outcomeId: "g",
        sourceKey: "v2",
        revisionId: "rev-2",
        intent: { title: "Stale summary" },
      }),
    );
    expect(toggle()).toHaveAttribute("aria-expanded", "false");
    expect(comments()).toHaveValue("");
    expect(dialog().querySelector("details[open]")).toBeNull();
    expect(screen.queryByText("Stale summary")).toBeNull();
    await expand("Recorded risks");
    expect(await screen.findByText(/The vendor price may rise/)).toBeVisible();
    fireEvent.click(yes());
    await waitFor(() =>
      expect(approve).toHaveBeenCalledWith("g", v3, confirmation),
    );
  });

  it("keeps the full saved scope and decision available when the model returns no brief", async () => {
    const item = proposal(1);
    setup(item, {
      getOutcomeBrief: async () => ({
        outcomeId: item.id,
        revisionId: "rev-1",
        sourceKey: "snapshot",
        summaryUnavailable: true,
        headline: "Old headline",
      }),
    });
    await screen.findByRole("button", { name: "Retry summary" });
    expect(screen.getByText(item.contractSummary)).toBeVisible();
    expect(screen.queryByText("Old headline")).toBeNull();
    expect(screen.getByRole("button", { name: "Yes, approve" })).toBeEnabled();
  });

  it("rejects a mismatched brief and retries locally without blocking the decision", async () => {
    const getOutcomeBrief = vi
      .fn()
      .mockResolvedValueOnce({
        outcomeId: "g",
        revisionId: "rev-2",
        sourceKey: "old",
        intent: { title: "Wrong plan" },
      })
      .mockResolvedValue({
        outcomeId: "g",
        revisionId: "rev-1",
        sourceKey: "new",
        intent: { title: "Current scope" },
      });
    const { getOutcome } = setup(proposal(1), { getOutcomeBrief });
    const retry = await screen.findByRole("button", { name: "Retry summary" });
    expect(yes()).toBeEnabled();
    expect(screen.queryByText("Wrong plan")).toBeNull();
    fireEvent.click(retry);
    expect(await screen.findByText("Current scope")).toBeVisible();
    expect(getOutcome).toHaveBeenCalledTimes(1);
    fireEvent.click(toggle());
    expect(screen.queryByText("History and revisions")).toBeNull();
  });

  it("does not offer a second planning run for a queued draft", async () => {
    setup(goal({ status: "draft", planningActive: true }));
    await screen.findByText(
      "Drafting the plan. You'll be asked to approve it.",
    );
    expect(within(dialog()).getByText("Planning")).toBeVisible();
    expect(within(dialog()).queryByRole("button", { name: "Plan" })).toBeNull();
  });

  it("keeps the source behind Background and lets the owner supplement the plan", async () => {
    const { writeOutcome } = setup(
      goal({ status: "planning", description: "Full background" }),
    );
    await screen.findByText(
      "Drafting the plan. You'll be asked to approve it.",
    );
    expect(primaries()).toEqual([]);
    expect(within(dialog()).queryByText("Full background")).toBeNull();
    await expand("Background");
    fireEvent.click(
      await screen.findByRole("button", {
        name: "Source for Background and original request",
      }),
    );
    expect(
      await within(
        screen.getByRole("dialog", { name: "Original record" }),
      ).findByText("Full background"),
    ).toBeVisible();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(within(dialog()).queryByText("Full background")).toBeNull(),
    );
    const field = within(dialog()).getByRole("textbox");
    fireEvent.change(field, { target: { value: "Include Q2" } });
    fireEvent.submit(field.closest("form")!);
    await waitFor(() =>
      expect(writeOutcome).toHaveBeenCalledWith(expect.anything(), {
        path: "thread/messages",
        text: "Include Q2",
      }),
    );
  });

  it("does not offer receipts for blocked human work in either view", async () => {
    setup(
      goal({
        status: "human_action_pending",
        workItems: [
          { status: "queued", displayState: "waiting_dependency" },
          { status: "ready", displayState: "scheduled" },
          { status: "queued", displayState: "queued" },
        ].map((state, index) => ({
          ...state,
          id: "w" + index,
          title: "Check " + index,
          executorType: "human",
          contractRevisionId: "r1",
        })),
      }),
    );
    await screen.findByText("Waiting for prerequisite tasks to finish.");
    expect(within(dialog()).getByRole("region", { name: "Execution status" })).toBeVisible();
    expect(within(dialog()).queryByText("What needs you now")).toBeNull();
    expect(within(dialog()).getByText("In progress")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Submit Receipt" })).toBeNull();
    fireEvent.click(toggle());
    const progress = await expand("Execution progress");
    expect(await within(progress).findByText(/Check 0/)).toBeVisible();
    expect(within(progress).queryByRole("button", { name: "Start" })).toBeNull();
    expect(within(progress).queryByRole("textbox")).toBeNull();
    expect(within(progress).queryByRole("button", { name: "Submit Receipt" })).toBeNull();
  });

  it("moves a returned receipt and its blocked successor out of Needs me until restart", async () => {
    const summary = goal({ status: "human_action_pending" });
    const detail = goal({
      status: "human_action_pending",
      contractRevision: { id: "r1", status: "approved", revision: 1, goalStatement: "Check delivery" },
      workItems: ["completed", "completed", "completed", "rejected", "waiting_dependency"].map(
        (displayState, i) => ({
          id: "w" + i, contractRevisionId: "r1", title: "Step " + (i + 1),
          executorType: i < 3 ? "agent" : "human",
          status: i === 4 ? "queued" : displayState, displayState,
        }),
      ),
    });
    let finishList!: (rows: OutcomeRecord[]) => void;
    const list = new Promise<OutcomeRecord[]>((resolve) => { finishList = resolve; });
    const { human } = setup(summary, {
      getOutcome: async () => detail,
      listOutcomes: () => list,
    });
    const progress = await screen.findByRole("region", { name: "Execution status" });
    expect(progress).toHaveTextContent("Receipt returned for Step 4.");
    await act(async () => finishList([summary]));
    expect(within(dialog()).getByText("In progress")).toBeVisible();
    expect(within(dialog()).queryByRole("button", { name: "Submit Receipt" })).toBeNull();
    fireEvent.click(within(dialog()).getByRole("button", { name: "Close" }));
    const metrics = screen.getByRole("group", { name: "Goal summary" });
    expect(within(metrics).getByRole("button", { name: /0 Needs your action/ })).toBeVisible();
    expect(within(metrics).getByRole("button", { name: /1 In progress/ })).toBeVisible();
    fireEvent.click(screen.getByText("Budget plan"));
    fireEvent.click(await screen.findByRole("button", { name: "Start" }));
    await waitFor(() => expect(human).toHaveBeenCalledWith("g", "w3", "start", undefined, 1));
  });

  it("shows the next scheduled human start without a call to action", async () => {
    const today = new Date();
    setup(
      goal({
        status: "running",
        workItems: [5, 2].map((days) => ({
          id: "audit-" + days,
          title: "Audit " + days,
          contractRevisionId: "r1",
          executorType: "human",
          status: "ready",
          displayState: "scheduled",
          scheduledAt: shift(today, days).toISOString(),
        })),
      }),
    );
    const region = await screen.findByRole("region", { name: "Execution status" });
    const next = displayDate(shift(today, 2).toISOString(), "en-US");
    expect(region).toHaveTextContent(`Scheduled to run ${next}.`);
    expect(within(dialog()).queryByText("What needs you now")).toBeNull();
    expect(primaries()).toEqual([]);
  });

  it("submits only the queued human task the server resolved to ready", async () => {
    const { human } = setup(
      goal({
        status: "human_action_pending",
        workItems: ["waiting_dependency", "ready"].map((displayState, index) => ({
          id: "w" + index,
          title: "Check " + index,
          contractRevisionId: "r1",
          executorType: "human",
          status: "queued",
          displayState,
        })),
      }),
    );
    await screen.findByText("Needs you: Check 1");
    expect(within(dialog()).getByText("What needs you now")).toBeVisible();
    fireEvent.change(within(dialog()).getByRole("textbox"), {
      target: { value: "Checked" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Submit Receipt" }));
    await waitFor(() =>
      expect(human).toHaveBeenCalledWith("g", "w1", "complete", "Checked", 1),
    );
  });

  it("puts a needed human receipt above the fold during execution and management in details", async () => {
    const { human } = setup(
      goal({
        status: "human_action_pending",
        contractRevision: {
          id: "r1",
          revision: 1,
          status: "approved",
          goalStatement: "Ship",
        },
        workItems: [
          {
            id: "w2",
            contractRevisionId: "r1",
            title: "Sign the budget",
            status: "ready",
            displayState: "ready",
            executorType: "human",
          },
        ],
      }),
    );
    await screen.findByText("Needs you: Sign the budget");
    expect(primaries()).toEqual(["Submit Receipt"]);
    expect(screen.queryByRole("button", { name: "Pause" })).toBeNull();
    const input = within(dialog()).getByRole("textbox");
    fireEvent.change(input, { target: { value: "Signed #42" } });
    fireEvent.click(screen.getByRole("button", { name: "Submit Receipt" }));
    await waitFor(() =>
      expect(human).toHaveBeenCalledWith(
        "g",
        "w2",
        "complete",
        "Signed #42",
        1,
      ),
    );
    fireEvent.click(toggle());
    await expand("More actions and diagnostics");
    await screen.findByRole("button", { name: "Pause" });
    expect(
      within(dialog()).getByRole("button", { name: "Pause" }),
    ).toBeVisible();
    // The surfaced task does not get a second receipt form in the details.
    expect(
      within(dialog()).getAllByRole("button", { name: "Submit Receipt" }),
    ).toHaveLength(1);
  });

  it("renders the visual deliverable first and confirms just the remaining required checks", async () => {
    const { acceptance } = setup(goal({
      status: "review_pending",
      criteria: [
        { id: "done", required: true, statement: "Signed" },
        { id: "verify", required: true, statement: "Verify the report" },
        { id: "extra", required: false, statement: "Optional" },
      ],
      reviews: [{ criterion_id: "done", result: "PASS", sequence: 1 }],
      outputs: [
        { id: "first", title: "Notes", content: "Other output" },
        { id: "visual", title: "Report", content: [
          "## Scope", "> **Simulation**", "", "| Check | Result |", "|---|---|", "| A | OK |", "", visual,
        ].join("\n") },
      ],
    }));
    expect(await screen.findByTestId("rich-stat-tiles")).toHaveTextContent("Checks planned");
    expect(screen.getByRole("heading", { name: "Scope" })).toBeVisible();
    expect(screen.getByText("Simulation").tagName).toBe("STRONG");
    expect(screen.getByRole("cell", { name: "OK" })).toBeVisible();
    expect(screen.queryByText("Other output")).toBeNull();
    expect(screen.getByText(/Accepting confirms/)).toHaveTextContent("(1)");
    fireEvent.click(screen.getByRole("button", { name: "Accept" }));
    await waitFor(() =>
      expect(acceptance).toHaveBeenCalledWith("g", "accept", undefined, 7, ["verify"]),
    );
  });

  it.each(["FAIL", "missing evidence"])("shows the blocking check for %s", async (reason) => {
    setup(goal({
      status: "review_pending",
      criteria: [{ id: "c", required: true, statement: "Verify the report",
        verification_method: reason === "FAIL" ? "human_review" : "deterministic_check" }],
      reviews: reason === "FAIL" ? [{ criterion_id: "c", result: "FAIL", sequence: 2 }] : [],
    }));
    expect(await screen.findByRole("button", { name: "Accept" })).toBeDisabled();
    expect(screen.getByText("Verify the report")).toBeVisible();
    expect(screen.getByRole("alert")).toHaveTextContent(reason === "FAIL" ? /failed checks/ : /Independent evidence/);
  });

  it("leads with acceptance and sends feedback to the planner without accepting", async () => {
    const { acceptance, writeOutcome } = setup(
      goal({
        status: "review_pending",
        outputs: [
          { id: "o", title: "Budget workbook", content: "All rows reconciled" },
        ],
      }),
    );
    await screen.findByText("Acceptance summary");
    expect(screen.getByText("Budget workbook")).toBeVisible();
    expect(screen.queryByRole("region", { name: "Goal overview" })).toBeNull();
    const accept = screen.getByRole("button", { name: "Accept" });
    const feedback = screen.getByRole("textbox", { name: "Approval feedback" });
    fireEvent.change(feedback, { target: { value: "Add Q2" } });
    expect(accept).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Send to planner" }));
    await waitFor(() =>
      expect(writeOutcome).toHaveBeenCalledWith(expect.anything(), {
        path: "thread/messages",
        text: "Add Q2",
      }),
    );
    expect(acceptance).not.toHaveBeenCalled();
    await waitFor(() => expect(accept).toBeEnabled());
    fireEvent.click(accept);
    await waitFor(() =>
      expect(acceptance).toHaveBeenCalledWith("g", "accept", undefined, 7, []),
    );
  });

  it("queues another message while the bot is working without approving", async () => {
    const { approve, writeOutcome } = setup(
      proposal(2, { planningActive: true }),
    );
    await screen.findByText("Approve this plan?");
    fireEvent.change(comments(), { target: { value: "One more thing" } });
    expect(yes()).toBeDisabled();
    fireEvent.click(message());
    await waitFor(() => expect(writeOutcome).toHaveBeenCalled());
    expect(approve).not.toHaveBeenCalled();
  });

  it("blocks approval when the server reports a pending revision without its proposal", async () => {
    // Legacy-shaped detail: the active v2 plus a pending v3 marker but no v3 snapshot.
    const item = goal({
      pendingContractRevision: 3,
      contractRevision: {
        id: "rev-2",
        revision: 2,
        status: "approved",
        goalStatement: "Old plan.",
      },
    });
    const { approve, getOutcome } = setup(item);
    const alert = await within(await screen.findByRole("dialog")).findByRole(
      "alert",
    );
    expect(alert).toHaveTextContent("Couldn't confirm the latest status");
    const approveButton = within(dialog()).getByRole("button", {
      name: "Yes, approve",
    });
    expect(approveButton).toBeDisabled();
    fireEvent.click(approveButton);
    expect(approve).not.toHaveBeenCalled();
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(getOutcome).toHaveBeenCalledTimes(2));
  });

  it("shows read-only plan fields of tasks that are not materialized yet", async () => {
    const base = proposal(2, { workItems: [] });
    const scheduledAt = shift(new Date(), 3).toISOString();
    const dueAt = shift(new Date(), 5).toISOString();
    setup({
      ...base,
      workItems: [
        {
          id: "plan:draft",
          title: "Draft the budget",
          kind: "human_action",
          assignee: "",
          status: "todo",
          instructions: "Use the vendor quotes",
          prerequisites: ["Collect vendor quotes", "Confirm the cap"],
          scheduledAt,
          dueAt,
        } as OutcomeRecord["workItems"][number],
      ],
    });
    await screen.findByRole("button", { name: "Yes, approve" });
    expect(screen.queryByText("Use the vendor quotes")).toBeNull();
    fireEvent.click(toggle());
    const panel = within(dialog());
    expect(panel.getByText("Use the vendor quotes")).toBeVisible();
    expect(
      panel.getByText("Prerequisites: Collect vendor quotes, Confirm the cap"),
    ).toBeVisible();
    expect(
      dialog().querySelector(`time[datetime="${scheduledAt}"]`),
    ).toBeVisible();
    expect(dialog().querySelector(`time[datetime="${dueAt}"]`)).toBeVisible();
    expect(panel.queryByRole("button", { name: "Submit Receipt" })).toBeNull();
  });

  it("keeps actions first with a long title and many notices; full text in details", async () => {
    const title =
      "Rebuild the regional budget " +
      "for every subsidiary ledger ".repeat(12).trim();
    const long = "Vendor spend rises above the approved cap ".repeat(4).trim();
    setup({
      ...proposal(2),
      title,
      decisionNotices: [
        "Scope adds two regions.",
        long,
        "Needs finance access.",
        "Ships a week later.",
      ],
    } as OutcomeRecord);
    const heading = await screen.findByRole("heading", { name: title });
    expect(heading).toHaveAttribute("title", title);
    const notices = within(screen.getByRole("list", { name: "Important" }));
    expect(notices.getAllByRole("listitem")).toHaveLength(3);
    expect(screen.queryByText("Ships a week later.")).toBeNull();
    expect(primaries()).toEqual(["Yes, approve"]);
    expect(toggle()).toHaveAccessibleName("More details");
    expect(
      within(dialog()).getByRole("button", { name: "More details" }),
    ).toHaveTextContent("+3");
    fireEvent.click(toggle());
    expect(toggle()).toHaveAttribute("aria-expanded", "true");
    expect(within(dialog()).getByText("Ships a week later.")).toBeVisible();
    expect(within(dialog()).getAllByText(long)).toHaveLength(2);
  });

  it("shows every notice in full in the details even when only clamped", async () => {
    const long = "Vendor spend rises above the approved cap ".repeat(4).trim();
    setup({
      ...proposal(2, { dueAt: null, currentContractRevision: 2 }),
      decisionNotices: [long],
    });
    await screen.findByRole("list", { name: "Important" });
    expect(screen.queryByRole("button", { name: /more notices/ })).toBeNull();
    fireEvent.click(toggle());
    expect(within(dialog()).getAllByText(long)).toHaveLength(2);
  });

  it("presents structured proposal goals, boundaries and budget without raw JSON", async () => {
    const base = proposal(2);
    const revision = base.raw!.contractRevision!;
    setup({
      ...base,
      raw: {
        ...base.raw!,
        contractRevision: {
          ...revision,
          deliverables: {
            title: "Budget plan",
            goal: [
              "Budget plan",
              "Publish vendor-backed numbers",
              "Keep finance in the loop",
            ],
            boundaries: { included: ["Stripe tax"], excluded: ["Invoicing"] },
            budget: {
              amount: 12000,
              currency: "USD",
              maxTokens: 500000,
              approver: "Finance lead",
            },
            changeSummary: "Adds Stripe tax",
            plan: [{ key: "build", title: "Build page" }],
          },
        },
      },
    });
    await screen.findByRole("button", { name: "Yes, approve" });
    expect(within(dialog()).queryByText("Stripe tax")).toBeNull();
    fireEvent.click(
      screen.getByRole("button", { name: "Source for Proposed plan" }),
    );
    const panel = within(
      await screen.findByRole("dialog", { name: "Original record" }),
    );
    for (const heading of [
      "Scope",
      "Goals",
      "Included",
      "Not included",
      "Budget",
    ])
      expect(panel.getByRole("heading", { name: heading })).toBeVisible();
    expect(panel.getByText("Publish vendor-backed numbers")).toBeVisible();
    expect(panel.getByText("Keep finance in the loop")).toBeVisible();
    expect(panel.getByText("Stripe tax")).toBeVisible();
    expect(panel.getByText("Invoicing")).toBeVisible();
    expect(panel.getByText("Amount: $12,000.00")).toBeVisible();
    expect(panel.getByText("Token allowance: 500,000")).toBeVisible();
    expect(panel.getByText("Approver: Finance lead")).toBeVisible();
    // The title is not repeated as a goal and no raw JSON leaks into the panel.
    expect(panel.queryByText("Budget plan")).toBeNull();
    expect(
      screen.getByRole("dialog", { name: "Original record" }).textContent,
    ).not.toMatch(/[{}]|"currency"|maxTokens/);
  });

  it("closes a successful acceptance, updates the counts and lets the owner reopen the result", async () => {
    const { acceptance, list, getOutcome } = setup(goal({ status: "review_pending" }));
    const accept = await screen.findByRole("button", { name: "Accept" });
    const accepted = goal({ status: "accepted", acceptedAt: new Date().toISOString() });
    acceptance.mockResolvedValue(accepted);
    // The dialog and metrics should update before the list finishes refreshing.
    let finishRefresh!: (rows: OutcomeRecord[]) => void;
    list.mockReturnValueOnce(new Promise((resolve) => { finishRefresh = resolve; }));
    getOutcome.mockResolvedValue(accepted);
    fireEvent.click(accept);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    const metrics = within(screen.getByRole("group", { name: "Goal summary" }));
    expect(metrics.getByRole("button", { name: /0 Needs your action/ })).toBeVisible();
    fireEvent.click(metrics.getByRole("button", { name: /1 Accepted/ }));
    await act(async () => finishRefresh([accepted]));
    fireEvent.click(screen.getByText("Budget plan"));
    await screen.findByText(/^Ended /);
    expect(within(dialog()).queryByText("What needs you now")).toBeNull();
    expect(acceptance).toHaveBeenCalledTimes(1);
  });

  it("keeps the review open for a failed or still pending acceptance", async () => {
    const { acceptance } = setup(goal({ status: "review_pending" }));
    const accept = await screen.findByRole("button", { name: "Accept" });
    acceptance.mockRejectedValueOnce(new Error("Review failed"));
    fireEvent.click(accept);
    expect(await screen.findByRole("alert")).toHaveTextContent("Review failed");
    expect(accept).toBeEnabled();
    fireEvent.click(accept);
    await waitFor(() => expect(accept).toBeEnabled());
    expect(within(dialog()).getByText("Acceptance summary")).toBeVisible();
  });

  it("ends with the result and end time and no actions", async () => {
    const acceptedAt = shift(new Date(), -2).toISOString();
    setup(
      goal({
        status: "accepted",
        acceptedAt,
        dueAt: shift(new Date(), -5).toISOString(),
        contractRevision: {
          id: "r1",
          revision: 1,
          status: "approved",
          goalStatement: "Budget published to finance.",
        },
      }),
    );
    await screen.findByText("Budget published to finance.");
    expect(within(dialog()).getByRole("region", { name: "Acceptance summary" })).toBeVisible();
    expect(within(dialog()).queryByText("What needs you now")).toBeNull();
    expect(dialog().querySelector('.outcome-now-eyebrow[data-tone="action"]')).toBeNull();
    expect(screen.getByText(/^Ended /)).toBeVisible();
    expect(screen.queryByRole("list", { name: "Important" })).toBeNull();
    expect(primaries()).toEqual([]);
    expect(screen.queryByRole("button", { name: "Accept" })).toBeNull();
    expect(screen.queryByRole("button", { name: "More" })).toBeNull();
  });

  it("uses the record fields when the adapter has no lazy history (demo)", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    render(
      <OutcomesView
        api={api}
        enterprisePaused={false}
        locale="zh-CN"
        initialId="out-sla-2027"
      />,
    );
    await screen.findByRole("button", { name: "是，批准" });
    expect(screen.queryByText("v1：合同草案待批准后启动批量扫描")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "规划记录" }));
    expect(
      await screen.findByText("v1：合同草案待批准后启动批量扫描"),
    ).toBeVisible();
  });
});
