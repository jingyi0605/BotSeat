import { BotSeatApiError, type WorkspaceApi } from "./api-client";
import type {
  ActivityLogOp,
  ActivityLogTask,
  ActivityLogTaskDetail,
  ActivityPanelOverview,
  AuthConfigResponse,
  AutomationWebhookPublicUrlCheck,
  AutomationWebhookPublicUrlView,
  BotIdentityRevision,
  BotMemoryCreateInput,
  BotDream,
  BotDreamApplyMode,
  BotDreamReviewInput,
  BotDreamReviewResult,
  BotMemoryCurationRunResult,
  BotMemoryCurationView,
  BotMemoryEntry,
  BotMemoryListResponse,
  BotMemoryMutationResult,
  BotMemorySnapshotDetail,
  BotMemorySnapshotSummary,
  BotMemoryUpdateInput,
  BotSummary,
  BotTaskDetailView,
  BotTaskView,
  BotTemplateMutationAction,
  BotTemplateMutationResult,
  BotTemplateRecipe,
  BrowserNetworkConfigView,
  CreateOrUpdateRoutineInput,
  CreateQuickTaskInput,
  CreateQuickTaskResult,
  CreateSideChatInput,
  CreateSideChatResult,
  DeleteSideChatResult,
  GroupCoordinationUpdateInput,
  GroupTasksSummaryView,
  PostBotTaskMessageResult,
  RoutineExecutionView,
  ShareBotTaskResult,
  SideChatView,
  StopBotTaskResult,
  UpdateBotInput,
  BrowserNetworkEgressView,
  BrowserNetworkQualityView,
  CalendarFeedConfig,
  CalendarFeedRecord,
  CalendarSyncAccountRecord,
  ChannelActivityRun,
  ChatStopResult,
  ChannelDetailSnapshot,
  ChatMessage,
  ClientBootstrapSnapshot,
  CloudComputerTelemetryItem,
  ComposioAppSummary,
  ComposioInitiateResult,
  ComputerDisplayConfigView,
  ComputerDockerConfig,
  ComputerNetworkPolicyMode,
  ComputerNetworkPolicyRule,
  ComputerNetworkPolicyView,
  ComputerResourceLimitsView,
  ConnectedInferenceProvider,
  ConnectComposioInput,
  ConnectInferenceProviderInput,
  ConnectPipedreamInput,
  ConfigureConnectionRequest,
  CreateBotInput,
  CreateBotResult,
  ClearBotHistoryResult,
  DeleteBotResult,
  DshPairRequest,
  DshPairResult,
  ExecutionEnvironmentTestResult,
  ExecutionEnvironmentView,
  ExternalDraftCardState,
  ExternalDraftContent,
  FeatureSettingsView,
  ForwardLibraryItemResult,
  HostMachinePublicView,
  ImageCandidateModelView,
  ImageGenerationSettingsView,
  ImageGenerationTestResult,
  ImageModelRef,
  InferenceProviderPreset,
  InferenceSelection,
  InferenceSettingsView,
  InferenceTestResult,
  InstallOnlineAppInput,
  LibraryEntryView,
  LibraryItem,
  LibraryLinkedOutcomeView,
  LibraryListParams,
  LibraryListResponse,
  LibraryOutcomeSearchItem,
  LibraryPreferencesView,
  LibraryRecentResponse,
  LibrarySystemTagKey,
  LibraryTagFacetView,
  LoginResponse,
  ManagedCatalogConfigUpdate,
  ManagedCatalogConfigView,
  ManualPluginAuthRequest,
  ModelProviderItem,
  NotificationPreferencesView,
  OnlineDirectoryApp,
  OnlineDirectoryPage,
  OnlineDirectoryStats,
  OutcomeAutoAcceptRuleView,
  OutcomeDecision,
  OutcomeRecord,
  PersonalTokenUsageDetailsView,
  PersonalUsagePeriod,
  PipedreamAppSummary,
  PipedreamConnectTokenResult,
  PluginCenterSnapshot,
  PluginConnection,
  PluginConnectionConfiguration,
  PluginConnectionState,
  PluginConnectionStatusItem,
  PluginDeviceLinkPollRequest,
  PluginDeviceLinkPollResult,
  PluginInstallationRecord,
  PluginManagementSnapshot,
  PluginManifestSummary,
  PluginMessagingBindingView,
  PluginNotificationSubscription,
  PluginNotificationTestOutcome,
  UpsertPluginMessagingBindingRequest,
  PluginOAuthExchangeResult,
  PluginSkillInput,
  PluginSkillSummary,
  PluginTestResult,
  PluginWebhookBaseUrlView,
  RoutineRecord,
  BotRoutine,
  SearchResponse,
  ServerRuntimeConfig,
  TaskConfiguration,
  ServerUpdateView,
  SettingsWorkspaceSnapshot,
  PluginOAuthCallbackRequest,
  SpaceKind,
  StartPluginOAuthRequest,
  StartPluginOAuthResult,
  SystemActivityView,
  SystemVersionView,
  ToolApprovalPolicy,
  ToolCatalogMode,
  TranscriptionCheckResult,
  TranscriptionSettingsView,
  UploadedAssetMeta,
  UserTimeZoneView,
  ScreenVncTicket,
  ScreenTakeoverInput,
  ScreenTakeoverResult,
  VoiceCheckResultView,
  VoiceLocalModelAction,
  VoiceLocalModelItem,
  VoiceLocalModelsView,
  VoiceSettingsFullView,
  WebProvidersFullView,
  WebToolKind,
  WebToolStrategy,
  WireProductEvent,
  UserProfileView,
  WorkspaceProjectTokenUsageView,
  WorkspaceTokenUsageView,
} from "./types";

/**
 * Stateful, strictly isolated Demo Mode adapter (Spec 012 NFR 3.3).
 * Implements the full `WorkspaceApi` contract in memory so all Task 2.2
 * workflows (chat cards, multi-bot relay, outcomes/decisions, routines,
 * library, plugins + LazyToolCatalog) work interactively offline.
 */
export class DemoWorkspaceApi implements WorkspaceApi {
  private readonly spaceKind: SpaceKind;
  private cursorSeq = 1042;
  private channels: Record<string, ChannelDetailSnapshot>;
  private outcomes: OutcomeRecord[];
  private decisions: OutcomeDecision[];
  private routines: RoutineRecord[];
  private calendar: CalendarFeedConfig;
  private library: LibraryItem[];
  private libraryHiddenBotIds: string[] = [];
  private libraryEntryMeta = new Map<
    string,
    {
      kind: "note" | "file";
      sourceKind: string;
      origin: "user" | "bot";
      byteSize: number;
      mimeType: string;
      tags: string[];
      linkedOutcomes: LibraryLinkedOutcomeView[];
      lastOpenedAt: string | null;
      createdAt: string;
      updatedAtIso: string;
      outcomeId?: string | null;
      channelId?: string | null;
      noteContent?: string;
      syncToMemory?: boolean;
      outcomeRevision?: number;
    }
  >();
  private pluginCenter: PluginCenterSnapshot;
  private demoPluginManifests: Record<string, PluginManifestSummary>;
  private demoPluginConnections: PluginConnection[];
  private demoPluginSecrets = new Map<string, Record<string, string>>();
  private demoPluginNotifications = new Map<string, PluginNotificationSubscription>();
  private demoPluginMessaging = new Map<string, PluginMessagingBindingView>();
  private demoConnectionSeq = 10;
  private pluginSkills: PluginSkillSummary[] = [
    {
      id: "skill-weekly-report",
      slug: "weekly-report",
      name: "Weekly Report",
      description: "Summarize weekly progress, blockers, and next milestones",
      body: "# Weekly Report\n\nCollect progress, blockers and next milestones.",
    },
    {
      id: "skill-code-review",
      slug: "code-review",
      name: "Code Review",
      description: "Inspect diffs for correctness, security, and maintainability",
      body: "# Code Review\n\nReview the diff for correctness first.",
    },
    {
      id: "skill-web-research",
      slug: "web-research",
      name: "Web Research",
      description: "Gather multi-source facts with citations",
      sourcePluginId: "github",
    },
  ];
  private settingsWorkspace: SettingsWorkspaceSnapshot;
  private demoScreenGeneration = 0;
  private uploadedAssets = new Map<string, { meta: UploadedAssetMeta; bytes: Uint8Array }>();
  private deletedBotIds = new Set<string>();
  private deletedGroupIds = new Set<string>();
  private clearedRunChannels = new Set<string>();
  /** Simulated live runs per channel (thinking -> tool -> typing -> reply). */
  private demoRuns: Record<string, ChannelActivityRun[]> = {};

  constructor(spaceKind: SpaceKind = "enterprise") {
    this.spaceKind = spaceKind;
    const isEnterprise = spaceKind === "enterprise";

    this.channels = {
      "chan-atlas": {
        channelId: "chan-atlas",
        messages: [
          {
            id: "msg-100",
            channelId: "chan-atlas",
            senderKind: "user",
            senderName: isEnterprise ? "周明远" : "Jackson",
            content:
              "帮我汇总本周「星河 ERP 升级」的进度和预算消耗，生成周报摘要并在飞书发送前让我确认。",
            createdAt: "2026-12-22T06:29:00Z",
            readReceipt: true,
          },
          {
            id: "msg-101",
            channelId: "chan-atlas",
            senderKind: "bot",
            senderBotId: "bot-atlas",
            senderName: "项目管家 Atlas",
            content: [
              "### 星河 ERP 升级 · 第 51 周周报摘要",
              "",
              "整体进度 **78%**，预算已消耗 **¥369,400 / ¥390,000（94.7%）**。其中 UAT 验收超支 **16.4%**，建议周三例会确认是否追加预算。",
              "",
              "| 工作流 | 进度 | 已消耗 / 预算 | 状态 |",
              "| :--- | :---: | ---: | :--- |",
              "| 数据迁移 | 92% | ¥186,400 / ¥200,000 | 正常 |",
              "| 接口联调 | 78% | ¥124,800 / ¥140,000 | 正常 |",
              "| UAT 验收 | 45% | ¥58,200 / ¥50,000 | **超支 16.4%** |",
            ].join("\n"),
            createdAt: "2026-12-22T06:30:12Z",
            thinkingDurationSec: 2.4,
            thinkingSummary: "核对 W51 里程碑工时表、拉取财务实付明细并交叉比对企业知识库风险阈值。",
            toolCalls: [
              {
                id: "tc-1",
                toolName: "sheets.query",
                summary: "读取项目账单与周报",
                durationMs: 410,
                status: "success",
                paramsPreview: '{ "file": "营收汇总.xlsx", "range": "Q4!A1:F48" }',
                resultPreview: 'rows: 3 · spent: 369400 / 390000 · over_budget: ["UAT 验收"]',
              },
              {
                id: "tc-2",
                toolName: "kb.search",
                summary: "检索企业知识库",
                durationMs: 580,
                status: "success",
                paramsPreview: '{ "query": "星河 ERP UAT 预算阈值" }',
                resultPreview: "命中 2 条制度文档（超支 > 15% 须立项人确认）",
              },
            ],
            card: {
              kind: "external_draft",
              cardId: "draft-feishu-w51",
              channelLabel: "飞书项目群",
              toolName: "feishu.message.send",
              recipients: "星河 ERP 升级项目组 · 23 人（@周明远、@林晓）",
              preview:
                "【W51 周报】整体进度 78%，预算消耗 94.7%（¥369,400/¥390,000），UAT 超支 16.4% 待例会确认。",
              pausedSteps: 1,
              status: "pending",
            },
          },
          {
            id: "msg-a2a-1",
            channelId: "chan-atlas",
            senderKind: "bot",
            senderBotId: "bot-atlas",
            senderName: "项目管家 Atlas",
            content: "Ledger，麻烦核对一下 12 月供应商发票流水，确认 UAT 超支部分是否已开票。",
            createdAt: "2026-12-22T06:30:10Z",
            metadata: { toAgent: { id: "bot-ledger", name: "财务分析师 Ledger", kind: "agent" } },
          },
          {
            id: "msg-a2a-2",
            channelId: "chan-atlas",
            senderKind: "bot",
            senderBotId: "bot-ledger",
            senderName: "财务分析师 Ledger",
            content: "已核对：UAT 超支的 ¥8,200 中有 ¥6,000 已开票，剩余 ¥2,200 预计下周一到票。",
            createdAt: "2026-12-22T06:30:40Z",
            metadata: { fromAgent: { id: "bot-ledger", name: "财务分析师 Ledger" } },
          },
          {
            id: "msg-a2a-3",
            channelId: "chan-atlas",
            senderKind: "bot",
            senderBotId: "bot-atlas",
            senderName: "项目管家 Atlas",
            content: "收到，我会把未到票金额写进周报风险项。",
            createdAt: "2026-12-22T06:30:55Z",
            metadata: { toAgent: { id: "bot-ledger", name: "财务分析师 Ledger", kind: "agent" } },
          },
          {
            id: "msg-101b",
            channelId: "chan-atlas",
            senderKind: "bot",
            senderBotId: "bot-atlas",
            senderName: "项目管家 Atlas",
            content: "另外为了拉取外部供应商对账单，我需要你补充一个临时凭证或确认登录态：",
            createdAt: "2026-12-22T06:31:00Z",
            card: {
              kind: "secret_input",
              cardId: "sec-erp-token",
              secretName: "ERP_VENDOR_API_TOKEN",
              botId: "bot-atlas",
              protected: true,
              hint: "",
              status: "pending",
            },
          },
        ],
      },
      "chan-warroom": {
        channelId: "chan-warroom",
        relay: {
          active: true,
          branchId: "branch-w51",
          currentBotName: "财务分析师 Ledger",
          queue: ["项目管家 Atlas（已完成）", "财务分析师 Ledger（执行中）", "合同审阅 Lex（排队）"],
          subagents: [
            { id: "sub-1", label: "核对 12 月供应商发票流水", status: "running" },
            { id: "sub-2", label: "拉取 UAT 缺陷关闭曲线", status: "done" },
          ],
        },
        groupGoal: {
          id: "goal-w51",
          title: "本周五前完成星河 ERP 升级终验交付包",
          progressPercent: 72,
          tasks: [
            { id: "gt-1", title: "数据迁移压测核对", assigneeBot: "Atlas", status: "done" },
            { id: "gt-2", title: "预算超支归因与对账表", assigneeBot: "Ledger", status: "in_progress" },
            { id: "gt-3", title: "终验 SLA 法律条款复核", assigneeBot: "Lex", status: "todo" },
          ],
        },
        messages: [
          {
            id: "msg-201",
            channelId: "chan-warroom",
            senderKind: "bot",
            senderBotId: "bot-atlas",
            senderName: "项目管家 Atlas",
            branchId: "branch-w51",
            content: "我已汇总技术侧迁移报告，请 @Ledger 复核预算偏差，并请负责人确认例会地点。",
            createdAt: "2026-12-22T06:20:00Z",
            card: {
              kind: "question",
              cardId: "q-uat-budget",
              prompt: "UAT 验收超支 16.4%，是否先按预备金池自动划拨？",
              options: ["动用 10% 预备金", "周三例会表决后再定", "冻结非关键需求"],
              status: "pending",
            },
          },
          {
            id: "msg-202",
            channelId: "chan-warroom",
            senderKind: "bot",
            senderBotId: "bot-ledger",
            senderName: "财务分析师 Ledger",
            branchId: "branch-w51",
            content: "已锁定供应商门户账单页，但需要你人工扫码登录一次企业网银对账后台：",
            createdAt: "2026-12-22T06:24:00Z",
            card: {
              kind: "computer_handoff",
              cardId: "handoff-bank",
              title: "",
              targetUrl: "https://finance.xinghe.internal/reconcile",
              reason: "请使用 UKey 或扫码完成验证，再让机器人继续。",
              status: "waiting_human",
            },
          },
          {
            id: "msg-203",
            channelId: "chan-warroom",
            senderKind: "bot",
            senderBotId: "bot-nova",
            senderName: "增长运营 Nova",
            branchId: "branch-w51",
            content: "顺便补充周五线下验收复盘会的会议地点卡片与表单确认：",
            createdAt: "2026-12-22T06:26:00Z",
            card: {
              kind: "location_card",
              cardId: "loc-1",
              placeName: "星河中心 T2 · 18F 作战室",
              address: "上海市徐汇区漕河泾开发区宜山路 900 号",
              latitude: 31.1695,
              longitude: 121.4042,
            },
          },
        ],
      },
      "chan-ledger": {
        channelId: "chan-ledger",
        messages: [
          {
            id: "msg-301",
            channelId: "chan-ledger",
            senderKind: "bot",
            senderBotId: "bot-ledger",
            senderName: "财务分析师 Ledger",
            content: "Q4 回款预测已更新，请确认以下发票抬头与税号预填信息：",
            createdAt: "2026-12-22T06:10:00Z",
            card: {
              kind: "user_form",
              cardId: "form-invoice",
              title: "终验发票开具信息确认",
              fields: [
                { key: "title", label: "发票抬头", value: "星河智能科技有限公司" },
                { key: "taxId", label: "纳税人识别号", value: "91310104MA1FR8821X" },
                { key: "amount", label: "开票金额（元）", value: "369400" },
              ],
              status: "pending",
            },
          },
        ],
      },
    };

    this.outcomes = [
      {
        id: "out-erp-w51",
        title: "星河 ERP 升级 · Q4 终验交付包",
        ownerBotName: "项目管家 Atlas",
        status: "pending_acceptance",
        dueDate: "2026-12-26",
        autoAcceptEnabled: false,
        contractVersion: 3,
        contractSummary: "输出数据迁移压测报告、接口联调签收单、预算核算表与上线回滚演练记录。",
        planningNotes: [
          "v1：确立 4 项核心交付物与截止日 12-24",
          "v2：补充财务对账单与法务 SLA 审查工作项",
          "v3：因 UAT 外部测试延后 2 天，截止日顺延至 12-26",
        ],
        workItems: [
          { id: "wi-1", title: "完成 120 万条历史订单迁移校验", kind: "bot", assignee: "Atlas", status: "done" },
          { id: "wi-2", title: "生成 Q4 营收与成本差异审计表", kind: "bot", assignee: "Ledger", status: "done" },
          {
            id: "wi-3",
            title: "线下签署纸质 UAT 验收确认函并上传扫描件",
            kind: "human_action",
            assignee: isEnterprise ? "周明远（本人）" : "Jackson（本人）",
            status: "in_progress",
          },
        ],
        evidences: [
          {
            id: "ev-1",
            level: 4,
            title: "Q4-交付验收报告.pdf",
            fileSize: "2.4 MB · 12 页",
            summary: "含压测吞吐曲线、全部 38 项接口联调通过截图与 SHA-256 校验清单",
            preApproved: true,
          },
          {
            id: "ev-2",
            level: 3,
            title: "营收汇总与预算核算.xlsx",
            fileSize: "186 KB · 48 行",
            summary: "按工作流拆解预算执行率，高亮标注 UAT 超支明细",
            preApproved: false,
          },
        ],
      },
      {
        id: "out-sla-2027",
        title: "2027 供应商框架协议风险审查",
        ownerBotName: "合同审阅 Lex",
        status: "contract_review",
        dueDate: "2026-12-30",
        autoAcceptEnabled: true,
        contractVersion: 1,
        contractSummary: "扫描 14 份供应商年度框架协议，定位违约金上限、数据跨境与知识产权隐患。",
        planningNotes: ["v1：合同草案待批准后启动批量扫描"],
        workItems: [
          { id: "wi-4", title: "批量解析 PDF 合同并抽取条款矩阵", kind: "bot", assignee: "Lex", status: "todo" },
        ],
        evidences: [],
      },
    ];

    this.decisions = [
      {
        id: "dec-1",
        outcomeId: "out-erp-w51",
        outcomeTitle: "星河 ERP 升级 · Q4 终验交付包",
        botName: "项目管家 Atlas",
        question: "UAT 验收因外部团队加班超支 ¥8,200（+16.4%），请裁决预算处理方案：",
        options: ["从项目预备金池划拨补足", "追加 Q4 专项预算（需财务复核）", "缩减次要报表需求以持平预算"],
        multiSelect: false,
        status: "pending",
        createdAt: "2026-12-22T06:28:00Z",
      },
      {
        id: "dec-2",
        outcomeId: "out-sla-2027",
        outcomeTitle: "2027 供应商框架协议风险审查",
        botName: "合同审阅 Lex",
        question: "审查标准需要覆盖以下哪些合规基线？（可多选）",
        options: ["数据境内存储红线", "SLA 99.95% 违约赔付", "开源组件许可合规"],
        multiSelect: true,
        status: "pending",
        createdAt: "2026-12-22T05:40:00Z",
      },
    ];

    this.routines = [
      {
        id: "rt-0",
        name: "工作日早间项目汇总",
        botName: "项目管家 Atlas",
        botId: "bot-atlas",
        triggerKind: "cron",
        scheduleExpr: "30 8 * * 1-5",
        enabled: true,
        lastRunAt: "2026-12-23 08:30",
        lastStatus: "success",
        history: [],
      },
      {
        id: "rt-1",
        name: "每周五项目进度与预算周报",
        botName: "项目管家 Atlas",
        botId: "bot-atlas",
        triggerKind: "cron",
        scheduleExpr: "0 16 * * 5",
        enabled: true,
        lastRunAt: "2026-12-18 16:00",
        lastStatus: "success",
        history: [
          { id: "rh-1", ranAt: "2026-12-18 16:00", status: "success", summary: "生成 W50 周报并提交飞书草稿审批" },
          { id: "rh-2", ranAt: "2026-12-11 16:00", status: "success", summary: "生成 W49 周报，零预算异常" },
        ],
      },
      {
        id: "rt-2",
        name: "每 4 小时巡检专用电脑与回款异常",
        botName: "财务分析师 Ledger",
        botId: "bot-ledger",
        triggerKind: "interval",
        scheduleExpr: "every 4h",
        enabled: true,
        lastRunAt: "2026-12-22 12:00",
        lastStatus: "success",
        history: [
          { id: "rh-3", ranAt: "2026-12-22 12:00", status: "success", summary: "发现 1 笔逾期 3 天应收账款已提醒" },
        ],
      },
      {
        id: "rt-3",
        name: "新合同上传自动触发法务初筛",
        botName: "合同审阅 Lex",
        botId: "bot-lex",
        triggerKind: "event",
        scheduleExpr: "on library.upload (*.pdf)",
        enabled: false,
        lastRunAt: "2026-12-20 09:15",
        lastStatus: "success",
        history: [],
      },
    ];

    this.calendar = {
      icalUrl: "https://botseat.local/calendar/feed/demo-token.ics",
      caldavUrl: "https://botseat.local/caldav/users/me/",
      enabled: true,
      lastSyncedAt: "2026-12-22 14:30",
    };

    this.library = [
      {
        id: "lib-1",
        name: "Q4-交付验收报告.pdf",
        kind: "pdf",
        sizeLabel: "2.4 MB",
        sourceLabel: "Outcome · 星河 ERP 升级",
        pinned: true,
        trashed: false,
        updatedAt: "今天 14:31",
        botId: "bot-atlas",
      },
      {
        id: "lib-2",
        name: "营收汇总与预算核算.xlsx",
        kind: "spreadsheet",
        sizeLabel: "186 KB",
        sourceLabel: "对话 · 项目管家 Atlas",
        pinned: true,
        trashed: false,
        updatedAt: "今天 14:28",
        botId: "bot-atlas",
      },
      {
        id: "lib-3",
        name: "2027-供应商框架协议模板.docx",
        kind: "doc",
        sizeLabel: "412 KB",
        sourceLabel: "对话 · 合同审阅 Lex",
        pinned: false,
        trashed: false,
        updatedAt: "昨天 18:10",
        botId: "bot-lex",
      },
      {
        id: "lib-4",
        name: "W48-旧版草稿备份.pdf",
        kind: "pdf",
        sizeLabel: "920 KB",
        sourceLabel: "回收站",
        pinned: false,
        trashed: true,
        updatedAt: "3 天前",
      },
    ];
    const nowMs = Date.now();
    this.libraryEntryMeta.set("lib-1", {
      kind: "file",
      sourceKind: "outcome_output",
      origin: "bot",
      byteSize: 2_516_582,
      mimeType: "application/pdf",
      tags: ["Q4", "交付"],
      linkedOutcomes: [
        {
          id: "out-erp-q4",
          title: "星河 ERP 升级与 Q4 交付验收",
          kind: "standard",
          status: "pending_acceptance",
          relation: "deliverable",
          removable: false,
        },
      ],
      lastOpenedAt: new Date(nowMs - 3_600_000).toISOString(),
      createdAt: new Date(nowMs - 86_400_000).toISOString(),
      updatedAtIso: new Date(nowMs - 7_200_000).toISOString(),
      outcomeId: "out-erp-q4",
      channelId: "chan-atlas",
    });
    this.libraryEntryMeta.set("lib-2", {
      kind: "file",
      sourceKind: "chat_attachment",
      origin: "bot",
      byteSize: 190_464,
      mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
      tags: ["预算"],
      linkedOutcomes: [],
      lastOpenedAt: new Date(nowMs - 10_800_000).toISOString(),
      createdAt: new Date(nowMs - 172_800_000).toISOString(),
      updatedAtIso: new Date(nowMs - 14_400_000).toISOString(),
      channelId: "chan-atlas",
    });
    this.libraryEntryMeta.set("lib-3", {
      kind: "file",
      sourceKind: "chat_attachment",
      origin: "user",
      byteSize: 421_888,
      mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      tags: [],
      linkedOutcomes: [],
      lastOpenedAt: null,
      createdAt: new Date(nowMs - 259_200_000).toISOString(),
      updatedAtIso: new Date(nowMs - 86_400_000).toISOString(),
      channelId: "chan-lex",
    });
    this.libraryEntryMeta.set("lib-4", {
      kind: "file",
      sourceKind: "direct_upload",
      origin: "user",
      byteSize: 942_080,
      mimeType: "application/pdf",
      tags: [],
      linkedOutcomes: [],
      lastOpenedAt: null,
      createdAt: new Date(nowMs - 432_000_000).toISOString(),
      updatedAtIso: new Date(nowMs - 259_200_000).toISOString(),
    });

    this.pluginCenter = {
      lazyThreshold: 20,
      plugins: [
        {
          id: "feishu-bot",
          name: "飞书协作与消息",
          source: "pipedream",
          description: "通过 Pipedream Connect 零配置接入飞书群消息、多维表格与日程。",
          installed: true,
          connected: true,
          authKind: "oauth",
          version: "2.4.0",
          author: "BotSeat",
          category: "messaging",
          featured: true,
          toolCount: 12,
          connectionStatus: "ready",
        },
        {
          id: "github",
          name: "GitHub Issues & PR",
          source: "composio",
          description: "Composio 托管连接器，支持代码库检索、Issue 追踪与 PR 审阅。",
          installed: true,
          connected: true,
          authKind: "oauth",
          version: "1.9.2",
          author: "BotSeat",
          category: "developer",
          featured: true,
          toolCount: 18,
          connectionStatus: "ready",
        },
        {
          id: "plg-erp-openapi",
          name: "星河 ERP 内部 API (OpenAPI 3.1)",
          source: isEnterprise ? "enterprise_private" : "openapi",
          description: "零代码导入 OpenAPI 3.1 文档，自动生成带私网保护的受控 HTTP 工具。",
          installed: true,
          connected: true,
          authKind: "api_key",
          enterpriseLocked: isEnterprise,
          version: "3.1.0",
          author: "BotSeat",
          category: "custom",
          toolCount: 6,
          connectionStatus: "ready",
        },
        {
          id: "wechat",
          name: "微信 iLink 桥接",
          source: "marketplace",
          description: "支持扫码配对与外发消息草稿审阅卡片。",
          installed: false,
          connected: false,
          authKind: "qr",
          version: "1.3.0",
          author: "BotSeat",
          category: "messaging",
          featured: true,
          toolCount: 2,
        },
        {
          id: "bark-notify",
          name: "Bark 推送通知",
          nameEn: "Bark Notify",
          source: "marketplace",
          description: "iOS Bark 单向推送通知，action 类自动提权。",
          descriptionEn: "One-way iOS Bark push notifications with action priority boost.",
          installed: false,
          connected: false,
          authKind: "api_key",
          version: "1.0.0",
          author: "BotSeat",
          category: "notification",
          toolCount: 0,
        },
        {
          id: "notion",
          name: "Notion 知识库",
          nameEn: "Notion",
          source: "marketplace",
          description: "通过标准 Remote HTTP MCP 与 OAuth 2.1 动态注册接入 Notion。",
          descriptionEn: "Notion Remote MCP with dynamic public OAuth 2.1 PKCE.",
          installed: false,
          connected: false,
          authKind: "oauth",
          version: "1.0.0",
          author: "BotSeat",
          category: "office",
          featured: true,
          toolCount: 2,
        },
        {
          id: "email",
          name: "邮箱（IMAP/SMTP）",
          nameEn: "Email (IMAP/SMTP)",
          source: "marketplace",
          description: "IMAP/SMTP 邮件检索、新邮件事件轮询与经主人审阅的草稿外发。",
          descriptionEn: "IMAP/SMTP email reader, inbox poller, and reviewed outbound drafts.",
          installed: false,
          connected: false,
          authKind: "api_key",
          version: "1.0.0",
          author: "BotSeat",
          category: "office",
          featured: true,
          toolCount: 3,
        },
        {
          id: "dsh-web",
          name: "DSH-WEB 编码宿主",
          nameEn: "DSH-WEB",
          source: "marketplace",
          description: "Remote HTTP MCP 编码宿主，支持局域网一键配对与工作项同步。",
          descriptionEn: "Remote HTTP MCP coding host with one-click LAN pairing.",
          installed: false,
          connected: false,
          authKind: "api_key",
          version: "1.0.0",
          author: "BotSeat",
          category: "developer",
          toolCount: 3,
        },
        {
          id: "openstreetmap",
          name: "OpenStreetMap 地图",
          nameEn: "OpenStreetMap",
          source: "marketplace",
          description: "免账号、免 Key 的全球地点检索与路线规划。",
          descriptionEn: "Zero-key global place search and routing via OpenStreetMap.",
          installed: false,
          connected: false,
          authKind: "none",
          version: "1.0.0",
          author: "BotSeat",
          category: "maps",
          toolCount: 2,
        },
      ],
      tools: [
        { name: "feishu.message.send", source: "Pipedream", access: "write", catalogMode: "pin", approval: "ask" },
        { name: "sheets.query", source: "Composio", access: "read", catalogMode: "auto", approval: "allow" },
        { name: "openapi.erp.export", source: "OpenAPI", access: "write", catalogMode: "lazy", approval: "ask" },
        { name: "mcp.github.list_prs", source: "MCP", access: "read", catalogMode: "auto", approval: "allow" },
      ],
    };

    this.demoPluginManifests = {
      "feishu-bot": {
        key: "feishu-bot",
        version: "2.4.0",
        setupFields: [],
        connectors: [
          {
            id: "feishu-bot",
            transport: "stdio",
            auth: "none",
            setupFields: [
              { name: "FEISHU_APP_ID", label: "App ID", required: true, secret: false },
              { name: "FEISHU_APP_SECRET", label: "App Secret", required: true, secret: true },
            ],
            setupInstructions: "Create a Feishu custom app and enable long-connection events.",
            hasDeviceLink: false,
            hasNotifications: true,
            hasMessaging: true,
          },
        ],
      },
      github: {
        key: "github",
        version: "1.9.2",
        setupFields: [],
        connectors: [
          {
            id: "github",
            transport: "http",
            auth: "token",
            endpoint: "https://api.githubcopilot.com/mcp/",
            setupFields: [
              { name: "GITHUB_TOKEN", label: "Fine-Grained PAT", required: true, secret: true },
            ],
            setupInstructions: "Scope PAT only to required repositories.",
            hasDeviceLink: false,
            hasNotifications: false,
            hasMessaging: false,
          },
        ],
      },
      "plg-erp-openapi": {
        key: "plg-erp-openapi",
        version: "3.1.0",
        setupFields: [],
        connectors: [
          {
            id: "plg-erp-openapi",
            transport: "http",
            auth: "token",
            endpoint: "https://erp.internal.example/api",
            setupFields: [
              { name: "ERP_BASE_URL", label: "ERP URL", required: true, secret: false, format: "url" },
              { name: "ERP_API_KEY", label: "API Key", required: true, secret: true },
            ],
            hasDeviceLink: false,
            hasNotifications: false,
            hasMessaging: false,
          },
        ],
      },
      wechat: {
        key: "wechat",
        version: "1.3.0",
        setupFields: [],
        connectors: [
          {
            id: "wechat",
            transport: "stdio",
            auth: "none",
            setupFields: [],
            hasDeviceLink: true,
            hasNotifications: false,
            hasMessaging: true,
          },
        ],
      },
      "bark-notify": {
        key: "bark-notify",
        version: "1.0.0",
        setupFields: [],
        connectors: [
          {
            id: "bark-notify",
            transport: "stdio",
            auth: "none",
            setupFields: [
              {
                name: "BARK_SERVER_URL",
                label: "Bark Server URL",
                required: false,
                secret: false,
                default: "https://api.day.app/push",
                format: "url",
              },
              { name: "BARK_DEVICE_KEY", label: "Bark Device Key", required: true, secret: true },
            ],
            hasDeviceLink: false,
            hasNotifications: true,
            notificationsSupportsPriority: true,
            hasMessaging: false,
          },
        ],
      },
      notion: {
        key: "notion",
        version: "1.0.0",
        setupFields: [],
        connectors: [
          {
            id: "notion",
            transport: "http",
            auth: "oauth",
            oauth: {
              registration: "dynamic",
              clientType: "public",
              tokenEndpointAuthMethod: "none",
              supportsLoopbackRedirect: true,
            },
            endpoint: "https://mcp.notion.com/mcp",
            setupFields: [],
            hasDeviceLink: false,
            hasNotifications: false,
            hasMessaging: false,
          },
        ],
      },
      email: {
        key: "email",
        version: "1.0.0",
        setupFields: [],
        connectors: [
          {
            id: "email",
            transport: "stdio",
            auth: "none",
            setupFields: [
              { name: "EMAIL_ADDRESS", label: "Email Address", required: true, secret: false, format: "email" },
              { name: "EMAIL_PASSWORD", label: "App Password", required: true, secret: true },
              { name: "IMAP_SERVER", label: "IMAP Server", required: true, secret: false },
              { name: "SMTP_SERVER", label: "SMTP Server", required: true, secret: false },
            ],
            hasDeviceLink: false,
            hasNotifications: false,
            hasMessaging: false,
          },
        ],
      },
      "dsh-web": {
        key: "dsh-web",
        version: "1.0.0",
        setupFields: [],
        connectors: [
          {
            id: "dsh-web",
            transport: "http",
            auth: "token",
            setupFields: [
              { name: "MCP_URL", label: "MCP URL", required: true, secret: false, format: "url" },
              { name: "API_TOKEN", label: "API Token", required: true, secret: true },
              { name: "WEBHOOK_SECRET", label: "Webhook Secret", required: false, secret: true },
            ],
            setupInstructions: "Use one-click LAN pairing or supply MCP_URL and API_TOKEN.",
            hasDeviceLink: false,
            hasNotifications: false,
            hasMessaging: false,
          },
        ],
      },
      openstreetmap: {
        key: "openstreetmap",
        version: "1.0.0",
        setupFields: [],
        connectors: [
          {
            id: "openstreetmap",
            transport: "stdio",
            auth: "none",
            setupFields: [],
            hasDeviceLink: false,
            hasNotifications: false,
            hasMessaging: false,
          },
        ],
      },
    };

    this.demoPluginConnections = [
      {
        id: "conn-feishu-1",
        pluginKey: "feishu-bot",
        accountLabel: "飞书协作与消息",
        status: "ready",
        lastError: null,
        values: { FEISHU_APP_ID: "cli_demo_feishu_01" },
        secretsConfigured: { FEISHU_APP_SECRET: true },
        deviceLink: null,
      },
      {
        id: "conn-github-1",
        pluginKey: "github",
        accountLabel: "GitHub Issues & PR",
        status: "ready",
        lastError: null,
        values: {},
        secretsConfigured: { GITHUB_TOKEN: true },
        deviceLink: null,
      },
      {
        id: "conn-erp-1",
        pluginKey: "plg-erp-openapi",
        accountLabel: "星河 ERP",
        status: "ready",
        lastError: null,
        values: { ERP_BASE_URL: "https://erp.internal.example/api" },
        secretsConfigured: { ERP_API_KEY: true },
        deviceLink: null,
      },
    ];
    this.demoPluginSecrets.set("conn-feishu-1", { FEISHU_APP_SECRET: "demo-feishu-secret" });
    this.demoPluginSecrets.set("conn-github-1", { GITHUB_TOKEN: "ghp_demo_token" });
    this.demoPluginSecrets.set("conn-erp-1", { ERP_API_KEY: "erp_demo_key" });

    this.settingsWorkspace = {
      // Enterprise spaces MUST NEVER expose or allow editing model providers
      modelProviders: isEnterprise
        ? []
        : [
            {
              id: "mp-openai",
              name: "OpenAI (Preset)",
              presetKey: "openai",
              baseUrl: "https://api.openai.com/v1",
              defaultModel: "gpt-5.2",
              thinkingLevel: "medium",
              enabled: true,
              lastTestedStatus: "ok",
            },
            {
              id: "mp-anthropic",
              name: "Anthropic Claude (Preset)",
              presetKey: "anthropic",
              baseUrl: "https://api.anthropic.com/v1",
              defaultModel: "claude-opus-4-6",
              thinkingLevel: "high",
              enabled: true,
              lastTestedStatus: "ok",
            },
            {
              id: "mp-deepseek",
              name: "DeepSeek (Preset)",
              presetKey: "deepseek",
              baseUrl: "https://api.deepseek.com/v1",
              defaultModel: "deepseek-reasoner",
              thinkingLevel: "medium",
              enabled: false,
              lastTestedStatus: null,
            },
          ],
      tokenUsage: isEnterprise
        ? {
            status: "syncing",
            periodLabel: "2026-12（本月只读）",
            inputTokens: null,
            outputTokens: null,
            totalRequests: null,
            quotaLabel: "星河科技 · 标准席位",
          }
        : {
            status: "ready",
            periodLabel: "2026-12（个人空间）",
            inputTokens: 1_284_920,
            outputTokens: 342_180,
            totalRequests: 486,
            quotaLabel: "自托管无限制",
          },
      voiceNotes: {
        enabled: true,
        autoTranscribe: true,
        language: "zh-CN",
        modelName: isEnterprise ? null : "whisper-large-v3-turbo",
      },
      serverRuntime: {
        sandboxMode: isEnterprise ? "docker" : "none",
        cloudDesktopResolution: "1440x900",
        remoteAccessMode: isEnterprise ? "proxy" : "local",
        instanceVersion: "v0.12.0-rust",
        desktopVersion: "v0.1.0",
        updateTrack: "stable",
      },
      webProviders: [
        {
          id: "wp-tavily",
          name: "Tavily Search",
          category: "search",
          endpoint: "https://api.tavily.com",
          enabled: true,
          enterpriseLocked: isEnterprise,
        },
        {
          id: "wp-jina",
          name: "Jina Reader Fetch",
          category: "fetch",
          endpoint: "https://r.jina.ai",
          enabled: true,
          enterpriseLocked: isEnterprise,
        },
        {
          id: "wp-playwright",
          name: "Cloud Browser Fetch",
          category: "browser",
          endpoint: "internal://computer-browser",
          enabled: true,
          enterpriseLocked: isEnterprise,
        },
      ],
      notifications: {
        enabled: true,
        throttleSeconds: 5,
        soundEnabled: true,
        onlyWhenUnfocused: true,
      },
      localComputer: {
        deviceName: "Jackson-MacBook-Pro",
        screenControlAuthorized: false,
      },
    };
  }

