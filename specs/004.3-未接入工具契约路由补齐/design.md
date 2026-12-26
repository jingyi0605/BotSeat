# 设计文档 - 未接入工具契约路由补齐

状态：Done

## 1. 概述

### 1.1 目标

- 补齐 7 个已有契约但未接入的工具（`UninstallMcpServer`、`RenameMcpAccount`、`RemoveMcpAccount`、`SetMcpInstructions`、`UploadFile`、`DownloadFile`、`RemapUserFormTargets`）的完整暴露与执行链路。
- 严格遵循 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`：默认 Tier 3、单一真源 `ToolContractRegistry::global()`、同 Epoch 零前缀漂移、子代理与全局停用双重门控。
- 复用 BotSeat 现有 Spec 010 插件连接仓储、Spec 017 存储抽象（`StorageProvider` + `StorageBotGrant`）与 Spec 005 用户表单卡片机制，不新增数据库迁移。

### 1.2 覆盖需求

- `requirements.md` 需求 1：MCP 服务器卸载、账号重命名/移除与连接自定义说明（4 个工具）
- `requirements.md` 需求 2：存储/网盘双向文件传输（`UploadFile`、`DownloadFile`）
- `requirements.md` 需求 3：用户表单目标重定位（`RemapUserFormTargets`）
- `requirements.md` 需求 4：SSoT、前缀冻结、子代理隔离与 Spec 005.3 停用兼容

### 1.3 技术约束

- 后端：Rust workspace（`botseat-core`、`botseat-server`、`botseat-worker`），Axum HTTP，SQLx + PG17。
- 认证授权：内部工具调用与二进制流式传输统一受 `BOTSEAT_CONTROL_TOKEN` 保护；存储访问执行 Spec 017 默认拒绝 + `StorageBotGrant`。
- 并发开发约束：最小化触碰其他 Agent 负责的共享文件（`runtime_bridge.rs`、`daemon_executor.rs`、`spec005/mod.rs`），严禁整文件覆盖。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    Core["botseat-core\nToolContractRegistry + FrozenToolPlan\n+ user_forms validator + subagent dispatch"]
    Worker["botseat-worker\ninternal_tool_bridge + daemon_executor\n+ runtime_bridge (Tier 3 catalog & sandbox I/O)"]
    Server["botseat-server\nPOST /api/internal/tools/call\nPOST /api/internal/connector-transfer"]
    Storage["Spec 017 StorageProvider\n(GoogleDrive / WebDAV / OneDrive / S3 / ...)"]
    PG["PostgreSQL 17\nplugin_connections / plugin_installations\nplugin_storage_bot_grants / channel_messages"]

    Core --> Worker
    Core --> Server
    Worker -- "Tier 3 FindTools + CallTool\nJSON / Binary Stream" --> Server
    Server --> PG
    Server --> Storage
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/tool_contracts.rs` | 注册 7 个工具至 `IMPLEMENTED_BUILTIN_TOOLS`；扩展 `FrozenToolPlan` 文件传输能力标记；定义 `CONNECTOR_TRANSFER_MAX_BYTES` | 静态资产 `tool_contracts.json` | 权威契约、冻结计划、体积上限常量 |
| `crates/botseat-core/src/chat/user_forms.rs` | 扩展 `validate_user_form_remap` 支持 `{ targets: [{ fieldId, target: { kind, value } }] }` 与旧格式兼容，严格拒绝明文值 | 工具参数 JSON | 校验后的 `Vec<UserFormTargetRemap>` |
| `crates/botseat-server/src/spec005/connector_transfer.rs` | 统一实现 `UploadFile` / `DownloadFile` 连接解析、权限校验、流式读写、Google Docs 导出、结果格式化及 `/api/internal/connector-transfer` 路由 | JSON 请求或流式二进制体 + `X-BotSeat-Transfer` 头 | 上传 JSON 回执或下载二进制流 + `X-BotSeat-Transfer-Result` 头 |
| `crates/botseat-server/src/spec005/internal_tools.rs` | 分发 `UninstallMcpServer`、`RenameMcpAccount`、`RemoveMcpAccount`、`SetMcpInstructions`、`UploadFile`、`DownloadFile`、`RemapUserFormTargets`，并在 `GetMcpServerStatus` 返回 `instructions` | `InternalToolCallRequest` | 标准化 JSON 工具响应 |
| `crates/botseat-worker/src/spec005/internal_tool_bridge.rs` | Tier 3 `builtin` 条件挂载（`UploadFile`/`DownloadFile` 仅在 Epoch 具备对应能力时暴露）；渲染 `<namespace ... namespaceUseInstructions="..." />`；封装流式 `connector-transfer` HTTP 客户端 | `InternalToolTurnContext`、`FrozenToolPlan`、`CatalogNamespaceSummary` | `InternalToolPlan`、`<dynamic_tool_catalog>`、HTTP 传输结果 |
| `crates/botseat-worker/src/plugins/runtime_bridge.rs` | 透出各插件连接自定义 `instructions` 与机器人存储文件传输能力（`can_upload` / `can_download`） | PG17 `plugin_connections` 与 `plugin_storage_bot_grants` | `PluginDynamicNamespace`（含 `instructions`）与传输能力布尔值 |
| `crates/botseat-worker/src/spec005/daemon_executor.rs` | Epoch 初始化时冻结文件传输能力；执行沙箱态 `UploadFile`/`DownloadFile` 与 `/workspace` 字节桥接 | `BotTurnRequest`、活跃 `SandboxExecutionDriver` | 冻结前缀与沙箱文件传输结果 |

