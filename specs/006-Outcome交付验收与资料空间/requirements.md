# 需求文档 - Outcome 交付验收与资料空间

状态：Ready for Review

## 简介

在多 Bot 协同与复杂任务交付场景下，单纯依靠聊天流无法保证目标边界清晰、风险决策可控、交付依据可验证以及产出的文档与文件可沉淀复用。本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 的 `FP-038` ～ `FP-045`，依托 [Spec 002](../002-核心领域模型与PG17数据库基座/README.md) 定义的纯领域状态机与 PostgreSQL 17 规范化表结构，在 Rust 后端（`botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker`）中完整构建以下价值闭环：

- **统一目标与任务承载**：消除历史分散的待办、想法、单次安排与笔记平行表，让所有目标形态在同一套状态、附件、规划与演进体系中流转；
- **人机协同可控交付**：用独立规划/审查线程、冻结版合同、服务端权威决策卡片、一等人工动作卡与 5 级可信度交付依据，确保“AI 负责准备与执行，所有者掌握合同批准、关键裁决与最终验收”；
- **全景可见与资料沉淀**：通过读时推导的任务全景视图与基于内容寻址的全量资料空间，让所有者随时看清“Bot 在做什么、需要我处理什么、产出了什么文件”，并支持回收站安全软删与复用。

本能力服务于个人自托管用户、企业空间员工与多 Bot 协同团队。

## 术语表

- **System**：BotSeat Rust 服务端、后台调度引擎与核心领域库（`botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker`）。
- **Outcome（交付目标）**：统一承载 `standard`（标准可验证交付）、`tracked`（跟踪挂板目标）、`scheduled_once`（单次定时执行）、`todo`（现实待办）、`explore_idea`（探索想法）与 `note`（笔记）六种形态的一等业务对象。注意：`bot_todo_items`（Bot 内部自用步骤清单）独立于面向所有者的 `outcomes(kind = 'todo')`，二者不混淆、不合并。
- **Contract Revision（合同修订）**：标准 Outcome 下版本号单调递增的交付契约快照（含目标陈述、验收标准 `Criteria`、包含/排除边界与可选预算），经所有者显式批准后冻结生效。
- **Outcome Thread（目标专属线程）**：绑定于特定 Outcome 的 Agent 对话/推理线程，按 `role` 分为 `planner`（规划角色）与 `reviewer`（审查角色），与 Bot 主对话和执行工作项子线程隔离。
- **Decision Card（决策卡片）**：执行或规划遇到歧义、超边界、凭据授权、错过排期或外部状态未知时向所有者发出的结构化裁决卡；选项及其副作用由服务端权威生成与冻结。
- **Human Action Card & Receipt（人工动作卡与回执）**：当交付路径包含现实世界人工步骤时生成的结构化指引卡（`executor_type = human`）及所有者提交的完成回执与证据。
- **Evidence Credibility（5 级可信度）**：交付依据的权威等级，从高到低依次为 `deterministic_check` > `human_confirmed` > `external_record` > `agent_report` > `ai_prereview`；其中后两级仅具参考建议效力，不得单独支撑必选验收项 `PASS`。
- **Outcome Inbox（决策收件箱）**：基于 `outcome_decisions`、`outcome_work_items`、`outcome_reviews`、`outcomes`（及企业空间 `enterprise_delegations`）实时 UNION 投影的统一待办裁决视图，不另建冗余副本表。
- **Materials Space（资料空间）**：基于 `library_entries` 与 `assets`（SHA-256 内容寻址）聚合笔记、对话文件、目标附件、目标文件产物、人工回执附件与直传文件的全局资料管理与回收站空间。

## 范围说明

### In Scope

