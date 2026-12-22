# 设计文档 - Outcome 交付验收与资料空间

状态：Ready for Review

## 1. 概述

### 1.1 目标

- 将 `FP-038` ～ `FP-045` 全部能力以纯 Rust 模块化架构落地至 `botseat-core`、`botseat-db`、`botseat-server` 与 `botseat-worker`，保持零冗余数据副本与高内聚分层；
- 严格基于 [Spec 002](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) `0001_init.sql`（83 表单一事实源）锁定的 **15 张域 5 物理表**（`assets`、`outcomes`、`outcome_threads`、`outcome_thread_turns`、`outcome_contract_revisions`、`outcome_criteria`、`outcome_work_items`、`outcome_human_action_cards`、`outcome_human_receipts`、`outcome_outputs`、`outcome_evidence`、`outcome_reviews`、`outcome_decisions`、`outcome_auto_accept_rules`、`library_entries`）构建全量持久化、事务锁与实时投影；
- 守住 5 条核心架构不变量：**合同冻结不因排期改变**、**决策选项与副作用仅服务端权威生成**、**AI 建议不得单独支撑必选验收项 `PASS`**、**离职交接获得 Bot 绝不授予 Outcome 验收权**、**展示状态全量读时推导且收件箱无冗余表**；同时严格区分 `bot_todo_items`（Bot 自用清单）与 `outcomes(kind = 'todo')`（用户交付待办）。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-038`）：Outcome 统一模型、意图接单与类型演进
- `requirements.md` 需求 2（`FP-039`）：Agent 驱动规划/审查线程、合同冻结与独立排期
- `requirements.md` 需求 3（`FP-040`）：决策卡片与统一收件箱闭环
- `requirements.md` 需求 4（`FP-041`）：现实人工任务与只读知识资料闭环
- `requirements.md` 需求 5（`FP-042`）：5 级可信度交付依据、审阅验收返工与自动接受规则
- `requirements.md` 需求 6（`FP-043`）：运行时恢复对账、指标与工作线程可观测性
- `requirements.md` 需求 7（`FP-044`）：任务全景读时推导与看板联动
- `requirements.md` 需求 8（`FP-045`）：资料空间全量聚合、资产化与回收站
- `requirements.md` 非功能需求 1–3

### 1.3 技术约束

- **后端技术栈**：Rust Edition 2024（`tokio`、`axum`、`sqlx`、`serde`、`uuid` v7、`chrono`、`sha2`、`tracing`）；
- **核心分离原则**：状态派生、冲突校验、可信度判定、计划 DAG 判环、任务全景展示推导与系统标签映射全部位于无 IO 的 `crates/botseat-core`；
- **数据库与队列**：PostgreSQL 17，严格以 `Spec 002/docs/schema-and-migration.md` 锁定的 `0001_init.sql`（83 张物理表）为唯一表结构与索引事实源，本 Spec 不另建增量索引迁移脚本；复用 `job_queue`（`FOR UPDATE SKIP LOCKED` + `lease_token`）、`events`（事务尾部咨询锁严格提交序 `sequence` + `LISTEN/NOTIFY`）、`idempotency_keys`、`runs`（含 `outcome_id`/`outcome_work_item_id`/`outcome_thread_id`）及 `bot_run_leases(bot_id, scope)`（支持同 Bot 跨作用域并发）；
- **认证与所有权**：外部请求统一经过 `Spec 004` 认证中间件解析 `ActorContext`，Outcome 与 Library 全部读写均执行独立所有权校验 `require_outcome_owner` 与验收权校验 `assert_outcome_acceptance_authority`。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Clients["桌面端 / 托管 Web / 移动端\nREST /api/v0/* + SSE /api/v0/events"]

    subgraph Server["crates/botseat-server (HTTP 路由与编排服务)"]
        OutcomeApi["routes/outcome.rs\n统一 Outcome / 合同 / 线程 / 排期 / 验收 / 恢复"]
        InboxApi["routes/outcome_inbox.rs\n全局与单目标收件箱 / 决策裁决"]
        HumanApi["routes/human_work.rs\n人工动作卡 / 回执 / 只读知识检索"]
        ActivityApi["routes/activity.rs\n任务全景 / 活动 / 需要我 / 活动面板"]
        LibraryApi["routes/library.rs\n资料空间 / 产物下载与资产化"]
        Services["OutcomeService / ThreadService / ScheduleService\nDecisionService / InboxService / HumanWorkService\nReviewService / RecoveryService / LibraryService"]
    end

    subgraph Core["crates/botseat-core (零 IO 纯规则引擎)"]
        Fsm["outcome_fsm / decision_fsm / human_work_fsm"]
        Derivations["status_derivation / evidence_credibility\nplan_dag / task_overview / library_tags"]
        Guards["outcome_ownership_guard / turn_access_guard"]
    end

    subgraph Worker["crates/botseat-worker (后台异步调度)"]
        PlannerExec["规划/审查线程调度器\n(planner & reviewer 各并发上限 5)"]
        WorkExec["工作项子线程派发器\n(每 Bot 并发上限 2 + 定时/延后释放)"]
        CronInsp["scheduled_once / 到期自动巡检调度器"]
        LibBackfill["产物异步资产化 & 资料索引回填"]
        RecoveryLoop["启动恢复 & 僵死工作项对账器"]
    end

    subgraph Db["crates/botseat-db (PostgreSQL 17, 0001_init.sql)"]
        OutcomeTables[("13 张 Outcome 表\noutcomes / outcome_threads / outcome_thread_turns\n~ outcome_auto_accept_rules")]
        LibTables[("library_entries & assets\n(+ system_settings / memory_facts)")]
        InfraTables[("job_queue / events / idempotency_keys\nruns / bot_run_leases / outbox_deliveries")]
    end

    Clients --> OutcomeApi & InboxApi & HumanApi & ActivityApi & LibraryApi
    OutcomeApi & InboxApi & HumanApi & ActivityApi & LibraryApi --> Services
    Services --> Core
    Services --> Db
    Worker --> Core
    Worker --> Db
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat_core::outcome` | 6 种 `OutcomeKind` 校验、标准 12 态优先级派生、`PlanTask` DAG 判环与覆盖校验、5 级可信度判定、合同冲突检测 | 实体事实快照与领域命令 | 派生状态、校验结果与确定性 `OutcomeError` |
| `botseat_core::task_overview` | 读时推导 `WorkItemDisplayState`、`RequestDisplayState`、`OutcomeTodoAttention`/`Upcoming`/`DisplayState`、逾期覆盖层与稳定排序器 | 持久化字段 + 当前时间 + `TaskPolicy` | 纯展示视图模型 |
| `botseat_core::library` | 9 项系统标签推导（`derive_library_system_tags`）、自定义标签过滤、稳定游标编解码 | 文件元信息/查询参数 | 标签集合与游标结构体 |
| `botseat_db::repos::outcome` | 13 张 Outcome 表 CRUD、咨询锁（`pg_advisory_xact_lock`）、收件箱单 SQL `UNION` 投影与指标聚合 | 仓储查询与事务上下文 | 强类型数据库行记录 |
| `botseat_db::repos::library` | `library_entries` 与 `assets` 引用计数/锁管理、GIN 索引目标关联查询、分面与分类计数 | 所有者 ID 与筛选条件 | 分页资料视图与统计分面 |
| `botseat_server::services::outcome_*` | 幂等写入包装（`outcome_write`）、意图分诊、合同审批、排期修改、决策裁决、人工回执、分级审阅、恢复对账 | 已鉴权 HTTP/内部工具请求 | DTO 响应 + `events` + `job_queue` 入队 |
| `botseat_worker::outcome_*` | 规划/审查线程并发配额执行、工作项依赖释放与错过排期检测、成果类任务级自动审查、`scheduled_once` 与自动巡检、文件产物异步资产化 | `job_queue` 作业与定时触发 | 工具回调写入、状态更新与事件发射 |

