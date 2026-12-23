import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { botRosterPreview, formatRosterTime } from "../app/WorkspaceShell";
import { BotActivityLog, defaultOpId, opLabelKey } from "../features/activity/BotActivityLog";
import { BotThinkingSlot } from "../features/chat/ChatTranscript";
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
      <BotActivityLog api={api} bot={bot} locale="zh-CN" focusRunId="demo-task-bot-atlas-1" focusSeq={1} />,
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

    fireEvent.click(screen.getByText("每日 9:00 汇总预算消耗"));
    expect(await screen.findByText(/HTTP 403 Forbidden/)).toBeTruthy();
    // Close, then open a failed run: its failing step is selected first.
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("activity-run-modal")).toBeNull());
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
});
