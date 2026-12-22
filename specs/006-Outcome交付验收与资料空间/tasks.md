# 任务清单 - Outcome 交付验收与资料空间（人话版）

状态：Ready for Review

## 这份文档是干什么的

这份任务清单把 `FP-038` ～ `FP-045` 拆成按依赖顺着就能干完的施工步骤，让人一眼看清：

- 先搭纯规则底座，还是先写数据库与接口
- 每一块具体改哪些 crate 和文件
- 做到什么样才算真正稳了，怎么一条命令验出来

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- 每做完一个任务，必须立刻回写状态

---

## 阶段 1：`botseat-core` 纯规则底座与 `botseat-db` 15 表仓储

- [x] 1.1 实现 Outcome 统一领域模型、状态派生、DAG 校验与 5 级可信度纯规则引擎
  - 状态：DONE
  - 这一步到底做什么：在零 IO 的 `crates/botseat-core` 里补齐 6 种 `OutcomeKind` 字段校验与错误码枚举、标准 12 态优先级派生、`PlanTask` 拓扑判环与必选标准覆盖校验、5 级可信度 `pass_is_supported` / `required_criteria_satisfied` 判定、任务全景读时推导函数以及资料系统标签推导和游标编解码。
  - 做完你能看到什么：所有业务红线（排期不破合同、AI 建议不能单独 PASS、任务全景不写冗余状态、系统标签自动归类）都在纯 Rust 单测和随机属性测试里跑得明明白白。
  - 先依赖什么：`Spec 002` 阶段 2（`botseat-core` 基础错误码与空间守卫）
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 5、需求 7、需求 8
    - `design.md` §3.1「核心组件」、§4.2「状态流转」、§6「正确性属性」
    - `docs/api-and-state-machines.md` §4「错误码」、§5「状态机矩阵」
  - 主要改哪里：
    - `crates/botseat-core/src/outcome/{mod.rs,kinds.rs,status.rs,plan.rs,evidence.rs,errors.rs}`
    - `crates/botseat-core/src/task_overview.rs`
    - `crates/botseat-core/src/library.rs`
    - `crates/botseat-core/tests/outcome_proptest.rs`
  - 这一步先不做什么：不写 SQL、不写 HTTP 路由、不接大模型调用。
  - 怎么算完成：
    1. `cargo tree -p botseat-core` 仍保持零异步/网络/数据库依赖；
    2. 12 态优先级、DAG 判环、5 级可信度与任务全景读时推导单测和 `proptest` 全绿，核心分支覆盖率 ≥ 90%。
  - 怎么验证：
    - 执行 `cargo test -p botseat-core --all-targets && cargo clippy -p botseat-core --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1（`FP-038`）、需求 2（`FP-039`）、需求 5（`FP-042`）、需求 7（`FP-044`）、需求 8（`FP-045`）
  - 对应设计：`design.md` §2.2、§3.1、§4.2、§6.1 ～ §6.4

- [x] 1.2 实现 15 张域 5 物理表的 PG17 仓储、咨询锁与收件箱 `UNION` 投影
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-db` 里严格复用 `Spec 002` `0001_init.sql`（83 表单一事实源）锁定的 15 张域 5 物理表（含 `outcomes.revision`/`accepted_at`、`outcome_threads.bot_id`、独立表 `outcome_thread_turns`、`outcome_work_items.ordinal`/`plan_key` 复合唯一、`outcome_decisions.idempotency_key` 与活跃部分唯一索引、`runs.outcome_*` 与 `bot_run_leases(bot_id, scope)`），实现强类型仓储、`outcome` → `work_item` 固定顺序咨询锁、`outcome_write` 幂等包装、单 SQL `UNION` 收件箱快照游标查询、指标聚合查询以及 `library_entries` GIN 关联查询与分面统计，不另建增量索引迁移文件。
  - 做完你能看到什么：连上一次性临时 PG17 容器，15 张表的增删改查、并发抢锁、10,000 条资料分页与收件箱翻页全部不卡、不丢、不死锁。
  - 先依赖什么：1.1、`Spec 002` 阶段 3（PG17 `0001_init.sql` 基础迁移与队列）
  - 开始前先看：
    - `requirements.md` 需求 3、需求 6、需求 8、非功能需求 1、非功能需求 2
    - `design.md` §2.3.1「统一写入事务」、§3.2.1「15 张 PG17 核心表」、§3.2.2「收件箱投影」
    - `../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md`
  - 主要改哪里：
    - `crates/botseat-db/src/repos/outcome/{mod.rs,threads.rs,revisions.rs,work_items.rs,decisions.rs,inbox.rs,reviews.rs,recovery.rs,auto_accept.rs}`
    - `crates/botseat-db/src/repos/library.rs`
    - `crates/botseat-db/tests/outcome_library_pg.rs`
  - 这一步先不做什么：不写 HTTP 路由和 Agent 调度器，不另建 `0002_outcome_library_indexes.sql`，不与 `bot_todo_items` 混表。
  - 怎么算完成：
    1. 严格使用 `Spec 002` `0001_init.sql` 定义的 15 张域 5 物理表与索引，零冲突新表；
    2. 并发咨询锁压测无死锁、`outcome_decisions` 活跃部分唯一索引与 `outcome_thread_turns` 幂等唯一索引生效、收件箱游标翻页不重不漏、10,000 条资料筛选 `P95 < 150 ms`。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db --test outcome_library_pg`
  - 对应需求：`requirements.md` 需求 1 ～ 8、非功能需求 1、非功能需求 2
  - 对应设计：`design.md` §2.3.1、§3.2、§4.1

### 阶段检查

- [x] 1.3 阶段 1 检查点（纯规则与存储底座验收）
  - 状态：DONE
  - 这一步到底做什么：确认规则底座和 15 张 PG17 表仓储已经稳住，表名、索引、锁顺序和错误码没有前后打架。
  - 做完你能看到什么：后续写 HTTP 路由和后台 Worker 可以直接复用现成仓储和纯函数，不用边写边改表。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md`、`design.md`、`docs/api-and-state-machines.md`
  - 主要改哪里：仅修复本阶段发现的问题，不扩新需求
  - 怎么算完成：1. `botseat-core` 单测/属性测试全绿；2. 临时 PG17 集成测试全绿且 `EXPLAIN ANALYZE` 确认核心查询走索引。
  - 怎么验证：运行 `cargo test -p botseat-core && bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 1 ～ 8
  - 对应设计：`design.md` §3.1、§3.2、§4

---

## 阶段 2：统一 Outcome 生命周期、规划/审查线程、合同冻结与无损排期（`FP-038`、`FP-039`）

- [x] 2.1 实现 Outcome 统一 CRUD、Go 接单分诊、类型转换、生命周期动作与笔记记忆同步
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 与 `botseat-worker` 实现 `/api/v0/outcomes` 全套接口（含 `/intake` 接单、`/convert` 原地演进、`/actions` 12 项动作、`/attachments`），打通 `note` 笔记与 `memory_facts(namespace = 'user:notes')` 的双向摘要同步（上限 500 字符，归档/取消自动撤回、`unarchive` 自动重建）。
  - 做完你能看到什么：任意 6 种类型都能建、能改、能转类型、能按游标筛；随手发一段文字或附件到 `/outcomes/intake` 立即返回 `202`，后台自动分诊成笔记、正式待办（直接 `open`）或拆成多条子目标。
  - 先依赖什么：1.3、`Spec 004` 认证与事件流基础设施
  - 开始前先看：
    - `requirements.md` 需求 1（`FP-038`）
    - `design.md` §2.3.2、§3.3.1、§4.2.2
    - `docs/api-and-state-machines.md` §1.1、§2.1
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/{mod.rs,owner.rs,routes.rs,memory_sync.rs}`
    - `crates/botseat-worker/src/outcome/{mod.rs,dispatcher.rs}`
    - `crates/botseat-server/tests/outcome_integration.rs`
  - 这一步先不做什么：暂不做复杂合同审批、决策卡片和验收逻辑；意图接单的 LLM 智能分诊由 `Spec 007` 接入，当前为关键词启发式 + `ClassifyOutcome` 工具驱动。
  - 怎么算完成：
    1. 6 种类型创建校验、`/intake` 自动分诊（单转与同源多条拆分）、`/convert`、`/actions` 与笔记共享记忆同步全部通过集成测试；
    2. 重复 `clientRequestId` 幂等返回，载荷变更返回 `409 idempotency_conflict`。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp038_unified_model_intake_convert_actions_note_memory_sync`
  - 对应需求：`requirements.md` 需求 1（`FP-038`）
  - 对应设计：`design.md` §2.3.2、§3.3.1、§4.2.2

- [x] 2.2 实现 `planner`/`reviewer` 专属线程、合同修订冻结、任务计划与独立排期/延后
  - 状态：DONE
  - 这一步到底做什么：实现 `/outcomes/:id/{plan,thread,thread/messages,revisions,revisions/:n,revisions/:n/approve,runs}`、`/due` 与 `/work-items/:wid/schedule`；在 Worker 落地规划/审查独立并发池（各上限 5，复用 `bot_run_leases(bot_id, scope)` 跨作用域并发租约）、模型覆盖优先级、`research_readonly` 权限二分（允许 `ClassifyOutcome`/`SavePlanAdvice`/`SaveOutcomeContract`/`SavePlan` 等内部规划状态写入，硬禁止外部业务副作用，支持借用目标 Bot 只读上下文/MCP）、`DeferWorkItem` 工具处理器，以及到达 `scheduledAt` 前不占 Bot 并发、操作类超时触发 `missed_schedule` 决策保护；同时确保内部 `outcome.*` 事件对客户端 SSE/Poll 过滤，公开推送映射为 `goal.updated` / `goal.progress.updated` / `goal.status.changed`。
  - 做完你能看到什么：规划角色能写合同、拆多 Bot 依赖任务，所有者点批准后合同彻底冻结；之后改截止日、改排期或执行中延后任务，合同版本号和哈希纹丝不动，已开工任务改排期被明确拒绝。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2（`FP-039`）
    - `design.md` §2.3.2、§3.3.2、§6.1
    - `docs/api-and-state-machines.md` §1.2、§2.1、§2.2
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/{routes.rs,chat_tools.rs,owner.rs}`
    - `crates/botseat-worker/src/outcome/{mod.rs,dispatcher.rs,scheduler.rs}`
    - `crates/botseat-daemon/src/main.rs`
    - `crates/botseat-worker/tests/outcome_worker_integration.rs`
  - 这一步先不做什么：不在此处直接耦合 `Spec 007` 真实大模型/沙箱执行器（通过 `OutcomeTurnExecutor` 异步端口解耦，未注入时诚实保持 `awaiting_runtime`）；不做决策收件箱列表和最终验收接口（下一阶段完成）。
  - 怎么算完成：
    1. 合同冲突拦截、重复内容拒斥（`409 contract_unchanged`）、批准冻结与旧版置 `superseded` 全部验证通过；
    2. 改 `/due`、改 `/schedule`、调用 `DeferWorkItem` 均保持合同版本与哈希零变更，并准确发射 `outcome.schedule.changed`；
    3. 规划/审查并发池上限 5 与跨 Outcome 单 Bot 执行并发上限 2 在事务级咨询锁下原子生效，且 `TurnAccessGuard` 接入真实工具分支。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp039_ && bash scripts/test-db.sh -p botseat-worker --test outcome_worker_integration`
  - 对应需求：`requirements.md` 需求 2（`FP-039`）
  - 对应设计：`design.md` §2.3.2、§3.3.2、§6.1

---

## 阶段 3：决策收件箱、人工动作卡与 5 级可信度验收闭环（`FP-040`、`FP-041`、`FP-042`）

- [x] 3.1 实现决策卡片生命周期、统一收件箱投影与工作项挂起唤醒
  - 状态：DONE
  - 这一步到底做什么：实现 `/api/v0/outcome-inbox`、`/api/v0/outcomes/:id/inbox` 与 `/api/v0/decisions/:id[/{resolve,withdraw}]`；实现 `RequestOutcomeDecision` 工具服务端选项固化（1–4 项截断、特权 `credentialGrant` 禁由工具或客户端注入），打通 5 种 `resolutionEffect` 分发与自动唤醒（含无 `workItemId` 跟踪目标决策、企业委派分类扩展与推送通知联动）。
  - 做完你能看到什么：Bot 遇到歧义、凭据门禁或错过排期时自动挂起到 `waiting_decision` 并出现在收件箱顶部；所有者点一下裁决，对应工作项立即恢复或进入人工/新合同修订，伪造副作用或重复裁决全部被拦住。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 3（`FP-040`）
    - `design.md` §2.3.3、§3.2.2、§6.2
    - `docs/api-and-state-machines.md` §1.3、§2.2
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/{inbox_routes.rs,chat_tools.rs}`
    - `crates/botseat-db/src/repos/outcome/{decisions.rs,inbox.rs}`
    - `crates/botseat-worker/src/outcome/{dispatcher.rs,scheduler.rs}`
  - 这一步先不做什么：不做普通聊天里的基础表单卡片（归属 `Spec 005`）。
  - 怎么算完成：
    1. 收件箱按优先级（4→0）+ 快照游标稳定翻页，零冗余收件箱表；
    2. 5 种 `resolutionEffect`、`missed_schedule`（`run_now` 清除排期放行、`wait_for_reschedule` 挂起待改排期不误取消）、无 WorkItem 决策、过期自动发 `outcome.decision.closed` 与客户端篡改副作用负向用例 100% 通过。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp040_fp041_fp042_full_delivery_acceptance_and_negative_security && bash scripts/test-db.sh -p botseat-server --test outcome_integration spec006_round1_remediation`
  - 对应需求：`requirements.md` 需求 3（`FP-040`）
  - 对应设计：`design.md` §2.3.3、§3.2.2、§6.2

- [x] 3.2 实现现实人工动作卡、回执校验与只读知识库适配器
  - 状态：DONE
  - 这一步到底做什么：实现 `/outcomes/:id/work-items`、`/work-items/:wid[/{start,pause,receipts}]` 与 `/outcomes/:id/knowledge/{search,read}`，落地 `RequestHumanAction` 工具、`HumanKnowledgeProvider` 只读适配器（接入本地项目文件与已保存资料/资产）、草稿暂存、回执资产锁校验、`missingRequirements` 证据缺口校验与回执验收唤醒 `waiting_human` 工作项。
  - 做完你能看到什么：需要线下或人工处理的步骤会变成一张清清楚楚的动作卡，能随时暂停存草稿、查参考资料，交完回执和附件后自动产生 `human_confirmed` 高可信度证据并继续推进原任务。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 4（`FP-041`）
    - `design.md` §2.3.3、§3.1、§4.2.3
    - `docs/api-and-state-machines.md` §1.4、§2.2
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/{human_routes.rs,chat_tools.rs}`
    - `crates/botseat-db/src/repos/outcome/work_items.rs`
  - 这一步先不做什么：不引入第二套独立知识库或外部付费插件对接。
  - 怎么算完成：
    1. 动作卡启停/暂停草稿保留/回执资产缺失 `404`/必选证据缺口 `422`/回执驳回后再提交全链路跑通；
    2. 只读知识检索拒绝未授权路径穿越且零写操作。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp040_fp041_fp042_full_delivery_acceptance_and_negative_security`
  - 对应需求：`requirements.md` 需求 4（`FP-041`）
  - 对应设计：`design.md` §2.3.3、§3.1、§4.2.3

- [x] 3.3 实现 5 级可信度审阅、任务单次驳回、预审采纳、最终验收返工与自动接受规则
  - 状态：DONE
  - 这一步到底做什么：实现 `/reviews`、`/reviews/adopt-prereview`、`/acceptance`、`/rework` 与 `/outcomes/auto-accept-rules[/:rid]`；在 Worker 实现成果类任务级自动审查（`ReviewTaskResult`，单次驳回上限，审查备注不外发，操作类与人工任务跳过）与整体初验（`SubmitPrereview`），严格落实 `assert_outcome_acceptance_authority` 独立所有权验收守卫、5 级可信度门禁与豁免条文校验。
  - 做完你能看到什么：只靠 AI 自述绝过不了必选验收；审查角色先挑出严重错误发回重做一次并输出浓缩初验报告；所有者可一键采纳、直接验收或打回返工，也能给信任的例程/Bot 配待办自动接受规则；交接来的 Bot 主管越权验收必返 `403`。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 5（`FP-042`）
    - `design.md` §2.3.4、§4.2.4、§6.3
    - `docs/api-and-state-machines.md` §1.5、§2.1
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/{review_routes.rs,chat_tools.rs,owner.rs}`
    - `crates/botseat-db/src/repos/outcome/{reviews.rs,auto_accept.rs}`
  - 这一步先不做什么：不写企业离职交接两阶段传输协议（归属 `Spec 011`，此处仅守住验收权限边界）。
  - 怎么算完成：
    1. 5 级可信度（`agent_report`/`ai_prereview` 未确认 `PASS` 返回 `422`）、`WAIVED_BY_APPROVED_CHANGE` 严格校验、二次驳回返回 `409 review_reject_exhausted`、陈旧初验采纳返回 `409 prereview_stale` 全部通过测试；
    2. Bot 账号与离职交接后非目标所有者调用验收/评审/返工必返 `403 outcome_acceptance_forbidden`；
    3. 自动接受规则空绑定拒斥、命中自动转 `open` 与计数递增通过测试。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp040_fp041_fp042_full_delivery_acceptance_and_negative_security`
  - 对应需求：`requirements.md` 需求 5（`FP-042`）
  - 对应设计：`design.md` §2.3.4、§4.2.4、§6.3

### 阶段检查

- [x] 3.4 阶段 3 检查点（交付验收核心闭环走通）
  - 状态：DONE
  - 这一步到底做什么：端到端跑一遍「接单 → 规划冻结 → 改排期 → 决策唤醒 → 人工动作卡回执 → 任务审查 → 初验采纳 → 最终验收/返工」完整闭环，确认核心状态机无断档。
  - 做完你能看到什么：一条真实可用的可验证交付主链路完全跑通，关键负向安全拦截全部生效。
  - 先依赖什么：3.1、3.2、3.3
  - 开始前先看：`requirements.md` 需求 1 ～ 5、`design.md` §2.3、§6.1 ～ §6.3
  - 主要改哪里：补齐本阶段集成测试断言，不扩范围
  - 怎么算完成：阶段 2 与阶段 3 全部集成测试零失败、零警告。
  - 怎么验证：运行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration`
  - 对应需求：`requirements.md` 需求 1 ～ 5（`FP-038` ～ `FP-042`）
  - 对应设计：`design.md` §2.3.1 ～ §2.3.4、§6.1 ～ §6.3

