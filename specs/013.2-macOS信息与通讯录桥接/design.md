# 设计文档 - macOS 信息与通讯录桥接（`FP-093` / `FP-094`）

状态：In Progress

## 1. 概述

### 1.1 目标

- 在 `botseat-host-bridge` 与 Tauri v2 桌面端内以纯原生 Rust 实现 macOS Messages（`FP-093`）与 Contacts（`FP-094`）桥接，严禁将平台 API 引入 `botseat-core`。
- 完整落地 8 个内置工具的 Tier 3 `builtin` 静态契约、服务端路由、Worker 多模态附件/冻结交付物适配、Activity Panel `imessage_send` 审批闭环与桌面前端界面。
- 保障非 macOS 宿主机明确报错、`HostMachineGrant` 撤销即时生效、发送幂等防重发与 Prompt Cache 前缀零漂移。

### 1.2 覆盖需求

- `requirements.md` 需求 1（只读 `chat.db`、跨版本 Schema、`attributedBody` 解码）
- `requirements.md` 需求 2（零弹窗权限探测与主动授权引导）
- `requirements.md` 需求 3（`FindContacts` 200 上限与号码归一化）
- `requirements.md` 需求 4（`SendIMessage` 审批卡片、冻结交付物、重复确认、白名单）
- `requirements.md` 需求 5（契约单一真源、路径白名单、`machine_identity` 扩展、非 macOS 与撤销门控）
- `requirements.md` 需求 6（Activity Panel `imessage_send` 审批闭环）
- `requirements.md` 需求 7（桌面端设置界面、权限弹窗、审批卡片）

### 1.3 技术约束

- **分层边界**：`botseat-core` 零 IO / 零平台 API，仅放置数据契约、校验函数、路径白名单与静态工具资产；平台调用集中在 `botseat-host-bridge::messages` 与 `apps/desktop/src-tauri/src/host_bridge`。
- **数据库**：PG17 原生迁移 `crates/botseat-db/migrations/0012_imessage_bridge.sql`，测试一律通过 `bash scripts/test-db.sh` 运行于一次性临时容器。
- **提示词与工具架构**：严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`，8 个新工具默认归入 Tier 3 `builtin`，由 `ToolContractRegistry::global()` 统一消费。
- **隔离边界**：本分支禁止修改 `crates/botseat-server/src/plugins/lifecycle.rs` 与 `feature-parity-matrix.md`。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    LLM["Worker Agent Loop\n(Tier 3 builtin: FindTools + CallTool)"] -->|POST /api/internal/tools/call| SRV["botseat-server\ninternal_tools + MessagesSendService"]
    SRV -->|PG17 事务 & 冻结附件| DB["PostgreSQL 17\nhost_machines (含 messages_allowed_recipients JSONB)\n+ channel_messages + approval_requests"]
    SRV -->|HostMachineGrant 实时校验\nRelayForwardRequest /v1/capabilities| RELAY["MachineRelay / Direct Bridge"]
    RELAY -->|Outbound Long-Poll| DESK["Tauri Desktop HostBridgeWorker\n(botseat-host-bridge::messages)"]
    DESK -->|只读 SQLite| CHATDB["~/Library/Messages/chat.db\n& Attachments"]
    DESK -->|JXA CNContactStore| CONTACTS["macOS Contacts"]
    DESK -->|osascript argv| MSGAPP["macOS Messages.app"]
    UI["Desktop Frontend\nIMessageSendCard / MessagesSettings / ActivityPanel"] -->|REST / Tauri IPC| SRV
    UI -->|Tauri IPC| DESK
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core::host_bridge::messages` | `MessagesSend` / 附件校验、收件人标签与 `allowable` 判定、权限与能力扩展结构 | 原始 JSON / 参数 | 强类型验证结果或 `CoreError` |
| `botseat-core::host_bridge::machine_identity` | `HostMachineCapabilities.extensions` 读写辅助、`validate_host_bridge_path` 放行消息/通讯录桥接路径 | 方法 + 路径 / Capabilities JSONB | 白名单结果 / 规范化能力结构 |
| `botseat-core::tool_contracts` | 嵌入 8 个工具静态契约、移出 `DEFERRED_UNSUPPORTED_TOOLS`、纳入 `IMPLEMENTED_BUILTIN_TOOLS` 与 `READ_ONLY_SAFE_TOOLS` | `assets/tool_contracts.json` | 全局确定性注册表 |
| `botseat-db` (`0012_imessage_bridge.sql` + `HostMachineGrantsRepo`) | `approval_requests` 新增 `imessage_send` 类型、`host_machines.messages_send_without_asking` 与 `host_machines.messages_allowed_recipients` JSONB 列及 CRUD（保持 84 张物理表不变量） | `machine_id` / 收件人 / 设置补丁 | 白名单判定与设置视图 |
| `botseat-host-bridge::messages` | 纯 Rust `typedstream`/`bplist00` 解码、跨版本只读 `chat.db` 查询、HEIC→JPEG、零弹窗权限探测、200 上限通讯录、AppleScript `argv` 发送与 `NativeActionReceipts` 幂等 | `CapabilityDispatchRequest` / HTTP 桥接请求 | 规范 JSON 结果或明确平台/权限错误 |
| `botseat-server::host_bridge::messages_send` | 目标 Mac 选择与 `HostMachineGrant` 实时校验、附件冻结落盘（SHA-256）、审批卡片创建与重复确认、白名单自动发送、卡片状态机变更与 Activity Panel 审批闭环 | 工具调用 / 用户卡片操作 / 面板审批 | 卡片视图 / 工具回执 / 唤醒任务 |
| `botseat-worker` (`internal_tool_bridge` + `daemon_executor`) | 挂载 8 个 Tier 3 `builtin` 工具；`FetchIMessageAttachment` 图片多模态回传与非图片落入沙箱；`SendIMessage` 沙箱 `attachmentPaths` 预读取与冻结上传 | 模型工具调用 | 多模态/结构化工具输出 |
| `apps/desktop`（Tauri + React） | 宿主机开关持久化、权限检查/请求 IPC、Messages 设置面板、权限弹窗、`IMessageSendCard`、Activity Panel 审批标签 | 用户交互 / 服务端状态 | 设置生效、权限引导、审批执行 |

