# 设计文档 - 项目空间主机器人跨实例群聊协作（实例侧）

状态：In Progress

关联文档：[需求文档](requirements.md) · [任务清单](tasks.md) · Hub 主规格：`Spec 014 - 项目空间主机器人跨实例群聊协作`

## 1. 概述

### 1.1 目标

- 在公开 MIT crate `botseat-hub-protocol` 中提供 Hub Spec 014 §3.2.8 / §3.3.2 / §3.3.3 定义的完整项目空间与项目群线协议契约。
- 为后续实例侧 `ProjectChatBridge`、主机器人 Tier 3 工具、项目上下文用量头传播及桌面端项目群 UI 奠定统一类型与追踪基准。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 5、非功能需求 1 ～ 2。

### 1.3 技术约束

- 协议层：`crates/botseat-hub-protocol` 严格零 IO、零 async、零数据库依赖，不引用 `botseat-hub` 私有代码或路径；所有 DTO 统一 `#[serde(rename_all = "camelCase")]` + `JsonSchema`。
- 实例侧：`botseat-server`（axum + sqlx PG17）与 `botseat-worker`，遵守工具契约单一真源（`ToolContractRegistry::global()`）与 Tier 3 默认层级。
- 桌面端：`apps/desktop`（React + TypeScript），仅复用主目录常驻调试服务验收，不在 worktree 另起服务。

## 2. 架构

### 2.1 系统结构

```
BotSeat Hub（Spec 014）
  │  HTTP/JSON（botseat-hub-protocol::project / paths::hub / headers）
  │  入站事件推送（POST /api/internal/enterprise/collab/events: project.*）
  ▼
botseat-server（实例侧）
  ├─ enterprise::collab_routes（入站事件去重与分发）
  ├─ enterprise::project_routes（ProjectChatBridge：本地频道同步、@ 触发、出站转发、本地 API）
  └─ spec005::internal_tools（主机器人 Tier 3 项目群工具路由）
  ▼
botseat-worker
  └─ 项目回合上下文传播 + 模型网关请求头（x-botseat-project-id / x-botseat-bot-id）
  ▼
apps/desktop（桌面端）
  └─ 机器人列表项目群 + 会话卡片 + ProjectSpacesCenter + ProjectPicker
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-hub-protocol::project` | 项目席位、项目摘要、项目群消息、结构化 `@`、派单/交付/验收与主机器人上报 DTO | JSON / Rust 结构 | 强类型 DTO 与 JSON Schema |
| `botseat-hub-protocol::{headers,paths,errors,collab}` | 请求头、Hub 路径常量/构造器、错误码、四类 `project.*` 入站事件枚举 | 字符串 / 参数 | 规范线协议常量与解析器 |
| `botseat-server::enterprise::{collab_routes,project_routes}` | 入站 `project.*` 事件处理、本地项目群频道维护、`@` 触发主机器人回合、出站转发与本地代理 API | Hub 事件、桌面端请求 | 本地 DB 状态、Hub HTTP 调用 |
| `botseat-core` / `botseat-worker` | Tier 3 项目群工具契约与静态引导、项目上下文及用量头传播 | 工具契约、回合上下文 | 工具调用与带项目头的模型请求 |
| `apps/desktop` | 项目群展示、卡片渲染、统一授权管理页、`ProjectPicker` | 本地实例 API | 员工端交互界面 |

### 2.3 关键流程

#### 2.3.1 协议契约先行（本阶段）

1. 在 `botseat-hub-protocol` 中新增 `project.rs`、`headers.rs` 请求头、`paths.rs` 路径常量/构造器、`errors.rs` 错误码与 `collab.rs` 四类 `project.*` 事件类型。
2. 更新 `botseat-server/src/enterprise/collab_routes.rs` 对 `InboundCollabEventType` 的穷举匹配，将 `project.*` 事件在实例桥接落地前以 `tracing::debug!` 安全记录并忽略，不干扰委派同步逻辑。
3. PR 合入 `botseat-rs` `main` 后，Hub 侧即可升级 `botseat-hub-protocol` Git `rev` 并完成阶段 2.2 路由对接。

#### 2.3.2 实例侧消息同步与 `@` 触发（后续任务 2.1 ～ 2.3）

1. `collab_routes` 收到 `project.message_posted` 等事件后交由 `ProjectChatBridge` 按 `hubMessageId` 幂等落库并推进 `sequence` 游标；若序号跳号则调用 `GET /api/v1/projects/{id}/messages?afterSequence=...` 补拉。
2. 仅当 `mentions` 包含本实例席位且发送者非本席位时为主机器人入队回合；若 `pairRound.final == true`，在回合尾部附加静态收敛提示。
3. 主机器人回合及派生实例内子任务调用模型网关时附带 `x-botseat-project-id` 与 `x-botseat-bot-id`。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 5