### 2.3 关键流程

#### 2.3.1 MCP 连接说明注入与前缀冻结流程

1. 机器人调用 `SetMcpInstructions(server_id, instructions)` -> Server 校验归属后写入 `plugin_connections.config["instructions"]`（空串清除）并触发 `wakeup`。
2. 当前 Compaction Epoch 内后续轮次继续复用 `context_sessions.prompt_snapshot.prefixFreeze.userInfo`，因此 Layer 0 顶层 `tools` 与 Layer 1 `system_prompt` 保持 100% 字节恒定（`tools_sha`、`system_sha` 零漂移）。
3. 当进入下一 Compaction Epoch 时，Worker 重新调用 `dynamic_plugin_namespaces` 收集 `conn.config["instructions"]` 并渲染至 `<namespace name="..." tools="..." namespaceUseInstructions="..." source="mcp" />` 冻结入新 Epoch 的 Layer 1。

#### 2.3.2 沙箱 ↔ 存储连接文件双向传输流程

1. Epoch 开始时，`daemon_executor` 查询机器人已授权且 `ready` 的存储连接，判定 `has_file_upload`（存在 `Write` 授权且 `caps.writable`）与 `has_file_download`（存在 `Read` 授权），写入 `FrozenToolPlan`。
2. `build_internal_tool_plan_with_frozen` 据此决定是否在 Tier 3 `builtin` 中包含 `UploadFile` / `DownloadFile`（受 `disabled_tool_identifiers` 过滤）。
3. **UploadFile**：Worker 校验 `sourcePath` 位于 `/workspace` 或代理目录并读取原始字节（≤ 64 MiB）-> POST 流式字节至 `/api/internal/connector-transfer` -> Server 校验控制令牌、禁用表、子代理策略、连接归属与 Spec 017 `StorageBotGrant` -> 调用 `StorageProvider::write_file`（处理 `path`/`folderId`/`name`/`overwrite`/`convertToGoogleFormat`）-> 返回结构化摘要。
4. **DownloadFile**：Worker POST 请求头至 `/api/internal/connector-transfer` -> Server 校验权限并通过 `StorageProvider::fetch_file` 流式拉取（Google Docs/Sheets/Slides 自动导出为 Office 格式，校验 ≤ 64 MiB）-> 流式响应原始字节与 `X-BotSeat-Transfer-Result` 元数据头 -> Worker 写入 `/workspace/...` 或 `/workspace/downloads/<fileName>` -> 返回摘要文本，原字节不进入对话消息。

