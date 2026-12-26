# 设计文档 - 机器人与群聊右栏设置及记忆管理

状态：Done

## 1. 概述

### 1.1 目标

- 复用 `Spec 002` 与 `Spec 005` 既有 PG17 数据表（零新建物理表），补齐 6 处后端契约与每日记忆整理护栏缺口。
- 将桌面端右栏 [BotInspector.tsx](../../apps/desktop/src/features/workspace/BotInspector.tsx) 升级为支持 `summary` / `settings` / `routine` 三模式的机器人与群聊统一右栏，严格融入 `botseat-rs` 液态玻璃设计令牌体系。
- 完整复刻并适配机器人设置（含 `robot-v1` + 图片头像选择）、群聊设置（含统筹群/群目标/群头像/成员管理）、例程编辑、记忆管理系统（汇总与设置双入口、CRUD、每日整理、快照对比与恢复）以及身份修订历史与聊天事件联动。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 9，以及非功能需求 1 ～ 4。

### 1.3 技术约束

- **后端**：Rust workspace（`botseat-core` 纯逻辑、`botseat-db` SQLx PG17、`botseat-server` Axum HTTP、`botseat-worker` 后台运行时），严守单向依赖纪律。
- **前端**：React 19 + TypeScript + Tailwind CSS v4 + Radix UI（`@radix-ui/react-dialog`、`dropdown-menu`、`switch`、`tooltip`）+ 现有 `apps/desktop/src/components/ui` 原语。
- **数据存储**：PostgreSQL 17 既有表 `bots`、`bot_identity_revisions`、`memory_facts`、`memory_revisions`、`memory_snapshots`、`memory_curations`、`channels`、`channel_members`、`group_goals`、`routines`、`events`。
- **双仓边界**：遵守 [BotSeat 与 Hub 双仓协作规范](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)，企业空间彻底隐藏并拒绝自定义模型配置。

## 2. 架构

### 2.1 系统结构

```text
WorkspaceShell
 ├── ChatView (渲染 identity-changed 系统事件 -> 拉起 IdentityHistoryDialog)
 └── BotInspector (宽屏 .bs-inspector-shell 360px / 窄屏 .bs-inspector-drawer)
      ├── InspectorHeader (三模式顶栏：返回 | 标题 | 记忆[双入口+蓝点] / 设置 / 关闭)
      ├── mode === "summary"
      │    ├── Bot: VncTakeoverView + SegmentedControl(活动/资料) + InspectorActivity(例程可点编辑 + 运行日志) + LibraryView
      │    └── Group: GroupMembersSection(成员列表/跳私聊/增删) + SegmentedControl(活动/资料) + InspectorActivity + LibraryView
      ├── mode === "settings"
      │    ├── BotSettingsPanel
      │    │    ├── BotAvatarPicker (robot-v1 造型与16色板 + 自定义图片上传/清除)
      │    │    ├── ProfileFields (名称/标签/描述 400ms防抖 + 身份认知显式保存/冲突提示/历史弹窗)
      │    │    ├── Voice & Notifications (企业隐藏音色)
      │    │    ├── BotModelOverrideSelect (个人空间显示，企业空间彻底隐藏)
      │    │    ├── BotComputerSetting (个人下拉绑定 / 企业只读状态与镜像更新)
      │    │    ├── BotImageGenerationSetting
      │    │    ├── Embedded RoutinesSummary (点击进入 routine 模式)
      │    │    └── Footer Actions (分享为模板 JSON / 删除机器人)
      │    └── GroupSettingsPanel
      │         ├── GroupAvatarEditor (上传/拖拽/粘贴/生成/移除)
      │         ├── GroupProfileFields (名称/简介 400ms防抖)
      │         ├── GroupCoordinationSection (接力/统筹切换、管理员、唤醒策略、群目标与验收标准)
      │         └── Group Do Not Disturb Switch
      └── mode === "routine"
           └── InspectorRoutineEditor (新建/编辑/暂停恢复/测试/执行记录/删除)

BotMemoryModal (由 summary/settings 顶栏大脑图标拉起)
 ├── Tab "memories": MemoryCurationCard + 搜索/新增/刷新 + 列表/单条详情 + 编辑弹窗 + 永久删除/清空确认
 └── Tab "history": MemorySnapshotHistory (30常规 + 7天整理前标签 + 详情 + (logicalId,tier) Diff + 恢复确认)
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-server/src/bootstrap.rs` | 返回带设置展示字段的 `bots[]` 与 `channels[]`（按空间脱敏） | PG17 事务快照 + `AuthContext` | `ClientBootstrapSnapshot` JSON |
| `crates/botseat-server/src/spec005/bots.rs` | Bot 详情/更新、身份修订/恢复、记忆 CRUD/快照/整理 HTTP 接口 | HTTP 请求 + `AuthContext` | JSON 响应 + 事件流通知 |
| `crates/botseat-server/src/spec005/channels.rs` | 群头像上传/删除、资料更新、成员管理、统筹群与目标配置 | HTTP 请求 + `AuthContext` | JSON 响应 + `channel.updated` 事件 |
| `crates/botseat-db/src/repos/spec005_bots.rs` & `spec005_memory.rs` | Bot `target_computer_id` 持久化、记忆 `reason` 快照落库、快照与整理事务管理 | Repository 参数 | 领域模型 + 事务事件 |
| `crates/botseat-worker/src/spec005/daemon_executor.rs` | 每日记忆整理回合执行，接通 `MemoryCurationGuardState` 护栏 | `CurationTurnRequest` | `BotTurnOutcome` (`completed`/`partial`) |
| `apps/desktop/src/lib/memory-events.ts` & `memory-view.ts` | 记忆事件总线（未读蓝点 + 50ms 防抖刷新）与代际号防竞态状态机 | SSE/轮询事件 + API Promise | 订阅回调 & 一致性视图状态 |
| `apps/desktop/src/features/workspace/BotInspector.tsx` | 右栏三模式状态容器与响应式顶栏 | `InspectorTarget`, `WorkspaceApi`, `bots` | 渲染对应模式面板 |
| `apps/desktop/src/features/memory/*` | 记忆管理弹窗、每日整理卡片、快照历史对比、身份修订对比弹窗 | `bot`, `api`, `locale` | 完整记忆与身份管理交互 |