### 2.3 关键流程

#### 2.3.1 统一写入事务、咨询锁与幂等包装（`outcome_write`）

1. 所有写接口必须携带 `clientRequestId`（8–200 字符）；进入 `outcome_write(scope, client_request_id, request_hash)` 后在同一 PG 事务内检查 `idempotency_keys`：
   - 若已存在 `completed` 且 `request_hash` 一致：直接返回缓存的 `response_body`；
   - 若已存在但 `request_hash` 不一致：返回 `409 idempotency_conflict`；
   - 若处于 `processing`：返回 `409 request_in_progress`。
2. 固定咨询锁加锁顺序以彻底消除死锁：
   - 先锁目标：`SELECT pg_advisory_xact_lock(hashtext('outcome:' || $outcome_id))`；
   - 再按 UUID 升序锁工作项：`SELECT pg_advisory_xact_lock(hashtext('outcome-work-item:' || $work_item_id))`；
   - 如涉及资产引用：在事务内锁对应 `assets` 行防并发 GC 回收。
3. 事务提交前同步重算标准 Outcome 状态（`recompute_outcome_status`）、在事务尾部按 `Spec 002` 规范获取 `events` 顺序咨询锁写入事件并触发 `NOTIFY botseat_events`（内部 `outcome.*` 仅供服务端内部流转并在客户端 SSE/Poll 出口自动过滤，面向客户端同步发布公开主题 `goal.updated` / `goal.progress.updated` / `goal.status.changed`），并将异步调度任务写入 `job_queue`。

#### 2.3.2 统一收件（`/outcomes/intake`）与标准化规划线程

1. 客户端提交文本和/或已上传的 `AssetRef` 列表至 `POST /api/v0/outcomes/intake`。
2. 服务端立即创建初始源 `outcomes` 记录（`kind = note`、`triageStatus = pending`），同步建立 `library_entries` 索引，返回 `202`。
3. Worker 消费 `outcome` 队列，基于 `bot_run_leases(bot_id, scope = 'outcome-thread:<thread_id>')` 并发租约以 `role = planner`、`planMode = triage`、`accessMode = research_readonly` 启动规划回合（写入独立表 `outcome_thread_turns`）：
   - 模型优先级：`角色独立模型 > Bot 专属模型 > 全局默认模型`；
   - 权限边界（`research_readonly` 清晰二分）：**允许内部规划状态写入**（仅限规划线程专属受控状态工具，如 `ClassifyOutcome`、`SavePlanAdvice`、`SaveOutcomeContract`、`SavePlan`），同时**硬禁止外部业务副作用**（允许读取本机/目标归属 Bot 的只读记忆、对话转录、技能与只读 MCP，硬禁止修改外部系统、写入用户工作区、执行 Shell/非只读 MCP 或直接向外部渠道发消息）；
   - Agent 调用 `ClassifyOutcome`：
     - `single_convert`：原地转换源记录为 `standard` / `scheduled_once` / `todo`（直入 `open`） / `explore_idea` / `note`；
     - `split_from_note`：保留源 `note` 并创建 1..N 条带 `parent_outcome_id` 的子 Outcome，按需自动提炼 `memoryFacts` 写入 `memory_facts(namespace = 'user:notes')`。
4. 若转为 `standard` 或所有者调用 `POST /outcomes/:id/plan(mode = contract_plan)`，规划线程通过 `SaveOutcomeContract` 生成 `pending_approval` 合同修订，通过 `SavePlan` 保存 DAG 任务计划。
5. 所有者调用 `POST /outcomes/:id/revisions/:n/approve` 冻结该版本（`approved`），Worker 按 `depends_on` 与 `scheduled_at` 调度工作项执行；期间所有者修改 `/due` 或 `/work-items/:wid/schedule` 仅更新日期列与 `outcomes.revision`，不触碰 `outcome_contract_revisions`。

#### 2.3.3 决策挂起、服务端权威裁决与人工动作卡闭环

1. 执行子线程调用 `RequestOutcomeDecision`（或调度器触发 `missed_schedule` / 凭据门禁触发 `credential_access_required`）：
   - 服务端校验每个选项所需快照（`scope_change`/`acceptance_change` 必须携带合法 `contract` 快照，`manual_action` 必须携带合法 `manualAction` 卡定义，超出 4 项截断）；
   - 特权字段 `credentialGrant` 仅允许服务端凭据审批模块写入，Agent 工具 Schema 中不存在该字段；
   - 写入 `outcome_decisions(status = 'open')`，挂起关联工作项至 `waiting_decision`，发射 `outcome.decision.required` 并写入可操作通知。
2. 所有者在收件箱查看详情（自动流转 `open` → `presented`）并调用 `POST /decisions/:id/resolve`（仅传 `optionId` / `customText` / `expectedContractRevision` / `clientRequestId`）：
   - 服务端从数据库读取该 `optionId` 对应的不可变 `resolutionEffect` 执行分发：
     - `plan_only`：恢复原工作项或创建 `supplement` 补充工作项入队；
     - `scope_change` / `acceptance_change`：基于固化快照创建新 `pending_approval` 合同修订等待批准；
     - `cancel_branch`：取消当前工作项分支；
     - `manual_action`：创建 `executor_type = human` 工作项与 `outcome_human_action_cards`，挂起原 Agent 工作项至 `waiting_human`。
3. 人工任务执行路径：所有者调用 `/work-items/:wid/start` →（可选 `/pause` 保存草稿）→ `/work-items/:wid/receipts` 提交回执 → 服务端校验资产锁与证据缺口 → 写入 `outcome_human_receipts` 与 `outcome_evidence(credibility = 'human_confirmed')` → 验收通过后自动唤醒 `waiting_human` 挂起的 Agent 工作项。

