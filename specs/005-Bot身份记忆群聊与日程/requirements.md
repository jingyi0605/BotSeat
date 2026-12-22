# 需求文档 - Bot 身份记忆、群聊接力、统筹群与日程

状态：Ready for Review

## 简介

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 中的 `FP-026` ～ `FP-037`，构建 BotSeat Rust 轻量化架构的核心协作业务层。它解决数字员工在个人空间与企业空间日常工作中的四大核心诉求：

- **可演进且可控的 Bot 个体能力**：每个 Bot 独占归属一位所有者，可自主维护身份认知与分层记忆，但全部改动可见、可追溯、可一键回滚，并辅以每日自动整理与长对话无损压缩、跨 Bot 共享技能库；
- **低延迟、富交互的私聊体验**：支持私聊文本直出与毫秒级流式预览、静默回复自动净化，以及强一致的提问卡片、敏感表单直填卡、安全凭据输入卡和交互式地图/评分媒体卡片；
- **有秩序的多 Bot 协同与子代理派发**：除经典 6 人接力群与 Bot 间点对点协作（`agent_dm` / A2A）外，提供支持 24 人的统筹群模式（管理员派活、并行栅栏、群 Goal 阶段验收、群共享记忆）与防重复劳动的群任务看板，以及受严格工具隔离保护的子代理系统；
- **跨设备时间与自动化闭环**：提供支持时区感知 `cron` / `interval` / `event` 的例行任务引擎、专属及第三方 Automation Webhooks，以及统一日程聚合视图、只读 iCalendar 订阅和标准 CalDAV 双向同步。

本能力服务个人自托管用户、企业空间员工与多 Bot 协作团队，所有业务规则在 `crates/botseat-core`、`crates/botseat-db`、`crates/botseat-server` 与 `crates/botseat-worker` 中统一落地。

## 术语表

- **System**：BotSeat Rust 业务后端整体（`botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker` 及与 `botseat-computer` 交互的契约层）。
- **所有者（Owner）**：当前 Bot、频道、例行任务或日历连接的唯一合法拥有者；在 `auth_mode = disabled` 下为本机唯一默认用户。
- **身份认知（Identity）**：持久化在 `bots.instructions` 的长期角色与工作指令（上限 20,000 字符），区别于单行简介 `description`。
- **身份修订（Identity Revision）**：`bot_identity_revisions` 中保存的一次身份认知完整变更记录，保留最近 50 条。
- **记忆事实（Memory Fact）**：`memory_facts` 中的单条结构化记忆，按作用域（`agent` / `user`）、层级（`profile` / `log` / `note`）、可见性（`personal_private` / `business_approved`）与来源（`tool` / `extract` / `template` / `owner` / `curation`）管理。
- **退役（Retire）与遗忘（Forget）**：退役为软失效（保留历史、可从快照恢复）；遗忘为永久物理删除，并同步从所有快照与变更记录中抹除文本内容。
- **整理前快照（Pre-curation Snapshot）**：每日记忆整理回合在首次发生实际变更前另存的完整活动记忆快照，独立保留 7 天，不占用常规 30 个快照名额。
- **私聊文本直出（Direct Text Reply）**：在私聊（`bot_dm`）中启用 `streamBotReplies` 时，模型直接输出正文文本触发流式预览并合成最终消息，仅富消息走 `SendRichMessageToUser`。
- **提问卡片作用域（Question Scope）**：同一频道主时间线与各个分支根彼此独立的提问卡生命周期作用域，每作用域至多 1 张活跃卡片。
- **接力群（`relay`）与统筹群（`coordinated`）**：接力群最多 6 名成员按序轮转回复；统筹群最多 24 名成员，设管理员 Bot 负责派活、阶段验收与汇总，普通回复仅 `visible` 不自动唤醒成员。
- **栅栏汇总（Barrier Summary）**：统筹群管理员一次并行派出的所有子任务全部进入终态（`done` 或 `blocked`）后，系统仅原子唤醒管理员一次进行汇总。
- **TimeItem**：日程视图、ICS 订阅与 CalDAV 同步共用的只读时间投影，条目 ID 形如 `<kind>:<来源ID>[:<后缀>]`。
- **CalDAV 同步账号**：独立于所有者登录会话的 HTTP Basic 凭据集合，用于 Apple 日历、Thunderbird、DAVx5 等标准客户端读写 BotSeat 日程与待办。

## 范围说明

### In Scope