- `FP-038`：Outcome 六种统一类型生命周期、Go 意图接单（`/outcomes/intake`）、同源拆分、原地转换（`/convert`）、统一动作（`/actions`）与 `note` 共享记忆双向同步；
- `FP-039`：规划/审查专属线程（`planner` / `reviewer`，三档模式 `triage`/`advice`/`contract_plan`，`research_readonly` 模式区分允许内部规划状态写入与禁止外部业务副作用，每角色并发上限 5，回合独立模型覆盖）、合同修订与批准冻结、任务计划（`SavePlan`）及独立排期/截止日/延后（`/due`、`/work-items/:wid/schedule`、`DeferWorkItem`，不破合同）；
- `FP-040`：全局与单目标决策收件箱（`/outcome-inbox`、`/outcomes/:id/inbox`）、决策呈现/裁决/撤回（`/decisions/:id/{resolve,withdraw}`）、工作项挂起与唤醒、无 WorkItem 决策支持、企业委派分类扩展与通知推送联动；
- `FP-041`：人工工作项列表与详情（`/outcomes/:id/work-items`、`/work-items/:wid`）、动作卡启停草稿暂存（`/start`、`/pause`）、人工回执提交与证据缺口校验（`/receipts`）、只读知识库适配器（`/knowledge/{search,read}`）及 `RequestHumanAction` 工具；
- `FP-042`：5 级可信度交付依据收集、成果类任务级单次驳回审查（`ReviewTaskResult`）、整体初验与预审采纳（`SubmitPrereview`、`adopt-prereview`）、逐条验收评审（`/reviews`）、最终验收（`/acceptance`）、打回返工（`/rework`）、待办自动接受规则（`/auto-accept-rules`）与独立所有权验收权限守卫；
- `FP-043`：工作项与运行组崩溃恢复对账（`/recovery`、`/reconcile`）、运行指标与前景注意力采样（`/metrics`、`/attention`）、成果简报与摘要（`/brief`、`/revisions/:n/results-summary`）、工作线程列表/停止/只读转录（`/work-threads/:botId`、`/stop`、`/transcript`）；
- `FP-044`：任务全景读时展示状态推导（`WorkItemDisplayState`、`RequestDisplayState`、`OutcomeTodoAttention`/`Upcoming`/`DisplayState`、逾期覆盖层）、活动视图（`/activity`）、需要我队列（`/needs-me`）、活动面板（`/activity/panel`）集成与对话内嵌 `TrackOutcome`/`CloseOutcome` 兼容；
- `FP-045`：资料空间全量聚合（`/library/entries`、`/library/entries/recent`、`/library/files`、`/library/preferences`）、4 主分类 + 回收站软删恢复、9 项系统标签与自定义标签、目标文件产物一等资产化（`/outputs/:oid/{file,materialize}`）、置顶/最近打开/关联目标管理与单频道资料库独立兼容。

### Out of Scope

- iCalendar 订阅流与 CalDAV 双向日历同步协议细节（归属 `Spec 005` `FP-037`，本 Spec 仅发射 `outcome.schedule.changed` 与 `outcome.calendar_sync.write` 领域事件并开放排期服务接口）；
- 跨员工委派传输协议、出站脱敏器与两阶段离职交接协议实现（归属 `Spec 011` `FP-079`、`FP-080`，本 Spec 仅守住独立 Outcome 验收权并预留收件箱委派投影钩子）；
- 虚拟电脑容器内具体 Agent 循环执行器与沙箱文件系统（归属 `Spec 007`）；
- 桌面端与移动端具体 UI 视觉与交互组件（归属 `Spec 012`、`Spec 014`，本 Spec 冻结其全部后端 API 与契约）。

## 需求

### 需求 1：Outcome 统一模型、意图接单与类型演进（对应 `FP-038`）

**用户故事：** 作为任务发起人，我希望所有正式目标、挂板跟踪、单次安排、待办、探索想法与笔记都统一以 Outcome 管理，并能随手输入文字或附件由系统自动分诊和原地演进，以便减少分类负担且保留完整上下文。

#### 验收标准

1. WHEN 调用 `POST /api/v0/outcomes` 创建任意 `kind`（`standard`/`tracked`/`scheduled_once`/`todo`/`explore_idea`/`note`）的 Outcome THEN System SHALL 校验对应类型的必填字段（`standard`/`tracked`/`scheduled_once` 必须指定 `botId`；`scheduled_once` 必须提供 `scheduledAt` 与执行指令 `description`；`prepareAt` 必须早于 `scheduledAt` 与 `dueAt`；`syncToMemory` 仅允许 `note`；`budget` 仅允许 `explore_idea` 创建期传入）并按幂等键 `clientRequestId` 落盘 `outcomes` 表。
2. WHEN 调用 `POST /api/v0/outcomes/intake` 提交文本和/或附件 THEN System SHALL 立即持久化源记录并返回 `202`，同时在后台异步调度 `planner` 线程以 `planMode = triage` 执行自动分诊（通过 `ClassifyOutcome` 工具选择原地单条转换 `single_convert` 或保留源 `note` 并拆出多条关联 `parentOutcomeId` 子项 `split_from_note`）；经由接单识别出的 `todo` MUST 直接进入 `open` 状态而非 `suggested`。
3. WHEN 调用 `POST /api/v0/outcomes/:id/convert` 进行原地类型转换或调用 `POST /api/v0/outcomes/:id/actions` 执行生命周期动作（`accept_todo`、`restore`、`pause`、`resume`、`archive`、`unarchive`、`cancel`、`snooze`、`complete`、`dismiss`、`handoff_to_bot`、`close_tracked`）THEN System SHALL 校验乐观锁 `expectedRevision` 与合法状态转移，保留原 `outcomeId` 与历史附件，并在 `targetKind = standard` 且 `autoPlan != false` 时触发规划回合返回 `202`。
4. WHEN 创建、更新、归档或取消 `kind = note` 且开启 `syncToMemory` 的笔记 THEN System SHALL 将提炼后的摘要（不超过 500 字符）带 `source_outcome_id` 溯源同步写入或撤销 `memory_facts`（作用域 `user`，命名空间 `user:notes`），且不复制长正文进记忆表；当对 `archived` 或 `cancelled` 笔记执行 `unarchive` 时 MUST 恢复为 `active` 并重建对应记忆索引。
5. WHEN 调用 `GET /api/v0/outcomes` 按 `kinds`、`statuses`、`view`（`all`/`needs_me`/`suggestions`/`history`）、`tag`/`tags`、`botId`、`query`、时间范围（`from` < `to`）、`includeArchived` 与游标（`base64url(updatedAt|id)`）分页查询 THEN System SHALL 严格按当前所有者隔离返回分页结果，并对非法日期范围或损坏游标返回 `400 invalid_outcome_query`。