### 2.3 关键流程

#### 2.3.1 身份认知编辑、冲突检测与恢复流程

1. 用户在 `BotSettingsPanel` 编辑 `identityDraft`，首次键入时记录基准 `identityBase = identityCurrent`。
2. 期间若 `bot.instructions` 通过 `bot.updated` 发生变更且与 `identityBase` 不同，前端判定 `identityDraftConflict = true`，立即展示冲突警告条（提供「放弃草稿」与「覆盖保存」）。
3. 点击「保存」调用 `PATCH /api/bots/:id`（字段 `identityRecognition` 或 `instructions`），后端统一走 `Spec005MemoryRepo::set_identity`，写入 `bot_identity_revisions`（保留最新 50 条）、设置 `instructionsUpdatePending = true`、向私聊写入含 `revisionId` 与 `previousRevisionId`（不含正文）的 `identity-changed` 系统消息，并广播 `bot.updated`。
4. 用户在聊天时间线点击 `identity-changed` 事件或在设置页点击历史图标，拉起 `IdentityHistoryDialog` 拉取修订列表与详情，用纯 TS LCS 行级 Diff 渲染差异，支持一键调用 `POST /api/bots/:id/identity/revisions/:rid/restore` 恢复。

#### 2.3.2 记忆变更防竞态与永久抹除流程

1. `BotMemoryModal` 挂载时通过 `createMemoryView` 维护递增 `generation` 序号；任何写操作（新增/修改/删除/清空/恢复）递增 `generation` 并置位 `pending`，丢弃早于该代际的读响应。
2. 后端 `memory.changed` / `memory.curation.changed` 事件由 `stores/workspace.ts` 分发给 `memory-events.ts`：未打开记忆弹窗时对目标 `botId` 标记未读蓝点；已打开时 50ms 防抖触发刷新。
3. 单条删除（`DELETE /api/bots/:id/memories/:mid`）在 PG17 事务内物理删除该 `logical_id` 并清洗全部 `rolling` 与 `pre_curation` 快照的 `facts` 与 `changes`；前端二次确认弹窗提前明确告知不可恢复。

#### 2.3.3 每日记忆整理护栏与「整理前」快照流程