---

## 阶段 4：运行时恢复、任务全景视图与资料空间全量聚合（`FP-043`、`FP-044`、`FP-045`）

- [x] 4.1 实现 Outcome 恢复对账、指标采集、成果简报/摘要与工作线程可观测接口
  - 状态：DONE
  - 这一步到底做什么：实现 `/recovery`、`/reconcile`、`/metrics`、`/attention`、`/brief`、`/revisions/:n/results-summary`、`/work-threads/:botId`、`/work-items/:wid/{stop,transcript}` 以及 Worker 启动自动恢复扫描器（基于现有表事实无 checkpoint 表对账，按 `sourceKey` 缓存只读简报与摘要）。
  - 做完你能看到什么：模拟 Worker 崩溃重启后，卡住的工作项可自动或手工对账收敛，所有指标、简报摘要、活跃/已归档子线程和执行转录都能随时查到。
  - 先依赖什么：3.4
  - 开始前先看：
    - `requirements.md` 需求 6（`FP-043`）
    - `design.md` §3.1、§3.3.2、§5.3
    - `docs/api-and-state-machines.md` §1.6
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/recovery_routes.rs`
    - `crates/botseat-db/src/repos/outcome/{recovery.rs,work_items.rs}`
  - 这一步先不做什么：不新增独立 checkpoint 表，不让简报/摘要修改任何业务状态。
  - 怎么算完成：
    1. 模拟中断运行组执行 `/reconcile` 幂等收敛、递增 `recovery_count` 并发射 `outcome.recovered`；
    2. `/attention` 幂等采样与 `/metrics` 各项统计精准核对；
    3. `/work-threads/:botId` 活跃/3 小时归档切分、`/stop` 终止与 `/transcript` 分页全部通过测试。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp043_fp044_fp045_recovery_overview_library_materialize_and_event_channel_isolation`
  - 对应需求：`requirements.md` 需求 6（`FP-043`）
  - 对应设计：`design.md` §3.1、§3.3.2、§5.3