### 需求 2：Agent 驱动规划/审查线程、合同版本冻结与独立排期（对应 `FP-039`）

**用户故事：** 作为所有者，我希望由配置了强模型的规划角色为目标编写合同与拆分任务、指定最合适的执行 Bot，合同经我批准后严格冻结，且调整任务排期或截止日期不会破坏已批准合同。

#### 验收标准

1. WHEN 发起目标规划（`POST /api/v0/outcomes/:id/plan`）或在目标专属线程发消息（`POST /api/v0/outcomes/:id/thread/messages`）THEN System SHALL 在 `outcome_threads`（`role = planner`，含 `bot_id`）对应的独立回合表 `outcome_thread_turns` 追加回合记录（强制 `run_id` 与 `(thread_id, client_request_id)` 唯一防重），原样透传所有者文本与附件，并按回合用途与模式（`triage` / `advice` / `contract_plan`）下发受限工具集（如 `ClassifyOutcome`、`SavePlanAdvice`、`SaveOutcomeContract`、`SavePlan`、`GetOutcome`、`ListOutcomes`、`AcceptOutcome`、`RequestOutcomeRework`、`CancelOutcome`）；在 `research_readonly` 模式下明确区分**允许内部规划状态写入（如 `ClassifyOutcome`、`SavePlanAdvice`、`SaveOutcomeContract`、`SavePlan`）**与**禁止外部业务副作用**（允许借用目标归属 Bot 的只读上下文与只读 MCP，代码层硬禁止修改外部系统/工作区/非只读 MCP 等外部写副作用工具）。
2. WHEN 规划或审查线程并发排队执行 THEN System SHALL 对 `planner` 与 `reviewer` 分别强制最大并发上限 `5`（独立于执行 Bot 的工作项并发上限 `2`），并严格遵循模型生效优先级：`子代理沿用父运行 > 角色回合独立配置模型 > Bot 专属模型 > 全局默认模型`；且任何 Agent 工具绝不得直接批准合同或改变任何 Bot 的模型配置。
3. WHEN 通过 `SaveOutcomeContract` 或 `POST /api/v0/outcomes/:id/revisions` 创建合同修订 THEN System SHALL 校验必选目标、必选验收标准与边界冲突（阻断级冲突如 `goal_boundary_conflict`/`missing_acceptance`/`ambiguous_scope` 不得批准），拒绝与当前内容完全一致的重复修订（`409 contract_unchanged`），并在所有者显式调用 `POST /api/v0/outcomes/:id/revisions/:n/approve` 后将新版本置为 `approved`、旧批准版本置为 `superseded`、按已保存任务计划（校验无环 `plan_cycle` 且覆盖全部必选验收项 `plan_uncovered_criteria`）或默认初始工作项创建 `outcome_work_items`。
4. WHEN 合同已批准后规划角色通过 `SavePlan` 调整计划 THEN System SHALL 仅允许新增任务或修改/移除尚未开始的 `queued` 任务，严禁修改或删除已开始/已完成任务（违者返回 `409 plan_task_locked`）。
5. WHEN 所有者调用 `PUT /api/v0/outcomes/:id/due` 修改目标截止日、`PUT /api/v0/outcomes/:id/work-items/:wid/schedule` 修改未开始工作项的 `scheduledAt`/`dueAt`/`estimateMinutes`，或执行 Agent 在回合中调用 `DeferWorkItem` 延后任务 THEN System SHALL 仅更新日期/估算/延后计数并递增 `outcomes.revision`、发射 `outcome.schedule.changed` 事件，绝不新建合同修订、绝不修改已批合同哈希或批准状态；对超出策略限制的延后次数或时间窗口返回 `409 defer_limit_reached` 或 `400 invalid_schedule`；对已开工的 Agent 任务或已交回执的人工任务修改排期返回 `409 schedule_not_editable`。
6. WHEN 带有 `scheduledAt` 的 Agent 工作项到达可执行时间前 THEN System SHALL 保持其 `queued` 状态不占用执行 Bot 并发名额；若任务涉及外部世界动作（`nature = action`）且释放时间超过策略宽限窗口 THEN System SHALL 将其置为 `status_reason = missed_schedule` 并生成对应决策卡片征询所有者（`run_now` 或 `wait_for_reschedule`），绝不擅自延迟执行外部写动作。