1. 定时调度或用户点击「立即整理」触发 `POST /api/bots/:id/memory-curation/run`，先检验活跃记忆数与外部变更（无变更直接 `skipped` 并写 `memory.curation.changed`），有变更时入队 `BotWake(kind="memory_curation")`。
2. Worker 执行 `execute_curation_turn`：初始化 `MemoryCurationGuardState::new(active_count)`，在 `CurationMemoryToolHandler` 中对每次退役/写入调用护栏校验：
   - 退役先查目标事实 `origin`，若 `origin == "owner"` 直接拒绝；
   - 退役数量达 `min(max(3, active*20%), 30)` 或写入数量达 `10` 时拒绝并置 `hit_budget = true`（结果标记 `partial`）；
   - 禁止 `forget` 与 `replace`；
   - 首次实际变更前由 `ensure_pre_mutation_snapshots_in_tx` 自动生成带 `kind = "pre_curation"` 的 7 天专用快照。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 8

- **后端改造文件**：
  - `crates/botseat-server/src/bootstrap.rs`
  - `crates/botseat-server/src/spec005/bots.rs`
  - `crates/botseat-server/src/spec005/channels.rs`
  - `crates/botseat-server/src/spec005/mod.rs`
  - `crates/botseat-db/src/repos/spec005_bots.rs`
  - `crates/botseat-db/src/repos/spec005_memory.rs`
  - `crates/botseat-worker/src/spec005/daemon_executor.rs`
  - `crates/botseat-worker/src/spec005/curation.rs`
- **前端基础与工具层**：
  - `apps/desktop/src/lib/types.ts`
  - `apps/desktop/src/lib/api-client.ts`
  - `apps/desktop/src/lib/demo-adapter.ts`
  - `apps/desktop/src/lib/memory-events.ts`（新建）
  - `apps/desktop/src/lib/memory-view.ts`（新建）
  - `apps/desktop/src/lib/memory-diff.ts`（新建：快照 `(logicalId, tier)` Diff + 身份行级 LCS Diff + 冲突判断）
  - `apps/desktop/src/lib/bot-template.ts`（新建：模板 JSON 导出与企业安全清洗）
  - `apps/desktop/src/stores/workspace.ts`
  - `apps/desktop/src/i18n/zh-CN.ts`、`apps/desktop/src/i18n/en-US.ts`
- **前端右栏与设置组件**：
  - `apps/desktop/src/features/workspace/BotInspector.tsx`（重构为三模式容器）
  - `apps/desktop/src/features/workspace/InspectorActivity.tsx`（例程支持点击进入编辑与新建入口）
  - `apps/desktop/src/features/workspace/BotSettingsPanel.tsx`（新建）
  - `apps/desktop/src/features/workspace/BotAvatarPicker.tsx`（新建：`robot-v1` + 16 色板 + 自定义图片上传/清除）
  - `apps/desktop/src/features/workspace/BotModelOverrideSelect.tsx`（新建）
  - `apps/desktop/src/features/workspace/BotComputerSetting.tsx`（新建）
  - `apps/desktop/src/features/workspace/GroupSettingsPanel.tsx`（新建）
  - `apps/desktop/src/features/workspace/GroupMembersSection.tsx`（新建）
  - `apps/desktop/src/features/workspace/GroupAvatarEditor.tsx`（新建）
  - `apps/desktop/src/features/workspace/InspectorRoutineEditor.tsx`（新建）
- **前端记忆与身份管理组件**：
  - `apps/desktop/src/features/memory/BotMemoryButton.tsx`（新建）
  - `apps/desktop/src/features/memory/BotMemoryModal.tsx`（新建）
  - `apps/desktop/src/features/memory/MemoryCurationCard.tsx`（新建）
  - `apps/desktop/src/features/memory/MemorySnapshotHistory.tsx`（新建）
  - `apps/desktop/src/features/memory/IdentityHistoryDialog.tsx`（新建）
  - `apps/desktop/src/features/chat/ChatView.tsx`（渲染 `identity-changed` 系统事件条并打开 `IdentityHistoryDialog`）

### 3.2 数据结构

覆盖需求：1、3、4、5、7、8

