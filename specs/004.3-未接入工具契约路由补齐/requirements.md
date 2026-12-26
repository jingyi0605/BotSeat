# 需求文档 - 未接入工具契约路由补齐

状态：Done

## 简介

在 Spec 004.2 完成单一真源工具契约导出与三级静态分层架构后，`crates/botseat-core/assets/tool_contracts.json` 中仍有 7 个已同步的内置工具契约（`UninstallMcpServer`、`RenameMcpAccount`、`RemoveMcpAccount`、`SetMcpInstructions`、`UploadFile`、`DownloadFile`、`RemapUserFormTargets`）仅出现在子代理禁用清单 `crates/botseat-core/src/subagent/dispatch.rs` 中，既未加入 `IMPLEMENTED_BUILTIN_TOOLS`，也未在 Worker 目录中暴露，更无 Server 执行路由。

本子规格（Spec 004.3）补齐这 7 个工具从核心契约注册、Worker Tier 3 目录按条件暴露、到 Server/Worker 真实执行的完整链路，消除“有契约无路由”的缺口，同时严格遵守 Spec 004.2 的 KV Prefix Cache 冻结不变量与 Spec 005.3 的全局停用过滤规则。

## 术语表

- **System**：BotSeat Rust 重写后端（`botseat-core`、`botseat-server`、`botseat-worker`、`botseat-daemon`）。
- **Compaction Epoch**：`context_sessions.compaction_epoch`，同一 Epoch 内 Layer 0 顶层 `tools` 与 Layer 1 冻结上下文（含 `<dynamic_tool_catalog>`）保持字节恒定。
- **Tier 3 动态工具**：仅在 Layer 1 `<dynamic_tool_catalog>` 中以紧凑索引列出，通过 `FindTools` 获取 Schema 并由 `CallTool` 调用的内置或外部工具。
- **文件传输连接**：Spec 017 中机器人已获授权且处于 `ready` 状态的存储/网盘连接（具备读/写能力）。
- **Held Form Fields**：用户提交 `RequestUserForm` 表单后，宿主机/浏览器因目标定位失效而暂存（未入库明文）等待 `RemapUserFormTargets` 重新定位的表单字段。

## 范围说明

### In Scope

- 将 7 个工具全部纳入 `botseat-core` `IMPLEMENTED_BUILTIN_TOOLS` 权威清单（均归属 Tier 3 `builtin` 命名空间），零手写重复 Schema。
- 实现 4 个 MCP 服务器与多账号管理工具：`UninstallMcpServer`、`RenameMcpAccount`、`RemoveMcpAccount`、`SetMcpInstructions`，并支持每连接自定义 `instructions` 在下一 Epoch 注入 `<dynamic_tool_catalog>` 及在 `GetMcpServerStatus` 中展示。
- 实现 2 个存储文件传输工具：`UploadFile`、`DownloadFile`，仅在机器人本 Epoch 具备对应文件传输能力连接时暴露；支持 `/api/internal/tools/call` 与二进制流式 `/api/internal/connector-transfer` 双路径，复用 Spec 017 `StorageProvider` 与 `StorageBotGrant` 权限检查，支持 Google Docs/Sheets/Slides 自动导出与 `CONNECTOR_TRANSFER_MAX_BYTES`（64 MiB）上限。
- 补齐 `RemapUserFormTargets` 校验器（兼容 `tool_contracts.json` 的 `targets: [{ fieldId, target: { kind, value } }]` 契约及旧 `remaps` 形状）与服务端路由，严格禁止任何用户字段明文值传入或落盘。
- 保持 `crates/botseat-core/src/subagent/dispatch.rs` 子代理隔离清单与 Spec 005.3 全局工具停用过滤逻辑一致。
- 补齐 Parity 测试、跨轮前缀稳定性 PG17 回归测试及真实守护进程业务验收文档。

### Out of Scope

- 不修改移动端（`apps/mobile/**`、`crates/botseat-mobile-ffi/**`）及 Spec 014。
- 不引入新的数据库表迁移（复用现有 `plugin_connections`、`plugin_installations`、`plugin_storage_bot_grants`、`channel_messages`、`context_sessions` 结构）。
- 不新增前端 UI 页面（仅通过现有事件流与工具协议协作）。

## 需求

### 需求 1：自定义 MCP 服务器卸载与多账号生命周期管理（4 个工具）

**用户故事：** 作为使用 BotSeat 机器人的用户，我希望机器人能够根据我的指令安全卸载自定义 MCP 服务器、重命名或移除单个 MCP 账号，并保存/清除每个连接器的自定义使用说明，以便管理多账号外部集成而无需手动操作数据库。