### 需求 3：决策卡片与统一收件箱闭环（对应 `FP-040`）

**用户故事：** 作为所有者，我希望所有需要我拍板的问题（歧义、超边界、凭据访问、错过排期、外部状态不明、待验收、待人工操作）集中到统一收件箱，一次决策即可恢复对应工作项，并防止任何客户端伪造决策副作用。

#### 验收标准

1. WHEN 工作项或规划线程触发需要所有者拍板的事件（如 Agent 调用 `RequestOutcomeDecision`、命中 `credential_access_required` 或 `missed_schedule`）THEN System SHALL 在 `outcome_decisions` 持久化由服务端校验并冻结的不可变选项列表（保留 1–4 项，超出部分截断并记录 `truncatedOptionCount`；仅服务端可写入 `credentialGrant` 等特权字段）、将关联工作项流转至 `waiting_decision`、更新 Outcome 派生状态为 `decision_pending`，并发射 `outcome.decision.required` 事件与可操作通知。
2. WHEN 客户端查询 `GET /api/v0/outcome-inbox` 或 `GET /api/v0/outcomes/:id/inbox` THEN System SHALL 通过单一有界 `UNION` 实时聚合当前有效事实（`decision_pending` 优先级 3/4、`human_action_pending` 优先级 2、`acceptance_pending` 优先级 1、`completed` 优先级 0；企业空间自动并入 `delegation_pending` 与 `delegation_delivery_pending`），严格遵循 `status`（`pending`/`completed`/`all`）、`category`、`limit`（默认 30，最大 100）与稳定快照游标（`priority + availableAt + id + snapshotAt`）分页，且不建第二套收件箱存储表。
3. WHEN 客户端打开决策详情（`GET/POST /api/v0/decisions/:id`）THEN System SHALL 幂等将 `open` 置为 `presented` 并返回完整 `DecisionView`；普通任务进度更新绝不向收件箱插入待处理动作项或触发主动推送。
4. WHEN 所有者调用 `POST /api/v0/decisions/:id/resolve` 裁决决策（携带 `expectedContractRevision` 与 `clientRequestId`）THEN System SHALL 校验当前用户为 Outcome 所有者、合同版本未漂移、决策未过期且未终结；严格仅执行服务端已固化选项中对应的 `resolutionEffect`（`plan_only` / `scope_change` / `acceptance_change` / `cancel_branch` / `manual_action`），绝不信任请求体传入的副作用字段；裁决后根据效果自动恢复原工作项、创建补充分支、生成待批新合同修订、生成人工动作卡或取消分支（亦支持无 `workItemId` 的跟踪型目标决策），并发射 `outcome.decision.resolved`；重复裁决同一决策返回 `409`（同 `clientRequestId` 幂等返回原结果）。
5. WHEN 所有者或系统调用 `POST /api/v0/decisions/:id/withdraw` 或决策达到 `expiresAt` THEN System SHALL 将状态置为 `withdrawn` 或 `expired` 并发射 `outcome.decision.closed`，终态不可再次裁决。

### 需求 4：现实人工任务与只读知识资料闭环（对应 `FP-041`）

**用户故事：** 作为需要完成线下或人工审批/操作步骤的用户，我希望拿到步骤清晰、附带参考资料和证据要求的人工动作卡，可以中途暂停保存草稿，提交回执后自动沉淀高可信度证据并唤醒后续流程。

#### 验收标准