#### 3.2.1 `BotSummary` 扩展字段（`types.ts` & `bootstrap.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `instructions` | `string` | 否 | 身份认知正文 | 上限 20,000 字符 |
| `voice` | `string \| null` | 否 | 机器人对话音色覆写 | 企业空间返回 `null` 并隐藏 |
| `targetComputerId` | `string \| null` | 否 | 绑定的云电脑 ID | `null` 表示跟随默认 |
| `hasAvatar` | `boolean` | 是 | 是否设置了自定义图片头像 | `preferences.avatarAssetSha256` 存在时为 `true` |
| `imageGenerationEnabled` | `boolean` | 是 | 机器人生图能力开关 | 默认 `true`（读 `preferences.imageGenerationEnabled`） |
| `notificationsEnabled` | `boolean` | 是 | 通知开关映射 | 由 `notifyLevel !== "off"` 推导 |
| `model` | `{ providerId: string; modelId: string; reasoning?: string } \| null` | 否 | 个人空间模型覆写 | 企业空间必须剥离 |
| `effectiveModel` | `{ providerId: string; modelId: string; reasoning?: string } \| null` | 否 | 当前生效模型 | 仅个人空间返回 |
| `inferenceFallback` | `boolean` | 否 | 覆写模型不可用是否已回退 | 仅个人空间返回 |

#### 3.2.2 `ChannelSummary` 扩展字段（`types.ts` & `bootstrap.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `hasAvatar` | `boolean` | 是 | 群聊是否有自定义头像 | `avatar_path` 非空时为 `true` |
| `avatarUrl` | `string \| null` | 否 | 群头像访问路径 | `/api/v0/channels/:id/avatar` |
| `coordinatorBotId` | `string \| null` | 否 | 统筹群管理员 Bot ID | 读 `channels.metadata.coordinatorBotId` |
| `wakePolicy` | `"chief_first" \| "all_turns"` | 否 | 统筹群唤醒策略 | 默认 `"chief_first"` |

#### 3.2.3 记忆与身份前端契约模型（`types.ts`）

- `BotMemoryEntry`: `{ id, logicalId, fact, factHash, tier: "profile" | "log" | "note", origin, createdAt, updatedAt }`
- `BotMemoryListResponse`: `{ memories: BotMemoryEntry[], revision: number, total: number, limit: number }`
- `BotMemorySnapshotSummary`: `{ id, seq, kind: "rolling" | "pre_curation", source, factCount, changes, createdAt, expiresAt?: string | null }`
- `BotMemorySnapshotDetail`: `BotMemorySnapshotSummary & { facts: SnapshotFact[], currentActiveFacts: BotMemoryEntry[] }`
- `BotMemoryCurationView`: `{ botId, enabled, scheduleTime, timeZone, nextRunAt?, activeRunId?, lastRunAt?, lastStatus?, lastSkipReason?, lastError? }`
- `BotIdentityRevision`: `{ id, botId, source: "owner" | "bot" | "baseline", content, charCount, restoredFromId?, createdAt }`

### 3.3 接口契约

覆盖需求：1、3、4、5、6、7、8

#### 3.3.1 Bot 设置更新

- 路径：`PATCH /api/v0/bots/{id}`
- 输入：`{ name?, title?, description?, instructions?, identityRecognition?, voice?, icon?, color?, targetComputerId?, assignedComputerId?, imageGenerationEnabled?, notificationsEnabled?, notifyLevel?, model?, inferenceConfig? }`
- 规则：
  - `identityRecognition` 与 `instructions` 等价，走 `set_identity` 单一入口；
  - `assignedComputerId` 兼容映射为 `targetComputerId`（`Option<Option<Uuid>>` 区分「不修改」与「清空为默认」）；
  - `notificationsEnabled: bool` 同步写入 `notify_level`（`true -> "every_message"`，`false -> "off"`）；
  - `imageGenerationEnabled: bool` 合并写入 `bots.preferences.imageGenerationEnabled`（保留其他 preference 字段不覆盖）；
  - 企业空间传入 `model`/`inferenceConfig` 返回 `403 enterprise_model_managed_by_hub`。
- 输出：`{ bot }`（个人空间附带 `effectiveModel`/`inferenceFallback`；企业空间经 `WorkspaceModelGuard` 剥离模型字段）。

#### 3.3.2 身份修订与恢复