#### 2.3.4 成果类任务审查、整体初验、5 级可信度验收与返工

1. 成果类工作项（`nature = deliverable`）进入 `completed` 且系统配置了审查角色时，Worker 在 `outcome_threads(role = reviewer)` 调度 `purpose = review_task` 回合：
   - 审查 Agent 调用 `ReviewTaskResult(verdict = pass | reject)`；
   - 若 `reject`：校验该工作项此前未被驳回过（否则 `409 review_reject_exhausted`）、校验每条 `finding` 的依据指向该任务覆盖的必选验收项或真实存在的合同边界；自动生成 `kind = rework` 返工工作项发给原 Bot，**严禁将 `note` 传给执行 Bot**；
   - 操作类任务（`nature = action`）与人工任务跳过任务级自动驳回，防止重复产生现实副作用。
2. 当前已批准合同下全部工作项到达终态且存在已完成交付时，若配置了审查角色，自动调度 `purpose = review` 整体初验回合：
   - 审查 Agent 调用 `SubmitPrereview`，产出层 1 结论（单句 ≤ 50 字或 2–5 条 ≤ 30 字）+ 最多 2 张可溯源图表 + `attention` 问题 + 逐项 `likely_pass`/`likely_fail`/`unclear` 建议；
   - 写入 `outcome_evidence(credibility = 'ai_prereview')` 与独立回合表 `outcome_thread_turns`，发射内部事件 `outcome.prereview.submitted` 与公开客户端事件 `goal.updated`。
3. 所有者审阅与验收：
   - 权限守卫 `assert_outcome_acceptance_authority` 强制拦截 Bot 与非目标所有者（含仅通过离职交接获得 Bot 所有权的新主管，返回 `403 outcome_acceptance_forbidden`）；
   - 一键采纳预审（`POST /reviews/adopt-prereview`）：校验 `turnId` 属于当前有效验收批次且合同未变更，将全部 `likely_pass` 批量转为 `userConfirmed = true` 的 `PASS` 评审；
   - 逐条评审（`POST /reviews`）：对 `PASS` 强制执行 `pass_is_supported`（必须含 `deterministic_check`/`human_confirmed`/`external_record` 之一，或 `human_review` 且 `userConfirmed = true`）；对 `WAIVED_BY_APPROVED_CHANGE` 强制校验存在已批准后继修订将原必选项降为可选项且变更摘要包含该条款；
   - 当全部必选验收项满足 `required_criteria_satisfied` 且无未完工作项/未决决策/未完人工动作卡/阻塞企业委派时，更新 `outcomes.accepted_at` 并发射 `outcome.accepted`；
   - 拒绝（`/acceptance` `decision = reject`）或部分打回（`/rework`）时，在合同不变前提下生成 `kind = rework` 工作项并入队（返回 `202`）。

#### 2.3.5 资料空间全量聚合、目标产物资产化与回收站

1. 资料索引统一落盘 `library_entries`：
   - **6 类来源实时同步与后台回填**：
     - `outcome_note`：创建/编辑/归档/取消 `outcomes(kind = note)` 时同步维护元数据索引，正文不复制；
     - `channel_message`：频道消息含附件时同步索引（`origin = user | bot`，自动过滤外发审批草稿嵌套附件）；
     - `outcome_attachment`：Outcome 挂载附件时同步索引并写入 `{outcomeId, relation: "attachment"}`；
     - `outcome_output`：工作项产出的 `outcome_outputs(kind = file)` 结算后由 Worker 异步将文件读入 `assets`（SHA-256 寻址）并建立 `library_entries` + `{outcomeId, relation: "deliverable"}`；若尚未资产化，前端仍可见并通过 `GET /outcomes/:id/outputs/:oid/file` 受控下载或调用 `/materialize` 即时资产化；
     - `human_receipt`：人工回执附带 `asset:<sha256>` 时同步索引并关联 `{outcomeId, relation: "receipt"}`；
     - `direct_upload`：调用 `POST /library/files` 直接写入并支持手动关联目标（`relation: "manual"`）。
   - **按 `asset_sha256` 合并去重**：同所有者同 SHA-256 的文件来源合并维护同一 `library_entries` 记录，追加 `outcome_links` 避免重复条目（直传使用独立 `dedupe_key = "upload:<id>"` 保障直传生命周期独立可控）。
2. 回收站与软删恢复：
   - 文件 `POST /trash` 设置 `trashed_at = now()`，`POST /restore` 清空 `trashed_at`；回收站内条目禁止修改标签与置顶（`409 library_entry_trashed`）；
   - 笔记 `POST /trash` 委托执行 Outcome `archive`，`POST /restore` 委托执行 `unarchive`（同时支持恢复 `archived` 与 `cancelled` 状态笔记）；
   - `DELETE /library/entries/:eid` 仅允许彻底删除 `source_kind = 'direct_upload' AND trashed_at IS NOT NULL` 的记录，其他来源一律返回 `409 library_delete_not_allowed`。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 8

- `OutcomeStateMachine`（`botseat-core`）：实现 `OUTCOME_STATUS_PRIORITY` 12 态优先级派生、`OUTCOME_STATUSES_BY_KIND` 合法态矩阵、合同冲突检测与工作项状态流转。
- `EvidenceCredibilityEvaluator`（`botseat-core`）：纯函数实现 5 级可信度排序、`pass_is_supported` 与 `required_criteria_satisfied` 验收判定。
- `PlanDagValidator`（`botseat-core`）：校验 `PlanTask` 数量上限（≤ 20）、唯一 `key`、拓扑无环（`plan_cycle`）、必选验收项全覆盖（`plan_uncovered_criteria`）、排期合法性（`dueAt >= startAt`、`estimateMinutes ∈ [1, 10080]`）及批准后已开工任务锁定校验（`plan_task_locked`）。
- `OutcomeOwnershipGuard`（`botseat-core` + `botseat-server`）：统一强制个人/企业空间 Outcome 所有权校验与独立验收权守卫（交接获得 Bot 所有权不授予验收权）。
- `OutcomeInboxProjector`（`botseat-db`）：单条参数化 SQL `UNION ALL` 查询投影收件箱，配合快照游标保证分页翻页期间不丢不重。
- `HumanKnowledgeProvider`（`botseat-server` Trait）：可替换只读知识提供者抽象，默认实现聚合当前所有者已授权项目文件、已保存资料与资产，严禁写路径。
- `OutcomeRecoveryReconciler`（`botseat-worker` + `botseat-server`）：基于现有运行组与工作项事实执行无 checkpoint 表恢复，输出 4 类确定性动作路由（`ALLOW`/`NEEDS_USER_DECISION`/`MANUAL_ACTION`/`UNSUPPORTED`）。
- `TaskOverviewDeriver`（`botseat-core`）：纯函数读时推导活动、需要我、待办关注、即将到来与时间条目视图。
- `LibraryAggregator & OutputMaterializer`（`botseat-worker` + `botseat-server`）：统一维护 6 类资料来源索引、工作区路径安全校验（防符号链接与目录穿越）与 `assets` 内容寻址入库。

