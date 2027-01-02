import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ComposerSessionBar } from "../features/workspace/ComposerSessionBar";
import { InspectorActivity } from "../features/workspace/InspectorActivity";
import { TaskConversationPane } from "../features/workspace/TaskConversationPane";
import {
  filterVisibleParallelTasks,
  PARALLEL_TASK_VISIBLE_WINDOW_MS,
} from "../features/workspace/TaskDetailDialog";
import {
  readChatDraft,
  resetChatDraftMemoryForTests,
  writeChatDraft,
} from "../lib/chat-drafts";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { BotSummary, BotTaskDetailView, BotTaskView, SideChatView } from "../lib/types";

const BOT: BotSummary = {
  id: "bot-dodo",
  dmChannelId: "dm-dodo",
  name: "哆哆",
  title: "助手",
  description: "个人助理",
  isPrimary: true,
  status: "active",
  spaceType: "personal",
  enterpriseLifecycle: "active",
  ownershipEpoch: 1,
  notifyLevel: "every_message",
  updatedAt: "2026-12-30T00:00:00Z",
};

const RECENT_NOW_MS = Date.now();
const isoMinutesAgo = (minutes: number, baseMs = RECENT_NOW_MS) =>
  new Date(baseMs - minutes * 60_000).toISOString();

const SAMPLE_TASKS: BotTaskView[] = [
  {
    id: "task-research",
    botId: BOT.id,
    ownerUserId: "u1",
    ownershipEpoch: 1,
    originChannelId: "dm-dodo",
    originChannelName: null,
    originChannelKind: "bot_dm",
    assignmentNo: 1,
    generation: 1,
    deliveryMode: "panel",
    viewedGeneration: 0,
    hasUnreadResult: false,
    activeSubagentId: "sub-1",
    title: "竞品调研",
    status: "running",
    workspaceSubdir: "/workspace/tasks/task-research",
    createdAt: isoMinutesAgo(10),
    updatedAt: isoMinutesAgo(5),
  },
  {
    id: "task-email",
    botId: BOT.id,
    ownerUserId: "u1",
    ownershipEpoch: 1,
    originChannelId: "dm-dodo",
    originChannelName: null,
    originChannelKind: "bot_dm",
    assignmentNo: 2,
    generation: 1,
    deliveryMode: "panel",
    viewedGeneration: 0,
    hasUnreadResult: true,
    activeSubagentId: "sub-2",
    title: "邮件整理",
    status: "completed",
    workspaceSubdir: "/workspace/tasks/task-email",
    resultSummary: "已整理 12 封邮件要点",
    createdAt: isoMinutesAgo(20),
    updatedAt: isoMinutesAgo(15),
    completedAt: isoMinutesAgo(15),
  },
];

const SAMPLE_SIDE_CHATS: SideChatView[] = [
  {
    channelId: "sc-quote",
    botId: BOT.id,
    name: "供应商报价",
    isOpen: true,
    unreadCount: 2,
    lastMessagePreview: "最新报价已整理",
    activeTaskCount: 1,
    createdAt: "2026-12-30T09:00:00Z",
    updatedAt: "2026-12-30T10:00:00Z",
  },
  {
    channelId: "sc-design",
    botId: BOT.id,
    name: "产品设计讨论",
    isOpen: false,
    unreadCount: 0,
    lastMessagePreview: null,
    activeTaskCount: 0,
    createdAt: "2026-12-30T08:00:00Z",
    updatedAt: "2026-12-30T09:00:00Z",
  },
];

