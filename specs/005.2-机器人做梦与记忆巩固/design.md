# 设计文档 - 机器人做梦与记忆巩固

状态：Completed

## 1. 概述

### 1.1 目标

- 把「每日记忆整理」升级为以对话为素材的「做梦」，零记忆也能沉淀记忆。
- 提供自动生效与醒来后审阅两种控制方式。
- 把做梦引起的记忆修改按「每一场梦」组织展示，并可审阅、撤销。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 5 与全部非功能需求。

### 1.3 技术约束

- 后端：Rust（`botseat-db` 仓储、`botseat-worker` 做梦调度与执行器、`botseat-server` Axum 接口）。
- 前端：React + TypeScript（`apps/desktop`）。
- 数据存储：PostgreSQL 17，原生 SQL 迁移。
- 内部标识保持 `curation`（`runs.origin`、护栏、内部工具来源、用量分类均不变），对用户统一称为「做梦」。

## 2. 架构

### 2.1 系统结构

```
定时器(periodic_memory_review) / 手动(POST memory-curation/run → BotWake memory_curation)
        │
        ▼
worker::spec005::curation（调度、租约、资格判断、游标推进）
        │  CurationTurnRequest{applyMode, messageCursor, trigger}
        ▼
DaemonBotRunExecutor::execute_curation_turn（采集素材 → 四阶段提示词 → DreamMemoryToolHandler）
        │  result_summary.dream
        ▼
runs.result_summary（梦境日志）  +  memory_curations（游标、待审阅）
        │
        ▼
server::spec005::bots  GET /dreams、GET /dreams/:runId、POST /dreams/:runId/review
        │
        ▼
desktop  DreamCard（记忆页顶部） + DreamJournal（梦境日志页，含快照二级页）
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `Spec005MemoryRepo::check_dream_eligibility` | 统计记忆数、新素材数、外部变更、待审阅 | `bot_id` | `DreamEligibility` |
| `Spec005MemoryRepo::load_dream_material` | 采集并截断对话素材 | `bot_id`、游标、上限 | `DreamMaterial` |
| `Spec005MemoryRepo::record_dream_outcome` / `resolve_dream_review` | 推进游标、设置/清除待审阅、写回梦境日志 | 运行结果 | 更新后的配置 |
| `worker::spec005::curation` | 调度、资格判断、执行、记录 | 到期机器人 | 运行状态 |
| `DreamMemoryToolHandler` | 执行或记录 `memory_write` / `memory_retire` | 工具调用 | 修改列表 |
| `server::spec005::bots` 做梦接口 | 列表、详情、审阅 | HTTP | JSON |
| `DreamCard` / `DreamJournal` | 设置、状态、日志、审阅、撤销 | API | UI |

### 2.3 关键流程

#### 2.3.1 做梦主流程

1. 获取租约（沿用 `claim_curation_lease`）。
2. `check_dream_eligibility`：待审阅 → 跳过 `awaiting_review`；`newMessages = 0` 且无外部记忆变更 → 跳过 `no_new_material`。
3. 创建 `runs` 行（`origin='curation'`），获取机器人租约与心跳（沿用）。
4. 执行器 `load_dream_material` 采集素材，构造提示词，运行模型，工具按 `applyMode` 执行或记录。
5. 执行器返回 `result_summary = { activeFactCount, mutationsApplied, summary, dream: DreamRecord }`。
6. 调度器写回运行结果；`record_dream_outcome` 推进 `dream_message_cursor`，审阅模式且有提案时设置 `pending_review_run_id`；`finish_curation_run` 释放租约。

#### 2.3.2 审阅流程

1. `POST /api/bots/:id/dreams/:runId/review { decision: "apply" | "discard", operationIds? }`。
2. 校验该运行属于该机器人且 `dream.review == "pending"`，否则 `409 dream_not_pending`。
3. `apply`：按顺序对选中的 `proposed` 修改调用 `add_memory_fact` / `retire_memory_fact`（`source='curation'`，`run_id=该梦`，从而生成入梦前快照）；淡忘目标已不存在或为所有者记忆时标记 `skipped`；未选中的标记 `discarded`。
4. `discard`：全部标记 `discarded`。
5. 写回 `runs.result_summary.dream`（`review = applied | discarded`、`reviewedAt`），清除 `pending_review_run_id`，发出 `memory.curation.changed`。

## 3. 组件和接口

### 3.1 数据迁移 `0007_memory_dreaming.sql`

覆盖需求：1、3、非功能 3

```sql
ALTER TABLE memory_curations
    ADD COLUMN apply_mode TEXT NOT NULL DEFAULT 'auto' CHECK (apply_mode IN ('auto', 'review')),
    ADD COLUMN dream_message_cursor BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN pending_review_run_id UUID;