#### 2.3.3 表单目标重定位流程

1. 用户提交 `RequestUserForm` 卡片后，表单卡片 `metadata.userFormReceipt` 记录允许列表状态（含 `held`/`pending` 字段，绝无用户明文值）。
2. 机器人调用 `RemapUserFormTargets({ targets: [{ fieldId, target: { kind, value } }] })` -> Server 经 `validate_user_form_remap` 严格校验结构并拒绝任何值字段。
3. Server 查询该机器人最新的 `user-form` 消息：若无暂存字段返回 `no_hold`；若存在未知字段返回 `unknown_fields`；若命中暂存字段则仅记录新目标定位器与消费后的回执（未包含的暂存字段置为 `dropped`），并写 `channel.message.updated` 事件。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `botseat_core::tool_contracts::FrozenToolPlan` & `IMPLEMENTED_BUILTIN_TOOLS`
- `botseat_core::chat::user_forms::validate_user_form_remap`
- `botseat_server::spec005::connector_transfer`
- `botseat_server::spec005::internal_tools`（7 个匹配分支 + `GetMcpServerStatus` 扩展）
- `botseat_worker::spec005::internal_tool_bridge`

### 3.2 数据结构

覆盖需求：1、2、3、4

#### 3.2.1 `FrozenToolPlan` 新增字段

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `has_file_upload` | `bool` | 否（默认 `false`） | 本 Epoch 是否具备可上传文件的存储连接 | `#[serde(default)]`，同 Epoch 冻结 |
| `has_file_download` | `bool` | 否（默认 `false`） | 本 Epoch 是否具备可下载文件的存储连接 | `#[serde(default)]`，同 Epoch 冻结 |

#### 3.2.2 `UserFormTargetRemap` 与 `UserFormTargetLocator`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `field_id` | `String` | 是 | 目标表单字段 ID | 1..=64 字符，同批去重 |
| `target` | `String` | 是 | 规范化定位字符串（如 `ref:e12` / `selector:#otp` / `label:Code` 或旧 `#otp`） | 非空 |
| `target_kind` | `Option<UserFormTargetKind>` | 否 | `ref` / `selector` / `label` | 契约格式必填 |

#### 3.2.3 `CatalogNamespaceSummary` 新增字段

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `instructions` | `Option<String>` | 否 | 该 MCP/插件连接的自定义指令 | 非空时 XML 属性转义渲染为 `namespaceUseInstructions` |

### 3.3 接口契约

覆盖需求：1、2、3、4

#### 3.3.1 `POST /api/internal/tools/call` 新增 7 个工具分支

- 类型：HTTP JSON（`Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`）
- 路由：`POST /api/internal/tools/call`
- 分支：
  - `UninstallMcpServer`：入参 `{ server_id }`；仅允许卸载自定义 MCP（`mcp:*` / `custom-mcp-*` / `manifest.kind == "custom_mcp"`）；非自定义返回 `409 marketplace_plugin_required`；企业空间返回 `403 enterprise_plugin_policy`。
  - `RenameMcpAccount`：入参 `{ server_id, account_label, new_account_label }`；账号标签规范化去引号转小写；重名返回 `409 connection_alias_exists`。
  - `RemoveMcpAccount`：入参 `{ server_id, account_label }`；多账号时删除单行，单账号时清空凭据并重置为 `default` + `needs_auth`（`reset: true`）。
  - `SetMcpInstructions`：入参 `{ server_id, instructions }`（可选 `account_label`）；更新 `config.instructions`（空串清除）。
  - `UploadFile`：入参 `{ connection, sourcePath, destination?, contentBase64? }`；执行连接解析、Spec 017 写授权与 `StorageProvider::write_file`。
  - `DownloadFile`：入参 `{ connection, source: { fileId? | path? }, destination? }`；执行连接解析、Spec 017 读授权与 `StorageProvider::fetch_file`。
  - `RemapUserFormTargets`：入参 `{ targets: [{ fieldId, target: { kind, value } }] }`（兼容 `remaps`）；执行无明文校验与暂存消费。

