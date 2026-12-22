# 设计文档 - Bot 身份记忆、群聊接力、统筹群与日程

状态：Ready for Review

## 1. 概述

### 1.1 目标

- 严格基于 `Spec 002` 已锁定的 **83 张独立物理 PG17 表单一事实源**（直接操作其中 29 张归属/协作核心表并协同共享基础设施表），在纯 Rust 架构下零遗漏落地 `FP-026` ～ `FP-037` 全部业务能力；
- 将所有复杂业务裁决逻辑（提问卡结算、群任务权限与流转、统筹群路由与栅栏、记忆整理护栏、静默回复净化、表单/地图载荷校验、子代理工具裁剪、CalDAV 回写映射）收敛到零 IO 的 `crates/botseat-core` 纯函数与状态机中，保障跨服务端、Worker、Computer 与未来移动端的一致性；
- 利用 PostgreSQL 17 事务级咨询锁（`pg_advisory_xact_lock`）、行锁、`FOR UPDATE SKIP LOCKED` 原生队列与 `LISTEN/NOTIFY`，在单 `worker` 容器合并主进程内实现无外部中间件的强一致并发协作与毫秒级私聊预览。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 12（逐项对应 `Spec 001` 对账总表 `FP-026` ～ `FP-037`）
- `requirements.md` 非功能需求 1（性能）、非功能需求 2（并发与一致性）、非功能需求 3（安全与隐私）、非功能需求 4（可维护性）

### 1.3 技术约束