- `GET /api/v0/bots/{id}/identity/revisions` -> `{ revisions }`（最近 50 条）
- `GET /api/v0/bots/{id}/identity/revisions/{rid}` -> `{ revision }`
- `POST /api/v0/bots/{id}/identity/revisions/{rid}/restore` -> `{ revision, bot }`
- 系统时间线事件 `metadata` 补齐 `previousRevisionId`（记录变更前最近一条修订 ID，供「恢复到修改前」精准定位）。

#### 3.3.3 记忆 CRUD、快照与每日整理

- `GET /api/v0/bots/{id}/memories` -> `{ memories, revision, total, limit }`
- `POST /api/v0/bots/{id}/memories` -> 输入 `{ fact, tier?, reason? }`（`fact` 1..=500 字，`reason` ≤200 字），输出 `{ memory, duplicate, snapshotId }`
- `PATCH /api/v0/bots/{id}/memories/{mid}` -> 输入 `{ fact, tier?, expectedFactHash?, reason? }`，冲突返回 `409 memory_fact_changed`
- `DELETE /api/v0/bots/{id}/memories/{mid}` -> 永久删除并抹除所有快照原文
- `DELETE /api/v0/bots/{id}/memories` -> 清空全部记忆与快照
- `GET /api/v0/bots/{id}/memory-snapshots` -> `{ snapshots }`（`pre_curation` 带 `expiresAt`）
- `GET /api/v0/bots/{id}/memory-snapshots/{sid}` -> `{ snapshot, currentActiveFacts }`
- `POST /api/v0/bots/{id}/memory-snapshots/{sid}/restore` -> `{ snapshot }`
- `GET /api/v0/bots/{id}/memory-curation` / `PATCH /api/v0/bots/{id}/memory-curation` -> `{ curation }`（含 `timeZone`）
- `POST /api/v0/bots/{id}/memory-curation/run` -> `{ runId, status, skipReason?, queued?, curation }`（并发中返回 `409 memory_curation_in_progress`）

#### 3.3.4 群聊设置与成员管理

- `PATCH /api/v0/channels/{id}/profile` -> `{ name?, description? }`，推送 `channel.updated`
- `PUT /api/v0/channels/{id}/avatar` -> 原始图片字节（≤5 MiB），推送 `channel.updated`
- `DELETE /api/v0/channels/{id}/avatar`（新增）-> 清除 `channels.avatar_path`，推送 `channel.updated`
- `PUT /api/v0/channels/{id}/members` -> `{ memberBotIds, coordinatorBotId? }`，推送 `channel.updated`
- `PATCH /api/v0/channels/{id}/coordination` -> `{ groupMode?, coordinatorBotId?, wakePolicy?, goalTitle?, goalCriteria? }`（支持仅改 `goalCriteria` 时沿用已有 `goal.title`）
- `PATCH /api/v0/channels/{id}/notification-mute` -> `{ muted: boolean }`
- `GET /api/v0/channels/{id}/tasks` -> 读取群 `goal`（`title`、`criteria`、`status`）用于预填设置页

## 4. 数据与状态模型

### 4.1 液态玻璃样式令牌映射

禁止从 `OutcomeGo` 照搬硬编码色值，所有新增 UI 严格使用 `apps/desktop/src/styles/tokens.css` 与 `components.css` 令牌：

| `OutcomeGo` 原始样式 | `botseat-rs` 令牌映射 |
| --- | --- |
| `bg-subtle` | `var(--bg-surface-subtle)` |
| `bg-background` / 弹窗表面 | `var(--bg-canvas-elevated)` / `.bs-modal` |
| `border-[#d9d9d9]` / `dark:border-[#292929]` | `var(--border-subtle)` / `var(--border-hairline)` |
| `text-muted-foreground` / `text-foreground-secondary` | `var(--text-secondary)` / `var(--text-tertiary)` |
| 焦点环 `ring-ring` | `var(--shadow-focus)` |
| 危险操作色 `text-destructive` | `var(--status-danger-text)` / `var(--status-danger-bg)` |
| 整理前标签 / 离线提醒琥珀色 | `var(--status-warning-bg)` / `var(--status-warning-text)` |
| 未读蓝点 / `New` 胶囊 | `var(--accent)` / `var(--accent-soft)` / `var(--accent-text)` |

### 4.2 状态流转