- `botseat-hub-protocol::project`：核心项目空间线协议 DTO。
- `botseat-hub-protocol::collab::InboundCollabEventType`：扩展四个项目事件变体与 `is_project_event()` 判定。
- `ProjectChatBridge`（阶段 2 新增）：本地频道映射与收发桥接。
- `ProjectSpacesCenter` / `ProjectPicker`（阶段 2 新增）：桌面端统一入口与项目选择器。

### 3.2 数据结构

覆盖需求：1

#### 3.2.1 `botseat-hub-protocol::project` 核心类型

| 类型 | 线格式说明 | 对应 Hub Spec 014 |
| --- | --- | --- |
| `ProjectSeatStatus` | `SCREAMING_SNAKE_CASE`：`PENDING_AUTHORIZATION` / `AUTHORIZED` / `REVOKED` / `REMOVED` | §3.2.1、§4.2 |
| `ProjectParticipation` | `snake_case`：`member` / `discoverable` | §3.2.8 |
| `ProjectSeat` | `camelCase`，含 `seatId`、`projectId`、`instanceId`、`ownerMemberId`、`primaryBotId`、`ownershipEpoch`、`botDisplayName`、`mentionHandle`、`status` 等 | §3.2.1、§3.2.8 |
| `ProjectSummary` | `camelCase`，含 `projectId`、`name`、`status`、`participation`、`myRole`、`mySeats`、`pendingTaskCount` 等 | §3.2.2、§3.2.8 |
| `ProjectSenderKind` | `SCREAMING_SNAKE_CASE`：`HUMAN` / `PRIMARY_BOT` / `SYSTEM` | §3.2.4、§3.2.8 |
| `ProjectMessageType` | `snake_case`：`text` / `task_card` / `delivery_card` / `decision_request` / `system` | §3.2.4、§3.2.8 |
| `MentionTarget` | 内部标签 `kind`：`{"kind":"seat","seatId":...}` / `{"kind":"member","memberId":...}` | §3.2.4、§3.2.8 |
| `ProjectCardRef` | `camelCase`，`delegationId?`、`deliveryId?`、`deliveryVersion?`、`reworkRound?`、`referencedMessageIds` | §3.2.4、§2.3.6 |
| `PairRoundInfo` | `camelCase` + `#[serde(rename = "final")]`：`{current, limit, final}` | §2.3.6、§3.2.8 |
| `ProjectMessage` | `camelCase`，含 `sequence`、`senderKind`、`senderDisplay`、`messageType`、`content`、`mentions`、`cardRef`、`cardStatus`、`pairRound?` 等 | §3.2.4、§3.2.8 |
| `SeatAuthorizationRequest` | `action: authorize \| revoke` + `primaryBotId?`、`ownershipEpoch?`、`botDisplayName?` | §2.3.2、§3.3.2 |
| `PostProjectMessageRequest` | `clientRequestId`、`content`、`mentions?` | §2.3.3、§3.3.2 |
| `AssignProjectTaskRequest` | `idempotencyKey`、`targetSeatId?`、`targetHandle?`、`title`、`instructions`、`riskLevel?`、`acceptanceCriteria` | §2.3.4、§3.3.2 |
| `SubmitProjectDeliverableRequest` | `idempotencyKey`、`summary`、`evidenceRefs: Vec<ProjectEvidenceRef>` | §2.3.4、§3.3.2 |
| `ReviewProjectDeliverableRequest` | `decision: accept \| rework \| reject`、`comment?`、`expectedLockVersion?` | §2.3.4、§3.3.2 |
| `ReportPrimaryBotRequest` | `primaryBotId`、`ownershipEpoch`、`botDisplayName?` | §2.3.5、§3.3.2 |

### 3.3 接口契约

覆盖需求：1 ～ 5

#### 3.3.1 请求头常量（`headers.rs`）

- `HEADER_INSTANCE_ID = "x-botseat-instance-id"`
- `HEADER_BOT_ID = "x-botseat-bot-id"`
- `HEADER_PROJECT_ID = "x-botseat-project-id"`

#### 3.3.2 Hub 路径常量（`paths::hub`）

- `ME_WORKSPACES = "/api/v1/me/workspaces"`
- `PROJECTS_BASE = "/api/v1/projects"`
- `PROJECT_SEATS = "/api/v1/projects/{id}/seats"`
- `PROJECT_SEAT_AUTHORIZATION = "/api/v1/projects/{id}/seats/{seatId}/authorization"`
- `PROJECT_MESSAGES = "/api/v1/projects/{id}/messages"`
- `PROJECT_TASKS = "/api/v1/projects/{id}/tasks"`
- `PROJECT_TASK_DELIVERIES = "/api/v1/projects/{id}/tasks/{delegationId}/deliveries"`
- `PROJECT_DELIVERY_REVIEW = "/api/v1/projects/{id}/deliveries/{deliveryId}/review"`
- `INTERNAL_INSTANCE_PRIMARY_BOT = "/api/v1/internal/instances/{instanceId}/primary-bot"`