- `FP-026`：Bot 全生命周期 CRUD、单所有者独占守卫、头像/配色/指令配置、共享角色模板（`bot-template` / `bot-template/recipe`）与企业安全清洗规则；
- `FP-027`：Bot 身份认知读写与修订历史（最近 50 条）、时间线 `identity-changed` 事件、分层独立记忆 CRUD 与可见性隔离、`RetireMemory`/`ListMemory` 工具、变更记录与 30 条常规快照 + 7 天整理前快照、每日记忆整理配置/租约/服务端护栏；
- `FP-028`：长对话上下文自动压缩（`context_sessions`、`compactionThresholdPercent` 50–95、压缩纪元、提示词快照与历史归档）；
- `FP-029`：共享技能库（`bot_id IS NULL`）、Bot 私有技能与插件只读技能目录管理、去重索引与并行提示词注入；
- `FP-030`：私聊文本直出与 `reply-preview` 长轮询、静默回复净化（`NO_REPLY` 及中英文括号自言自语）、分页历史、消息上下文窗口、已读回执与未读计数、消息回应、分支列表与终止、静音/隐藏与交付状态查询；
- `FP-031`：提问卡片原子结算生命周期（`moved-on`/`dismissed`/`superseded`）、用户表单卡片（`user-forms` + `prefill` + `RemapUserFormTargets`）与敏感凭据安全输入卡（`process-secrets`）；
- `FP-032`：富媒体与地图地点卡片（`presentation` v1：`markdown`、`place_map`、`ranked_media_list`）及插件工具结果地点/路线引用索引解析（`place-references`）；
- `FP-033`：多 Bot 接力群创建/成员/资料管理、`ChannelRound`/`ChannelDelivery` 队列、`@提及` 路由、轮次停止、`bot_run_leases` 复合主键 `(bot_id, scope)` 作用域互斥与跨作用域并行租约，以及 Bot 间点对点协作（`agent_dm` / A2A Exchange）；
- `FP-034`：统筹群模式（`group_mode = coordinated`、24 人上限、管理员与唤醒策略、三态唤醒、并行派活与栅栏汇总、`GroupGoal` 阶段验收、群共享记忆）与群任务看板（`GroupTask` 父子任务、原子认领、工作前认领门禁、每轮快照注入、用户释放/取消）；
- `FP-035`：子代理派发（5 类规范化类型）、父子工具强隔离与提醒注入、并发控制与崩溃恢复；
- `FP-036`：Bot 级与群级例行任务引擎（`cron`/`interval`/`event`、时区感知、修订与执行历史、`pause`/`resume`/`test`）及 Automation Webhooks 与公网 URL 探测；
- `FP-037`：统一日程接口（`/api/v0/schedule`）、外部日历只读叠加（`/api/v0/schedule/external*`）、只读 iCalendar 订阅流（`/calendar/feed/<token>.ics`）及完整 CalDAV 双向同步服务（`/.well-known/caldav`、`/caldav/*`、`/api/v0/calendar/sync-accounts*`、`/api/v0/calendar/capabilities`）。

### Out of Scope

- Outcome 合同规划、决策收件箱、5 级交付依据验收与资料空间（归属 `Spec 006`）；
- 虚拟电脑容器自举、Agent 工具循环内部执行与 VNC 控屏代理（归属 `Spec 007`）；
- 模型服务商网关、生图、网页工具与语音引擎具体实现（归属 `Spec 008`、`Spec 009`）；
- 跨员工企业委派、离职交接两阶段协议与 Hub 兼容层（归属 `Spec 011`，本 Spec 仅严格遵守其单所有者、禁改模型与模板清洗守卫）；
- 桌面端、Web 端与移动端 UI 渲染实现（归属 `Spec 012`、`Spec 014`，本 Spec 仅定义稳定后端接口与前端投影契约）；
- Google 日历 OAuth 双向同步、CalDAV 重复事件（`RRULE`）、邀请参与者（`ATTENDEE`/`ORGANIZER`）与 `sync-collection`（RFC 6578）。

## 需求

### 需求 1：Bot 生命周期、独占所有权与模板分享（对应 `FP-026`）

**用户故事：** 作为个人或企业用户，我希望创建、定制、归档或删除我的专属 Bot，并通过角色模板一键分享或复用 Bot 配置，同时保证每个 Bot 仅归属我个人独占使用。

#### 验收标准

1. WHEN 所有者创建、更新、归档或删除 Bot THEN System SHALL 在 `bots` 表中维护 `owner_user_id`、`ownership_epoch`、`space_type`、`enterprise_lifecycle`、`status`（`provisioning` / `active` / `archived` / `failed`）、名称、简介、角色指令、头像、图标配色与运行环境配置，且禁止多名用户共享同一 Bot 实例。
2. WHEN 任意针对 `/api/v0/bots/:id*`、`/api/v0/channels/:id*` 或 `/api/v0/routines/:id*` 的请求到达 THEN System SHALL 校验当前认证主体与对应 Bot 的 `owner_user_id`、`ownership_epoch` 及活跃生命周期状态，非所有者或已冻结/已交接 Bot SHALL 被拒绝并返回明确权限/状态错误。
3. WHEN 企业空间内请求在 `PATCH /api/v0/bots/:id` 或例行任务接口中修改模型配置（`model` 字段）THEN System SHALL 返回 `403 enterprise_model_managed_by_hub` 并阻止任何自定义模型覆写；Bot 初始化失败时支持通过 `POST /api/v0/bots/:id/retry`（兼容 `/api/bots/:id/retry`）重试初始化并返回 `202`。
4. WHEN Bot 发布角色分享卡片或用户请求安装角色模板（`GET /api/v0/channel-messages/:mid/bot-template/recipe`、`POST /api/v0/channel-messages/:mid/bot-template`）THEN System SHALL 校验 `BotRecipe` 结构（总长 ≤ 200,000 字符、各列表 ≤ 100 项、记忆仅允许 `profile`/`log`、排除 `[note]`/`[episode]`），并在企业空间导入导出前递归清洗所有模型、凭据、预算、历史审批与宿主机绑定字段。
5. WHEN 所有者归档或删除 Bot THEN System SHALL 停止其活跃运行与重试任务，释放其在各群聊中占用的未结束群任务，并级联清理其身份修订、记忆快照与整理配置；获取头像接口 SHALL 返回安全响应头（`X-Content-Type-Options: nosniff`、`Content-Security-Policy: default-src 'none'; sandbox`）。

### 需求 2：Bot 身份认知修订、分层独立记忆与每日自动整理（对应 `FP-027`）

**用户故事：** 作为所有者，我希望 Bot 能在与我私聊时自行沉淀长期角色指令并管理独立记忆，同时每次变更都可追溯对比和一键恢复，并由系统每日自动清理矛盾和过期事实。

#### 验收标准

