import '../design_system/bot_avatar.dart';
import '../design_system/theme_tokens.dart';
import '../l10n/app_strings.dart';
import 'models.dart';

/// Rich bilingual preview data mirroring the approved mockups
/// (specs/014 docs/mockups). Used in `ConnectionMode.preview` and tests.
class AppSeed {
  const AppSeed({
    required this.user,
    required this.spaces,
    required this.bots,
    required this.conversations,
    required this.messages,
    required this.needsMe,
    required this.todos,
    required this.outcomes,
    required this.outcomeStats,
    required this.events,
    required this.library,
    required this.plugins,
    this.communityPlugins = const [],
    this.onlineMarketApps = const [],
    this.pluginSources = const [],
    required this.routines,
    required this.memories,
    required this.tasks,
    this.runLogs = const <String, List<ActivityRunRecord>>{},
    this.runDetails = const <String, ActivityRunDetail>{},
    this.computers = const <CloudComputerInfo>[],
    required this.providers,
    required this.tokenUsage,
    required this.settings,
  });

  final AppUser user;
  final List<SavedSpace> spaces;
  final List<BotProfile> bots;
  final List<ConversationSummary> conversations;
  final List<ChatMessage> messages;
  final List<NeedsMeItem> needsMe;
  final List<NeedsMeItem> todos;
  final List<OutcomeSummary> outcomes;
  final OutcomeStats outcomeStats;
  final List<CalendarEvent> events;
  final List<LibraryEntry> library;
  final List<PluginItem> plugins;
  final List<OnlineMarketplaceApp> communityPlugins;
  final List<OnlineMarketplaceApp> onlineMarketApps;
  final List<PluginSourceSummary> pluginSources;
  final List<RoutineItem> routines;
  final List<BotMemory> memories;
  final List<ActiveTask> tasks;
  final Map<String, List<ActivityRunRecord>> runLogs;
  final Map<String, ActivityRunDetail> runDetails;
  final List<CloudComputerInfo> computers;
  final List<ModelProviderSummary> providers;
  final TokenUsageSummary tokenUsage;
  final AppSettingsValues settings;

  /// The "today" the seed data is anchored to (mockup: 2026-12-25).
  static final DateTime anchorDate = DateTime(2026, 12, 25);

  /// Empty seed used for real-device fresh installs and live backend sessions
  /// so zero fake demo data ever leaks into production UI.
  static AppSeed empty() {
    return const AppSeed(
      user: AppUser(id: '', displayName: '', username: ''),
      spaces: <SavedSpace>[],
      bots: <BotProfile>[],
      conversations: <ConversationSummary>[],
      messages: <ChatMessage>[],
      needsMe: <NeedsMeItem>[],
      todos: <NeedsMeItem>[],
      outcomes: <OutcomeSummary>[],
      outcomeStats: OutcomeStats(needsMe: 0, inProgress: 0, dueThisWeek: 0, doneThisWeek: 0),
      events: <CalendarEvent>[],
      library: <LibraryEntry>[],
      plugins: <PluginItem>[],
      routines: <RoutineItem>[],
      memories: <BotMemory>[],
      tasks: <ActiveTask>[],
      providers: <ModelProviderSummary>[],
      tokenUsage: TokenUsageSummary(monthTotal: null, dailyTotals: <int>[]),
      settings: AppSettingsValues.empty(),
    );
  }