#### 3.3.2 `POST /api/internal/connector-transfer`

- 类型：HTTP 二进制流式接口（`Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`，`DefaultBodyLimit::max(64 MiB)`）
- 请求头：`X-BotSeat-Transfer: <base64url(JSON)>`（含 `botId`、`runId`、`channelId`、`runOrigin`、`isSubagent`、`subagentType`、`tool: "UploadFile"|"DownloadFile"`、`arguments`）
- 请求体：`UploadFile` 时为原始文件字节流；`DownloadFile` 时为空。
- 响应：
  - `UploadFile`：JSON `{ ok, outcome, result }`。
  - `DownloadFile` 成功：`Content-Type: application/octet-stream` 原始字节流 + `X-BotSeat-Transfer-Result: <base64url(JSON 元数据)>`；失败返回 JSON `{ ok: false, outcome }`。

## 4. 数据与状态模型

### 4.1 数据关系

- 复用 `plugin_installations`（安装记录）与 `plugin_connections`（账号连接，`account_label`、`status`、`config.instructions`、`secrets_enc`）。
- 复用 `plugin_storage_bot_grants`（机器人存储权限：`permissions`、`allowed_scopes`）。
- 复用 `channel_messages.metadata`（`userForm`、`userFormReceipt`、`userFormRemappedTargets`、`userFormRemappedAt`）。
- 复用 `context_sessions.prompt_snapshot.prefixFreeze.toolPlan` 持久化 `hasFileUpload` / `hasFileDownload`。

### 4.2 状态流转

| 对象 | 状态流转 | 触发条件 |
| --- | --- | --- |
| `plugin_connections`（多账号） | `ready`/`needs_auth` -> 删除行 | `RemoveMcpAccount` 且同服务器账号数 > 1 |
| `plugin_connections`（末账号） | 任意 -> `needs_auth`（`account_label="default"`, `secrets_enc=NULL`） | `RemoveMcpAccount` 且同服务器账号数 == 1 |
| `user-form` 卡片 hold | 存在 `held`/`pending` 字段 -> remapped / 其余字段 `dropped` | 首次合法 `RemapUserFormTargets` 消费后，后续再次调用返回 `no_hold` |

## 5. 错误处理

### 5.1 错误类型

- `marketplace_plugin_required`（409）：试图用 `UninstallMcpServer` 卸载市场/内置插件。
- `connection_not_found`（404）/ `account_not_found`（404）/ `account_ambiguous`（409）/ `connection_alias_exists`（409）：MCP 连接与账号解析冲突。
- `enterprise_plugin_policy`（403）：企业空间禁止卸载自定义 MCP。
- `tool_disabled`（403）/ `subagent_tool_forbidden`（拒绝）：全局停用与子代理隔离门控。
- `UploadFile` / `DownloadFile` 结构化 outcome：`unknown_connection`、`ambiguous_connection`、`needs_auth`、`too_large`、`invalid_destination`、`not_found`、`rejected`、`unavailable`。
- `user_form_invalid`（400）：`RemapUserFormTargets` 携带明文值或非法定位器。

### 5.2 处理策略

1. 所有参数校验先于外部网络/存储 I/O 执行，快速失败且给出模型可理解的修复提示。
2. 所有文件传输在读/写两端均执行 64 MiB 字节上限，超限立即中止流并返回 `too_large`。
3. 严禁将连接密钥、OAuth Token 或表单明文写入日志、事件或模型回包。

