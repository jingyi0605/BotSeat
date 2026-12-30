import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatCardRenderer } from "../features/chat/ChatCards";
import { ChatView } from "../features/chat/ChatView";
import { isCardCaption } from "../features/chat/cardLabels";
import { parseSystemTimelineEvent } from "../features/chat/transcript";
import {
  HttpWorkspaceApi,
  mapMetadataToInteractiveCard,
  mapMetadataToReplyTo,
  type WorkspaceApi,
} from "../lib/api-client";
import type { BotSummary, ChatMessage } from "../lib/types";

function makeBot(overrides: Partial<BotSummary> = {}): BotSummary {
  return {
    id: "bot-leads",
    name: "线索",
    handle: "leads",
    description: "招标线索助手",
    instructions: "标注低价值线索",
    status: "online",
    avatarColor: "#22c55e",
    ...overrides,
  } as BotSummary;
}

function makeMockApi(overrides: Partial<WorkspaceApi> = {}): WorkspaceApi {
  return {
    getChannelDetail: vi.fn().mockResolvedValue({
      channelId: "chan-leads",
      title: "线索",
      kind: "bot_dm",
      messages: [],
      pendingQuestions: [],
      pendingForms: [],
      activeRuns: [],
      pendingExternalDrafts: [],
      pendingSecrets: [],
    }),
    getChannelActivity: vi.fn().mockResolvedValue({ channelId: "chan-leads", runs: [] }),
    listBotIdentityRevisions: vi.fn().mockResolvedValue([
      {
        id: "rev-2",
        botId: "bot-leads",
        previousRevisionId: "rev-1",
        source: "bot",
        charCount: 1017,
        createdAt: "2026-12-16T02:19:21Z",
      },
    ]),
    getBotIdentityRevision: vi.fn().mockResolvedValue({
      id: "rev-2",
      botId: "bot-leads",
      previousRevisionId: "rev-1",
      source: "bot",
      charCount: 1017,
      content: "包含限定门槛一律标为低价值线索。",
      createdAt: "2026-12-16T02:19:21Z",
    }),
    ...overrides,
  } as unknown as WorkspaceApi;
}