### 2.3 关键流程

#### 2.3.1 只读检索与附件拉取流程

1. 模型通过 `FindTools` 获取工具 Schema 后经 `CallTool("builtin", ...)` 调用 7 项读/检查工具之一。
2. Worker 转发至 `POST /api/internal/tools/call`，服务端解析所有者在线且 `messages.enabled = true` 的 Mac（或显式 `machineId`），执行 `HostMachineGrantService::assert_authorized`（任一历史授权被撤销立即拒绝）。
3. 服务端经 `forward_to_host_machine` 调用宿主机 `POST /v1/capabilities`。
4. 宿主机若非 macOS 返回 `messages_platform_unsupported`；若 macOS 且开关关闭返回 `messages_off`；否则执行只读 `chat.db` 查询 / `attributedBody` 解码 / `people` 联系人补全。
5. `FetchIMessageAttachment` 在 Worker 侧识别 `image/*` 转为多模态 `MessageImage` 返回给模型，非图片文件则写入沙箱目录并仅回传路径与元信息。

#### 2.3.2 `SendIMessage` 审批、冻结交付物与白名单流程

1. 若 `SendIMessage` 携带 `attachmentPaths` 且存在沙箱，Worker 先从沙箱读取文件字节（上限 10 个 / 总计 ≤ 25 MiB）随工具调用传至服务端。
2. 服务端调用 `validate_message_send` 与 `validate_messages_send_files`，校验并锁定目标 Mac 与 `HostMachineGrant`，随后将附件字节持久化至服务端只读资产目录（按 SHA-256 命名并记录哈希），冻结交付物。
3. 服务端按 `(bot_id, channel_id, run_id, normalized_digest)` 检查重复提交；若本轮已有活跃/已完成同内容卡片，直接返回 `duplicate: true`。
4. 若来源频道为 `group` 或 `external_dm`，卡片投递至机器人所有者 `bot_dm` 频道。
5. 查询 `is_messages_send_allowed(machine_id, allowable ? to : None)`：
   - **命中白名单**：卡片以 `sending`（`sentUnder: true`）落库，立即经宿主机 `SendIMessage` / `SendIMessageWithAttachments`（`callId = "imessage-send:<message_id>"`）执行发送并结算。
   - **未命中白名单**：卡片以 `pending` 落库，同时创建 `approval_requests(kind = 'imessage_send', status = 'pending')`，返回 `delivery: "awaiting_approval"`。
6. 用户在聊天卡片或 Activity Panel 点击 `send` / `allow` / `cancel` / `refresh`：服务端在 `pg_advisory_xact_lock(hashtext('rich-message:' || message_id))` 事务锁下完成单次认领，执行白名单更新（若 `allow`）或发送交付，按错误分类决定重开为 `pending`、结算为 `unknown` / `failed` 或 `sent` 并唤醒机器人。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7