### 3.2 数据结构与 PG17 15 表精确映射

覆盖需求：1 ～ 8（严格对齐 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) `0001_init.sql` 域 5 全部 **15 张独立物理表**，表编号 `37` ～ `51`，全部物理列与索引已统一收归 `0001_init.sql`）

#### 3.2.1 15 张 PG17 核心表职责与载荷契约

| Spec 002 精确表名（编号） | 核心列（已锁定于 `0001_init.sql`） | 唯一/部分索引与 JSONB 载荷约定 |
| --- | --- | --- |
| `assets`（37） | `sha256 (PK)`, `byte_size`, `mime_type`, `original_name`, `storage_path`, `ref_count`, `created_at`, `last_accessed_at` | 内容寻址唯一事实源；所有 Outcome 附件、人工回执附件、产出文件资产化与资料直传均通过 `sha256` 关联并维护引用锁 |
| `outcomes`（38） | `id`, `owner_id`, `owner_user_id`, `enterprise_id`, `kind`, `status`, `urgency`, `executor`, `lead_bot_id`, `channel_id`, `title`, `summary`, `revision`（乐观锁物理列）, `current_contract_revision`, `due_at`, `accepted_at`（索引物理列）, `brief_cache`, `metadata`, `created_at`, `updated_at`, `archived_at` | `revision` 与 `accepted_at` 均为独立物理列；`metadata` 规范承载 `description`、`parentOutcomeId`、`scheduledAt`、`prepareAt`、`prepareInstruction`、`followUpAt`、`snoozeUntil`、`tags`、`attachments`、`sourceRef`、`kindMeta`、`resumeStatus`、`cancelledAt`、`autoClosedAt`、`closeSummary`、`dedupeKey`；`outcomes(kind = 'todo')` 严格独立于 `bot_todo_items`（表 09） |
| `outcome_threads`（39） | `id`, `outcome_id`, `bot_id`, `role (planner\|reviewer)`, `status`, `created_at`, `updated_at` | 唯一约束 `(outcome_id, role)`；`bot_id` 关联规划/审查所借用的归属 Bot 上下文；不再在线程表内堆叠 `turns_json` |
| `outcome_thread_turns`（40） | `id`, `thread_id`, `sequence`, `run_id (UNIQUE NULL)`, `client_request_id`, `purpose`, `status`, `payload`, `created_at`, `updated_at` | 独立回合表；`run_id` 全局唯一，部分唯一索引 `(thread_id, client_request_id) WHERE client_request_id IS NOT NULL`；`payload` 承载 `planMode`、`trigger`、`reply`、`error`、`skipReason`、`model`、`workItemId`、`outcomeRevision`、`result` |
| `outcome_contract_revisions`（41） | `id`, `outcome_id`, `revision`, `status`, `plan_mode`, `goal_statement`, `deliverables`, `approved_by`, `approved_at`, `created_at` | 唯一索引 `(outcome_id, revision)`；`deliverables` JSONB 规范承载 `{goal[], boundaries: {included[], excluded[]}, budget, executionBotId, changeSummary, baseRevisionId, sourceDecisionId, createdBy, contentHash, plan: OutcomePlanView}` |
| `outcome_criteria`（42） | `id`, `contract_revision_id`, `ordinal`, `statement`, `required`, `verification_method`, `evidence_required`, `created_at` | 唯一约束 `(contract_revision_id, ordinal)`；验收判定按 `required` 与 `verification_method` 校验 |
| `outcome_work_items`（43） | `id`, `outcome_id`, `contract_revision_id`, `ordinal`, `plan_key`, `bot_id`, `executor_type`, `kind`, `title`, `instructions`, `status`, `status_reason`, `progress`, `retry_count`, `depends_on`, `required_isolation_rank`, `target_computer_id`, `desktop_required`, `working_directory`, `scheduled_at`, `started_at`, `completed_at`, `created_at`, `updated_at` | **复合唯一索引 `(contract_revision_id, plan_key)`**；`ordinal`、`plan_key` 及云电脑隔离列（`required_isolation_rank`、`target_computer_id`、`desktop_required`、`working_directory`）均已在 `0001_init.sql` 落为物理列；`depends_on` 存依赖工作项列表 |
| `outcome_human_action_cards`（44） | `work_item_id (PK)`, `purpose`, `prerequisites`, `steps`, `input_fields`, `evidence_requirements`, `references_json`, `requested_by_work_item_id`, `source_decision_id`, `draft`, `started_by`, `started_at`, `updated_at` | 与人工工作项 1:1 绑定；`requested_by_work_item_id` 精确指向挂起等待的 Agent 工作项；`draft` 暂存 `/pause` 草稿 |
| `outcome_human_receipts`（45） | `id`, `work_item_id`, `outcome_id`, `sequence`, `submitted_by`, `payload`, `asset_refs`, `source_refs`, `observations`, `status`, `review_comment`, `submitted_at` | 唯一约束 `(work_item_id, sequence)`；`status` 流转 `submitted` → `accepted` / `rejected` |
| `outcome_outputs`（46） | `id`, `outcome_id`, `work_item_id`, `run_id`, `kind (final_result\|file)`, `title`, `content`, `content_ref`, `asset_sha256`, `file_meta`, `dedupe_key`, `created_at` | `content_ref` 独立物理列记录工作区产物路径，`file_meta` 存 `{fileName, mimeType, byteSize}`；`asset_sha256` 外键引用 `assets(sha256)` |
| `outcome_evidence`（47） | `id`, `outcome_id`, `contract_revision_id`, `criterion_id`, `work_item_id`, `output_id`, `run_id`, `source_type`, `source_ref`, `content_summary`, `content_hash`, `credibility`, `created_at` | `credibility` 严格枚举 5 级；索引 `(outcome_id, contract_revision_id, criterion_id)` |
| `outcome_reviews`（48） | `id`, `outcome_id`, `contract_revision_id`, `criterion_id`, `sequence`, `result`, `evidence_ids`, `user_confirmed`, `comment`, `reviewed_by`, `reviewed_at` | 唯一约束 `(criterion_id, sequence)`；支持 `PASS`/`FAIL`/`UNVERIFIED`/`WAIVED_BY_APPROVED_CHANGE` |
| `outcome_decisions`（49） | `id`, `outcome_id`, `contract_revision_id`, `run_id`, `work_item_id`, `idempotency_key (UNIQUE NULL)`, `status`, `reason_code`, `completed_summary`, `problem_summary`, `next_step_summary`, `recommendation`, `options`, `resolution`, `resolved_by`, `resolved_at`, `expires_at`, `created_at` | `idempotency_key` 唯一防重；**部分唯一索引 `(work_item_id) WHERE work_item_id IS NOT NULL AND status IN ('open','presented')`** 防同工作项并发多张活跃决策卡；`options` 仅由服务端写入 |
| `outcome_auto_accept_rules`（50） | `id`, `owner_id`, `name`, `routine_id`, `bot_id`, `source_kind`, `enabled`, `match_count`, `last_matched_at`, `created_at`, `updated_at` | `CHECK (routine_id IS NOT NULL OR bot_id IS NOT NULL)` 数据库层兜底 |
| `library_entries`（51） | `id`, `owner_id`, `kind (note\|file)`, `source_kind`, `origin (user\|bot)`, `dedupe_key (UNIQUE NULL)`, `title`, `search_snippet`, `asset_sha256`, `file_name`, `mime_type`, `pinned`, `last_opened_at`, `system_tags`, `custom_tags`, `outcome_links`, `trashed_at`, `created_at`, `updated_at` | `0001_init.sql` 已内置 `(owner_id, kind, trashed_at, updated_at)` 复合索引及 `system_tags` / `custom_tags` / `outcome_links` GIN 索引，支撑 10,000 条规模 `P95 < 150ms` 筛选分页，无需另建独立索引迁移 |