1. WHEN Agent 在 Outcome 子线程调用 `RequestHumanAction` 或决策选项触发 `manual_action` 副作用 THEN System SHALL 在当前已批准合同下创建 `executor_type = human`、`kind = human_action` 的 `outcome_work_items` 记录及对应 `outcome_human_action_cards`（含目的、前置条件、有序步骤、输入字段、按验收标准序号绑定的证据要求、知识引用及可选 `scheduledAt`/`dueAt`），将请求方 Agent 工作项挂起为 `waiting_human`，并发射 `outcome.human_action.required` 事件。
2. WHEN 所有者调用 `GET /api/v0/outcomes/:id/work-items`、`GET /api/v0/work-items/:wid`、`POST /api/v0/work-items/:wid/start` 或 `POST /api/v0/work-items/:wid/pause` THEN System SHALL 严格校验所有权与 `expectedContractRevision`，支持人工工作项在 `pending`/`ready` → `in_progress` ↔ `paused` 之间流转，暂停时持久化当前步骤 ID、草稿摘要与已读资料引用列表（`draft` JSONB）。
3. WHEN 所有者调用 `POST /api/v0/work-items/:wid/receipts` 提交人工回执（含文本、内容寻址 `asset:<sha256>` 附件引用、知识/外部来源引用与逐项观测记录）THEN System SHALL 校验所有引用资产存在并加引用锁（不存在返回 `404 receipt_asset_not_found`）、核对全部必选 `evidenceRequirements` 缺口（缺失时记录 `missingRequirements` 或拒绝返回 `422 human_evidence_missing`）、写入递增序号的 `outcome_human_receipts`、生成 `credibility = human_confirmed` 的 `outcome_evidence` 记录、推进人工工作项至 `submitted`/`review_pending`，并发射 `outcome.human_receipt.submitted`。
4. WHEN 人工回执验收通过或驳回 THEN System SHALL 在回执通过（`accepted`）时唤醒依赖它的 `waiting_human` 挂起工作项或进入目标验收；在驳回（`rejected`）时保留历史回执与 `reviewComment` 并允许所有者重新启动并提交下一序号回执。
5. WHEN 所有者或规划/人工工作流调用 `POST /api/v0/outcomes/:id/knowledge/search` 与 `POST /api/v0/outcomes/:id/knowledge/read` THEN System SHALL 通过可替换只读知识提供者接口检索并读取已授权的资料来源（仓库内项目文件、已保存资料与资产），严禁执行写操作或泄露未授权路径。

### 需求 5：5 级可信度交付依据、分级审阅、验收返工与自动接受规则（对应 `FP-042`）

**用户故事：** 作为交付验收人，我希望系统用可信证据而非 AI 口头自述来判断交付是否达标，由审查角色先过滤严重错误并输出简明初验报告，我可一键采纳、直接验收或打回返工，并能为信任的例程配置待办自动接受规则。

#### 验收标准

1. WHEN 系统记录任何交付依据（`outcome_evidence`）THEN System SHALL 强制标注 5 级可信度之一：`deterministic_check` > `human_confirmed` > `external_record` > `agent_report` > `ai_prereview`；当且仅当某条必选验收项满足以下条件之一时，`PASS` 判定才有效：
   - 关联至少一条非建议级证据（`deterministic_check`、`human_confirmed` 或 `external_record`）；或
   - 该验收项 `verification_method = human_review` 且所有者显式勾选 `userConfirmed = true`。
   若仅附带 `agent_report` 或 `ai_prereview` 且未人工确认，系统 MUST 拒绝 `PASS` 并返回 `422 evidence_missing`。