1. WHEN Bot 在前台私聊回合（`runs.origin = user` 且 `channels.kind = bot_dm`）调用 `UpdateProfile` 传入 `identity`（整体替换）或 `identity_append`（空行追加）THEN System SHALL 校验长度 ≤ 20,000 字符且非空白（二者不可同时传入，Bot 不可清空身份认知），更新 `bots.instructions`，写入 `bot_identity_revisions`（若此前无修订且原内容非空则先自动写入基线修订，仅保留最近 50 条），并在该私聊追加不含全文的 `identity-changed` 系统时间线事件（含可读回退文本且不唤醒 Bot），同时触发下一回合 `<instructions_update>` 通知。
2. WHEN 非前台私聊回合（如 `routine`、`group`、`outcome`、`event`、`agent`、`connector` 或任何子代理）尝试通过 `UpdateProfile` 修改身份认知 THEN System SHALL 拒绝写入并返回正常工具结果 `refused: <原因>`（非 HTTP 错误），且不影响同次调用中其他合法字段；所有者可通过 `GET/POST /api/v0/bots/:id/identity/revisions[/:rid[/restore]]` 查看、对比并恢复历史修订（所有者允许清空身份认知）。
3. WHEN 读写 `memory_facts` THEN System SHALL 严格隔离作用域（`agent` 私有记忆 vs `user` 跨 Bot 共享用户记忆）、层级（`profile` / `log` / `note`）与可见性（`personal_private` / `business_approved`），并在独立表 `memory_revisions` 中按 `scope` 独立递增版本号（即使最后一条记忆被删除仍保留版本号）；群聊回合严禁读取或修改 `user` 作用域记忆；所有者通过 `/api/v0/bots/:id/memories*` 可列出（上限 1,000 条）、新增（去重检测）、修改（替代语义 + `409 memory_fact_changed` 并发保护）、删除单条或清空自有活动记忆，且变更在 1 秒内发布 `memory.changed` 事件并使缓存提示词失效。
4. WHEN Bot 自有活动记忆因任何入口（工具、后台提取、每日整理、所有者操作、模板初始化）发生实际变更 THEN System SHALL 通过统一事务入口记录变更明细并写入 `memory_snapshots`：首次变更前自动补录基线快照；同一 `run_id` 同来源的多次变更合并为最新一条快照；常规快照保留最新 30 个；每日整理首次实际变更前另存 `kind = pre_curation` 整理前快照，独立保留 7 天不占 30 名额。
5. WHEN 执行永久删除（Bot `forget`、所有者单条删除）THEN System SHALL 在同一事务内从该 Bot 全部保留快照（含整理前快照）与变更记录中彻底抹除该事实文本，仅保留操作元数据；清空全部记忆时 SHALL 同步物理删除全部快照；所有者调用快照详情接口时 SHALL 返回快照内容与当前全量活动事实供按 `logical_id + tier` 精确对比，并支持一键恢复。
6. WHEN Bot 调用新动态工具 `RetireMemory`（需 1–200 字符 `reason`）或 `ListMemory`（分页 `limit ≤ 50`，单回合上限 1,000 条）THEN System SHALL 支持软退役自有活动事实（禁止退役 `user` 记忆或子代理调用）与按时间倒序分页列举；`RecallMemory(includeHistory=true)` 可召回已替代/已退役事实并标注状态。
7. WHEN 达到每个 Bot 的每日整理时间（默认所有者时区 `03:00`，存 `memory_curations`，不创建用户可见例程）或所有者手动触发 `POST /api/v0/bots/:id/memory-curation/run` THEN System SHALL 先通过 `lease_owner_id`/`lease_expires_at` 互斥加锁防并发，若自上次成功整理基线无外部变更或无活动事实则跳过并记录 `skipped`；实际整理时服务端强制护栏：单次退役不超过整理前活动事实的 20% 且 ≤ 30 条（最少允许 3 条）、新增合并事实 ≤ 10 条、禁用 `forget`/`replace`、禁止退役 `origin = owner` 事实；无法判定矛盾时保留双方并允许 `WakeParent` 汇报至多一次。

### 需求 3：长对话上下文自动压缩与归档（对应 `FP-028`）

**用户故事：** 作为高频使用 Bot 的用户，我希望超长对话在接近模型上下文窗口上限时能自动摘要压缩并归档，以便 Bot 持续记住前文脉络且我的原始聊天记录完整保留。

#### 验收标准

1. WHEN 会话上下文估算 Token 占用达到有效窗口的 `compactionThresholdPercent`（可配整数 50–95，默认 90；私聊文本直出模式按统一后台压缩阈值触发）THEN System SHALL 启动上下文压缩，生成摘要并持久化到 `context_sessions.compactions` JSONB，递增 `compaction_epoch`，并记录 `run_items (kind = compaction)`。
2. WHEN 压缩完成并继续后续回合 THEN System SHALL 刷新 `context_sessions.prompt_snapshot`，保持会话连续性状态（`empty` / `attached` / `detached`）准确，同时保证 `channel_messages` 中的全量原始聊天历史不受任何删改。
3. WHEN 会话包含混合历史（早期工具交付 `SendToUser` 与新版私聊文本直出正文交替存在）THEN System SHALL 正确读取并无损压缩混合历史，使 Bot 在压缩后无缝续写。
4. WHEN 压缩过程因模型超时或运行中断失败 THEN System SHALL 保留压缩前有效的 `compaction_epoch` 与会话指针，不损坏既有会话状态，并允许后续回合重试。

### 需求 4：共享技能库与 Bot 私有技能（对应 `FP-029`）

**用户故事：** 作为多 Bot 使用者，我希望把可复用的工作方法保存为技能供所有 Bot 共享，同时支持 Bot 专属私有技能和插件随附技能，以便所有 Bot 稳定复用最佳实践。

#### 验收标准