> 跨表协作复用（全部收归 `Spec 002` `0001_init.sql` 83 表）：
> - `runs`（表 26）：直接提供 `outcome_id`、`outcome_work_item_id`、`outcome_thread_id` 关联列及对应显式索引；
> - `bot_run_leases`（表 30）：采用复合主键 `(bot_id, scope)`（如 `foreground`、`outcome:<id>`、`outcome-thread:<id>`、`automation:<id>`），原生支持同 Bot 前台对话与 Outcome 后台工作项/规划线程合法并发，绝不互相抢锁；
> - `bot_todo_items`（表 09）：仅用于 Bot 内部自用步骤清单，与 `outcomes(kind = 'todo')` 完全隔离；
> - `system_settings`（表 03，`tasks` 阈值与 `library_preferences`）、`memory_facts`（表 10，`namespace = 'user:notes'`）、`events`（表 33，内部 `outcome.*` 仅供服务端流转且对客户端 SSE/Poll 过滤，公开订阅沿用 `goal.updated` / `goal.progress.updated` / `goal.status.changed`）、`job_queue`（表 34，`queue_name = 'outcome'`）、`idempotency_keys`（表 05）、`outbox_deliveries`（表 35）。

#### 3.2.2 `OutcomeInboxItemView`（收件箱投影条目）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `String` | 是 | 稳定复合键 `<category>:<uuid>` | 正则 `^[a-z_]+:[0-9a-f-]{36}$` |
| `outcome_id` | `Uuid` | 是 | 关联目标 ID | UUID |
| `contract_revision` | `i32` | 是 | 当前生效合同版本号 | `>= 0` |
| `decision_id` / `work_item_id` | `Option<Uuid>` | 否 | 关联决策或工作项 ID | 按分类填充 |
| `criterion_ids` | `Option<Vec<Uuid>>` | 否 | 待验收标准 ID 列表 | `acceptance_pending` 时填充 |
| `category` | `Enum` | 是 | `decision_pending` / `acceptance_pending` / `human_action_pending` / `completed`（企业扩展 `delegation_pending` / `delegation_delivery_pending`） | 枚举约束 |
| `priority` | `u8` | 是 | 排序权重（0–4：`external_result_unknown` / 需验证异常委派=4，决策/入站委派=3，人工动作/待验委派=2，待验收=1，已完成=0） | `0..=4` |
| `completed` / `problem` / `next` | `String` | 是 | 三段式决策上下文摘要 | 非空 |
| `requires_action` | `bool` | 是 | 是否需所有者主动动作 | `completed` 为 `false` |
| `available_at` / `created_at` | `DateTime<Utc>` | 是 | 进入收件箱与创建时间 | RFC 3339 |
| `read` | `bool` | 是 | 已读标记 | 由通知状态投影 |

### 3.3 接口契约

覆盖需求：1 ～ 8（全部 50+ 端点、Agent 工具与错误码全量表见补充文档 [docs/api-and-state-machines.md](docs/api-and-state-machines.md)）

#### 3.3.1 Outcome 统一入口与生命周期

- 类型：`HTTP REST`
- 路径：`GET/POST /api/v0/outcomes`、`POST /api/v0/outcomes/intake`、`GET/PATCH /api/v0/outcomes/:id`、`GET /api/v0/outcomes/:id/attachments`、`POST /api/v0/outcomes/:id/{convert,actions,plan,cancel}`
- 校验：所有写请求校验 `clientRequestId`；更新/转换校验 `expectedRevision`；`kind = standard` 触发规划时校验 `outcome_dispatch_enabled`（关闭返回 `503 outcome_dispatch_disabled`）
- 响应：`create`/`convert` 若触发异步规划返回 `202`（附带 `turn`），否则返回 `201`/`200`；`/intake` 固定返回 `202`

#### 3.3.2 合同修订、排期、验收与收件箱

- 类型：`HTTP REST`
- 路径：
  - 合同与线程：`GET /outcomes/:id/thread`、`POST /outcomes/:id/thread/messages`、`GET/POST /outcomes/:id/revisions`、`GET /outcomes/:id/revisions/:n`、`POST /outcomes/:id/revisions/:n/approve`、`POST /outcomes/:id/runs`
  - 无损排期：`PUT /outcomes/:id/due`、`PUT /outcomes/:id/work-items/:wid/schedule`
  - 决策收件箱：`GET /outcome-inbox`、`GET /outcomes/:id/inbox`、`GET/POST /decisions/:id`、`POST /decisions/:id/{resolve,withdraw}`
  - 人工与知识：`GET /outcomes/:id/work-items`、`GET /work-items/:wid`、`POST /work-items/:wid/{start,pause,receipts}`、`POST /outcomes/:id/knowledge/{search,read}`
  - 审阅验收与自动规则：`POST /outcomes/:id/reviews`、`POST /outcomes/:id/reviews/adopt-prereview`、`POST /outcomes/:id/acceptance`、`POST /outcomes/:id/rework`、`GET/POST/PATCH/DELETE /outcomes/auto-accept-rules[/:rid]`
  - 恢复、指标与转录：`GET /outcomes/:id/{recovery,metrics,brief}`、`GET /outcomes/:id/revisions/:n/results-summary`、`POST /outcomes/:id/{reconcile,attention}`、`GET /outcomes/work-threads/:botId`、`POST /outcomes/:id/work-items/:wid/stop`、`GET /outcomes/:id/work-items/:wid/transcript`