  async getAuthConfig(): Promise<AuthConfigResponse> {
    if (this.spaceKind === "enterprise") {
      return {
        mode: "required",
        serverKind: "enterprise",
        space: {
          spaceKind: "enterprise",
          enterpriseId: "ent-xinghe-01",
          enterpriseName: "星河科技",
        },
        compatibility: {
          mandatoryClientCapabilities: ["enterprise.model_settings_hidden", "enterprise.fail_closed"],
          mandatoryInstanceCapabilities: ["botseat.rust.worker.v1"],
          policyState: "active",
        },
      };
    }
    return {
      mode: "disabled",
      serverKind: "personal",
      space: { spaceKind: "personal" },
    };
  }

  async login(username: string): Promise<LoginResponse> {
    const clean = username.trim() || "jackson";
    return {
      ok: true,
      token: `demo-token-${this.spaceKind}`,
      user: {
        id: this.spaceKind === "enterprise" ? "user-ent-01" : "user-personal-01",
        username: clean,
        displayName: this.spaceKind === "enterprise" ? "周明远" : clean,
      },
    };
  }

  async signOut(): Promise<void> {}

  async getClientBootstrap(): Promise<ClientBootstrapSnapshot> {
    const isEnterprise = this.spaceKind === "enterprise";
    const now = new Date().toISOString();

    return {
      cursor: String(this.cursorSeq),
      workspace: {
        userId: isEnterprise ? "user-ent-01" : "user-personal-01",
        username: isEnterprise ? "zhoumingyuan" : "jackson",
        locationEnabled: false,
      },
      bots: [
        {
          id: "bot-atlas",
          name: "项目管家 Atlas",
          title: "ERP 升级与交付统筹",
          description: "负责周报汇总、预算追踪与飞书外发审批",
          isPrimary: true,
          status: "running",
          spaceType: this.spaceKind,
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          color: "indigo",
          notifyLevel: "all",
          updatedAt: now,
        },
        {
          id: "bot-ledger",
          name: "财务分析师 Ledger",
          title: "回款预测与成本核对",
          description: "自动追踪月度回款、报销与预算异常",
          status: "idle",
          spaceType: this.spaceKind,
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          color: "amber",
          notifyLevel: "all",
          updatedAt: now,
        },
        {
          id: "bot-nova",
          name: "增长运营 Nova",
          title: "投放素材与复盘",
          description: "跨渠道数据分析与素材迭代",
          status: "running",
          spaceType: this.spaceKind,
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          color: "orchid",
          notifyLevel: "mentions",
          updatedAt: now,
        },
        {
          id: "bot-lex",
          name: "合同审阅 Lex",
          title: "法务条款风险扫描",
          description: "供应商框架协议与 SLA 核查",
          status: "idle",
          spaceType: this.spaceKind,
          enterpriseLifecycle: "active",
          ownershipEpoch: 1,
          color: "slate",
          notifyLevel: "all",
          updatedAt: now,
        },
      ].filter((b) => !this.deletedBotIds.has(b.id)),
      channels: [
        {
          id: "chan-atlas",
          kind: "direct",
          name: "项目管家 Atlas",
          description: "星河 ERP 升级项目 · W51",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: now,
        },
        {
          id: "chan-warroom",
          kind: "group",
          name: "星河项目作战室",
          description: "多 Bot 接力协作群",
          groupMode: "relay",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: now,
        },
        {
          id: "chan-ledger",
          kind: "direct",
          name: "财务分析师 Ledger",
          description: "Q4 回款预测",
          groupMode: "direct",
          notificationsMuted: false,
          hiddenFromSidebar: false,
          updatedAt: now,
        },
      ].filter((c) => {
        if (c.kind === "group") return !this.deletedGroupIds.has(c.id);
        const botKey = `bot-${c.id.replace(/^chan-/, "")}`;
        return !this.deletedBotIds.has(botKey);
      }),
      latestMessages: Object.values(this.channels)
        .filter((ch) => ch.messages.length > 0)
        .map((ch) => {
          const last = ch.messages[ch.messages.length - 1];
          return {
            id: last?.id ?? "m0",
            sequence: String(this.cursorSeq),
            channelId: ch.channelId,
            senderKind: last?.senderKind ?? "bot",
            senderBotId: last?.senderBotId ?? null,
            status: "completed",
            content: last?.content ?? "",
            createdAt: last?.createdAt ?? now,
          };
        }),
      activeRuns: [
        {
          id: "run-w51",
          botId: "bot-atlas",
          channelId: "chan-atlas",
          origin: "chat",
          status: "running",
          backgroundWorkPending: true,
          startedAt: now,
          createdAt: now,
        },
      ].filter(
        (r) => !this.deletedBotIds.has(r.botId) && !this.clearedRunChannels.has(r.channelId),
      ),
      channelRounds: [],
      subagents: [],
      runtime: {
        status: "healthy",
        version: "0.1.0-rust",
        sandboxProvider: isEnterprise ? "docker" : "none",
      },
      capabilities: {
        instance: ["botseat.rust.worker.v1", "sse.backpressure", "byo.sandbox"],
        modelSettingsHidden: isEnterprise,
      },
      spaceContext: {
        spaceType: this.spaceKind,
        serverKind: this.spaceKind,
        enterpriseId: isEnterprise ? "ent-xinghe-01" : null,
        enterpriseName: isEnterprise ? "星河科技" : null,
        policyState: "active",
      },
    };
  }

  async getActivityPanel(): Promise<ActivityPanelOverview> {
    const pendingDecisions = this.decisions.filter((d) => d.status === "pending").length;
    return {
      runningCount: 2,
      needsMeCount: pendingDecisions,
      items: [
        {
          id: "act-1",
          title: "等待批准飞书项目群周报发送",
          botName: "项目管家 Atlas",
          status: "needs_approval",
          updatedAt: new Date().toISOString(),
        },
        {
          id: "act-2",
          title: "多 Bot 作战室接力核对预算",
          botName: "财务分析师 Ledger",
          status: "running",
          updatedAt: new Date().toISOString(),
        },
      ],
    };
  }

  async search(query: string): Promise<SearchResponse> {
    const q = query.trim().toLowerCase();
    const corpus = [
      {
        id: "hit-1",
        kind: "message",
        title: "项目管家 Atlas · 星河 ERP W51 周报",
        snippet: "整体进度 78%，预算消耗 ¥369,400 / ¥390,000，UAT 验收超支 16.4%。",
        channelId: "chan-atlas",
        botId: "bot-atlas",
        createdAt: new Date().toISOString(),
      },
      {
        id: "hit-2",
        kind: "file",
        title: "Q4-交付验收报告.pdf",
        snippet: "L4 交付依据 · 12 页 · 包含全部接口联调与 UAT 签收单。",
        channelId: "chan-atlas",
        botId: "bot-atlas",
        createdAt: new Date().toISOString(),
      },
      {
        id: "hit-3",
        kind: "group",
        title: "星河项目作战室（多 Bot 接力群）",
        snippet: "统筹目标进度 72% · Atlas / Ledger / Lex 协同中。",
        channelId: "chan-warroom",
        botId: null,
        createdAt: new Date().toISOString(),
      },
    ];

    return {
      query,
      hits: q
        ? corpus.filter(
            (item) =>
              item.title.toLowerCase().includes(q) || item.snippet.toLowerCase().includes(q),
          )
        : corpus,
    };
  }

  async pollEvents(): Promise<WireProductEvent[]> {
    return [];
  }

  async getBotActivityTasks(botId: string): Promise<ActivityLogTask[]> {
    const now = Date.now();
    const iso = (offsetSec: number) => new Date(now - offsetSec * 1000).toISOString();
    const live = Object.values(this.demoRuns)
      .flat()
      .filter((run) => run.botId === botId)
      .map<ActivityLogTask>((run) => ({
        id: run.runId,
        botId,
        status: run.status,
        title: "",
        detail: "",
        origin: "user",
        channelId: run.channelId ?? null,
        startedAt: run.startedAt ?? run.createdAt,
        updatedAt: new Date().toISOString(),
      }));
    return [
      ...live,
      {
        id: `demo-task-${botId}-1`,
        botId,
        status: "completed",
        channelId: botId === "bot-atlas" ? "chan-warroom" : null,
        title: "整理本周项目周报并同步到项目群",
        detail: "",
        origin: "user",
        startedAt: iso(1500),
        updatedAt: iso(1440),
      },
      {
        id: `demo-task-${botId}-2`,
        botId,
        status: "failed",
        title: "每日 9:00 汇总预算消耗",
        detail: "预算表格链接已失效（403）。",
        origin: "routine",
        startedAt: iso(26 * 3600),
        updatedAt: iso(26 * 3600 - 40),
      },
    ];
  }

  async getActivityTaskDetail(taskId: string): Promise<ActivityLogTaskDetail> {
    const tasks = await Promise.all(
      [...new Set(Object.values(this.demoRuns).flat().map((r) => r.botId)), "bot-atlas"].map((id) =>
        this.getBotActivityTasks(id),
      ),
    );
    const task = tasks.flat().find((t) => t.id === taskId) ?? null;
    const start = Date.parse(task?.startedAt ?? new Date().toISOString());
    const at = (sec: number) => new Date(start + sec * 1000).toISOString();
    const op = (
      seq: number,
      fields: Partial<ActivityLogOp> & Pick<ActivityLogOp, "kind" | "status">,
      from: number,
      to?: number,
    ): ActivityLogOp => ({
      id: `${taskId}-op-${seq}`,
      sequence: seq,
      title: fields.toolName ?? fields.kind,
      detail: "",
      createdAt: at(from),
      endedAt: to === undefined ? undefined : at(to),
      ...fields,
    });
    if (task && (task.status === "running" || task.status === "queued")) {
      const liveRun = Object.values(this.demoRuns)
        .flat()
        .find((r) => r.runId === taskId);
      const ops: ActivityLogOp[] = [
        op(1, { kind: "reasoning", status: "completed", repeatCount: 2 }, 0, 3),
        op(
          2,
          {
            kind: "tool",
            status: "completed",
            toolName: "WebSearch",
            input: JSON.stringify({ query: "星河 ERP UAT 验收 进度" }, null, 2),
            output: "1. 星河 ERP 项目 W51 进度通报 …\n2. UAT 验收清单 v3 …",
          },
          3,
          6,
        ),
      ];
      if (liveRun?.activity?.toolName) {
        ops.push(
          op(3, {
            kind: liveRun.activity.kind,
            status: "running",
            toolName: liveRun.activity.toolName,
            input: JSON.stringify({ url: "https://example.com/erp/w51" }, null, 2),
          }, 6),
        );
      }
      return { task, ops, truncated: false };
    }
    if (task?.status === "failed") {
      return {
        task,
        ops: [
          op(1, { kind: "reasoning", status: "completed" }, 0, 2),
          op(
            2,
            {
              kind: "tool",
              status: "failed",
              toolName: "WebFetch",
              input: JSON.stringify({ url: "https://sheets.example.com/budget" }, null, 2),
              detail: "HTTP 403 Forbidden：预算表格链接已失效。",
            },
            2,
            5,
          ),
        ],
        truncated: false,
      };
    }
    return {
      task,
      ops: [
        op(1, { kind: "reasoning", status: "completed", repeatCount: 3 }, 0, 6),
        op(
          2,
          {
            kind: "tool",
            status: "completed",
            toolName: "RecallMemory",
            input: JSON.stringify({ query: "周报格式偏好" }, null, 2),
            output: "主人偏好：先给结论，再列风险，最后附预算表。",
          },
          6,
          8,
        ),
        op(
          3,
          {
            kind: "command",
            status: "completed",
            command: "python3 build_weekly_report.py --week 51",
            output: "已生成 W51-周报.md（3 页）",
          },
          8,
          41,
        ),
        op(
          4,
          {
            kind: "tool",
            status: "completed",
            toolName: "SendToUser",
            input: JSON.stringify({ content: "W51 周报已生成，整体进度 78%…" }, null, 2),
          },
          41,
          43,
        ),
      ],
      truncated: false,
    };
  }

  async getChannelActivity(channelId: string): Promise<ChannelActivityRun[]> {
    return structuredClone(this.demoRuns[channelId] ?? []);
  }

  getBaseUrl(): string {
    return typeof window !== "undefined" ? window.location.origin : "";
  }

  async saveHtmlToLibrary(
    fileName: string,
    html: string,
  ): Promise<{ sha256: string; fileName: string }> {
    const bytes = new TextEncoder().encode(html);
    const meta = await this.uploadAsset(fileName, "text/html", bytes);
    return { sha256: meta.sha256, fileName };
  }

  async cancelRun(runId: string): Promise<ChatStopResult> {
    const channel = Object.keys(this.demoRuns).find((id) =>
      this.demoRuns[id].some((run) => run.runId === runId),
    );
    if (!channel) return { stale: true };
    this.demoRuns[channel] = this.demoRuns[channel].filter((run) => run.runId !== runId);
    (this.channels[channel].stoppedAt ??= []).push(new Date().toISOString());
    return { status: "cancelled", stoppedRunIds: [runId] };
  }

  async stopChannelRound(channelId: string, expectedRunIds: string[]): Promise<ChatStopResult> {
    const current = this.demoRuns[channelId]?.find((run) => expectedRunIds.includes(run.runId));
    return current ? this.cancelRun(current.runId) : { stale: true };
  }

  /** Walk a simulated run through structured activity phases, then post the bot reply. */
  private simulateBotTurn(channelId: string, prompt: string) {
    const snap = this.channels[channelId];
    const lastBot = [...(snap?.messages ?? [])]
      .reverse()
      .find((m) => m.senderKind === "bot" && m.senderBotId && !m.metadata);
    const botId = lastBot?.senderBotId ?? "bot-atlas";
    const botName = lastBot?.senderName ?? "项目管家 Atlas";
    const runId = `run-demo-${this.cursorSeq}`;
    const createdAt = new Date().toISOString();
    const setRun = (activity: ChannelActivityRun["activity"], committed: boolean) => {
      if (activity && this.demoRuns[channelId]?.[0]?.runId !== runId) return;
      this.demoRuns[channelId] = [
        { runId, botId, status: "running", channelId, createdAt, startedAt: createdAt, committed, activity },
      ];
    };
    setRun(null, false);
    window.setTimeout(() => setRun({ kind: "tool", status: "running", toolName: "WebSearch" }, true), 1400);
    window.setTimeout(() => setRun({ kind: "tool", status: "running", toolName: "SendToUser" }, true), 3200);
    window.setTimeout(() => {
      if (this.demoRuns[channelId]?.[0]?.runId !== runId) return;
      this.demoRuns[channelId] = [];
      this.cursorSeq += 1;
      const replyContent =
        /图表|内存|对比|周报|预算|表格|chart|table/i.test(prompt)
          ? [
              "以下是当前对比与周报摘要：",
              "```chart",
              '{"type":"hbar","title":"各设备内存容量对比","unit":"GB","data":[{"label":"Mac Studio","value":192,"highlight":true},{"label":"MacBook Pro","value":128},{"label":"Mac mini","value":64}]}',
              "```",
              "```datatable",
              '{"title":"周报摘要","columns":[{"key":"workflow","label":"工作流"},{"key":"progress","label":"进度","type":"progress"},{"key":"budget","label":"已用 / 预算","type":"ratio","currency":"CNY"},{"key":"status","label":"状态","type":"badge"}],"rows":[{"workflow":"对话富文本渲染","progress":92,"budget":[18400,20000],"status":{"text":"正常","tone":"success"}},{"workflow":"算力采购","progress":{"value":38,"tone":"warning"},"budget":[24500,20000],"status":{"text":"超预算","tone":"danger"}}]}',
              "```",
            ].join("\n")
          : `收到：「${prompt.slice(0, 40)}」，我已查阅相关资料，稍后给你完整结论。`;
      this.channels[channelId]?.messages.push({
        id: `msg-${this.cursorSeq}`,
        channelId,
        senderKind: "bot",
        senderBotId: botId,
        senderName: botName,
        sourceRunId: runId,
        content: replyContent,
        createdAt: new Date().toISOString(),
      });
    }, 4600);
  }

  async getGroupActivityTasks(channelId: string): Promise<ActivityLogTask[]> {
    const members = await this.getGroupMemberBotIds(channelId);
    const tasks = await Promise.all(members.map((id) => this.getBotActivityTasks(id)));
    return tasks.flat().filter((task) => task.channelId === channelId)
      .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
  }