describe("Chat element metadata mappers & timeline event parser", () => {
  it("parses nested identity-changed, automation-changed, name-changed, and routine trigger system events", () => {
    const idEvent = parseSystemTimelineEvent({
      id: "m1",
      channelId: "c1",
      senderKind: "system",
      senderName: "System",
      content: "Identity updated",
      createdAt: "2026-12-16T02:19:21Z",
      metadata: {
        type: "event",
        event: {
          type: "identity-changed",
          length: 1017,
          source: "bot",
          revisionId: "rev-2",
          previousRevisionId: "rev-1",
        },
      },
    });
    expect(idEvent).toEqual({
      kind: "identity_changed",
      revisionId: "rev-2",
      previousRevisionId: "rev-1",
      source: "bot",
      charCount: 1017,
      restoredFromId: null,
    });

    const autoEvent = parseSystemTimelineEvent({
      id: "m2",
      channelId: "c1",
      senderKind: "system",
      senderName: "System",
      content: "",
      createdAt: "2026-12-16T02:19:28Z",
      metadata: {
        type: "event",
        event: {
          type: "automation-changed",
          action: "updated",
          automationId: "auto-1",
          automationName: "工作日招标线索早报",
        },
      },
    });
    expect(autoEvent).toEqual({
      kind: "automation_changed",
      action: "updated",
      automationId: "auto-1",
      automationName: "工作日招标线索早报",
    });

    const nameEvent = parseSystemTimelineEvent({
      id: "m3",
      channelId: "c1",
      senderKind: "system",
      senderName: "System",
      content: "",
      createdAt: "2026-12-16T02:20:00Z",
      metadata: {
        type: "event",
        event: { type: "name-changed", from: "研发", to: "研发总监" },
      },
    });
    expect(nameEvent).toEqual({
      kind: "name_changed",
      from: "研发",
      to: "研发总监",
    });

    const routineEvent = parseSystemTimelineEvent({
      id: "m4",
      channelId: "c1",
      senderKind: "system",
      senderName: "System",
      content: "检查夜间合并批次进度。",
      createdAt: "2026-12-16T03:00:00Z",
      metadata: {
        type: "text",
        routineId: "rt-1",
        routineName: "夜间合并进度巡检",
        routineExecutionId: "exec-1",
      },
    });
    expect(routineEvent).toEqual({
      kind: "routine_triggered",
      routineId: "rt-1",
      routineName: "夜间合并进度巡检",
      routineExecutionId: "exec-1",
      prompt: "检查夜间合并批次进度。",
    });
  });

  it("maps widget, secret-request, legacy user-form, computer-handoff, and outcome-card metadata", () => {
    const widgetCard = mapMetadataToInteractiveCard(
      {
        type: "widget",
        widget: {
          prompt: "你想用哪种方式登录？",
          options: [
            { label: "手机验证码登录", value: "sms", style: "primary" },
            { label: "账号密码登录", value: "pwd" },
          ],
          allowCustom: true,
        },
        respondedLabel: "手机验证码登录",
        respondedValue: "sms",
      },
      "m-w",
      "bot",
      "bot-1",
    );
    expect(widgetCard?.kind).toBe("question");
    if (widgetCard?.kind === "question") {
      expect(widgetCard.options).toEqual(["手机验证码登录", "账号密码登录"]);
      expect(widgetCard.optionItems).toHaveLength(2);
      expect(widgetCard.status).toBe("answered");
      expect(widgetCard.answer).toBe("手机验证码登录");
    }

    const dismissedWidget = mapMetadataToInteractiveCard(
      {
        type: "widget",
        widget: { prompt: "换个问法", options: [{ label: "A", value: "a" }] },
        widgetDismissed: true,
      },
      "m-wd",
      "bot",
      "bot-1",
    );
    expect(dismissedWidget?.kind === "question" && dismissedWidget.status).toBe("dismissed");

    const secretCard = mapMetadataToInteractiveCard(
      {
        type: "secret-request",
        secretRequest: {
          name: "NAS_SMB_PASSWORD",
          label: "NAS SMB 密码",
          description: "仅写进环境变量",
        },
        secretProvided: true,
      },
      "m-s",
      "bot",
      "bot-1",
    );
    expect(secretCard).toMatchObject({
      kind: "secret_input",
      secretName: "NAS_SMB_PASSWORD",
      title: "NAS SMB 密码",
      hint: "仅写进环境变量",
      status: "submitted",
      stored: true,
    });
    expect(isCardCaption(secretCard!, "Secret requested: NAS SMB 密码")).toBe(true);

    const formCard = mapMetadataToInteractiveCard(
      {
        type: "user-form",
        form: {
          title: "挂载 SMB 共享",
          instruction: "先填用户名",
          fields: [{ id: "smb_user", type: "text", label: "SMB 用户名", required: true }],
        },
        formReceipt: { status: "submitted", fields: [{ id: "smb_user", status: "unfilled" }] },
        cardState: "submitted",
      },
      "m-f",
      "bot",
      "bot-1",
    );
    expect(formCard).toMatchObject({
      kind: "user_form",
      title: "挂载 SMB 共享",
      status: "submitted",
    });

    const handoffCard = mapMetadataToInteractiveCard(
      {
        type: "computer-handoff",
        computerHandoff: {
          domain: "yuebaoxiao.com",
          reason: "在浏览器里登录悦报销",
          category: "auth",
        },
        computerHandoffState: "dismissed",
      },
      "m-h",
      "bot",
      "bot-1",
    );
    expect(handoffCard).toMatchObject({
      kind: "computer_handoff",
      targetUrl: "yuebaoxiao.com",
      reason: "在浏览器里登录悦报销",
      status: "dismissed",
    });

    const outcomeCard = mapMetadataToInteractiveCard(
      {
        type: "outcome-card",
        outcomeCard: {
          outcomeId: "out-1",
          title: "安卓客户端右滑引用修复",
          stage: "review",
          summary: "等待验收",
          revision: 1,
        },
      },
      "m-o",
      "system",
      null,
    );
    expect(outcomeCard).toMatchObject({
      kind: "outcome_card",
      outcomeId: "out-1",
      title: "安卓客户端右滑引用修复",
      stage: "review",
    });
    expect(isCardCaption(outcomeCard!, "Goal · 安卓客户端右滑引用修复 · review")).toBe(true);
  });

  it("maps legacy replyTo string and singular metadata.attachment with assetId", async () => {
    expect(mapMetadataToReplyTo({ replyTo: "msg-orig-1" })).toEqual({
      id: "msg-orig-1",
      senderName: "",
      excerpt: "",
    });

    const mockFetch = vi.fn().mockResolvedValue(
      new Response(
        JSON.stringify({
          channelId: "ch-1",
          messages: [
            {
              id: "m-att-1",
              channel_id: "ch-1",
              sender_kind: "agent",
              content: "outlook_inbox.png",
              created_at: "2026-11-07T00:00:00Z",
              metadata: {
                type: "attachment",
                attachment: {
                  assetId: "dd80786f96be3c5022660d750bece20e7bf1a9f23a9adafcb16617430e014cea",
                  fileName: "outlook_inbox.png",
                  mimeType: "image/png",
                  byteSize: 227662,
                },
              },
            },
          ],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );
    const api = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8985",
      getToken: () => "tok",
      fetchImpl: mockFetch as unknown as typeof fetch,
    });
    const detail = await api.getChannelDetail("ch-1");
    expect(detail.messages[0]?.attachments).toEqual([
      {
        id: "dd80786f96be3c5022660d750bece20e7bf1a9f23a9adafcb16617430e014cea",
        sha256: "dd80786f96be3c5022660d750bece20e7bf1a9f23a9adafcb16617430e014cea",
        name: "outlook_inbox.png",
        mimeType: "image/png",
        byteSize: 227662,
        url: "http://127.0.0.1:8985/api/v0/assets/dd80786f96be3c5022660d750bece20e7bf1a9f23a9adafcb16617430e014cea",
      },
    ]);
  });
});

describe("ChatView & ChatCardRenderer conversation element rendering", () => {
  it("renders nested identity-changed, automation-changed, name-changed, and collapsible routine trigger without blank pills", async () => {
    const onOpenRoutine = vi.fn();
    const onOpenOutcome = vi.fn();
    const messages: ChatMessage[] = [
      {
        id: "msg-id-nested",
        channelId: "chan-leads",
        senderKind: "system",
        senderName: "System",
        senderBotId: "bot-leads",
        content: "Identity updated",
        createdAt: "2026-12-16T02:19:21Z",
        metadata: {
          type: "event",
          event: {
            type: "identity-changed",
            length: 1017,
            source: "bot",
            revisionId: "rev-2",
            previousRevisionId: "rev-1",
          },
        },
      },
      {
        id: "msg-auto-updated",
        channelId: "chan-leads",
        senderKind: "system",
        senderName: "System",
        senderBotId: "bot-leads",
        content: "",
        createdAt: "2026-12-16T02:19:28Z",
        metadata: {
          type: "event",
          event: {
            type: "automation-changed",
            action: "updated",
            automationId: "auto-morning",
            automationName: "工作日招标线索早报",
          },
        },
      },
      {
        id: "msg-name-changed",
        channelId: "chan-leads",
        senderKind: "system",
        senderName: "System",
        senderBotId: "bot-leads",
        content: "",
        createdAt: "2026-12-16T02:20:00Z",
        metadata: {
          type: "event",
          event: {
            type: "name-changed",
            from: "招标助手",
            to: "线索",
          },
        },
      },
      {
        id: "msg-routine-trigger",
        channelId: "chan-leads",
        senderKind: "system",
        senderName: "System",
        senderBotId: "bot-leads",
        content: "每天 9:00 汇总新商机。",
        createdAt: "2026-12-16T02:21:00Z",
        metadata: {
          type: "text",
          routineId: "auto-morning",
          routineName: "工作日招标线索早报",
          routineExecutionId: "exec-1",
        },
      },
      {
        id: "msg-empty-system",
        channelId: "chan-leads",
        senderKind: "system",
        senderName: "System",
        content: "",
        createdAt: "2026-12-16T02:22:00Z",
        metadata: { type: "event", event: { type: "unknown-silent-event" } },
      },
    ];

    const api = makeMockApi({
      getChannelDetail: vi.fn().mockResolvedValue({
        channelId: "chan-leads",
        title: "线索",
        kind: "bot_dm",
        messages,
        pendingQuestions: [],
        pendingForms: [],
        activeRuns: [],
        pendingExternalDrafts: [],
        pendingSecrets: [],
      }),
    });

    const { container } = render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-leads"
          channelTitle="线索"
          defaultBotId="bot-leads"
          bots={[makeBot()]}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
          channelKind="bot_dm"
          onOpenRoutine={onOpenRoutine}
          onOpenOutcome={onOpenOutcome}
        />
      </TooltipProvider>,
    );

    const idPill = await screen.findByTestId("chat-identity-changed-event");
    expect(idPill).toHaveTextContent("机器人更新了自己的身份认知（1017 字）");
    expect(idPill).not.toHaveTextContent("查看对比");
    expect(screen.queryByText("Identity updated")).toBeNull();

    const autoPill = await screen.findByTestId("chat-automation-changed-event");
    expect(autoPill).toHaveTextContent("已更新定时任务「工作日招标线索早报」");
    expect(autoPill).not.toHaveTextContent("查看");
    fireEvent.click(autoPill.querySelector("button")!);
    expect(onOpenRoutine).toHaveBeenCalledWith("auto-morning");

    const namePill = await screen.findByTestId("chat-name-changed-event");
    expect(namePill).toHaveTextContent("名称已从「招标助手」修改为「线索」");

    const triggerPill = await screen.findByTestId("chat-routine-trigger-event");
    expect(triggerPill).toHaveTextContent("定时任务触发：工作日招标线索早报");
    expect(triggerPill).not.toHaveTextContent("查看指令");
    expect(screen.queryByText("每天 9:00 汇总新商机。")).toBeNull();
    fireEvent.click(triggerPill.querySelector("button")!);
    expect(await screen.findByText("每天 9:00 汇总新商机。")).toBeInTheDocument();

    // Ensure no empty system bubbles rendered
    expect(container.querySelectorAll('.bs-message-bubble[data-role="system"]')).toHaveLength(0);
  });

  it("renders outcome_card and dismissed computer_handoff cleanly", () => {
    const onOpenOutcome = vi.fn();
    render(
      <>
        <ChatCardRenderer
          locale="zh-CN"
          onOpenOutcome={onOpenOutcome}
          card={{
            kind: "outcome_card",
            cardId: "oc-1",
            outcomeId: "out-42",
            title: "项目验收单整理",
            stage: "attention",
            summary: "等待确认最终金额",
          }}
        />
        <ChatCardRenderer
          locale="zh-CN"
          card={{
            kind: "computer_handoff",
            cardId: "ch-1",
            title: "",
            targetUrl: "yuebaoxiao.com",
            reason: "请登录悦报销",
            status: "dismissed",
          }}
        />
      </>,
    );

    const oc = screen.getByTestId("card-outcome");
    expect(oc).toHaveTextContent("项目验收单整理");
    expect(oc).toHaveTextContent("待关注");
    expect(oc).toHaveTextContent("等待确认最终金额");
    expect(oc).not.toHaveTextContent("查看目标");
    fireEvent.click(oc);
    expect(onOpenOutcome).toHaveBeenCalledWith("out-42");

    const handoff = screen.getByTestId("card-computer-handoff");
    expect(handoff).toHaveTextContent("已跳过");
    expect(handoff).toHaveTextContent("yuebaoxiao.com");
    expect(screen.queryByText("已登录，让机器人继续")).toBeNull();
  });

  it("initializes and submits rich widget option value, displays matching label, and handles empty respondedLabel", async () => {
    const onAnswerQuestion = vi.fn().mockResolvedValue(undefined);
    const pendingWidget = mapMetadataToInteractiveCard(
      {
        type: "widget",
        widget: {
          prompt: "选择登录方式",
          options: [
            { label: "手机验证码登录", value: "sms" },
            { label: "账号密码登录", value: "pwd" },
          ],
        },
      },
      "m-rich-pending",
      "bot",
      "bot-1",
    );
    expect(pendingWidget?.kind).toBe("question");

    const { rerender } = render(
      <ChatCardRenderer
        locale="zh-CN"
        card={pendingWidget!}
        onAnswerQuestion={onAnswerQuestion}
      />,
    );

    const smsBtn = screen.getByRole("button", { name: "手机验证码登录" });
    expect(smsBtn).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(screen.getByRole("button", { name: "确认回答" }));
    expect(onAnswerQuestion).toHaveBeenCalledWith("sms");

    const answeredWithEmptyLabel = mapMetadataToInteractiveCard(
      {
        type: "widget",
        widget: {
          prompt: "选择登录方式",
          options: [
            { label: "手机验证码登录", value: "sms" },
            { label: "账号密码登录", value: "pwd" },
          ],
        },
        respondedLabel: "",
        respondedValue: "pwd",
      },
      "m-rich-answered",
      "bot",
      "bot-1",
    );
    expect(answeredWithEmptyLabel?.kind).toBe("question");
    if (answeredWithEmptyLabel?.kind === "question") {
      expect(answeredWithEmptyLabel.status).toBe("answered");
      expect(answeredWithEmptyLabel.answer).toBe("pwd");
    }

    rerender(<ChatCardRenderer locale="zh-CN" card={answeredWithEmptyLabel!} />);
    expect(screen.getByTestId("card-question")).toHaveTextContent("你的选择：账号密码登录");
  });

  it("calls /computer-handoff endpoint and surfaces errors on handoff failure", async () => {
    const onActOnComputerHandoff = vi.fn().mockRejectedValue(new Error("handoff_failed"));
    render(
      <ChatCardRenderer
        locale="zh-CN"
        onActOnComputerHandoff={onActOnComputerHandoff}
        card={{
          kind: "computer_handoff",
          cardId: "ch-pending",
          title: "请在电脑上登录",
          targetUrl: "outlook.office.com",
          reason: "请完成登录",
          status: "waiting_human",
        }}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "已登录，让机器人继续" }));
    expect(onActOnComputerHandoff).toHaveBeenCalledWith("complete");
    expect(await screen.findByRole("alert")).toBeInTheDocument();
  });

  it("suppresses non-renderable empty system events before timeline grouping so no orphaned timestamp appears", async () => {
    const api = makeMockApi({
      getChannelDetail: vi.fn().mockResolvedValue({
        channelId: "chan-leads",
        title: "线索",
        kind: "bot_dm",
        messages: [
          {
            id: "msg-silent-only",
            channelId: "chan-leads",
            senderKind: "system",
            senderName: "System",
            content: "",
            createdAt: "2026-12-16T01:00:00Z",
            metadata: { type: "event", event: { type: "unknown-silent" } },
          },
          {
            id: "msg-real-1",
            channelId: "chan-leads",
            senderKind: "bot",
            senderBotId: "bot-leads",
            senderName: "线索",
            content: "正常回复内容",
            createdAt: "2026-12-16T02:00:00Z",
          },
        ],
        pendingQuestions: [],
        pendingForms: [],
        activeRuns: [],
        pendingExternalDrafts: [],
        pendingSecrets: [],
      }),
    });

    const { container } = render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-leads"
          channelTitle="线索"
          defaultBotId="bot-leads"
          bots={[makeBot()]}
          locale="zh-CN"
          enterprisePaused={false}
          isEnterprise={false}
          channelKind="bot_dm"
        />
      </TooltipProvider>,
    );

    expect(await screen.findByText("正常回复内容")).toBeInTheDocument();
    expect(container.querySelectorAll("time.bs-idle-gap-time")).toHaveLength(1);
    expect(container.querySelectorAll("time.bs-message-action-time")).toHaveLength(1);
  });
});
