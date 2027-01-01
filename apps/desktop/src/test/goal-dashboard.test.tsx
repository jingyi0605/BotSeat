import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { dateKey, groupGoals, shift, when, late } from "../features/outcomes/goal-model";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { outcomeRecord, type OutcomeWire } from "../lib/outcome-wire";

const today = new Date();
const due = (days: number) => shift(today, days).toISOString();
function make(
  title: string,
  kind: OutcomeWire["kind"],
  status: string,
  fields: Partial<OutcomeWire> = {},
) {
  return outcomeRecord({
    title,
    id: title,
    kind,
    status,
    currentContractRevision: 0,
    revision: 1,
    ...fields,
  });
}
const rows = [
  make("Late report", "todo", "open", { dueAt: due(-1), urgency: "high" }),
  make("Tomorrow report", "todo", "open", { dueAt: due(1) }),
  make("Review contract", "standard", "pending_approval"),
  make("Backup study", "tracked", "running"),
  make("Signed off", "standard", "accepted", { acceptedAt: due(-3) }),
  make("Old task", "todo", "accepted", { acceptedAt: due(-35) }),
  make("Reference", "note", "active"),
];
function fixture(items = rows, locale: "en-US" | "zh-CN" = "en-US") {
  const api = new DemoWorkspaceApi("personal");
  const list = vi.spyOn(api, "listOutcomes").mockResolvedValue(items);
  const write = vi.fn().mockResolvedValue({ ...rows[0], status: "accepted" });
  render(
    <OutcomesView
      api={Object.assign(api, { writeOutcome: write })}
      enterprisePaused={false}
      locale={locale}
    />,
  );
  return { api, list, write };
}
function click(name: string | RegExp) {
  fireEvent.click(screen.getByRole("button", { name }));
}
describe("Goal dashboard", () => {
  it("counts only actionable goals and keeps waiting work visible elsewhere", async () => {
    const blocked = make("Verify report", "standard", "human_action_pending", {
      workItems: [{
        id: "verify", contractRevisionId: "r1", title: "Sign report",
        executorType: "human", status: "ready", displayState: "waiting_dependency",
      }],
    });
    const future = make("Audit next week", "standard", "running", { scheduledAt: due(7) });
    fixture([blocked, future, rows[2], make("Accept delivery", "standard", "review_pending")]);
    const metrics = await screen.findByRole("group", { name: "Goal summary" });
    expect(within(metrics).getByRole("button", { name: /2 Needs your action/ })).toBeVisible();
    expect(within(metrics).getByRole("button", { name: /1 In progress/ })).toBeVisible();
    expect(screen.getByText("Verify report").closest(".go-card")).toHaveTextContent("In progress");
    expect(screen.getByText("Audit next week").closest(".go-row")).toHaveAttribute("data-upcoming", "true");
    click(/2 Needs your action/);
    expect(screen.queryByText("Verify report")).toBeNull();
    expect(screen.queryByText("Audit next week")).toBeNull();
    expect(screen.getByText("Review contract")).toBeVisible();
    expect(screen.getByText("Accept delivery")).toBeVisible();
  });

  it.each(["en-US", "zh-CN"] as const)(
    "reopens a long plan in compact mode from all four tabs (%s)",
    async (locale) => {
      const en = locale === "en-US";
      const title = en ? "Inspect the delivery" : "现场网络验收";
      const plan = en ? "Verify the delivery." : "核对延迟与丢包率，整理验收清单与记录模板。";
      const full = plan + (en ? " Include the evidence." : "需要人工验收。").repeat(20);
      const { api } = fixture([make(title, "standard", "pending_approval", {
        currentContractRevision: 2,
        pendingContractRevision: 2,
        contractRevision: { id: "r2", revision: 2, status: "pending_approval", goalStatement: full },
        dueAt: due(0),
      })], locale);
      Object.assign(api, { getOutcomeBrief: async () => ({
        outcomeId: title, sourceKey: "saved", revisionId: "r2", intent: { title: plan, explanation: plan, quote: plan },
      }) });
      await screen.findByRole("button", { name: title });
      const tabs = en
        ? ["Overview", "All Records", "Needs me", "Calendar"]
        : ["总览", "全部记录", "待我处理", "日历"];
      for (const tab of tabs) {
        click(tab);
        if (tab === tabs[3]) click(en ? "Agenda" : "日程");
        click(title);
        const modal = within(await screen.findByRole("dialog"));
        expect(await modal.findByText(plan)).toBeVisible();
        expect(modal.queryByText(full)).toBeNull();
        expect(modal.getByRole("button", { name: en ? "Yes, approve" : "是，批准" })).toBeEnabled();
        const details = modal.getByRole("button", { name: en ? "More details" : "更多详情" });
        expect(details).toHaveAttribute("aria-expanded", "false");
        fireEvent.click(details);
        expect(modal.queryByText(full)).toBeNull();
        fireEvent.click(modal.getByRole("button", {name: en ? "Source for Saved plan" : "查看“已保存的方案”的来源"}));
        expect(await screen.findByText(full)).toBeVisible();
        fireEvent.keyDown(document,{key:"Escape"});
        await waitFor(() => expect(screen.queryByText(full)).toBeNull());
        click(en ? "Close" : "关闭");
        expect(screen.queryByRole("dialog")).toBeNull();
        expect(screen.getByRole("button", { name: tab })).toHaveAttribute("aria-pressed", "true");
      }
    },
  );
  it("shows actionable items, progress, upcoming and history before opening any detail", async () => {
    fixture();
    const metrics = await screen.findByRole("group", { name: "Goal summary" });
    expect(
      within(metrics)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["2Needs your action", "1In progress", "1Accepted", "3All goals"]);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.getByText("High priority")).toBeVisible();
    expect(screen.getByText("Tomorrow report")).toBeVisible();
    expect(screen.getByText("Backup study")).toBeVisible();
    expect(screen.queryByText("Signed off")).toBeNull();
    click("Expand");
    expect(screen.getByText("Signed off")).toBeVisible();
    expect(screen.queryByText("Old task")).toBeNull();
    click("Include history");
    expect(screen.getByText("Old task")).toBeVisible();
    click(/Show guide/);
    expect(screen.getByText(/Review the plan/)).toBeVisible();
    click("Review contract");
    expect(await screen.findByRole("dialog")).toBeVisible();
    click("Close");
    expect(screen.queryByRole("dialog")).toBeNull();
    click(/3 All goals/);
    expect(screen.getByText("Review contract")).toBeVisible();
    expect(screen.queryByText("Late report")).toBeNull();
    expect(screen.queryByText("Reference")).toBeNull();
  });
  it("opens the correct parent from a due subtask without losing the selected tab", async () => {
    fixture([
      make("Parent plan", "standard", "running"),
      make("Check signature", "todo", "open", { parentOutcomeId: "Parent plan", dueAt: due(-1) }),
    ]);
    await screen.findByText("Check signature");
    click(/1 Needs your action/);
    expect(screen.getByText("Subtask")).toBeVisible();
    const trigger = screen.getByRole("button", { name: /Parent · Parent plan/ });
    trigger.focus();
    fireEvent.click(trigger);
    const modal = await screen.findByRole("dialog", { name: "Details" });
    expect(modal).toHaveClass("bs-dialog", "go-modal");
    expect(within(modal).getByRole("heading", { name: "Parent plan" })).toBeVisible();
    click("Split item · Check signature");
    expect(screen.getByRole("dialog")).toBe(modal);
    expect(within(modal).getByRole("heading", { name: "Check signature" })).toBeVisible();
    fireEvent.keyDown(modal, { key: "Escape" });
    await waitFor(() => expect(trigger).toHaveFocus());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Needs me" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
  });
  it("keeps the Needs me count in sync with the filters and leaves full titles accessible", async () => {
    const title = "Prepare the weekly review " + "for the regional team ".repeat(4).trim();
    fixture([make(title, "standard", "pending_approval"), rows[0]]);
    await screen.findByText("Late report");
    click("Needs me");
    expect(screen.getByRole("heading", { name: "Needs your action 2" })).toBeVisible();
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "regional" } });
    expect(screen.getByRole("heading", { name: "Needs your action 1" })).toBeVisible();
    expect(screen.getByRole("button", { name: title })).toHaveAttribute("title", title);
    expect(screen.queryByText("Late report")).toBeNull();
  });
  it("omits the standalone Notes sub-tab on the Goals page (consolidated into Library)", async () => {
    fixture();
    await screen.findByText("Late report");
    expect(screen.queryByRole("button", { name: "Notes" })).toBeNull();
    click("All Records");
    expect(screen.getByRole("button", { name: "Reference" })).toBeVisible();
  });
  it("keeps the All Records search when closing a detail", async () => {
    fixture();
    await screen.findByText("Late report");
    click("All Records");
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Reference" } });
    expect(screen.getByText("Reference")).toBeVisible();
    expect(screen.queryByText("Late report")).toBeNull();

    click("Reference");
    click("Close");
    expect(screen.getByRole("textbox")).toHaveValue("Reference");
  });
  it("filters all six kinds, follows a parent outside the results and preserves the selection", async () => {
    fixture([
      ...rows,
      make("Briefing", "scheduled_once", "scheduled", { scheduledAt: due(2) }),
      make("Sketch", "explore_idea", "exploring"),
      make("Sign off", "todo", "archived", {
        parentOutcomeId: "Review contract",
        tags: ["client"],
      }),
    ]);
    await screen.findByText("Late report");
    click("All Records");
    const list = within(screen.getByRole("region", { name: "All Records" }));
    expect(list.getAllByRole("listitem")).toHaveLength(10);
    for (const [type, count] of [
      ["Goals", 3],
      ["Scheduled", 1],
      ["Ideas", 1],
      ["Notes", 1],
      ["To-dos", 4],
    ] as const) {
      fireEvent.click(list.getByRole("button", { name: type }));
      expect(list.getAllByRole("listitem")).toHaveLength(count);
    }
    const states = list.getByRole("combobox", { name: "Execution status" });
    fireEvent.click(states);
    fireEvent.click(await screen.findByRole("option", { name: "Archived" }));
    expect(list.getAllByRole("listitem")).toHaveLength(1);
    expect(list.getByText("#client")).toBeVisible();
    click("Parent · Review contract");
    expect(
      within(await screen.findByRole("dialog")).getByRole("heading", { name: "Review contract" }),
    ).toBeVisible();
    click("Close");
    expect(states).toHaveTextContent("Archived");
    click("Sign off");
    expect(
      within(await screen.findByRole("dialog")).getByRole("heading", { name: "Sign off" }),
    ).toBeVisible();
  });
  it("routes the overview counters to matching records and clears their scope", async () => {
    fixture([...rows, make("Briefing", "scheduled_once", "scheduled", { scheduledAt: due(2) })]);
    await screen.findByText("Late report");
    for (const [counter, titles] of [
      ["1 In progress", ["Backup study"]],
      ["1 Accepted", ["Signed off"]],
      ["4 All goals", ["Review contract", "Backup study", "Signed off", "Briefing"]],
    ] as const) {
      click(counter);
      const records = within(screen.getByRole("region", { name: "All Records" }));
      expect(records.getAllByRole("listitem")).toHaveLength(titles.length);
      for (const title of titles)
        expect(records.getByRole("button", { name: title })).toBeVisible();
      click("All");
      expect(records.getAllByRole("listitem")).toHaveLength(8);
      click("Overview");
    }
  });
  it("completes the selected to-do from the queue and reloads counts", async () => {
    const { write, list } = fixture();
    await screen.findByText("Late report");
    list.mockResolvedValue(rows.slice(1));
    click("Complete");
    await waitFor(() =>
      expect(write).toHaveBeenCalledWith(rows[0].raw, { path: "actions", action: "complete" }),
    );
    expect(await screen.findByRole("button", { name: /1 Needs your action/ })).toBeVisible();
    expect(screen.queryByText("Late report")).toBeNull();
  });
  it("shows status before each title and renders pending actions without a disclosure", async () => {
    fixture([rows[0], make("Call back", "todo", "open", { dueAt: due(-1), botId: "bot" })]);
    await screen.findByText("Call back");
    for (const tab of ["Overview", "Needs me"]) {
      if (tab === "Needs me") click(tab);
      for (const title of ["Late report", "Call back"]) {
        const button = screen.getByRole("button", { name: title });
        expect(button.previousElementSibling).toHaveTextContent("Overdue");
        const row = button.closest("li")!;
        expect(row.querySelector("details")).toBeNull();
        expect(row.querySelector("input")).toBeNull();
        expect(row.querySelectorAll("time")).toHaveLength(1);
        expect(row.querySelector("time")).toHaveAttribute("datetime", rows[0].dueDate);
        expect(within(row).getByRole("button", { name: "Postpone" })).toBeVisible();
      }
      expect(screen.getByRole("button", { name: "Convert to goal" })).toBeVisible();
    }
  });
  it.each([
    ["Tomorrow", "2028-02-01"],
    ["In 3 days", "2028-02-03"],
    ["Next week", "2028-02-07"],
    ["Next month", "2028-02-29"],
  ] as const)("postpones to %s by changing only the local due date", async (label, expected) => {
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      vi.setSystemTime(new Date(2028, 0, 31, 9, 15));
      const item = make("Call back", "todo", "open", { dueAt: "2028-01-30", botId: "bot" });
      const { api, write, list } = fixture([item]);
      const updated = make("Call back", "todo", "open", { dueAt: expected });
      const update = vi.spyOn(api, "updateOutcomeDueDate").mockResolvedValue(updated);
      const trigger = await screen.findByRole("button", { name: "Postpone" });
      expect(trigger).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByRole("button", { name: label })).toBeNull();
      fireEvent.click(trigger);
      const choices = screen.getByRole("group", { name: "Postpone" });
      expect(
        within(choices)
          .getAllByRole("button")
          .map((b) => b.textContent),
      ).toEqual(["Tomorrow", "In 3 days", "Next week", "Next month", "Custom"]);
      expect(screen.queryByLabelText("Due date")).toBeNull();
      expect(screen.getByRole("button", { name: "Convert to goal" })).toBeVisible();
      list.mockResolvedValue([updated]);
      click(label);
      expect(update).toHaveBeenCalledOnce();
      expect(update).toHaveBeenCalledWith(item.id, expected);
      expect(write).not.toHaveBeenCalled();
      await waitFor(() => expect(screen.queryByRole("button", { name: "Postpone" })).toBeNull());
      if (label === "Next month") {
        expect(screen.queryByText("Call back")).toBeNull();
        click(/Upcoming range/);
        click("30 days");
      }
      const upcoming = screen.getByText("Call back").closest("li")!;
      expect(upcoming.querySelector("time")).toHaveAttribute("datetime", expected);
      click("All Records");
      const record = screen.getByText("Call back").closest("li")!;
      expect(record.querySelector("time")).toHaveAttribute("datetime", expected);
      expect(within(record).getByText("Open")).toBeVisible();
    } finally {
      vi.useRealTimers();
    }
  });
  it("keeps the same conversion button after the postponement choices in Chinese", async () => {
    const todo = make("核对回执", "todo", "open", { dueAt: due(-1), botId: "bot" });
    const { write } = fixture([todo], "zh-CN");
    const convert = await screen.findByRole("button", { name: "转为目标" });
    click("延期");
    const actions = within(convert.closest("li")!).getAllByRole("button");
    expect(actions.slice(-7).map((button) => button.textContent)).toEqual([
      "延期",
      "明天",
      "3 天后",
      "下周",
      "下个月",
      "自定义",
      "转为目标",
    ]);
    expect(actions.at(-1)).toBe(convert);
    fireEvent.click(convert);
    await waitFor(() => expect(convert).toBeEnabled());
    expect(write).toHaveBeenCalledOnce();
    expect(write).toHaveBeenCalledWith(todo.raw, {
      path: "convert",
      targetKind: "standard",
      botId: "bot",
    });
  });
  it("dismisses presets with Escape and keeps a custom due date for retry", async () => {
    const { api, write } = fixture();
    const update = vi
      .spyOn(api, "updateOutcomeDueDate")
      .mockRejectedValueOnce(new Error("Offline"))
      .mockResolvedValue(rows[0]);
    const trigger = await screen.findByRole("button", { name: "Postpone" });
    fireEvent.click(trigger);
    fireEvent.keyDown(screen.getByRole("button", { name: "Tomorrow" }), { key: "Escape" });
    expect(trigger).toHaveFocus();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(trigger);
    click("Custom");
    const input = screen.getByLabelText("Due date");
    expect(input).toHaveFocus();
    expect(input).toHaveAttribute("type", "date");
    expect(input).toHaveValue(rows[0].dueDate);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.change(input, { target: { value: "0002-12-26" } });
    fireEvent.change(input, { target: { value: "2032-11-20" } });
    expect(update).not.toHaveBeenCalled();
    click("Save");
    expect(await screen.findByRole("alert")).toHaveTextContent("Offline");
    expect(input).toHaveValue("2032-11-20");
    click("Save");
    await waitFor(() => expect(trigger).toHaveAttribute("aria-expanded", "false"));
    expect(update).toHaveBeenLastCalledWith("Late report", "2032-11-20");
    expect(write).not.toHaveBeenCalled();
  });
  it("uses only the due day for the calendar, attention and overdue state", () => {
    const now = new Date(2026, 11, 31, 11, 0);
    const legacy = {
      snoozeUntil: "2027-01-05",
      followUpAt: "2026-12-30",
      scheduledAt: "2026-12-29",
    };
    const waiting = make("Waiting", "todo", "waiting", { ...legacy, dueAt: "2026-12-30" });
    const today = make("Today", "todo", "open", { dueAt: new Date(2026, 11, 31, 8).toISOString() });
    const later = make("Later", "todo", "open", { ...legacy, dueAt: "2027-01-01" });
    const undated = make("Undated", "todo", "open", legacy);
    expect(when(undated)).toBe("");
    expect(when(later)).toBe("2027-01-01");
    expect(late(today, now)).toBe(false);
    expect(late(waiting, now)).toBe(true);
    expect(groupGoals([today, later, waiting, undated], now).goalNeedsMe).toEqual([waiting, today]);
    expect(dateKey(shift(now, 1))).toBe("2027-01-01");
  });
  it("shows one plain date in to-do details and can postpone a waiting to-do", async () => {
    const waiting = make("Call back", "todo", "waiting", { dueAt: due(-1) });
    const { api } = fixture([waiting]);
    const update = vi.spyOn(api, "updateOutcomeDueDate").mockResolvedValue(waiting);
    await screen.findByText("Call back");
    click("Call back");
    const dialog = await screen.findByRole("dialog");
    expect(dialog.querySelector("time")).toHaveAttribute("datetime", waiting.dueDate);
    expect(dialog.querySelector('input[type="date"]')).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Postpone" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Tomorrow" }));
    await waitFor(() =>
      expect(update).toHaveBeenCalledWith(waiting.id, dateKey(shift(new Date(), 1))),
    );
  });
  it("filters upcoming items by 7, 15 and 30 days via the range popout", async () => {
    fixture(
      [
        make("近一周回访", "todo", "open", { dueAt: due(3) }),
        make("半月内续签", "todo", "open", { dueAt: due(12) }),
        make("月底对账", "todo", "open", { dueAt: due(25) }),
        make("满一年后收质保金", "todo", "open", { dueAt: due(340) }),
      ],
      "zh-CN",
    );
    await screen.findByText("近一周回访");
    expect(screen.getByRole("heading", { name: "近期安排 1" })).toBeVisible();
    expect(screen.queryByText("半月内续签")).toBeNull();
    expect(screen.queryByText("月底对账")).toBeNull();
    expect(screen.queryByText("满一年后收质保金")).toBeNull();

    const trigger = screen.getByRole("button", { name: "近期安排时间范围: 最近7天" });
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    const group = screen.getByRole("group", { name: "近期安排时间范围" });
    expect(
      within(group)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["7天", "15天", "30天"]);

    fireEvent.click(within(group).getByRole("button", { name: "15天" }));
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByRole("heading", { name: "近期安排 2" })).toBeVisible();
    expect(screen.getByText("半月内续签")).toBeVisible();
    expect(screen.queryByText("月底对账")).toBeNull();
    expect(screen.queryByText("满一年后收质保金")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "近期安排时间范围: 最近15天" }));
    fireEvent.click(screen.getByRole("button", { name: "30天" }));
    expect(screen.getByRole("heading", { name: "近期安排 3" })).toBeVisible();
    expect(screen.getByText("月底对账")).toBeVisible();
    expect(screen.queryByText("满一年后收质保金")).toBeNull();

    const trigger30 = screen.getByRole("button", { name: "近期安排时间范围: 最近30天" });
    fireEvent.click(trigger30);
    expect(trigger30).toHaveAttribute("aria-expanded", "true");
    fireEvent.keyDown(trigger30, { key: "Escape" });
    expect(trigger30).toHaveAttribute("aria-expanded", "false");
    expect(trigger30).toHaveFocus();
  });
  it("opens an agenda item and keeps the calendar mode on close", async () => {
    fixture();
    await screen.findByText("Late report");
    click("Calendar");
    click("Week");
    click("Day");
    click("Agenda");
    click("Tomorrow report");
    expect(await screen.findByRole("dialog")).toBeVisible();
    click("Close");
    expect(screen.getByRole("button", { name: "Agenda" })).toHaveAttribute("aria-pressed", "true");
  });
});