#### 3.3.3 入站协作事件（`collab.rs`）

- `ProjectMessagePosted` (`"project.message_posted"`)
- `ProjectCardUpdated` (`"project.card_updated"`)
- `ProjectSeatChanged` (`"project.seat_changed"`)
- `ProjectStateChanged` (`"project.state_changed"`)

## 4. 数据与状态模型

### 4.1 数据关系

- 协议层不持久化状态，仅定义跨仓线数据格式。
- 阶段 2 在实例侧将每个活跃项目映射到一条本地 `enterprise_channel` 频道记录，唯一本地成员为主机器人，并维护 `last_sequence` 同步游标。

### 4.2 状态流转

席位状态流转完全遵循 Hub Spec 014 §4.2：`PENDING_AUTHORIZATION` ↔ `AUTHORIZED` ↔ `REVOKED` → `REMOVED`（终态），最终权威状态以 Hub 为准。

## 5. 错误处理

### 5.1 错误类型（`errors.rs`）

统一导出 Hub Spec 014 §5.1 错误码常量：`seat_not_authorized`、`primary_bot_required`、`project_archived`、`project_access_forbidden`、`pair_decision_required`、`guest_action_forbidden`、`guest_cannot_hold_seat`、`mention_target_not_found`、`instance_not_owned_by_member`、`admin_cannot_join_project`、`admin_cannot_post`。

### 5.2 错误响应格式

沿用 `botseat-server` 既有 `ApiError` JSON 与 Hub `HubError` 格式。

### 5.3 处理策略

1. 阶段 1：收到尚未实现桥接的 `project.*` 事件时仅幂等落 `enterprise_collab_events` 并 `tracing::debug!` 忽略，不报错、不破坏委派事件通道。
2. 阶段 2：Hub 断连、撤权、归档时严格 Fail-Closed，绝不回退个人服务器或个人模型。

## 6. 正确性属性

### 6.1 属性 1：契约双向无损往返

*对于任何* `botseat-hub-protocol::project` 中的公共 DTO 与 `InboundCollabEventType` 项目事件变体，序列化为 JSON 后再反序列化必须得到完全相等的值，且 JSON 字段名严格符合 Hub Spec 014 约定。

**验证需求：** 需求 1

### 6.2 属性 2：仅主机器人对外且仅被 `@` 回应

*对于任何* 阶段 2 落地后的项目群消息与工具调用，未被 `@` 或自身发出的消息产生零回合，非主机器人调用项目工具返回 `primary_bot_required`。

**验证需求：** 需求 2、需求 3

## 7. 测试策略

### 7.1 单元测试

- `botseat-hub-protocol`：`project.rs` 全量 DTO serde 往返测试与 `JsonSchema` 生成测试、`collab.rs` 四类 `project.*` 事件解析与线字符串测试、`paths.rs` 路径常量与构造器测试。

### 7.2 集成测试

- 阶段 2 新增实例侧 PG17 集成测试（去重、补拉、`@` 触发、主机器人工具 Parity 与前缀稳定性）。

### 7.3 端到端测试

- 阶段 3 联合 Hub Spec 014 在真实 PG17 + 双 `botseat-daemon` + 桌面端执行端到端验收。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §3.2、§3.3、§5.1、§6.1 | `cargo test -p botseat-hub-protocol`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo build --workspace` |
| `requirements.md` 需求 2 | `design.md` §2.3.2、§6.2 | 阶段 2 实例侧 PG17 集成测试 |
| `requirements.md` 需求 3 | `design.md` §2.2、§6.2 | `scripts/check-tool-contracts.mjs` + Parity / 前缀稳定性测试 |
| `requirements.md` 需求 4 | `design.md` §2.3.2 | 阶段 2 单测 + 端到端核对用量台账 |
| `requirements.md` 需求 5 | `design.md` §2.2 | 桌面端单测 + `sync-preview.sh` 实机走查 |

## 8. 风险与待确认项

### 8.1 风险

- **双仓同步窗口**：Hub 侧需待阶段 1 契约 PR 合入 `botseat-rs` `main` 后升级 `Cargo.toml` 中 `botseat-hub-protocol` 的 Git `rev`，避免本地路径依赖。
- **阶段 2 过渡期事件忽略**：在阶段 2.1 `ProjectChatBridge` 落地前，旧实例收到 `project.*` 事件会安全记录并忽略，上线后可按 `afterSequence` 补拉历史消息。

### 8.2 待确认项

无。所有产品规则已在 Hub Spec 014 中于 2026-12-31 确认。
