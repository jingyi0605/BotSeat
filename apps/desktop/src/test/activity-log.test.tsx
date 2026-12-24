import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { botRosterPreview, formatRosterTime } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui";
import { BotActivityLog, defaultOpId, opLabelKey } from "../features/activity/BotActivityLog";
import { BotThinkingSlot } from "../features/chat/ChatTranscript";
import { BotInspector } from "../features/workspace/BotInspector";
import { describeRoutineSchedule } from "../features/workspace/InspectorActivity";
import { translateVars } from "../i18n";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { ActivityLogOp, BotSummary, ClientBootstrapSnapshot } from "../lib/types";
import { applyEventsToSnapshot } from "../stores/workspace";

const bot: BotSummary = {
  id: "bot-atlas",
  name: "雪兔",
  title: "商务助理",
  description: null,
  status: "active",
  spaceType: "personal",
  enterpriseLifecycle: "active",
  ownershipEpoch: 1,
  notifyLevel: "every_message",
  updatedAt: "2026-12-23T00:00:00Z",
};

describe("sidebar bot preview", () => {
  it("shows the latest message only while unread, otherwise the profile line", () => {
    expect(botRosterPreview(bot, "你好，报价单已发你", 1)).toBe("你好，报价单已发你");
    expect(botRosterPreview(bot, "你好，报价单已发你", 0)).toBe("商务助理");
    expect(botRosterPreview({ title: null, description: null }, "先起个头", 0)).toBe("先起个头");
    expect(botRosterPreview(bot, "", 2)).toBe("商务助理");
  });

  it("keeps the last preview when a message event carries no content", () => {
    const base = {
      cursor: "1",
      bots: [],
      channels: [],
      latestMessages: [
        {
          id: "m-1",
          sequence: "1",
          channelId: "chan-1",
          senderKind: "agent",
          senderBotId: "bot-atlas",
          status: "completed",
          content: "报价单已发你",
          createdAt: "2026-12-23T00:00:00Z",
        },
      ],
    } as unknown as ClientBootstrapSnapshot;
    const merged = applyEventsToSnapshot(base, [
      {
        sequence: "2",
        topic: "channel.message.created",
        entityId: "chan-1",
        payload: { channelId: "chan-1", messageId: "m-2", a2a: true },
        createdAt: "2026-12-23T00:00:05Z",
      },
      {
        sequence: "3",
        topic: "channel.message.created",
        entityId: "chan-1",
        payload: { channelId: "chan-1", messageId: "m-3" },
        createdAt: "2026-12-23T00:00:06Z",
      },
    ]);
    expect(merged.latestMessages[0].content).toBe("报价单已发你");

    const withContent = applyEventsToSnapshot(base, [
      {
        sequence: "4",
        topic: "channel.message.created",
        entityId: "chan-1",
        payload: { channelId: "chan-1", messageId: "m-4", content: "新消息", senderKind: "agent" },
        createdAt: "2026-12-23T00:00:07Z",
      },
    ]);
    expect(withContent.latestMessages[0].content).toBe("新消息");
    expect(withContent.latestMessages[0].id).toBe("m-4");
  });
});

describe("sidebar roster time", () => {
  const now = new Date(2026, 11, 23, 15, 30);
  const at = (y: number, m: number, d: number, h = 9, min = 5) =>
    new Date(y, m, d, h, min).toISOString();
  it("shows HH:mm today, then days, months and years ago", () => {
    expect(formatRosterTime(at(2026, 11, 23, 9, 5), "zh-CN", now)).toBe("09:05");
    expect(formatRosterTime(at(2026, 11, 22, 23, 59), "zh-CN", now)).toBe("1天前");
    expect(formatRosterTime(at(2026, 10, 25), "zh-CN", now)).toBe("28天前");
    expect(formatRosterTime(at(2026, 9, 1), "zh-CN", now)).toBe("2个月前");
    expect(formatRosterTime(at(2025, 0, 10), "zh-CN", now)).toBe("1年前");
    expect(formatRosterTime(at(2026, 11, 20), "en-US", now)).toBe("3d ago");
    expect(formatRosterTime(null, "zh-CN", now)).toBe("");
  });
});