1. WHEN 所有者或 Bot 创建、更新或导入 `SKILL.md` 技能（含名称、触发描述、指令正文与可选配套文件）THEN System SHALL 写入 `saved_skills`（`bot_id = NULL` 为跨 Bot 共享技能，`bot_id` 非空为 Bot 私有技能），并通过唯一索引 `(COALESCE(bot_id, zero_uuid), slug)` 防止同名冲突重复。
2. WHEN 插件安装并声明内置技能 THEN System SHALL 以 `source_plugin_id` 标记入库为只读技能（不可被普通技能编辑接口覆盖），随插件更新或卸载同步演进。
3. WHEN 组装任意 Bot 或子代理的系统提示词 THEN System SHALL 并行读取可用技能目录索引（共享技能 + 该 Bot 私有技能 + 已安装插件技能），保证目录顺序稳定以利于提示词缓存命中，并向后台子代理透传适用技能。
4. WHEN 所有者删除自定义技能（`DELETE /api/v0/plugin-skills/:id`）THEN System SHALL 移除记录及对应工作区技能文件，且不误删插件只读技能。

### 需求 5：私聊文本直出优化与基础聊天能力（对应 `FP-030`）

**用户故事：** 作为日常对话用户，我希望在 Bot 私聊中更快看到逐字生成的回复，不被内部静默备注刷屏，并享有分页历史、未读红点、回复引用、分支会话和随时停止回复的流畅体验。

#### 验收标准

1. WHEN 开关 `streamBotReplies` 开启且当前运行为私聊（`bot_dm`）普通对话 THEN System SHALL 启用 `directTextReply` 模式：在首个 `text_delta` 到达时发布累积预览（`text:<assistantId>`，单次预览截断上限 8,000 字符），客户端通过 `GET /api/v0/channels/:id/reply-preview?after=<revision>` 拉取并衔接到最终保存的气泡；普通无工具正文结束自动结束回合，伴随工具的正文先送达再执行工具，富消息走 `SendRichMessageToUser`；群聊、子代理、自动化、成果线程与独立外部会话继续走工具交付。
2. WHEN 私聊文本直出遇到用户停止、供应商错误、输出长度截断或服务端交付失败 THEN System SHALL 撤回对应 `clientId` 的未完成预览并跳过未完成正文落库；所有成功交付沿用 `sendChain` 顺序与 `(channel_id, client_id)` 幂等去重；用户发起的回合无任何成功交付时保留最多 3 次补发上限与首次工作前确认拦截规则。
3. WHEN 模型输出精确静默哨兵（`NO_REPLY`、`(pass)` 等）或中英文括号内独立静默自言自语注释（≤ 120 字符，如 `(no change.)`、`（这条刚报过，不重复。）`）THEN System SHALL 彻底抑制该消息落库与通知；若正文开头带有前置静默注释则剔除前缀后保留真实正文；流式输出阶段对可能是静默前缀的片段执行暂缓发布（`mayBeSilentReplyPrefix`），防止闪烁泄露给用户或语音朗读。
4. WHEN 客户端拉取频道历史、搜索定位上下文、查看分支、提交已读回执、静音或隐藏频道 THEN System SHALL 提供 `GET /api/v0/channels/:id/history`（游标分页）、`GET /api/v0/channel-messages/:mid/context`（前后窗口）、`GET /api/v0/conversations/:id` 与 `POST /api/v0/conversations/:id/messages`（兼容 `/api/conversations/:id` 聚合会话入口）、`GET /api/v0/channels/:id/branches`、`POST /api/v0/channels/:id/branches/:bid/stop`、`POST /api/v0/channels/:id/read`（更新 `channel_read_states` 并对齐 `channel_notifications` 序号）、`PATCH /api/v0/channels/:id/{notification-mute,hidden}`、`POST /api/v0/channel-messages/:mid/reaction` 及 `GET /api/v0/channels/:id/message-deliveries/:clientId`，同时为 Bot 自用 `TodoWrite` 提供独立表 `bot_todo_items`（复合主键 `(bot_id, id)`，不与用户 Outcome 待办混淆）。

### 需求 6：对话富交互基础卡片（提问卡、表单卡、凭据卡）（对应 `FP-031`）

**用户故事：** 作为任务委派者，我希望通过结构化提问卡快速作答、通过安全表单卡将登录/表单信息直接填入目标网页，以及通过凭据卡安全提交敏感密钥，且绝不让密码或密钥明文混入聊天记录或模型上下文。

#### 验收标准

1. WHEN Bot 发布提问卡片或用户发送新消息、提交卡片回答或点击跳过 THEN System SHALL 在按频道的事务锁内串行执行：每个作用域（主会话与各分支独立）至多保留 1 张活跃提问卡；发布新提问卡自动将同作用域旧卡结算为 `widgetDismissalReason = superseded`；任意新接受的普通消息（含文本、附件、回复）自动将同作用域未答提问卡结算为 `moved-on`；显式跳过（`POST /api/v0/channel-messages/:mid/widget-dismiss`）记为 `dismissed` 且不触发额外 Bot 唤醒；仅通过 `POST /api/v0/channel-messages/:mid/widget-response` 提交记录 `respondedValue`。
2. WHEN 过期客户端对已结算提问卡重复提交回答，或携带相同 `clientId` 并发重发普通消息 THEN System SHALL 在锁内复检幂等性与终态，直接返回权威已结算卡片且绝不触发二次唤醒或误关后续新卡片；历史分页、重连与重启均不得重新激活已结算卡片。
3. WHEN Bot 发起用户表单卡片（`RequestUserForm`）且用户通过 `POST /api/v0/channel-messages/:mid/user-form`（或 `/prefill`）提交 THEN System SHALL 强校验 1–8 个字段（支持 `text`/`email`/`tel`/`password`/`otp`/`number`/`date`/`select`(1–20 项)/`textarea`/`checkbox`），要求所有带 `target` 或 `secret` 字段必须绑定合法 `domain`，要求 `submitAfterFill` 仅限单一目标单行字段且严禁支付卡号/CVV/证件号类字段。
4. WHEN 宿主完成用户表单直填后返回回执 THEN System SHALL 绝不将用户填写的表单值序列化进 `channel_messages`、事件流、日志或 LLM 上下文，仅返回白名单校验后的状态回执（`UserFormReceipt`：字段级 `filled`/`held`/`unfilled`/`dropped`/`unknown` 与允许诊断码）；`RemapUserFormTargets` 仅接受目标定位器，严禁携带值。
5. WHEN Bot 请求敏感凭据并由用户通过 `POST /api/v0/channel-messages/:mid/secret` 提交 THEN System SHALL 校验目标环境变量名合法（`validateProcessSecretName`，拒绝覆盖进程或运行时系统变量），将凭据密文以长期命名键 `(owner_key, name)`（可选 `bot_id` 与 `protected` 保护标志）加密持久化至 `process_secrets`，聊天记录与事件流仅保留脱敏后的状态回执。

