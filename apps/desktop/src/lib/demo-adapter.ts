import type { WorkspaceApi } from "./api-client";
import type {
  ActivityPanelOverview,
  AuthConfigResponse,
  ClientBootstrapSnapshot,
  LoginResponse,
  SearchResponse,
  SpaceKind,
  WireProductEvent,
} from "./types";

/**
 * Thin, strictly isolated Demo Mode adapter (Spec 012 non-functional requirement 3.3).
 * Lives exclusively behind the `WorkspaceApi` contract inside `src/lib/` so business
 * UI components NEVER branch on `if (demo)` and swap cleanly to live `Spec 004-011` servers.
 */
export class DemoWorkspaceApi implements WorkspaceApi {
  private readonly spaceKind: SpaceKind;
  private cursorSeq = 1042;

  constructor(spaceKind: SpaceKind = "enterprise") {
    this.spaceKind = spaceKind;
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
      space: {
        spaceKind: "personal",
      },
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

  async signOut(): Promise<void> {
    // No-op for local demo
  }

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
      ],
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
          id: "chan-ledger",
          kind: "direct",
          name: "财务分析师 Ledger",
          description: "Q4 回款预测",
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
      ],
      latestMessages: [
        {
          id: "msg-101",
          sequence: "1042",
          channelId: "chan-atlas",
          senderKind: "bot",
          senderBotId: "bot-atlas",
          status: "waiting_approval",
          content:
            "整体进度 78%，预算已消耗 ¥369,400 / ¥390,000（94.7%）。UAT 验收超支 16.4%，飞书周报草稿等待你的审批。",
          createdAt: now,
        },
        {
          id: "msg-102",
          sequence: "1039",
          channelId: "chan-ledger",
          senderKind: "bot",
          senderBotId: "bot-ledger",
          status: "completed",
          content: "Q4 回款预测已更新，预计本月净回款 ¥2,140,000。",
          createdAt: now,
        },
      ],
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
      ],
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
    const now = new Date().toISOString();
    return {
      runningCount: 2,
      needsMeCount: 2,
      items: [
        {
          id: "act-1",
          title: "等待批准飞书项目群周报发送",
          botName: "项目管家 Atlas",
          status: "needs_approval",
          updatedAt: now,
        },
        {
          id: "act-2",
          title: "生成 A/B 投放素材与转化对比",
          botName: "增长运营 Nova",
          status: "running",
          updatedAt: now,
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
        kind: "bot",
        title: "财务分析师 Ledger",
        snippet: "Q4 回款预测与预算异常监控机器人。",
        channelId: "chan-ledger",
        botId: "bot-ledger",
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
}