| 右栏模式 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `summary` | 默认详情汇总（电脑预览/群成员 + 活动/资料） | 打开右栏、切换会话、从 `settings`/`routine` 返回 | 点击设置图标、点击例程项/新建例程、关闭右栏 |
| `settings` | 机器人设置或群聊设置 | 在 `summary` 点击设置图标 | 点击返回（回 `summary`）、点击嵌入式例程（进 `routine`）、关闭右栏 |
| `routine` | 例程新建/编辑子页 | 从 `summary` 或 `settings` 点击例程项或 `+` | 点击返回（回进入前的 `routineReturnMode`）、删除例程后回 `summary`、关闭右栏 |

## 5. 错误处理

### 5.1 错误类型与前端处理

1. **输入校验错误（`400`）**：名称为空失焦回滚、记忆超 500 字或原因为超 200 字禁用保存按钮、非法 `HH:MM` 不提交。
2. **并发冲突（`409`）**：
   - 编辑记忆遇到 `409 memory_fact_changed`：阻止覆盖，弹窗内红字提示刷新查看最新版本；
   - 触发整理遇到 `409 memory_curation_in_progress`：提示「记忆整理正在运行中」并刷新卡片状态；
   - 身份认知编辑基准漂移：内联显示「放弃草稿」与「覆盖保存」。
3. **企业权限拦截（`403 enterprise_model_managed_by_hub`）**：前端企业空间先隐藏入口，服务端兜底拒写并返回清晰错误码。
4. **快照过期（`409 memory_snapshot_expired`）**：前端倒计时自动隐藏过期「整理前」快照，后端恢复接口二次兜底拒绝。

## 6. 正确性属性

### 6.1 属性 1：记忆视图代际单调性

*对于任何* 并发触发的记忆读取与写操作，`createMemoryView` 必须保证写操作开始前发起的过期读永远不会覆盖更新后的列表状态。

**验证需求：** 需求 7、非功能需求 2

### 6.2 属性 2：永久删除全快照零残留

*对于任何* 通过所有者删除单条记忆或清空全部记忆移除的事实，所有 `rolling` 与 `pre_curation` 快照的 `facts` 与 `changes` 中均不得残留该事实的明文内容。

**验证需求：** 需求 7、非功能需求 3

### 6.3 属性 3：每日整理护栏强制不可绕过

*对于任何* 每日整理执行回合，Worker 必须强制执行 `MemoryCurationGuardState`（退役 ≤ `min(max(3, 20%), 30)`、写入 ≤ `10`、零 `owner` 事实修改/退役、零 `forget`/`replace`），超限必须截断并标记 `partial`。

**验证需求：** 需求 1

### 6.4 属性 4：企业空间模型边界零泄露

*对于任何* 企业空间用户，`client-bootstrap`、`GET/PATCH /api/bots/:id` 与桌面端右栏均不得暴露自定义模型入口或接受模型写入覆写，模板导出必须剥离模型字段。

**验证需求：** 需求 1、需求 3、非功能需求 3

## 7. 测试策略

### 7.1 单元测试

- Rust `botseat-core` / `botseat-worker`：护栏单测、Bot 更新参数解析、模板清洗测试。
- 前端 Vitest：`memory-view` 防竞态单测、`memory-diff`（快照 diff 与身份行级 LCS diff）单测、`bot-template` 导出单测。

### 7.2 集成测试

- 临时 PG17 集成测试（`bash scripts/test-db.sh`）：验证 `bootstrap` 扩展字段、`PATCH /api/bots/:id` 新字段与企业 403、`reason` 落库、`expiresAt`、群头像删除、仅改 `goalCriteria`、`execute_curation_turn` 护栏（含保护 owner 事实与达到上限 `partial`）。
- 前端组件集成测试（Vitest + Testing Library）：覆盖机器人右栏三模式切换、头像选择、身份编辑冲突与历史恢复、群聊设置与成员增删、记忆 CRUD/整理卡片/快照对比恢复、企业空间隐藏模型与音色。

### 7.3 真实环境端到端业务验收

- 启动本地或调试环境服务端与桌面端/Web 前端，实机走通：
  1. 机器人右栏三模式切换、`robot-v1` 与自定义图片头像修改、资料与身份认知编辑/冲突/聊天事件点击对比恢复、模型/云电脑/生图/通知设置、模板导出；
  2. 群聊右栏成员增删、群头像上传/生成/移除、统筹群模式/管理员/唤醒策略/群目标与验收标准、免打扰、群例程新建编辑测试；
  3. 记忆管理双入口与实时蓝点、新增/编辑/搜索/详情/单条永久删除与清空、每日整理开关/改时间/立即整理、快照对比与一键恢复。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2.3.3、§3.2、§3.3 | `bash scripts/test-db.sh` PG17 集成测试 + worker 单测 |