- 校验：所有路由均先过 `require_outcome_owner`；验收/预审采纳/评审/返工额外过 `assert_outcome_acceptance_authority`

#### 3.3.3 任务全景与资料空间

- 类型：`HTTP REST`
- 路径：
  - 任务全景：`GET /api/v0/activity`、`GET /api/v0/activity/requests/:rid`、`POST /api/v0/activity/requests/:rid/stop`、`GET /api/v0/needs-me`、`GET /api/v0/activity/panel[/(bots|tasks)/:id]`、`POST /api/v0/activity/panel/tasks/:id/dismiss`、`POST /api/v0/activity/panel/approvals/:id/{approve,reject}`
  - 资料空间：`GET /api/v0/library/entries`、`GET /api/v0/library/entries/recent`、`GET/PUT /api/v0/library/preferences`、`POST /api/v0/library/files`、`PATCH/DELETE /api/v0/library/entries/:eid`、`POST /api/v0/library/entries/:eid/{materialize,pin,open,trash,restore,links}`、`DELETE /api/v0/library/entries/:eid/links/:oid`、`GET/HEAD /api/v0/outcomes/:id/outputs/:oid/file`、`POST /api/v0/outcomes/:id/outputs/:oid/materialize`
- 校验：资料查询游标使用无填充 `base64url` 编码的 `{pinned, pinnedAt, ts, id}` 并校验 `pinned == (pinnedAt != null)`；文件下载强制执行安全路径归范防穿越

## 4. 数据与状态模型

### 4.1 数据关系

```mermaid
erDiagram
    OUTCOMES ||--o{ OUTCOMES : "parent_outcome_id (同源拆分)"
    OUTCOMES ||--o{ OUTCOME_THREADS : "planner / reviewer"
    OUTCOME_THREADS ||--o{ OUTCOME_THREAD_TURNS : "sequence 1..T (run_id / client_request_id 唯一)"
    OUTCOMES ||--o{ OUTCOME_CONTRACT_REVISIONS : "revision 1..N"
    OUTCOME_CONTRACT_REVISIONS ||--o{ OUTCOME_CRITERIA : "ordinal 1..M"
    OUTCOME_CONTRACT_REVISIONS ||--o{ OUTCOME_WORK_ITEMS : "agent / human / remote"
    OUTCOME_WORK_ITEMS ||--o| OUTCOME_HUMAN_ACTION_CARDS : "1:1 human action"
    OUTCOME_WORK_ITEMS ||--o{ OUTCOME_HUMAN_RECEIPTS : "sequence 1..K"
    OUTCOME_WORK_ITEMS ||--o{ OUTCOME_OUTPUTS : "final_result / file"
    OUTCOME_OUTPUTS }o--o| ASSETS : "asset_sha256"
    OUTCOME_CRITERIA ||--o{ OUTCOME_EVIDENCE : "5级可信度依据"
    OUTCOME_CRITERIA ||--o{ OUTCOME_REVIEWS : "sequence 1..R"
    OUTCOME_CONTRACT_REVISIONS ||--o{ OUTCOME_DECISIONS : "权威选项快照"
    LIBRARY_ENTRIES }o--o| ASSETS : "asset_sha256 去重"
    LIBRARY_ENTRIES }o--o{ OUTCOMES : "outcome_links JSONB (GIN)"
```

### 4.2 状态流转

#### 4.2.1 标准 Outcome 状态派生优先级（高 → 低）

`outcomes(kind = standard)` 的状态不直接靠外部随意覆写，而是由 `recompute_outcome_status` 根据当前事实按以下严格顺序派生：

1. `cancelled`（已取消）→ 2. `accepted`（已验收）→ 3. `paused`（已暂停）→ 4. `decision_pending`（存在有效未决决策）→ 5. `human_action_pending`（存在未完人工工作项）→ 6. `review_pending`（全部工作项完成待验收且无失败阻塞）→ 7. `failed`（无推进中任务、存在失败任务且无重规划运行）→ 8. `running`（存在运行/排队/重试中工作项或重规划运行）→ 9. `approved`（合同已批准尚未开工）→ 10. `pending_approval`（存在待批合同修订）→ 11. `planning`（规划回合进行中）→ 12. `draft`（草稿）。

#### 4.2.2 其余 5 种 `OutcomeKind` 合法状态集

| `kind` | 允许状态集合 | 必填 `botId` | 特殊字段约束 |
| --- | --- | --- | --- |
| `tracked` | `running`, `decision_pending`, `accepted`, `cancelled` | 是 | 支持无 WorkItem 决策与 `close_tracked` |
| `scheduled_once` | `scheduled`, `preparing`, `running`, `paused`, `failed`, `accepted`, `cancelled` | 是 | 必填 `scheduledAt` 与执行指令 `description` |
| `todo` | `suggested`, `open`, `waiting`, `accepted`, `cancelled` | 否 | 支持 `snoozeUntil`/`followUpAt`/`prepareAt` 与自动接受规则 |
| `explore_idea` | `draft`, `exploring`, `cancelled` | 否 | 唯一允许创建期传入 `budget` 的类型，支持 `convert` 升格 `standard` |
| `note` | `active`, `archived`, `cancelled` | 否 | 唯一允许 `syncToMemory` 的类型；`archived`/`cancelled` 均可 `unarchive` 恢复 |

#### 4.2.3 工作项双轨状态机（Agent vs Human）

- **Agent 工作项**：`queued` ↔ `running` → `{waiting_decision, waiting_human, retry_pending, needs_review, completed, failed, cancelled}`；其中 `waiting_dependency`、`scheduled`、`deferred`、`missed_schedule` 仅在读时从 `status = queued` + `scheduled_at` + `status_reason` + `depends_on` 推导，绝不落库为新状态。
- **Human 工作项**：`pending` → `ready` → `in_progress` ↔ `paused` → `submitted` → `review_pending` → `{accepted, rejected, cancelled}`；`rejected` 允许重新 `start` 并提交下一序号回执。

#### 4.2.4 5 级可信度与验收放行矩阵

| 可信度等级（高→低） | 来源场景 | 可独立支撑必选 `PASS` |
| --- | --- | --- |
| 1. `deterministic_check` | 自动化校验/确定性脚本/系统检查 | 是 |
| 2. `human_confirmed` | 人工回执提交/所有者评审新增证据 | 是 |
| 3. `external_record` | 外部系统回执/第三方接口记录 | 是 |
| 4. `agent_report` | 执行 Bot 文字汇报与产出陈述 | **否**（须配非建议级证据或 `human_review` 下 `userConfirmed = true`） |
| 5. `ai_prereview` | 审查角色整体初验建议 | **否**（须所有者 `adopt-prereview` 或显式评审确认） |