  static AppSeed preview() {
    final d = anchorDate;
    DateTime day(int offset) => DateTime(d.year, d.month, d.day + offset);

    const bots = <BotProfile>[
      BotProfile(
        id: 'bot-researcher',
        name: LocalizedText('研究员', 'Researcher'),
        avatar: BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb),
        description: LocalizedText('擅长网页调研、竞品对比与资料整理，结论先行并附来源。',
            'Web research, competitor comparisons and briefs — conclusions first, with sources.'),
        roleTag: LocalizedText('调研', 'Research'),
        pinned: true,
        working: true,
        model: 'Claude Opus 5.5',
        modelProviderId: 'anthropic',
        modelId: 'claude-opus-5.5',
        modelReasoning: 'high',
        effectiveModelLabel: 'Claude Opus 5.5',
        instructions: '你是团队的研究员。先给结论，再列依据和来源链接；数字统一换算成人民币和美元两种口径；不确定时明确说明，不要编造。',
        memoryCount: 128,
        libraryCount: 36,
      ),
      BotProfile(
        id: 'bot-engineer',
        name: LocalizedText('工程师', 'Engineer'),
        avatar: BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor),
        description: LocalizedText(
            '负责构建、测试与发布流水线，改动前先说明影响范围。', 'Builds, tests and ships — explains the blast radius before every change.'),
        roleTag: LocalizedText('研发', 'Dev'),
        pinned: true,
        working: true,
        memoryCount: 86,
        libraryCount: 21,
      ),
      BotProfile(
        id: 'bot-ops',
        name: LocalizedText('运营', 'Operations'),
        avatar: BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round),
        description: LocalizedText('整理周报、跟进合同续约与团队日程。', 'Weekly reports, contract renewals and team schedules.'),
        pinned: true,
        isPrimary: true,
        memoryCount: 54,
        libraryCount: 18,
      ),
      BotProfile(
        id: 'bot-home',
        name: LocalizedText('家居管家', 'Home Keeper'),
        avatar: BotAvatarSpec(BotAvatarColor.green, BotAvatarShape.capsule),
        description: LocalizedText(
            '通过 Home Assistant 照看家里的温度、窗帘与安防。', 'Looks after temperature, blinds and security through Home Assistant.'),
        section: ConversationSection.life,
        pinned: true,
        memoryCount: 40,
        libraryCount: 4,
      ),
      BotProfile(
        id: 'bot-finance',
        name: LocalizedText('财务', 'Finance'),
        avatar: BotAvatarSpec(BotAvatarColor.amber, BotAvatarShape.square),
        description: LocalizedText('维护预算表、核对报销与采购口径。', 'Keeps budgets, reimbursements and procurement in check.'),
        roleTag: LocalizedText('预算', 'Budget'),
        pinned: true,
        memoryCount: 62,
        libraryCount: 27,
      ),
      BotProfile(
        id: 'bot-sales',
        name: LocalizedText('销售', 'Sales'),
        avatar: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.square),
        description: LocalizedText('跟进潜在客户并起草跟进邮件。', 'Follows up leads and drafts outreach emails.'),
        memoryCount: 33,
        libraryCount: 12,
      ),
      BotProfile(
        id: 'bot-legal',
        name: LocalizedText('法务审阅', 'Legal Review'),
        avatar: BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.visor),
        description: LocalizedText('审阅合同条款，标注风险与修订建议。', 'Reviews contracts and flags risky clauses with redlines.'),
        memoryCount: 47,
        libraryCount: 15,
      ),
      BotProfile(
        id: 'bot-writer',
        name: LocalizedText('写作', 'Writer'),
        avatar: BotAvatarSpec(BotAvatarColor.pink, BotAvatarShape.round),
        description: LocalizedText('长文写作与改稿，保留你的语气。', 'Long-form writing and edits in your own voice.'),
        section: ConversationSection.life,
        memoryCount: 29,
        libraryCount: 9,
      ),
      BotProfile(
        id: 'bot-travel',
        name: LocalizedText('旅行规划', 'Trip Planner'),
        avatar: BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.capsule),
        description: LocalizedText('规划行程、比价酒店与交通。', 'Plans itineraries and compares hotels and transport.'),
        section: ConversationSection.life,
        memoryCount: 18,
        libraryCount: 6,
      ),
    ];

    const conversations = <ConversationSummary>[
      ConversationSummary(
        id: 'conv-researcher',
        title: LocalizedText('研究员', 'Researcher'),
        botIds: <String>['bot-researcher'],
        tag: LocalizedText('调研', 'Research'),
        lastMessage: LocalizedText('正在整理三家供应商的 SSO 与价格对比…', 'Comparing SSO and pricing across three vendors…'),
        timeLabel: LocalizedText.same('09:41'),
        typing: true,
      ),
      ConversationSummary(
        id: 'conv-engineer',
        title: LocalizedText('工程师', 'Engineer'),
        botIds: <String>['bot-engineer'],
        tag: LocalizedText('研发', 'Dev'),
        lastMessage: LocalizedText(
            '构建已通过，已推送到 staging 分支，等你确认上线。', 'Build passed and pushed to staging — waiting for your go-live call.'),
        timeLabel: LocalizedText.same('09:20'),
        unread: 2,
      ),
      ConversationSummary(
        id: 'conv-weekly',
        title: LocalizedText('产品周会', 'Product Weekly'),
        botIds: <String>['bot-ops', 'bot-sales', 'bot-researcher'],
        subtitle: LocalizedText('3 个机器人', '3 bots'),
        lastMessage: LocalizedText('运营：周报草稿已放进资料库，请过目。', 'Operations: the weekly draft is in the library for review.'),
        timeLabel: LocalizedText('昨天', 'Yesterday'),
        muted: true,
      ),
      ConversationSummary(
        id: 'conv-sales',
        title: LocalizedText('销售', 'Sales'),
        botIds: <String>['bot-sales'],
        lastMessage: LocalizedText(
            '已把 12 位潜在客户的跟进邮件放进草稿，等你审阅。', 'Follow-up emails for 12 leads are drafted and waiting for review.'),
        timeLabel: LocalizedText('周二', 'Tue'),
      ),
      ConversationSummary(
        id: 'conv-finance',
        title: LocalizedText('财务', 'Finance'),
        botIds: <String>['bot-finance'],
        tag: LocalizedText('预算', 'Budget'),
        lastMessage: LocalizedText(
            '2027 预算表已更新 Q1 采购口径，请核对差旅项。', 'The 2027 budget now uses the Q1 procurement basis — please check travel.'),
        timeLabel: LocalizedText('周一', 'Mon'),
      ),
      ConversationSummary(
        id: 'conv-legal',
        title: LocalizedText('法务审阅', 'Legal Review'),
        botIds: <String>['bot-legal'],
        lastMessage: LocalizedText(
            'Acme 年度合同有 2 处数据驻留条款建议修订。', 'Two data-residency clauses in the Acme annual contract need revision.'),
        timeLabel: LocalizedText.same('12/21'),
        unread: 1,
      ),
      ConversationSummary(
        id: 'conv-home',
        title: LocalizedText('家居管家', 'Home Keeper'),
        botIds: <String>['bot-home'],
        section: ConversationSection.life,
        lastMessage:
            LocalizedText('客厅 22°C，已按你的习惯在 23:00 关好窗帘。', 'Living room at 22°C; blinds closed at 23:00 as usual.'),
        timeLabel: LocalizedText('周一', 'Mon'),
      ),
      ConversationSummary(
        id: 'conv-writer',
        title: LocalizedText('写作', 'Writer'),
        botIds: <String>['bot-writer'],
        section: ConversationSection.life,
        lastMessage:
            LocalizedText('第二章修改稿完成，标注了 6 处需要你确认的地方。', 'Chapter 2 revision is done, with 6 spots marked for you.'),
        timeLabel: LocalizedText.same('12/20'),
      ),
      ConversationSummary(
        id: 'conv-travel',
        title: LocalizedText('旅行规划', 'Trip Planner'),
        botIds: <String>['bot-travel'],
        section: ConversationSection.life,
        lastMessage: LocalizedText(
            '春节京都行程与酒店比价已存入资料库。', 'The Kyoto New Year itinerary and hotel comparison are in the library.'),
        timeLabel: LocalizedText.same('12/18'),
      ),
    ];

    const c = 'conv-researcher';
    const messages = <ChatMessage>[
      ChatMessage(
          id: 'm1',
          conversationId: c,
          role: ChatRole.system,
          kind: ChatBlockKind.timeDivider,
          text: LocalizedText('今天 09:08', 'Today 09:08')),
      ChatMessage(
          id: 'm2',
          conversationId: c,
          role: ChatRole.user,
          kind: ChatBlockKind.text,
          text: LocalizedText('先筛一下支持 SAML/OIDC 的供应商。', 'First, shortlist vendors that support SAML/OIDC.')),
      ChatMessage(
        id: 'm3',
        conversationId: c,
        role: ChatRole.assistant,
        kind: ChatBlockKind.text,
        text: LocalizedText('已筛出 3 家合规候选：**Northstar**、**Acme**、**Orbit**，需要核对含 SSO 年费吗？',
            'Found 3 compliant candidates: **Northstar**, **Acme**, **Orbit**. Should I check annual pricing with SSO?'),
      ),
      ChatMessage(
          id: 'm4',
          conversationId: c,
          role: ChatRole.system,
          kind: ChatBlockKind.timeDivider,
          text: LocalizedText.same('09:12')),
      ChatMessage(
        id: 'm5',
        conversationId: c,
        role: ChatRole.user,
        kind: ChatBlockKind.text,
        text: LocalizedText('对比 Northstar、Acme、Orbit 的 SSO 和年费，预算 200 美元内。',
            'Compare SSO and annual fees for Northstar, Acme and Orbit, budget under \$200.'),
      ),
      ChatMessage(
        id: 'm6',
        conversationId: c,
        role: ChatRole.tool,
        kind: ChatBlockKind.toolSummary,
        text: LocalizedText('已搜索 6 个网页，阅读 3 份定价页', 'Searched 6 pages, read 3 pricing pages'),
      ),
      ChatMessage(
        id: 'm7',
        conversationId: c,
        role: ChatRole.assistant,
        kind: ChatBlockKind.headline,
        text: LocalizedText('Northstar 最合适（含 SSO 低于预算 \$56）', 'Northstar fits best (SSO included, \$56 under budget)'),
        data: <String, Object?>{
          'body_zh': '三家中仅 Northstar 在标准版内含 SAML/OIDC，Acme 需附加安全包，Orbit 仅企业版开放。',
          'body_en':
              'Only Northstar includes SAML/OIDC in its standard plan; Acme needs a security add-on and Orbit reserves it for Enterprise.',
        },
      ),
      ChatMessage(
        id: 'm8',
        conversationId: c,
        role: ChatRole.assistant,
        kind: ChatBlockKind.metrics,
        data: <String, Object?>{
          'items': <Map<String, String>>[
            <String, String>{'value': '\$144', 'zh': '每年 · 含 SSO', 'en': 'per year · SSO'},
            <String, String>{'value': '−\$72', 'zh': '比 Acme 便宜', 'en': 'cheaper than Acme'},
            <String, String>{'value': '\$56', 'zh': '低于预算', 'en': 'under budget'},
          ],
        },
      ),
      ChatMessage(
        id: 'm9',
        conversationId: c,
        role: ChatRole.assistant,
        kind: ChatBlockKind.barChart,
        text: LocalizedText('年费对比（含 SSO）', 'Annual fee with SSO'),
        data: <String, Object?>{
          'unit_zh': '美元 / 年',
          'unit_en': 'USD / year',
          'bars': <Map<String, Object>>[
            <String, Object>{'label': 'Northstar', 'value': 144, 'highlight': true},
            <String, Object>{'label': 'Acme', 'value': 216},
            <String, Object>{'label': 'Orbit', 'value': 300},
          ],
        },
      ),
      ChatMessage(
        id: 'm10',
        conversationId: c,
        role: ChatRole.assistant,
        kind: ChatBlockKind.attachment,
        text: LocalizedText('供应商对比报告.pdf', 'Vendor comparison report.pdf'),
        data: <String, Object?>{
          'kind': 'pdf',
          'zh': '4 页 · 218 KB · 已存入资料库',
          'en': '4 pages · 218 KB · saved to library'
        },
      ),
      ChatMessage(
        id: 'm11',
        conversationId: c,
        role: ChatRole.assistant,
        kind: ChatBlockKind.question,
        text: LocalizedText('要我之后定期检查价格吗？发现变化会在这里通知你。',
            'Want me to re-check prices regularly? I will tell you here when something changes.'),
        data: <String, Object?>{
          'options': <Map<String, String>>[
            <String, String>{'zh': '每个工作日 08:00 巡检', 'en': 'Check every weekday at 08:00'},
            <String, String>{'zh': '只在价格或条款变化时提醒', 'en': 'Only notify on price or terms changes'},
          ],
          'hint_zh': '也可以在下方输入框中回答',
          'hint_en': 'Or answer in the composer below',
        },
      ),
    ];

    const needsMe = <NeedsMeItem>[
      NeedsMeItem(
        id: 'nm-approval',
        kind: NeedsMeKind.approval,
        title: LocalizedText('Q1 供应商选型方案 v2', 'Q1 vendor selection plan v2'),
        meta: LocalizedText('研究员 · 2 小时前 · 预算 ¥1,500', 'Researcher · 2h ago · budget ¥1,500'),
        botId: 'bot-researcher',
        actionLabel: LocalizedText('去批准', 'Approve'),
      ),
      NeedsMeItem(
        id: 'nm-decision',
        kind: NeedsMeKind.decision,
        title: LocalizedText('是否续订 Acme 年度合同', 'Renew the Acme annual contract?'),
        meta: LocalizedText('运营 · 截止 明天', 'Operations · due tomorrow'),
        botId: 'bot-ops',
        actionLabel: LocalizedText('去决策', 'Decide'),
      ),
      NeedsMeItem(
        id: 'nm-acceptance',
        kind: NeedsMeKind.acceptance,
        title: LocalizedText('官网首页改版文案', 'Homepage redesign copy'),
        meta: LocalizedText('写作 · 3 份交付物 · 预审通过', 'Writer · 3 deliverables · pre-review passed'),
        botId: 'bot-writer',
        actionLabel: LocalizedText('去验收', 'Review'),
      ),
    ];

    const todos = <NeedsMeItem>[
      NeedsMeItem(
        id: 'todo-expense',
        kind: NeedsMeKind.todo,
        title: LocalizedText('给财务发 12 月报销单', 'Send December expenses to Finance'),
        meta: LocalizedText('截止 今天 18:00', 'Due today 18:00'),
        snoozeOptions: <LocalizedText>[
          LocalizedText('明天', 'Tomorrow'),
          LocalizedText('3 天后', 'In 3 days'),
          LocalizedText('下周', 'Next week'),
        ],
      ),
    ];

    const outcomes = <OutcomeSummary>[
      OutcomeSummary(
        id: 'oc-login',
        title: LocalizedText('移动端登录流程重构', 'Mobile sign-in flow rebuild'),
        status: LocalizedText('执行 4/7 · 正在跑端到端测试', 'Step 4/7 · running end-to-end tests'),
        stepsDone: 4,
        stepsTotal: 7,
        due: LocalizedText.same('12/31'),
        botId: 'bot-engineer',
      ),
      OutcomeSummary(
        id: 'oc-leads',
        title: LocalizedText('华东区潜在客户跟进', 'East China lead follow-up'),
        status: LocalizedText('等待外部回复 · 12 封邮件已发出', 'Waiting on replies · 12 emails sent'),
        stepsDone: 1,
        stepsTotal: 3,
        due: LocalizedText.same('1/10'),
        botId: 'bot-sales',
      ),
      OutcomeSummary(
        id: 'oc-budget',
        title: LocalizedText('2027 年度部门预算汇总', '2027 department budget roll-up'),
        status: LocalizedText('执行 2/5 · 核对各组云资源账单', 'Step 2/5 · reconciling cloud bills'),
        stepsDone: 2,
        stepsTotal: 5,
        due: LocalizedText.same('1/05'),
        botId: 'bot-finance',
      ),
    ];

    final events = <CalendarEvent>[
      CalendarEvent(
        id: 'ev-q1',
        date: d,
        title: const LocalizedText('Q1 供应商选型方案 截止', 'Q1 vendor selection plan due'),
        kind: CalendarEventKind.goalDue,
        meta: const LocalizedText('研究员 · 预算 ¥1,500', 'Researcher · budget ¥1,500'),
        botId: 'bot-researcher',
      ),
      CalendarEvent(
        id: 'ev-price',
        date: d,
        timeLabel: '08:00',
        title: const LocalizedText('每日价格巡检', 'Daily price check'),
        kind: CalendarEventKind.routine,
        meta: const LocalizedText('研究员 · 已完成', 'Researcher · done'),
        botId: 'bot-researcher',
      ),
      CalendarEvent(
        id: 'ev-acme',
        date: d,
        timeLabel: '10:30',
        title: const LocalizedText('确认 Acme 续约条款', 'Confirm Acme renewal terms'),
        kind: CalendarEventKind.humanTask,
        meta: const LocalizedText('运营 · 等你回执', 'Operations · awaiting your receipt'),
        botId: 'bot-ops',
      ),
      CalendarEvent(
        id: 'ev-review',
        date: d,
        timeLabel: '14:00',
        title: const LocalizedText('产品评审会', 'Product review meeting'),
        kind: CalendarEventKind.external,
        meta: const LocalizedText('工作日历 · 会议室 B', 'Work calendar · Room B'),
      ),
      CalendarEvent(
        id: 'ev-expense',
        date: d,
        timeLabel: '18:00',
        title: const LocalizedText('给财务发 12 月报销单', 'Send December expenses to Finance'),
        kind: CalendarEventKind.todo,
        meta: const LocalizedText('本人 · 今日到期', 'Me · due today'),
      ),
      CalendarEvent(
        id: 'ev-overdue-1',
        date: day(-3),
        title: const LocalizedText('提交 Q4 复盘', 'Submit Q4 retrospective'),
        kind: CalendarEventKind.todo,
        meta: const LocalizedText('本人 · 已逾期', 'Me · overdue'),
        overdue: true,
      ),
      CalendarEvent(
        id: 'ev-overdue-2',
        date: day(-1),
        timeLabel: '17:00',
        title: const LocalizedText('签收云电脑交付清单', 'Sign off cloud computer handover'),
        kind: CalendarEventKind.humanTask,
        meta: const LocalizedText('工程师 · 等你回执', 'Engineer · awaiting your receipt'),
        botId: 'bot-engineer',
        overdue: true,
      ),
      CalendarEvent(
        id: 'ev-weekly',
        date: day(3),
        timeLabel: '09:00',
        title: const LocalizedText('行业周报草稿生成', 'Industry weekly draft'),
        kind: CalendarEventKind.routine,
        meta: const LocalizedText('运营 · 定时任务', 'Operations · routine'),
        botId: 'bot-ops',
      ),
      CalendarEvent(
        id: 'ev-login-due',
        date: day(6),
        title: const LocalizedText('移动端登录流程重构 截止', 'Mobile sign-in rebuild due'),
        kind: CalendarEventKind.goalDue,
        meta: const LocalizedText('工程师', 'Engineer'),
        botId: 'bot-engineer',
      ),
      CalendarEvent(
        id: 'ev-standup',
        date: day(4),
        timeLabel: '10:00',
        title: const LocalizedText('季度规划会', 'Quarterly planning'),
        kind: CalendarEventKind.external,
        meta: const LocalizedText('工作日历', 'Work calendar'),
      ),
    ];

    const library = <LibraryEntry>[
      LibraryEntry(
        id: 'lib-vendor-pdf',
        title: LocalizedText('供应商对比报告', 'Vendor comparison report'),
        kind: LibraryKind.pdf,
        meta: LocalizedText('研究员 · 关联 1 个目标', 'Researcher · 1 linked goal'),
        botId: 'bot-researcher',
        pinned: true,
        linkedGoals: 1,
        sizeLabel: '218 KB',
      ),
      LibraryEntry(
        id: 'lib-budget-xlsx',
        title: LocalizedText('2027 预算表', '2027 budget'),
        kind: LibraryKind.xlsx,
        meta: LocalizedText('财务 · 关联 2 个目标', 'Finance · 2 linked goals'),
        botId: 'bot-finance',
        pinned: true,
        linkedGoals: 2,
        sizeLabel: '96 KB',
      ),
      LibraryEntry(
        id: 'lib-hero-png',
        title: LocalizedText.same('官网首屏插画.png'),
        kind: LibraryKind.image,
        meta: LocalizedText('写作 · 3 小时前', 'Writer · 3h ago'),
        botId: 'bot-writer',
        sizeLabel: '1.2 MB',
      ),
      LibraryEntry(
        id: 'lib-roadmap-pptx',
        title: LocalizedText('Q1 产品路线图.pptx', 'Q1 product roadmap.pptx'),
        kind: LibraryKind.pptx,
        meta: LocalizedText('运营 · 昨天', 'Operations · yesterday'),
        botId: 'bot-ops',
        linkedGoals: 1,
        sizeLabel: '3.4 MB',
      ),
      LibraryEntry(
        id: 'lib-weekly-note',
        title: LocalizedText('产品周会纪要', 'Product weekly notes'),
        kind: LibraryKind.note,
        meta: LocalizedText('产品周会 · 周二', 'Product Weekly · Tue'),
        preview: LocalizedText('· 移动端先定原型\n· 登录流程本周联调\n· 预算表周五定稿',
            '· Lock mobile mockups first\n· Sign-in integration this week\n· Budget final on Friday'),
      ),
      LibraryEntry(
        id: 'lib-login-mp4',
        title: LocalizedText('登录流程录屏.mp4', 'Sign-in walkthrough.mp4'),
        kind: LibraryKind.video,
        meta: LocalizedText('工程师 · 周一', 'Engineer · Mon'),
        botId: 'bot-engineer',
        sizeLabel: '2:14',
      ),
      LibraryEntry(
        id: 'lib-acme-docx',
        title: LocalizedText('Acme 合同修订.docx', 'Acme contract redline.docx'),
        kind: LibraryKind.docx,
        meta: LocalizedText('法务审阅 · 12/21', 'Legal Review · 12/21'),
        botId: 'bot-legal',
        preview: LocalizedText('第 7.2 条数据驻留与违约金上限批注…', 'Notes on §7.2 data residency and liability cap…'),
      ),
      LibraryEntry(
        id: 'lib-sso-json',
        title: LocalizedText('SSO 配置样例.json', 'SSO config sample.json'),
        kind: LibraryKind.json,
        meta: LocalizedText('工程师 · 12/19', 'Engineer · 12/19'),
        botId: 'bot-engineer',
        preview: LocalizedText.same('{ "region": "cn",\n  "sso": "oidc" }'),
      ),
    ];

    const plugins = <PluginItem>[
      PluginItem(
        id: 'siyuan',
        name: LocalizedText('思源笔记', 'SiYuan Notes'),
        description: LocalizedText('让机器人读写知识库 · 40 个工具', 'Let bots read and write your notes · 40 tools'),
        category: LocalizedText('效率', 'Productivity'),
        state: PluginConnectionState.notInstalled,
        iconKey: 'book',
        featured: true,
        toolsCount: 40,
        publisher: LocalizedText('BotSeat 官方 · 内置连接器', 'BotSeat official · built-in connector'),
      ),
      PluginItem(
        id: 'home-assistant',
        name: LocalizedText.same('Home Assistant'),
        description: LocalizedText('控制家中设备，接收事件唤醒', 'Control devices and wake bots on home events'),
        category: LocalizedText('智能家居', 'Smart home'),
        state: PluginConnectionState.installed,
        iconKey: 'house',
        featured: true,
        publisher: LocalizedText('智能家居 · 实时推送', 'Smart home · live push'),
      ),
      PluginItem(
        id: 'feishu',
        name: LocalizedText('飞书', 'Feishu'),
        description: LocalizedText('收发消息、读写文档与日程', 'Messages, docs and calendars'),
        category: LocalizedText('通讯', 'Messaging'),
        state: PluginConnectionState.connected,
        iconKey: 'message',
        accounts: 2,
      ),
      PluginItem(
        id: 'wechat',
        name: LocalizedText('微信', 'WeChat'),
        description: LocalizedText('扫码绑定，机器人代你回复消息', 'Scan to link; bots reply on your behalf'),
        category: LocalizedText('通讯', 'Messaging'),
        state: PluginConnectionState.needsScan,
        iconKey: 'message',
      ),
      PluginItem(
        id: 'amap',
        name: LocalizedText('高德地图', 'Amap'),
        description: LocalizedText('路线规划、周边搜索与地点卡片', 'Routes, nearby search and place cards'),
        category: LocalizedText('效率', 'Productivity'),
        state: PluginConnectionState.notInstalled,
        iconKey: 'map',
      ),
      PluginItem(
        id: 'google-drive',
        name: LocalizedText.same('Google Drive'),
        description: LocalizedText('在对话中选择网盘文件发给机器人', 'Pick Drive files to send to bots in chat'),
        category: LocalizedText('网盘', 'Storage'),
        state: PluginConnectionState.expired,
        iconKey: 'cloud',
        accounts: 1,
      ),
      PluginItem(
        id: 'github',
        name: LocalizedText.same('GitHub'),
        description: LocalizedText('Issue、PR 评审与仓库代码检索', 'Issues, PR reviews and code search'),
        category: LocalizedText('开发', 'Developer'),
        state: PluginConnectionState.notInstalled,
        iconKey: 'code',
      ),
      PluginItem(
        id: 'mail',
        name: LocalizedText('邮件', 'Mail'),
        description: LocalizedText('IMAP / SMTP 收发与草稿审阅', 'IMAP / SMTP mail and draft review'),
        category: LocalizedText('通讯', 'Messaging'),
        state: PluginConnectionState.notInstalled,
        iconKey: 'mail',
      ),
      PluginItem(
        id: 'linear',
        name: LocalizedText.same('Linear'),
        description: LocalizedText('同步研发缺陷、里程碑与自动分派', 'Sync issues, milestones and triage'),
        category: LocalizedText('开发', 'Developer'),
        state: PluginConnectionState.notInstalled,
        iconKey: 'list',
      ),
      PluginItem(
        id: 'notion',
        name: LocalizedText.same('Notion'),
        description: LocalizedText('检索团队 Wiki 与数据库属性写入', 'Search team wikis and write database properties'),
        category: LocalizedText('效率', 'Productivity'),
        state: PluginConnectionState.notInstalled,
        iconKey: 'doc',
      ),
    ];

    const communityPlugins = <OnlineMarketplaceApp>[
      OnlineMarketplaceApp(
        id: 'github:botseat-community/weather-helper',
        source: 'github_community',
        title: 'weather-helper',
        titleZh: '社区天气助手',
        description: 'Query city weather and save favorite cities for your Bot',
        descriptionZh: '通过 GitHub topic `botseat-plugin` 收录的城市天气查询与常用城市插件',
        version: '1.2.0',
        websiteUrl: 'https://github.com/botseat-community/weather-helper',
        repositoryUrl: 'https://github.com/botseat-community/weather-helper',
        installKind: 'github_package',
        packageUrl: 'https://codeload.github.com/botseat-community/weather-helper/zip/refs/heads/main',
        requiresLocalConfirm: true,
        appSlug: 'weather-helper',
        fields: <OnlineMarketplaceField>[
          OnlineMarketplaceField(
            key: 'DEFAULT_CITY',
            label: '默认城市',
            description: '未指定城市时默认查询的城市名',
            defaultValue: 'Shanghai',
          ),
          OnlineMarketplaceField(
            key: 'WEATHER_API_KEY',
            label: 'API Key',
            description: '可选：外部天气服务密钥（加密保存）',
            secret: true,
          ),
        ],
      ),
    ];

    const onlineMarketApps = <OnlineMarketplaceApp>[
      ...communityPlugins,
      OnlineMarketplaceApp(
        id: 'mcp-registry:com.notion/mcp',
        source: 'mcp_registry',
        title: 'Notion MCP',
        titleZh: 'Notion 官方 MCP',
        description: 'Search, read and organize Notion pages and databases',
        descriptionZh: '通过官方远程 MCP 检索与整理 Notion 知识库页面',
        version: '1.0.0',
        websiteUrl: 'https://www.notion.so',
        installKind: 'remote_key',
        endpointUrl: 'https://mcp.notion.com/mcp',
        fields: <OnlineMarketplaceField>[
          OnlineMarketplaceField(
            key: 'header:Authorization',
            label: 'Notion Token',
            target: 'header',
            headerName: 'Authorization',
            valueTemplate: 'Bearer {value}',
            requiredField: true,
            secret: true,
          ),
        ],
      ),
      OnlineMarketplaceApp(
        id: 'modelscope:@amap/amap-maps',
        source: 'modelscope',
        title: 'Amap Maps',
        titleZh: '高德地图 MCP',
        description: 'Maps, geocoding and route planning via ModelScope',
        descriptionZh: '魔搭社区官方高德地图 MCP，支持路线规划与周边检索',
        version: '1.0.0',
        websiteUrl: 'https://www.modelscope.cn/mcp/servers/@amap/amap-maps',
        installKind: 'local_package',
        packageCommand: 'npx',
        packageArgs: <String>['-y', '@amap/amap-maps-mcp-server'],
        requiresLocalConfirm: true,
        fields: <OnlineMarketplaceField>[
          OnlineMarketplaceField(
            key: 'env:AMAP_MAPS_API_KEY',
            label: 'AMAP API Key',
            requiredField: true,
            secret: true,
          ),
        ],
      ),
    ];

    const pluginSources = <PluginSourceSummary>[
      PluginSourceSummary(
        id: 'src-community',
        name: 'BotSeat 社区精选源',
        url: 'https://plugins.botseat.dev/index.json',
        enabled: true,
        pluginCount: 12,
      ),
    ];

    const routines = <RoutineItem>[
      RoutineItem(
        id: 'rt-price',
        botId: 'bot-researcher',
        title: LocalizedText('检查供应商价格', 'Check vendor prices'),
        schedule: LocalizedText('每个工作日 08:00', 'Weekdays 08:00'),
        nextRun: LocalizedText('下次 明天', 'Next: tomorrow'),
      ),
      RoutineItem(
        id: 'rt-weekly',
        botId: 'bot-researcher',
        title: LocalizedText('行业周报', 'Industry weekly'),
        schedule: LocalizedText('每周一 09:00', 'Mondays 09:00'),
      ),
      RoutineItem(
        id: 'rt-brief',
        botId: 'bot-researcher',
        title: LocalizedText('每日行业简报', 'Daily industry brief'),
        schedule: LocalizedText('每天 08:00', 'Daily 08:00'),
        enabled: false,
      ),
      RoutineItem(
        id: 'rt-ops-weekly',
        botId: 'bot-ops',
        title: LocalizedText('行业周报草稿生成', 'Industry weekly draft'),
        schedule: LocalizedText('每周一 09:00', 'Mondays 09:00'),
        nextRun: LocalizedText('下次 下周一', 'Next: next Monday'),
      ),
      RoutineItem(
        id: 'rt-home-blinds',
        botId: 'bot-home',
        title: LocalizedText('晚间关窗帘', 'Close blinds at night'),
        schedule: LocalizedText('每天 23:00', 'Daily 23:00'),
        nextRun: LocalizedText('下次 今天 23:00', 'Next: today 23:00'),
      ),
    ];

    const memories = <BotMemory>[
      BotMemory(
        id: 'mem-1',
        botId: 'bot-researcher',
        kind: MemoryKind.preference,
        text: LocalizedText('报告用中文，结论先行，表格优先', 'Reports in Chinese, conclusions first, tables preferred'),
      ),
      BotMemory(
        id: 'mem-2',
        botId: 'bot-researcher',
        kind: MemoryKind.fact,
        text: LocalizedText('团队工具预算：每年 200 美元以内', 'Team tooling budget: under \$200 per year'),
      ),
      BotMemory(
        id: 'mem-3',
        botId: 'bot-researcher',
        kind: MemoryKind.rule,
        text:
            LocalizedText('引用外部定价必须附官方链接与币种换算', 'External pricing must cite the official link and currency conversion'),
      ),
      BotMemory(
        id: 'mem-4',
        botId: 'bot-home',
        kind: MemoryKind.preference,
        text: LocalizedText('晚上 23:00 后保持客厅 22°C', 'Keep the living room at 22°C after 23:00'),
      ),
    ];

    const tasks = <ActiveTask>[
      ActiveTask(
        id: 'task-vendor',
        botId: 'bot-researcher',
        title: LocalizedText('整理三家供应商价格对比', 'Compare pricing across three vendors'),
        detail: LocalizedText('第 3 步，共 5 步 · 阅读定价页', 'Step 3 of 5 · reading pricing pages'),
        step: 3,
        totalSteps: 5,
      ),
      ActiveTask(
        id: 'task-brief',
        botId: 'bot-researcher',
        title: LocalizedText('每日行业简报', 'Daily industry brief'),
        detail: LocalizedText('排队中 · 08:00 自动开始', 'Queued · starts at 08:00'),
        queued: true,
      ),
      ActiveTask(
        id: 'task-e2e',
        botId: 'bot-engineer',
        title: LocalizedText('移动端登录端到端测试', 'Mobile sign-in E2E tests'),
        detail: LocalizedText('第 4 步，共 7 步 · 运行测试', 'Step 4 of 7 · running tests'),
        step: 4,
        totalSteps: 7,
      ),
    ];

    final now = DateTime.now();
    DateTime todayAt(int hour, int minute) => DateTime(now.year, now.month, now.day, hour, minute);
    final prevDay = DateTime(now.year, now.month, now.day - 1, 17, 42);
    final prevDayEarly = DateTime(now.year, now.month, now.day - 1, 3, 0);
    final twoDaysAgo = DateTime(now.year, now.month, now.day - 2, 15, 20);
    final twoDaysAgoMorning = DateTime(now.year, now.month, now.day - 2, 9, 12);
    final threeDaysAgo = DateTime(now.year, now.month, now.day - 3, 9, 0);

    final runExportPdf = ActivityRunRecord(
      id: 'run-export-pdf',
      botId: 'bot-researcher',
      status: 'failed',
      origin: 'user',
      title: '导出竞品报告 PDF',
      detail: '无法写入 /workspace/竞品报告.pdf：磁盘空间不足。',
      startedAt: prevDay,
      updatedAt: prevDay.add(const Duration(minutes: 1, seconds: 5)),
    );

    final runVendorCompare = ActivityRunRecord(
      id: 'task-vendor',
      botId: 'bot-researcher',
      status: 'running',
      origin: 'user',
      title: '整理三家供应商价格对比',
      detail: '阅读定价页',
      startedAt: now.subtract(const Duration(minutes: 1, seconds: 12)),
      updatedAt: now,
    );

    final runReplyMsg = ActivityRunRecord(
      id: 'run-reply-msg',
      botId: 'bot-researcher',
      status: 'completed',
      origin: 'user',
      title: '',
      startedAt: todayAt(10, 5),
      updatedAt: todayAt(10, 5).add(const Duration(seconds: 8)),
    );

    final researcherRuns = <ActivityRunRecord>[
      runVendorCompare,
      ActivityRunRecord(
        id: 'task-brief',
        botId: 'bot-researcher',
        status: 'queued',
        origin: 'routine',
        title: '行业周报',
        startedAt: todayAt(10, 30),
        updatedAt: todayAt(10, 30),
      ),
      runReplyMsg,
      ActivityRunRecord(
        id: 'run-daily-brief',
        botId: 'bot-researcher',
        status: 'completed',
        origin: 'routine',
        title: '每日行业简报',
        startedAt: todayAt(8, 0),
        updatedAt: todayAt(8, 2).add(const Duration(seconds: 14)),
      ),
      runExportPdf,
      ActivityRunRecord(
        id: 'run-dream',
        botId: 'bot-researcher',
        status: 'completed',
        origin: 'curation',
        title: '',
        startedAt: prevDayEarly,
        updatedAt: prevDayEarly.add(const Duration(minutes: 3, seconds: 40)),
      ),
      ActivityRunRecord(
        id: 'run-subtask',
        botId: 'bot-researcher',
        status: 'cancelled',
        origin: 'subagent',
        title: '',
        startedAt: twoDaysAgo,
        updatedAt: twoDaysAgo.add(const Duration(seconds: 21)),
      ),
      ActivityRunRecord(
        id: 'run-voice-digest',
        botId: 'bot-researcher',
        status: 'interrupted',
        origin: 'voice_digest_silent',
        title: '',
        startedAt: twoDaysAgoMorning,
        updatedAt: twoDaysAgoMorning.add(const Duration(seconds: 5)),
      ),
      ActivityRunRecord(
        id: 'run-greeting',
        botId: 'bot-researcher',
        status: 'completed',
        origin: 'greeting',
        title: '',
        startedAt: threeDaysAgo,
        updatedAt: threeDaysAgo.add(const Duration(seconds: 6)),
      ),
    ];

    final runDetails = <String, ActivityRunDetail>{
      'run-export-pdf': ActivityRunDetail(
        task: runExportPdf,
        ops: <ActivityRunOp>[
          ActivityRunOp(
            id: 'op-search',
            sequence: 1,
            kind: 'tool',
            status: 'completed',
            title: 'WebSearch',
            toolName: 'WebSearch',
            repeatCount: 3,
            createdAt: prevDay.subtract(const Duration(minutes: 2)),
            endedAt: prevDay.subtract(const Duration(minutes: 1, seconds: 54)),
            input: '{"query": "Northstar Acme Orbit SSO pricing 2026"}',
            output: 'Found 6 pricing pages.',
          ),
          ActivityRunOp(
            id: 'op-fetch',
            sequence: 2,
            kind: 'tool',
            status: 'completed',
            title: 'WebFetch',
            toolName: 'WebFetch',
            createdAt: prevDay.subtract(const Duration(minutes: 1)),
            endedAt: prevDay.subtract(const Duration(seconds: 56)),
            input: '{"url": "https://northstar.example/pricing"}',
            output: 'Standard plan: \$144/year with SAML/OIDC included.',
          ),
          ActivityRunOp(
            id: 'op-think',
            sequence: 3,
            kind: 'reasoning',
            status: 'completed',
            title: 'reasoning',
            repeatCount: 2,
            createdAt: prevDay.subtract(const Duration(seconds: 50)),
            endedAt: prevDay.subtract(const Duration(seconds: 38)),
          ),
          ActivityRunOp(
            id: 'op-write',
            sequence: 4,
            kind: 'tool',
            status: 'failed',
            title: 'write',
            toolName: 'write',
            detail: '无法写入 /workspace/竞品报告.pdf：磁盘空间不足。',
            createdAt: prevDay,
            endedAt: prevDay.add(const Duration(seconds: 3)),
            input: '{"path": "/workspace/竞品报告.pdf",\n "content": "# 竞品价格对比\\n..."}',
            output: 'ENOSPC: no space left on device, write',
          ),
          ActivityRunOp(
            id: 'op-reply',
            sequence: 5,
            kind: 'agent_message',
            status: 'completed',
            title: 'agent_message',
            createdAt: prevDay.add(const Duration(seconds: 4)),
            endedAt: prevDay.add(const Duration(seconds: 5)),
          ),
        ],
      ),
      'task-vendor': ActivityRunDetail(
        task: runVendorCompare,
        ops: <ActivityRunOp>[
          ActivityRunOp(
            id: 'op-v-search',
            sequence: 1,
            kind: 'tool',
            status: 'completed',
            title: 'WebSearch',
            toolName: 'WebSearch',
            createdAt: now.subtract(const Duration(minutes: 1, seconds: 10)),
            endedAt: now.subtract(const Duration(minutes: 1, seconds: 4)),
            input: '{"query": "vendor pricing comparison"}',
            output: 'Fetched 3 vendor sources.',
          ),
          ActivityRunOp(
            id: 'op-v-fetch',
            sequence: 2,
            kind: 'tool',
            status: 'running',
            title: 'WebFetch',
            toolName: 'WebFetch',
            createdAt: now.subtract(const Duration(seconds: 28)),
            input: '{"url": "https://acme.example/enterprise-sso"}',
          ),
        ],
      ),
      'run-reply-msg': ActivityRunDetail(
        task: runReplyMsg,
        ops: <ActivityRunOp>[
          ActivityRunOp(
            id: 'op-direct-reply',
            sequence: 1,
            kind: 'agent_message',
            status: 'completed',
            title: 'agent_message',
            createdAt: todayAt(10, 5),
            endedAt: todayAt(10, 5).add(const Duration(seconds: 8)),
          ),
        ],
      ),
    };

    const computers = <CloudComputerInfo>[
      CloudComputerInfo(
        id: 'comp-default',
        name: '办公室 Mac mini',
        isDefault: true,
        lifecycleState: 'ready',
        status: 'ready',
      ),
      CloudComputerInfo(
        id: 'comp-linux-01',
        name: '云端沙箱 #1',
        isDefault: false,
        lifecycleState: 'ready',
        status: 'ready',
      ),
      CloudComputerInfo(
        id: 'comp-lab',
        name: '实验室主机',
        isDefault: false,
        lifecycleState: 'degraded',
        status: 'unavailable',
      ),
    ];

    const providers = <ModelProviderSummary>[
      ModelProviderSummary(
        id: 'anthropic',
        presetId: 'anthropic',
        icon: 'anthropic',
        name: 'Anthropic',
        detail: LocalizedText('Claude Sonnet 5.5 · 已连接', 'Claude Sonnet 5.5 · connected'),
      ),
      ModelProviderSummary(
        id: 'openai',
        presetId: 'openai',
        icon: 'openai',
        name: 'OpenAI',
        detail: LocalizedText('3 个模型 · 已连接', '3 models · connected'),
      ),
      ModelProviderSummary(
        id: 'deepseek',
        presetId: 'deepseek-api',
        icon: 'deepseek-color',
        name: 'DeepSeek',
        detail: LocalizedText('余额不足，请充值', 'Low balance — top up'),
        warning: true,
      ),
      ModelProviderSummary(
        id: 'ollama',
        presetId: 'ollama-local',
        icon: 'ollama',
        name: 'Ollama',
        detail: LocalizedText('本地 · 2 个模型', 'Local · 2 models'),
        local: true,
      ),
    ];

    const dailyTotals = <int>[
      120000,
      98000,
      143000,
      210000,
      88000,
      40000,
      35000,
      160000,
      175000,
      190000,
      132000,
      150000,
      60000,
      52000,
      181000,
      205000,
      198000,
      220000,
      170000,
      75000,
      66000,
      240000,
      230000,
      260000,
      180000,
    ];

    String isoDay(DateTime dt) =>
        '${dt.year}-${dt.month.toString().padLeft(2, '0')}-${dt.day.toString().padLeft(2, '0')}';

    final monthBuckets = <PersonalUsagePeriodBucket>[
      for (var i = 0; i < dailyTotals.length; i++)
        PersonalUsagePeriodBucket(
          bucket: isoDay(day(i - (dailyTotals.length - 1))),
          totalTokens: dailyTotals[i],
          inputTokens: (dailyTotals[i] * 0.72).round(),
          outputTokens: dailyTotals[i] - (dailyTotals[i] * 0.72).round(),
          invocationCount: (dailyTotals[i] / 12000).round().clamp(1, 99),
          knownInvocationCount: (dailyTotals[i] / 12000).round().clamp(1, 99),
        ),
    ];

    final monthDetails = PersonalTokenUsageDetails(
      period: PersonalUsagePeriod.currentMonth,
      granularity: PersonalUsageGranularity.day,
      status: 'ready',
      summary: const PersonalUsageSummaryData(
        status: 'ready',
        totalTokens: 4200000,
        inputTokens: 3024000,
        cacheReadTokens: 1209600,
        outputTokens: 1176000,
        reasoningTokens: 211680,
        invocationCount: 342,
        knownInvocationCount: 342,
        unknownInvocationCount: 0,
      ),
      byPeriod: monthBuckets,
      byModel: const <PersonalUsageModelRow>[
        PersonalUsageModelRow(
          providerId: 'anthropic',
          providerName: 'Anthropic',
          modelId: 'claude-sonnet-5.5',
          modelName: 'Claude Sonnet 5.5',
          totalTokens: 2480000,
          inputTokens: 1785600,
          outputTokens: 694400,
          invocationCount: 196,
          knownInvocationCount: 196,
        ),
        PersonalUsageModelRow(
          providerId: 'openai',
          providerName: 'OpenAI',
          modelId: 'gpt-5.5',
          modelName: 'GPT-5.5',
          totalTokens: 1180000,
          inputTokens: 849600,
          outputTokens: 330400,
          invocationCount: 98,
          knownInvocationCount: 98,
        ),
        PersonalUsageModelRow(
          providerId: 'deepseek-api',
          providerName: 'DeepSeek',
          modelId: 'deepseek-v4',
          modelName: 'DeepSeek V4',
          totalTokens: 540000,
          inputTokens: 388800,
          outputTokens: 151200,
          invocationCount: 48,
          knownInvocationCount: 48,
        ),
      ],
      byBot: const <PersonalUsageBotRow>[
        PersonalUsageBotRow(
          botId: 'bot-researcher',
          botName: '研究员',
          totalTokens: 2100000,
          inputTokens: 1512000,
          outputTokens: 588000,
          invocationCount: 168,
          knownInvocationCount: 168,
        ),
        PersonalUsageBotRow(
          botId: 'bot-engineer',
          botName: '工程师',
          totalTokens: 1650000,
          inputTokens: 1188000,
          outputTokens: 462000,
          invocationCount: 132,
          knownInvocationCount: 132,
        ),
        PersonalUsageBotRow(
          botId: '__system__',
          system: true,
          totalTokens: 450000,
          inputTokens: 324000,
          outputTokens: 126000,
          invocationCount: 42,
          knownInvocationCount: 42,
        ),
      ],
      byTaskType: const <PersonalUsageTaskTypeRow>[
        PersonalUsageTaskTypeRow(
          taskType: 'chat',
          totalTokens: 2760000,
          inputTokens: 1987200,
          outputTokens: 772800,
          invocationCount: 226,
          knownInvocationCount: 226,
        ),
        PersonalUsageTaskTypeRow(
          taskType: 'routine',
          totalTokens: 980000,
          inputTokens: 705600,
          outputTokens: 274400,
          invocationCount: 84,
          knownInvocationCount: 84,
        ),
        PersonalUsageTaskTypeRow(
          taskType: 'cloud_computer',
          totalTokens: 320000,
          inputTokens: 230400,
          outputTokens: 89600,
          invocationCount: 22,
          knownInvocationCount: 22,
        ),
        PersonalUsageTaskTypeRow(
          taskType: 'other',
          totalTokens: 140000,
          inputTokens: 100800,
          outputTokens: 39200,
          invocationCount: 10,
          knownInvocationCount: 10,
        ),
      ],
    );

    final tokenUsage = TokenUsageSummary(
      monthTotal: 4200000,
      dailyTotals: dailyTotals,
      today: 180000,
      thisWeek: 936000,
      lastMonth: null,
      status: 'ready',
      inputTokens: 3024000,
      outputTokens: 1176000,
      invocationCount: 342,
      knownInvocationCount: 342,
      unknownInvocationCount: 0,
      windowLabel: 'current_month',
      updatedAt: '2026-12-29T10:30:00Z',
      detailsByPeriod: <PersonalUsagePeriod, PersonalTokenUsageDetails>{PersonalUsagePeriod.currentMonth: monthDetails},
    );

    return AppSeed(
      user: const AppUser(id: 'user-jackson', displayName: 'Jackson', username: 'jackson'),
      spaces: const <SavedSpace>[
        SavedSpace(
          id: 'space-personal',
          kind: SpaceKind.personal,
          name: LocalizedText('个人空间', 'Personal'),
          serverUrl: 'https://home.botseat.dev',
        ),
        SavedSpace(
          id: 'space-xinghe',
          kind: SpaceKind.enterprise,
          name: LocalizedText('星河科技', 'Xinghe Tech'),
          serverUrl: 'https://hub.xinghe.example',
          enterpriseName: '星河科技',
        ),
      ],
      bots: bots,
      conversations: conversations,
      messages: messages,
      needsMe: needsMe,
      todos: todos,
      outcomes: outcomes,
      outcomeStats: const OutcomeStats(needsMe: 3, inProgress: 5, dueThisWeek: 2, doneThisWeek: 7),
      events: events,
      library: library,
      plugins: plugins,
      communityPlugins: communityPlugins,
      onlineMarketApps: onlineMarketApps,
      pluginSources: pluginSources,
      routines: routines,
      memories: memories,
      tasks: tasks,
      runLogs: <String, List<ActivityRunRecord>>{'bot-researcher': researcherRuns},
      runDetails: runDetails,
      computers: computers,
      providers: providers,
      tokenUsage: tokenUsage,
      settings: const AppSettingsValues(),
    );
  }
}
