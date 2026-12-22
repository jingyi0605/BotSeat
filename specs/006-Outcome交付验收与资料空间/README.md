# Spec 006：Outcome 交付验收与资料空间

状态：Ready for Review

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程（第二波）的**交付闭环与资料聚合施工级规格**，全面承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 对账总表中的 **`FP-038` ～ `FP-045`**，并严格基于 [Spec 002 核心领域模型与 PG17 数据库基座](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 **15 张域 5 物理表**（`0001_init.sql` 单一事实源）进行工程落地：

- `outcomes`、`outcome_threads`、`outcome_thread_turns`、`outcome_contract_revisions`、`outcome_criteria`、`outcome_work_items`
- `outcome_human_action_cards`、`outcome_human_receipts`、`outcome_outputs`、`outcome_evidence`、`outcome_reviews`
- `outcome_decisions`、`outcome_auto_accept_rules`、`library_entries`、`assets`

> 说明：Bot 自用清单表 `bot_todo_items`（`Spec 002` 表 09）独立于用户面向的 `outcomes(kind = 'todo')`，二者职责清晰隔离、严禁混淆。

本 Spec 覆盖的完整业务闭环如下：

1. **Outcome 统一模型与意图分诊（`FP-038`）**：将 `standard`、`tracked`、`scheduled_once`、`todo`、`explore_idea`、`note` 6 种目标/任务形态统一收口到 `outcomes` 单表，支持「Go / 随便记点什么」意图接单（`/api/v0/outcomes/intake`）、同源多条拆分、原地类型转换（`/convert`）、统一生命周期动作（`/actions`）与笔记共享记忆双向同步。
2. **Agent 驱动规划线程、合同冻结与无损排期（`FP-039`）**：通过 `outcome_threads`（`planner` / `reviewer` 双角色，含 `bot_id`）与独立回合表 `outcome_thread_turns` 统一承载 `triage` / `advice` / `contract_plan` 三档规划与审查回合（每角色并发上限 5，独立模型覆盖，`research_readonly` 档位允许内部规划状态写入如 `SavePlan`/`SaveOutcomeContract` 同时硬禁止外部业务副作用），严格守住合同版本冻结（`revisions/:n/approve`），并支持修改目标截止日（`/due`）、工作项排期（`/work-items/:wid/schedule`）与执行中延后（`DeferWorkItem`）而不破坏已批准合同。
3. **决策卡片与统一收件箱闭环（`FP-040`）**：将待决策、待验收、待人工处理、已完成以及企业跨员工委派汇总为无冗余副本的事实投影收件箱（`/api/v0/outcome-inbox`、`/api/v0/outcomes/:id/inbox`），由服务端权威固化决策选项与副作用，支持工作项挂起（`waiting_decision`）与裁决后自动唤醒。
4. **现实人工任务与知识资料闭环（`FP-041`）**：将人工执行作为一等工作项（`executor_type = human`），提供结构化动作卡（`outcome_human_action_cards`）、启停草稿暂存、证据回执提交（`outcome_human_receipts`）与只读知识检索（`/knowledge/{search,read}`）。
5. **5 级可信度交付依据、分级审阅与自动验收（`FP-042`）**：按 `deterministic_check` > `human_confirmed` > `external_record` > `agent_report` > `ai_prereview` 五级可信度约束 `PASS` 判定；支持成果类任务单次驳回审查、整体初验与预审采纳（`adopt-prereview`）、逐条评审（`/reviews`）、最终验收（`/acceptance`）、打回返工（`/rework`）及待办自动接受规则（`/auto-accept-rules`），严格守住独立所有权验收边界。
6. **运行时恢复、对账与可观测指标（`FP-043`）**：面向异常中断与重启提供幂等对账（`/reconcile`）、恢复视图（`/recovery`）、效率指标（`/metrics`）、前景注意力采样（`/attention`）、成果简报/摘要（`/brief`、`/results-summary`）与工作线程转录查询（`/work-threads/:botId`、`/transcript`、`/stop`）。
7. **任务全景视图、活动聚合与看板联动（`FP-044`）**：坚持「展示状态读时推导、不新增冗余存储状态」，统一输出活动视图（`/activity`）、需要我队列（`/needs-me`）、活动面板（`/activity/panel`）与时间条目投影，并保持对话中 `TrackOutcome`/`CloseOutcome` 卡片兼容。
8. **资料空间与全量资料聚合（`FP-045`）**：基于 `library_entries` 与 `assets`（SHA-256 去重）聚合笔记、对话文件、目标附件、目标文件产物（支持一等资产化 `materialize`）、人工回执附件与直传文件，提供 4 主分类 + 回收站软删恢复、9 项系统标签与自定义标签、置顶/最近打开与三元目标关联管理。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 8 项核心功能需求（逐一映射 `FP-038` ～ `FP-045`）、3 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — Rust 模块边界、PG17 15 表精确存储映射（对齐 `0001_init.sql`）、统一状态派生引擎、规划/审查线程工具权限、收件箱投影、5 级可信度验收、恢复对账、任务全景推导与资料空间聚合设计
- 任务清单：[tasks.md](tasks.md) — 人话版分阶段施工任务清单（覆盖全部 8 项 FP，含依赖、边界与验收命令）
- 补充文档：
  - [docs/api-and-state-machines.md](docs/api-and-state-machines.md) — 完整 HTTP REST 端点契约、Agent 线程/对话工具清单、24 项内部 `outcome.*` 领域事件与公开 `goal.*` 客户端事件映射、错误码全表与状态流转矩阵
  - [docs/README.md](docs/README.md) — 补充文档目录说明