```

`MemoryCuration` 模型追加 `apply_mode`、`dream_message_cursor`、`pending_review_run_id`。

### 3.2 素材采集

覆盖需求：1

- SQL：`channel_messages m JOIN channel_members cm (bot) JOIN channels c`，条件 `m.sequence > cursor AND sender_kind IN ('user','agent') AND message_status='completed' AND c.archived_at IS NULL AND btrim(content) <> ''`，按 `sequence DESC LIMIT 400`，再在 Rust 侧倒序。
- 单条截断 600 字符，总量 24,000 字符（从最新往前累计，超出即停）。
- 发送者标签：`user` → `Owner`；本机器人 → `You`；其他机器人 → 其名称。
- 输出 `DreamMaterial { sessions: Vec<DreamSession{channel_id, kind, title, messages}>, message_count, max_sequence }`。

### 3.3 资格判断

覆盖需求：1

`DreamEligibility { active_count, new_owner_messages, latest_sequence, memory_changed, pending_review_run_id, apply_mode, message_cursor }`：

- `new_owner_messages` 沿用素材采集的频道/游标/完成态过滤条件，并仅计 `sender_kind = 'user'`（避免机器人自身开场白或例程消息触发空梦）；素材采集时仍按 `sender_kind IN ('user','agent')` 完整取回双方对话上下文。
- `memory_changed` 沿用原逻辑：上次 `completed` 之后存在非 `curation` 来源的快照（从未完成过则为 `active_count > 0`）。
- 跳过原因：`awaiting_review`、`no_new_material`。前端兼容旧原因 `no_changes_since_last_curation`、`no_active_facts`。

### 3.4 做梦执行器与工具

覆盖需求：2、3

- `CurationTurnRequest` 追加 `apply_mode: String`、`message_cursor: i64`、`trigger: String`。
- 提示词（系统）：说明「你正在做梦」与四阶段、护栏预算、今天日期（所有者时区）、最后以 1～3 句话写梦境摘要，使用主人使用的语言。
- 用户消息：当前记忆 JSON（`logicalId/tier/origin/fact`）+ 按频道分组的对话摘录（带日期与发送者）。
- `DreamMemoryToolHandler`（由 `CurationMemoryToolHandler` 演进）：
  - 护栏判定不变。
  - `auto`：真实执行并记录 `{status: "applied"}`。
  - `review`：只记录 `{status: "proposed"}`，淡忘提案会校验记忆存在且非所有者记忆并记录原文。
  - 被护栏拒绝的调用记录为 `{status: "refused"}`，便于日志展示。
- `DreamRecord`（`result_summary.dream`）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `trigger` | `scheduled \| manual` | 触发方式 |
| `applyMode` | `auto \| review` | 控制方式 |
| `review` | `null \| pending \| applied \| discarded` | 审阅状态；自动模式为 `null`；审阅模式无提案时为 `null` |
| `sessionsReviewed` / `messagesReviewed` | `int` | 回顾的对话段数 / 消息数 |
| `messageCursor` | `int` | 本次回顾的最大消息序号 |
| `factsBefore` | `int` | 入梦时记忆数 |
| `summary` | `string` | 梦境摘要 |
| `operations` | `DreamOperation[]` | 修改列表 |
| `reviewedAt` | `timestamp?` | 审阅时间 |

`DreamOperation { id, action: add|retire, logicalId?, fact, tier?, reason?, status: applied|proposed|discarded|skipped|refused }`。

### 3.5 HTTP 接口

覆盖需求：3、4

| 方法与路径 | 说明 |
| --- | --- |
| `GET /api/bots/:id/memory-curation` | 追加 `applyMode`、`pendingReviewRunId`、`lastDream`（最近一场梦的摘要视图） |
| `PATCH /api/bots/:id/memory-curation` | 追加 `applyMode` |
| `POST /api/bots/:id/memory-curation/run` | 资格判断改为 `check_dream_eligibility` |
| `GET /api/bots/:id/dreams?limit=` | 最近梦境（默认 30） |
| `GET /api/bots/:id/dreams/:runId` | 单场梦 |
| `POST /api/bots/:id/dreams/:runId/review` | 采纳 / 放弃 |

梦视图（`DreamView`）：`id, botId, status(运行状态: running/completed/partial/failed), trigger, applyMode, review, startedAt, finishedAt, sessionsReviewed, messagesReviewed, factsBefore, summary, operations, preSnapshotId, preSnapshotExpiresAt, error`。`partial` 由 `result_summary.dream.partial` 推导。

## 4. 前端设计

覆盖需求：5

- `types.ts`：`BotMemoryCurationView` 追加 `applyMode`、`pendingReviewRunId`、`lastDream`；新增 `BotDream`、`BotDreamOperation`、`BotDreamReviewInput`。
- `api-client.ts`：`listBotDreams`、`getBotDream`、`reviewBotDream`；`updateBotMemoryCuration` 支持 `applyMode`。
- `demo-adapter.ts`：内存中的模拟梦境，支持立即做梦、审阅与撤销。
- `features/memory/DreamCard.tsx`（替换 `MemoryCurationCard.tsx`）：月亮图标、「做梦」开关、入梦时间、控制方式分段控件、「立即做梦」、状态行（例如「上次做梦：12/24 03:00 · 回顾 3 段对话，新增 2 条、淡忘 1 条」）、待审阅提示按钮。
- `features/memory/DreamJournal.tsx`：梦列表（时间、触发方式、状态徽标、统计、摘要两行截断）；详情（摘要、回顾范围、修改列表带勾选、审阅按钮或撤销按钮）；右上「记忆快照」进入原 `MemorySnapshotHistory`。
- `BotMemoryModal.tsx`：第二个标签改名「梦境日志」，内容改为 `DreamJournal`；卡片的待审阅按钮切换到该标签并选中该梦。
- 文案：`memoryOriginCuration` → 「梦中整理」，`memoryHistoryPreCurationBadge` → 「入梦前」等；新增 `dream*` 词条（中英文对称）。

## 5. 验证设计

| 层级 | 内容 |
| --- | --- |
| 核心 / 仓储 | 迁移后表数量不变；素材采集分组、截断、游标；资格判断四种分支 |
| Worker | 模拟执行器下：零记忆有素材时做梦、无素材跳过、待审阅跳过、游标推进 |
| 执行器 | `DreamMemoryToolHandler` 审阅模式不改动记忆、只记录提案；自动模式执行并记录 |
| 黑盒 E2E | 真实 `botseat-daemon` + 临时 PG17 + 模拟 OpenAI 兼容模型：发送对话 → 立即做梦（自动）→ 记忆新增、梦境日志可见；切换审阅模式 → 再对话 → 做梦产出提案且记忆不变 → 部分采纳 → 记忆变化与日志状态正确；撤销整场梦 |
| 前端 | 组件测试：做梦卡片、梦境日志列表/详情、采纳/放弃、撤销、旧服务端降级；`typecheck` 与 `build` |