## 5. 错误处理

### 5.1 错误类型

统一遵循 `Spec 002` `ApiErrorEnvelope`（`{ "error": { "code", "message", "retryable", "details" } }`），完整 55+ 错误码与 HTTP 状态映射表详见 [docs/api-and-state-machines.md](docs/api-and-state-machines.md)，核心类别包括：

- **校验错误（`400`）**：`invalid_request`、`invalid_json`、`invalid_outcome_query`、`invalid_outcome_inbox_query`、`invalid_outcome_kind`、`outcome_bot_required`、`planning_input_too_large`、`contract_title_required`、`plan_cycle`、`plan_uncovered_criteria`、`invalid_schedule`、`prereview_incomplete`、`review_not_rejectable`、`output_not_a_file`；
- **鉴权与权限越界（`401` / `403`）**：`unauthorized`、`outcome_acceptance_forbidden`、`outcome_thread_tool_forbidden`、`readonly_mcp_tool_required`、`readonly_action_forbidden`、`todo_authorization_required`；
- **资源不存在（`404`）**：`outcome_not_found`、`contract_revision_not_found`、`work_item_not_found`、`decision_not_found`、`receipt_asset_not_found`、`library_entry_not_found`、`output_not_found`；
- **并发与业务冲突（`409`）**：`idempotency_conflict`、`request_in_progress`、`outcome_revision_conflict`、`contract_revision_conflict`、`contract_unchanged`、`contract_revision_not_approved`、`superseded_revision`、`planning_conflict`、`invalid_outcome_transition`、`plan_task_locked`、`plan_revision_conflict`、`schedule_not_editable`、`defer_limit_reached`、`review_revision_conflict`、`prereview_stale`、`review_reject_exhausted`、`rework_not_allowed`、`human_work_item_not_active`、`library_entry_trashed`、`library_delete_not_allowed`、`library_system_link_locked`；
- **语义完整性缺失（`422`）**：`evidence_missing`、`review_incomplete`、`human_evidence_missing`；
- **服务暂不可用（`503`，`retryable = true`）**：`outcome_dispatch_disabled`、`outcome_runtime_unavailable`、`manual_action_unavailable`。

### 5.2 错误响应格式

```json
{
  "error": {
    "code": "evidence_missing",
    "message": "PASS requires evidence or an explicit human confirmation",
    "retryable": false,
    "details": {
      "criterionId": "01941234-5678-7abc-8def-0123456789ab"
    }
  }
}
```

### 5.3 处理策略

1. **输入与状态机前置拦截**：在 `botseat-core` 反序列化与纯函数守卫阶段完成校验，不污染数据库事务。
2. **乐观锁与咨询锁双重防并发**：前端携 `expectedRevision` / `expectedContractRevision` 防覆盖陈旧版本，后端按固定顺序加 PG 事务咨询锁防竞态与死锁。
3. **外部依赖降级**：简报/摘要/初验生成失败不影响核心验收与状态流转；通知推送失败记入 `outbox_deliveries` 并在 `/recovery` 暴露固定错误码（脱敏不透传上游原始报文）。
4. **崩溃自愈**：`worker` 启动或所有者调用 `/reconcile` 时，按运行组和工作项事实幂等收敛，绝不重复触发已有 `run_side_effects` 幂等记录的外部动作。

## 6. 正确性属性

### 6.1 属性 1：合同版本冻结与排期正交性

*对于任何* 已批准合同（`status = approved`）下的目标截止日变更（`/due`）、工作项排期修改（`/schedule`）或执行中延后（`DeferWorkItem`），系统都应该满足：`outcome_contract_revisions` 的数量、当前批准版本号、`contentHash` 与验收标准列表严格不变，且已开工任务永不被修改排期。

**验证需求：** 需求 2（`FP-039`）

### 6.2 属性 2：决策选项服务端权威与单次生效

*对于任何* `ResolveDecision` 请求序列（含并发重试、篡改载荷、陈旧合同版本或已过期决策），系统都应该满足：仅执行数据库已冻结选项对应的 `resolutionEffect`；特权字段（`credentialGrant`）绝不可由 Agent 工具或客户端裁决请求注入；同一决策至多产生一次状态副作用。

**验证需求：** 需求 3（`FP-040`）

### 6.3 属性 3：5 级可信度验收底线与独立所有权不可绕过

*对于任何* 评审、预审采纳与最终验收操作，系统都应该满足：仅附带 `agent_report` 或 `ai_prereview` 且未经所有者显式确认的必选验收项绝不能进入 `accepted`；Bot 账号以及仅因离职交接获得 Bot 所有权的新主管均无法通过验收权限校验（必返 `403 outcome_acceptance_forbidden`）。

**验证需求：** 需求 5（`FP-042`）

### 6.4 属性 4：读时推导无副作用与资料软删安全边界

*对于任何* 任务全景查询（`/activity`、`/needs-me`、`/outcome-inbox`）与资料空间操作，系统都应该满足：读接口零状态写回（不向数据库写入派生展示态）；非直传文件或未进入回收站的文件绝不可被 `DELETE /library/entries/:eid` 物理删除；系统生成的目标关联（`self`/`child`/`parent_note`/`attachment`/`deliverable`/`receipt`）绝不可被手动解除。

**验证需求：** 需求 7（`FP-044`）、需求 8（`FP-045`）

## 7. 测试策略

### 7.1 单元测试

- `crates/botseat-core`：
  - 6 种 `OutcomeKind` 字段校验与转换规则矩阵单测；
  - 标准 Outcome 12 态优先级派生 `proptest` 随机组合测试；
  - `PlanTask` DAG 判环、验收项全覆盖与批准后锁定任务单测；
  - 5 级可信度 `pass_is_supported` / `required_criteria_satisfied` 边界单测；
  - `task_overview` 全部读时推导函数（`deriveWorkItemDisplayState`、`deriveRequestDisplayState`、`deriveOutcomeTodoAttention`/`Upcoming`/`DisplayState`、跨时区 `localDateOf`）单测；
  - `derive_library_system_tags` 与游标编解码边界单测。

### 7.2 集成测试

- 基于 `scripts/test-db.sh` 一次性临时 PostgreSQL 17 容器：
  - 15 张域 5 表 CRUD、索引命中与并发咨询锁无死锁测试（含 `outcome_thread_turns`、`outcome_work_items(contract_revision_id, plan_key)` 与 `outcome_decisions` 活跃部分唯一索引）；
  - `outcome_write` 幂等重放与载荷冲突（`409 idempotency_conflict`）测试；
  - `outcome_inbox` 多分类 `UNION` 优先级排序、快照游标翻页不丢不重测试；
  - 人工动作卡启停草稿、回执资产锁校验与证据缺口 `422` 测试；
  - `library_entries` 6 类来源聚合去重、GIN 目标关联筛选、回收站软删恢复与非直传物理删拒斥测试；
  - `outcome_recovery` 模拟工作项中断→`/reconcile` 幂等收敛与 `/metrics` 计算核对测试。