describe("bot activity log", () => {
  const op = (id: string, status: string, kind = "tool"): ActivityLogOp => ({
    id,
    sequence: 0,
    kind,
    status,
    title: "",
    detail: "",
    createdAt: "2026-12-23T00:00:00Z",
  });

  it("focuses failed, then running, then the last step (OutcomeGo order)", () => {
    expect(defaultOpId([op("a", "completed"), op("b", "running"), op("c", "failed")])).toBe("c");
    expect(defaultOpId([op("a", "completed"), op("b", "running")])).toBe("b");
    expect(defaultOpId([op("a", "completed"), op("b", "completed")])).toBe("b");
    expect(defaultOpId([])).toBeNull();
    expect(opLabelKey({ kind: "tool", toolName: "WebSearch" })).toBe("alogOpWebSearch");
    expect(opLabelKey({ kind: "tool", toolName: "mcp:custom" })).toBeNull();
  });

  it("opens the focused run in a modal with its steps and the selected step's call", async () => {
    const api = new DemoWorkspaceApi("personal");
    render(
      <BotActivityLog api={api} target={bot} locale="zh-CN" focusRunId="demo-task-bot-atlas-1" focusSeq={1} />,
    );
    const modal = within(await screen.findByTestId("activity-run-modal"));
    expect(await modal.findByText("读写记忆")).toBeTruthy();
    expect(modal.getByText("运行命令")).toBeTruthy();
    // The last step is selected by default and shows its call.
    await waitFor(() => expect(modal.getByText(/W51 周报已生成/)).toBeTruthy());
    // Selecting another step swaps the right pane.
    fireEvent.click(modal.getByText("读写记忆"));
    expect(await modal.findByText("RecallMemory")).toBeTruthy();
    expect(modal.queryByText(/W51 周报已生成/)).toBeNull();

    // Close, then open a failed run: its failing step is selected first.
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("activity-run-modal")).toBeNull());
    fireEvent.click(screen.getByText("每日 9:00 汇总预算消耗"));
    expect(await screen.findByText(/HTTP 403 Forbidden/)).toBeTruthy();
  });

  it("makes the chat status row open the activity log", () => {
    const onOpen = vi.fn();
    render(
      <BotThinkingSlot
        bot={bot}
        phase="visible"
        text="正在搜索网络"
        onOpen={onOpen}
        openLabel="查看工具调用记录"
      />,
    );
    fireEvent.click(screen.getByTestId("bot-thinking-open"));
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("scrolls run log records inside the run log container while keeping the header pinned", async () => {
    const api = new DemoWorkspaceApi("personal");
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={bot}
          bots={[bot]}
          locale="zh-CN"
          enterprisePaused={false}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    const body = screen.getByTestId("bot-inspector-body");
    const summaryContainer = body.firstElementChild as HTMLElement;
    expect(await screen.findByText("工作日 8:30")).toBeTruthy();
    expect(summaryContainer.className).toContain("min-h-full");
    expect(screen.queryByTestId("inspector-run-log-scroll")).toBeNull();

    const toggle = screen.getByTestId("inspector-run-log-toggle");
    fireEvent.click(toggle);

    const scrollContainer = await screen.findByTestId("inspector-run-log-scroll");
    const activityLog = await screen.findByTestId("bot-activity-log");
    expect(await within(activityLog).findByText("每日 9:00 汇总预算消耗")).toBeTruthy();
    expect(summaryContainer.className).toContain("h-full");
    expect(scrollContainer.className).toContain("bs-inspector-run-log-scroll");
    expect(scrollContainer.contains(activityLog)).toBe(true);
    expect(scrollContainer.contains(toggle)).toBe(false);

    // Switching to library or collapsing restores outer summary scroll sizing.
    fireEvent.click(screen.getByRole("radio", { name: "资料库" }));
    expect(summaryContainer.className).toContain("min-h-full");
    fireEvent.click(screen.getByRole("radio", { name: "活动" }));
    expect(summaryContainer.className).toContain("h-full");
    expect(await within(screen.getByTestId("bot-activity-log")).findByText("每日 9:00 汇总预算消耗")).toBeTruthy();
    fireEvent.click(screen.getByTestId("inspector-run-log-toggle"));
    expect(summaryContainer.className).toContain("min-h-full");
    expect(screen.queryByTestId("inspector-run-log-scroll")).toBeNull();
    expect(await screen.findByText("工作日 8:30")).toBeTruthy();
  });
});

describe("inspector scheduled tasks", () => {
  const zh = (key: Parameters<typeof translateVars>[1], vars: Record<string, string | number>) =>
    translateVars("zh-CN", key, vars);
  const en = (key: Parameters<typeof translateVars>[1], vars: Record<string, string | number>) =>
    translateVars("en-US", key, vars);
  const cron = (...cronExpressions: string[]) => ({
    id: "r",
    name: "r",
    scheduleKind: "cron" as const,
    cronExpressions,
    intervalSeconds: null,
    enabled: true,
    nextRunAt: null,
  });

  it("describes common schedules in plain words and keeps unusual cron text", async () => {
    const api = new DemoWorkspaceApi("personal");
    const atlas = await api.listBotRoutines("bot-atlas");
    expect(atlas.map((r) => describeRoutineSchedule(r, "zh-CN", zh))).toEqual([
      "工作日 8:30",
      "每周五 16:00",
    ]);
    expect(describeRoutineSchedule(cron("30 8 * * 1-5"), "en-US", en)).toBe("On weekdays at 8:30 AM");
    expect(describeRoutineSchedule(cron("0 9 * * *", "0 18 * * 0,6"), "zh-CN", zh)).toBe(
      "每天 9:00 · 周末 18:00",
    );
    expect(describeRoutineSchedule(cron("0 10 1 * *"), "zh-CN", zh)).toBe("每月 1 日 10:00");
    expect(describeRoutineSchedule(cron("*/15 * * * *"), "zh-CN", zh)).toBe("*/15 * * * *");
    expect(
      describeRoutineSchedule(
        { ...cron(), scheduleKind: "interval", intervalSeconds: 14_400 },
        "zh-CN",
        zh,
      ),
    ).toBe("每 4 小时");
  });
});
