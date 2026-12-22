# Spec 005：Bot 身份记忆、群聊接力、统筹群与日程

状态：Ready for Review

## 概述

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 的第二波核心业务规格（`FP-026` ～ `FP-037`），严格基于 [Spec 002 核心领域模型与 PG17 数据库基座](../002-核心领域模型与PG17数据库基座/README.md) 的 **83 张独立物理 PG17 表单一事实源**，完成 BotSeat Rust 轻量化后端在 **Bot 身份与分层记忆、长对话压缩、共享技能库、私聊文本直出与富交互卡片、多 Bot 群聊接力、统筹群与群任务看板、子代理派发、例行任务与 Webhook、日程视图与 CalDAV 双向同步** 等全套协作与日程能力的施工级设计。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 12 项功能需求（1:1 追踪 `FP-026` ～ `FP-037`）、4 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — 模块拓扑、核心流程、数据结构、PG17 表与 JSONB 落库规范、状态机、错误处理、正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 5 个实施阶段的分步施工清单与阶段检查点（人话版，逐项追踪 `FP-026` ～ `FP-037`）
- 补充文档：
  - [docs/README.md](docs/README.md) — 补充文档目录说明
  - [docs/api-and-tools.md](docs/api-and-tools.md) — 全量 HTTP REST / CalDAV 端点、Agent 工具契约、富交互卡片载荷、事件主题与 CalDAV 回写映射速查表

## `FP-026` ～ `FP-037` 覆盖总览

| 对账编号 | 能力范围 | 对应需求 | 核心 PG17 表（对齐 `Spec 002`） |
| --- | --- | --- | --- |
| `FP-026` | Bot 生命周期、独占所有权、头像配色、角色模板分享与安装卡 | `requirements.md` 需求 1 | `bots`、`bot_todo_items`、`channel_messages` |
| `FP-027` | Bot 身份认知修订、分层独立记忆、变更快照与每日自动整理 | `requirements.md` 需求 2 | `bots`、`bot_identity_revisions`、`memory_facts`、`memory_revisions`、`memory_snapshots`、`memory_curations` |
| `FP-028` | 长对话上下文自动压缩、压缩纪元与离线归档 | `requirements.md` 需求 3 | `context_sessions`、`run_items`、`channel_messages` |
| `FP-029` | 共享技能库、Bot 私有技能与插件只读技能目录 | `requirements.md` 需求 4 | `saved_skills` |
| `FP-030` | 私聊文本直出、流式预览、静默回复净化与基础聊天能力 | `requirements.md` 需求 5 | `channels`、`channel_messages`、`channel_notifications`、`channel_read_states`、`runs`、`run_items` |
| `FP-031` | 提问卡片生命周期、用户表单卡片与敏感凭据安全输入卡 | `requirements.md` 需求 6 | `channel_messages`、`process_secrets`、`events` |
| `FP-032` | 富媒体与地图地点卡片（`presentation`）及地点/路线引用解析 | `requirements.md` 需求 7 | `channel_messages`、`run_items` |
| `FP-033` | 多 Bot 群聊接力引擎、`@提及` 路由、按作用域并行运行租约与 `agent_dm` / A2A 协作 | `requirements.md` 需求 8 | `channels`、`channel_members`、`channel_messages`、`channel_rounds`、`channel_deliveries`、`bot_run_leases` |
| `FP-034` | 统筹群模式（管理员派活、并行栅栏、群 Goal、共享记忆）与群任务看板 | `requirements.md` 需求 9 | `channels`、`group_goals`、`group_tasks`、`group_task_requests`、`channel_rounds`、`channel_deliveries` |
| `FP-035` | 子代理派发、父子工具隔离、并发追踪与崩溃恢复 | `requirements.md` 需求 10 | `subagents`、`runs`、`events` |
| `FP-036` | 例行任务引擎（`cron` / `interval` / `event`）、修订历史与 Automation Webhooks | `requirements.md` 需求 11 | `routines`、`routine_revisions`、`routine_executions`、`automation_webhooks`、`automation_results`、`job_queue` |
| `FP-037` | 日程视图、外部日历只读叠加、iCalendar 订阅流与 CalDAV 双向同步 | `requirements.md` 需求 12 | `calendar_feeds`、`calendar_sync_accounts`、`outcomes`、`outcome_work_items`、`routines` |

## 关键架构决策基线

1. **严格对齐 83 张物理表，零新增未授权表**：本 Spec 严格复用 `Spec 002` 定义的 83 张 PG17 物理表单一事实源（含独立表 `bot_todo_items`、`memory_revisions`、`channel_notifications`、`group_task_requests`、`calendar_sync_accounts`、`process_secrets` 与复合主键 `(bot_id, scope)` 的 `bot_run_leases`），统筹群扩展配置落于 `channels.metadata` JSONB、栅栏汇总唤醒标记落于 `group_tasks.evidence` JSONB、CalDAV 客户端附属属性落于 `calendar_sync_accounts.client_props` / `resources` JSONB，不破坏全局数据库单一事实源。
2. **纯状态机与事务串行化分离**：所有复杂规则（提问卡结算、群任务状态与权限、统筹群路由与栅栏、记忆整理护栏、CalDAV 回写映射、静默回复净化、表单与地图载荷校验）均在 `crates/botseat-core` 以无 IO 纯函数实现；并发竞争点统一在 `crates/botseat-db` 通过按频道/按群/按资源事务级咨询锁或行锁串行化；`bot_run_leases` 按复合主键 `(bot_id, scope)` 保留同 Bot 多作用域合法并行能力。
3. **严格安全与双仓隔离**：单 Bot 单所有者独占；企业空间禁改模型（Bot/Routine 覆写均拒 `403 enterprise_model_managed_by_hub`）、模板导入导出自动清洗敏感与模型字段；用户表单输入值与 `process_secrets` 凭据绝不进入 `channel_messages` 或 LLM 提示词；CalDAV 端点即使在 `auth_mode = disabled` 下也强制 Basic 账号认证。