### 需求 7：富媒体与地图地点卡片（对应 `FP-032`）

**用户故事：** 作为出行与调研场景的用户，我希望 Bot 在私聊中把查到的真实地点、实测路线和评分清单渲染为原生交互式地图与图文排行卡片，同时避免模型伪造坐标或把卡片错发到不支持的渠道。

#### 验收标准

1. WHEN Bot 在私聊中调用 `SendToUser`（`type = presentation`，`version = 1`）THEN System SHALL 校验载荷结构：最多 50 个地点、1–20 个有序区块（`markdown` / `place_map` / `ranked_media_list`）、每列表 1–50 项、每路线 2–20,000 个 GeoJSON `[longitude, latitude]` 顶点且最多 49 段 leg；地点坐标严格为 `latitude`（`-90..90`）与 `longitude`（`-180..180`），`place_map` 站点互异且路线 leg 严格按序衔接站点，所有图片与链接 URL 须为无内嵌凭据的 HTTPS。
2. WHEN 插件工具返回 JSON 结果包含合法地点或路线对象 THEN System SHALL 在工具结果落盘截断前自动抽取并索引其 `id` 与结构化数据到对应 `run_items`（仅解析插件工具自身 JSON 结构，绝不解析网页/邮件等中继文本）；当 Bot 在 `presentation` 中以 `id`（或 `{ id, notes, description, icon }`）引用地点/路线时，服务端 SHALL 从该 Bot 及子代理近 24 小时索引中回填完整对象（支持约 3 秒短重试等待异步入库），并让 Bot 自填的说明字段覆盖索引字段；无法解析的 ID SHALL 拒绝投递并明确告知原因。
3. WHEN `presentation` 校验并解析通过 THEN System SHALL 自动生成可读的纯文本降级摘要（`presentationFallback`）一并存入 `channel_messages.content`，确保推送通知、全局搜索与旧客户端正常展示；该类型卡片在群聊（`group`）与外部消息渠道（`external_dm`）中 SHALL 拒绝按交互卡片投递。

### 需求 8：多 Bot 群聊接力引擎与 Bot 间点对点协作（对应 `FP-033`）

**用户故事：** 作为多 Bot 团队协作者，我希望把多个分工明确的 Bot 拉入群聊，由它们有序接力或按 `@提及` 响应，并且允许 Bot 之间直接点对点沟通交接工作，同时绝不发生同一个 Bot 并发写乱上下文。

#### 验收标准

1. WHEN 所有者创建或管理群聊（`POST /api/v0/channels`、`GET /api/v0/groups`、`PATCH /api/v0/channels/:id/{name,profile}`、`PUT /api/v0/channels/:id/{avatar,members}`、`DELETE /api/v0/channels/:id`）THEN System SHALL 校验所有成员均为当前所有者名下的有效 Bot；接力群（`group_mode = relay`）成员数上限为 6。
2. WHEN 用户在接力群发送消息 THEN System SHALL 创建 `channel_rounds` 与按成员顺序排列的 `channel_deliveries`（若消息包含 `@提及` 则按被提及者路由），逐一触发执行并发布 `channel.delivery.completed`；用户调用 `POST /api/v0/channels/:id/round/stop`（支持 `expectedRunIds` 校验）时 SHALL 中断当前活跃轮次与运行并发布 `channel.round.stopped`。
3. WHEN 调度器准备为某个 Bot 启动任意来源的运行（私聊、群聊、Outcome 工作项、Outcome 线程、例行任务、子代理唤醒、A2A）THEN System SHALL 通过 `bot_run_leases`（**复合主键 `(bot_id, scope)`**，带 `run_id UNIQUE`、`lease_token`、`owner_worker_id` 与 `expires_at` 心跳续租）获取对应作用域租约：同一 `(bot_id, scope)` 严格串行互斥，而**不同作用域（`foreground`、`outcome:<id>`、`outcome-thread:<id>`、`automation:<id>`）之间允许同一 Bot 合法并行执行**，超时僵尸租约可被安全回收。
4. WHEN 一个 Bot 通过 `SendToAgent` 向同所有者的另一 Bot 发起点对点协作（A2A Exchange）THEN System SHALL 路由或复用对应的 `channels (kind = agent_dm)` 频道，持久化双方消息与关联 `run_id`，保留共享 `/workspace` 交接引用，并严守单所有者独占边界（跨员工协作交由 `Spec 011`）。

### 需求 9：统筹群模式与群任务看板（对应 `FP-034`）

**用户故事：** 作为复杂项目的组织者，我希望在多人大群里指定一个管理员 Bot 来设定目标、并行派发任务、审核阶段成果并汇总结果，且所有群成员通过共享任务看板避免重复劳动。

#### 验收标准