- `botseat_core::host_bridge::messages`：纯领域契约与输入校验。
- `botseat_host_bridge::messages::{body, access, contacts, chat_db, handler}`：原生 Rust macOS 宿主机实现与可注入命令测试替身。
- `botseat_server::host_bridge::messages_send::MessagesSendService`：发送卡片生命周期、冻结附件存储、白名单与交付结算。
- `apps/desktop/src/features/chat/ChatCards.tsx`（`IMessageSendCard`）、`apps/desktop/src/features/settings/MessagesPermissionsDialog.tsx`、`CloudComputersSection.tsx`：桌面交互闭环。

### 3.2 数据结构

覆盖需求：1、2、4、5

#### 3.2.1 `HostMachineCapabilities.extensions["messages"]`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `supported` | `bool` | 是 | 宿主机是否为 macOS 并支持 Messages/Contacts | 非 macOS 固定 `false` |
| `enabled` | `bool` | 是 | 用户是否在桌面设置开启「使用信息」 | 默认 `false` |
| `permissions.fullDiskAccess` | `bool` | 是 | `chat.db` 只读可读性 | 零弹窗探测 |
| `permissions.automation` | `"granted" \| "denied" \| "notAsked" \| "unknown"` | 是 | Messages 自动化授权态 | 零弹窗探测 |
| `permissions.contacts` | `"granted" \| "denied" \| "notAsked" \| "unknown"` | 是 | 通讯录授权态 | 零弹窗探测 |

#### 3.2.2 PG17 表结构增量（`0012_imessage_bridge.sql`）

- 保持既有 84 张物理表不变量（零新增表、不破坏 Portable Archive 拓扑顺序）：
- `host_machines` 新增列：
  - `messages_send_without_asking BOOLEAN NOT NULL DEFAULT false`
  - `messages_allowed_recipients JSONB NOT NULL DEFAULT '[]'::jsonb`（元素为 `{ "recipient": string, "recipientName"?: string }`，按 `machine_id` 随宿主行原子级联删除，写操作在 `FOR UPDATE` 行锁事务中完成）
- `approval_requests.kind` CHECK 约束扩展增加 `'imessage_send'`。

### 3.3 接口契约

覆盖需求：2、4、5、6、7

#### 3.3.1 宿主机桥接路径白名单（`validate_host_bridge_path`）

在既有白名单基础上新增放行：
- `GET /v1/imessage/permissions`、`POST /v1/imessage/permissions`
- `POST /v1/imessage/chats`
- `POST /v1/imessage/items`
- `POST /v1/imessage/search`
- `POST /v1/imessage/activity`
- `POST /v1/imessage/attachment`
- `POST /v1/imessage/send`
- `POST /v1/contacts/find`
（同时 `POST /v1/capabilities` 支持全部 8 个工具与 `SendIMessageWithAttachments`。）

#### 3.3.2 服务端 REST API（同时挂载于 `/api/*` 与 `/api/v0/*`）

- `POST /api/channel-messages/{message_id}/imessage-send`
  - 请求体：`{ "action": "send" | "allow" | "cancel" | "refresh" }`
  - 响应：`{ "accepted": bool, "message": ChannelMessageView, "runId": Uuid | null }`
- `GET /api/machines/{machine_id}/messages`（及别名 `/api/server-settings/machines/{machine_id}/messages`）
  - 响应：`{ "machineId": Uuid, "messagesSupported": bool, "messagesEnabled": bool, "sendWithoutAsking": bool, "allowedRecipients": [{ "recipient": string, "recipientName": string | null }] }`
- `PATCH /api/machines/{machine_id}/messages`（及别名 `/api/server-settings/machines/{machine_id}/messages`）
  - 请求体：`{ "sendWithoutAsking"?: bool, "removeRecipient"?: string }`
  - 校验：仅当 `messages.enabled == true` 时允许将 `sendWithoutAsking` 设为 `true`，否则返回 `409 messages_off`。
- `POST /api/activity/panel/approvals/{approval_id}/(approve|reject)`
  - 对 `kind = "imessage_send"` 委托至 `MessagesSendService::mutate_send(message_id, "send" | "cancel")`。

#### 3.3.3 Tauri 桌面 IPC 命令

- `host_bridge_set_messages_enabled(enabled: bool) -> DesktopHostBridgeStatusView`
- `host_bridge_messages_permissions() -> HostMessagesPermissions`
- `host_bridge_request_messages_permission(grant: String) -> HostMessagesPermissions`

## 4. 数据与状态模型

### 4.1 数据关系

- `host_machines` 行内嵌 `messages_allowed_recipients JSONB` 数组（随 `host_machines` 删除自动级联清除，保持 84 张物理表不变量）。
- `channel_messages (type = "imessage-send")` ↔ `approval_requests (kind = "imessage_send", message_id)`（一对一关联，统一驱动聊天卡片与 Activity Panel）。

