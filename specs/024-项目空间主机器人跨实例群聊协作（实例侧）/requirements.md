# 需求文档 - 项目空间主机器人跨实例群聊协作（实例侧）

状态：In Progress

关联文档：[设计文档](design.md) · [任务清单](tasks.md) · Hub 主规格：`Spec 014 - 项目空间主机器人跨实例群聊协作`

## 简介

在 BotSeat 企业空间中，Hub Spec 014 将「项目空间」重构为**以各员工实例主机器人为席位的跨实例群聊协作机制**。为遵守《BotSeat 与 Hub 双仓协作规范》，Hub 与员工实例之间只能通过公开 MIT 协议契约 crate `botseat-hub-protocol` 通信，实例侧与桌面端能力由 `botseat-rs` 独立演进与验收。

当前 `botseat-rs` 存在以下缺口：

1. `botseat-hub-protocol` 尚未定义项目席位、项目群消息、结构化 `@`、席位对轮次收敛提示、派单/交付/验收请求体、项目路径常量、项目级请求头以及 `project.*` 入站协作事件。
2. 员工实例（`botseat-server` / `botseat-worker`）尚未将 Hub 项目群映射为本地 `enterprise_channel` 频道，未实现仅在被显式 `@` 时触发主机器人回合、回复回传 Hub、断档按序号补拉、主机器人 Tier 3 项目群工具与项目级模型用量头透传。
3. 桌面端（`apps/desktop`）尚未在机器人列表中展示项目群条目，未提供统一管理全部项目及对外协作授权的「项目空间与对外协作」页面，且委派/自动接受规则/模板中心仍要求手填项目 UUID。

本 Spec 覆盖 `botseat-rs` 仓库内完成 Hub Spec 014 所需的全部公共契约、实例运行侧与桌面端需求。

## 术语表

- **System**：本仓库内 `botseat-hub-protocol`、`botseat-core`、`botseat-server`、`botseat-worker`、`botseat-db` 与 `apps/desktop` 组成的实例与客户端整体。
- **主机器人（Primary Bot）**：员工实例中 `is_primary = true` 的唯一协调机器人，是实例在项目群中唯一的对外协作身份。
- **席位（Seat）**：员工实例在某项目空间中的参与资格，由 `(projectId, instanceId)` 确定，绑定当前主机器人与 `ownershipEpoch`。
- **项目群（Project Chat）**：项目空间对应的唯一跨实例群聊，在本地映射为 `enterprise_channel` 类型频道。
- **席位对轮次提示（PairRoundInfo）**：Hub 在同一对主机器人无进展纯文字互聊达到最后一轮时附带在消息上的结构化收敛提示（`current` / `limit` / `final`）。

## 范围说明

### In Scope

- `botseat-hub-protocol` 公开契约：项目席位与摘要、项目群消息与结构化 `@`、任务/交付/验收与主机器人上报 DTO、路径常量、请求头、错误码与 `project.*` 入站事件类型。
- 实例侧项目群桥接（`ProjectChatBridge`）：入站事件去重与序号游标同步、断连 Fail-Closed 与恢复补拉、仅被显式 `@` 触发主机器人回合、回复回传与真人发言转发。
- 主机器人 Tier 3 项目群工具（`ListProjectSeats`、`AssignProjectTask`、`SubmitProjectDeliverable`、`ReviewProjectDeliverable`）与静态托管技能引导。
- 项目上下文在主机器人回合与派生子任务间的传播、模型网关请求头 `x-botseat-project-id` / `x-botseat-bot-id` 附加与主机器人变更上报。
- 桌面端机器人列表项目群条目、项目群会话视图与卡片渲染、「项目空间与对外协作」统一入口、以及替换全部手填项目 UUID 的 `ProjectPicker`。

### Out of Scope

- Hub 控制面数据库迁移、`hub-collab` 业务规则、`hub-model-gateway` 预算执行与 Hub AdminWeb 管理页面（由 `botseat-hub` 仓库 Spec 014 维护）。
- 个人空间机器人接入项目空间或项目群（严格禁止，Fail-Closed）。
- 将实例内部非主机器人协作过程、私聊、记忆或凭据上传至 Hub（明确禁止）。

## 需求

### 需求 1：公开项目群通信契约（对应 Hub Spec 014 任务 2.1）

**用户故事：** 作为双仓维护者，我希望 `botseat-hub-protocol` 提供零 IO、强类型、可生成 JSON Schema 的项目空间与项目群公共契约，以便 Hub 与员工实例按单一真源协议演进。

#### 验收标准

1. WHEN Hub 或员工实例序列化 / 反序列化项目席位、项目摘要、项目群消息、结构化 `@`、席位授权、发消息、派单、交付、验收与主机器人上报对象 THEN System SHALL 使用统一的 `camelCase` 字段与约定枚举线格式（`ProjectSeatStatus` 与 `ProjectSenderKind` 为 `SCREAMING_SNAKE_CASE`，`ProjectMessageType`、`ProjectParticipation`、`MentionTarget.kind` 及操作动作为 `snake_case`，`PairRoundInfo` 输出 `final` 字段）并支持 `JsonSchema`。
2. WHEN Hub 推送 `project.message_posted`、`project.card_updated`、`project.seat_changed`、`project.state_changed` 事件 THEN System SHALL 通过 `InboundCollabEventType::parse` 与 `as_str` 正确解析和输出，且在实例侧尚未启用桥接时安全记录并忽略，不影响既有委派事件处理。
3. WHEN 实例调用 Hub 项目空间接口或模型网关 THEN System SHALL 通过 `paths::hub` 常量/辅助函数与 `headers::HEADER_INSTANCE_ID`、`HEADER_BOT_ID`、`HEADER_PROJECT_ID` 引用统一路径与请求头，且 `botseat-hub-protocol` 不引入任何 Hub 私有依赖或 IO 依赖。