describe("Spec 023 Desktop/Web UI — Right-Aligned Composer Activity Pill, Clean Inspector & Task Detail", () => {
  beforeEach(() => {
    resetChatDraftMemoryForTests({ clearStorage: true });
  });

  afterEach(() => {
    resetChatDraftMemoryForTests({ clearStorage: true });
  });

  it("keeps right-hand InspectorActivity clean (only Scheduled Tasks + Run Log, no parallel tasks or side chats lists)", () => {
    const api = new DemoWorkspaceApi("personal");
    const { container, rerender } = render(
      <TooltipProvider>
        <InspectorActivity
          api={api}
          target={BOT}
          bots={[BOT]}
          locale="zh-CN"
          focusRunId={null}
          focusSeq={0}
          logOpen={false}
          onLogOpenChange={vi.fn()}
        />
      </TooltipProvider>,
    );

    const sections = Array.from(container.querySelectorAll("section[data-testid]")).map((el) =>
      el.getAttribute("data-testid"),
    );
    expect(sections).toEqual([
      "inspector-routines",
      "inspector-run-log-section",
    ]);
    expect(screen.queryByTestId("inspector-parallel-tasks")).toBeNull();
    expect(screen.queryByTestId("inspector-side-chats")).toBeNull();

    // Expanding Run Log folds Scheduled Tasks cleanly.
    rerender(
      <TooltipProvider>
        <InspectorActivity
          api={api}
          target={BOT}
          bots={[BOT]}
          locale="zh-CN"
          focusRunId={null}
          focusSeq={0}
          logOpen={true}
          onLogOpenChange={vi.fn()}
        />
      </TooltipProvider>,
    );
    expect(screen.queryByTestId("inspector-routines")).toBeNull();
    expect(screen.getByTestId("inspector-run-log-section")).toBeInTheDocument();
  });

  it("renders a right-aligned activity widget above the composer ONLY when parallel tasks or temporary sessions exist, showing dynamic counts and unified popover", () => {
    const onSubmit = vi.fn((e: React.FormEvent) => e.preventDefault());
    const onSelectPrimaryDm = vi.fn();
    const onSelectSideChat = vi.fn();
    const onSelectTask = vi.fn();

    const { rerender } = render(
      <form onSubmit={onSubmit}>
        <ComposerSessionBar
          botId={BOT.id}
          activeChannelId="dm-dodo"
          primaryDmChannelId="dm-dodo"
          sideChats={[]}
          tasks={[]}
          locale="zh-CN"
          onSelectPrimaryDm={onSelectPrimaryDm}
          onSelectSideChat={onSelectSideChat}
          onSelectTask={onSelectTask}
        />
      </form>,
    );

    // Completely hidden when there are 0 tasks and 0 temporary sessions.
    expect(screen.queryByTestId("composer-session-bar")).toBeNull();
    expect(screen.queryByTestId("composer-activity-pill")).toBeNull();

    // Appears right-aligned above the composer once tasks and/or side chats exist; collapsed by default.
    rerender(
      <form onSubmit={onSubmit}>
        <ComposerSessionBar
          botId={BOT.id}
          activeChannelId="dm-dodo"
          primaryDmChannelId="dm-dodo"
          sideChats={SAMPLE_SIDE_CHATS}
          tasks={SAMPLE_TASKS}
          locale="zh-CN"
          onSelectPrimaryDm={onSelectPrimaryDm}
          onSelectSideChat={onSelectSideChat}
          onSelectTask={onSelectTask}
        />
      </form>,
    );
    const bar = screen.getByTestId("composer-session-bar");
    expect(bar.className).toContain("justify-end");
    // Dual mode (active tasks + temporary sessions): compact icon + status indicator + number (no text labels).
    expect(screen.getByTestId("composer-activity-pill")).toHaveAttribute("data-compact", "true");
    expect(screen.getByTestId("composer-activity-task-count")).toHaveTextContent("1");
    expect(screen.getByTestId("composer-activity-task-count")).not.toHaveTextContent("并行任务");
    expect(screen.getByTestId("composer-activity-side-chat-count")).toHaveTextContent("2");
    expect(screen.getByTestId("composer-activity-side-chat-count")).not.toHaveTextContent("临时会话");
    expect(screen.queryByTestId("composer-activity-popover")).toBeNull();

    // Clicking the pill expands the unified upward popover without submitting the form.
    fireEvent.click(screen.getByTestId("composer-activity-pill"));
    expect(screen.getByTestId("composer-activity-popover")).toBeInTheDocument();
    expect(screen.getByTestId("composer-task-chip-task-research")).toHaveTextContent("竞品调研");
    expect(screen.getByTestId("composer-task-chip-task-email")).toHaveTextContent("查看");
    expect(screen.getByTestId("composer-side-chat-option-primary")).toHaveTextContent("主私聊");

    // Clicking a task opens targeted details and collapses popover.
    fireEvent.click(screen.getByTestId("composer-task-chip-task-email"));
    expect(onSelectTask).toHaveBeenCalledWith("task-email");
    expect(screen.queryByTestId("composer-activity-popover")).toBeNull();

    // Re-open and select a temporary session -> switches and auto-collapses.
    fireEvent.click(screen.getByTestId("composer-activity-pill"));
    fireEvent.click(screen.getByTestId("composer-side-chat-option-sc-quote"));
    expect(onSelectSideChat).toHaveBeenCalledWith("sc-quote");
    expect(screen.queryByTestId("composer-activity-popover")).toBeNull();

    // Escape collapses popover and restores focus.
    fireEvent.click(screen.getByTestId("composer-activity-pill"));
    expect(screen.getByTestId("composer-activity-popover")).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("composer-activity-popover")).toBeNull();

    // Switching robots resets expansion state to collapsed; single-mode shows text label.
    fireEvent.click(screen.getByTestId("composer-activity-pill"));
    expect(screen.getByTestId("composer-activity-popover")).toBeInTheDocument();
    rerender(
      <form onSubmit={onSubmit}>
        <ComposerSessionBar
          botId="bot-other"
          activeChannelId="dm-other"
          primaryDmChannelId="dm-other"
          sideChats={SAMPLE_SIDE_CHATS}
          tasks={[]}
          locale="zh-CN"
          onSelectPrimaryDm={onSelectPrimaryDm}
          onSelectSideChat={onSelectSideChat}
          onSelectTask={onSelectTask}
        />
      </form>,
    );
    expect(screen.queryByTestId("composer-activity-popover")).toBeNull();
    expect(screen.queryByTestId("composer-activity-task-count")).toBeNull();
    expect(screen.getByTestId("composer-activity-pill")).not.toHaveAttribute("data-compact");
    expect(screen.getByTestId("composer-activity-side-chat-count")).toHaveTextContent("临时会话2");

    // When finished tasks remain, users can delete a single finished record or clear all finished tasks.
    const onDeleteTask = vi.fn();
    const onClearFinishedTasks = vi.fn();
    rerender(
      <form onSubmit={onSubmit}>
        <ComposerSessionBar
          botId="bot-other"
          activeChannelId="dm-other"
          primaryDmChannelId="dm-other"
          sideChats={[]}
          tasks={[SAMPLE_TASKS[1]]}
          locale="zh-CN"
          onSelectPrimaryDm={onSelectPrimaryDm}
          onSelectSideChat={onSelectSideChat}
          onSelectTask={onSelectTask}
          onDeleteTask={onDeleteTask}
          onClearFinishedTasks={onClearFinishedTasks}
        />
      </form>,
    );
    expect(screen.getByTestId("composer-activity-task-count")).toHaveTextContent("并行任务1");
    fireEvent.click(screen.getByTestId("composer-activity-pill"));
    fireEvent.click(screen.getByTestId("composer-task-delete-task-email"));
    expect(onDeleteTask).toHaveBeenCalledWith("task-email");
    fireEvent.click(screen.getByTestId("composer-tasks-clear-btn"));
    expect(onClearFinishedTasks).toHaveBeenCalledTimes(1);
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("renders side-by-side TaskConversationPane with prompt, steps, result, isolated task:<taskId> draft, and explicit share (S3 & S8)", async () => {
    const authScope = "personal|http://127.0.0.1:8985|personal|u1";
    writeChatDraft(authScope, "bot:bot-dodo", { text: "给供应商的延期邮件草稿" });

    const api = new DemoWorkspaceApi("personal");
    const taskDetail: BotTaskDetailView = {
      ...SAMPLE_TASKS[1],
      subagentType: "executor",
      subagentStatus: "completed",
      prompt: "帮我整理 12 封邮件要点",
      resultText: "已整理 12 封邮件要点（详细版）",
      steps: [
        {
          id: "step-1",
          sequence: 1,
          kind: "tool_call",
          status: "completed",
          title: "Shell",
          detail: "echo ok",
          toolName: "Shell",
          createdAt: "2026-12-30T10:00:00Z",
          updatedAt: "2026-12-30T10:00:05Z",
        },
      ],
      messages: [],
    };
    const getSpy = vi.spyOn(api, "getBotTask").mockResolvedValue(taskDetail);
    const viewSpy = vi
      .spyOn(api, "markBotTaskViewed")
      .mockResolvedValue({ ...taskDetail, viewedGeneration: 1, hasUnreadResult: false });
    const steerSpy = vi.spyOn(api, "sendBotTaskMessage").mockResolvedValue({
      task: {
        ...taskDetail,
        status: "queued",
        generation: 2,
        messages: [
          {
            id: "m1",
            subagentId: "sub-2",
            taskId: taskDetail.id,
            senderKind: "user_steer",
            clientId: "c1",
            sequence: 1,
            content: "补齐近 7 天报价",
            consumedAt: null,
            createdAt: "2026-12-30T10:02:00Z",
          },
        ],
      },
      message: {
        id: "m1",
        subagentId: "sub-2",
        taskId: taskDetail.id,
        senderKind: "user_steer",
        clientId: "c1",
        sequence: 1,
        content: "补齐近 7 天报价",
        consumedAt: null,
        createdAt: "2026-12-30T10:02:00Z",
      },
      delivery: "resumed",
      duplicate: false,
    });
    const shareSpy = vi.spyOn(api, "shareBotTaskResult").mockResolvedValue({
      message: {
        id: "share-1",
        channelId: "dm-dodo",
        senderKind: "bot",
        senderBotId: BOT.id,
        senderName: BOT.name,
        content: "已整理 12 封邮件要点",
        createdAt: "2026-12-30T10:03:00Z",
      },
      duplicate: false,
    });

    const { rerender } = render(
      <TaskConversationPane
        api={api}
        authScope={authScope}
        bot={BOT}
        taskId={taskDetail.id}
        taskSummary={SAMPLE_TASKS[1]}
        locale="zh-CN"
        isWideViewport={true}
        onClose={vi.fn()}
        onTaskMutated={() => {}}
      />,
    );

    await waitFor(() => expect(getSpy).toHaveBeenCalledWith(BOT.id, taskDetail.id));
    await waitFor(() => expect(viewSpy).toHaveBeenCalled());
    // Re-rendering with a fresh inline `onTaskMutated` callback must NOT reset detail or re-fetch.
    rerender(
      <TaskConversationPane
        api={api}
        authScope={authScope}
        bot={BOT}
        taskId={taskDetail.id}
        taskSummary={SAMPLE_TASKS[1]}
        locale="zh-CN"
        isWideViewport={true}
        onClose={vi.fn()}
        onTaskMutated={() => {}}
      />,
    );
    expect(getSpy).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("task-initial-prompt")).toHaveTextContent("帮我整理 12 封邮件要点");
    // Execution steps are collapsed by default; clicking toggle expands tool details.
    expect(screen.getByTestId("task-execution-steps")).not.toHaveTextContent("Shell");
    fireEvent.click(screen.getByTestId("task-execution-steps-toggle"));
    expect(screen.getByTestId("task-execution-steps")).toHaveTextContent("Shell");
    expect(screen.getByTestId("task-detail-result")).toHaveTextContent("已整理 12 封邮件要点（详细版）");

    const steerInput = screen.getByTestId("task-steer-input");
    fireEvent.change(steerInput, { target: { value: "补齐近 7 天报价" } });

    expect(readChatDraft(authScope, "bot:bot-dodo")?.text).toBe("给供应商的延期邮件草稿");
    expect(readChatDraft(authScope, `task:${taskDetail.id}`)?.text).toBe("补齐近 7 天报价");

    fireEvent.click(screen.getByTestId("task-share-inline-btn"));
    await waitFor(() => expect(shareSpy).toHaveBeenCalled());

    fireEvent.click(screen.getByTestId("task-steer-submit"));
    await waitFor(() => expect(steerSpy).toHaveBeenCalled());
    expect(readChatDraft(authScope, `task:${taskDetail.id}`)).toBeNull();
    expect(readChatDraft(authScope, "bot:bot-dodo")?.text).toBe("给供应商的延期邮件草稿");
  });

  it("only displays finished parallel tasks within 8 hours, keeps active tasks visible, and auto-hides tasks once they pass 8 hours", () => {
    vi.useFakeTimers();
    const baseMs = Date.parse("2027-01-02T12:00:00Z");
    vi.setSystemTime(baseMs);
    try {
      const makeTask = (overrides: Partial<BotTaskView> & { id: string }): BotTaskView => ({
        ...SAMPLE_TASKS[1],
        hasUnreadResult: false,
        ...overrides,
      });

      const oldCompletedUnread = makeTask({
        id: "task-old-completed",
        title: "9小时前已完成",
        status: "completed",
        hasUnreadResult: true,
        createdAt: new Date(baseMs - 10 * 60 * 60 * 1000).toISOString(),
        updatedAt: new Date(baseMs - 9 * 60 * 60 * 1000).toISOString(),
        completedAt: new Date(baseMs - 9 * 60 * 60 * 1000).toISOString(),
      });
      const oldFailed = makeTask({
        id: "task-old-failed",
        title: "8小时刚好过期",
        status: "failed",
        createdAt: new Date(baseMs - PARALLEL_TASK_VISIBLE_WINDOW_MS - 60_000).toISOString(),
        updatedAt: new Date(baseMs - PARALLEL_TASK_VISIBLE_WINDOW_MS).toISOString(),
        completedAt: new Date(baseMs - PARALLEL_TASK_VISIBLE_WINDOW_MS).toISOString(),
      });
      const recentExpiringSoon = makeTask({
        id: "task-recent-soon",
        title: "即将满8小时",
        status: "completed",
        createdAt: new Date(baseMs - 8 * 60 * 60 * 1000).toISOString(),
        updatedAt: new Date(baseMs - (PARALLEL_TASK_VISIBLE_WINDOW_MS - 5_000)).toISOString(),
        completedAt: new Date(baseMs - (PARALLEL_TASK_VISIBLE_WINDOW_MS - 5_000)).toISOString(),
      });
      const oldRunning = makeTask({
        id: "task-old-running",
        title: "超过8小时但仍待审批",
        status: "waiting_approval",
        createdAt: new Date(baseMs - 12 * 60 * 60 * 1000).toISOString(),
        updatedAt: new Date(baseMs - 11 * 60 * 60 * 1000).toISOString(),
        completedAt: null,
      });

      expect(
        filterVisibleParallelTasks(
          [oldCompletedUnread, oldFailed, recentExpiringSoon, oldRunning],
          baseMs,
        ).map((t) => t.id),
      ).toEqual(["task-recent-soon", "task-old-running"]);

      // Only expired finished tasks -> capsule hides completely.
      const { rerender } = render(
        <ComposerSessionBar
          botId={BOT.id}
          activeChannelId="dm-dodo"
          primaryDmChannelId="dm-dodo"
          sideChats={[]}
          tasks={[oldCompletedUnread, oldFailed]}
          locale="zh-CN"
          onSelectPrimaryDm={vi.fn()}
          onSelectSideChat={vi.fn()}
          onSelectTask={vi.fn()}
        />,
      );
      expect(screen.queryByTestId("composer-session-bar")).toBeNull();

      // Recent finished task shows initially, then automatically hides once 8 hours elapse.
      rerender(
        <ComposerSessionBar
          botId={BOT.id}
          activeChannelId="dm-dodo"
          primaryDmChannelId="dm-dodo"
          sideChats={[]}
          tasks={[oldCompletedUnread, recentExpiringSoon]}
          locale="zh-CN"
          onSelectPrimaryDm={vi.fn()}
          onSelectSideChat={vi.fn()}
          onSelectTask={vi.fn()}
        />,
      );
      expect(screen.getByTestId("composer-activity-task-count")).toHaveTextContent("并行任务1");
      fireEvent.click(screen.getByTestId("composer-activity-pill"));
      expect(screen.getByTestId("composer-task-chip-task-recent-soon")).toBeInTheDocument();
      expect(screen.queryByTestId("composer-task-chip-task-old-completed")).toBeNull();

      act(() => {
        vi.advanceTimersByTime(6_000);
      });
      expect(screen.queryByTestId("composer-session-bar")).toBeNull();
      expect(screen.queryByTestId("composer-activity-popover")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });
});