2. WHEN 成果类工作项（`nature = deliverable`）完成且启用了审查角色（`reviewer`）THEN System SHALL 调度 `review_task` 回合调用 `ReviewTaskResult`（默认 `pass`；仅针对覆盖的必选验收项或显式合同边界的严重错误/遗漏允许 `reject`），每个工作项至多被驳回一次（二次驳回返回 `409 review_reject_exhausted`），驳回自动生成 `kind = rework` 工作项交回原 Bot 修改，且审查 `note` 绝不透传给执行 Bot；操作类任务（`nature = action`）与人工任务（`executor_type = human`）严禁触发自动任务驳回与自动返工。
3. WHEN 所有工作项完成后进入整体初验（`purpose = review`）THEN System SHALL 由审查角色调用 `SubmitPrereview` 生成渐进披露初验报告（单句 ≤ 50 字或 2–5 条 ≤ 30 字结论 + 最多 2 张可溯源图表 + 需关注问题 + 逐条 `likely_pass`/`likely_fail`/`unclear` 建议）；所有者可通过 `POST /api/v0/outcomes/:id/reviews/adopt-prereview` 一键将当前有效批次的 `likely_pass` 项批量采纳为 `userConfirmed = true` 的 `PASS` 评审（若合同或结果已变则返回 `409 prereview_stale`）。
4. WHEN 所有者调用 `POST /api/v0/outcomes/:id/reviews` 逐条评审、调用 `POST /api/v0/outcomes/:id/acceptance` 执行一键最终验收（`approve` / `reject`）或调用 `POST /api/v0/outcomes/:id/rework` 指定不合格/未验证验收项返工 THEN System SHALL：
   - 严格执行独立所有权验收守卫：严禁 Bot 签收验收，严禁仅因离职交接获得 Bot 所有权的非目标所有者验收（违者一律返回 `403 outcome_acceptance_forbidden`）；
   - 校验所有 `WAIVED_BY_APPROVED_CHANGE` 豁免必须对应已批准的后继合同修订且变更摘要明确包含该条目，否则返回 `422 review_incomplete`；
   - 仅当全部必选验收项满足条件、全部工作项终结且无未决决策或未完人工动作卡时，才将 Outcome 置为 `accepted`、记录 `acceptedAt` 并发射 `outcome.accepted`；
   - `reject` 或 `/rework` 时在当前已批准合同不变的前提下创建 `kind = rework` 返工工作项并入队执行（返回 `202`）。
5. WHEN 所有者管理待办自动接受规则（`GET/POST/PATCH/DELETE /api/v0/outcomes/auto-accept-rules[/:rid]`）THEN System SHALL 强制每条规则必须绑定具体 `routineId` 或 `botId`（二者不可同时为空），支持启用/禁用与命中计数（`matchCount`、`lastMatchedAt`）；当例程或 Bot 产出待办建议命中已启用规则时，自动将其从 `suggested` 接受为 `open` 并记录 `acceptedBy = rule` 与命中规则溯源。

### 需求 6：运行时恢复、对账、指标与工作线程可观测性（对应 `FP-043`）

**用户故事：** 作为系统用户与运维排查者，我希望在服务重启、容器崩溃或网络闪断后，卡死的 Outcome 工作项能被幂等对账恢复，同时我能随时查看执行简报、摘要、效率指标与子线程只读对话记录。

#### 验收标准

1. WHEN 查询 `GET /api/v0/outcomes/:id/recovery` 或触发 `POST /api/v0/outcomes/:id/reconcile` THEN System SHALL 在不新建独立 checkpoint 表的前提下，直接基于 `outcome_work_items`、`runs`、`outcome_outputs`、`outcome_evidence`、`outcome_decisions` 与 `outbox_deliveries`（仅限手机推送失败）计算每个 Agent 工作项的恢复视图与下一步路由（`ALLOW` / `NEEDS_USER_DECISION` / `MANUAL_ACTION` / `UNSUPPORTED`），并在 `/reconcile` 中加锁对中断/僵死工作项执行幂等恢复（重入队、结算或转 `needs_review`），递增 `recovery_count` 并发射 `outcome.recovered` 事件。
2. WHEN 查询 `GET /api/v0/outcomes/:id/metrics` 或上报前景注意力样本 `POST /api/v0/outcomes/:id/attention` THEN System SHALL 幂等累计按表面（`planning` / `decision` / `review`）分组的注意力秒数（单次 0 < seconds ≤ 300），并准确聚合规划启动时间、批准时间、首次运行时间、验收时间、人工介入次数、决策次数、返工/恢复次数、无效通知占比与合同可追溯率。
3. WHEN 查询 `GET /api/v0/outcomes/:id/brief` 或 `GET /api/v0/outcomes/:id/revisions/:n/results-summary` THEN System SHALL 按当前合同源哈希（`sourceKey`）缓存或生成只读展示型简报与成果摘要（存入 `outcomes.brief_cache`），且明确隔离业务状态：简报与摘要绝不直接修改 Outcome 状态或写入评审记录。
4. WHEN 查询 `GET /api/v0/outcomes/work-threads/:botId`、`POST /api/v0/outcomes/:id/work-items/:wid/stop` 或 `GET /api/v0/outcomes/:id/work-items/:wid/transcript` THEN System SHALL 支持按活跃/已归档（完成超过 3 小时自动归档）分页列出执行子线程（标识 `waitingOnDependency`）、安全终止运行中的工作项子线程，以及按 `before`/`limit` 分页读取工作项只读执行转录。

### 需求 7：任务全景视图、活动聚合与看板联动（对应 `FP-044`）

**用户故事：** 作为管理多个 Bot 和自身待办的所有者，我希望在任务全景视图里一眼看清所有 Bot 正在做什么、哪些事正卡着需要我处理、以及每件事的时间安排，且不因状态同步产生脏数据。