- **核心领域层**：`crates/botseat-core` 保持严格零 IO、零异步运行时依赖；所有新增状态机、校验器、正则净化器与策略表均可独立 `cargo test` 与 `proptest`；
- **数据持久层**：`crates/botseat-db` 严格遵循 [Spec 002 schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 的表名与字段，**禁止在本 Spec 中擅自新增未登记物理表**；扩展结构统一落在已定义的规范化 `JSONB` 列中；
- **HTTP/CalDAV 与事件层**：`crates/botseat-server` 基于 `axum` 暴露 `/api/v0/*`（兼容 `/api/*` 映射）、`/calendar/feed/*`、`/.well-known/caldav` 与 `/caldav/*`（原生 WebDAV 方法路由 + 轻量零外部依赖 XML 解析/序列化）；
- **异步编排层**：`crates/botseat-worker` 基于 `tokio` 消费 PG `job_queue`，驱动群聊接力、统筹群并发派活、每日记忆整理、子代理收口与例行任务触发；
- **企业双仓边界**：所有 Bot/Routine 模型修改路径统一经过 `SpacePolicyGuard`，企业空间禁止自定义模型覆写，Bot 模板导出/导入强制清洗敏感与模型绑定字段。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Clients["桌面端 / 托管 Web / 移动端"]
    CalClients["Apple 日历 / Thunderbird / DAVx5"]
    ExtHooks["外部 Webhook (GitHub/Slack/通用 HTTPS)"]

    subgraph Server["crates/botseat-server (axum)"]
        BotApi["Bot / 身份 / 记忆 / 技能路由"]
        ChatApi["频道 / 私聊预览 / 卡片 / 群任务 / 统筹路由"]
        RoutineApi["例行任务 / Webhook 入站与管理路由"]
        CalApi["日程聚合 / ICS 订阅 / CalDAV 协议层"]
        ToolApi["内部 Agent 工具分发门禁 (InternalToolService)"]
    end

    subgraph Core["crates/botseat-core (零 IO 纯规则层)"]
        Guards["OwnershipGuard / SpacePolicyGuard / SubagentToolFilter"]
        ChatFsm["QuestionLifecycle / SilentReply / UserForm / Presentation校验"]
        GroupFsm["GroupRouting / GroupTaskFsm / CoordinationBarrier"]
        MemFsm["MemoryCurationGuard / IdentityRevisionPolicy"]
        CalMap["CalDavWriteBackMatrix / ICalCodec"]
    end

    subgraph Worker["crates/botseat-worker (tokio 后台编排)"]
        RelayExec["群聊接力与统筹派活执行器"]
        CurationSched["每日记忆整理调度器"]
        RoutineSched["Cron / Interval / Event 例行任务调度器"]
        SubagentWatch["子代理并发追踪与崩溃对账器"]
    end

    subgraph Db["crates/botseat-db (PG17 仓储 + 事务锁 + 队列)"]
        Tables[("Spec 002 83 表单一事实源：核心归属表 + bot_run_leases(bot_id,scope) / events / job_queue")]
    end

    Computer["crates/botseat-computer (8790 运行时)"]

    Clients --> BotApi & ChatApi & RoutineApi & CalApi
    CalClients --> CalApi
    ExtHooks --> RoutineApi
    BotApi & ChatApi & RoutineApi & CalApi & ToolApi --> Core
    BotApi & ChatApi & RoutineApi & CalApi & ToolApi --> Db
    Worker --> Core
    Worker --> Db
    Worker <--> Computer
    Computer --> ToolApi
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core::bot` | Bot 独占校验、`BotRecipe` 解析与企业敏感字段清洗、身份认知写入准入规则 | Bot 操作命令、来源上下文、模板 JSON | 清洗后模板、校验结果或确定性错误 |
| `botseat-core::memory` | 记忆文本规范化、变更记录聚合、整理护栏配额计算（20% / ≤30 / ≥3 / 写≤10 / 禁 `owner`） | 记忆操作批次与整理统计 | 允许/拒绝判定、快照裁剪计划 |
| `botseat-core::chat` | 静默回复净化、提问卡结算规则、用户表单校验与回执白名单、`Presentation` 校验与文本降级 | 模型流片、卡片提交、工具 JSON | 净化后正文、结算状态、降级文本 |
| `botseat-core::group` | 接力/统筹路由解析、`GroupTask` 状态机与权限矩阵、`requiresGroupTaskClaim` 门禁、看板快照渲染 | 群成员列表、消息文本、任务变更 | 唤醒 Bot 列表、任务迁移计划、受限快照 |
| `botseat-core::subagent` | 5 类子代理规范化、标题提取、站点派发说明、父子工具裁剪与 `<system_reminder>` 生成 | 派发参数与父提示词 | 规范化类型、裁剪工具集、提醒文案 |
| `botseat-core::calendar` | `TimeItem` 投影转换、RFC 5545 iCalendar 渲染/解析、CalDAV 回写映射表与 ETag/CTag 计算 | 日程聚合源、ICS 文档、账号配置 | 规范化 ICS、回写命令、ETag/CTag |
| `botseat-db::repos::*` | 严格对齐 `Spec 002` 83 张物理表的强类型仓储、频道/群/资源事务级咨询锁、按 `(bot_id, scope)` 并行租约抢占、事件发布 | 领域命令与查询条件 | 事务落库结果与 `events` 序号 |
| `botseat-server::routes::*` | HTTP REST、长轮询预览、Webhook 鉴权入站、CalDAV XML 协议处理与内部工具入口 | HTTP/WebDAV 请求 | JSON / ICS / 207 Multi-Status 响应 |
| `botseat-worker::schedulers::*` | 接力推进、统筹栅栏汇总唤醒、上下文压缩协调、每日记忆整理、Cron/Interval 例行触发、子代理恢复 | PG `job_queue` 与定时滴答 | 运行调度指令、状态收敛与事件发布 |

### 2.3 关键流程

#### 2.3.1 Bot 身份认知修订与记忆变更快照 / 每日整理

1. **身份认知写入（`setIdentity` 唯一入口）**：
   - `UpdateProfile` 携带 `identity` 或 `identity_append` 进入 `InternalToolService` 时，先校验 `run.origin == "user"` 且 `channel.kind == "bot_dm"` 且非子代理；不满足直接返回工具结果 `refused: <原因>`（非 HTTP 错误），不中断同次调用中其他合法字段。
   - 校验通过后在单事务内：若该 Bot 尚无 `bot_identity_revisions` 且原 `bots.instructions` 非空，则先写入 `source = "baseline"` 基线修订；更新 `bots.instructions` 后插入新修订（超出 50 条按时间删除最旧）；向私聊写入 `sender_kind = "system"`、`metadata.type = "event"`、`event = "identity-changed"`（仅含 `revisionId`、`source`、字符数与可读回退文本，绝不含全文，不触发唤醒）；标记会话下一回合注入 `<instructions_update>`。
2. **记忆变更统一事务（`withMemoryChange`）**：
   - 任何修改 `memory_facts`（`scope = "agent"`）的写路径（工具、提取、每日整理、所有者管理、模板初始化）均进入同一事务：首次变更前如无常规快照且已有活动事实则补录基线快照；同一 `(run_id, source)` 合并变更列表并移至最新；常规快照仅留最新 30 条。
   - 若来源为 `curation` 且为本回合首次实际变更，先于变更生效前另存 `kind = "pre_curation"` 整理前快照（有效期 7 天，不占 30 名额）。
   - 若为永久删除（`forget` / 所有者单条删），同事务扫描该 Bot 全部 `memory_snapshots`（含 `pre_curation`）将对应 `logical_id` 事实内容抹除为 `fact: null, erased: true`；清空记忆时物理删除该 Bot 全部快照。
   - 提交后使该 Bot 记忆提示词缓存失效并发布 `memory.changed` 事件。
3. **每日记忆整理调度**：
   - `CurationScheduler` 按分钟扫描 `memory_curations` 中 `enabled = true AND next_run_at <= now()` 的记录，以原子租约（`lease_owner_id` + `lease_expires_at`）抢占。
   - 检查自上次成功整理基线以来的外部变更版本（整理自身写不推进版本，除非触发护栏进入 `partial`）；无变化或活动事实为 0 时记录 `last_status = "skipped"` 并推进 `next_run_at` 至次日所有者时区设定时刻（默认 `03:00`）。
   - 有变化时派发后台整理回合，注入今日日期与整理指令；执行期间 `InternalToolService` 实时计数并硬拦截超额退役（`> clamp(floor(total * 0.20), 3, 30)`）、超额写入（`> 10`）、`forget`/`replace` 及针对 `origin = "owner"` 事实的退役。

#### 2.3.2 私聊文本直出、静默净化与富交互卡片结算

1. **私聊文本直出（`directTextReply`）**：
   - 运行启动时，仅当 `system_settings["features"].streamBotReplies == true` 且 `channel.kind == "bot_dm"` 且 `run.origin == "user"`（非子代理、非群聊、非自动化、非成果线程、非独立外部会话）启用直出模式，向模型暴露 `SendRichMessageToUser` 替代纯文本工具路径。
   - 首个 `text_delta` 经 `mayBeSilentReplyPrefix` 放行后，由 `ReplyPreviewBroker` 写入内存环形最新态（按 `channel_id` 索引、`MAX_REPLY_PREVIEW_CHARS = 8_000`、标识 `text:<assistantId>`）并唤醒挂起的 `GET /api/v0/channels/:id/reply-preview?after=<rev>` 长轮询请求。
   - 模型 `message_end` 时，先经 `sanitizeSilentReplyText` 清洗：若为空则静默结束回合且撤回预览；否则通过 `sendChain` 合成标准消息写入 `channel_messages`（按 `(channel_id, client_id)` 幂等去重）。异常停止、供应商错误或截断时等待在途预览完成并撤回预览，不落库残缺正文。
2. **提问卡片原子结算**：
   - 发布提问卡、接收普通用户消息、提交 `widget-response`、提交 `widget-dismiss` 四类写操作，在事务开头统一获取 `pg_advisory_xact_lock(channel_id_hash)`。
   - 锁内先复检 `client_id` 幂等键，防止并发重复发消息绕过预检或误关后发卡片。
   - 根据作用域（主线 `root_message_id IS NULL` vs 分支 `root_message_id = <bid>`）查找当前未结算提问卡：普通消息到达置 `widgetDismissalReason = "moved-on"`；新提问卡发布置旧卡 `superseded`；显式跳过置 `dismissed`（不唤醒 Bot）；显式回答写 `respondedValue` 并唤醒 Bot（已结算卡片再次提交直接返回权威卡片不唤醒）。
3. **用户表单直填、凭据入库与地图卡片解析**：
   - 用户提交表单值后，Server 直接将值透传至目标宿主机/虚拟电脑驱动完成填充，返回结果经 `parseUserFormReceipt` 严格白名单过滤后再写回 `channel_messages.metadata` 与模型上下文，原始表单值在内存请求结束后立即丢弃零落盘。
   - **凭据卡（ProcessSecret）**：用户提交 `process-secrets` 经 `validateProcessSecretName` 校验后以长期命名主键 `(owner_key, name)`（支持可选 `bot_id` 与 `protected` 保护标志）AEAD 加密落入 `71 process_secrets.secret_enc`，仅向聊天时间线写脱敏成功回执。
   - 插件工具返回 JSON 时，运行时调用 `presentationReferencesInResult` 提取地点与路线索引存入 `run_items.payload.placeIndex`；Bot 发送 `presentation` 前，服务端回填该 Bot 及子代理近 24 小时索引（缺失时最多等待 3 秒短重试）、执行严格坐标/leg/HTTPS 校验并生成 `presentationFallback` 文本。

#### 2.3.3 多 Bot 接力与统筹群并行派活 / 栅栏汇总

1. **群聊路由与按作用域并行运行租约（`bot_run_leases`）**：
   - `30 bot_run_leases` 采用**复合主键 `(bot_id, scope)`**（含 `run_id UNIQUE`、`lease_token`、`owner_worker_id`、`expires_at`）：
     - `foreground`：主前台会话（私聊/群聊等用户前台交互），同一 Bot 的前台运行串行互斥；
     - `outcome:<id>`：独立 Outcome 工作项执行作用域，可与 `foreground` 及其他 Outcome 合法并行；
     - `outcome-thread:<id>`：Outcome 规划/评审线程作用域，可与其他作用域合法并行；
     - `automation:<id>`：例行任务/后台自动化作用域，可与 `foreground` 合法并行。
   - 接力群（`relay`）：创建 `channel_rounds` 与有序 `channel_deliveries`（支持 `@提及` 过滤），Worker 逐个为目标 Bot 获取 `(bot_id, "foreground")` 租约后派发运行；单轮结束按接力规则推进或收敛。
   - 统筹群（`coordinated`）：用户发言通过纯函数 `resolveCoordinatedResponderIds` 路由（`@all` → 全员；`@成员` → 点名者；无 `@` → `chief_first` 仅管理员 / `all_turns` 全员），新用户消息立即 supersede 唤醒；Bot 普通群内回复为 `visible`，轮末**绝不自动开新轮**。
2. **并行派活与栅栏汇总**：
   - 管理员调用 `DelegateGroupWork`：在按群咨询锁内创建 1 条父 `group_tasks` 与 `N` 条子 `group_tasks`（`assignee_bot_id` 为各成员），为每名被派成员并发创建独立 `channel_rounds`（`responderIds = [member]`，系统派活触发消息携带 `taskId`/`batchId`）并立即入队执行。
   - 成员调用 `ReportGroupWork` 写入 `status = done|blocked` 与 `evidence`/`note`；若成员 `channel_deliveries` 完成时仍未回报，完成钩子自动将其子任务置为 `blocked`（`note = "未回报"`），避免栅栏永久卡死。
   - 每次子任务进入终态后，在按群事务锁内检查父任务下是否已全部终态且 `evidence.summaryWokenAt IS NULL`；满足则原子写入 `summaryWokenAt = now()` 并创建唯一一条系统汇总消息与管理员 `channel_rounds`，保证单次唤醒不丢报不双发。

#### 2.3.4 子代理派发隔离与例行任务 / Webhook 调度

1. **子代理派发与崩溃对账**：
   - 父 Bot 派发子代理时，标准化 `subagent_type`（5 类）与 80 字符标题，按 `parentOnlyToolsFor` 生成裁剪后工具白名单；若提示词含禁权工具名则附加 `<system_reminder>` 返还父 Bot；持久化 `subagents` 并投递至 `job_queue`。
   - Worker 启动时与周期性执行 `reconcileOrphanSubagents`，发现运行租约过期或失联的子代理后按尝试次数决定重试或收口为 `failed`，并发布 `subagent.failed` 唤醒父 Bot。
2. **例行任务与 Webhook**：
   - `RoutineScheduler` 计算 `cron`（IANA 时区）/ `interval` 的下次触发点 `next_run_at`，到期时以 `dedupe_key = routine:<id>:<scheduled_for>` 原子插入 `routine_executions` 与 `job_queue`（`FOR UPDATE SKIP LOCKED`），确保水平扩展与重启零重发。
   - 外部 Webhook 到达 **`POST /api/v0/automation-hooks/:id`**（**必须完整兼容外部已配置的 `/api/automation-hooks/:id` 与 `/api/automation-hooks/*`**）或专属 Routine Webhook 端点时，校验签名或常量时间 Bearer Token 哈希，记录 `last_triggered_at` 并投递事件执行作业。

#### 2.3.5 日程聚合、ICS 订阅与 CalDAV 双向回写

1. **统一聚合与只读 ICS**：
   - `ScheduleService` 聚合 `outcomes`（`goal_due`、`todo`、`scheduled_once`、`note`）、`outcome_work_items`（`work_item`、`human_task`）、`routines`（`routine_run` 窗口展开）与 `group_tasks`（内部日程视图可见、ICS/CalDAV 排除），各来源独立容错降级。
   - ICS 订阅 `GET /calendar/feed/<43字符令牌>.ics` 按令牌 SHA-256 查 `calendar_feeds`，渲染今天 `-30d .. +180d` 窗口 `VEVENT`（排除 `external_event` 与 `group_task`）。
2. **CalDAV 协议与回写**：
   - `caldav` 路由优先于 `/api` 挂载，先做等耗时 Basic 认证与三维限流（账号 600/min、IP 20/min、用户名 10/min），支持 5 秒同账号窗口缓存（写操作立即作废）。
   - `PUT`/`DELETE` 先按资源行锁校验 `If-Match`（不符返 `412`），再经 `CalDavWriteBackMatrix` 按条目 ID 后缀路由至标准业务 Service（如 `setOutcomeDue`、`setWorkItemSchedule`、`updateTodo`/`cancelTodo`/`completeTodo`），严禁绕过业务状态机；新建仅落所有者待办且不触发 Bot；客户端附属属性写回 `calendar_sync_accounts.client_props` / `resources` JSONB；若存在被忽略字段或规范化差异则省略响应 `ETag`；写成功后发出 `outcome.schedule.changed`（`source = "calendar_sync"`）。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 12

- `BotLifecycleService`：Bot CRUD、单所有者校验、`BotRecipe` 导入导出与企业清洗。
- `IdentityAndMemoryService`：唯一身份写入门禁 `setIdentity`、统一记忆变更事务 `withMemoryChange`、快照对比恢复与 `CurationGuard`。
- `ContextCompactionService`：上下文 Token 估算、混合历史压缩、纪元推进与归档管理。
- `SkillLibraryService`：共享/私有/插件只读技能存储、`SKILL.md` 解析与稳定排序目录组装。
- `ChatAndCardService`：私聊直出预览代理、静默回复过滤器、提问卡事务锁结算器、表单直填与回执白名单器、凭据加密存储器、地图引用索引解析器。
- `GroupCollaborationService`：接力轮次引擎、统筹群路由器、`DelegateGroupWork`/`ReportGroupWork` 栅栏器、`GroupGoal` 验收器、`GroupTask` 事务锁服务、`agent_dm` A2A 交换器。
- `SubagentOrchestrator`：子代理类型规范化、父子工具隔离过滤器、并发控制与崩溃对账器。
- `RoutineAndWebhookService`：时区感知 Cron/Interval/Event 调度器、修订与执行记录器、Automation Webhook 验签与公网地址探测器。
- `CalendarAndCalDavService`：`ScheduleService`、`CalendarFeedService`、`CalendarSyncAccountService`、`CalDavAuth`、`CalDavProtocolHandler`、`CalendarWriteBack` 与 `ICalCodec`。

### 3.2 数据结构

覆盖需求：1 ～ 12

#### 3.2.1 `BotRecipe`（角色模板分享与安装结构）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `profile` | `{ name, description, avatarColor?, avatarShape? }` | 是 | Bot 基础画像 | `name` ≤ 120，`description` ≤ 2,000 |
| `memory` | `Vec<{ kind?, createdAt?, content }>` | 是 | 可分享记忆 | ≤ 100 项，仅 `profile`/`log`，单条 ≤ 4,000，过滤 `[note]`/`[episode]` |
| `skills` | `Vec<{ name, description?, content }>` | 是 | 附带技能 | ≤ 100 项，`name` ≤ 80，`content` ≤ 32,000 |
| `routines` | `Vec<{ slug, name?, description, content }>` | 是 | 附带例行模板 | ≤ 100 项，`content` ≤ 32,000 |
| `plugins` | `Vec<{ pluginId, name?, description? }>` | 是 | 依赖插件清单 | ≤ 100 项 |
| `visibility` | `Enum(team \| public)` | 是 | 分享可见性 | 总 JSON 长度 ≤ 200,000 字符；企业流转前清洗 25 个敏感/模型字段 |

#### 3.2.2 `MemoryCurationGuardState`（每日记忆整理护栏状态）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `initial_active_count` | `u32` | 是 | 整理前活动事实总数 | 回合启动时冻结 |
| `max_retire_budget` | `u32` | 是 | 本轮最大退役上限 | `clamp(floor(initial_active_count * 0.20), 3, 30)` |
| `retired_count` | `u32` | 是 | 已退役条数 | 达到上限拒绝后续退役并置本轮 `partial` |
| `max_write_budget` | `u32` | 是 | 本轮最大合并写入上限 | 固定 `10` |
| `written_count` | `u32` | 是 | 已写入合并条数 | 达到上限拒绝后续写入 |
| `wake_parent_used` | `bool` | 是 | 是否已汇报未决矛盾 | 每轮最多 `1` 次 |

#### 3.2.3 富交互卡片载荷核心约束

| 卡片类型 | 关键字段 | 强校验与安全红线 |
| --- | --- | --- |
| **提问卡（Question）** | `prompt`, `options`, `multiSelect`, `respondedValue?`, `widgetDismissalReason?` | 同作用域最多 1 张活跃；`widgetDismissalReason ∈ {moved-on, dismissed, superseded}`；客户端权威回执缓存上限 `500` 条 / `256 KiB` |
| **用户表单（UserForm）** | `title(≤120)`, `instruction(≤400)`, `reason`, `domain?`, `fields(1..=8)`, `submitAfterFill?` | 10 种字段类型；`select` 1..=20 项；`target`/`secret` 必带 `domain`；`submitAfterFill` 禁支付/证件类；回执 `UserFormReceipt` 零用户输入值 |
| **凭据卡（ProcessSecret）** | `owner_key`, `name`, `bot_id?`, `protected`, `secret_enc`（入库） | `validateProcessSecretName` 禁覆盖系统环境变量；长期命名复合主键 `(owner_key, name)` 密文入 `71 process_secrets`；明文零落聊 |
| **地图/媒体卡（Presentation）** | `version: 1`, `places(≤50)`, `blocks(1..=20)` | 区块 `markdown(≤20000)` / `place_map(1..=50)` / `ranked_media_list(1..=50)`；路线顶点 `2..=20000` GeoJSON `[lng, lat]`；仅无凭据 HTTPS；仅限 `bot_dm` |

#### 3.2.4 `GroupTaskView` 与 `GroupGoalView`

| 模型 | 关键字段 | 约束 |
| --- | --- | --- |
| `GroupTaskView` | `id`, `channelId`, `number`, `parentNumber?`, `title(≤200)`, `description(≤4000)`, `status`, `note(≤2000)?`, `evidence(≤2000)?`, `revision`, `creator?`, `assignee?` | `number` 群内从 1 递增永不复用；活跃上限 100、子任务上限 30、最多 1 层；快照最多 40 行 / 6,000 字符 |
| `GroupGoalView` | `id`, `channelId`, `title(≤200)`, `criteria(≤4000)`, `status(drafting\|active\|paused\|complete\|stopped)`, `stages(≤30)`, `revision` | 每 stage 含 `{ title(≤200), status(pending\|passed\|rework), evidence?, reworkReason? }` |

#### 3.2.5 `CalDavSyncResourceEntry`（存于 `calendar_sync_accounts.resources` 与 `client_props` JSONB）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `item_id` | `String` | 是 | 对应 `TimeItem.id` | 账号内唯一 |
| `client_uid` | `Option<String>` | 否 | 客户端新建事件时提供的 UID | 非空时账号内唯一 |
| `client_extras` | `serde_json::Value` | 是 | 客户端附属属性原文（`VALARM`/`LOCATION`/`DESCRIPTION`/`CATEGORIES`/`TRANSP`/`X-APPLE-*`） | 单条 ≤ 16 KiB，仅限本账号读写 |
| `updated_at` | `DateTime<Utc>` | 是 | 最后更新时间 | 用于残留清理 |

### 3.3 接口契约

覆盖需求：1 ～ 12（完整端点、请求响应与 Agent 工具清单详见补充文档 [docs/api-and-tools.md](docs/api-and-tools.md)）

#### 3.3.1 Bot、身份认知、记忆与技能接口

- **Bot 生命周期**：`GET/POST /api/v0/bots`、`GET/PATCH/DELETE /api/v0/bots/:id`、`POST /api/v0/bots/:id/archive`、`POST /api/v0/bots/:id/stop`、`POST /api/v0/bots/:id/retry`（兼容 `/api/bots/:id/retry`，返回 `202`）、`GET/PUT /api/v0/bots/:id/avatar`、`GET /api/v0/bots/:id/transcript`、`GET /api/v0/system/busy-bots`
- **角色模板卡**：`GET /api/v0/channel-messages/:mid/bot-template/recipe`、`POST /api/v0/channel-messages/:mid/bot-template`
- **身份修订**：`GET /api/v0/bots/:id/identity/revisions`、`GET /api/v0/bots/:id/identity/revisions/:rid`、`POST /api/v0/bots/:id/identity/revisions/:rid/restore`
- **记忆与快照、整理**：`GET/POST/DELETE /api/v0/bots/:id/memories`、`PATCH/DELETE /api/v0/bots/:id/memories/:mid`、`GET /api/v0/bots/:id/memory-snapshots[/:sid]`、`POST /api/v0/bots/:id/memory-snapshots/:sid/restore`、`GET/PATCH /api/v0/bots/:id/memory-curation`、`POST /api/v0/bots/:id/memory-curation/run`
- **共享/私有技能**：`GET/POST /api/v0/plugin-skills`、`PUT/DELETE /api/v0/plugin-skills/:id`（并对接企业技能安装接口）

#### 3.3.2 频道、会话聚合、私聊直出预览、富交互卡片、统筹群与群任务接口

- **频道与私聊**：`GET/POST /api/v0/channels`、`GET /api/v0/groups`、`GET/DELETE /api/v0/channels/:id`、`GET /api/v0/conversations/:id` 与 `POST /api/v0/conversations/:id/messages`（兼容 `/api/conversations/:id` 及子路径）、`GET /api/v0/channels/:id/{history,branches,library,client-state,reply-preview}`、`GET /api/v0/channels/:id/message-deliveries/:clientId`、`POST /api/v0/channels/:id/{messages,read,round/stop}`、`POST /api/v0/channels/:id/branches/:bid/stop`、`PATCH /api/v0/channels/:id/{name,profile,notification-mute,hidden,coordination}`、`PUT /api/v0/channels/:id/{avatar,members}`
- **消息与富交互卡片**：`GET /api/v0/channel-messages/:mid/context`、`POST /api/v0/channel-messages/:mid/{reaction,widget-response,widget-dismiss,user-form,user-form/prefill,secret}`
- **群任务看板**：`GET /api/v0/channels/:id/tasks?includeClosed=true|false`、`PATCH /api/v0/channels/:id/tasks/:number`（`{ action: "release"|"cancel", expectedRevision, note? }`）

#### 3.3.3 例行任务、Automation Webhooks、日程与 CalDAV 接口

- **例行任务**：`GET/POST /api/v0/bots/:id/routines`、`GET/POST /api/v0/channels/:id/routines`、`GET/PATCH/DELETE /api/v0/routines/:id`、`POST /api/v0/routines/:id/{pause,resume,test}`、`GET /api/v0/routines/:id/{executions,webhook}`
- **Webhook 配置与入站**：`GET/POST /api/v0/server-settings/automation-webhooks`、`DELETE /api/v0/server-settings/automation-webhooks/:id`、`POST /api/v0/server-settings/automation-webhooks/:id/connect`、`GET/PATCH /api/v0/server-settings/automation-webhook-public-url`、`POST /api/v0/server-settings/automation-webhook-public-url/check`、**`POST /api/v0/automation-hooks/:id`（兼容外部已配置回调 `/api/automation-hooks/:id` 与 `/api/automation-hooks/*`）**
- **日程与只读外部叠加**：`GET /api/v0/schedule`、`GET /api/v0/schedule/external/calendars`、`GET /api/v0/schedule/external`
- **ICS 订阅**：`GET/POST /api/v0/calendar/feeds`、`POST /api/v0/calendar/feeds/:id/rotate`、`DELETE /api/v0/calendar/feeds/:id`、`GET /calendar/feed/<token>.ics`
- **CalDAV 同步账号与协议**：`GET /api/v0/calendar/capabilities`、`GET/POST /api/v0/calendar/sync-accounts`、`PATCH/DELETE /api/v0/calendar/sync-accounts/:id`、`POST /api/v0/calendar/sync-accounts/:id/rotate`、`/.well-known/caldav`、`/caldav/*`（`OPTIONS`/`PROPFIND`/`REPORT`/`GET`/`HEAD`/`PUT`/`DELETE`）

#### 3.3.4 Agent 内部工具与增量事件主题

- **全量 Bot 工具目录**：在 [docs/api-and-tools.md](docs/api-and-tools.md) §2 完整登记全部 56 个核心服务端内部工具（含各委托子域）与全部运行时工具（`UploadFile`、`DownloadFile`、`CopyToBox`、`CopyFromBox`、`ListMachines` 等），逐条标注归属 Spec、权限边界与对应接口或 `DEFER`。
- **发布的增量事件主题**：`bot.{created,updated,archived,ready,state.updated}`、`memory.{changed,curation.changed}`、`todo.updated`、`channel.{message.created,delivery.completed,round.stopped,coordination.updated,group_tasks.changed}`、**`group_goal.{updated,progress.updated}`（独立命名空间，不与 Outcome `goal.*` 冲突）**、`subagent.{created,completed,failed,stopped,...}`、`routine.{created,updated,deleted,paused,resumed,execution.*}`、`outcome.schedule.changed`（含 `source = "calendar_sync"`，内部事件流过滤并对外投影为 `goal.schedule.changed`）。

## 4. 数据与状态模型

### 4.1 数据关系（严格对齐 `Spec 002` 83 张独立物理 PG17 表）

本 Spec 严格对齐 `Spec 002` **83 张独立物理 PG17 表单一事实源**，严禁造新表：

| 业务域 | 精确 PG17 表名（对齐 `Spec 002` 编号） | 本 Spec 关键字段与 JSONB 落库约定 |
| --- | --- | --- |
| **Bot、待办与身份** | `07 bots`, `08 bot_identity_revisions`, `09 bot_todo_items` | `bots.instructions`（≤20,000 字符）、`ownership_epoch`、`template_recipe`、`preferences`；`bot_identity_revisions` 每 Bot 裁剪保留最近 50 条；`bot_todo_items` 采用复合主键 `(bot_id, id)` + `position` 承载 Bot 自用 `TodoWrite` 清单 |
| **记忆与技能** | `10 memory_facts`, `11 memory_revisions`, `12 memory_snapshots`, `13 memory_curations`, `14 saved_skills` | `memory_facts` 用 `deleted_at` 标记软退役/已替代（永久删除走物理 `DELETE`）；**`memory_revisions`（`scope TEXT PK`, `revision BIGINT`）按作用域独立递增版本计数，删空全部记忆后仍保留版本号**；`memory_snapshots.kind ∈ {rolling, pre_curation}`；`memory_curations` 存每日时刻与防并发租约；`saved_skills` 以 `(COALESCE(bot_id, zero_uuid), slug)` 去重 |
| **频道、通知与消息** | `15 channels`, `16 channel_members`, `17 channel_messages`, `18 channel_notifications`, `19 channel_rounds`, `20 channel_deliveries`, `21 channel_read_states` | `channels.group_mode ∈ {relay, coordinated}`；`channels.metadata` 存放 `{ coordinator_bot_id, wake_policy, coordination_memory }`；`channel_messages.metadata` 存放各类交互卡片；**`channel_notifications` 独立表保留单调 `sequence BIGSERIAL PK` 与 `key UNIQUE`** |
| **统筹群与看板** | `22 group_goals`, `23 group_tasks`, `24 group_task_requests` | `group_goals.stages` 存阶段验收数组；**`group_tasks` 保留物理列 `revision INT` 乐观锁**与 `(channel_id, number)` 唯一、`evidence` 存 `{ report_evidence?, summary_woken_at? }`；**`group_task_requests` 独立表（`request_id TEXT PK`, `task_id UUID`）保证 `request_id` 全局唯一与任务级反向查询** |
| **上下文、租约、子代理与凭据** | `25 context_sessions`, `29 automation_results`, `30 bot_run_leases`, `32 subagents`, `71 process_secrets` | `context_sessions` 存 `continuity`、`compaction_epoch`、`prompt_snapshot`、`compactions`；**`bot_run_leases` 采用复合主键 `(bot_id, scope)` 支持 `foreground`/`outcome:<id>`/`outcome-thread:<id>`/`automation:<id>` 跨作用域并行**；`subagents` 存 5 类规范化类型与 `attempts_json`；**`process_secrets` 采用复合主键 `(owner_key, name)` + `protected BOOL` 存长期命名密钥** |
| **例行任务与 Webhook** | `52 routines`, `53 routine_revisions`, `54 routine_executions`, `55 automation_webhooks` | `routines.trigger_config` 存多 schedules（≤8）、Webhook/插件事件配置；`routine_executions` 以 `dedupe_key` 防重复触发并 `ON DELETE RESTRICT` 引用修订；`automation_webhooks` 存 `token_hash` 与加密 `secret_enc` |
| **日程与 CalDAV** | `56 calendar_feeds`, `57 calendar_sync_accounts` | `calendar_feeds.scope` 存 `{ kinds, include_links }`；**`calendar_sync_accounts` 为 CalDAV 服务端账号表，含独立列 `username TEXT UNIQUE`、`secret_hash TEXT`、`label`、`resources JSONB` 与 `client_props JSONB`（存单条 ≤ 16 KiB 客户端附属属性）** |

关联读写共享表（定义于 `Spec 002`，由 `Spec 004`/`Spec 006` 协同使用）：`26 runs`、`27 run_items`（含 `compaction` 项与 `placeIndex`）、`33 events`、`34 job_queue`、`05 idempotency_keys`、`03 system_settings`、`37 assets`、`38 outcomes`、`43 outcome_work_items`。

### 4.2 状态流转

#### 4.2.1 提问卡片（Question Card）生命周期状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `open` | 当前作用域唯一活跃提问卡 | 锁内发布提问卡（同时置旧 `open` 卡为 `superseded`） | 转为以下任一终态 |
| `answered` | 已记录结构化回答 | 锁内收到有效 `widget-response`（写入 `respondedValue` 并唤醒 Bot） | 终态不可回退 |
| `moved-on` | 用户继续发普通消息自动关闭 | 锁内同作用域接受新普通消息/附件/回复 | 终态不可回退 |
| `dismissed` | 用户主动跳过 | 锁内收到 `widget-dismiss`（不唤醒 Bot） | 终态不可回退 |
| `superseded` | 被同作用域新提问卡取代 | 锁内同作用域发布新提问卡 | 终态不可回退 |

#### 4.2.2 群任务（`group_tasks`）状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `open` | 待认领/待开始 | 创建未选 `me`、指派他人、释放（`assignTo = "none"`）、成员移出/Bot 归档释放 | 认领→`in_progress`；取消→`cancelled` |
| `in_progress` | 负责人执行中 | `CreateGroupTask(assignTo="me")`、`ClaimGroupTask`、或从 `blocked` 恢复 | 阻塞（必带 `note`）→`blocked`；完成（必带 `note` 且无未结子任务）→`done`；转交/释放→`open`；取消→`cancelled` |
| `blocked` | 阻塞等待外部条件 | 负责人提交 `status=blocked` + 非空 `note`；或统筹群被派成员未回报自动结清 | 负责人恢复→`in_progress`（清除阻塞原因）；转交/释放→`open`；取消→`cancelled` |
| `done` / `cancelled` | 终态（取消级联取消未结束子任务） | 负责人完成 / 负责人·创建者·用户取消 | 终态不可重开（需新建任务） |

#### 4.2.3 统筹群目标（`group_goals`）状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `drafting` | 拟定中 | 管理员 `SetGroupGoal` 首次设置或替换 `stages` | 阶段开始推进/验收→`active`；全阶段 `pass`→`complete`；手动暂停/停止 |
| `active` | 活跃推进中 | 存在待验收或进行中阶段 | 全阶段 `pass`→`complete`；`paused` / `stopped` |
| `paused` / `stopped` / `complete` | 非可验收态 | 手动暂停、停止或全部阶段通过 | 拒绝 `ReviewGroupStage`，仅可通过 `SetGroupGoal` 重新打开 |

#### 4.2.4 子代理（`subagents`）与例行任务执行（`routine_executions`）状态机

| 对象 | 状态序列 | 关键约束 |
| --- | --- | --- |
| `subagents` | `queued` → `running` → `completed` / `failed` / `stopped` | 崩溃重启对账将失联租约按尝试预算重试或收口为 `failed` 并唤醒父 Bot |
| `routine_executions` | `queued` → `running` → `completed` / `failed` / `cancelled` / `skipped` | 依赖 `dedupe_key` 唯一防重复执行；`skipped` 记录 `skipReason` |

## 5. 错误处理

### 5.1 错误类型

- **权限与空间隔离错误（`401`/`403`）**：`unauthorized`、`bot_ownership_forbidden`、`bot_frozen`、`bot_transferred`、`enterprise_model_managed_by_hub`（企业空间禁改模型）、`group_task_forbidden`、`group_task_unavailable`、`coordination_forbidden`。
- **并发与状态冲突错误（`409`/`412`）**：`memory_fact_changed`、`group_task_duplicate`、`group_task_claimed`、`group_task_revision_conflict`、`group_task_closed`、`group_task_depth`、`group_task_limit`、`group_task_subtasks_open`、`group_task_assignee_invalid`、`routine_revision_conflict`、`calendar_sync_account_limit`、CalDAV `412 Precondition Failed`（`If-Match` 不匹配或业务修订冲突）。
- **参数与载荷校验错误（`400`/`415`）**：`invalid_request`、`invalid_json`、`presentation_reference_unresolved`、`process_secret_name_invalid`、`user_form_invalid`、CalDAV `400 valid-propfind/bad-request`、`415 Unsupported Media Type`。
- **限流与外部依赖错误（`429`/`503`）**：`rate_limited`（带 `Retry-After`）、`form_driver_unavailable`、`dependency_unavailable`。

### 5.2 错误响应格式

标准 JSON API 严格复用 `Spec 002` 定义的 `ApiErrorEnvelope`：

```json
{
  "error": {
    "code": "group_task_claimed",
    "message": "The task is already owned by another member.",
    "retryable": false,
    "details": {
      "taskNumber": 12,
      "assigneeBotId": "01941234-5678-7abc-8def-0123456789ab"
    }
  }
}
```

CalDAV 协议错误遵循 RFC 4918 / RFC 4791 XML 错误信封（`403`/`400` 带命名空间前置条件元素，`401` 带 `WWW-Authenticate: Basic realm="BotSeat", charset="UTF-8"`）：

```xml
<?xml version="1.0" encoding="utf-8"?>
<D:error xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:CS="http://calendarserver.org/ns/">
  <D:supported-report/>
</D:error>
```

### 5.3 处理策略

1. **工具调用拒绝语义**：身份认知越权、记忆整理护栏触发、`RetireMemory` 拒绝、群任务工作前未认领拦截等均向模型返回清晰的正常工具结果（如 `refused: ...`），而不是崩溃运行或抛未捕获 500。
2. **事务失败与回滚**：提问卡结算、记忆变更+快照、群任务创建/认领/级联取消、CalDAV 单资源回写均在单个 PostgreSQL 事务内提交或整体回滚，不残留半成品状态。
3. **局部降级不拖垮整体**：日程聚合任一来源（如例程展开）失败仅缺失该来源并记录警告；CalDAV 回写触发异步放行等内部副作用失败不回滚已成功的主数据写入；地图卡片缺失商家评分/营业状态时省略而非伪造。
4. **重试与幂等**：普通发消息（`clientId`）、群任务创建（`clientRequestId`）、例行任务调度（`dedupe_key`）、CalDAV 客户端新建（同 `UID`）均保证幂等重试无重复记录。

## 6. 正确性属性

### 6.1 属性 1：Bot 单所有者独占与企业模型零越权

*对于任何* Bot/频道/例行任务读写与角色模板流转序列，系统都应该满足：同一 Bot 任意时刻仅有单一有效所有者；企业空间任何路径均不可写入自定义模型配置；经企业空间导出或导入的 `BotRecipe` 不含任何禁用模型、凭据、预算、审批或宿主机字段。

**验证需求：** 需求 1

### 6.2 属性 2：记忆永久删除零残留与每日整理护栏不可绕过

*对于任何* 记忆写入、替代、退役、永久遗忘（`forget`/单条删）、清空与每日整理交错序列，系统都应该满足：一旦某事实被永久删除，其原始文本绝不再出现在该 Bot 的任何现存快照（含 30 条常规快照与 7 天整理前快照）或变更记录中；每日整理回合中退役条数绝不超过 `clamp(floor(N * 0.20), 3, 30)`、写入绝不超过 `10` 条、且来源为 `owner` 的事实零被退役。

**验证需求：** 需求 2

### 6.3 属性 3：提问卡片单作用域单活跃与终态不可逆

*对于任何* 并发到达的提问卡发布、普通消息发送（含重复 `clientId` 重试）、结构化回答与跳过请求，系统都应该满足：同一作用域（主线或独立分支）任意时刻至多存在 1 张 `open` 提问卡；已进入 `answered`/`moved-on`/`dismissed`/`superseded` 的卡片绝不因历史分页、过期客户端重放或消息重试重新激活，且仅有获胜的结构化回答触发一次 Bot 唤醒。

**验证需求：** 需求 6

### 6.4 属性 4：群任务原子互斥与统筹群并行栅栏单次唤醒

*对于任何* 多 Bot 并发认领同一群任务及统筹群并行派活回报序列（含成员异常退出未回报），系统都应该满足：同一群任务至多被一个成员成功认领且 `revision` 严格单调递增；统筹群一次 `DelegateGroupWork` 派出的全部子任务最终必全部进入终态（未回报自动标 `blocked`），且父任务关联的管理员汇总唤醒恰好触发一次（零丢报、零双发）。

**验证需求：** 需求 8、需求 9

### 6.5 属性 5：敏感输入零明文落库与子代理权限零越权

*对于任何* 用户表单提交、敏感凭据提交与子代理派发序列，系统都应该满足：表单输入值与 `process_secrets` 原文绝不出现在 `channel_messages`、`events`、运行日志或模型提示词中；子代理永远无法发现或调用其类型被裁剪的父专属工具，也无法修改主 Bot 身份认知或记忆。

**验证需求：** 需求 2、需求 6、需求 10

### 6.6 属性 6：CalDAV 冲突保护、防回环与时间零漂移

*对于任何* CalDAV 并发 `PUT`/`DELETE`、跨夏令时日期转换与含客户端附属属性的读写往返，系统都应该满足：`If-Match` 不匹配必返回 `412` 且零修改；只读账号或不支持类型绝不发生业务写入；全天条目在 `dueAt` 本地午夜与 `VALUE=DATE` 之间双向无漂移；客户端附属属性严格隔离在所属同步账号内，绝不泄露至业务表、其他账号或 ICS 订阅；写入成功后 ETag/CTag 即刻更新且不触发回环写。

**验证需求：** 需求 12

## 7. 测试策略

### 7.1 单元测试

- `botseat-core` 纯逻辑单测 + `proptest`（分支覆盖率 ≥ 90%）：
  - `BotRecipe` 解析与 25 个企业敏感字段递归清洗；
  - 身份认知准入校验与 20,000 字符边界、每日整理护栏配额与禁用动作测试；
  - `silent-reply` 中英文哨兵/括号注释识别、前置剔除与流式前缀暂缓矩阵测试；
  - `user-forms` 表单校验、支付字段拦截、回执白名单、`process-secrets` 环境变量名校验；
  - `presentation` 坐标/GeoJSON 顺序、leg 连续性、HTTPS 校验、引用索引解析与纯文本降级测试；
  - `group-tasks` 状态机与权限矩阵、`group-coordination` 路由与工具可见性测试；
  - `subagent-dispatch` 5 类规范化、父子工具裁剪与 `<system_reminder>` 生成测试；
  - `icalendar` 折行/转义往返、`TZID`/夏令时/全天互逆映射与 CalDAV 回写映射表全量分支测试。

### 7.2 集成测试（基于 `scripts/test-db.sh` 临时 PG17 容器）

- **提问卡 16 组 5 路竞态与回滚测试**：并发重复回答、显式跳过、重复 `clientId` 普通消息、旧 nonce 重放、独立分支隔离与事务回滚；
- **记忆变更与快照集成测试**：同回合合并、基线补录、30 条淘汰、7 天整理前快照隔离、`forget` 跨快照彻底抹除、并发整理租约互斥；
- **群任务与统筹群并发测试**：多协程并发抢认同一任务（仅 1 成功）、咨询锁编号单调、成员移出/归档自动释放、并行派活成员未回报自动标 `blocked` 及栅栏单次唤醒校验；
- **上下文压缩与混合历史测试**：超阈值触发压缩、`compaction_epoch` 推进、混合直出与工具消息续写无损、`channel_messages` 原文不变；
- **例行任务与 Webhook 集成测试**：时区 Cron 计算、5 分钟间隔限制、`dedupe_key` 并发防重、通用 Webhook 仅唤醒所属 Routine；
- **CalDAV 协议集成测试**：`/.well-known/caldav`、`PROPFIND`/`REPORT`/`GET`/`PUT`/`DELETE`、等耗时认证、三维限流、`If-Match` `412`、新建待办幂等、附属属性账号隔离与 ETag/CTag 缓存作废。

### 7.3 端到端与黑盒测试

- 私聊文本直出端到端延迟与异常撤回回放（模拟模型分片、用户中途停止、供应商报错与长度截断）；
- 多 Bot 接力群（6 人）与统筹群（24 人）全流程黑盒回放（含 `@提及`/`@all`/打断/停止轮次/`agent_dm` A2A 交换）；
- 子代理崩溃重启对账黑盒测试（模拟进程重启后僵尸子代理自动收口并唤醒父 Bot）；
- 标准 CalDAV 客户端协议一致性对拍脚本（覆盖 Apple 日历与 DAVx5 典型 `PROPFIND` → `REPORT` → `PUT` → `DELETE` 序列）。

### 7.4 验证映射

| 需求 | 对应 FP | 设计章节 | 验证方式 |
| --- | --- | --- | --- |
| `requirements.md` 需求 1 | `FP-026` | `design.md` §3.2.1、§3.3.1、§4.1、§6.1 | Bot CRUD/独占/企业清洗单测 + PG17 集成测试 |
| `requirements.md` 需求 2 | `FP-027` | `design.md` §2.3.1、§3.2.2、§4.1、§6.2 | 身份修订/记忆快照抹除/整理护栏单测 + PG17 集成测试 |
| `requirements.md` 需求 3 | `FP-028` | `design.md` §2.2、§4.1 | 压缩阈值/混合历史续写 PG17 集成测试 |
| `requirements.md` 需求 4 | `FP-029` | `design.md` §2.2、§3.3.1、§4.1 | 共享/私有/插件技能去重与目录稳定排序测试 |
| `requirements.md` 需求 5 | `FP-030` | `design.md` §2.3.2、§3.3.2、§4.1 | 文本直出分片/撤回回放 + `silent-reply` 单测 + 聊天历史分页测试 |
| `requirements.md` 需求 6 | `FP-031` | `design.md` §2.3.2、§3.2.3、§4.2.1、§6.3、§6.5 | 提问卡 16 组并发竞态 PG17 测试 + 表单/凭据零明文安全测试 |
| `requirements.md` 需求 7 | `FP-032` | `design.md` §2.3.2、§3.2.3 | `presentation` 契约/引用索引 3 秒重试/文本降级单测与集成测试 |
| `requirements.md` 需求 8 | `FP-033` | `design.md` §2.3.3、§3.3.2、§4.1、§6.4 | 接力轮次/停止/`bot_run_leases` 互斥/`agent_dm` A2A 集成测试 |
| `requirements.md` 需求 9 | `FP-034` | `design.md` §2.3.3、§3.2.4、§4.2.2、§4.2.3、§6.4 | 统筹群路由/并行栅栏单次唤醒/Goal 验收/群任务并发认领 PG17 测试 |
| `requirements.md` 需求 10 | `FP-035` | `design.md` §2.3.4、§4.2.4、§6.5 | 子代理工具裁剪单测 + 崩溃重启对账集成测试 |
| `requirements.md` 需求 11 | `FP-036` | `design.md` §2.3.4、§3.3.3、§4.2.4 | Cron 时区/Interval/Webhook 验签与并发防重 PG17 测试 |
| `requirements.md` 需求 12 | `FP-037` | `design.md` §2.3.5、§3.2.5、§3.3.3、§6.6 | 日程聚合降级/ICS 限流/CalDAV 协议与回写全量集成测试 |

## 8. 风险与待确认项

### 8.1 风险

- **CalDAV 客户端方言差异**：Apple 日历（macOS/iOS）、Thunderbird 与 Android DAVx5 在 `PROPFIND` 属性请求、`href` 编码、缺失 `If-Match` 及 `VTODO` `DUE`/`DTSTART` 类型处理上存在细微差异，需在集成测试中构造三大客户端真实请求样本回放验证。
- **高并发群聊与提问卡锁粒度**：按 `channel_id` 咨询锁可保证强一致，但单频道事务内必须严禁发起外部网络调用（如通知推送、模型请求），全部异步副作用须在事务提交后投递至 `job_queue` 或 `outbox_deliveries`，避免长锁阻塞。
- **私聊文本直出内存预览态同步**：当前单 `worker` 主进程模式下 `ReplyPreviewBroker` 走进程内广播即可达到 `< 50 ms` 延迟；若未来 `--role=server` 与 `--role=worker` 分离部署，预览增量需通过 PG `LISTEN/NOTIFY` 或内部轻量流通道转发。

### 8.2 待确认项

- **多 Agent 联合复核**：本 Spec 作为第二波核心业务规格，完成后需与 `Spec 002`（表结构）、`Spec 004`（鉴权、事件流与活动面板）、`Spec 006`（Outcome 与日程 `TimeItem` 写入口）及 `Spec 007`（Computer 8790 内部工具回调与表单驱动）执行跨 Spec 联合对齐复核，确认无契约漂移后再进入编码阶段。

### 8.3 Spec 007 执行器与提示词装配接线契约

为确保 `Spec 005` 独立交付时不伪造任何执行结果，并为 `Spec 007`（`NativeAgentLoop`）提供零耦合对接入口，`crates/botseat-worker/src/spec005/` 显式导出两类核心端口：

1. **异步执行器端口 `botseat_worker::spec005::BotRunExecutor`**（位于 `crates/botseat-worker/src/spec005/executor.rs`）：
   - 通过 `register_spec005_handlers(runtime, pool, worker_id, executor: Option<Arc<dyn BotRunExecutor>>)` 注入；`botseat-daemon` 通过 `DaemonRuntimeHooks.bot_run_executor` 透传；
   - 当 `executor == None`（`Spec 007` 接入前）时，`BotWakeQueueHandler`（`channel_round` / `user_turn` / `question_answered` / `subagent_run` / `memory_curation`）与 `AutomationQueueHandler`（`routine_execution`）均诚实返回可重试 `unavailable` 错误，绝不把未执行的交付、子代理或例行任务写成 `completed`/`blocked`（`"未回报"`）；每日记忆整理通过 `release_curation_lease_deferred` 记为 `deferred` 且不推进 `memory_curations.last_run_at` 基线；
   - 当 `executor == Some(exec)` 时，处理器先创建真实 `runs` 行（`origin = user / group / subagent / routine / curation`）并启动 `(bot_id, scope)` 租约心跳续期，执行完成后再推进 `runs`、交付、子代理、例行任务或整理状态。
2. **统一提示词装配器 `botseat_worker::spec005::PromptContextAssembler`**（位于 `crates/botseat-worker/src/spec005/prompt_context.rs`）：
   - `PromptContextAssembler::assemble(bot_id, channel_id)` 一次性拼装供 `Spec 007` `NativeAgentLoop` 直接注入的全部 Spec 005 环境上下文：
     - `<instructions_update>`（原子消费 `bots.preferences.instructionsUpdatePending` 一次性标志）
     - `<skills_catalog>`（复用 `load_and_format_skills_catalog` 确定性排序）
     - `<memory_data>`（复用 `format_memory_prompt_data_block` 非指令数据包装）
     - `<group_task_board_data>`（复用 `render_group_task_board_snapshot` 40 行/6,000 字符上限）
     - `<group_goal_data>` 与 `<group_coordination_memory>`（统筹群目标与共享记忆）
3. **事务内原子唤醒入队契约**：
   - 全部异步唤醒均在业务写事务提交前通过 `JobQueueRepo::enqueue_in_tx(&mut tx, ...)` 原子写入 `job_queue`：`bot_dm` 用户发消息写入 `bot-wake`（`kind = "user_turn"`），提问卡唯一赢家确认写入 `bot-wake`（`kind = "question_answered"`），群接力/统筹派活/栅栏汇总写入 `bot-wake`（`kind = "channel_round"`），子代理创建与僵尸对账重试写入 `bot-wake`（`kind = "subagent_run"`），例行任务触发写入 `automation`（`kind = "routine_execution"`）。