### 7.3 端到端与黑盒测试

- `tests/blackbox/outcome_and_library.rs`：覆盖「Go 接单分诊 → 规划合同 → 批准冻结 → 排期修改不破合同 → 决策挂起与裁决唤醒 → 人工动作卡与回执 → 整体初验采纳 → 最终验收/返工 → 产物资产化进资料空间 → 公开 `goal.*` 事件通道隔离」完整主链路；
- 负向安全黑盒集：Bot 尝试验收/批准、交接后新主管越权验收（`403`）、仅凭 `agent_report` 强行 `PASS`（`422`）、伪造 `resolutionEffect`、无有效所有者消息引用强建 `open` 待办（`403`）、产物下载路径穿越拒斥。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1（`FP-038`） | §2.3.2、§3.2.1、§4.2.2 | `botseat-core` 校验单测 + 接单/转换/动作/笔记记忆同步 PG17 集成测试 |
| 需求 2（`FP-039`） | §2.3.2、§3.1、§6.1 | DAG 判环与排期正交性属性测试 + 规划/审查并发配额与合同冻结黑盒测试 |
| 需求 3（`FP-040`） | §2.3.3、§3.2.2、§6.2 | 收件箱 `UNION` 分页集成测试 + 权威选项/重复裁决/过期决策黑盒测试 |
| 需求 4（`FP-041`） | §2.3.3、§3.1、§4.2.3 | 人工动作卡启停/回执缺口/资产锁/只读知识检索集成测试 |
| 需求 5（`FP-042`） | §2.3.4、§4.2.4、§6.3 | 5 级可信度单测 + 驳回上限/预审采纳/越权验收 403/自动接受规则黑盒测试 |
| 需求 6（`FP-043`） | §3.1、§3.3.2、§5.3 | 模拟崩溃中断后 `/recovery` & `/reconcile` 集成测试 + `/metrics` & `/transcript` 黑盒测试 |
| 需求 7（`FP-044`） | §2.2、§3.1、§6.4 | `task_overview` 全量读时推导单测 + `/activity` & `/needs-me` 聚合联调测试 |
| 需求 8（`FP-045`） | §2.3.5、§3.2.1、§6.4 | 资料 6 类聚合/去重/产物资产化/软删恢复/物理删禁令黑盒测试 |

## 8. 风险与治理说明

### 8.1 风险

- **收件箱单 SQL `UNION` 性能退化风险**：当历史已完成目标累积到数万条时，`completed` 分支若缺少过滤索引可能拉慢 `status = all` 查询；全部高频索引（含 `outcomes(owner_id, accepted_at DESC)`、`outcome_decisions(status, expires_at)` 及活跃部分唯一索引、`library_entries` 复合与 GIN 索引）均已统一收归 `Spec 002/docs/schema-and-migration.md` 的 `0001_init.sql`，编码验收阶段需以 `EXPLAIN ANALYZE` 压测确认命中索引。
- **规划线程 `research_readonly` 跨 Bot 上下文借用隔离**：借用目标归属 Bot 的只读记忆与 MCP 时，必须校验目标归属 Bot 与当前请求所有者同属一人且在企业空间受 `ownership_epoch` 约束，避免跨员工或离职前任上下文泄露；同时确保 `research_readonly` 仅拦截外部业务副作用而不误拦规划线程自身的 `SavePlan` / `SaveOutcomeContract` 等内部规划状态写入。
- **内外部事件通道漂移风险**：24 项 `outcome.*` 内部领域事件仅供服务端内部流转、对账与日历联动，必须在 SSE/Poll 出口统一过滤；客户端公开订阅统一投影为 `goal.updated` / `goal.progress.updated` / `goal.status.changed`（仅携带白名单安全字段，绝不透传内部敏感载荷），需由黑盒测试锁定防回归。

### 8.2 已锁定跨 Spec 对齐结论

- **83 表单一事实源已锁定**：域 5 全部 15 张表及关联列（`outcomes.revision`/`accepted_at`、`outcome_threads.bot_id`、独立表 `outcome_thread_turns`、`outcome_work_items.ordinal`/`plan_key`、`outcome_decisions.idempotency_key` 与活跃部分唯一索引、`runs.outcome_*`、`bot_run_leases(bot_id, scope)`、`library_entries` 标签与关联 GIN 索引）全部归口 `Spec 002` `0001_init.sql`，不再另建 `0002_outcome_library_indexes.sql`。
- **企业委派收件箱裁剪**：当 `enterprise_id IS NULL`（个人空间）时，收件箱投影在查询装配阶段直接省略 `enterprise_delegations` 的 `UNION` 分支，零额外表扫描开销。
- **`Spec 007` Agent 运行时接入边界（`OutcomeTurnExecutor` 异步端口、意图分诊与回合超时回收）**：
  - `botseat-worker` 通过 `OutcomeTurnExecutor` 异步 Trait 暴露规划/审查回合与 Agent 工作项执行端口；在 `Spec 007` 注入真实 Agent 运行时之前，Worker 绝不伪造 `"Planning turn completed"` 完成态或将工作项悬空置为 `running`，而是诚实落态为 `awaiting_runtime`（规划回合 `status = 'awaiting_runtime'`、工作项 `status = 'queued', status_reason = 'awaiting_runtime'`），并由 `botseat-daemon` 启动后台周期调度循环推进到期排期、过期决策唤醒（过期 `missed_schedule` 决策安全挂起为 `awaiting_reschedule` 防空转）与文件产物自动资产化；测试套件通过注入模拟 `OutcomeTurnExecutor` 验证完整 `queued -> running -> completed -> materialize_outputs` 闭环。
  - **意图接单分诊边界（R-4）**：`/api/v0/outcomes/intake` 的 LLM 智能分诊由 `Spec 007` 接入执行器后驱动，当前阶段由 Worker 关键词启发式（如 `todo:` / `待办：` 直转 `open`）与 `ClassifyOutcome` 工具（支持 `single_convert` / `split_from_note`）驱动。
  - **规划/审查回合超时回收登记（R-2）**：`Spec 007` 接入真实 `OutcomeTurnExecutor` 时需同步补充 `outcome_thread_turns(status = 'running')` 的超时回收/心跳租约扫描，防止执行进程异常崩溃后残留 `running` 回合长期占用 `planner + reviewer` 全局 5 并发槽位。