### 4.2 `imessage-send` 卡片状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending` | 等待所有者审批 | 创建非白名单卡片；或发送前因离线/关开关/缺权限回退 | 用户点击 `send` / `allow` → `sending`；点击 `cancel` → `dismissed` |
| `sending` | 已认领正在经 Mac 发送 | 白名单直发；或用户点击 `send`/`allow` | 成功 → `sent`；前置阻塞 → `pending`；明确拒绝 → `failed`；不确定/超时 >180s → `unknown` |
| `sent` | 已成功提交至 Messages.app | 宿主机返回 `submitted` | 终态 |
| `dismissed` | 用户已丢弃 | 用户点击 `cancel` 或面板拒绝 | 终态 |
| `failed` | 宿主机明确拒绝且未发出 | 参数/会话失效等确定失败 | 终态 |
| `unknown` | 发送过程发生中断结果未知 | 断连/部分发送/超过 180s 未回执 | 终态（严禁自动重发） |

## 5. 错误处理

### 5.1 错误类型

- `messages_platform_unsupported` (403)：非 macOS 宿主机尝试调用 Messages/Contacts。
- `messages_off` (409)：Mac 上已关闭「使用信息」开关。
- `env_host_machine_unauthorized` (403)：宿主机 `HostMachineGrant` 已被撤销、过期或不覆盖目标能力。
- `imessage_send_invalid` (400) / `imessage_attachments_too_large` (413)：收件人格式非法、正文与附件均空或附件超 10 个 / 25 MiB。
- `imessage_send_unavailable` (409)：卡片不存在、状态不允许操作或群聊尝试 `allow`。
- `automation_denied` / `permission_denied`：macOS 拒绝自动化（AppleScript `-1743`）、完全磁盘访问或通讯录权限。

### 5.2 处理策略

1. 读路径与权限探测绝不弹出系统弹窗，明确报告缺失的权限项。
2. 发送前置阻塞（离线、开关关、缺权限）重开卡片至 `pending`，便于用户修复后重按发送。
3. 发送不确定状态（`-1743` 以外的提交后断连或部分发送）统一落入 `unknown` 并由 `NativeActionReceipts` 记录，禁止任何层自动重发。

## 6. 正确性属性

### 6.1 属性 1：发送幂等与冻结不可变性

*对于任何* `SendIMessage` 请求，一旦附件被冻结落盘并生成卡片，后续沙箱文件变更或重复点击发送均不会改变已审核字节内容，也不会向同一 `callId` 重复发出第二条消息。

**验证需求：** 需求 4

### 6.2 属性 2：授权撤销即时阻断

*对于任何* 曾创建过 `HostMachineGrant` 且已被撤销的宿主机，下一次任意 Messages / Contacts 工具调用必然立即返回 `403 env_host_machine_unauthorized`。

**验证需求：** 需求 5

### 6.3 属性 3：前缀缓存确定性

*对于任何* 同 Compaction Epoch 内的跨轮对话，新增 8 个 Tier 3 `builtin` 工具不会导致顶层 `tools` 变更，`tools_sha` 与 `system_sha` 保持字节级恒定。

**验证需求：** 需求 5、非功能需求 2

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`MessagesSend` / 附件 / 收件人 / `validate_host_bridge_path` / `HostMachineCapabilities` 扩展 / `ToolContractRegistry` 契约与非延迟断言。
- `botseat-host-bridge`：`typedstream` 与 `bplist00` `attributedBody` 解码、跨旧版/新版 `chat.db` Schema 查询、Tapback 增删折叠、HEIC/附件路径越界拦截、`FindContacts` 200 上限与 E.164 归一化、非 macOS 明确报错、`SendIMessage` 幂等回执与 `-1743` 检测。

### 7.2 集成测试（一次性临时 PG17 容器 `bash scripts/test-db.sh`）

- 服务端路由 Parity 守卫（`spec004_2_tools_and_scheduling`）与前缀稳定性（`spec004_2_prefix_and_parity`）。
- 新增 `spec013_2_imessage_and_contacts_pg.rs`：覆盖 8 个工具端到端转发、冻结附件校验、重复确认、群聊路由至所有者 `bot_dm`、单联系人/全局白名单与开关翻转清空、`HostMachineGrant` 撤销即时阻断、非 macOS 报错、Activity Panel `imessage_send` 审批投影与执行。

### 7.3 前端与实机端到端测试