#### 验收标准

1. WHEN 服务端渲染任务全景读模型（活动视图 `/api/v0/activity`、需要我队列 `/api/v0/needs-me`、活动面板 `/api/v0/activity/panel` 及日程时间项 `/api/v0/schedule`）THEN System SHALL 全部采用**读时纯函数推导**（`deriveWorkItemDisplayState`、`deriveRequestDisplayState`、`deriveOutcomeTodoAttention`、`deriveOutcomeTodoUpcoming`、`deriveOutcomeTodoDisplayState`、`isOverdue`），严禁将 `waiting_dependency`、`scheduled`、`deferred`、`missed_schedule`、`overdue`、`today`、`snoozed`、`follow_up` 作为持久化状态写回核心状态机；一切业务阈值（宽限分钟数、近期完成保留小时数、待办前瞻天数等）从 `system_settings(namespace = 'tasks')` 读取，不在代码硬编码。
2. WHEN 请求 `GET /api/v0/needs-me` THEN System SHALL 在同一响应中返回按分区（`exception` > `blocked` > `review`）与等待时长稳定排序的待处理请求，并聚合当前所有者的待办关注队列（`todos`：`overdue` > `today`/`follow_up` > `suggested`）、即将到来列表（`upcomingTodos`：覆盖 `todo` 的 `prepare_now`/`due_soon`/`follow_up_soon`/`scheduled_soon` 以及 `scheduled_once` 的 `auto_run`）与每日待办摘要（`todoDigest`），同时去重避免与活动列表重复展示。
3. WHEN Bot 在常规对话中登记或关闭跨轮次跟进事项（`TrackOutcome` / `CloseOutcome`）或创建待办（`CreateTodo` / `SuggestTodo`）THEN System SHALL：
   - 保持 `kind = tracked` 跟踪目标与对话进度卡完整兼容，支持在无 WorkItem 场景下发起决策与一键关闭（`close_tracked`）；
   - 校验 Bot 直接创建正式待办（`open`）必须附带服务端可验证的所有者消息引用 ID（存在、所有者发出、同对话、在有效期内），否则强制降级为建议（`suggested`）或走 `auto_accept_rules` 规则判定，违者返回 `403 todo_authorization_required`。

### 需求 8：资料空间与全量资料聚合（对应 `FP-045`）

**用户故事：** 作为重度使用多 Bot 生成文档、图表和文件的用户，我希望在一个简洁的资料空间里自动汇总我发过的、Bot 生成的、目标产出的以及我记的笔记，支持按标签和目标筛选、预览下载与回收站误删恢复。

#### 验收标准

1. WHEN 查询 `GET /api/v0/library/entries` 或 `GET /api/v0/library/entries/recent` THEN System SHALL 基于 `library_entries` 与 `assets` 聚合全部 6 类来源（`outcome_note`、`channel_message`、`outcome_attachment`、`outcome_output`、`human_receipt`、`direct_upload`），提供 4 个主分类（`all`/`notes`/`user_sent`/`bot_sent`）加回收站（`trash`）、3 种排序（`recent`/`created`/`opened`）、9 项系统标签（`sys:doc`/`sys:slides`/`sys:sheet`/`sys:image`/`sys:site_code`/`sys:media`/`sys:archive`/`sys:deliverable`/`sys:linked`）与自定义标签（禁止 `sys:` 前缀，上限 50 个/40 字符去重）筛选、按 `botId` / `outcomeId`（支持 `includeChildOutcomes`）/ `q` 检索，并返回稳定游标分页、标签计数分面（`facets`）与分类计数（`scopeCounts`）。
2. WHEN 聚合来自不同渠道或工作项的相同文件内容 THEN System SHALL 按所有者与内容寻址 `asset_sha256` / `dedupe_key` 自动合并去重并累计 `outcome_links`（支持 `self`/`child`/`parent_note`/`attachment`/`deliverable`/`receipt`/`manual` 七种关联关系）；笔记条目（`kind = note`）直接以 `outcomes(kind = note)` 为单一事实源，绝不复制正文。
3. WHEN Bot 执行工作项产出文件产物（`outcome_outputs(kind = file)`）THEN System SHALL 在工作项结算后异步将其内容入库 `assets`（SHA-256 校验与去重），并开放 `GET/HEAD /api/v0/outcomes/:id/outputs/:oid/file` 安全受控下载（校验所有权与工作区路径防穿越）以及 `POST /api/v0/outcomes/:id/outputs/:oid/materialize` 和 `POST /api/v0/library/entries/:eid/materialize` 按需即时资产化。
4. WHEN 所有者对资料执行直传（`POST /api/v0/library/files`）、修改标签（`PATCH /api/v0/library/entries/:eid`）、置顶（`POST /pin`）、记录打开（`POST /open`）、增删关联目标（`POST /links`、`DELETE /links/:oid`）或维护隐藏 Bot 偏好（`GET/PUT /api/v0/library/preferences`）THEN System SHALL：
   - 校验所有权并在条目处于回收站时拒绝修改标签或置顶（返回 `409 library_entry_trashed`）；
   - 仅允许移除 `relation = manual` 的手动关联，移除系统关联返回 `409 library_system_link_locked`；
   - 将隐藏 Bot 偏好持久化至 `system_settings(namespace = 'library_preferences')`。