- [x] 4.2 实现任务全景读模型联动、待办授权门禁与对话看板工具兼容
  - 状态：DONE
  - 这一步到底做什么：将 `botseat-core::task_overview` 读时推导接入 `GET /api/v0/activity`、`GET /api/v0/needs-me`（汇总请求 + 待办关注 `todos` + 即将到来 `upcomingTodos` 含 `scheduled_once` + `todoDigest`）与 `GET /api/v0/activity/panel`；接入 `system_settings(namespace = 'tasks')` 策略配置读取；落地对话中 `TrackOutcome` / `CloseOutcome` / `CreateTodo` / `SuggestTodo` 工具及所有者消息引用授权校验（无有效引用强建 `open` 返 `403 todo_authorization_required`）。
  - 做完你能看到什么：打开任务全景接口一眼就能看清所有 Bot 在忙什么、哪些事项和待办正等着自己处理、接下来有什么定时安排，而且不往数据库多写一个派生状态字段。
  - 先依赖什么：4.1、`Spec 004` 活动面板基础路由
  - 开始前先看：
    - `requirements.md` 需求 7（`FP-044`）
    - `design.md` §2.2、§3.3.3、§6.4
    - `docs/api-and-state-machines.md` §1.7、§2.3
  - 主要改哪里：
    - `crates/botseat-server/src/activity/{mod.rs,routes.rs,service.rs}`
    - `crates/botseat-server/src/outcome/chat_tools.rs`
  - 这一步先不做什么：不写 CalDAV 双向同步协议（归属 `Spec 005`），不硬编码具体任务场景或业务阈值常量。
  - 怎么算完成：
    1. `/activity` 与 `/needs-me` 严格去重、按分区和等待时长稳定排序、全量阈值由 `system_settings(tasks)` 动态生效；
    2. `CreateTodo` 校验所有者消息引用 ID，非法/跨对话/过期引用返回 `403 todo_authorization_required`；`TrackOutcome`/`CloseOutcome` 全链路兼容。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp043_fp044_fp045_recovery_overview_library_materialize_and_event_channel_isolation`
  - 对应需求：`requirements.md` 需求 7（`FP-044`）
  - 对应设计：`design.md` §2.2、§3.3.3、§6.4

- [x] 4.3 实现资料空间全量聚合、目标文件产物一等资产化与回收站软删恢复
  - 状态：DONE
  - 这一步到底做什么：实现 `/api/v0/library/{entries,entries/recent,files,preferences}`、条目操作（标签/置顶/打开/软删/恢复/彻底删除/资产化/目标关联增删）与目标产物下载/资产化（`/outcomes/:id/outputs/:oid/{file,materialize}`）；在 Worker 实现 6 类来源自动聚合去重（按 `asset_sha256`）与工作项结算后异步将文件产物入库 `assets`。
  - 做完你能看到什么：笔记、我发的、Bot 发的、目标附件、目标文件产物、人工回执附件与直传文件全部自动聚到一个干净的资料空间，支持 4 主分类 + 回收站、9 项系统标签 + 自定义标签、随时预览下载、移入回收站恢复且绝不误删非直传文件。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 8（`FP-045`）
    - `design.md` §2.3.5、§3.2.1、§3.3.3、§6.4
    - `docs/api-and-state-machines.md` §1.8
  - 主要改哪里：
    - `crates/botseat-server/src/library/{mod.rs,routes.rs}`
    - `crates/botseat-db/src/repos/library.rs`
    - `crates/botseat-worker/src/outcome/{dispatcher.rs,scheduler.rs}`
  - 这一步先不做什么：不迁移或破坏现有单频道侧边栏资料库接口 `/api/v0/channels/:id/library`，不聚合外发审批草稿的嵌套附件。
  - 怎么算完成：
    1. 6 类来源聚合去重、4 主分类 + 回收站计数、9 项系统标签 + 自定义标签分面与游标分页全绿；
    2. 目标文件产物受控下载（含路径穿越与符号链接逃逸负向拦截）与即时/异步资产化全部通过；
    3. 笔记软删联动 `archive`/`unarchive`（可恢复 `archived` 与 `cancelled`），非直传/非回收站物理删除返 `409 library_delete_not_allowed`，移除系统关联返 `409 library_system_link_locked`。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test outcome_integration fp043_fp044_fp045_recovery_overview_library_materialize_and_event_channel_isolation && bash scripts/test-db.sh -p botseat-worker --test outcome_worker_integration`
  - 对应需求：`requirements.md` 需求 8（`FP-045`）
  - 对应设计：`design.md` §2.3.5、§3.2.1、§3.3.3、§6.4