1. WHEN 所有者创建群聊或调用 `PATCH /api/v0/channels/:id/coordination` 启用统筹群模式（`group_mode = coordinated`）THEN System SHALL 允许成员上限扩展至 24，要求指定 `coordinatorBotId`（必须属于当前群成员，移出管理员须同时改派或拒绝），并支持唤醒策略 `chief_first`（用户无 `@` 仅唤醒管理员）与 `all_turns`（全员轮流）；用户 `@成员` 仅唤醒被点名者，`@all` 唤醒全员，且新用户消息立即按策略唤醒（沿用 supersede 机制）。
2. WHEN 统筹群内任意 Bot 发送普通群消息 THEN System SHALL 将该消息视为 `visible` 态，绝不自动唤醒其他成员或开启新接力轮次；仅管理员可见并调用 `DelegateGroupWork`、`SetGroupGoal`、`ReviewGroupStage`、`UpdateGroupMemory`，普通成员工具面仅暴露 `ReportGroupWork` 且严禁出现管理员工具。
3. WHEN 管理员调用 `DelegateGroupWork`（1–30 条 assignment，按 `bot_id` 指定且标题互异）THEN System SHALL 在 `group_tasks` 创建父任务与对应子任务，并为每个被派成员并发创建独立轮次立即执行；成员通过 `ReportGroupWork` 回报 `done`（必附可核查 `evidence`）或 `blocked`（必附 `note`），若成员回合结束未回报则由交付完成钩子自动将子任务结清为 `blocked`（未回报）；当父任务下所有子任务全部进入终态时，系统 SHALL 借助持久化单次唤醒标记原子唤醒管理员汇总一次（绝不丢报、绝不双发）。
4. WHEN 管理员调用 `SetGroupGoal` 或 `ReviewGroupStage` THEN System SHALL 维护 `group_goals`（`title` ≤ 200、`criteria` ≤ 4,000、`stages` ≤ 30，状态 `drafting`/`active`/`paused`/`complete`/`stopped`）并发布独立命名空间事件 **`group_goal.updated` / `group_goal.progress.updated`**（不与 Outcome 的 `goal.*` 冲突）：`pass` 必须附 `evidence`，`rework` 必须附 `reason`，全部阶段 `pass` 时 Goal 自动流转为 `complete`，非 `drafting`/`active` 态需重新设定后方可验收；管理员调用 `UpdateGroupMemory`（≤ 8,000 字符）时更新群共享记忆，每轮随 Goal 一并作为 ambient 上下文注入全体成员（与 Bot 私有记忆分离）。
5. WHEN 任一成员 Bot 在群聊中读写群任务看板（`ListGroupTasks`、`CreateGroupTask`、`ClaimGroupTask`、`UpdateGroupTask`）THEN System SHALL 通过按群事务级咨询锁串行化写操作，强制：群内单调 `number` 永不复用；仅允许 1 层子任务（单父上限 30、单群活跃任务上限 100）；同层级未结束任务规范化标题去重（`409 group_task_duplicate`）；通过独立表 `group_task_requests`（`request_id TEXT PK`, `task_id UUID`）保证 `clientRequestId` 全局唯一幂等；原子认领互斥（`409 group_task_claimed`）；基于物理列 `group_tasks.revision` 的乐观锁 `expectedRevision`（`409 group_task_revision_conflict`）；终态（`done`/`cancelled`）不可重开；取消父任务级联取消未结束子任务；父任务完成前所有子任务须终态（`409 group_task_subtasks_open`）。
6. WHEN 群成员 Bot 调用工作类工具前 THEN System SHALL 校验其已持有当前群有效认领任务（统筹群工具、群任务工具与只读对话工具豁免，统筹群被派子任务回合自动满足）；每轮向群内 Bot 注入受限看板快照（最多 40 条、标题 ≤ 120 字符、总长 ≤ 6,000 字符，头部声明任务文本为数据非指令）；所有者可通过 `GET /api/v0/channels/:id/tasks` 查看并通过 `PATCH /api/v0/channels/:id/tasks/:number` 执行 `release` 或 `cancel`，变更触发 `channel.group_tasks.changed`；成员移出群或 Bot 归档时同事务自动释放其名下未结束任务。

### 需求 10：子代理派发、并发追踪与崩溃恢复（对应 `FP-035`）

**用户故事：** 作为需要并发处理调研、浏览器操作或媒体审查的 Bot 与用户，我希望主 Bot 能安全派发多个子代理并行干活，严格限制子代理权限不越权联系用户或改设置，并在服务崩溃重启后能自动追踪与收口。

#### 验收标准

1. WHEN 主 Bot 派发子代理任务 THEN System SHALL 将 `subagent_type` 规范化为 5 类标准类型之一（`executor`、`knowledgeWork`、`computerUse`、`videoReview`、`watchVideo`），在 `subagents` 表落盘父子关系、规范化 80 字符标题（`subagentTitle`）、提示词（必要时按站点注入派发说明）与尝试记录 `attempts_json`，并异步调度独立运行。
2. WHEN 装配子代理的工具目录 THEN System SHALL 按子代理类型强制裁剪所有父专属工具（包括 `SendToUser`、`RequestUserForm`、`UpdateMemory`、`RetireMemory`、`ListMemory`、`UpdateProfile`、`UpdateRoutine`、`UpdateSkill`、团队管理、连接器变更、二次派发子代理、`SendToAgent`、`WakeParent` 等；`computerUse` 额外禁止跨宿主机文件传输与直接 `WebSearch`/`WebFetch`；`videoReview`/`watchVideo` 零工具单轮审查）；若派发提示词提及子代理无权工具，系统 SHALL 自动附加 `<system_reminder>` 提醒父 Bot 自行处理该步骤。
3. WHEN 主 Bot 查询、补充指令或终止子代理（`CheckSubagent`、`MessageSubagent`、`StopSubagent`）THEN System SHALL 实时返回最新状态或发送取消信号，并在子代理结束时发布 `subagent.completed`、`subagent.failed` 或 `subagent.stopped` 事件唤醒父 Bot。
4. WHEN `worker` 或 `computer` 进程发生异常崩溃并重启 THEN System SHALL 扫描 `subagents` 中残留的运行中记录与租约，按超时/失联策略执行安全续接、重试或收口为 `failed` 并通知父 Bot，杜绝永久悬空子代理。

### 需求 11：例行任务引擎与 Automation Webhooks（对应 `FP-036`）