- `apps/desktop`：`npx tsc --noEmit` 与 Vitest（`IMessageSendCard` 状态机与 `MessagesSettings` / 权限弹窗交互测试）。
- 本机 macOS 实机验证：不弹窗权限探测、只读 `chat.db` 或隔离临时 `chat.db` 实测、桌面端构建/命令链路校验，任何受限于系统 TCC 权限或未登录 Messages 账号的项目如实标记为 `BLOCKED`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.1、§3.1 | `botseat-host-bridge` `attributedBody` & 多版本 `chat.db` 单测 + 实机测试 |
| `requirements.md` 需求 2 | `design.md` §3.2.1、§3.3.3 | `MessagesAccess` 零弹窗单测 + 本机实测 |
| `requirements.md` 需求 3 | `design.md` §3.1、§3.3.1 | `FindContacts` 200 截断与归一化单测 |
| `requirements.md` 需求 4 | `design.md` §2.3.2、§4.2、§6.1 | `spec013_2_imessage_and_contacts_pg` PG17 集成测试 |
| `requirements.md` 需求 5 | `design.md` §3.2、§3.3、§6.2、§6.3 | `botseat-core` 单测 + Parity/前缀 PG17 测试 + 撤销集成测试 |
| `requirements.md` 需求 6 | `design.md` §3.3.2 | `spec013_2_imessage_and_contacts_pg` Activity Panel 测试 |
| `requirements.md` 需求 7 | `design.md` §3.3.3、§4.2 | `apps/desktop` `tsc --noEmit` + Vitest 卡片/设置测试 |

## 8. 风险与待确认项

### 8.1 风险

- 本机开发/CI 环境可能未授予 Full Disk Access / Contacts / Messages Automation 权限或未登录 Apple Messages 账号，导致部分真机端到端链路处于 `BLOCKED` 状态（必须如实记录，绝不伪造通过）。
- `crates/botseat-server/src/plugins/lifecycle.rs` 当前存在其他并行 Agent 负责修复的编译问题（本 Spec 严禁修改该文件）；运行服务端测试时需关注其对测试目标的影响并在汇报中如实说明。

### 8.2 待确认项（Open Decisions）

1. **新消息到达自动唤醒机器人（New-Message Wake / Inbound Push Watch）**：
   - **背景**：是否需要监听 macOS `chat.db` WAL/文件变更，在收到新短信/iMessage 时自动向指定机器人推送事件并唤醒一轮对话？
   - **当前决策**：**暂不实现（保留为待决问题）**。原因包括：持续轮询/监听 `chat.db` 涉及隐私范围界定（哪些联系人/群聊可触发自动唤醒）、防死循环（避免机器人回复或群聊高频消息触发雪崩唤醒）、以及与定时 Routine / 主动触发策略的统一治理。待产品确认准入白名单与防风暴规则后再另立子 Spec 评估实施。

### 8.3 `FrozenToolPlan.has_messages` 仅基于 DB 持久化能力冻结（非瞬时在线态）

- **决策**：Worker 在 Compaction Epoch 冻结 `FrozenToolPlan.has_messages` 时，仅校验个人空间下是否存在已启用 Messages 能力的桌面宿主机记录（`host_machines.enabled = true` 且 `capabilities->'extensions'->'messages'` 中 `supported = true` 且 `enabled = true`），**刻意不耦合瞬时 relay 在线心跳窗口**。
- **理由**：防止 Mac 短暂休眠、Wi-Fi 抖动或 relay 重连导致跨 Epoch 工具集抖动和前缀缓存失效；实际调用时的在线检查与 `HostMachineGrant` 实时鉴权仍由服务端 `select_and_authorize_messages_machine` 权威把关（离线时明确返回 `messages_machine_offline`）。

### 8.4 与 `main` 及并行分支合并说明

- 干跑 `git merge-tree` 对比 `main`（`f525de5`）零冲突（包括与 Spec 010.4 共享的 6 个文件：`subagent/dispatch.rs`、`activity/panel.rs`、`internal_tools.rs`、`daemon_executor.rs`、`internal_tool_bridge.rs`、`relay.rs`）。
- 已知并行分支文件交集（合并时需关注自动合并结果）：
  - `spec/010.7-signal`：`crates/botseat-db/src/archive/mod.rs`
  - `spec/010.8-slack`：`apps/desktop/src/lib/{api-client,types}.ts`、`crates/botseat-db/src/archive/mod.rs`、`crates/botseat-worker/src/spec005/daemon_executor.rs`、`crates/botseat-worker/src/turn_worker.rs`
  - `spec/012-remaining`：`apps/desktop/src-tauri/src/lib.rs`、`apps/desktop/src/features/chat/ChatView.tsx`、`apps/desktop/src/lib/host-bridge.ts`