| 需求 2 | §2.1、§4.2 | 前端 Vitest 组件测试 + 实机宽窄屏交互验证 |
| 需求 3 | §2.1、§3.2.1、§3.3.1 | 前端 Vitest（含企业空间用例）+ 实机保存回显验证 |
| 需求 4 | §2.3.1、§3.3.2 | 前后端联调测试 + 聊天时间线点击恢复实机验证 |
| 需求 5 | §2.1、§3.2.2、§3.3.4 | PG17 群聊接口测试 + 前端群聊设置组件测试 + 实机验证 |
| 需求 6 | §2.1、§4.2 | 前端例程子页测试 + 实机创建/编辑/测试/删除验证 |
| 需求 7 | §2.3.2、§3.3.3、§6.1 | `memory-view` 单测 + 记忆面板组件测试 + 实机全链路验证 |
| 需求 8 | §3.3.3、§6.2 | `memory-diff` 单测 + 快照对比/恢复集成与实机验证 |

## 8. 风险与待确认项

### 8.1 风险

1. **未提交工作区变更重叠风险**：当前工作树已有 `Spec 019` 等未提交改动涉及 `WorkspaceShell.tsx`、`BotInspector.tsx`、`api-client.ts`、`bots.rs`、`channels.rs` 等文件，实施时必须精确增量修改，绝不覆盖或回退已有无关改动。
2. **自定义图片头像与 `robot-v1` 造型共存**：需确保 `hasAvatar === true` 时正确展示图片头像且允许在弹窗内一键清除回退到 `robot-v1` 造型，同时避免缓存陈旧（通过 URL 查询参数/版本刷新）。
3. **每日整理在无 LLM 配置或离线环境下的表现**：实机验收需覆盖「无变更跳过」「正常整理」「并发 `409`」三条路径，避免界面卡死在「整理中」。

### 8.2 待确认项

- 无阻塞待确认项；4 项关键决策（群聊完整复刻、头像方案 A、记忆入口方案 B、编号 `005.1`）已于 2026-12-24 经用户确认。

---

## 9. 阶段 6 补充设计：聊天内共享机器人角色模板卡片（对应需求 9）

### 9.1 问题与契约对齐

`CreateBotShareJson`（`crates/botseat-server/src/spec005/internal_tools.rs`）向频道写入的聊天消息元数据为：

```json
{
  "type": "bot-template",
  "botTemplateRecipe": { "profile": {...}, "memory": [...], "skills": [...], "routines": [...], "plugins": [...], "visibility": "team" }
}
```

而参考实现 `OutcomeGo`（`shared-template-service.ts` / `shared-template-card.tsx`）同时使用 `metadata.template.recipe`、`metadata.template.version`、`metadata.cardState`（`draft` / `published` / `unpublished`）。为同时保证 `botseat-rs` 既有测试兼容与 `OutcomeGo` 完整交互语义，阶段 6 采用统一兼容解析策略：

1. **模板载体兼容**：前后端均优先按 `metadata.botTemplateRecipe` → `metadata.template.recipe` → `metadata.recipe` 提取 `BotRecipe`。
2. **默认发布态兼容**：当 `metadata.cardState` 缺失时（例如当前 `CreateBotShareJson` 写入的消息），前后端默认视为 `published`；显式为 `draft` 时需先发布再导入；显式为 `unpublished` 时禁止导入。

### 9.2 后端状态机与幂等设计（`crates/botseat-server/src/spec005/bots.rs`）

- **`GET /api/channel-messages/{mid}/bot-template/recipe`**：
  - 校验频道访问权限（`verify_channel_access`）及消息存在有效模板；
  - 企业空间经 `sanitize_recipe_for_enterprise` 与 `parse_and_validate_recipe` 清洗并校验后返回 `{ "recipe": validated }`。