#### 验收标准

1. WHEN 机器人调用 `UninstallMcpServer(server_id)` 且目标为通过 `AddMcpServer` 或自定义 MCP 导入安装的服务器 THEN System SHALL 清理该服务器的所有连接租约/通知/凭据审批并卸载该安装与连接，返回 `ok: true` 及已删除账号数量；WHEN 目标来自插件市场或内置非自定义插件 THEN System SHALL 拒绝并返回 `409 marketplace_plugin_required`，引导改用 `UninstallPlugin`；WHEN 处于企业空间 THEN System SHALL 返回 `403 enterprise_plugin_policy`。
2. WHEN 机器人调用 `RenameMcpAccount(server_id, account_label, new_account_label)` THEN System SHALL 规范化账号标签（支持原样接受 `account="..."` 或带引号形式），校验同一服务器下无重名冲突（冲突返回 `409 connection_alias_exists`），更新 `plugin_connections.account_label` 并唤醒事件流。
3. WHEN 机器人调用 `RemoveMcpAccount(server_id, account_label)` THEN System SHALL 仅移除目标账号并撤销其凭据与租约：若该服务器存在其他账号，则删除目标连接行并保留其余账号；若为最后一个账号，则保留服务器连接槽位、清空加密凭据并重置为 `account_label = "default"` 与 `needs_auth` 状态（返回 `removed: true, reset: true`）。
4. WHEN 机器人调用 `SetMcpInstructions(server_id, instructions)` THEN System SHALL 将去除首尾空白后的说明持久化至 `plugin_connections.config["instructions"]`（传空字符串时清除自定义说明），且后续 `GetMcpServerStatus` 返回该连接的 `instructions` 字段；同时在 Worker 侧，自定义说明渲染至 `<dynamic_tool_catalog>` 命名空间属性 `namespaceUseInstructions`，且严格遵守前缀冻结规则——同 Epoch 内不改动 Layer 0/1 冻结前缀，于下一 Epoch 生效。

### 需求 2：存储与网盘文件双向传输（`UploadFile`、`DownloadFile`）

**用户故事：** 作为授权了网盘/WebDAV/云存储给机器人的用户，我希望机器人能够直接把沙箱 `/workspace` 中的文件上传到我的网盘，或把网盘文件下载到 `/workspace`，而无需把文件内容粘贴进对话上下文。

#### 验收标准

1. WHEN 机器人进入新 Compaction Epoch 构建工具计划时 THEN System SHALL 基于机器人当前已授权且 `ready` 的 Spec 017 存储连接能力（读/写权限）决定本 Epoch 的 `FrozenToolPlan.has_file_upload` 与 `FrozenToolPlan.has_file_download`：仅当具备写能力连接时在 Tier 3 `builtin` 暴露 `UploadFile`，仅当具备读能力连接时在 Tier 3 `builtin` 暴露 `DownloadFile`；同 Epoch 内不得因连接瞬时波动改写冻结计划。
2. WHEN 机器人调用 `UploadFile` THEN System SHALL 校验目标连接解析（支持 `connectionId`、`plugin_key`、`plugin_key@account`、服务短名；多账号歧义返回 `ambiguous_connection`，无可用连接返回 `unknown_connection`，未认证返回 `needs_auth`）、校验 Spec 017 `StorageBotGrant` 写权限与目录范围、校验文件体积不超过 `CONNECTOR_TRANSFER_MAX_BYTES`（64 MiB），并将文件字节经由 `StorageProvider::write_file` 写入目标存储，返回包含 `id`/`name`/`mimeType`/`sizeBytes`/`webUrl` 的结构化结果。
3. WHEN 机器人调用 `DownloadFile` THEN System SHALL 校验目标连接与 Spec 017 `StorageBotGrant` 读权限与目录范围，通过 `StorageProvider::fetch_file` 流式拉取文件（Google Docs/Sheets/Slides/Drawing 自动导出为 `.docx`/`.xlsx`/`.pptx`/`.png`，并校验 `CONNECTOR_TRANSFER_MAX_BYTES` 上限），在 Worker 沙箱路径写入 `/workspace` 指定目标或默认 `/workspace/downloads/<fileName>`，且绝不将文件原始字节注入对话历史。
4. WHEN Worker 持有活跃沙箱执行 `UploadFile` 或 `DownloadFile` THEN System SHALL 通过专用二进制流式内部端点 `POST /api/internal/connector-transfer`（受 `BOTSEAT_CONTROL_TOKEN` 保护）传输原始字节以绕过 JSON 体积限制；当通过 `POST /api/internal/tools/call` 直接调用时也须完整可执行（零 `404 tool_not_found`）。