## 6. 正确性属性

### 6.1 属性 1：零空路由与单一真源

*对于任意* 列入 `IMPLEMENTED_BUILTIN_TOOLS` 的非 Worker 独占内置工具，调用 `POST /api/internal/tools/call` 都不得返回 `404 tool_not_found`，且其 Schema 与 `assets/tool_contracts.json` 字节一致。

**验证需求：** 需求 4

### 6.2 属性 2：同 Epoch 前缀零漂移

*对于任意* 同一 `compaction_epoch` 内的多轮对话，即使中途调用 `SetMcpInstructions` 修改连接说明或变更存储连接状态，发往 LLM 的 `tools_sha` 与 `system_sha` 均保持完全一致；递增 Epoch 后新配置生效。

**验证需求：** 需求 1、需求 2、需求 4

### 6.3 属性 3：表单重映射零明文泄漏

*对于任意* `RemapUserFormTargets` 请求，携带任何值字段均被拒绝，且持久化后的 `channel_messages.metadata` 与响应 JSON 仅包含定位器与允许列表状态。

**验证需求：** 需求 3

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`tool_contracts`（7 工具存在性、FrozenToolPlan 兼容反序列化）、`user_forms`（新旧格式校验与明文拦截）、`subagent::dispatch`（7 工具子代理限制）。
- `botseat-worker`：`internal_tool_bridge`（Tier 3 挂载、`UploadFile`/`DownloadFile` 条件暴露、`namespaceUseInstructions` 渲染、`disabled_tools` 过滤）。

### 7.2 集成测试（临时 PG17）

- `crates/botseat-server/tests/spec004_2_tools_and_scheduling.rs`：自动覆盖新增 7 工具的零 404 Parity 守卫。
- `crates/botseat-server/tests/spec004_3_missing_tool_routes.rs`：覆盖 7 工具全部正常路径、异常边界、企业隔离、子代理拦截、真实本地 WebDAV 上传/下载与 Google Drive 导出 mock。
- `crates/botseat-worker/tests/spec004_3_tool_exposure_and_prefix.rs`：覆盖同 Epoch `SetMcpInstructions` 前缀冻结 + 下一 Epoch 生效、以及 `UploadFile`/`DownloadFile` 按连接能力暴露。

### 7.3 真实环境业务验收

- 启动真实 `botseat-daemon` 连接一次性临时 PG17 + 本地测试 HTTP MCP Server + 本地 WebDAV 存储服务，通过真实 Worker 内部 HTTP 路径逐一实测 7 个工具，记录命令与响应证据至 `docs/20261226-未接入工具契约路由补齐实机验收记录.md`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.1、§3.3.1、§4.2 | `spec004_3_missing_tool_routes` + `spec004_3_tool_exposure_and_prefix` + 实机验收 |
| `requirements.md` 需求 2 | `design.md` §2.3.2、§3.2.1、§3.3.2 | `spec004_3_missing_tool_routes`（含本地 WebDAV + Google Docs 导出）+ 实机验收 |
| `requirements.md` 需求 3 | `design.md` §2.3.3、§3.2.2、§3.3.1 | `botseat-core` 单测 + `spec004_3_missing_tool_routes` + 实机验收 |
| `requirements.md` 需求 4 | `design.md` §3.1、§6.1、§6.2 | `spec004_2_tools_and_scheduling` + `spec004_2_prefix_and_parity` + `spec004_3_*` |

## 8. 风险与待确认项

### 8.1 风险

- 并行 Agent 同时编辑 `runtime_bridge.rs` 与 `daemon_executor.rs`：每次修改前重新读取目标文件，仅做最小局部增量修改，并在最终报告显式标注。
- 64 MiB 传输测试内存控制：大体积超限测试采用流式或精确边界大小，遵循 `heavy.sh` 串行门禁。