- **`POST /api/channel-messages/{mid}/bot-template`**：
  - 请求体：`{ action?: "import" | "publish" | "unpublish", clientId?: string (alias importId), nameOverride?: string, recipe?: object }`；缺省 `action` 等价于 `"import"` 以保持向后兼容。
  - **`publish`**：事务内获取 `pg_advisory_xact_lock(hashtext('rich-message:' || mid))` 与 `pg_advisory_xact_lock(hashtext('template-publish:' || sender_bot_id))`。若当前为 `draft`，将同一 `sender_bot_id` 下其他处于 `published`（或未写 `cardState`）的 `bot-template` 消息更新为 `unpublished`（清空 `shareUrl` 并写 `channel.message.updated`），再将本消息更新为 `published`（仅个人空间且 `visibility == "public"` 且配置 `BOTSEAT_PUBLIC_URL` 时生成 `shareUrl`；企业空间严禁生成公开链接），写 `channel.message.updated` 并唤醒事件流，返回 `200 OK` `{ accepted: true, message, runId: null }`。
  - **`unpublish`**：事务内加行级咨询锁，若当前为 `published`，切换为 `unpublished`、清空 `shareUrl`、写 `outcomeText` 与 `channel.message.updated` 事件，返回 `200 OK` `{ accepted: true, message, runId: null }`。
  - **`import`**：仅允许在 `published` 态执行，否则返回 `409 template_unavailable`。当提供 `clientId`（长度 8～120）时，以 `scope = "bot-template:import:{user_id}:{message_id}"`、`key = clientId` 复用既有 `IdempotencyRepo`（`idempotency_keys` 表，零新增迁移）；命中 `Completed` 时直接返回缓存响应，绝不重复创建机器人。新机器人固定 `owner_user_id = auth.user_id`、`inference_config = None`，经 `resolve_owner_bot_look` 归一 `robot-v1` 造型配色，并通过 `crate::enterprise::create_and_register_enterprise_bot` 落库（企业空间同步向 Hub 登记），写入 `profile`/`log` 记忆与 `bot_template` 技能，返回 `201 Created` `{ accepted: true, botId, bot, dmChannelId, installedRecipe, message, runId: null }`。

### 9.3 桌面端组件与交互拓扑（`apps/desktop/src/features/chat/**`）

```text
api-client.ts (mapMetadataToInteractiveCard -> kind: "bot_template")
  └── ChatView.tsx (对 bot_template 隐藏冗余纯文本占位气泡，传递 api/isEnterprise/onOpenBot/onRefreshWorkspace)
       └── ChatCards.tsx (ChatCardRenderer 分发 kind === "bot_template")
            └── SharedTemplateCard.tsx (液态玻璃卡片：状态徽章、头像预览、说明摘要、能力计数、发布/使用模板/打开机器人、溢出菜单下载JSON/取消发布)
                 └── TemplateDetailsModal.tsx (基于 ui/Modal 的只读层级详情：概览 -> 上下文[指令/记忆/技能] / 例程 / 集成[插件] -> 正文视图)
```

- **视觉与无障碍**：全部使用 `components/ui`（`Card`、`Badge`、`Button`、`IconButton`、`DropdownMenu`、`Modal`）与 `BotAvatar`，严守 `tokens.css` 语义令牌，兼容浅色/深色/液态玻璃主题。
- **幂等与导航**：每个 `SharedTemplateCard` 实例在组件生命周期内生成稳定 `importId = crypto.randomUUID()`，重试导入不产生重复 Bot；导入成功后自动调用工作区 `refreshSnapshot()` 并渲染「打开机器人」按钮直达新机器人私聊。
- **验证映射（需求 9）**：
  - 后端 PG17 集成测试：`crates/botseat-server/tests/spec005_bot_template_card.rs`（覆盖 `CreateBotShareJson`、幂等导入、发布/覆盖旧版/取消发布、企业空间 25 字段剥离与单所有者隔离）；
  - 前端组件与映射测试：`apps/desktop/src/test/shared-template-card.test.tsx`（覆盖两种元数据映射、卡片状态流转、详情弹窗钻取、导入跳转、企业空间约束与中英文 i18n）；
  - 实机端到端业务验收：连接临时 PG17 启动真实 `botseat-server` 与桌面端 Web，验证端到端 HTTP + UI 完整链路并记录于 `specs/005.1-机器人与群聊右栏设置及记忆管理/docs/`。