**用户故事：** 作为自动化用户，我希望为单个 Bot 或群聊设置按时区定时、固定间隔或外部事件触发的例行任务，随时暂停、恢复或试跑，并通过签名 Webhook 或专属 HTTPS Webhook 接入外部系统。

#### 验收标准

1. WHEN 所有者或 Bot 创建、修改、暂停、恢复或删除 Bot 级/群级例行任务（`/api/v0/bots/:id/routines`、`/api/v0/channels/:id/routines`、`/api/v0/routines/:id[/{pause,resume,test,executions,webhook}]`）THEN System SHALL 支持 `cron`（感知所有者 IANA 时区，单任务最多 8 条 schedules，最小触发间隔 ≥ 5 分钟）、`interval`（≥ 300 秒）与 `event`（第三方签名 Webhook / 专属通用 Webhook / 插件轮询事件源）三类触发器，每次修改在 `routine_revisions` 递增修订版本并支持 `expectedRevision` 乐观锁。
2. WHEN 例行任务到达触发时间、收到匹配的 Webhook/插件事件或被点击 `test` 试跑 THEN System SHALL 在 `routine_executions` 记录执行状态（`queued` / `running` / `completed` / `failed` / `cancelled` / `skipped`），结合 `dedupe_key` 与 PG `job_queue`（`FOR UPDATE SKIP LOCKED`）防止多实例重复触发，并在 `test` 时立即返回 `202` 异步调度。
3. WHEN 配置通用 `{ "type": "webhook" }` 触发器或第三方平台 Webhook（`slack`/`github`/`linear`/`sentry`/`pagerduty`/`microsoftTeams`）THEN System SHALL 在 `automation_webhooks` 加密保存签名密钥/Bearer Token 哈希，对外提供入站端点 **`POST /api/v0/automation-hooks/:id`**（**必须完整兼容外部已配置的 `/api/automation-hooks/:id` 与 `/api/automation-hooks/*` 回调路径**），仅通过专用接口 `/api/v0/routines/:id/webhook` 向所有者展示回调 URL 与 `Authorization: Bearer <key>` 头（绝不输出到聊天正文）；每个通用 Webhook 端点仅唤醒所属单条 Routine，入站校验合法 JSON 与鉴权。
4. WHEN 所有者通过 `/api/v0/server-settings/automation-webhook-public-url`（及 `/check`）更新或探测公网回调地址 THEN System SHALL 即时刷新所有现有例行任务 Webhook 回调 URL 而无需重启服务，未配置时回退环境变量 `BOTSEAT_PUBLIC_URL`；隐藏侧边栏频道 SHALL 不影响其启用中的例行任务照常触发。

### 需求 12：日程视图、iCalendar 订阅流与 CalDAV 日历双向同步（对应 `FP-037`）

**用户故事：** 作为跨设备管理时间的所有者，我希望在 BotSeat 内统一查看所有日程并叠加外部只读日历，同时既能通过只读 ICS 链接在 Google 日历订阅，也能通过标准 CalDAV 账号在 Apple 日历/DAVx5 中双向同步并直接改期、改标题、新建待办、删除或勾选完成。

#### 验收标准

1. WHEN 所有者查询 `GET /api/v0/schedule`（支持 `from`/`to`/`kinds`/`botId`/`outcomeId`/`mine`/`includeOverdue`）THEN System SHALL 聚合输出统一 `TimeItem` 列表（覆盖 `goal_due`、`work_item`、`human_task`、`todo`、`follow_up`、`routine_run`、`scheduled_once`、`note`、`group_task`、`external_event`），单来源异常降级不影响整体结果；并通过 `GET /api/v0/schedule/external/calendars` 与 `GET /api/v0/schedule/external` 提供只读外部日历叠加（绝不回写或对外分发）。
2. WHEN 所有者管理只读 ICS 订阅（`GET/POST /api/v0/calendar/feeds`、`POST /api/v0/calendar/feeds/:id/rotate`、`DELETE /api/v0/calendar/feeds/:id`）THEN System SHALL 持久化 `calendar_feeds`（仅存 43 字符随机令牌的哈希，不含 `external_event`），并通过免登录只读端点 `GET /calendar/feed/<token>.ics` 返回今天前 30 天至后 180 天窗口的 RFC 5545 `VEVENT` 流（带 `Cache-Control: no-store`、`Referrer-Policy: no-referrer` 与 429 限流）。
3. WHEN 所有者管理 CalDAV 同步账号（`GET /api/v0/calendar/capabilities`、`GET/POST /api/v0/calendar/sync-accounts`、`PATCH/DELETE /api/v0/calendar/sync-accounts/:id`、`POST /api/v0/calendar/sync-accounts/:id/rotate`）THEN System SHALL 持久化 `calendar_sync_accounts`（BotSeat 作为 CalDAV **服务端**的账号表：每所有者上限 20 个，独立唯一列 `username TEXT UNIQUE` + 32 字节随机密码哈希 `secret_hash TEXT`，明文仅创建与轮换时一次性返回；可配 `kinds`、`includeTasks` 默认关、`writable` 默认关、`includeLinks` 默认关；非 HTTPS 且非本机/私网地址返回 `insecureTransport = true`）。
4. WHEN CalDAV 客户端访问 `/.well-known/caldav`（`301 → /caldav/`）及 `/caldav/{,principals/:id/,calendars/:id/,calendars/:id/{events,tasks}/[<name>.ics]}` THEN System SHALL 强制 HTTP Basic 常量时间认证（即使 `auth_mode = disabled` 也必须校验账号凭据；无效用户名/密码/已撤销账号返回一致 `401` 与等耗时；按账号 600/min、IP 20/min、用户名 10/min 限流），支持 `OPTIONS`、`PROPFIND`（Depth 0/1）、`REPORT`（`calendar-query`、`calendar-multiget`）、`GET`/`HEAD`、`PUT`、`DELETE`，返回稳定 UID（与 ICS 一致）、基于规范化 ICS 的 16 字节 SHA-256 ETag 与集合 CTag，单窗口超 1,000 条截断并返回 `X-BotSeat-Truncated: true`，只读账号对 `PUT`/`DELETE` 返回 `403`。
5. WHEN 启用回写的 CalDAV 账号执行 `PUT` 或 `DELETE` THEN System SHALL 严格按权威回写映射表执行：
   - 改时间/时长仅允许 `editable = true` 的可改类型（`goal_due`、`work_item`、`human_task`、`todo`、`scheduled_once`），并复用业务标准写入口与副作用；`TZID` 按 IANA 换算、浮动时间按所有者时区、全天日期不漂移；
   - 改标题仅对 `todo` 与 `scheduled_once` 生效，其他类型忽略 `SUMMARY` 并省略 `ETag`；
   - 新建（`UID` 不存在）仅创建所有者自己的待办，永不创建目标/例行或触发 Bot，沿用客户端 `UID` 且重放幂等，若含 `RRULE`/`ATTENDEE`/`ORGANIZER` 或账号未勾选 `todo` 则返回 `403`；
   - 删除：`todo` 取消（可恢复）、未开始 `scheduled_once` 取消、`goal_due` 清除截止日，其余类型返回 `403`；待办集合 `VTODO` 标 `COMPLETED` 触发待办完成（已完改回未完忽略）；
   - 带 `If-Match` 不匹配或业务修订冲突返回 `412`；部分字段被忽略或规范化后文本与提交不同则省略响应 `ETag`（RFC 4791 §5.3.4）；客户端附属属性（`VALARM`/`LOCATION`/`DESCRIPTION`/`CATEGORIES`/`TRANSP`/`X-APPLE-*`，单条 ≤ 16 KB）仅保存在该账号 `calendar_sync_accounts.client_props` / `resources` JSONB，不污染业务表也不跨账号/ICS 泄露；回写成功记录 `outcome.schedule.changed`（`source = calendar_sync`）审计事件且不产生回环写入。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 私聊文本直出模式产生首个模型 `text_delta` THEN System SHALL 在 `< 50 ms` 内完成服务端预览发布（目标首个正文增量到客户端显示 `< 300 ms`）。