### 需求 2：实例侧项目群桥接与 `@` 触发规则（对应 Hub Spec 014 任务 4.1）

**用户故事：** 作为项目参与者，我希望员工实例将 Hub 项目群可靠同步到本地，并且主机器人只在被显式 `@` 时回应，以便避免刷屏与 Token 浪费。

#### 验收标准

1. WHEN 实例收到 `project.message_posted` 等入站事件 THEN System SHALL 按 `hubMessageId` 去重写入本地项目群频道、按 `sequence` 推进游标，并在检测到序号断档或断连恢复后按 `afterSequence` 补拉。
2. WHEN 项目群消息的 `mentions` 包含本实例席位且发送者不是本席位 THEN System SHALL 仅为主机器人入队一次 `enterprise_project` 来源回合；未被 `@` 或自身发出的消息 SHALL 零回合仅记录。
3. WHEN 主机器人完成项目群回合回复或真人在桌面端发送消息 THEN System SHALL 将消息转发至 Hub `POST /api/v1/projects/{id}/messages`；Hub 不可达时直接失败并保持 Fail-Closed，绝不回退个人服务器或个人模型。

### 需求 3：主机器人 Tier 3 项目群工具与实例内协调引导（对应 Hub Spec 014 任务 4.2）

**用户故事：** 作为主机器人负责人，我希望只有主机器人能调用项目群协作工具，并在实例内调度其他机器人而不向 Hub 泄露内部过程。

#### 验收标准

1. WHEN 企业空间装配工具契约 THEN System SHALL 在 `tool_contracts.json`（经 `ToolContractRegistry::global()` 消费）提供默认 Tier 3 的 `ListProjectSeats`、`AssignProjectTask`、`SubmitProjectDeliverable`、`ReviewProjectDeliverable`，并仅允许 `is_primary = true` 的主机器人调用（非主机器人返回 `primary_bot_required`）。
2. WHEN 入站项目群消息附带 `pairRound.final = true` THEN System SHALL 在回合尾部注入静态“最后一轮”收敛提示（不写入 Layer 0/1 静态前缀），并在静态托管技能中引导主机器人实例内调度与 5 轮内收敛。
3. WHEN 实例内主机器人调度其他机器人完成项目工作 THEN System SHALL 不向 Hub 上传任何内部过程消息、私聊或记忆。

### 需求 4：项目上下文透传、用量头与主机器人变更上报（对应 Hub Spec 014 任务 4.3）

**用户故事：** 作为企业管理者与员工，我希望项目相关模型调用准确携带项目与 Bot 标识，且主机器人更换后及时通知 Hub 重置席位授权。

#### 验收标准

1. WHEN 主机器人执行项目群回合或派生实例内子任务并调用企业模型网关 THEN System SHALL 在请求头附加 `x-botseat-project-id` 与 `x-botseat-bot-id`。
2. WHEN 实例内主机器人发生变更 THEN System SHALL 调用 Hub `PUT /api/v1/internal/instances/{instanceId}/primary-bot` 上报新的 `primaryBotId` 与 `ownershipEpoch`。

### 需求 5：桌面端项目群、统一授权入口与项目选择器（对应 Hub Spec 014 任务 4.4、4.5）

**用户故事：** 作为员工，我希望在机器人列表中直接查看项目群，并在统一入口集中管理全部项目席位授权，同时彻底告别手填项目 UUID。

#### 验收标准

1. WHEN 员工登录企业空间且参与了项目 THEN System SHALL 在桌面端机器人列表中展示区分样式的项目群条目（项目图标、名称、未读数），会话视图区分真人 / 主机器人 / 系统消息与任务/成果/决策卡，输入框支持 `@` 项目席位与真人。
2. WHEN 员工打开「项目空间与对外协作」统一入口 THEN System SHALL 列出其参与的全部活跃项目与席位授权开关，并整合既有自动接受规则面板。
3. WHEN 员工在“发起委派”“自动接受规则”“模板中心”选择项目 THEN System SHALL 使用 `ProjectPicker` 项目选择器，桌面端不再存在任何手填项目 UUID 输入框。

## 非功能需求

### 非功能需求 1：协议与前缀稳定性

1. WHEN `botseat-hub-protocol` 演进 THEN System SHALL 保持既有字段与事件完全向后兼容，不引入旧版 `OUTCOMEGO_*` 前缀。
2. WHEN 新增 Tier 3 项目群工具 THEN System SHALL 通过 `scripts/check-tool-contracts.mjs`、服务端路由 Parity 与跨轮前缀稳定性 PG17 测试。

### 非功能需求 2：可靠性与隐私隔离

1. WHEN 推送乱序、重复或断连 THEN System SHALL 依靠 `hubMessageId` 去重与 `afterSequence` 补拉保证消息不丢不重，断连时严格 Fail-Closed。
2. WHEN 实例内部多机器人协作 THEN System SHALL 严禁上传内部私聊、过程消息、记忆与凭据。

## 成功定义

- 阶段 1：`botseat-hub-protocol` 契约 PR 合入 `main`，`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p botseat-hub-protocol`、`cargo build --workspace` 全部通过。
- 阶段 2 ～ 3：与 Hub Spec 014 联调并在真实 PG17 + 真实 `botseat-daemon` + 桌面端完成端到端业务验收与独立 Agent 复核。