5. WHEN 所有者移入回收站（`POST /trash`）、恢复（`POST /restore`）或彻底删除（`DELETE /api/v0/library/entries/:eid`）THEN System SHALL：
   - 对文件条目设置/清除 `trashed_at`；对笔记条目联动执行 Outcome 的 `archive` / `unarchive`（同时支持恢复 `archived` 与 `cancelled` 笔记）；
   - 仅允许对处于回收站内的 `source_kind = direct_upload` 直传文件执行物理彻底删除（其他来源或未进回收站返回 `409 library_delete_not_allowed`）；
   - 保持现有单频道侧边栏资料库接口（`/api/v0/channels/:id/library`）完全独立与向后兼容。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 查询全局收件箱（`GET /api/v0/outcome-inbox`）或资料空间分页列表（`GET /api/v0/library/entries`，单所有者 10,000 条资料规模）THEN System SHALL 在 `P95 < 150 ms` 内返回结果并利用 PG17 复合索引与 `outcome_links` GIN 索引避免全表扫描。
2. WHEN 执行 Outcome 状态重算、决策裁决或人工回执提交 THEN System SHALL 在单事务锁粒度（按 `outcome_id` 咨询锁 + `work_item_id` 固定加锁顺序）下 `P95 < 80 ms` 内提交，无死锁。

### 非功能需求 2：可靠性

1. WHEN 任意写接口（创建、转换、合同修订、批准、决策裁决、人工启停/回执、评审、验收、返工、排期、资料上传/软删）遭遇客户端超时重试 THEN System SHALL 通过 `idempotency_keys` 与 `clientRequestId` 保证严格幂等：相同载荷返回既定响应，相同键不同载荷返回 `409 idempotency_conflict`（进行中返回 `409 request_in_progress`）。
2. WHEN `worker` 进程遭遇崩溃或强制重启导致运行中工作项/线程回合失联 THEN System SHALL 在启动恢复与 `/reconcile` 对账中无损收敛全部工作项状态，不丢已持久化输出与证据，不重复触发外部高副作用动作。

### 非功能需求 3：可维护性

1. WHEN 扩展新 Outcome 展示视图、知识源适配器或自动接受匹配条件 THEN System SHALL 保持所有状态机转移与推导规则集中在 `botseat-core` 纯函数层，使服务端、Worker、桌面端与移动端共享单一语义。
2. WHEN 排查 Outcome 执行与验收异常或向客户端推送状态更新 THEN System SHALL 严格区分事件通道：24 个标准化的 `outcome.*` 结构化事件（携带 `outcomeId`、`contractRevision`、`workItemId`、`runId`、`actorId`、`correlationId`）仅供服务端内部流转、对账、日历触发与 `tracing` 全链路审计，对客户端 SSE（`/api/v0/events`）与长轮询（`/api/v0/events/poll`）自动过滤；面向客户端公开订阅统一沿用 `goal.updated` / `goal.progress.updated` / `goal.status.changed`（统筹群目标使用独立命名空间 `group_goal.*`），且公开 `goal.*` 仅投影白名单安全字段。

## 成功定义

- `FP-038` ～ `FP-045` 全部 8 项对账条目在 `botseat-core` 单测/属性测试、临时 PG17 集成测试与全链路 HTTP 黑盒测试中 100% 通过；
- 严格复用 `Spec 002`（`0001_init.sql` 83 表单一事实源）定义的 15 张域 5 核心表及跨表关联列/索引，零私自建表、零冗余收件箱/状态表，且保持 `bot_todo_items` 与 `outcomes(kind = 'todo')` 清晰独立；
- 全部核心安全与业务不变量（合同冻结不因排期改变、服务端权威决策选项防篡改、5 级可信度防 AI 自述通过验收、离职交接不授予 Outcome 验收权、回收站非直传文件禁止物理误删）均有对应自动化负向测试用例覆盖。