2. WHEN 读取群任务看板（含 100 条活跃任务）或执行 CalDAV `PROPFIND` 取 CTag（窗口内 ≤ 1,000 条）THEN System SHALL 分别在 `< 100 ms` 与 `< 1 s` 内返回；同一 CalDAV 账号 5 秒内复用窗口计算结果并在写入成功后立即失效。
3. WHEN Bot 拥有 1,000 条活动记忆发生变更 THEN System SHALL 在同一 PG 事务内于 `< 300 ms` 完成变更记录、快照持久化与 30 条上限裁剪。

### 非功能需求 2：并发与一致性

1. WHEN 同一频道并发到达提问卡发布/回答/跳过/普通消息，或同一群聊并发到达群任务创建/认领/更新，或同一 CalDAV 资源并发 `PUT`/`DELETE` THEN System SHALL 通过 PG 事务级咨询锁或行锁严格串行化，保证零双成功、零幽灵激活、单调 `revision` / `sequence`。
2. WHEN 每日记忆整理、例行任务调度或子代理收口在多协程/重启场景下运行 THEN System SHALL 通过租约（`memory_curations`、`bot_run_leases`）与 `job_queue`（`FOR UPDATE SKIP LOCKED`）+ `dedupe_key` 保证零重复执行与崩溃自愈。

### 非功能需求 3：安全与隐私

1. WHEN 处理用户表单输入值、`process_secrets` 凭据、Routine Webhook Bearer Key、ICS 令牌或 CalDAV 密码 THEN System SHALL 绝不以明文写入 `channel_messages`、`events`、运行日志或 LLM 提示词上下文；数据库仅存密文或密码学哈希。
2. WHEN 将记忆内容、群任务标题/备注、群共享记忆注入 LLM 提示词 THEN System SHALL 明确包裹为不可信数据区，严禁赋予其身份认知或系统指令级权限；每日记忆整理护栏、子代理工具隔离与统筹群权限分层均在服务端硬强制，绝不依赖模型自觉。
3. WHEN 发生企业空间操作或 `identity-changed` 事件推送 THEN System SHALL 遵守双仓隔离（禁改模型、清洗模板敏感字段、时间线事件不含身份全文）。

### 非功能需求 4：可维护性

1. WHEN 新增卡片类型、子代理类型、统筹规则或 CalDAV 可回写条目类型 THEN System SHALL 通过 `crates/botseat-core` 中的声明式策略表与纯状态机单点扩展，不散落重复分支。
2. WHEN 排查群接力卡顿、栅栏未唤醒、记忆整理跳过或 CalDAV 拒绝原因 THEN System SHALL 输出携带 `bot_id`/`channel_id`/`run_id`/`routine_id`/`account_id` 的脱敏结构化 `tracing` 日志与可审计状态字段。

## 成功定义

- `FP-026` ～ `FP-037` 全部 12 项能力均有 100% 可追踪的需求、设计章节、实现任务与自动化测试覆盖，零遗漏、零隐性裁剪；
- 关键并发与安全不变量（提问卡 16 组竞态、群任务并发认领、统筹群并行栅栏单次唤醒、Bot 按 `(bot_id, scope)` 作用域互斥且跨作用域合法并行、记忆永久删除零残留、整理护栏、表单/凭据零明文泄露、子代理工具零越权、CalDAV `If-Match`/回写/防回环）均由临时 PG17 集成测试与 `proptest` 100% 验证通过；
- 所有接口契约、事件主题与 PG17 表使用与 `Spec 001`、`Spec 002`、`Spec 004` 完全兼容，无字段或表名冲突。