### 需求 3：用户表单目标重定位（`RemapUserFormTargets`）

**用户故事：** 作为在页面表单填写过程中遇到页面元素变化的机器人，我希望在 `RequestUserForm` 回执提示字段处于 `held` 状态时，仅通过提供新的页面定位器重试填写，而不再次打扰用户且绝不接触用户填写的明文值。

#### 验收标准

1. WHEN 机器人调用 `RemapUserFormTargets` 且传入契约格式 `{ "targets": [{ "fieldId": "...", "target": { "kind": "ref"|"selector"|"label", "value": "..." } }] }` THEN `botseat-core` 校验器 SHALL 通过校验并兼容既有 `{ "remaps": [...] }` 格式；WHEN 任意条目携带 `value`/`values`/`secret`/`password`/`plaintext` 或未知字段、重复 `fieldId`、或超出 1..=8 条限制 THEN System SHALL 拒绝并返回明确校验错误。
2. WHEN 机器人当前没有处于 `held`/`pending` 状态的表单字段 THEN `RemapUserFormTargets` SHALL 返回 `kind: "no_hold"` 且不修改任何记录；WHEN 传入的 `fieldId` 不在当前暂存字段集合中 THEN System SHALL 返回 `kind: "unknown_fields"` 及 `unknownFieldIds`/`heldFieldIds`。
3. WHEN 机器人传入合法的暂存字段重映射目标 THEN System SHALL 仅持久化目标定位器与允许列表回执状态（未列出的暂存字段标记为 `dropped`，并消费本次 hold 使其不可重复重放），发出 `channel.message.updated` 事件，且数据库、事件、日志与响应中严禁出现任何用户明文值。

### 需求 4：单一真源、前缀缓存稳定、子代理隔离与全局停用兼容

**用户故事：** 作为平台维护者，我希望新增的 7 个工具完全融入既有三级工具体系、子代理权限体系与全局工具停用体系，不引入缓存击穿或权限绕过。

#### 验收标准

1. WHEN 静态与服务端 Parity 测试运行时 THEN `IMPLEMENTED_BUILTIN_TOOLS` SHALL 包含全部 7 个工具，且所有 7 个工具的 Schema 唯一来自 `ToolContractRegistry::global()`，服务端 `POST /api/internal/tools/call` 零 `404 tool_not_found`。
2. WHEN 同一 Compaction Epoch 内执行 `SetMcpInstructions` 或存储连接变更后继续下一轮对话 THEN 发往 LLM 的 `tools_sha` 与 `system_sha` SHALL 保持 100% 字节一致；当进入新 Epoch 后，新说明与文件传输工具可见性 SHALL 生效。
3. WHEN 子代理调用任意受限工具（5 个 parent-only 工具对全部子代理禁用；`UploadFile`/`DownloadFile` 对 `computerUse`/`videoReview`/`watchVideo` 禁用）或管理员在 Spec 005.3 全局停用任一工具 THEN Worker 目录过滤与 Server 入口校验 SHALL 双重拦截。

## 非功能需求

### 非功能需求 1：性能与体积上限

1. `UploadFile`/`DownloadFile` 严格限制单文件不超过 `CONNECTOR_TRANSFER_MAX_BYTES`（64 MiB），二进制流式传输接口 `POST /api/internal/connector-transfer` 不经过 Base64 膨胀。

### 非功能需求 2：可靠性与向后兼容

1. `FrozenToolPlan` 新增字段全部使用 `#[serde(default)]`，保证既有 PG17 `context_sessions.prompt_snapshot` 反序列化 100% 兼容。
2. 所有工具映射使用 `BTreeMap`/`BTreeSet` 或确定性排序，杜绝 `HashMap` 迭代顺序漂移导致缓存失效。

### 非功能需求 3：可维护性

1. 文件传输核心逻辑独立封装在 `crates/botseat-server/src/spec005/connector_transfer.rs`，避免 `internal_tools.rs` 膨胀；所有变更通过 `cargo fmt --check`、`cargo clippy`、PG17 回归测试及实机验收。

## 成功定义

- 7 个工具全部具备 SSoT 契约注册、Worker Tier 3 按条件暴露与 Server/Worker 真实路由。
- `spec004_2_tools_and_scheduling`、`spec004_2_prefix_and_parity` 及新增 `spec004_3_*` PG17 集成测试全部通过。
- 真实 `botseat-daemon` + 临时 PG17 + 本地测试 MCP Server + 本地 WebDAV 存储后端的 7 工具全链路验收通过并归档至 `docs/`。