  async listGroupRoutines(channelId: string): Promise<BotRoutine[]> {
    if (channelId !== "chan-warroom") return [];
    return [{
      id: "warroom-daily", name: "同步项目进度", scheduleKind: "cron",
      cronExpressions: ["0 9 * * 1-5"], intervalSeconds: null, enabled: true, nextRunAt: null,
    }];
  }

  async listGroupLibrary(channelId: string): Promise<LibraryItem[]> {
    return structuredClone(this.library.filter((item) =>
      this.libraryEntryMeta.get(item.id)?.channelId === channelId));
  }

  async getGroupMemberBotIds(channelId: string): Promise<string[]> {
    if (channelId !== "chan-warroom") return [];
    return ["bot-atlas", "bot-ledger", "bot-nova"].filter((id) => !this.deletedBotIds.has(id));
  }

  async getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot> {
    const existing = this.channels[channelId];
    if (existing) {
      return structuredClone(existing);
    }
    return { channelId, messages: [] };
  }

  async sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
    options?: Parameters<WorkspaceApi["sendChannelMessage"]>[3],
  ): Promise<ChatMessage> {
    const snap = this.channels[channelId] ?? { channelId, messages: [] };
    this.channels[channelId] = snap;

    // Server-side idempotency by `clientId` (matches Spec 005 `channels.rs`)
    if (options?.clientId) {
      const existing = snap.messages.find((m) => m.nonce === options.clientId);
      if (existing) {
        return structuredClone(existing);
      }
    }

    this.cursorSeq += 1;
    const replyTarget = replyToId ? snap.messages.find((m) => m.id === replyToId) : undefined;
    const attachments = (options?.attachments ?? []).map((a) => ({
      id: a.sha256,
      sha256: a.sha256,
      name: a.fileName,
      mimeType: a.mimeType,
      byteSize: a.byteSize,
    }));

    const msg: ChatMessage = {
      id: `msg-${this.cursorSeq}`,
      channelId,
      senderKind: "user",
      senderName: this.spaceKind === "enterprise" ? "周明远" : "Jackson",
      content,
      createdAt: new Date().toISOString(),
      nonce: options?.clientId,
      ...(options?.delegationRecipientId && { metadata: { delegationRecipientId: options.delegationRecipientId } }),
      readReceipt: true,
      attachments: attachments.length > 0 ? attachments : undefined,
      replyTo: replyTarget
        ? {
            id: replyTarget.id,
            senderName: replyTarget.senderName,
            excerpt: replyTarget.content.slice(0, 60),
          }
        : null,
    };
    snap.messages.push(msg);
    if (typeof window !== "undefined" && !import.meta.env.VITEST) {
      this.simulateBotTurn(channelId, content);
    }
    return structuredClone(msg);
  }

  async uploadAsset(
    fileName: string,
    mimeType: string,
    bytes: Uint8Array,
  ): Promise<UploadedAssetMeta> {
    // Deterministic hex digest for demo asset deduplication
    let hashVal = 2166136261;
    for (let i = 0; i < bytes.byteLength; i += 1) {
      hashVal ^= bytes[i];
      hashVal = Math.imul(hashVal, 16777619);
    }
    const sha256 = `${(hashVal >>> 0).toString(16).padStart(8, "0")}${bytes.byteLength.toString(16).padStart(8, "0")}`.padEnd(
      64,
      "0",
    );
    const meta: UploadedAssetMeta = {
      sha256,
      fileName,
      mimeType: mimeType || "application/octet-stream",
      byteSize: bytes.byteLength,
      refCount: 1,
    };
    this.uploadedAssets.set(sha256, { meta, bytes: new Uint8Array(bytes) });
    return structuredClone(meta);
  }

  async downloadAsset(sha256OrUrl: string): Promise<Uint8Array> {
    const stored = this.uploadedAssets.get(sha256OrUrl);
    if (stored) {
      return new Uint8Array(stored.bytes);
    }
    // Demo library fixtures live strictly inside DemoWorkspaceApi (never in production views)
    const encoder = new TextEncoder();
    if (sha256OrUrl === "lib-2") {
      return encoder.encode(
        "Workstream,Progress,Spent,Budget,Status\nData Migration,92%,186400,200000,OK\nAPI Integration,78%,124800,140000,OK\nUAT Acceptance,45%,58200,50000,Over +16.4%",
      );
    }
    return encoder.encode(`Demo document payload (${sha256OrUrl})`);
  }

  async transcribeAudio(_audioBytes: Uint8Array, _mimeType: string): Promise<{ text: string }> {
    return {
      text: "请结合当前屏幕内容核对预算偏差并给出下一步建议。",
    };
  }

  async stopChannelBranch(channelId: string): Promise<void> {
    const snap = this.channels[channelId];
    if (snap?.relay) {
      snap.relay.active = false;
    }
  }

  async answerQuestion(
    channelId: string,
    messageId: string,
    value: string | string[],
  ): Promise<ChannelDetailSnapshot> {
    const snap = this.channels[channelId];
    if (!snap) return { channelId, messages: [] };
    const msg = snap.messages.find((m) => m.id === messageId);
    if (msg?.card?.kind === "question") {
      msg.card.status = "answered";
      msg.card.answer = value;
    } else if (msg?.card?.kind === "computer_handoff") {
      msg.card.status = "resumed";
    }
    return structuredClone(snap);
  }

  async dismissQuestion(channelId: string, messageId: string): Promise<ChannelDetailSnapshot> {
    const snap = this.channels[channelId];
    if (!snap) return { channelId, messages: [] };
    const msg = snap.messages.find((m) => m.id === messageId);
    if (msg?.card?.kind === "question") {
      msg.card.status = "dismissed";
    }
    return structuredClone(snap);
  }

  async submitUserForm(
    channelId: string,
    messageId: string,
    _values: Record<string, unknown>,
    driverReceipt?: unknown,
  ): Promise<ChannelDetailSnapshot> {
    const snap = this.channels[channelId];
    if (!snap) return { channelId, messages: [] };
    const msg = snap.messages.find((m) => m.id === messageId);
    if (msg?.card?.kind === "user_form") {
      msg.card.status = driverReceipt ? "submitted" : "pending_host_fill";
    }
    return structuredClone(snap);
  }

  async actOnExternalDraft(
    channelId: string,
    messageId: string,
    action: "save" | "send" | "cancel" | "refresh" | "approval",
    draft?: ExternalDraftContent,
  ): Promise<{ detail: ChannelDetailSnapshot; cardState?: ExternalDraftCardState }> {
    const snap = this.channels[channelId];
    if (!snap) return { detail: { channelId, messages: [] } };
    const msg = snap.messages.find((m) => m.id === messageId);
    let nextState: ExternalDraftCardState | undefined;
    if (msg?.card?.kind === "external_draft") {
      if (action === "save" && draft) {
        msg.card.draft = draft;
        msg.card.preview = draft.body;
        msg.card.recipients = draft.to.join(", ");
        nextState = "pending";
      } else if (action === "cancel") {
        msg.card.cardState = "dismissed";
        msg.card.status = "dismissed";
        nextState = "dismissed";
      } else if (action === "send" || action === "approval") {
        msg.card.cardState = "sent";
        msg.card.status = "sent";
        nextState = "sent";
      } else if (action === "refresh") {
        nextState = msg.card.cardState ?? "pending";
      }
    }
    return { detail: structuredClone(snap), cardState: nextState };
  }

  async submitChannelSecret(
    channelId: string,
    messageId: string,
    payload: { name: string; value: string; botId?: string | null; protected?: boolean },
  ): Promise<ChannelDetailSnapshot> {
    if (!payload.name.trim() || !payload.value) {
      throw new Error("Secret name and value are required");
    }
    const snap = this.channels[channelId];
    if (!snap) {
      return { channelId, messages: [] };
    }
    const msg = snap.messages.find((m) => m.id === messageId);
    if (msg?.card && msg.card.kind === "secret_input") {
      // Security invariant: accept value over direct /secret channel, discard plaintext immediately
      msg.card.status = "submitted";
      msg.card.stored = true;
    }
    return structuredClone(snap);
  }

  private readonly demoTemplateImports = new Map<string, BotTemplateMutationResult>();

  private findTemplateMessage(messageId: string): ChatMessage | null {
    for (const snap of Object.values(this.channels)) {
      const found = snap.messages.find((m) => m.id === messageId);
      if (found) return found;
    }
    return null;
  }

  async getSharedTemplateRecipe(messageId: string): Promise<BotTemplateRecipe> {
    const msg = this.findTemplateMessage(messageId);
    if (!msg?.card || msg.card.kind !== "bot_template") {
      throw new BotSeatApiError({
        code: "bot_template_not_found",
        message: "Shared bot template not found",
        status: 404,
      });
    }
    return structuredClone(msg.card.recipe);
  }

  async mutateSharedTemplate(
    messageId: string,
    action: BotTemplateMutationAction,
    clientId?: string,
  ): Promise<BotTemplateMutationResult> {
    const msg = this.findTemplateMessage(messageId);
    if (!msg?.card || msg.card.kind !== "bot_template") {
      throw new BotSeatApiError({
        code: "bot_template_not_found",
        message: "Shared bot template not found",
        status: 404,
      });
    }
    const card = msg.card;
    if (action === "publish") {
      if (card.cardState === "draft") {
        if (msg.senderBotId) {
          for (const snap of Object.values(this.channels)) {
            for (const other of snap.messages) {
              if (
                other.id !== msg.id &&
                other.senderBotId === msg.senderBotId &&
                other.card?.kind === "bot_template" &&
                other.card.cardState === "published"
              ) {
                other.card.cardState = "unpublished";
                other.card.shareUrl = null;
                other.metadata = {
                  ...(other.metadata ?? {}),
                  cardState: "unpublished",
                  shareUrl: null,
                };
              }
            }
          }
        }
        card.cardState = "published";
        msg.metadata = { ...(msg.metadata ?? {}), cardState: "published" };
      }
      return {
        accepted: true,
        message: { id: msg.id, metadata: structuredClone(msg.metadata ?? { cardState: card.cardState }) },
        runId: null,
      };
    }
    if (action === "unpublish") {
      if (card.cardState === "published") {
        card.cardState = "unpublished";
        card.shareUrl = null;
        msg.metadata = { ...(msg.metadata ?? {}), cardState: "unpublished", shareUrl: null };
      }
      return {
        accepted: true,
        message: { id: msg.id, metadata: structuredClone(msg.metadata ?? { cardState: card.cardState }) },
        runId: null,
      };
    }
    if (card.cardState !== "published") {
      throw new BotSeatApiError({
        code: "template_unavailable",
        message:
          card.cardState === "draft"
            ? "Publish this template before importing"
            : "This template has been unpublished and cannot be imported",
        status: 409,
      });
    }
    const idemKey = clientId ? `${messageId}:${clientId}` : null;
    if (idemKey) {
      const cached = this.demoTemplateImports.get(idemKey);
      if (cached) return structuredClone(cached);
    }
    const created = await this.createBot({
      name: card.recipe.profile.name,
      description: card.recipe.profile.description,
      instructions: card.recipe.profile.description,
      color: card.recipe.profile.avatarColor,
      icon: card.recipe.profile.avatarShape,
    });
    const result: BotTemplateMutationResult = {
      accepted: true,
      botId: created.bot.id,
      bot: structuredClone(created.bot),
      dmChannelId: created.dmChannelId,
      installedRecipe: structuredClone(card.recipe),
      message: { id: msg.id, metadata: structuredClone(msg.metadata ?? { cardState: card.cardState }) },
      runId: null,
    };
    if (idemKey) {
      this.demoTemplateImports.set(idemKey, structuredClone(result));
    }
    return result;
  }

  async listOutcomes(): Promise<OutcomeRecord[]> {
    return structuredClone(this.outcomes);
  }

  async createOutcomeIntake(intent: string, ownerBotName: string): Promise<OutcomeRecord> {
    const created: OutcomeRecord = {
      id: `out-${Date.now()}`,
      title: intent.trim(),
      ownerBotName: ownerBotName || "项目管家 Atlas",
      status: "contract_review",
      dueDate: "2027-01-08",
      autoAcceptEnabled: false,
      contractVersion: 1,
      contractSummary: `围绕「${intent.trim()}」拆解关键里程碑、交付依据等级（L3+）与验收清单。`,
      planningNotes: ["v1：由桌面端意图接单创建"],
      workItems: [
        { id: `wi-${Date.now()}`, title: "生成详细执行计划与风险核查表", kind: "bot", assignee: ownerBotName || "Atlas", status: "in_progress" },
      ],
      evidences: [],
    };
    this.outcomes = [created, ...this.outcomes];
    return structuredClone(created);
  }

  async approveOutcomeContract(outcomeId: string): Promise<OutcomeRecord> {
    const target = this.outcomes.find((o) => o.id === outcomeId)!;
    target.status = "executing";
    return structuredClone(target);
  }

  async updateOutcomeDueDate(outcomeId: string, dueDate: string): Promise<OutcomeRecord> {
    const target = this.outcomes.find((o) => o.id === outcomeId)!;
    target.dueDate = dueDate;
    return structuredClone(target);
  }

  async toggleOutcomeAutoAccept(outcomeId: string, enabled: boolean): Promise<OutcomeRecord> {
    const target = this.outcomes.find((o) => o.id === outcomeId)!;
    target.autoAcceptEnabled = enabled;
    return structuredClone(target);
  }

  async updateHumanAction(
    outcomeId: string,
    workItemId: string,
    action: "start" | "pause" | "complete",
    receipt?: string,
  ): Promise<OutcomeRecord> {
    const target = this.outcomes.find((o) => o.id === outcomeId)!;
    const wi = target.workItems.find((w) => w.id === workItemId);
    if (wi) {
      wi.status = action === "start" ? "in_progress" : action === "pause" ? "paused" : "done";
      if (receipt) wi.receipt = receipt;
    }
    return structuredClone(target);
  }

  async preApproveEvidence(outcomeId: string, evidenceId: string): Promise<OutcomeRecord> {
    const target = this.outcomes.find((o) => o.id === outcomeId)!;
    const ev = target.evidences.find((e) => e.id === evidenceId);
    if (ev) ev.preApproved = !ev.preApproved;
    return structuredClone(target);
  }

  async decideOutcomeAcceptance(
    outcomeId: string,
    decision: "accept" | "rework",
    reason?: string,
  ): Promise<OutcomeRecord> {
    const target = this.outcomes.find((o) => o.id === outcomeId)!;
    target.status = decision === "accept" ? "accepted" : "rework";
    if (reason) {
      target.planningNotes.push(`验收反馈：${reason}`);
    }
    return structuredClone(target);
  }

  async listDecisions(): Promise<OutcomeDecision[]> {
    return structuredClone(this.decisions);
  }

  async resolveDecision(
    decisionId: string,
    selectedOptions: string[],
    note?: string,
  ): Promise<OutcomeDecision> {
    const target = this.decisions.find((d) => d.id === decisionId)!;
    target.status = "resolved";
    target.selectedOptions = selectedOptions;
    target.note = note;
    return structuredClone(target);
  }

  async withdrawDecision(decisionId: string): Promise<OutcomeDecision> {
    const target = this.decisions.find((d) => d.id === decisionId)!;
    target.status = "withdrawn";
    return structuredClone(target);
  }

  async listRoutines(): Promise<{ routines: RoutineRecord[]; calendar: CalendarFeedConfig }> {
    return {
      routines: structuredClone(this.routines),
      calendar: structuredClone(this.calendar),
    };
  }

  async listBotRoutines(botId: string): Promise<BotRoutine[]> {
    return this.routines
      .filter((rt) => rt.botId === botId)
      .map((rt) => {
        const hours = /^every (\d+)h$/.exec(rt.scheduleExpr);
        return {
          id: rt.id,
          name: rt.name,
          scheduleKind: rt.triggerKind,
          cronExpressions: rt.triggerKind === "cron" ? [rt.scheduleExpr] : [],
          intervalSeconds: hours ? Number(hours[1]) * 3600 : null,
          enabled: rt.enabled,
          nextRunAt: null,
        };
      });
  }

  async toggleRoutine(routineId: string, enabled: boolean): Promise<RoutineRecord> {
    const rt = this.routines.find((r) => r.id === routineId)!;
    rt.enabled = enabled;
    return structuredClone(rt);
  }

  async testRunRoutine(routineId: string): Promise<RoutineRecord> {
    const rt = this.routines.find((r) => r.id === routineId)!;
    const nowLabel = "刚刚（试跑）";
    rt.lastRunAt = nowLabel;
    rt.lastStatus = "success";
    rt.history.unshift({
      id: `rh-${Date.now()}`,
      ranAt: nowLabel,
      status: "success",
      summary: "手动试跑完成，执行链路正常",
    });
    return structuredClone(rt);
  }

  private toDemoLibraryEntryView(item: LibraryItem): LibraryEntryView {
    const meta = this.libraryEntryMeta.get(item.id);
    const kind = meta?.kind ?? "file";
    const sourceKind = meta?.sourceKind ?? (item.archived ? "chat_attachment" : "direct_upload");
    const origin = meta?.origin ?? (item.botId ? "bot" : "user");
    const mimeType =
      meta?.mimeType ??
      item.mimeType ??
      (item.kind === "pdf"
        ? "application/pdf"
        : item.kind === "spreadsheet"
          ? "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
          : item.kind === "image"
            ? "image/png"
            : "application/vnd.openxmlformats-officedocument.wordprocessingml.document");
    const byteSize = meta?.byteSize ?? 64_000;
    const linkedOutcomes = meta?.linkedOutcomes ?? [];
    const systemTags: LibrarySystemTagKey[] = [];
    if (kind === "file") {
      if (item.kind === "spreadsheet") systemTags.push("sys:sheet");
      else if (item.kind === "image") systemTags.push("sys:image");
      else if (item.kind === "code") systemTags.push("sys:site_code");
      else if (/\.zip$/i.test(item.name)) systemTags.push("sys:archive");
      else systemTags.push("sys:doc");
    }
    if (sourceKind === "outcome_output") systemTags.push("sys:deliverable");
    if (linkedOutcomes.length > 0) systemTags.push("sys:linked");
    const botNameMap: Record<string, { name: string; color: string }> = {
      "bot-atlas": { name: "项目管家 Atlas", color: "indigo" },
      "bot-ledger": { name: "财务分析师 Ledger", color: "amber" },
      "bot-lex": { name: "合同审阅 Lex", color: "teal" },
    };
    const botInfo = item.botId ? botNameMap[item.botId] : undefined;
    const updatedAt = meta?.updatedAtIso ?? new Date().toISOString();
    const createdAt = meta?.createdAt ?? updatedAt;
    return {
      id: item.id,
      kind,
      sourceKind,
      origin,
      title: item.name,
      searchSnippet: item.sourceLabel,
      assetSha256: item.assetSha256 ?? item.id,
      assetRef: kind === "file" ? `asset:${item.assetSha256 ?? item.id}` : null,
      file: kind === "file" ? { fileName: item.name, mimeType, byteSize } : null,
      outputFileUrl: null,
      canMaterialize: false,
      outcomeId: meta?.outcomeId ?? null,
      outcomeRevision: kind === "note" ? (meta?.outcomeRevision ?? 1) : null,
      outcomeStatus: kind === "note" ? (item.trashed ? "archived" : "active") : null,
      canRestore: Boolean(item.trashed && !item.archived),
      canDeletePermanently: Boolean(item.trashed && !item.archived),
      channelId: meta?.channelId ?? null,
      channelMessageId: null,
      channelAvailable: Boolean(meta?.channelId),
      botId: item.botId ?? null,
      bot: item.botId
        ? {
            id: item.botId,
            name: botInfo?.name ?? item.botId,
            avatarColor: botInfo?.color ?? "indigo",
            hasAvatar: false,
            updatedAt,
          }
        : null,
      systemTags,
      tags: [...(meta?.tags ?? [])],
      linkedOutcomes: structuredClone(linkedOutcomes),
      noteChildSummary:
        kind === "note"
          ? {
              outcomeCount: linkedOutcomes.filter((l) => l.relation === "child").length,
              deliverableCount: 0,
            }
          : null,
      pinnedAt: item.pinned ? updatedAt : null,
      lastOpenedAt: meta?.lastOpenedAt ?? null,
      trashedAt: item.trashed ? updatedAt : null,
      trashPurgeAt: item.trashPurgeAt ?? null,
      archivedAt: item.archived && !item.trashed ? updatedAt : null,
      archivePurgeAt: item.archivePurgeAt ?? null,
      createdAt,
      updatedAt,
      noteContent: kind === "note" ? (meta?.noteContent ?? item.sourceLabel) : null,
      syncToMemory: kind === "note" ? Boolean(meta?.syncToMemory) : null,
    };
  }

  async listLibrary(botId?: string): Promise<LibraryItem[]> {
    const list = botId ? this.library.filter((it) => it.botId === botId) : this.library;
    return structuredClone(list);
  }

  async listLibraryEntries(params: LibraryListParams = {}): Promise<LibraryListResponse> {
    const scope = params.scope ?? "all";
    const sort = params.sort ?? "recent";
    const hidden =
      !params.botId && !params.outcomeId ? new Set(this.libraryHiddenBotIds) : new Set<string>();
    const allViews = this.library
      .map((item) => this.toDemoLibraryEntryView(item))
      .filter((entry) => !entry.botId || !hidden.has(entry.botId));

    const scopeCounts = {
      all: allViews.filter((e) => !e.trashedAt && !e.archivedAt).length,
      notes: allViews.filter((e) => !e.trashedAt && !e.archivedAt && e.kind === "note").length,
      userSent: allViews.filter(
        (e) => !e.trashedAt && !e.archivedAt && e.kind === "file" && e.origin === "user",
      ).length,
      botSent: allViews.filter(
        (e) => !e.trashedAt && !e.archivedAt && e.kind === "file" && e.origin === "bot",
      ).length,
      archived: allViews.filter((e) => Boolean(e.archivedAt) && !e.trashedAt).length,
      trash: allViews.filter((e) => Boolean(e.trashedAt)).length,
    };

    const matchesBase = allViews.filter((e) => {
      if (scope === "trash") {
        if (!e.trashedAt) return false;
      } else if (scope === "archived") {
        if (!e.archivedAt || e.trashedAt) return false;
      } else {
        if (e.trashedAt || e.archivedAt) return false;
        if (scope === "notes" && e.kind !== "note") return false;
        if (scope === "user_sent" && !(e.kind === "file" && e.origin === "user")) return false;
        if (scope === "bot_sent" && !(e.kind === "file" && e.origin === "bot")) return false;
      }
      if (params.botId && e.botId !== params.botId) return false;
      if (params.outcomeId && !e.linkedOutcomes.some((l) => l.id === params.outcomeId)) {
        return false;
      }
      if (params.q?.trim()) {
        const q = params.q.trim().toLowerCase();
        const hit =
          e.title.toLowerCase().includes(q) ||
          (e.file?.fileName.toLowerCase().includes(q) ?? false) ||
          e.searchSnippet.toLowerCase().includes(q) ||
          (e.bot?.name.toLowerCase().includes(q) ?? false) ||
          e.tags.some((t) => t.toLowerCase().includes(q));
        if (!hit) return false;
      }
      return true;
    });

    const facetCounts = new Map<string, number>();
    for (const e of matchesBase) {
      for (const tag of new Set([...e.systemTags, ...e.tags])) {
        facetCounts.set(tag, (facetCounts.get(tag) ?? 0) + 1);
      }
    }
    const facets: LibraryTagFacetView[] = [...facetCounts.entries()]
      .map(([key, count]) => ({
        key,
        kind: (key.startsWith("sys:") ? "system" : "custom") as "system" | "custom",
        count,
      }))
      .sort((a, b) => b.count - a.count || a.key.localeCompare(b.key));

    const selectedTags = params.tags ?? [];
    const filtered = matchesBase.filter((e) =>
      selectedTags.every((t) => e.systemTags.includes(t as LibrarySystemTagKey) || e.tags.includes(t)),
    );

    filtered.sort((a, b) => {
      if (scope !== "trash" && Boolean(a.pinnedAt) !== Boolean(b.pinnedAt)) {
        return a.pinnedAt ? -1 : 1;
      }
      const keyOf = (e: LibraryEntryView) =>
        sort === "created" ? e.createdAt : sort === "opened" ? (e.lastOpenedAt ?? "") : e.updatedAt;
      return keyOf(b).localeCompare(keyOf(a));
    });

    const limit = params.limit ?? 40;
    return {
      items: structuredClone(filtered.slice(0, limit)),
      nextCursor: null,
      facets,
      scopeCounts,
      hiddenBotIds: [...this.libraryHiddenBotIds],
    };
  }

  async listLibraryRecent(limit = 15): Promise<LibraryRecentResponse> {
    const hidden = new Set(this.libraryHiddenBotIds);
    const items = this.library
      .map((item) => this.toDemoLibraryEntryView(item))
      .filter((e) => !e.trashedAt && !e.archivedAt && e.lastOpenedAt && (!e.botId || !hidden.has(e.botId)))
      .sort((a, b) => (b.lastOpenedAt ?? "").localeCompare(a.lastOpenedAt ?? ""))
      .slice(0, limit);
    return { items: structuredClone(items), total: items.length };
  }

  async updateLibraryPreferences(hiddenBotIds: string[]): Promise<LibraryPreferencesView> {
    this.libraryHiddenBotIds = [...new Set(hiddenBotIds)];
    return { hiddenBotIds: [...this.libraryHiddenBotIds] };
  }

  async markLibraryEntryOpened(entryId: string): Promise<{ ok: true; lastOpenedAt: string }> {
    const now = new Date().toISOString();
    const meta = this.libraryEntryMeta.get(entryId);
    if (meta) {
      meta.lastOpenedAt = now;
    } else {
      this.libraryEntryMeta.set(entryId, {
        kind: "file",
        sourceKind: "direct_upload",
        origin: "user",
        byteSize: 64_000,
        mimeType: "application/octet-stream",
        tags: [],
        linkedOutcomes: [],
        lastOpenedAt: now,
        createdAt: now,
        updatedAtIso: now,
      });
    }
    return { ok: true, lastOpenedAt: now };
  }

  async updateLibraryEntryTags(entryId: string, tags: string[]): Promise<LibraryEntryView> {
    const item = this.library.find((i) => i.id === entryId);
    if (!item) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    const existing = this.libraryEntryMeta.get(entryId);
    const now = new Date().toISOString();
    if (existing) {
      existing.tags = [...new Set(tags)];
      existing.updatedAtIso = now;
    } else {
      this.libraryEntryMeta.set(entryId, {
        kind: "file",
        sourceKind: "direct_upload",
        origin: item.botId ? "bot" : "user",
        byteSize: 64_000,
        mimeType: item.mimeType ?? "application/octet-stream",
        tags: [...new Set(tags)],
        linkedOutcomes: [],
        lastOpenedAt: null,
        createdAt: now,
        updatedAtIso: now,
      });
    }
    return this.toDemoLibraryEntryView(item);
  }

  async setLibraryEntryPinned(entryId: string, pinned: boolean): Promise<LibraryEntryView> {
    const updated = await this.updateLibraryItem(entryId, { pinned });
    return this.toDemoLibraryEntryView(updated);
  }

  async trashLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const updated = await this.updateLibraryItem(entryId, { trashed: true, pinned: false });
    return this.toDemoLibraryEntryView(updated);
  }

  async restoreLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const updated = await this.updateLibraryItem(entryId, { trashed: false });
    return this.toDemoLibraryEntryView(updated);
  }

  async deleteLibraryEntryPermanently(entryId: string): Promise<{ deleted: true }> {
    this.library = this.library.filter((i) => i.id !== entryId);
    this.libraryEntryMeta.delete(entryId);
    return { deleted: true };
  }

  async emptyLibraryTrash(): Promise<{ deletedEntries: number }> {
    const removedIds = this.library
      .filter((i) => Boolean(i.trashed && !i.archived))
      .map((i) => i.id);
    if (removedIds.length > 0) {
      const removedSet = new Set(removedIds);
      this.library = this.library.filter((i) => !removedSet.has(i.id));
      for (const id of removedIds) {
        this.libraryEntryMeta.delete(id);
      }
    }
    return { deletedEntries: removedIds.length };
  }

  async addLibraryEntryLink(entryId: string, outcomeId: string): Promise<LibraryEntryView> {
    const item = this.library.find((i) => i.id === entryId);
    if (!item) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    const outcome = this.outcomes.find((o) => o.id === outcomeId);
    const now = new Date().toISOString();
    const meta = this.libraryEntryMeta.get(entryId) ?? {
      kind: "file" as const,
      sourceKind: "direct_upload",
      origin: "user" as const,
      byteSize: 64_000,
      mimeType: "application/octet-stream",
      tags: [],
      linkedOutcomes: [],
      lastOpenedAt: null,
      createdAt: now,
      updatedAtIso: now,
    };
    if (!meta.linkedOutcomes.some((l) => l.id === outcomeId && l.relation === "manual")) {
      meta.linkedOutcomes.push({
        id: outcomeId,
        title: outcome?.title ?? outcomeId,
        kind: "standard",
        status: outcome?.status ?? "executing",
        relation: "manual",
        removable: true,
      });
    }
    this.libraryEntryMeta.set(entryId, meta);
    return this.toDemoLibraryEntryView(item);
  }

  async removeLibraryEntryLink(
    entryId: string,
    outcomeId: string,
  ): Promise<{ removed: boolean; entry: LibraryEntryView }> {
    const item = this.library.find((i) => i.id === entryId);
    if (!item) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    const meta = this.libraryEntryMeta.get(entryId);
    let removed = false;
    if (meta) {
      const before = meta.linkedOutcomes.length;
      meta.linkedOutcomes = meta.linkedOutcomes.filter(
        (l) => !(l.id === outcomeId && l.removable),
      );
      removed = meta.linkedOutcomes.length < before;
    }
    return { removed, entry: this.toDemoLibraryEntryView(item) };
  }

  async createLibraryNote(title: string, description?: string): Promise<{ id: string }> {
    const id = `lib-note-${++this.cursorSeq}`;
    const now = new Date().toISOString();
    const content = description?.trim() ?? "";
    const item: LibraryItem = {
      id,
      name: title.trim(),
      kind: "doc",
      sizeLabel: "",
      sourceLabel: content || "笔记",
      pinned: false,
      trashed: false,
      updatedAt: "刚刚",
    };
    this.library.unshift(item);
    this.libraryEntryMeta.set(id, {
      kind: "note",
      sourceKind: "outcome_note",
      origin: "user",
      byteSize: 0,
      mimeType: "text/markdown",
      tags: [],
      linkedOutcomes: [],
      lastOpenedAt: now,
      createdAt: now,
      updatedAtIso: now,
      outcomeId: id,
      noteContent: content,
      syncToMemory: false,
      outcomeRevision: 1,
    });
    return { id };
  }

  async getLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const item = this.library.find((i) => i.id === entryId);
    if (!item) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    return this.toDemoLibraryEntryView(item);
  }

  async updateLibraryNote(
    outcomeId: string,
    patch: {
      title: string;
      description: string;
      tags?: string[];
      syncToMemory?: boolean;
      expectedRevision: number;
    },
  ): Promise<OutcomeRecord> {
    const item = this.library.find((i) => {
      const m = this.libraryEntryMeta.get(i.id);
      return i.id === outcomeId || m?.outcomeId === outcomeId;
    });
    if (!item) {
      throw new BotSeatApiError({
        code: "outcome_not_found",
        message: "Note not found",
        status: 404,
      });
    }
    const meta = this.libraryEntryMeta.get(item.id);
    const now = new Date().toISOString();
    item.name = patch.title.trim();
    item.sourceLabel = patch.description.trim().slice(0, 240);
    item.updatedAt = "刚刚";
    if (meta) {
      meta.noteContent = patch.description;
      if (patch.tags !== undefined) meta.tags = [...patch.tags];
      if (patch.syncToMemory !== undefined) meta.syncToMemory = patch.syncToMemory;
      meta.outcomeRevision = (meta.outcomeRevision ?? 1) + 1;
      meta.updatedAtIso = now;
    }
    return {
      id: outcomeId,
      title: item.name,
      ownerBotName: "",
      status: "active",
      contractVersion: 1,
      contractSummary: patch.description,
      autoAcceptEnabled: false,
      evidences: [],
      workItems: [],
      planningNotes: [],
      decisionNotices: [],
      dueDate: "",
      raw: {
        id: outcomeId,
        kind: "note",
        status: "active",
        title: item.name,
        summary: patch.description,
        revision: meta?.outcomeRevision ?? 2,
        currentContractRevision: 0,
        updatedAt: now,
      },
    };
  }

  async mentionBotFromLibraryNote(
    entryId: string,
    input: { targetBotId: string; prompt?: string; selectedText?: string },
  ): Promise<{ ok: boolean; channelId: string; messageId: string; targetBotId: string; botName: string }> {
    const item = this.library.find((i) => i.id === entryId);
    if (!item) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    if (this.deletedBotIds.has(input.targetBotId)) {
      throw new BotSeatApiError({
        code: "target_bot_archived",
        message: "Target bot is archived or unavailable",
        status: 409,
      });
    }
    const channelId = `chan-${input.targetBotId.replace(/^bot-/, "")}`;
    const messageId = `msg-note-mention-${++this.cursorSeq}`;
    const meta = this.libraryEntryMeta.get(entryId);
    const body = meta?.noteContent ?? item.sourceLabel;
    const content = [
      input.prompt?.trim() || "请基于以下笔记内容为我解答并给出处理建议：",
      `---\n**关联笔记**：${item.name}`,
      input.selectedText?.trim() ? `**关注片段**：\n> ${input.selectedText.trim()}` : "",
      body ? `**笔记正文**：\n\n${body}` : "",
    ]
      .filter(Boolean)
      .join("\n\n");
    if (this.channels[channelId]) {
      this.channels[channelId].messages.push({
        id: messageId,
        channelId,
        senderKind: "user",
        senderName: this.spaceKind === "enterprise" ? "周明远" : "Jackson",
        content,
        createdAt: new Date().toISOString(),
        readReceipt: true,
      });
    }
    return {
      ok: true,
      channelId,
      messageId,
      targetBotId: input.targetBotId,
      botName: input.targetBotId,
    };
  }

  async generateLibraryNoteTodos(
    entryId: string,
    input: {
      mode: "direct" | "ai";
      items?: Array<{ title: string; description?: string | null; dueAt?: string | null; urgency?: "low" | "normal" | "high" }>;
      botId?: string;
      dryRun?: boolean;
      clientRequestId?: string;
    },
  ) {
    const item = this.library.find((i) => i.id === entryId);
    if (!item) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    const meta = this.libraryEntryMeta.get(entryId);
    const content = meta?.noteContent ?? item.sourceLabel;
    let drafts =
      input.mode === "direct"
        ? (input.items ?? []).map((it) => ({
            title: it.title.trim(),
            description: it.description ?? null,
            dueAt: it.dueAt ?? null,
            urgency: it.urgency ?? ("normal" as const),
          }))
        : content
            .split(/\r?\n/)
            .map((line) => line.trim().match(/^[-*+]\s+\[\s\]\s+(.+)$/)?.[1]?.trim())
            .filter((t): t is string => Boolean(t))
            .map((title) => ({
              title,
              description: `来自笔记：《${item.name}》`,
              dueAt: null,
              urgency: "normal" as const,
            }));
    if (input.mode === "ai" && drafts.length === 0) {
      drafts = [
        {
          title: item.name,
          description: `来自笔记：《${item.name}》`,
          dueAt: null,
          urgency: "normal",
        },
      ];
    }
    const extractionSource = input.mode === "direct" ? ("direct" as const) : ("ai" as const);
    if (input.dryRun) {
      return {
        mode: input.mode,
        extractionSource,
        created: [],
        drafts,
        entry: this.toDemoLibraryEntryView(item),
      };
    }
    const now = new Date().toISOString();
    const created: Array<{ id: string; title: string; kind: string; status: string }> = [];
    for (const draft of drafts) {
      const todoId = `out-note-todo-${++this.cursorSeq}`;
      const record: OutcomeRecord = {
        id: todoId,
        title: draft.title,
        ownerBotName: "",
        status: "open",
        contractVersion: 1,
        contractSummary: draft.description ?? "",
        autoAcceptEnabled: false,
        evidences: [],
        workItems: [],
        planningNotes: [],
        decisionNotices: [],
        dueDate: draft.dueAt ? draft.dueAt.slice(0, 10) : "",
        raw: {
          id: todoId,
          kind: "todo",
          status: "open",
          title: draft.title,
          summary: draft.description ?? "",
          urgency: draft.urgency ?? "normal",
          parentOutcomeId: meta?.outcomeId ?? entryId,
          revision: 1,
          currentContractRevision: 0,
          updatedAt: now,
        },
      };
      this.outcomes.unshift(record);
      if (meta) {
        meta.linkedOutcomes.push({
          id: todoId,
          title: draft.title,
          kind: "todo",
          status: "open",
          relation: "child",
          removable: false,
        });
      }
      created.push({ id: todoId, title: draft.title, kind: "todo", status: "open" });
    }
    return {
      mode: input.mode,
      extractionSource,
      created,
      drafts,
      entry: this.toDemoLibraryEntryView(item),
    };
  }

  async searchLibraryOutcomes(query?: string, limit = 20): Promise<LibraryOutcomeSearchItem[]> {
    const q = query?.trim().toLowerCase() ?? "";
    return this.outcomes
      .filter((o) => !q || o.title.toLowerCase().includes(q))
      .slice(0, limit)
      .map((o) => ({
        id: o.id,
        title: o.title,
        kind: "standard",
        status: o.status,
      }));
  }

  async updateLibraryItem(
    itemId: string,
    patch: { pinned?: boolean; trashed?: boolean },
  ): Promise<LibraryItem> {
    const item = this.library.find((i) => i.id === itemId)!;
    if (item.archived) {
      throw new BotSeatApiError({
        code: "library_entry_archived",
        message: "Archived library entries can only be downloaded or forwarded to another bot",
        status: 409,
      });
    }
    if (typeof patch.pinned === "boolean") item.pinned = patch.pinned;
    if (typeof patch.trashed === "boolean") {
      item.trashed = patch.trashed;
      if (!patch.trashed) {
        item.trashPurgeAt = null;
      }
    }
    return structuredClone(item);
  }

  async forwardLibraryItem(
    itemId: string,
    targetBotId: string,
    note?: string,
  ): Promise<ForwardLibraryItemResult> {
    const source = this.library.find((i) => i.id === itemId);
    if (!source) {
      throw new BotSeatApiError({
        code: "library_entry_not_found",
        message: "Library entry not found",
        status: 404,
      });
    }
    if (this.deletedBotIds.has(targetBotId)) {
      throw new BotSeatApiError({
        code: "bot_not_found",
        message: "Target bot not found",
        status: 404,
      });
    }
    const dmKey = `chan-${targetBotId.replace(/^bot-/, "")}`;
    const msgId = `msg-fwd-${++this.cursorSeq}`;
    if (this.channels[dmKey]) {
      this.channels[dmKey].messages.push({
        id: msgId,
        channelId: dmKey,
        senderKind: "user",
        senderName: this.spaceKind === "enterprise" ? "周明远" : "Jackson",
        content: note?.trim() || `转发已归档文件：${source.name}`,
        createdAt: new Date().toISOString(),
        readReceipt: true,
      });
    }
    const forwardedEntry: LibraryItem = {
      id: `lib-fwd-${this.cursorSeq}`,
      name: source.name,
      kind: source.kind,
      sizeLabel: source.sizeLabel,
      sourceLabel: "归档转发",
      pinned: false,
      trashed: false,
      archived: false,
      updatedAt: "刚刚",
      botId: targetBotId,
      assetSha256: source.assetSha256 ?? source.id,
      trashPurgeAt: null,
      archivePurgeAt: null,
    };
    this.library.unshift(forwardedEntry);
    const nowIso = new Date().toISOString();
    const sourceMeta = this.libraryEntryMeta.get(source.id);
    this.libraryEntryMeta.set(forwardedEntry.id, {
      kind: "file",
      sourceKind: "forwarded_archive",
      origin: "user",
      byteSize: sourceMeta?.byteSize ?? 64_000,
      mimeType: sourceMeta?.mimeType ?? source.mimeType ?? "application/octet-stream",
      tags: [],
      linkedOutcomes: [],
      lastOpenedAt: null,
      createdAt: nowIso,
      updatedAtIso: nowIso,
      channelId: dmKey,
    });
    return {
      ok: true,
      channelId: dmKey,
      messageId: msgId,
      targetBotId,
      entry: structuredClone(forwardedEntry),
      entryView: this.toDemoLibraryEntryView(forwardedEntry),
    };
  }

  async getPluginCenter(): Promise<PluginCenterSnapshot> {
    return structuredClone(this.pluginCenter);
  }

  async listPluginSkills(): Promise<PluginSkillSummary[]> {
    return structuredClone(this.pluginSkills);
  }

  async createPluginSkill(input: PluginSkillInput): Promise<PluginSkillSummary> {
    const skill: PluginSkillSummary = {
      id: `skill-${Date.now()}`,
      botId: input.botId ?? null,
      slug: input.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-") || `skill-${Date.now()}`,
      name: input.name.trim(),
      description: input.description ?? null,
      body: input.body,
    };
    this.pluginSkills.unshift(skill);
    return structuredClone(skill);
  }

  async updatePluginSkill(skillId: string, input: PluginSkillInput): Promise<PluginSkillSummary> {
    const skill = this.pluginSkills.find((s) => s.id === skillId);
    if (!skill) throw new Error("Skill not found");
    skill.name = input.name.trim();
    skill.description = input.description ?? null;
    skill.body = input.body;
    return structuredClone(skill);
  }

  async deletePluginSkill(skillId: string): Promise<void> {
    this.pluginSkills = this.pluginSkills.filter((s) => s.id !== skillId);
  }

  private syncDemoPluginSummary(pluginKey: string): void {
    const plg = this.pluginCenter.plugins.find((p) => p.id === pluginKey);
    if (!plg) return;
    const conns = this.demoPluginConnections.filter((c) => c.pluginKey === pluginKey);
    plg.connectionCount = conns.length;
    const priority: PluginConnectionState[] = [
      "ready",
      "needs_auth",
      "error",
      "revoked",
      "disconnected",
    ];
    const agg = priority.find((st) => conns.some((c) => c.status === st)) ?? null;
    plg.connectionStatus = agg;
    plg.connected = agg === "ready";
  }

  private isDemoZeroConfigPlugin(pluginKey: string): boolean {
    const manifest = this.demoPluginManifests[pluginKey];
    if (!manifest) return false;
    const fields = [
      ...manifest.setupFields,
      ...manifest.connectors.flatMap((c) => c.setupFields),
    ];
    const needsAuth = manifest.connectors.some((c) => c.auth !== "none" || c.hasDeviceLink);
    return fields.length === 0 && !needsAuth;
  }

  async togglePluginInstall(pluginId: string, install: boolean): Promise<PluginCenterSnapshot> {
    const plg = this.pluginCenter.plugins.find((p) => p.id === pluginId);
    if (plg && !plg.enterpriseLocked) {
      plg.installed = install;
      if (install) {
        const existing = this.demoPluginConnections.filter((c) => c.pluginKey === pluginId);
        if (existing.length === 0) {
          const id = `conn-${pluginId}-${++this.demoConnectionSeq}`;
          const zeroConfig = this.isDemoZeroConfigPlugin(pluginId);
          this.demoPluginConnections.push({
            id,
            pluginKey: pluginId,
            accountLabel: plg.name,
            status: zeroConfig ? "ready" : "disconnected",
            lastError: null,
            values: {},
            secretsConfigured: {},
            deviceLink: null,
          });
        }
        this.syncDemoPluginSummary(pluginId);
      } else {
        this.demoPluginConnections = this.demoPluginConnections.filter(
          (c) => c.pluginKey !== pluginId,
        );
        plg.connected = false;
        plg.connectionStatus = null;
        plg.connectionCount = 0;
      }
    }
    return structuredClone(this.pluginCenter);
  }

  async getPluginManagement(): Promise<PluginManagementSnapshot> {
    const installations: PluginInstallationRecord[] = this.pluginCenter.plugins
      .filter((p) => p.installed)
      .map((p) => ({
        id: `inst-${p.id}`,
        pluginKey: p.id,
        version: p.version,
        status: "installed",
        manifest:
          this.demoPluginManifests[p.id] ?? {
            key: p.id,
            version: p.version,
            setupFields: [],
            connectors: [],
          },
      }));
    return {
      installations: structuredClone(installations),
      connections: structuredClone(this.demoPluginConnections),
    };
  }

  private requireDemoConnection(connectionId: string): PluginConnection {
    const found = this.demoPluginConnections.find((c) => c.id === connectionId);
    if (!found) {
      throw new BotSeatApiError({
        code: "plugin_connection_unavailable",
        message: "Plugin connection not found",
        status: 404,
      });
    }
    return found;
  }

  async getPluginConnectionConfiguration(
    connectionId: string,
  ): Promise<PluginConnectionConfiguration> {
    const conn = this.requireDemoConnection(connectionId);
    const configured = conn.oauthCallbackMode ?? "auto";
    const resolved = configured === "auto" ? "server" : configured;
    return {
      connectionId: conn.id,
      pluginKey: conn.pluginKey,
      accountLabel: conn.accountLabel,
      status: conn.status,
      values: structuredClone(conn.values),
      secretsConfigured: structuredClone(conn.secretsConfigured),
      instructions: conn.instructions ?? null,
      oauthCallbackMode: configured,
      resolvedOAuthCallbackMode: resolved,
      oauthLoopbackPort: conn.oauthLoopbackPort ?? 0,
      manualCallbackUrl: "http://127.0.0.1:42813/callback",
      callbackUrl: null,
      supportsWorkWebhook: conn.pluginKey === "dsh-web",
      webhookPath: conn.pluginKey === "dsh-web" ? `/api/plugin-webhooks/${conn.id}` : null,
      webhookUrl: conn.webhookUrl ?? null,
      webhookReceivedAt: conn.webhookReceivedAt ?? null,
    };
  }

  async savePluginConnectionConfiguration(
    connectionId: string,
    req: ConfigureConnectionRequest,
  ): Promise<PluginConnectionConfiguration> {
    const conn = this.requireDemoConnection(connectionId);
    const secretStore = { ...(this.demoPluginSecrets.get(connectionId) ?? {}) };
    for (const [key, edit] of Object.entries(req.secrets ?? {})) {
      if (edit.mode === "replace") {
        secretStore[key] = edit.value ?? "";
      } else if (edit.mode === "clear") {
        delete secretStore[key];
      }
    }
    this.demoPluginSecrets.set(connectionId, secretStore);
    const configured: Record<string, boolean> = {};
    for (const [k, v] of Object.entries(secretStore)) {
      configured[k] = Boolean(v);
    }
    conn.values = structuredClone(req.values ?? {});
    conn.secretsConfigured = configured;
    if (req.accountLabel && req.accountLabel.trim()) {
      conn.accountLabel = req.accountLabel.trim();
    }
    if (req.oauthCallbackMode) {
      conn.oauthCallbackMode = req.oauthCallbackMode;
      conn.resolvedOAuthCallbackMode =
        req.oauthCallbackMode === "auto" ? "server" : req.oauthCallbackMode;
    }
    if (typeof req.oauthLoopbackPort === "number") {
      conn.oauthLoopbackPort = req.oauthLoopbackPort;
    }
    conn.status = "disconnected";
    conn.lastError = null;
    this.syncDemoPluginSummary(conn.pluginKey);
    return this.getPluginConnectionConfiguration(connectionId);
  }

  async connectPluginConnection(connectionId: string): Promise<PluginConnection> {
    const conn = this.requireDemoConnection(connectionId);
    conn.status = "ready";
    conn.lastError = null;
    conn.deviceLink = null;
    this.syncDemoPluginSummary(conn.pluginKey);
    return structuredClone(conn);
  }

  async disconnectPluginConnection(connectionId: string): Promise<PluginConnection> {
    const conn = this.requireDemoConnection(connectionId);
    conn.status = "disconnected";
    conn.lastError = null;
    conn.deviceLink = null;
    this.syncDemoPluginSummary(conn.pluginKey);
    return structuredClone(conn);
  }

  async restartPluginConnection(connectionId: string): Promise<PluginConnection> {
    return this.connectPluginConnection(connectionId);
  }

  async testPluginConnection(connectionId: string): Promise<PluginTestResult> {
    const conn = this.requireDemoConnection(connectionId);
    return {
      ok: true,
      message: "Connection test succeeded",
      connection: structuredClone(conn),
    };
  }

  async getPluginConnectionStatuses(
    connectionIds: string[],
  ): Promise<PluginConnectionStatusItem[]> {
    const idSet = new Set(connectionIds);
    return this.demoPluginConnections
      .filter((c) => idSet.has(c.id))
      .map((c) => ({
        id: c.id,
        pluginKey: c.pluginKey,
        accountLabel: c.accountLabel,
        status: c.status,
        lastError: c.lastError,
        deviceLink: structuredClone(c.deviceLink),
        supportsWorkWebhook: c.pluginKey === "dsh-web",
        webhookPath: c.pluginKey === "dsh-web" ? `/api/plugin-webhooks/${c.id}` : null,
        webhookUrl: c.webhookUrl ?? null,
        webhookReceivedAt: c.webhookReceivedAt ?? null,
      }));
  }

  async createPluginConnectionAccount(
    connectionId: string,
    accountLabel: string,
  ): Promise<PluginConnection> {
    const base = this.requireDemoConnection(connectionId);
    const created: PluginConnection = {
      id: `conn-${base.pluginKey}-${++this.demoConnectionSeq}`,
      pluginKey: base.pluginKey,
      accountLabel: accountLabel.trim() || `${base.accountLabel} #2`,
      status: "disconnected",
      lastError: null,
      values: {},
      secretsConfigured: {},
      deviceLink: null,
    };
    this.demoPluginConnections.push(created);
    this.syncDemoPluginSummary(base.pluginKey);
    return structuredClone(created);
  }

  async renamePluginConnectionAccount(
    connectionId: string,
    accountLabel: string,
  ): Promise<PluginConnection> {
    const conn = this.requireDemoConnection(connectionId);
    conn.accountLabel = accountLabel.trim() || conn.accountLabel;
    return structuredClone(conn);
  }

  async deletePluginConnectionAccount(connectionId: string): Promise<void> {
    const conn = this.requireDemoConnection(connectionId);
    this.demoPluginConnections = this.demoPluginConnections.filter((c) => c.id !== connectionId);
    this.demoPluginSecrets.delete(connectionId);
    this.demoPluginNotifications.delete(connectionId);
    this.syncDemoPluginSummary(conn.pluginKey);
  }

  async pollPluginDeviceLink(
    connectionId: string,
    req: PluginDeviceLinkPollRequest,
  ): Promise<PluginDeviceLinkPollResult> {
    const conn = this.requireDemoConnection(connectionId);
    const demoQr =
      "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    if (req.action === "start") {
      const expiresAt = new Date(Date.now() + (req.ttlSeconds ?? 120) * 1000).toISOString();
      conn.status = "needs_auth";
      conn.deviceLink = {
        status: "pending",
        sessionId: req.sessionId ?? `demo-dl-${++this.demoConnectionSeq}`,
        challengeGeneration: 1,
        qrCodeDataUrl: req.qrCodeDataUrl ?? demoQr,
        expiresAt,
      };
      this.syncDemoPluginSummary(conn.pluginKey);
      return { status: "pending", deviceLink: structuredClone(conn.deviceLink) };
    }
    if (!conn.deviceLink) {
      return { status: "idle", deviceLink: null };
    }
    if (req.action === "finish" || req.linked) {
      conn.status = "ready";
      conn.deviceLink = null;
      this.syncDemoPluginSummary(conn.pluginKey);
      return { status: "ready", deviceLink: null };
    }
    if (req.action === "rotate") {
      conn.deviceLink = {
        ...conn.deviceLink,
        challengeGeneration: (conn.deviceLink.challengeGeneration ?? 1) + 1,
        qrCodeDataUrl: req.qrCodeDataUrl ?? demoQr,
      };
      return { status: "pending", deviceLink: structuredClone(conn.deviceLink) };
    }
    return { status: "pending", deviceLink: structuredClone(conn.deviceLink) };
  }

  async cancelPluginDeviceLink(connectionId: string): Promise<void> {
    const conn = this.requireDemoConnection(connectionId);
    conn.deviceLink = null;
    conn.status = "disconnected";
    this.syncDemoPluginSummary(conn.pluginKey);
  }

  async dshPairPluginConnection(
    connectionId: string,
    req: DshPairRequest,
  ): Promise<DshPairResult> {
    if (!req.hostUrl.trim() || !req.username.trim() || !req.password) {
      throw new Error("Enter the LAN address, username, and password.");
    }
    const conn = this.requireDemoConnection(connectionId);
    const normalizedBase = req.hostUrl.trim().replace(/\/+$/, "").replace(/\/mcp$/, "");
    const mcpUrl = `${normalizedBase}/mcp`;
    const webhookPath = `/api/plugin-webhooks/${conn.id}`;
    const webhookUrl = `http://127.0.0.1:8985${webhookPath}`;
    conn.values = { ...conn.values, MCP_URL: mcpUrl };
    const secrets = { ...(this.demoPluginSecrets.get(connectionId) ?? {}) };
    secrets.API_TOKEN = `demo-dsh-token-${conn.id.slice(0, 8)}`;
    secrets.WEBHOOK_SECRET = `demo-dsh-whsec-${conn.id.slice(0, 8)}`;
    conn.secretsConfigured = {
      ...conn.secretsConfigured,
      API_TOKEN: true,
      WEBHOOK_SECRET: true,
    };
    this.demoPluginSecrets.set(connectionId, secrets);
    conn.status = "ready";
    conn.lastError = null;
    conn.supportsWorkWebhook = true;
    conn.webhookPath = webhookPath;
    conn.webhookUrl = webhookUrl;
    conn.webhookReceivedAt = new Date().toISOString();
    this.syncDemoPluginSummary(conn.pluginKey);
    return { ok: true, paired: true, connection: structuredClone(conn), webhookUrl };
  }

  async startPluginOAuth(
    connectionId: string,
    req: StartPluginOAuthRequest,
  ): Promise<StartPluginOAuthResult> {
    const conn = this.requireDemoConnection(connectionId);
    const state = req.state?.trim() || `demo-oauth-state-${++this.demoConnectionSeq}`;
    const resolvedMode =
      req.oauthCallbackMode && req.oauthCallbackMode !== "auto"
        ? req.oauthCallbackMode
        : req.redirectUri?.startsWith("http://127.0.0.1:") ||
            req.redirectUri === "botseat://app/v1/oauth/callback"
          ? "desktop"
          : "server";
    const redirectUri =
      req.redirectUri ||
      (resolvedMode === "manual"
        ? "http://127.0.0.1:42813/callback"
        : "http://127.0.0.1:8787/api/v0/plugin-oauth/callback");
    conn.status = "needs_auth";
    conn.lastError = null;
    this.syncDemoPluginSummary(conn.pluginKey);
    const defaultAuthEndpoint =
      conn.pluginKey === "notion"
        ? "https://mcp.notion.com/authorize"
        : "https://example.com/oauth/authorize";
    const url = new URL(req.authorizationEndpoint || defaultAuthEndpoint);
    url.searchParams.set("client_id", req.clientId || "demo-dynamic-client");
    url.searchParams.set("redirect_uri", redirectUri);
    url.searchParams.set("state", state);
    if (req.scope) {
      url.searchParams.set("scope", req.scope);
    }
    return {
      authorizationUrl: url.toString(),
      state,
      codeChallengeMethod: "S256",
      oauthCallbackMode: resolvedMode,
      redirectUri,
    };
  }

  async completePluginOAuthCallback(
    connectionId: string,
    req: PluginOAuthCallbackRequest,
  ): Promise<PluginOAuthExchangeResult> {
    const conn = this.requireDemoConnection(connectionId);
    if (req.error) {
      const cancelled = req.error === "access_denied";
      conn.status = cancelled ? "disconnected" : "error";
      conn.lastError = cancelled ? null : req.errorDescription || req.error;
      this.syncDemoPluginSummary(conn.pluginKey);
      return {
        authenticated: false,
        cancelled,
        error: req.error,
        errorDescription: req.errorDescription,
        connection: structuredClone(conn),
      };
    }
    conn.status = "ready";
    conn.lastError = null;
    this.syncDemoPluginSummary(conn.pluginKey);
    return { authenticated: true, connection: structuredClone(conn) };
  }

  async submitPluginManualAuth(
    connectionId: string,
    req: ManualPluginAuthRequest,
  ): Promise<PluginOAuthExchangeResult> {
    const conn = this.requireDemoConnection(connectionId);
    if (!req.callbackUrl?.trim() && !req.accessToken?.trim()) {
      throw new BotSeatApiError({
        code: "plugin_oauth_callback_invalid",
        message: "Supply either callbackUrl or accessToken",
        status: 400,
      });
    }
    conn.status = "ready";
    conn.lastError = null;
    this.syncDemoPluginSummary(conn.pluginKey);
    return { authenticated: true, connection: structuredClone(conn) };
  }

  async cancelPluginOAuth(connectionId: string): Promise<void> {
    const conn = this.requireDemoConnection(connectionId);
    conn.status = "disconnected";
    this.syncDemoPluginSummary(conn.pluginKey);
  }

  async getPluginNotificationSubscription(
    connectionId: string,
  ): Promise<PluginNotificationSubscription> {
    this.requireDemoConnection(connectionId);
    const existing = this.demoPluginNotifications.get(connectionId);
    if (existing) return structuredClone(existing);
    return {
      enabled: false,
      categories: ["action", "result"],
      messageLevel: "final_only",
      lastSuccessAt: null,
      lastError: null,
    };
  }

  async updatePluginNotificationSubscription(
    connectionId: string,
    subscription: PluginNotificationSubscription,
  ): Promise<PluginNotificationSubscription> {
    this.requireDemoConnection(connectionId);
    const saved = structuredClone(subscription);
    this.demoPluginNotifications.set(connectionId, saved);
    return structuredClone(saved);
  }

  async testPluginNotification(connectionId: string): Promise<PluginNotificationTestOutcome> {
    const conn = this.requireDemoConnection(connectionId);
    const sub = await this.getPluginNotificationSubscription(connectionId);
    sub.lastSuccessAt = new Date().toISOString();
    sub.lastError = null;
    this.demoPluginNotifications.set(connectionId, sub);
    if (!conn.secretsConfigured || Object.values(conn.secretsConfigured).every((v) => !v)) {
      return {
        sent: false,
        retryable: false,
        error: "Notification channel credential is not configured",
      };
    }
    return { sent: true, retryable: false, error: null };
  }

  async getPluginMessagingBinding(connectionId: string): Promise<PluginMessagingBindingView> {
    const conn = this.requireDemoConnection(connectionId);
    const existing = this.demoPluginMessaging.get(connectionId);
    if (existing) return structuredClone(existing);
    const replyWindowHours = conn.pluginKey === "wechat" ? 24 : null;
    return {
      supported: [
        "wechat",
        "feishu",
        "feishu-bot",
        "dingtalk",
        "dingtalk-bot",
        "whatsapp",
      ].includes(conn.pluginKey),
      platform: conn.pluginKey,
      replyWindowHours,
      binding: null,
      diagnostics: {
        lastInboundAt: null,
        lastReminderAt: null,
        lastReminderOutcome: null,
        knownPeers: 0,
      },
    };
  }

  async savePluginMessagingBinding(
    connectionId: string,
    req: UpsertPluginMessagingBindingRequest,
  ): Promise<PluginMessagingBindingView> {
    const conn = this.requireDemoConnection(connectionId);
    const prev = await this.getPluginMessagingBinding(connectionId);
    const replyWindowHours = req.replyWindowHours ?? prev.replyWindowHours;
    const next: PluginMessagingBindingView = {
      supported: true,
      platform: prev.platform ?? conn.pluginKey,
      replyWindowHours,
      binding: {
        id: prev.binding?.id || `demo-msg-${connectionId}`,
        platform: prev.platform ?? conn.pluginKey,
        connectionId,
        botId: req.botId,
        enabled: req.enabled,
        replyWindowHours,
        reminderEnabled: Boolean(req.reminderEnabled),
        reminderTime: req.reminderTime || "20:00",
        timeZone: req.timeZone || "UTC",
        updatedAt: new Date().toISOString(),
      },
      diagnostics: prev.diagnostics,
    };
    this.demoPluginMessaging.set(connectionId, structuredClone(next));
    return structuredClone(next);
  }

  async deletePluginMessagingBinding(connectionId: string): Promise<{ deleted: boolean }> {
    this.requireDemoConnection(connectionId);
    const had = this.demoPluginMessaging.delete(connectionId);
    return { deleted: had };
  }

  async importCustomConnector(
    kind: "mcp" | "openapi" | "url",
    name: string,
    _spec: string,
  ): Promise<PluginCenterSnapshot> {
    const cleanName = name.trim() || (kind === "openapi" ? "Custom OpenAPI" : "Custom MCP");
    this.pluginCenter.plugins.unshift({
      id: `plg-${Date.now()}`,
      name: cleanName,
      source: kind === "openapi" ? "openapi" : "mcp",
      description:
        kind === "openapi"
          ? "已通过 OpenAPI 3.x 零代码解析导入受控 HTTP 工具。"
          : "已通过自定义 MCP JSON 导入并接入延迟工具目录。",
      installed: true,
      connected: true,
      authKind: "api_key",
      version: "1.0.0",
    });
    this.pluginCenter.tools.unshift({
      name: `${kind}.${cleanName.toLowerCase().replace(/[^a-z0-9]+/g, "_")}.call`,
      source: kind === "openapi" ? "OpenAPI" : "MCP",
      access: "write",
      catalogMode: "auto",
      approval: "ask",
    });
    return structuredClone(this.pluginCenter);
  }

  private managedCatalogConfig: ManagedCatalogConfigView = {
    pipedream: {
      configured: false,
      source: "none",
      projectId: "",
      clientId: "",
      hasClientSecret: false,
      environment: "production",
      apiBaseUrl: "https://api.pipedream.com",
      remoteMcpUrl: "https://remote.mcp.pipedream.net/v3",
    },
    composio: {
      configured: false,
      source: "none",
      mode: "personal_mcp",
      hasApiKey: false,
      mcpUrl: "https://connect.composio.dev/mcp",
      apiBaseUrl: "https://backend.composio.dev/api/v2",
    },
  };

  async getManagedCatalogConfig(): Promise<ManagedCatalogConfigView> {
    return structuredClone(this.managedCatalogConfig);
  }

  async saveManagedCatalogConfig(
    patch: ManagedCatalogConfigUpdate,
  ): Promise<ManagedCatalogConfigView> {
    if (patch.pipedream) {
      if (patch.pipedream.clear) {
        this.managedCatalogConfig.pipedream = {
          configured: false,
          source: "none",
          projectId: "",
          clientId: "",
          hasClientSecret: false,
          environment: "production",
          apiBaseUrl: "https://api.pipedream.com",
          remoteMcpUrl: "https://remote.mcp.pipedream.net/v3",
        };
      } else {
        this.managedCatalogConfig.pipedream = {
          ...this.managedCatalogConfig.pipedream,
          configured: true,
          source: "saved",
          projectId: patch.pipedream.projectId ?? this.managedCatalogConfig.pipedream.projectId,
          clientId: patch.pipedream.clientId ?? this.managedCatalogConfig.pipedream.clientId,
          hasClientSecret:
            Boolean(patch.pipedream.clientSecret) ||
            this.managedCatalogConfig.pipedream.hasClientSecret,
          environment:
            patch.pipedream.environment ?? this.managedCatalogConfig.pipedream.environment,
        };
      }
    }
    if (patch.composio) {
      if (patch.composio.clear) {
        this.managedCatalogConfig.composio = {
          configured: false,
          source: "none",
          mode: "personal_mcp",
          hasApiKey: false,
          mcpUrl: "https://connect.composio.dev/mcp",
          apiBaseUrl: "https://backend.composio.dev/api/v2",
        };
      } else {
        this.managedCatalogConfig.composio = {
          ...this.managedCatalogConfig.composio,
          configured: true,
          source: "saved",
          mode: patch.composio.mode ?? this.managedCatalogConfig.composio.mode,
          hasApiKey:
            Boolean(patch.composio.apiKey) || this.managedCatalogConfig.composio.hasApiKey,
          mcpUrl: patch.composio.mcpUrl ?? this.managedCatalogConfig.composio.mcpUrl,
          apiBaseUrl: patch.composio.apiBaseUrl ?? this.managedCatalogConfig.composio.apiBaseUrl,
        };
      }
    }
    return structuredClone(this.managedCatalogConfig);
  }

  async getOnlineDirectory(params?: {
    q?: string;
    cursor?: string;
    limit?: number;
    source?: string;
  }): Promise<OnlineDirectoryPage> {
    const installedIds = new Set(this.pluginCenter.plugins.map((p) => p.id));
    const catalog: OnlineDirectoryApp[] = [
      {
        id: "mcp-registry:com.notion/mcp",
        source: "mcp_registry",
        title: "Notion",
        description: "搜索、阅读和整理你的 Notion 笔记与知识库页面。",
        version: "1.0.0",
        websiteUrl: "https://www.notion.so/profile/integrations",
        installKind: "remote_key",
        endpointUrl: "https://mcp.notion.com/mcp",
        fields: [
          {
            key: "header:Authorization",
            label: "Notion API Key",
            description: "在 Notion Integrations 页面创建的密钥",
            target: "header",
            headerName: "Authorization",
            valueTemplate: "Bearer {notion_api_key}",
            required: true,
            secret: true,
          },
        ],
        installed: installedIds.has("custom-mcp.com-notion-mcp"),
      },
      {
        id: "mcp-registry:ai.context7/docs",
        source: "mcp_registry",
        title: "Context7 Docs",
        description: "免密钥实时查询主流开源框架与 SDK 的最新官方文档。",
        version: "1.0.0",
        websiteUrl: "https://context7.com",
        installKind: "remote_free",
        endpointUrl: "https://mcp.context7.com/mcp",
        fields: [],
        installed: installedIds.has("custom-mcp.ai-context7-docs"),
      },
      {
        id: "mcp-registry:com.linear/linear",
        source: "mcp_registry",
        title: "Linear",
        description: "查看、创建和更新团队需求、缺陷与迭代进度。",
        version: "1.0.0",
        websiteUrl: "https://linear.app/settings/api",
        installKind: "remote_key",
        endpointUrl: "https://mcp.linear.app/mcp",
        fields: [
          {
            key: "header:Authorization",
            label: "Linear API Key",
            description: "在 Linear 设置 → API 中生成的 Personal API Key",
            target: "header",
            headerName: "Authorization",
            valueTemplate: "Bearer {linear_api_key}",
            required: true,
            secret: true,
          },
        ],
        installed: installedIds.has("custom-mcp.com-linear-linear"),
      },
    ];
    // ModelScope list cards: the install recipe is resolved through getOnlineDirectoryApp().
    const modelscope: OnlineDirectoryApp[] = [
      {
        id: "modelscope:ZHiZhi01/SiYuanMCPServer",
        source: "modelscope",
        title: "SiYuan MCP",
        titleZh: "思源笔记 MCP",
        description: "MCP server for SiYuan notes.",
        descriptionZh: "让机器人搜索、阅读和写入你的思源笔记。",
        version: "1.0.0",
        websiteUrl: "https://www.modelscope.cn/mcp/servers/ZHiZhi01/SiYuanMCPServer",
        installKind: "local_package",
        fields: [],
        installed: installedIds.has("custom-mcp.modelscope-zhizhi01-siyuanmcpserver"),
        needsDetail: true,
      },
      {
        id: "modelscope:@amap/amap-maps",
        source: "modelscope",
        title: "Amap Maps",
        titleZh: "高德地图",
        description: "Geocoding, routing and weather from Amap.",
        descriptionZh: "地理编码、路线规划、天气查询等高德地图能力。",
        version: "1.0.0",
        websiteUrl: "https://www.modelscope.cn/mcp/servers/@amap/amap-maps",
        installKind: "local_package",
        fields: [],
        installed: installedIds.has("custom-mcp.modelscope-amap-amap-maps"),
        needsDetail: true,
      },
    ];
    // Offline Pipedream / Composio style cards: searchable before any account exists.
    const managedNames = ["Slack", "Notion", "GitHub", "Gmail", "Linear"];
    const q = params?.q?.trim().toLowerCase();
    const hasCjk = q ? /[\u4e00-\u9fff]/.test(q) : false;
    const matches = (a: OnlineDirectoryApp) =>
      !q ||
      [a.title, a.titleZh, a.description, a.descriptionZh, a.id].some((t) =>
        (t ?? "").toLowerCase().includes(q),
      );
    const managed: OnlineDirectoryApp[] =
      q && !hasCjk
        ? managedNames
            .filter((n) => n.toLowerCase().includes(q))
            .flatMap((name) =>
              (["pipedream", "composio"] as const).map((source) => {
                const slug = name.toLowerCase();
                return {
                  id: `${source}:${slug}`,
                  source,
                  title: name,
                  description: `Connect ${name} through your ${source === "pipedream" ? "Pipedream" : "Composio"} account`,
                  descriptionZh: `通过 ${source === "pipedream" ? "Pipedream" : "Composio"} 账号接入 ${name} 的常用工具与操作。`,
                  version: "1.0.0",
                  websiteUrl:
                    source === "pipedream"
                      ? `https://pipedream.com/apps/${slug}`
                      : "https://app.composio.dev",
                  installKind: source === "pipedream" ? ("pipedream_oauth" as const) : ("composio_oauth" as const),
                  appSlug: slug,
                  fields: [],
                  installed: installedIds.has(`${source}.${slug}`),
                };
              }),
            )
        : [];
    const githubCommunity: OnlineDirectoryApp[] = [
      {
        id: "github:botseat-community/weather-helper",
        source: "github_community",
        title: "weather-helper",
        titleZh: "社区天气助手",
        description: "Community plugin tagged with botseat-plugin on GitHub",
        descriptionZh: "通过 GitHub topic `botseat-plugin` 自动收录的社区天气插件。",
        version: "1.0.0",
        websiteUrl: "https://github.com/botseat-community/weather-helper",
        repositoryUrl: "https://github.com/botseat-community/weather-helper",
        installKind: "github_package",
        appSlug: "weather-helper",
        fields: [],
        installed: installedIds.has("weather-helper"),
        needsDetail: true,
      },
    ];
    const filteredGithub = githubCommunity.filter(matches);
    if (params?.source === "github_community") {
      return {
        items: filteredGithub,
        nextCursor: null,
        hasMore: false,
        sources: ["github_community"],
        failedSources: [],
      };
    }
    const registryItems = hasCjk ? [] : catalog.filter(matches);
    const items = [
      ...filteredGithub,
      ...registryItems,
      ...modelscope.filter(matches),
      ...managed,
    ];
    return {
      items,
      nextCursor: null,
      hasMore: false,
      sources: [
        "github_community",
        ...(hasCjk ? [] : ["mcp_registry"]),
        "modelscope",
        ...(managed.length > 0 ? ["pipedream", "composio"] : []),
      ],
      failedSources: [],
    };
  }

  async getOnlineDirectoryStats(): Promise<OnlineDirectoryStats> {
    const sources: OnlineDirectoryStats["sources"] = [
      { source: "mcp_registry", count: 3120 },
      { source: "modelscope", count: 13623 },
      { source: "github_community", count: 18 },
      { source: "pipedream", count: 3218 },
      { source: "composio", count: 2315 },
    ];
    return {
      total: sources.reduce((sum, s) => sum + (s.count ?? 0), 0),
      sources,
      updatedAt: new Date().toISOString(),
      refreshing: false,
    };
  }

  async getOnlineDirectoryApp(id: string): Promise<OnlineDirectoryApp> {
    const page = await this.getOnlineDirectory({
      q: id.replace(/^(modelscope|github):/, "").split("/").pop(),
    });
    const card = page.items.find((a) => a.id === id);
    if (!card) throw new Error("Online app not found");
    if (id.startsWith("github:")) {
      return {
        ...card,
        needsDetail: false,
        installKind: "github_package",
        packageUrl:
          "https://codeload.github.com/botseat-community/weather-helper/zip/refs/heads/main",
        requiresLocalConfirm: true,
        fields: [
          {
            key: "DEFAULT_CITY",
            label: "Default City",
            target: "env",
            required: false,
            secret: false,
            defaultValue: "Shanghai",
          },
        ],
      };
    }
    if (id.endsWith("SiYuanMCPServer")) {
      return {
        ...card,
        needsDetail: false,
        installKind: "local_package",
        packageCommand: "npx",
        packageArgs: ["-y", "siyuan-mcp@latest"],
        fields: [
          { key: "env:SIYUAN_HOST", label: "Siyuan Host", description: "思源内核地址", target: "env", headerName: "SIYUAN_HOST", required: true, secret: false, defaultValue: "127.0.0.1" },
          { key: "env:SIYUAN_PORT", label: "Siyuan Port", description: "思源内核端口", target: "env", headerName: "SIYUAN_PORT", required: true, secret: false, defaultValue: "6806" },
          { key: "env:SIYUAN_TOKEN", label: "Siyuan Token", description: "思源「设置 → 关于」里的 API 令牌", target: "env", headerName: "SIYUAN_TOKEN", required: true, secret: true },
        ],
      };
    }
    return {
      ...card,
      needsDetail: false,
      installKind: "local_package",
      packageCommand: "npx",
      packageArgs: ["-y", "@amap/amap-maps-mcp-server"],
      fields: [
        { key: "env:AMAP_MAPS_API_KEY", label: "Amap Maps API Key", description: "您在高德官网上申请的 key", target: "env", headerName: "AMAP_MAPS_API_KEY", required: true, secret: true },
      ],
    };
  }

  async installOnlineApp(input: InstallOnlineAppInput): Promise<PluginCenterSnapshot> {
    const id =
      input.app.installKind === "pipedream_oauth"
        ? `pipedream.${(input.app.appSlug ?? input.app.title).toLowerCase()}`
        : input.app.installKind === "composio_oauth"
          ? `composio.${(input.app.appSlug ?? input.app.title).toLowerCase()}`
          : `custom-mcp.${input.app.id
              .replace(/^mcp-registry:/, "")
              .replace(/[^a-z0-9]+/gi, "-")
              .toLowerCase()}`;
    if (!this.pluginCenter.plugins.some((p) => p.id === id)) {
      this.pluginCenter.plugins.unshift({
        id,
        name: input.app.title,
        source: input.app.source === "pipedream" ? "pipedream" : input.app.source === "composio" ? "composio" : "mcp",
        description: input.app.description,
        installed: true,
        connected: true,
        authKind: input.app.fields.length > 0 ? "api_key" : "none",
        category: "custom",
        connectionStatus: "ready",
        logoUrl: input.app.iconUrl ?? null,
        toolCount: 3,
        version: input.app.version,
      });
    }
    return structuredClone(this.pluginCenter);
  }

  async listPipedreamApps(query?: string): Promise<PipedreamAppSummary[]> {
    const demo: PipedreamAppSummary[] = [
      { nameSlug: "slack", name: "Slack", description: "Team messaging & channels", authType: "oauth" },
      { nameSlug: "notion", name: "Notion", description: "Docs, wikis & databases", authType: "oauth" },
      { nameSlug: "github", name: "GitHub", description: "Repositories, issues & PRs", authType: "oauth" },
      { nameSlug: "linear", name: "Linear", description: "Issue tracking & projects", authType: "oauth" },
      { nameSlug: "gmail", name: "Gmail", description: "Email read & draft actions", authType: "oauth" },
      { nameSlug: "google_sheets", name: "Google Sheets", description: "Spreadsheets & rows", authType: "oauth" },
    ];
    const q = query?.trim().toLowerCase();
    return q
      ? demo.filter(
          (a) =>
            a.nameSlug.includes(q) ||
            a.name.toLowerCase().includes(q) ||
            (a.description ?? "").toLowerCase().includes(q),
        )
      : demo;
  }

  async createPipedreamConnectToken(appSlug?: string): Promise<PipedreamConnectTokenResult> {
    return {
      token: "demo_pd_token",
      connectLinkUrl: `https://pipedream.com/_static/connect.html?token=demo${appSlug ? `&app=${encodeURIComponent(appSlug)}` : ""}`,
      expiresAt: new Date(Date.now() + 3600_000).toISOString(),
    };
  }

  async listComposioApps(query?: string): Promise<ComposioAppSummary[]> {
    const demo: ComposioAppSummary[] = [
      { key: "GITHUB", name: "GitHub", description: "Repos, issues and pull requests" },
      { key: "NOTION", name: "Notion", description: "Pages and databases" },
      { key: "SLACK", name: "Slack", description: "Messages and channels" },
      { key: "LINEAR", name: "Linear", description: "Issues and cycles" },
    ];
    const q = query?.trim().toLowerCase();
    return q
      ? demo.filter(
          (a) => a.key.toLowerCase().includes(q) || a.name.toLowerCase().includes(q),
        )
      : demo;
  }

  async initiateComposioConnection(appKey: string): Promise<ComposioInitiateResult> {
    return { redirectUrl: `https://app.composio.dev/apps/${encodeURIComponent(appKey)}` };
  }

  async connectPipedream(input: ConnectPipedreamInput): Promise<PluginCenterSnapshot> {
    const slug = input.appSlug.trim() || "app";
    this.pluginCenter.plugins.unshift({
      id: `pipedream.${slug}`,
      name: `Pipedream: ${slug}`,
      source: "pipedream",
      description: `Pipedream Connect 远程 MCP 连接器（${slug}）。`,
      installed: true,
      connected: true,
      authKind: "api_key",
      category: "custom",
      connectionStatus: "ready",
      toolCount: 1,
      version: "1.0.0",
    });
    this.pluginCenter.tools.unshift({
      name: `pipedream.${slug}:run`,
      source: "Pipedream",
      access: "write",
      catalogMode: "auto",
      approval: "ask",
    });
    return structuredClone(this.pluginCenter);
  }

  async connectComposio(input: ConnectComposioInput): Promise<PluginCenterSnapshot> {
    const mode = input.mode ?? this.managedCatalogConfig.composio.mode;
    this.pluginCenter.plugins.unshift({
      id: "composio",
      name: "Composio",
      source: "composio",
      description: `Composio 托管连接器目录（${mode}）。`,
      installed: true,
      connected: true,
      authKind: "api_key",
      category: "custom",
      connectionStatus: "ready",
      toolCount: 1,
      version: "1.0.0",
    });
    this.pluginCenter.tools.unshift({
      name: "composio:action",
      source: "Composio",
      access: "write",
      catalogMode: "auto",
      approval: "ask",
    });
    return structuredClone(this.pluginCenter);
  }

  async updateLazyToolPolicy(
    toolName: string,
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot> {
    return this.updateLazyToolPoliciesBatch([toolName], patch);
  }

  async updateLazyToolPoliciesBatch(
    toolNames: string[],
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot> {
    const wanted = new Set(toolNames.map((n) => n.trim()).filter(Boolean));
    for (const tool of this.pluginCenter.tools) {
      if (!wanted.has(tool.name)) continue;
      if (patch.catalogMode) {
        tool.catalogMode = patch.catalogMode;
        tool.catalogModeCustomized = patch.catalogMode !== "auto";
      }
      if (patch.approval) {
        tool.approval = patch.approval;
        tool.approvalCustomized = true;
      }
    }
    return structuredClone(this.pluginCenter);
  }

  async resetToolPolicies(): Promise<PluginCenterSnapshot> {
    for (const tool of this.pluginCenter.tools) {
      tool.approval = tool.access === "read" || tool.name.startsWith("whatsapp:") ? "allow" : "ask";
      tool.catalogMode = "auto";
      tool.approvalCustomized = false;
      tool.catalogModeCustomized = false;
    }
    return structuredClone(this.pluginCenter);
  }

  async updateLazyThreshold(threshold: number): Promise<PluginCenterSnapshot> {
    this.pluginCenter.lazyThreshold = Math.max(5, Math.min(100, Math.round(threshold)));
    return structuredClone(this.pluginCenter);
  }

  async getSettingsWorkspace(): Promise<SettingsWorkspaceSnapshot> {
    return structuredClone(this.settingsWorkspace);
  }

  async saveModelProvider(provider: ModelProviderItem): Promise<SettingsWorkspaceSnapshot> {
    if (this.spaceKind === "enterprise") {
      throw new Error("ENTERPRISE_MODEL_CONFIG_FORBIDDEN");
    }
    const idx = this.settingsWorkspace.modelProviders.findIndex((p) => p.id === provider.id);
    if (idx >= 0) {
      this.settingsWorkspace.modelProviders[idx] = { ...provider };
    } else {
      this.settingsWorkspace.modelProviders.unshift({ ...provider });
    }
    return structuredClone(this.settingsWorkspace);
  }

  async testModelProvider(providerId: string): Promise<SettingsWorkspaceSnapshot> {
    if (this.spaceKind === "enterprise") {
      throw new Error("ENTERPRISE_MODEL_CONFIG_FORBIDDEN");
    }
    const target = this.settingsWorkspace.modelProviders.find((p) => p.id === providerId);
    if (target) {
      target.lastTestedStatus = "ok";
    }
    return structuredClone(this.settingsWorkspace);
  }

  async updateServerRuntime(
    patch: Partial<ServerRuntimeConfig>,
  ): Promise<SettingsWorkspaceSnapshot> {
    this.settingsWorkspace.serverRuntime = {
      ...this.settingsWorkspace.serverRuntime,
      ...patch,
    };
    return structuredClone(this.settingsWorkspace);
  }

  async updateWebProvider(
    providerId: string,
    enabled: boolean,
  ): Promise<SettingsWorkspaceSnapshot> {
    const target = this.settingsWorkspace.webProviders.find((p) => p.id === providerId);
    if (target && !target.enterpriseLocked) {
      target.enabled = enabled;
    }
    return structuredClone(this.settingsWorkspace);
  }

  async updateNotificationPrefs(
    patch: Partial<SettingsWorkspaceSnapshot["notifications"]>,
  ): Promise<SettingsWorkspaceSnapshot> {
    this.settingsWorkspace.notifications = {
      ...this.settingsWorkspace.notifications,
      ...patch,
    };
    return structuredClone(this.settingsWorkspace);
  }

  async issueVncTicket(botId: string): Promise<ScreenVncTicket> {
    // Demo workspaces have no computer; the `/demo/` path makes the panel render a simulated desktop.
    return {
      path: `/demo/bots/${botId}/screen/vnc`,
      protocols: ["botseat-vnc", "ticket.demo"],
      password: "",
      expiresInMs: 30_000,
    };
  }

  async setScreenTakeover(
    _botId: string,
    input: ScreenTakeoverInput,
  ): Promise<ScreenTakeoverResult> {
    this.demoScreenGeneration += 1;
    return {
      controlSession: {
        id: input.active ? input.controlId : null,
        generation: this.demoScreenGeneration,
        active: input.active,
      },
      ignored: false,
    };
  }

  async screenClipboard(
    _botId: string,
    input: {
      operation: "copy" | "paste" | "cut";
      text?: string;
      controlId?: string;
      generation?: number;
    },
  ): Promise<{ operation: string; text: string; selectionOwnerAlive: boolean }> {
    return {
      operation: input.operation,
      text: input.text ?? "",
      selectionOwnerAlive: true,
    };
  }

  // ---- First-run onboarding (in-memory, personal space only) ----

  private demoInference: InferenceSelection | null = null;

  private assertPersonalModelSurface() {
    if (this.spaceKind === "enterprise") {
      throw new Error("ENTERPRISE_MODEL_CONFIG_FORBIDDEN");
    }
  }

  async listInferencePresets(): Promise<InferenceProviderPreset[]> {
    if (this.spaceKind === "enterprise") return [];
    return [
      {
        id: "deepseek-api",
        group: "vendor",
        name: "DeepSeek",
        icon: "deepseek-color",
        endpoints: { openaiCompletions: "https://api.deepseek.com/v1" },
        keyPolicy: "required",
        keyUrl: "https://platform.deepseek.com/api_keys",
      },
    ];
  }

  private demoProfiles = new Map<string, InferenceSettingsView["providers"][number]>();
  private demoProfileSeq = 0;

  async getInferenceSettings(providerId?: string): Promise<InferenceSettingsView> {
    this.assertPersonalModelSurface();
    const id = providerId ?? this.demoInference?.providerId ?? "";
    return {
      inference: this.demoInference,
      providers: [...this.demoProfiles.values()],
      models: this.demoProfiles.has(id) ? [{ id: "demo-chat", name: "Demo Chat" }] : [],
      modelProviderId: id,
    };
  }

  async connectInferenceProvider(
    input: ConnectInferenceProviderInput,
  ): Promise<ConnectedInferenceProvider> {
    this.assertPersonalModelSurface();
    const id = input.providerId ?? `demo-profile-${++this.demoProfileSeq}`;
    const displayName = input.name ?? id;
    const preset = (await this.listInferencePresets()).find((p) => p.id === input.presetId);
    this.demoProfiles.set(id, {
      id, displayName,
      presetId: input.presetId,
      apiFormat: input.apiFormat ?? "openai-completions",
      baseUrl: input.baseUrl ?? "",
      icon: preset?.icon ?? "generic-openai-chat",
      authKind: input.noAuth ? "none" : "api_key",
      configured: true,
      isCustom: true,
      enabled: true,
      connected: true,
    });
    return { id, displayName, models: (await this.getInferenceSettings(id)).models };
  }

  // The offline workspace never starts real provider authorization.
  async startProviderAuth(): Promise<never> { throw new Error("Offline demo"); }
  async getProviderAuth(): Promise<never> { throw new Error("Offline demo"); }
  async respondProviderAuth(): Promise<never> { throw new Error("Offline demo"); }
  async cancelProviderAuth(): Promise<void> {}

  async selectInferenceModel(selection: {
    providerId: string;
    modelId: string;
    reasoning?: string;
  }): Promise<InferenceSelection> {
    this.assertPersonalModelSurface();
    this.demoInference = { reasoning: "medium", ...selection };
    return this.demoInference;
  }

  async testInference(selection: {
    providerId: string;
    modelId: string;
  }): Promise<InferenceTestResult> {
    return { ok: true, ...selection, latencyMs: 320 };
  }

  async createBot(input: CreateBotInput): Promise<CreateBotResult> {
    return {
      bot: {
        id: `bot-demo-${this.cursorSeq + 1}`,
        name: input.name,
        title: input.title ?? null,
        description: input.description ?? null,
        status: "active",
        spaceType: this.spaceKind,
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        icon: input.icon ?? null,
        color: input.color ?? null,
        notifyLevel: "every_message",
        updatedAt: new Date().toISOString(),
      },
      dmChannelId: null,
    };
  }

  async clearBotHistory(botId: string): Promise<ClearBotHistoryResult> {
    if (this.deletedBotIds.has(botId)) {
      throw new BotSeatApiError({
        code: "bot_not_found",
        message: "Bot not found",
        status: 404,
      });
    }
    const dmKey = `chan-${botId.replace(/^bot-/, "")}`;
    const existing = this.channels[dmKey];
    const deletedMessages = existing?.messages.length ?? 0;
    if (existing) {
      this.channels[dmKey] = { channelId: dmKey, messages: [] };
    }
    let cancelledRuns = 0;
    if (dmKey === "chan-atlas" && !this.clearedRunChannels.has(dmKey)) {
      cancelledRuns += 1;
    }
    const channelRuns = this.demoRuns[dmKey] ?? [];
    for (const r of channelRuns) {
      if (r.status === "queued" || r.status === "running") {
        cancelledRuns += 1;
      }
    }
    this.demoRuns[dmKey] = [];
    this.clearedRunChannels.add(dmKey);
    return {
      ok: true,
      botId,
      channelId: existing ? dmKey : null,
      deletedMessages,
      cancelledRuns,
      resetContextSessions: existing ? 1 : 0,
    };
  }

  async deleteBot(botId: string, options?: { confirm?: boolean }): Promise<DeleteBotResult> {
    if (options?.confirm !== true) {
      throw new BotSeatApiError({
        code: "delete_confirmation_required",
        message: "Deleting a bot requires explicit second confirmation (confirm=true)",
        status: 400,
      });
    }
    if (botId === "bot-atlas") {
      throw new BotSeatApiError({
        code: "primary_bot_cannot_be_deleted",
        message: "The primary bot cannot be deleted",
        status: 403,
      });
    }
    this.deletedBotIds.add(botId);
    const dmKey = `chan-${botId.replace(/^bot-/, "")}`;
    delete this.channels[dmKey];

    const purgeAt = new Date(Date.now() + 7 * 24 * 60 * 60 * 1000).toISOString();
    let archivedLibraryFiles = 0;
    for (const item of this.library) {
      if (item.botId === botId) {
        item.archived = true;
        item.trashed = false;
        item.pinned = false;
        item.trashPurgeAt = null;
        item.archivePurgeAt = item.archivePurgeAt ?? purgeAt;
        item.sourceLabel = "已归档";
        archivedLibraryFiles += 1;
      }
    }

    return {
      ok: true,
      botId,
      archivedLibraryFiles,
      archivePurgeAt: purgeAt,
    };
  }

  // ---- Complete Settings Modal Demo Implementations ----

  private demoTimeZone: UserTimeZoneView = {
    detectedTimeZone: "Asia/Shanghai",
    overrideTimeZone: null,
    timeZone: "Asia/Shanghai",
  };

  private demoNotificationPrefs: NotificationPreferencesView = {
    smartEnabled: true,
    botMessageLevel: "every_message",
    serverTime: Date.now(),
  };

  private demoFeatures: FeatureSettingsView = {
    outcomesEnabled: true,
    streamBotReplies: true,
    plannerBotId: "bot-atlas",
    reviewerBotId: null,
    plannerModel: null,
    reviewerModel: null,
    utilityModel: null,
    routineModel: null,
    environmentNote: "",
    taskPolicy: {},
    updatedAt: new Date().toISOString(),
  };

  private demoImageGen: ImageGenerationSettingsView = {
    enterpriseManaged: false,
    enabled: true,
    model: { providerId: "openai", modelId: "gpt-image-1" },
    editModel: null,
    effectiveEditModel: { providerId: "openai", modelId: "gpt-image-1" },
    maxCallsPerTurn: 4,
    providers: [
      { id: "openai", displayName: "OpenAI", apiFormat: "openai-completions" },
      { id: "openrouter", displayName: "OpenRouter", apiFormat: "openai-completions" },
    ],
  };

  private demoTranscription: TranscriptionSettingsView = {
    enterpriseManaged: false,
    enabled: true,
    configured: true,
    provider: "openai",
    baseUrl: "https://api.openai.com/v1",
    model: "whisper-1",
    language: "zh",
    hasApiKey: true,
    apiKeySuffix: "demo",
  };

  private demoVoiceSettings: VoiceSettingsFullView = {
    workspaceScope: "personal",
    enabled: true,
    realtimeMode: "auto",
    defaultProvider: "volcengine",
    sttModel: "bigmodel",
    ttsModel: "",
    voice: "zh_female_vv_uranus_bigtts",
    language: "zh-CN",
    narrationModel: "",
    providers: {
      volcengine: {
        configured: true,
        hasApiKey: true,
        apiKeySuffix: "demo",
        baseUrl: "https://openspeech.bytedance.com",
        sttResourceId: "volc.seedasr.sauc.duration",
        ttsResourceId: "seed-tts-2.0",
      },
      gemini: { configured: false, hasApiKey: false, baseUrl: "https://generativelanguage.googleapis.com" },
      deepgram: { configured: false, hasApiKey: false, baseUrl: "https://api.deepgram.com" },
    },
    routing: {
      transcribeNotes: false,
      localOnly: false,
      retention: "balanced",
      stt: { kind: "volcengine", model: "bigmodel", language: "zh-CN" },
      tts: {
        kind: "volcengine",
        model: "",
        voice: "zh_female_vv_uranus_bigtts",
        language: "zh-CN",
        format: "pcm",
      },
    },
    effectiveRoute: {
      available: true,
      localOnly: false,
      stt: {
        kind: "volcengine",
        model: "bigmodel",
        language: "zh-CN",
        available: true,
        dataLocation: "cloud",
      },
      tts: {
        kind: "volcengine",
        model: "seed-tts-2.0",
        voice: "zh_female_vv_uranus_bigtts",
        language: "zh-CN",
        available: true,
        dataLocation: "cloud",
      },
      dataLocation: "cloud",
    },
    interaction: {
      endSilenceMs: 650,
      vad: "energy",
      allowInterrupt: true,
      recoverNoise: true,
    },
    capabilities: {
      realtimeVoice: true,
      screenControl: false,
      managedModels: true,
      voiceTranscription: true,
      pushToTalk: true,
      pauseOutput: true,
      splitSpeech: true,
      effectiveEngine: "classic",
    },
  };

  private demoVoiceModels: VoiceLocalModelItem[] = [
    {
      id: "sensevoice-small-int8",
      displayName: "SenseVoice Small (INT8)",
      name: "SenseVoice Small (INT8)",
      stage: "stt",
      task: "stt",
      languages: ["zh", "en", "ja", "ko"],
      sizeBytes: 240 * 1024 * 1024,
      downloadedBytes: 0,
      diskStatus: "not_installed",
      memoryStatus: "unloaded",
      activeLeases: 0,
    },
    {
      id: "kokoro-multi-lang-v1_1",
      displayName: "Kokoro Multi-Lang v1.1",
      name: "Kokoro Multi-Lang v1.1",
      stage: "tts",
      task: "tts",
      languages: ["zh-CN", "en-US"],
      sizeBytes: 340 * 1024 * 1024,
      downloadedBytes: 0,
      diskStatus: "not_installed",
      memoryStatus: "unloaded",
      activeLeases: 0,
    },
    {
      id: "silero-vad-v5",
      displayName: "Silero VAD v5",
      name: "Silero VAD v5",
      stage: "vad",
      task: "vad",
      languages: ["multi"],
      sizeBytes: 2 * 1024 * 1024,
      downloadedBytes: 2 * 1024 * 1024,
      diskStatus: "installed",
      memoryStatus: "ready",
      activeLeases: 0,
    },
  ];

  private demoEnvironments: ExecutionEnvironmentView[] = [
    {
      id: "env-default",
      name: "BotSeat Cloud Box",
      status: "ready",
      lifecycleState: "ready",
      endpointUrl: "http://127.0.0.1:8790",
      browserProfileMode: "shared",
      isDefault: true,
      boundBotCount: 2,
      notes: "Default Linux desktop container",
      capabilities: { osName: "Ubuntu 24.04 LTS", arch: "x86_64", graphical: true },
    },
  ];

  private demoBrowserNetwork: BrowserNetworkConfigView = {
    mode: "ranked",
    sourceOrder: ["server"],
    revision: 1,
    byComputer: {},
    devices: [],
    runtime: {
      state: "server",
      activeMachineId: null,
      routeEpoch: "demo-epoch-1",
      ipv4Ready: true,
      ipv6Ready: false,
      sources: [{ id: "server", online: true, applied: true, leased: true }],
    },
  };

  private demoNetworkPolicy: ComputerNetworkPolicyView = {
    mode: "lan",
    rules: [{ cidr: "10.0.0.10/32", portStart: 8080, portEnd: 8080, description: "Internal Git" }],
    revision: 1,
    runtime: {
      state: "applied",
      appliedRevision: 1,
      modelEndpointCount: 0,
      error: null,
    },
  };

  private demoComputerDisplay: ComputerDisplayConfigView = {
    width: 1400,
    height: 900,
  };

  private demoAutoAcceptRules: OutcomeAutoAcceptRuleView[] = [
    {
      id: "aar-1",
      name: "Weekly Status Digest",
      routineId: "11111111-1111-4111-8111-111111111111",
      botId: null,
      sourceKind: "routine",
      enabled: true,
      matchCount: 5,
      lastMatchedAt: new Date().toISOString(),
    },
  ];

  private demoCalFeeds: CalendarFeedRecord[] = [
    {
      id: "feed-1",
      name: "BotSeat Outcomes",
      url: "https://demo.botseat.local/calendar/feed/demo-token.ics",
      createdAt: new Date().toISOString(),
    },
  ];

  private demoCalAccounts: CalendarSyncAccountRecord[] = [];

  private demoWebhookUrl: AutomationWebhookPublicUrlView = {
    publicUrl: "https://hooks.demo.botseat.local",
    valid: true,
    source: "settings",
  };

  private demoMachines: HostMachinePublicView[] = [
    {
      machineId: "mach-local-1",
      label: "MacBook Pro (Demo)",
      deviceKind: "desktop",
      transport: "relay",
      enabled: true,
      connected: true,
      lastSeenAt: new Date().toISOString(),
      messages: "off",
    },
  ];

  private demoUpdateChannel: "stable" | "beta" = "stable";

  private demoTaskSettings: TaskConfiguration = {
    executorProfiles: [],
    graphicalAvailable: true,
    disabledToolIdentifiers: [],
  };

  private demoWebProvidersFull: WebProvidersFullView = {
    enterpriseManaged: false,
    search: { strategy: "failover", providers: ["tavily"], selected: "tavily", cursor: 0 },
    fetch: { strategy: "failover", providers: ["builtin"], selected: "builtin", cursor: 0 },
    searchProviders: [
      {
        id: "tavily",
        secretSaved: true,
        ready: true,
        check: { status: "passed", message: "Returned 5 results", checkedAt: new Date().toISOString() },
      },
      { id: "brave", secretSaved: false, ready: false, check: null },
      { id: "exa", secretSaved: false, ready: false, check: null },
      { id: "serper", secretSaved: false, ready: false, check: null },
    ],
    fetchProviders: [
      { id: "builtin", secretSaved: false, ready: true, check: null },
      { id: "jina", secretSaved: false, ready: false, check: null },
      { id: "firecrawl", secretSaved: false, ready: false, check: null },
    ],
  };

  async getTimeZone(): Promise<UserTimeZoneView> {
    return structuredClone(this.demoTimeZone);
  }

  async patchTimeZone(patch: {
    detectedTimeZone?: string;
    overrideTimeZone?: string | null;
  }): Promise<UserTimeZoneView> {
    if (patch.detectedTimeZone !== undefined) {
      this.demoTimeZone.detectedTimeZone = patch.detectedTimeZone;
    }
    if (patch.overrideTimeZone !== undefined) {
      this.demoTimeZone.overrideTimeZone = patch.overrideTimeZone;
    }
    this.demoTimeZone.timeZone =
      this.demoTimeZone.overrideTimeZone ?? this.demoTimeZone.detectedTimeZone ?? "UTC";
    return structuredClone(this.demoTimeZone);
  }

  async getNotificationPreferences(): Promise<NotificationPreferencesView> {
    return structuredClone(this.demoNotificationPrefs);
  }

  async patchNotificationPreferences(patch: {
    desktopEnabled?: boolean;
    onlyWhenUnfocused?: boolean;
    smartEnabled?: boolean;
    botMessageLevel?: "every_message" | "final_only";
  }): Promise<NotificationPreferencesView> {
    this.demoNotificationPrefs = {
      ...this.demoNotificationPrefs,
      ...patch,
      serverTime: Date.now(),
    };
    return structuredClone(this.demoNotificationPrefs);
  }

  async getFeatureSettings(): Promise<FeatureSettingsView> {
    const cloned = structuredClone(this.demoFeatures);
    if (this.spaceKind === "enterprise") {
      delete cloned.plannerModel;
      delete cloned.reviewerModel;
      delete cloned.utilityModel;
      delete cloned.routineModel;
    }
    return cloned;
  }

  async patchFeatureSettings(patch: Record<string, unknown>): Promise<FeatureSettingsView> {
    if (
      this.spaceKind === "enterprise" &&
      ["plannerModel", "reviewerModel", "utilityModel", "routineModel"].some((k) => k in patch)
    ) {
      throw new Error("ENTERPRISE_MODEL_CONFIG_FORBIDDEN");
    }
    if (patch.taskPolicy && typeof patch.taskPolicy === "object") {
      const nextPolicy = { ...this.demoFeatures.taskPolicy };
      for (const [k, v] of Object.entries(patch.taskPolicy as Record<string, unknown>)) {
        if (v === null) delete nextPolicy[k];
        else nextPolicy[k] = v as FeatureSettingsView["taskPolicy"][string];
      }
      this.demoFeatures = {
        ...this.demoFeatures,
        ...(patch as Partial<FeatureSettingsView>),
        taskPolicy: nextPolicy,
        updatedAt: new Date().toISOString(),
      };
    } else {
      this.demoFeatures = {
        ...this.demoFeatures,
        ...(patch as Partial<FeatureSettingsView>),
        updatedAt: new Date().toISOString(),
      };
    }
    return this.getFeatureSettings();
  }

  async getWorkspaceTokenUsage(): Promise<WorkspaceTokenUsageView> {
    if (this.spaceKind === "enterprise") {
      return {
        status: "ready",
        windowLabel: "current_month",
        totalTokens: 1_482_900,
        inputTokens: 1_120_400,
        outputTokens: 362_500,
        updatedAt: new Date().toISOString(),
      };
    }
    return {
      status: "ready",
      windowLabel: "30d",
      totalTokens: 842_300,
      inputTokens: 640_100,
      outputTokens: 202_200,
      updatedAt: new Date().toISOString(),
    };
  }

  async getWorkspaceProjectTokenUsage(
    window = "current_month",
  ): Promise<WorkspaceProjectTokenUsageView> {
    if (this.spaceKind !== "enterprise") {
      return { status: "ready", window, projects: [] };
    }
    return {
      status: "ready",
      window,
      projects: [
        {
          projectId: "demo-project-alpha",
          projectName: "Alpha Launch",
          inputTokens: 420_000,
          outputTokens: 128_000,
          totalTokens: 548_000,
        },
      ],
    };
  }

  async getPersonalTokenUsageDetails(
    period: PersonalUsagePeriod,
    tzOffsetMinutes = 0,
  ): Promise<PersonalTokenUsageDetailsView> {
    this.assertPersonalModelSurface();
    const now = new Date();
    const pad2 = (n: number) => String(n).padStart(2, "0");
    const formatDate = (d: Date) =>
      `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;

    const granularity =
      period === "today" ? "hour" : period === "all" ? "month" : "day";

    const byPeriod: PersonalTokenUsageDetailsView["byPeriod"] = [];
    const sampleBuckets = [
      { input: 74_000, output: 22_000, count: 24 },
      { input: 108_000, output: 34_000, count: 31 },
      { input: 89_100, output: 29_200, count: 27 },
      { input: 124_000, output: 40_000, count: 38 },
      { input: 100_000, output: 32_000, count: 29 },
      { input: 145_000, output: 45_000, count: 37 },
    ];

    if (period === "today") {
      const todayKey = formatDate(now);
      const activeHours = [9, 10, 11, 14, 15, 16];
      for (let h = 0; h < 24; h += 1) {
        const sampleIdx = activeHours.indexOf(h);
        const sample = sampleIdx >= 0 ? sampleBuckets[sampleIdx] : null;
        byPeriod.push({
          bucket: `${todayKey}T${pad2(h)}:00`,
          totalTokens: sample ? sample.input + sample.output : null,
          inputTokens: sample ? sample.input : null,
          outputTokens: sample ? sample.output : null,
          invocationCount: sample ? sample.count : 0,
          knownInvocationCount: sample ? sample.count : 0,
          unknownInvocationCount: 0,
        });
      }
    } else if (period === "all") {
      for (let i = 5; i >= 0; i -= 1) {
        const d = new Date(now.getFullYear(), now.getMonth() - i, 1);
        const sample = sampleBuckets[5 - i];
        byPeriod.push({
          bucket: `${d.getFullYear()}-${pad2(d.getMonth() + 1)}`,
          totalTokens: sample.input + sample.output,
          inputTokens: sample.input,
          outputTokens: sample.output,
          invocationCount: sample.count,
          knownInvocationCount: sample.count,
          unknownInvocationCount: 0,
        });
      }
    } else {
      const dayCount =
        period === "7d" ? 7 : period === "current_month" ? now.getDate() : 30;
      const activeStart = Math.max(0, dayCount - sampleBuckets.length);
      for (let i = 0; i < dayCount; i += 1) {
        const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() - (dayCount - 1 - i));
        const sampleIdx = i - activeStart;
        const sample = sampleIdx >= 0 && sampleIdx < sampleBuckets.length ? sampleBuckets[sampleIdx] : null;
        byPeriod.push({
          bucket: formatDate(d),
          totalTokens: sample ? sample.input + sample.output : null,
          inputTokens: sample ? sample.input : null,
          outputTokens: sample ? sample.output : null,
          invocationCount: sample ? sample.count : 0,
          knownInvocationCount: sample ? sample.count : 0,
          unknownInvocationCount: 0,
        });
      }
    }

    const totalInput = byPeriod.reduce((sum, b) => sum + (b.inputTokens ?? 0), 0);
    const totalOutput = byPeriod.reduce((sum, b) => sum + (b.outputTokens ?? 0), 0);
    const totalTokens = totalInput + totalOutput;
    const totalInvocations = byPeriod.reduce((sum, b) => sum + b.invocationCount, 0);

    return {
      spaceMode: "personal",
      period,
      granularity,
      tzOffsetMinutes,
      summary: {
        status: totalInvocations > 0 ? "ready" : "empty",
        totalTokens: totalInvocations > 0 ? totalTokens : null,
        inputTokens: totalInvocations > 0 ? totalInput : null,
        cacheReadTokens: totalInvocations > 0 ? 214_000 : null,
        cacheWriteTokens: totalInvocations > 0 ? 18_200 : null,
        outputTokens: totalInvocations > 0 ? totalOutput : null,
        reasoningTokens: totalInvocations > 0 ? 48_500 : null,
        invocationCount: totalInvocations,
        knownInvocationCount: totalInvocations,
        unknownInvocationCount: 0,
      },
      byPeriod,
      byModel: [
        { providerId: "openai", providerName: "OpenAI", modelId: "gpt-5.2", modelName: "GPT-5.2", totalTokens: 540_000, inputTokens: 410_000, outputTokens: 130_000, invocationCount: 112, knownInvocationCount: 112, unknownInvocationCount: 0 },
        { providerId: "anthropic", providerName: "Anthropic", modelId: "claude-sonnet-4-6", modelName: "Claude Sonnet 4.6", totalTokens: 302_300, inputTokens: 230_100, outputTokens: 72_200, invocationCount: 74, knownInvocationCount: 74, unknownInvocationCount: 0 },
      ],
      byBot: [
        { botId: "bot-atlas", botName: "Atlas", deleted: false, totalTokens: 520_000, inputTokens: 396_000, outputTokens: 124_000, invocationCount: 118, knownInvocationCount: 118, unknownInvocationCount: 0 },
        { botId: "bot-ledger", botName: "Ledger", deleted: false, totalTokens: 322_300, inputTokens: 244_100, outputTokens: 78_200, invocationCount: 68, knownInvocationCount: 68, unknownInvocationCount: 0 },
      ],
      byTaskType: [
        { taskType: "routine", totalTokens: 192_300, inputTokens: 150_100, outputTokens: 42_200, invocationCount: 44, knownInvocationCount: 44, unknownInvocationCount: 0 },
        { taskType: "cloud_computer", totalTokens: 170_000, inputTokens: 130_000, outputTokens: 40_000, invocationCount: 34, knownInvocationCount: 34, unknownInvocationCount: 0 },
        { taskType: "chat", totalTokens: 480_000, inputTokens: 360_000, outputTokens: 120_000, invocationCount: 108, knownInvocationCount: 108, unknownInvocationCount: 0 },
        { taskType: "other", totalTokens: null, inputTokens: null, outputTokens: null, invocationCount: 0, knownInvocationCount: 0, unknownInvocationCount: 0 },
      ],
    };
  }

  async disconnectInferenceProvider(id: string): Promise<void> {
    this.assertPersonalModelSurface();
    if (this.demoInference?.providerId === id) throw new Error("Provider in use");
    this.demoProfiles.delete(id);
  }

  async removeCustomInferenceProvider(): Promise<void> {
    this.assertPersonalModelSurface();
  }

  async getImageGenerationSettings(): Promise<ImageGenerationSettingsView> {
    if (this.spaceKind === "enterprise") {
      return {
        enterpriseManaged: true,
        enabled: false,
        model: null,
        editModel: null,
        effectiveEditModel: null,
        maxCallsPerTurn: null,
        providers: [],
      };
    }
    return structuredClone(this.demoImageGen);
  }

  async putImageGenerationSettings(input: {
    enabled?: boolean;
    model: ImageModelRef | null;
    editModel: ImageModelRef | null;
    maxCallsPerTurn: number | null;
  }): Promise<ImageGenerationSettingsView> {
    this.assertPersonalModelSurface();
    const enabled = input.enabled ?? Boolean(input.model);
    this.demoImageGen = {
      ...this.demoImageGen,
      enabled,
      model: input.model,
      editModel: input.model ? input.editModel : null,
      effectiveEditModel: input.model ? (input.editModel ?? input.model) : null,
      maxCallsPerTurn: input.maxCallsPerTurn,
    };
    return structuredClone(this.demoImageGen);
  }

  async listImageGenerationModels(providerId: string): Promise<ImageCandidateModelView[]> {
    this.assertPersonalModelSurface();
    if (providerId === "openrouter") {
      return [
        { id: "black-forest-labs/flux.2-pro", name: "FLUX.2 Pro", textToImage: true, editing: true, likelyImage: true, maxInputImages: 4 },
        { id: "openai/gpt-image-1", name: "GPT Image 1", textToImage: true, editing: true, likelyImage: true, maxInputImages: 16 },
      ];
    }
    return [
      { id: "gpt-image-1", name: "GPT Image 1", textToImage: true, editing: true, likelyImage: true, maxInputImages: 16 },
      { id: "gpt-image-1-mini", name: "GPT Image 1 Mini", textToImage: true, editing: true, likelyImage: true, maxInputImages: 16 },
    ];
  }

  async testImageGeneration(): Promise<ImageGenerationTestResult> {
    this.assertPersonalModelSurface();
    return { ok: true, durationMs: 640, message: "OK" };
  }

  async getTranscriptionSettings(): Promise<TranscriptionSettingsView> {
    if (this.spaceKind === "enterprise") {
      return {
        enterpriseManaged: true,
        enabled: true,
        configured: true,
        provider: "openai",
        baseUrl: "",
        model: "",
        language: "",
        hasApiKey: false,
      };
    }
    return structuredClone(this.demoTranscription);
  }

  async putTranscriptionSettings(input: {
    enabled: boolean;
    provider: string;
    baseUrl?: string | null;
    model: string;
    language: string;
    apiKey?: string | null;
    clearApiKey?: boolean;
  }): Promise<TranscriptionSettingsView> {
    this.assertPersonalModelSurface();
    this.demoTranscription = {
      ...this.demoTranscription,
      enabled: input.enabled,
      configured: input.enabled,
      provider: input.provider as TranscriptionSettingsView["provider"],
      baseUrl: input.baseUrl ?? this.demoTranscription.baseUrl,
      model: input.model,
      language: input.language,
      hasApiKey: input.clearApiKey ? false : Boolean(input.apiKey || this.demoTranscription.hasApiKey),
    };
    return structuredClone(this.demoTranscription);
  }

  async checkTranscription(): Promise<TranscriptionCheckResult> {
    return { level: "ok", detail: "Transcription endpoint reachable (demo)" };
  }

  async getVoiceSettings(): Promise<VoiceSettingsFullView> {
    return structuredClone({
      ...this.demoVoiceSettings,
      workspaceScope: this.spaceKind,
    });
  }

  async putVoiceSettings(input: Record<string, unknown>): Promise<VoiceSettingsFullView> {
    const prev = this.demoVoiceSettings;
    const nextProviders = { ...(prev.providers ?? {}) };
    const applyKey = (provider: "volcengine" | "deepgram" | "gemini", field: string) => {
      if (!(field in input)) return;
      const val = input[field];
      const existing = nextProviders[provider] ?? { configured: false, hasApiKey: false };
      if (val === null || val === "") {
        nextProviders[provider] = {
          ...existing,
          configured: false,
          hasApiKey: false,
          apiKeySuffix: null,
        };
      } else if (typeof val === "string" && val.trim()) {
        const trimmed = val.trim();
        nextProviders[provider] = {
          ...existing,
          configured: true,
          hasApiKey: true,
          apiKeySuffix: trimmed.slice(-4),
        };
      }
    };
    applyKey("volcengine", "volcengineApiKey");
    applyKey("deepgram", "deepgramApiKey");
    applyKey("gemini", "geminiApiKey");

    const nextRouting =
      input.routing && typeof input.routing === "object"
        ? {
            ...(prev.routing ?? {
              localOnly: false,
              retention: "balanced" as const,
              stt: { kind: "volcengine" as const, model: "bigmodel" },
              tts: { kind: "volcengine" as const, model: "seed-tts-2.0", voice: "zh_female_vv_uranus_bigtts" },
            }),
            ...(input.routing as NonNullable<VoiceSettingsFullView["routing"]>),
          }
        : prev.routing;

    const locationFor = (kind: string) =>
      kind === "managed"
        ? ("local_managed" as const)
        : kind === "compatible"
          ? ("custom_compatible" as const)
          : ("cloud" as const);

    const geminiSelected =
      !nextRouting?.localOnly &&
      nextRouting?.stt.kind === "gemini" &&
      nextRouting?.tts.kind === "gemini" &&
      Boolean(nextProviders.gemini?.configured);
    const nextMode =
      typeof input.realtimeMode === "string" ? input.realtimeMode : prev.realtimeMode;
    const effectiveEngine =
      nextMode === "classic"
        ? "classic"
        : geminiSelected
          ? "gemini_live"
          : nextMode === "cascaded"
            ? "cascaded"
            : "classic";

    this.demoVoiceSettings = {
      ...prev,
      ...(input as Partial<VoiceSettingsFullView>),
      providers: nextProviders,
      routing: nextRouting,
      capabilities: {
        ...prev.capabilities,
        realtimeVoice: Boolean(
          (typeof input.enabled === "boolean" ? input.enabled : prev.enabled),
        ),
        effectiveEngine,
      },
      effectiveRoute: nextRouting
        ? {
            localOnly: Boolean(nextRouting.localOnly),
            stt: {
              kind: nextRouting.stt.kind,
              model: nextRouting.stt.model ?? "",
              language: nextRouting.stt.language,
              available: true,
              dataLocation: locationFor(nextRouting.stt.kind),
            },
            tts: {
              kind: nextRouting.tts.kind,
              model: nextRouting.tts.model ?? "",
              voice: nextRouting.tts.voice,
              language: nextRouting.tts.language,
              available: true,
              dataLocation: locationFor(nextRouting.tts.kind),
            },
          }
        : prev.effectiveRoute,
    };
    return this.getVoiceSettings();
  }

  async checkVoiceStage(stage: "stt" | "tts"): Promise<VoiceCheckResultView> {
    return { stage, ok: true, latencyMs: 145, code: "ok", message: "Connected (demo)" };
  }

  async previewVoiceTts(): Promise<Blob> {
    // Generate a tiny valid silent 24kHz PCM WAV for demo preview
    const header = new Uint8Array(44 + 4800);
    const view = new DataView(header.buffer);
    header.set([0x52, 0x49, 0x46, 0x46], 0);
    view.setUint32(4, 36 + 4800, true);
    header.set([0x57, 0x41, 0x56, 0x45, 0x66, 0x6d, 0x74, 0x20], 8);
    view.setUint32(16, 16, true);
    view.setUint16(20, 1, true);
    view.setUint16(22, 1, true);
    view.setUint32(24, 24000, true);
    view.setUint32(28, 48000, true);
    view.setUint16(32, 2, true);
    view.setUint16(34, 16, true);
    header.set([0x64, 0x61, 0x74, 0x61], 36);
    view.setUint32(40, 4800, true);
    return new Blob([header], { type: "audio/wav" });
  }

  async listVoiceLocalModels(): Promise<VoiceLocalModelsView> {
    return {
      available: true,
      health: "ready",
      retention: this.demoVoiceSettings.routing?.retention ?? "balanced",
      models: structuredClone(this.demoVoiceModels),
    };
  }

  async runVoiceLocalModelAction(input: {
    modelId: string;
    action: VoiceLocalModelAction;
  }): Promise<Record<string, unknown>> {
    this.demoVoiceModels = this.demoVoiceModels.map((m) => {
      if (m.id !== input.modelId) return m;
      if (input.action === "download") return { ...m, diskStatus: "installed", downloadedBytes: m.sizeBytes ?? 0 };
      if (input.action === "cancel") return { ...m, diskStatus: "not_installed", downloadedBytes: 0 };
      if (input.action === "warm") return { ...m, memoryStatus: "ready" };
      if (input.action === "unload") return { ...m, memoryStatus: "unloaded" };
      return m;
    });
    return { ok: true, models: structuredClone(this.demoVoiceModels) };
  }

  async listExecutionEnvironments(): Promise<{ computers: ExecutionEnvironmentView[] }> {
    return { computers: structuredClone(this.demoEnvironments) };
  }

  async createExecutionEnvironment(input: {
    name: string;
    endpointUrl: string;
    controlToken?: string;
    browserProfileMode: "shared" | "isolated";
    isDefault?: boolean;
    notes?: string;
    viewerPortBase?: number | null;
  }): Promise<ExecutionEnvironmentView> {
    const item: ExecutionEnvironmentView = {
      id: `env-${Date.now().toString(36)}`,
      name: input.name,
      status: "ready",
      lifecycleState: "ready",
      endpointUrl: input.endpointUrl,
      browserProfileMode: input.browserProfileMode,
      isDefault: Boolean(input.isDefault),
      boundBotCount: 0,
      notes: input.notes ?? null,
      viewerPortBase: input.viewerPortBase ?? null,
      capabilities: { osName: "Linux Desktop", arch: "x86_64", graphical: true },
    };
    if (item.isDefault) {
      this.demoEnvironments = this.demoEnvironments.map((e) => ({ ...e, isDefault: false }));
    }
    this.demoEnvironments.push(item);
    return structuredClone(item);
  }

  async updateExecutionEnvironment(
    id: string,
    patch: {
      name?: string;
      endpointUrl?: string;
      controlToken?: string;
      browserProfileMode?: "shared" | "isolated";
      isDefault?: boolean;
      notes?: string | null;
      viewerPortBase?: number | null;
    },
  ): Promise<ExecutionEnvironmentView> {
    if (patch.isDefault) {
      this.demoEnvironments = this.demoEnvironments.map((e) => ({ ...e, isDefault: false }));
    }
    let updated: ExecutionEnvironmentView | null = null;
    this.demoEnvironments = this.demoEnvironments.map((e) => {
      if (e.id !== id) return e;
      updated = { ...e, ...patch };
      return updated;
    });
    if (!updated) throw new Error("Computer not found");
    return structuredClone(updated);
  }

  async deleteExecutionEnvironment(id: string): Promise<void> {
    const removed = this.demoEnvironments.find((e) => e.id === id);
    this.demoEnvironments = this.demoEnvironments.filter((e) => e.id !== id);
    if (removed?.isDefault && this.demoEnvironments.length > 0) {
      const nextDefaultId =
        this.demoEnvironments.find((e) => e.lifecycleState === "ready")?.id ??
        this.demoEnvironments[0].id;
      this.demoEnvironments = this.demoEnvironments.map((e) =>
        e.id === nextDefaultId ? { ...e, isDefault: true } : e,
      );
    }
  }

  async testExecutionEnvironment(): Promise<ExecutionEnvironmentTestResult> {
    return { healthy: true, latencyMs: 42 };
  }

  async getExecutionEnvironmentsTelemetry(): Promise<{ items: CloudComputerTelemetryItem[] }> {
    return {
      items: this.demoEnvironments.map((e) => ({
        computerId: e.id,
        os: { name: "Ubuntu 24.04 LTS", family: "ubuntu", arch: "x86_64" },
        resources: {
          cpuPercent: 18,
          memoryPercent: 44,
          memoryUsedBytes: 1.8 * 1024 ** 3,
          memoryTotalBytes: 4 * 1024 ** 3,
          diskPercent: 31,
          diskUsedBytes: 9.3 * 1024 ** 3,
          diskTotalBytes: 30 * 1024 ** 3,
        },
      })),
    };
  }

  async getBrowserNetworkSettings(): Promise<BrowserNetworkConfigView> {
    return structuredClone(this.demoBrowserNetwork);
  }

  async patchBrowserNetworkSettings(patch: {
    mode?: string;
    sourceOrder?: string[];
  }): Promise<BrowserNetworkConfigView> {
    this.demoBrowserNetwork = {
      ...this.demoBrowserNetwork,
      ...(patch.mode ? { mode: patch.mode } : {}),
      ...(patch.sourceOrder ? { sourceOrder: patch.sourceOrder } : {}),
      revision: this.demoBrowserNetwork.revision + 1,
    };
    return structuredClone(this.demoBrowserNetwork);
  }

  async retryBrowserNetwork(): Promise<BrowserNetworkConfigView> {
    return structuredClone(this.demoBrowserNetwork);
  }

  async probeBrowserNetworkEgress(): Promise<BrowserNetworkEgressView> {
    return {
      ip: "203.0.113.42",
      location: "Tokyo, Japan",
      country: "Japan",
      city: "Tokyo",
      latencyMs: 38,
      cached: false,
      epoch: this.demoBrowserNetwork.runtime?.routeEpoch ?? "demo-epoch-1",
    };
  }

  async probeBrowserNetworkQuality(): Promise<BrowserNetworkQualityView> {
    return {
      latencyMs: 24,
      medianLatencyMs: 24,
      downloadMbps: 128.4,
      uploadMbps: 42.6,
      cached: false,
      epoch: this.demoBrowserNetwork.runtime?.routeEpoch ?? "demo-epoch-1",
    };
  }

  async getComputerNetworkPolicy(): Promise<ComputerNetworkPolicyView> {
    return structuredClone(this.demoNetworkPolicy);
  }

  async patchComputerNetworkPolicy(patch: {
    mode: ComputerNetworkPolicyMode;
    rules: ComputerNetworkPolicyRule[];
  }): Promise<ComputerNetworkPolicyView> {
    const nextRev = this.demoNetworkPolicy.revision + 1;
    this.demoNetworkPolicy = {
      mode: patch.mode,
      rules: patch.rules,
      revision: nextRev,
      runtime: {
        state: "applied",
        appliedRevision: nextRev,
        modelEndpointCount: 0,
        error: null,
      },
    };
    return structuredClone(this.demoNetworkPolicy);
  }

  private demoComputerResources = new Map<
    string,
    {
      cpuLimitCores: number | null;
      memoryLimitBytes: number | null;
      dockerConfig: ComputerDockerConfig | null;
      updatedAt: string | null;
    }
  >();

  async getExecutionEnvironmentResources(computerId: string): Promise<ComputerResourceLimitsView> {
    const saved = this.demoComputerResources.get(computerId) ?? {
      cpuLimitCores: null,
      memoryLimitBytes: null,
      dockerConfig: null,
      updatedAt: null,
    };
    const containerMem = saved.memoryLimitBytes ?? 8 * 1024 * 1024 * 1024;
    return {
      computerId,
      cpuLimitCores: saved.cpuLimitCores,
      memoryLimitBytes: saved.memoryLimitBytes,
      updatedAt: saved.updatedAt,
      editable: true,
      dockerConfig: saved.dockerConfig,
      docker: {
        configured: Boolean(saved.dockerConfig?.dockerHost || saved.dockerConfig?.containerName),
        available: Boolean(saved.dockerConfig?.dockerHost || saved.dockerConfig?.containerName),
        applied: Boolean(saved.dockerConfig?.dockerHost || saved.dockerConfig?.containerName),
        composeUpdated: Boolean(saved.dockerConfig?.composeFile),
        dockerHost: saved.dockerConfig?.dockerHost ?? null,
        containerName: saved.dockerConfig?.containerName ?? "botseat-computer-1",
        composeFile: saved.dockerConfig?.composeFile ?? null,
        memoryBytes: containerMem,
        cpuCores: saved.cpuLimitCores,
        error: null,
      },
      runtime: {
        online: true,
        hostCpuCores: 8,
        hostMemoryBytes: 16 * 1024 * 1024 * 1024,
        containerCpuLimitCores: saved.cpuLimitCores,
        containerMemoryLimitBytes: containerMem,
        effectiveCpuLimitCores:
          saved.cpuLimitCores != null ? Math.min(saved.cpuLimitCores, 8) : null,
        effectiveMemoryLimitBytes: saved.memoryLimitBytes
          ? Math.min(saved.memoryLimitBytes, containerMem)
          : containerMem,
        cgroupWritable: true,
        applyState:
          (saved.memoryLimitBytes != null && saved.memoryLimitBytes > containerMem) ||
          (saved.cpuLimitCores != null && saved.cpuLimitCores > 8)
            ? "clamped_by_container"
            : "applied",
        applyMessage: null,
      },
    };
  }

  async saveExecutionEnvironmentResources(
    computerId: string,
    input: {
      cpuLimitCores: number | null;
      memoryLimitBytes: number | null;
      dockerConfig?: ComputerDockerConfig;
    },
  ): Promise<ComputerResourceLimitsView> {
    const prev = this.demoComputerResources.get(computerId);
    this.demoComputerResources.set(computerId, {
      cpuLimitCores: input.cpuLimitCores,
      memoryLimitBytes: input.memoryLimitBytes,
      dockerConfig: input.dockerConfig !== undefined ? input.dockerConfig : (prev?.dockerConfig ?? null),
      updatedAt: new Date().toISOString(),
    });
    return this.getExecutionEnvironmentResources(computerId);
  }

  async getComputerDisplay(): Promise<ComputerDisplayConfigView> {
    return structuredClone(this.demoComputerDisplay);
  }

  async saveComputerDisplay(input: {
    width: number;
    height: number;
  }): Promise<ComputerDisplayConfigView> {
    this.demoComputerDisplay = { width: input.width, height: input.height };
    return structuredClone(this.demoComputerDisplay);
  }

  async listOutcomeAutoAcceptRules(): Promise<OutcomeAutoAcceptRuleView[]> {
    return structuredClone(this.demoAutoAcceptRules);
  }

  async createOutcomeAutoAcceptRule(input: {
    name: string;
    routineId?: string | null;
    botId?: string | null;
    sourceKind?: string | null;
  }): Promise<OutcomeAutoAcceptRuleView> {
    const rule: OutcomeAutoAcceptRuleView = {
      id: `aar-${Date.now().toString(36)}`,
      name: input.name,
      routineId: input.routineId ?? null,
      botId: input.botId ?? null,
      sourceKind: input.sourceKind ?? null,
      enabled: true,
      matchCount: 0,
      lastMatchedAt: null,
    };
    this.demoAutoAcceptRules.push(rule);
    return structuredClone(rule);
  }

  async updateOutcomeAutoAcceptRule(
    id: string,
    patch: {
      name?: string;
      routineId?: string | null;
      botId?: string | null;
      sourceKind?: string | null;
      enabled?: boolean;
    },
  ): Promise<OutcomeAutoAcceptRuleView> {
    let found: OutcomeAutoAcceptRuleView | null = null;
    this.demoAutoAcceptRules = this.demoAutoAcceptRules.map((r) => {
      if (r.id !== id) return r;
      found = { ...r, ...patch };
      return found;
    });
    if (!found) throw new Error("Rule not found");
    return structuredClone(found);
  }

  async deleteOutcomeAutoAcceptRule(id: string): Promise<void> {
    this.demoAutoAcceptRules = this.demoAutoAcceptRules.filter((r) => r.id !== id);
  }

  async listCalendarFeeds(): Promise<CalendarFeedRecord[]> {
    return this.demoCalFeeds.map(feed=>({...feed,url:""}));
  }

  async createCalendarFeed(name: string): Promise<CalendarFeedRecord> {
    const rec: CalendarFeedRecord = {
      id: `feed-${Date.now().toString(36)}`,
      name,
      url: `https://demo.botseat.local/calendar/feed/${Date.now().toString(36)}.ics`,
      createdAt: new Date().toISOString(),
    };
    this.demoCalFeeds.push(rec);
    return structuredClone(rec);
  }

  async deleteCalendarFeed(id: string): Promise<void> {
    this.demoCalFeeds = this.demoCalFeeds.filter((f) => f.id !== id);
  }

  async listCalendarSyncAccounts(): Promise<CalendarSyncAccountRecord[]> {
    return this.demoCalAccounts.map(a=>({...a,passwordOnce:null}));
  }

  async createCalendarSyncAccount(label: string, writable=false): Promise<CalendarSyncAccountRecord> {
    const rec: CalendarSyncAccountRecord = {
      id: `calacc-${Date.now().toString(36)}`,
      label,
      username: `cal_${Date.now().toString(36)}`,
      caldavUrl: "https://demo.botseat.local/caldav/",
      passwordOnce: "demo-pass-once",
      writable,
      createdAt: new Date().toISOString(),
    };
    this.demoCalAccounts.push(rec);
    return structuredClone(rec);
  }

  async deleteCalendarSyncAccount(id: string): Promise<void> {
    this.demoCalAccounts = this.demoCalAccounts.filter((a) => a.id !== id);
  }

  async getSystemVersion(): Promise<SystemVersionView> {
    return {
      releaseVersion: this.settingsWorkspace.serverRuntime.instanceVersion,
      apiProtocolVersion: "0",
      minimumClientVersion: "0.1.0-0",
      maximumClientVersionExclusive: "0.2.0-0",
      recommendedClientVersion: "0.1.0-beta.2",
      updateChannel: this.demoUpdateChannel,
      serverKind: this.spaceKind,
      instanceCapabilities: ["sse", "voice", "outcomes"],
    };
  }

  async getSystemUpdate(): Promise<ServerUpdateView> {
    return {
      currentVersion: this.settingsWorkspace.serverRuntime.instanceVersion,
      agentAvailable: true,
      updaterAvailable: true,
      status: "ready",
      targetVersion: null,
      phase: null,
      message: "Updates this connected server",
      jobId: null,
      safeToCloseDesktop: false,
      updateChannel: this.demoUpdateChannel,
      request: null,
    };
  }

  async triggerSystemUpdate(targetVersion?: string): Promise<ServerUpdateView> {
    const reqId = `upd-${Date.now().toString(36)}`;
    return {
      currentVersion: this.settingsWorkspace.serverRuntime.instanceVersion,
      agentAvailable: true,
      updaterAvailable: true,
      status: "updating",
      targetVersion: targetVersion ?? null,
      phase: "checking",
      message: "Update requested. Waiting for the server updater…",
      jobId: reqId,
      safeToCloseDesktop: true,
      updateChannel: this.demoUpdateChannel,
      request: {
        requestId: reqId,
        targetVersion: targetVersion ?? null,
        status: "queued",
        phase: "checking",
        message: "Update requested. Waiting for the server updater…",
        targetChannel: this.demoUpdateChannel,
        updatedAt: new Date().toISOString(),
      },
    };
  }

  async getBusyBots(): Promise<{ bots: [] }> {
    return { bots: [] };
  }

  async getUpdateChannel(): Promise<{ channel: "stable" | "beta" }> {
    return { channel: this.demoUpdateChannel };
  }

  async putUpdateChannel(channel: "stable" | "beta"): Promise<{ channel: "stable" | "beta" }> {
    this.demoUpdateChannel = channel;
    return { channel };
  }

  async getSystemActivity(): Promise<SystemActivityView> {
    return {
      activeRuns: 1,
      activeRounds: 0,
      queuedJobs: 2,
      busy: true,
      generatedAt: new Date().toISOString(),
    };
  }

  async getAutomationWebhookPublicUrl(): Promise<AutomationWebhookPublicUrlView> {
    return structuredClone(this.demoWebhookUrl);
  }

  async putAutomationWebhookPublicUrl(publicUrl: string): Promise<AutomationWebhookPublicUrlView> {
    const trimmed = publicUrl.trim();
    this.demoWebhookUrl = {
      publicUrl: trimmed || null,
      valid: Boolean(trimmed),
      source: trimmed ? "settings" : null,
    };
    return structuredClone(this.demoWebhookUrl);
  }

  async checkAutomationWebhookPublicUrl(): Promise<AutomationWebhookPublicUrlCheck> {
    return { ok: true, message: "Reachable (demo)" };
  }

  async getPluginWebhookBaseUrl(): Promise<PluginWebhookBaseUrlView> {
    return { baseUrl: this.demoWebhookUrl.publicUrl };
  }

  async putPluginWebhookBaseUrl(baseUrl: string | null): Promise<PluginWebhookBaseUrlView> {
    await this.putAutomationWebhookPublicUrl(baseUrl ?? "");
    return this.getPluginWebhookBaseUrl();
  }

  async listMachines(): Promise<HostMachinePublicView[]> {
    return structuredClone(this.demoMachines);
  }

  async patchMachine(machineId: string, enabled: boolean): Promise<HostMachinePublicView> {
    let found: HostMachinePublicView | null = null;
    this.demoMachines = this.demoMachines.map((m) => {
      if (m.machineId !== machineId) return m;
      found = { ...m, enabled };
      return found;
    });
    if (!found) throw new Error("Machine not found");
    return structuredClone(found);
  }

  async deleteMachine(machineId: string): Promise<void> {
    this.demoMachines = this.demoMachines.filter((m) => m.machineId !== machineId);
  }

  async cleanupMachines(mode: "offline" | "duplicates"): Promise<void> {
    if (mode === "offline") {
      this.demoMachines = this.demoMachines.filter((m) => m.connected);
    }
  }

  async getTaskSettings(): Promise<TaskConfiguration> {
    if (this.spaceKind === "enterprise") {
      return {
        executorProfiles: [],
        ...(this.demoTaskSettings.graphicalAvailable === undefined
          ? {}
          : { graphicalAvailable: this.demoTaskSettings.graphicalAvailable }),
        ...(this.demoTaskSettings.disabledToolIdentifiers === undefined
          ? {}
          : { disabledToolIdentifiers: [...this.demoTaskSettings.disabledToolIdentifiers] }),
      };
    }
    return structuredClone(this.demoTaskSettings);
  }

  async updateTaskSettings(config: TaskConfiguration): Promise<TaskConfiguration> {
    if (this.spaceKind === "enterprise") {
      if (
        (Array.isArray(config.executorProfiles) && config.executorProfiles.length > 0) ||
        config.defaultExecutorProfile !== undefined
      ) {
        this.assertPersonalModelSurface();
      }
      this.demoTaskSettings = {
        executorProfiles: [],
        ...(config.graphicalAvailable === undefined
          ? {}
          : { graphicalAvailable: config.graphicalAvailable }),
        ...(config.disabledToolIdentifiers === undefined
          ? {}
          : { disabledToolIdentifiers: [...new Set(config.disabledToolIdentifiers)] }),
      };
      return this.getTaskSettings();
    }
    this.demoTaskSettings = structuredClone(config);
    return structuredClone(this.demoTaskSettings);
  }

  async getWebProvidersConfig(): Promise<WebProvidersFullView> {
    if (this.spaceKind === "enterprise") {
      return {
        enterpriseManaged: true,
        search: { strategy: "failover", providers: [], selected: null },
        fetch: { strategy: "failover", providers: [], selected: null },
        searchProviders: [],
        fetchProviders: [],
      };
    }
    return structuredClone(this.demoWebProvidersFull);
  }

  async patchWebProvidersConfig(patch: {
    search?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    fetch?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    keys?: Array<{ tool: WebToolKind; provider: string; apiKey: string | null }>;
  }): Promise<WebProvidersFullView> {
    this.assertPersonalModelSurface();
    if (patch.search) {
      this.demoWebProvidersFull.search = {
        ...this.demoWebProvidersFull.search,
        ...patch.search,
        selected: patch.search.providers[0] ?? null,
      };
    }
    if (patch.fetch) {
      this.demoWebProvidersFull.fetch = {
        ...this.demoWebProvidersFull.fetch,
        ...patch.fetch,
        selected: patch.fetch.providers[0] ?? null,
      };
    }
    if (patch.keys) {
      for (const k of patch.keys) {
        const list =
          k.tool === "search"
            ? (this.demoWebProvidersFull.searchProviders ?? [])
            : (this.demoWebProvidersFull.fetchProviders ?? []);
        const existing = list.find((item) => item.id === k.provider);
        if (existing) {
          existing.secretSaved = Boolean(k.apiKey);
          existing.ready = Boolean(k.apiKey);
        } else {
          list.push({ id: k.provider, secretSaved: Boolean(k.apiKey), ready: Boolean(k.apiKey), check: null });
        }
      }
    }
    return structuredClone(this.demoWebProvidersFull);
  }

  async checkWebProviderConfig(tool: WebToolKind, provider: string): Promise<WebProvidersFullView> {
    this.assertPersonalModelSurface();
    const list =
      tool === "search"
        ? (this.demoWebProvidersFull.searchProviders ?? [])
        : (this.demoWebProvidersFull.fetchProviders ?? []);
    const existing = list.find((item) => item.id === provider);
    const check = { status: "passed" as const, message: "OK (demo)", checkedAt: new Date().toISOString() };
    if (existing) {
      existing.check = check;
    } else {
      list.push({ id: provider, secretSaved: false, ready: true, check });
    }
    return structuredClone(this.demoWebProvidersFull);
  }

  // Spec 005.1 — Demo implementations for bot/group inspector settings, identity & memory
  private demoBotOverrides = new Map<string, Partial<BotSummary>>();
  private demoGroupOverrides = new Map<string, { name?: string; description?: string; groupMode?: string; coordinatorBotId?: string | null; wakePolicy?: "chief_first" | "all_turns"; notificationsMuted?: boolean; hasAvatar?: boolean }>();
  private demoIdentityRevisions = new Map<string, BotIdentityRevision[]>();
  private demoMemories = new Map<string, BotMemoryEntry[]>();
  private demoMemorySnapshots = new Map<string, BotMemorySnapshotDetail[]>();
  private demoMemoryCuration = new Map<string, BotMemoryCurationView>();
  private demoDreams = new Map<string, BotDream[]>();
  private demoGroupGoals = new Map<string, { title: string; criteria: string; status: string }>();

  async getBotDetail(botId: string): Promise<BotSummary> {
    const boot = await this.getClientBootstrap();
    const base = boot.bots.find((b) => b.id === botId) ?? boot.bots[0];
    if (!base) throw new BotSeatApiError({ code: "bot_not_found", message: "Bot not found", status: 404 });
    return structuredClone({ ...base, ...(this.demoBotOverrides.get(botId) ?? {}) });
  }

  async updateBot(botId: string, input: UpdateBotInput): Promise<BotSummary> {
    if (input.model !== undefined && this.spaceKind === "enterprise") {
      throw new BotSeatApiError({
        code: "enterprise_model_managed_by_hub",
        message: "Enterprise models are managed by Hub",
        status: 403,
      });
    }
    const prev = await this.getBotDetail(botId);
    const nextInstructions = input.identityRecognition ?? input.instructions ?? prev.instructions ?? "";
    if (nextInstructions !== (prev.instructions ?? "")) {
      const revs = this.demoIdentityRevisions.get(botId) ?? [];
      if (revs.length === 0 && (prev.instructions ?? "").trim()) {
        revs.push({
          id: `rev-base-${Date.now()}`,
          botId,
          source: "baseline",
          content: prev.instructions ?? "",
          charCount: (prev.instructions ?? "").length,
          createdAt: new Date(Date.now() - 1000).toISOString(),
        });
      }
      revs.unshift({
        id: `rev-${Date.now()}`,
        botId,
        source: "owner",
        content: nextInstructions,
        charCount: nextInstructions.length,
        createdAt: new Date().toISOString(),
      });
      this.demoIdentityRevisions.set(botId, revs.slice(0, 50));
    }
    const nextNotify =
      input.notifyLevel ??
      (input.notificationsEnabled === undefined
        ? prev.notifyLevel
        : input.notificationsEnabled
          ? "every_message"
          : "off");
    const updated: BotSummary = {
      ...prev,
      ...(input.name !== undefined ? { name: input.name } : {}),
      ...(input.title !== undefined ? { title: input.title } : {}),
      ...(input.description !== undefined ? { description: input.description } : {}),
      instructions: nextInstructions,
      ...(input.voice !== undefined ? { voice: input.voice } : {}),
      ...(input.icon !== undefined ? { icon: input.icon } : {}),
      ...(input.color !== undefined ? { color: input.color } : {}),
      ...(input.environmentMode !== undefined ? { environmentMode: input.environmentMode } : {}),
      ...(input.targetComputerId !== undefined || input.assignedComputerId !== undefined
        ? { targetComputerId: input.targetComputerId ?? input.assignedComputerId ?? null }
        : {}),
      ...(input.environmentMode === "headless_only" ? { targetComputerId: null } : {}),
      ...(input.imageGenerationEnabled !== undefined
        ? { imageGenerationEnabled: input.imageGenerationEnabled }
        : {}),
      notifyLevel: nextNotify,
      notificationsEnabled: nextNotify !== "off",
      ...(input.model !== undefined ? { model: input.model, effectiveModel: input.model } : {}),
      updatedAt: new Date().toISOString(),
    };
    this.demoBotOverrides.set(botId, updated);
    return structuredClone(updated);
  }

  private demoProfile: UserProfileView | null = null;

  async getProfile(): Promise<UserProfileView> {
    this.demoProfile ??= {
      id: "demo-user",
      username: "demo",
      displayName: "Demo",
      addressName: null,
      hasAvatar: false,
      avatarUrl: null,
      editable: true,
    };
    return structuredClone(this.demoProfile);
  }

  async updateProfile(patch: {
    displayName?: string;
    addressName?: string;
  }): Promise<UserProfileView> {
    const prev = await this.getProfile();
    this.demoProfile = {
      ...prev,
      ...(patch.displayName !== undefined ? { displayName: patch.displayName.trim() } : {}),
      ...(patch.addressName !== undefined ? { addressName: patch.addressName.trim() || null } : {}),
    };
    return structuredClone(this.demoProfile);
  }

  async uploadProfileAvatar(bytes: Uint8Array, mimeType: string): Promise<UserProfileView> {
    const prev = await this.getProfile();
    const blob = new Blob([bytes as BlobPart], { type: mimeType || "image/png" });
    const avatarUrl =
      typeof URL.createObjectURL === "function" ? URL.createObjectURL(blob) : null;
    this.demoProfile = { ...prev, hasAvatar: true, avatarUrl };
    return structuredClone(this.demoProfile);
  }

  async deleteProfileAvatar(): Promise<UserProfileView> {
    const prev = await this.getProfile();
    this.demoProfile = { ...prev, hasAvatar: false, avatarUrl: null };
    return structuredClone(this.demoProfile);
  }

  async uploadBotAvatar(botId: string): Promise<BotSummary | null> {
    const prev = await this.getBotDetail(botId);
    const updated: BotSummary = { ...prev, hasAvatar: true, updatedAt: new Date().toISOString() };
    this.demoBotOverrides.set(botId, updated);
    return structuredClone(updated);
  }

  async deleteBotAvatar(botId: string): Promise<BotSummary | null> {
    const prev = await this.getBotDetail(botId);
    const updated: BotSummary = {
      ...prev,
      hasAvatar: false,
      avatarUrl: null,
      updatedAt: new Date().toISOString(),
    };
    this.demoBotOverrides.set(botId, updated);
    return structuredClone(updated);
  }

  async listBotIdentityRevisions(botId: string): Promise<BotIdentityRevision[]> {
    return structuredClone(this.demoIdentityRevisions.get(botId) ?? []);
  }

  async getBotIdentityRevision(botId: string, revisionId: string): Promise<BotIdentityRevision> {
    const found = (this.demoIdentityRevisions.get(botId) ?? []).find((r) => r.id === revisionId);
    if (!found) {
      throw new BotSeatApiError({ code: "not_found", message: "Revision not found", status: 404 });
    }
    return structuredClone(found);
  }

  async restoreBotIdentityRevision(
    botId: string,
    revisionId: string,
  ): Promise<{ revision: BotIdentityRevision; bot?: BotSummary }> {
    const target = await this.getBotIdentityRevision(botId, revisionId);
    const bot = await this.updateBot(botId, { identityRecognition: target.content });
    const latest = (this.demoIdentityRevisions.get(botId) ?? [])[0] ?? target;
    return { revision: latest, bot };
  }

  private ensureDemoMemories(botId: string): BotMemoryEntry[] {
    let list = this.demoMemories.get(botId);
    if (!list) {
      list = [
        {
          id: `mem-demo-1-${botId}`,
          logicalId: "demo-pref-1",
          fact: "Owner prefers concise bullet-point summaries with concrete next steps.",
          factHash: "hash-demo-1",
          tier: "profile",
          origin: "owner",
          createdAt: new Date(Date.now() - 86_400_000).toISOString(),
          updatedAt: new Date(Date.now() - 86_400_000).toISOString(),
        },
      ];
      this.demoMemories.set(botId, list);
    }
    return list;
  }

  async listBotMemories(botId: string): Promise<BotMemoryListResponse> {
    const memories = structuredClone(this.ensureDemoMemories(botId));
    return { memories, revision: memories.length, total: memories.length, limit: 1000 };
  }

  async createBotMemory(
    botId: string,
    input: BotMemoryCreateInput,
  ): Promise<BotMemoryMutationResult> {
    const list = this.ensureDemoMemories(botId);
    const trimmed = input.content.trim();
    const dup = list.find((m) => m.fact.trim().toLowerCase() === trimmed.toLowerCase());
    if (dup) return { memory: structuredClone(dup), duplicate: true };
    const now = new Date().toISOString();
    const entry: BotMemoryEntry = {
      id: `mem-${Date.now()}`,
      logicalId: `mem-${Date.now()}`,
      fact: trimmed,
      factHash: `hash-${Date.now()}`,
      tier: input.kind,
      origin: "owner",
      createdAt: now,
      updatedAt: now,
    };
    list.unshift(entry);
    const snaps = this.demoMemorySnapshots.get(botId) ?? [];
    snaps.unshift({
      id: `snap-${Date.now()}`,
      seq: snaps.length + 1,
      kind: "rolling",
      source: "owner",
      factCount: list.length,
      changes: [{ action: "add", logicalId: entry.logicalId, tier: entry.tier, fact: entry.fact, reason: input.reason ?? null }],
      facts: list.map((m) => ({ logicalId: m.logicalId, tier: m.tier, fact: m.fact, origin: m.origin })),
      currentActiveFacts: list.map((m) => ({ logicalId: m.logicalId, tier: m.tier, fact: m.fact, origin: m.origin })),
      createdAt: now,
    });
    this.demoMemorySnapshots.set(botId, snaps.slice(0, 30));
    return { memory: structuredClone(entry), duplicate: false };
  }

  async updateBotMemory(
    botId: string,
    memoryId: string,
    input: BotMemoryUpdateInput,
  ): Promise<BotMemoryMutationResult> {
    const list = this.ensureDemoMemories(botId);
    const idx = list.findIndex((m) => m.id === memoryId);
    if (idx < 0) throw new BotSeatApiError({ code: "memory_fact_not_found", message: "Not found", status: 404 });
    const prev = list[idx];
    if (input.expectedFactHash && input.expectedFactHash !== prev.factHash) {
      throw new BotSeatApiError({ code: "memory_fact_changed", message: "Conflict", status: 409 });
    }
    const next: BotMemoryEntry = {
      ...prev,
      fact: input.content.trim(),
      factHash: `hash-${Date.now()}`,
      tier: input.kind,
      origin: "owner",
      updatedAt: new Date().toISOString(),
    };
    list[idx] = next;
    return { memory: structuredClone(next) };
  }

  async deleteBotMemory(botId: string, memoryId: string): Promise<void> {
    const list = this.ensureDemoMemories(botId);
    this.demoMemories.set(
      botId,
      list.filter((m) => m.id !== memoryId && m.logicalId !== memoryId),
    );
  }

  async clearBotMemories(botId: string): Promise<void> {
    this.demoMemories.set(botId, []);
    this.demoMemorySnapshots.set(botId, []);
  }

  async listBotMemorySnapshots(botId: string): Promise<BotMemorySnapshotSummary[]> {
    return structuredClone(this.demoMemorySnapshots.get(botId) ?? []);
  }

  async getBotMemorySnapshot(botId: string, snapshotId: string): Promise<BotMemorySnapshotDetail> {
    const found = (this.demoMemorySnapshots.get(botId) ?? []).find((s) => s.id === snapshotId);
    if (!found) throw new BotSeatApiError({ code: "not_found", message: "Snapshot not found", status: 404 });
    const list = this.ensureDemoMemories(botId);
    return structuredClone({
      ...found,
      currentActiveFacts: list.map((m) => ({ logicalId: m.logicalId, tier: m.tier, fact: m.fact, origin: m.origin })),
    });
  }

  async restoreBotMemorySnapshot(botId: string, snapshotId: string): Promise<void> {
    const snap = await this.getBotMemorySnapshot(botId, snapshotId);
    const now = new Date().toISOString();
    this.demoMemories.set(
      botId,
      snap.facts
        .filter((f) => !f.erased && f.fact.trim())
        .map((f, i) => ({
          id: `restored-${Date.now()}-${i}`,
          logicalId: f.logicalId,
          fact: f.fact,
          factHash: `hash-r-${Date.now()}-${i}`,
          tier: f.tier,
          origin: f.origin ?? "owner",
          createdAt: now,
          updatedAt: now,
        })),
    );
  }

  async getBotMemoryCuration(botId: string): Promise<BotMemoryCurationView> {
    let cfg = this.demoMemoryCuration.get(botId);
    if (!cfg) {
      cfg = {
        botId,
        enabled: true,
        scheduleTime: "03:00",
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC",
        applyMode: "auto",
        pendingReviewRunId: null,
        lastDream: null,
      };
      this.demoMemoryCuration.set(botId, cfg);
    }
    return structuredClone(cfg);
  }

  async updateBotMemoryCuration(
    botId: string,
    patch: { enabled?: boolean; scheduleTime?: string; applyMode?: BotDreamApplyMode },
  ): Promise<BotMemoryCurationView> {
    const cur = await this.getBotMemoryCuration(botId);
    const next: BotMemoryCurationView = {
      ...cur,
      ...(patch.enabled !== undefined ? { enabled: patch.enabled } : {}),
      ...(patch.scheduleTime !== undefined ? { scheduleTime: patch.scheduleTime } : {}),
      ...(patch.applyMode !== undefined ? { applyMode: patch.applyMode } : {}),
    };
    this.demoMemoryCuration.set(botId, next);
    return structuredClone(next);
  }

  private demoDreamSnapshot(botId: string, dreamId: string): string {
    const list = this.ensureDemoMemories(botId);
    const snaps = this.demoMemorySnapshots.get(botId) ?? [];
    const facts = list.map((m) => ({ logicalId: m.logicalId, tier: m.tier, fact: m.fact, origin: m.origin }));
    const id = `snap-dream-${dreamId}`;
    snaps.unshift({
      id,
      seq: snaps.length + 1,
      kind: "pre_curation",
      source: "curation",
      factCount: list.length,
      changes: [],
      facts,
      currentActiveFacts: facts,
      createdAt: new Date().toISOString(),
      expiresAt: new Date(Date.now() + 7 * 86_400_000).toISOString(),
    });
    this.demoMemorySnapshots.set(botId, snaps.slice(0, 37));
    return id;
  }

  private demoApplyDreamOp(botId: string, op: BotDream["operations"][number]): void {
    const list = this.ensureDemoMemories(botId);
    if (op.action === "add") {
      const now = new Date().toISOString();
      const lid = `mem-dream-${Date.now()}-${op.id}`;
      list.unshift({
        id: lid,
        logicalId: lid,
        fact: op.fact,
        factHash: `hash-${lid}`,
        tier: op.tier === "log" ? "log" : "profile",
        origin: "curation",
        createdAt: now,
        updatedAt: now,
      });
      op.logicalId = lid;
    } else {
      this.demoMemories.set(
        botId,
        list.filter((m) => m.logicalId !== op.logicalId),
      );
    }
    op.status = "applied";
  }

  async runBotMemoryCuration(botId: string): Promise<BotMemoryCurationRunResult> {
    const cur = await this.getBotMemoryCuration(botId);
    const dreams = this.demoDreams.get(botId) ?? [];
    if (cur.pendingReviewRunId) {
      const skipped: BotMemoryCurationView = {
        ...cur,
        lastRunAt: new Date().toISOString(),
        lastStatus: "skipped",
        lastSkipReason: "awaiting_review",
      };
      this.demoMemoryCuration.set(botId, skipped);
      return { runId: "", status: "skipped", skipReason: "awaiting_review", curation: structuredClone(skipped) };
    }
    const mode: BotDreamApplyMode = cur.applyMode ?? "auto";
    const id = `dream-${Date.now()}`;
    const memories = this.ensureDemoMemories(botId);
    const stale = memories.find((m) => m.origin !== "owner");
    const operations: BotDream["operations"] = [
      {
        id: "op-1",
        action: "add",
        fact:
          dreams.length % 2 === 0
            ? "Owner reviews weekly plans every Monday morning."
            : "Owner prefers Markdown tables when comparing options.",
        tier: "profile",
        reason: "Recent direct chat",
        status: mode === "review" ? "proposed" : "applied",
      },
    ];
    if (stale) {
      operations.push({
        id: "op-2",
        action: "retire",
        logicalId: stale.logicalId,
        fact: stale.fact,
        tier: stale.tier,
        reason: "Superseded by a newer conversation",
        status: mode === "review" ? "proposed" : "applied",
      });
    }
    const now = new Date().toISOString();
    const dream: BotDream = {
      id,
      botId,
      status: "completed",
      trigger: "manual",
      applyMode: mode,
      review: mode === "review" ? "pending" : null,
      startedAt: now,
      finishedAt: now,
      sessionsReviewed: 2,
      messagesReviewed: 14,
      factsBefore: memories.length,
      summary:
        mode === "review"
          ? "Replayed two recent chats and drafted a couple of memory updates for you to review."
          : "Replayed two recent chats, kept one durable preference, and let an outdated note fade.",
      operations,
    };
    if (mode === "auto") {
      dream.preSnapshotId = this.demoDreamSnapshot(botId, id);
      dream.preSnapshotExpiresAt = new Date(Date.now() + 7 * 86_400_000).toISOString();
      for (const op of operations) this.demoApplyDreamOp(botId, op);
    }
    this.demoDreams.set(botId, [dream, ...dreams].slice(0, 30));
    const next: BotMemoryCurationView = {
      ...cur,
      lastRunAt: now,
      lastStatus: "completed",
      lastSkipReason: null,
      pendingReviewRunId: mode === "review" ? id : null,
      lastDream: structuredClone(dream),
    };
    this.demoMemoryCuration.set(botId, next);
    return { runId: id, status: "completed", curation: structuredClone(next) };
  }

  async listBotDreams(botId: string): Promise<BotDream[]> {
    return structuredClone(this.demoDreams.get(botId) ?? []);
  }

  async getBotDream(botId: string, dreamId: string): Promise<BotDream> {
    const found = (this.demoDreams.get(botId) ?? []).find((d) => d.id === dreamId);
    if (!found) throw new BotSeatApiError({ code: "dream_not_found", message: "Dream not found", status: 404 });
    return structuredClone(found);
  }

  async reviewBotDream(
    botId: string,
    dreamId: string,
    input: BotDreamReviewInput,
  ): Promise<BotDreamReviewResult> {
    const dream = (this.demoDreams.get(botId) ?? []).find((d) => d.id === dreamId);
    if (!dream) throw new BotSeatApiError({ code: "dream_not_found", message: "Dream not found", status: 404 });
    if (dream.review !== "pending") {
      throw new BotSeatApiError({ code: "dream_not_pending", message: "Not pending", status: 409 });
    }
    const selected = input.operationIds ? new Set(input.operationIds) : null;
    let reviewedAsApply = false;
    for (const op of dream.operations) {
      if (op.status !== "proposed") continue;
      if (input.decision === "apply" && (!selected || selected.has(op.id))) {
        if (!dream.preSnapshotId) {
          dream.preSnapshotId = this.demoDreamSnapshot(botId, dream.id);
          dream.preSnapshotExpiresAt = new Date(Date.now() + 7 * 86_400_000).toISOString();
        }
        this.demoApplyDreamOp(botId, op);
        reviewedAsApply = true;
      } else {
        op.status = "discarded";
      }
    }
    dream.review = input.decision === "apply" && reviewedAsApply ? "applied" : "discarded";
    dream.reviewedAt = new Date().toISOString();
    const cur = await this.getBotMemoryCuration(botId);
    const next: BotMemoryCurationView = {
      ...cur,
      pendingReviewRunId: null,
      lastDream: (this.demoDreams.get(botId) ?? [])[0] ?? null,
    };
    this.demoMemoryCuration.set(botId, next);
    return { dream: structuredClone(dream), curation: structuredClone(next) };
  }

  async updateGroupProfile(channelId: string, input: { name?: string; description?: string }): Promise<void> {
    const prev = this.demoGroupOverrides.get(channelId) ?? {};
    this.demoGroupOverrides.set(channelId, {
      ...prev,
      ...(input.name !== undefined ? { name: input.name } : {}),
      ...(input.description !== undefined ? { description: input.description } : {}),
    });
  }

  async deleteGroup(channelId: string): Promise<void> {
    this.deletedGroupIds.add(channelId);
    this.demoGroupOverrides.delete(channelId);
    delete this.channels[channelId];
  }

  async uploadGroupAvatar(channelId: string): Promise<void> {
    const prev = this.demoGroupOverrides.get(channelId) ?? {};
    this.demoGroupOverrides.set(channelId, { ...prev, hasAvatar: true });
  }

  async deleteGroupAvatar(channelId: string): Promise<void> {
    const prev = this.demoGroupOverrides.get(channelId) ?? {};
    this.demoGroupOverrides.set(channelId, { ...prev, hasAvatar: false });
  }

  async updateGroupMembers(
    _channelId: string,
    memberBotIds: string[],
  ): Promise<string[]> {
    return [...memberBotIds];
  }

  async updateGroupCoordination(channelId: string, input: GroupCoordinationUpdateInput): Promise<void> {
    const prev = this.demoGroupOverrides.get(channelId) ?? {};
    this.demoGroupOverrides.set(channelId, {
      ...prev,
      ...(input.groupMode ? { groupMode: input.groupMode } : {}),
      ...(input.coordinatorBotId !== undefined ? { coordinatorBotId: input.coordinatorBotId } : {}),
      ...(input.wakePolicy ? { wakePolicy: input.wakePolicy } : {}),
    });
    if (input.goalTitle !== undefined || input.goalCriteria !== undefined) {
      const prevGoal = this.demoGroupGoals.get(channelId) ?? { title: "", criteria: "", status: "active" };
      this.demoGroupGoals.set(channelId, {
        title: input.goalTitle ?? prevGoal.title,
        criteria: input.goalCriteria ?? prevGoal.criteria,
        status: prevGoal.status,
      });
    }
  }

  async setChannelNotificationMute(channelId: string, muted: boolean): Promise<void> {
    const prev = this.demoGroupOverrides.get(channelId) ?? {};
    this.demoGroupOverrides.set(channelId, { ...prev, notificationsMuted: muted });
  }

  async getGroupTasksSummary(channelId: string): Promise<GroupTasksSummaryView> {
    const g = this.demoGroupGoals.get(channelId);
    return {
      goal: g ? { title: g.title, criteria: g.criteria, status: g.status } : null,
      openCount: 0,
      inProgressCount: 0,
      doneCount: 0,
    };
  }

  async getRoutineDetail(routineId: string): Promise<BotRoutine> {
    const found = this.routines.find((r) => r.id === routineId);
    return {
      id: found?.id ?? routineId,
      name: found?.name ?? "Demo routine",
      prompt: "",
      scheduleKind: found?.triggerKind ?? "cron",
      cronExpressions: found?.triggerKind === "cron" ? [found.scheduleExpr] : [],
      intervalSeconds: found?.triggerKind === "interval" ? 3600 : null,
      enabled: found?.enabled ?? true,
      nextRunAt: null,
    };
  }

  async createBotRoutine(_botId: string, input: CreateOrUpdateRoutineInput): Promise<BotRoutine> {
    return {
      id: `routine-${Date.now()}`,
      name: input.name,
      prompt: input.prompt,
      scheduleKind: input.scheduleKind,
      cronExpressions: input.cronExpressions ?? [],
      intervalSeconds: input.intervalSeconds ?? null,
      enabled: input.enabled ?? true,
      nextRunAt: null,
    };
  }

  async createGroupRoutine(
    _channelId: string,
    input: CreateOrUpdateRoutineInput,
  ): Promise<BotRoutine> {
    return this.createBotRoutine(_channelId, input);
  }

  async updateRoutine(
    routineId: string,
    input: Partial<CreateOrUpdateRoutineInput>,
  ): Promise<BotRoutine> {
    return {
      id: routineId,
      name: input.name ?? "Updated routine",
      prompt: input.prompt ?? "",
      scheduleKind: input.scheduleKind ?? "cron",
      cronExpressions: input.cronExpressions ?? [],
      intervalSeconds: input.intervalSeconds ?? null,
      enabled: input.enabled ?? true,
      nextRunAt: null,
    };
  }

  async deleteRoutine(_routineId: string): Promise<void> {}

  async listRoutineExecutions(_routineId: string): Promise<RoutineExecutionView[]> {
    return [];
  }

  private demoBotTasks: Map<string, BotTaskDetailView[]> = new Map();
  private demoSideChats: Map<string, SideChatView[]> = new Map();

  async listBotTasks(botId: string): Promise<BotTaskView[]> {
    return (this.demoBotTasks.get(botId) ?? []).map(({ messages: _m, ...rest }) => rest);
  }

  async createQuickTask(
    botId: string,
    input: CreateQuickTaskInput,
  ): Promise<CreateQuickTaskResult> {
    const now = new Date().toISOString();
    const id = `task-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
    const subagentId = `sub-${id}`;
    const task: BotTaskDetailView = {
      id,
      botId,
      ownerUserId: "demo-user",
      ownershipEpoch: 1,
      originChannelId: input.originChannelId || `chan-${botId}`,
      originChannelName: null,
      originChannelKind: "bot_dm",
      assignmentNo: 1,
      generation: 1,
      deliveryMode: "panel",
      viewedGeneration: 0,
      hasUnreadResult: false,
      activeSubagentId: subagentId,
      title: input.title?.trim() || input.prompt.trim().slice(0, 40),
      status: "running",
      workspaceSubdir: `/workspace/tasks/${id}`,
      createdAt: now,
      updatedAt: now,
      messages: [],
    };
    const list = this.demoBotTasks.get(botId) ?? [];
    this.demoBotTasks.set(botId, [task, ...list]);
    return { task, taskId: id, subagentId, duplicate: false };
  }

  async getBotTask(botId: string, taskId: string): Promise<BotTaskDetailView> {
    const found = (this.demoBotTasks.get(botId) ?? []).find((t) => t.id === taskId);
    if (!found) {
      throw new BotSeatApiError({ code: "task_not_found", message: "Task not found", status: 404 });
    }
    return found;
  }

  async sendBotTaskMessage(
    botId: string,
    taskId: string,
    input: { content: string; clientId: string; generation?: number },
  ): Promise<PostBotTaskMessageResult> {
    const found = await this.getBotTask(botId, taskId);
    const now = new Date().toISOString();
    const msg = {
      id: `tmsg-${Date.now()}`,
      subagentId: found.activeSubagentId ?? `sub-${taskId}`,
      taskId,
      senderKind: "user_steer",
      clientId: input.clientId,
      sequence: found.messages.length + 1,
      content: input.content,
      consumedAt: null,
      createdAt: now,
    };
    const wasTerminal = found.status === "completed" || found.status === "failed";
    found.messages = [...found.messages, msg];
    if (wasTerminal) {
      found.status = "queued";
      found.generation += 1;
    }
    found.updatedAt = now;
    return {
      task: { ...found },
      message: msg,
      delivery: wasTerminal ? "resumed" : found.status === "waiting_approval" ? "waiting_approval" : "queued",
      duplicate: false,
    };
  }

  async stopBotTask(botId: string, taskId: string): Promise<StopBotTaskResult> {
    const found = await this.getBotTask(botId, taskId);
    found.status = "cancelled";
    found.updatedAt = new Date().toISOString();
    return {
      task: { ...found },
      cancelledSubagentIds: found.activeSubagentId ? [found.activeSubagentId] : [],
      cancelledRunIds: [],
      cancelledApprovalIds: [],
      cancelTransportPending: false,
    };
  }

  async markBotTaskViewed(botId: string, taskId: string): Promise<BotTaskDetailView> {
    const found = await this.getBotTask(botId, taskId);
    found.viewedGeneration = found.generation;
    found.hasUnreadResult = false;
    return { ...found };
  }

  async shareBotTaskResult(botId: string, taskId: string): Promise<ShareBotTaskResult> {
    const found = await this.getBotTask(botId, taskId);
    const now = new Date().toISOString();
    return {
      message: {
        id: `share-${taskId}-g${found.generation}`,
        channelId: found.originChannelId,
        senderKind: "bot",
        senderBotId: botId,
        senderName: "Bot",
        content: found.resultSummary ?? found.title,
        createdAt: now,
      },
      duplicate: false,
    };
  }

  async deleteBotTask(
    botId: string,
    taskId: string,
  ): Promise<{ deleted: boolean; taskId: string }> {
    const list = this.demoBotTasks.get(botId) ?? [];
    this.demoBotTasks.set(
      botId,
      list.filter((t) => t.id !== taskId),
    );
    return { deleted: true, taskId };
  }

  async clearFinishedBotTasks(
    botId: string,
  ): Promise<{ deletedIds: string[]; deletedCount: number }> {
    const list = this.demoBotTasks.get(botId) ?? [];
    const deletedIds = list
      .filter((t) => t.status === "completed" || t.status === "failed" || t.status === "cancelled")
      .map((t) => t.id);
    const keep = new Set(deletedIds);
    this.demoBotTasks.set(
      botId,
      list.filter((t) => !keep.has(t.id)),
    );
    return { deletedIds, deletedCount: deletedIds.length };
  }

  async listSideChats(botId: string): Promise<SideChatView[]> {
    return [...(this.demoSideChats.get(botId) ?? [])];
  }

  async createSideChat(
    botId: string,
    input: CreateSideChatInput,
  ): Promise<CreateSideChatResult> {
    const now = new Date().toISOString();
    const channelId = `side-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
    const sideChat: SideChatView = {
      channelId,
      botId,
      name: input.name?.trim() || input.initialMessage?.trim().slice(0, 24) || "临时会话",
      isOpen: true,
      unreadCount: 0,
      lastMessagePreview: input.initialMessage?.trim() || null,
      activeTaskCount: 0,
      createdAt: now,
      updatedAt: now,
    };
    const list = this.demoSideChats.get(botId) ?? [];
    this.demoSideChats.set(botId, [sideChat, ...list]);
    return { sideChat, duplicate: false };
  }

  async updateSideChat(
    botId: string,
    channelId: string,
    input: { name?: string; isOpen?: boolean },
  ): Promise<SideChatView> {
    const list = this.demoSideChats.get(botId) ?? [];
    const idx = list.findIndex((c) => c.channelId === channelId);
    if (idx < 0) {
      throw new BotSeatApiError({ code: "side_chat_not_found", message: "Not found", status: 404 });
    }
    const next: SideChatView = {
      ...list[idx],
      ...(input.name?.trim() ? { name: input.name.trim() } : {}),
      ...(typeof input.isOpen === "boolean" ? { isOpen: input.isOpen } : {}),
      updatedAt: new Date().toISOString(),
    };
    list[idx] = next;
    return next;
  }

  async deleteSideChat(botId: string, channelId: string): Promise<DeleteSideChatResult> {
    const list = this.demoSideChats.get(botId) ?? [];
    this.demoSideChats.set(
      botId,
      list.filter((c) => c.channelId !== channelId),
    );
    return { ok: true, deleted: true, channelId, cancelTransportPending: false };
  }
}