---

## 阶段 5：全链路黑盒验收与门禁检查

- [x] 5.1 编写并跑通 Spec 006 语言无关全链路黑盒与负向安全测试集
  - 状态：DONE
  - 这一步到底做什么：构建端到端黑盒套件 `tests/blackbox/outcome_and_library.rs`，把 `FP-038` ～ `FP-045` 的正常闭环和全部高危负向用例（越权验收、伪造决策效果、AI 自述强过验收、已开工改排期、回收站误删、路径穿越、崩溃对账）一次性跑完。
  - 做完你能看到什么：不依赖内部实现细节，只通过真实 HTTP/SSE 与临时 PG17 容器验证 Spec 006 100% 达标。
  - 先依赖什么：4.2、4.3
  - 开始前先看：`requirements.md` 成功定义、`design.md` §6、§7.3、§7.4
  - 主要改哪里：`tests/blackbox/outcome_and_library.rs`
  - 这一步先不做什么：不写桌面端或移动端 UI 代码（留给 `Spec 012`、`Spec 014`）。
  - 怎么算完成：
    1. 全部 8 项 FP（`FP-038` ～ `FP-045`）正向与负向黑盒断言 100% 通过；
    2. 性能采样验证收件箱与 10,000 条资料分页 `P95 < 150 ms`。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-daemon --test outcome_and_library`
  - 对应需求：`requirements.md` 需求 1 ～ 8、非功能需求 1 ～ 3
  - 对应设计：`design.md` §6、§7.3、§7.4

### 最终检查

- [x] 5.2 Spec 006 最终验收检查点
  - 状态：DONE
  - 复核与验收记录：第 2 轮独立只读复核裁决 **`Conditional Go`**（0 P0 / 0 P1），放行条件 R-1（4.2 路径修正）及顺手 P2（R-3 `missed_schedule` 过期/`customText` 防空转、R-4 LLM 分诊与 R-2 超时回收边界登记）已全部收口并完成 Spec 005/006/008 联调绿灯。
  - 这一步到底做什么：全量复核需求、设计、任务、PG17 表一致性与黑盒证据，回写 `Spec 001` 对账总表 `FP-038` ～ `FP-045` 状态。
  - 做完你能看到什么：`FP-038` ～ `FP-045` 全部闭环可追溯，满足进入第三波开发与桌面/移动端联调的交付标准。
  - 先依赖什么：5.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`、`docs/api-and-state-machines.md`
  - 主要改哪里：回写本 `tasks.md` 与 `../001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 怎么算完成：
    1. `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check` 零报错；
    2. `botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker` 与 `tests/blackbox/outcome_and_library.rs` 全部通过；
    3. 全部 8 项 FP 均有可复现的自动化测试证据。
  - 怎么验证：
    - 执行 `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check licenses bans advisories && cargo test -p botseat-core --all-targets && bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker -p botseat-daemon --all-targets`
  - 对应需求：`requirements.md` 全部需求（`FP-038` ～ `FP-045`）
  - 对应设计：`design.md` 全文
