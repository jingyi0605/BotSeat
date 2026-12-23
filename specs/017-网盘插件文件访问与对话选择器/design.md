# 设计文档 - 网盘插件宿主 API、权限控制与对话文件选择器

状态：Draft（第 2 版）

## 1. 概述

### 1.1 目标

- 在 `botseat-core` 中建立零网络/零数据库依赖的网盘领域契约（`StorageRoot`、`StorageEntry`、`StorageScope`、`StorageBotGrant`、`normalize_storage_relative_path`、`evaluate_storage_bot_access`）。
- 在 `botseat-plugins` 中建立 Manifest `ConnectorStorageDef`、宿主工具隔离、完整第三方 MCP 宿主协议、统一 `StorageProvider` trait 及全部 7 种内置连接器实现。
- 在 `botseat-db` 中通过迁移 `0005_plugin_storage_bot_grants.sql` 建立独立强约束授权表 `plugin_storage_bot_grants`（使用 `allowed_scopes JSONB` 绑定共享卷与目录）。
- 在 `botseat-server` 中建立统一收口的 `StorageExecutionService`，统一承载主人浏览/流式导入、机器人工具执行（覆盖 Worker 内部调用与个人/企业双 HTTP `/invoke`）、OAuth 2.1 串行自动刷新、审批卡片闭环以及聊天附件受控读取工具 `ReadChannelAttachment`。
- 在 `botseat-worker` 中将 `DbPluginToolBridge` 绑定权威 `bot_id` 与只读上下文（覆盖全部 5 条生产路径），在发现层彻底隐藏未授权网盘工具，执行期统一经由 Server 内部接口调度。
- 在 `apps/desktop` 中升级对话框回形针入口、`DurableSendScheduler`（严格联合类型）、构建可复用的 `RemoteFilePickerModal`（多选文件/选目录双模式）、在 `ConnectionPanel` 嵌入 `StorageAccessBlock`，并补齐 `plugin-tool-write` 审批卡片前端交互。

### 1.2 覆盖需求

- `requirements.md` 需求 1–8 及非功能需求 1–3（逐项映射见 `README.md` 追踪矩阵与本文 §7.4）。

### 1.3 技术约束

- **工作区单向分层依赖**：
  - `botseat-core`：纯契约与纯函数，零网络/DB/平台依赖；
  - `botseat-plugins`：依赖 `botseat-core`，承载 Manifest、宿主门禁、`StorageProvider` 与 7 种协议客户端；
  - `botseat-db`：依赖 `botseat-core`，承载 PG17 迁移与 `crates/botseat-db/src/repos/spec010_plugins.rs` 仓储；
  - `botseat-server`：持有 `AppState`（`AssetStore`、OAuth 串行刷新器、`StorageExecutionService`、`EnterprisePluginPolicyService`）；
  - `botseat-worker`：**绝不依赖 `botseat-server`**，通过既有 `BOTSEAT_CONTROL_TOKEN` 保护的 Server 内部接口调用 `StorageExecutionService` 与 `ReadChannelAttachment`；
  - `botseat-host-bridge`：按需扩展本机挂载卷受控只读/读写通道供 `nfs-nas` 桥接模式复用。
- **依赖许可红线**：任何新增 Rust crate（如 XML 解析、SMB/NFS 客户端）必须来自 `crates.io` 且许可在 `deny.toml` 允许白名单内（MIT / Apache-2.0 / BSD / ISC 等），合入前通过 `cargo deny check`。
- **数据库测试约束**：禁止直连开发库，所有 PG17 集成测试统一使用 `bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets`。
- **认证与企业边界**：所有接口复用 `AuthContext`、`EnterprisePluginPolicyHook`、`/api/v0/*` -> `/api/*` 路由归一化机制（[router.rs](../../crates/botseat-server/src/router.rs)）；企业空间严禁服务端 `stdio` 子进程，且离职交接严格隔离前任网盘连接与授权。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TB
    subgraph Desktop["apps/desktop（桌面端 / 托管 Web）"]
        Chat["ChatView 回形针菜单\n+ ChatCards(plugin-tool-write)"]
        Picker["RemoteFilePickerModal\n(mode=files / mode=folders)"]
        Panel["ConnectionPanel + StorageAccessBlock\n(按连接×按机器人权限配置)"]
        Queue["DurableSendScheduler\n(local | preuploaded 联合类型)"]
        Chat --> Picker
        Panel --> Picker
        Picker --> Queue
    end

    subgraph Server["botseat-server（唯一执行收口面）"]
        StorageHttp["/api/plugin-connections/{id}/storage/*\n(roots / entries / thumbnail / import / bot-access)"]
        InvokeDual["双调用入口:\n/api/plugin-connections/{id}/invoke\n/api/plugins/{plugin_key}/invoke"]
        InternalApi["/api/internal/tools/call\n(ReadChannelAttachment + StorageExecute)"]
        ExecSvc["StorageExecutionService\n(统一鉴权 + Provider调度 + OAuth串行刷新 + 审批闭环)"]
        AssetStore["AssetStore::store_stream\n(内容寻址流式存储)"]
        StorageHttp --> ExecSvc
        InvokeDual --> ExecSvc
        InternalApi --> ExecSvc
        ExecSvc --> AssetStore
    end

    subgraph Worker["botseat-worker（零 server crate 依赖）"]
        Bridge["DbPluginToolBridge(bot_id, readonly)\n5条生产路径发现过滤 + 内部接口转发"]
        IntBridge["InternalToolBridge\n(ReadChannelAttachment)"]
    end

    subgraph Plugins["botseat-plugins + botseat-core"]
        ACL["botseat-core::storage\nStorageScope + evaluate_storage_bot_access"]
        Trait["StorageProvider Trait\n& ExternalMcpStorageAdapter"]
        Builtins["7种内置连接器:\nWebDAV / GDrive / OneDrive / Synology / fnOS / SMB / NFS"]
        HostBridge["botseat-host-bridge\n(NFS 本机挂载补充通道)"]
    end

    subgraph DB["PostgreSQL 17"]
        ConnTbl["plugin_connections"]
        GrantTbl["plugin_storage_bot_grants\n(allowed_scopes JSONB)"]
        ApprovalTbl["approval_requests"]
        AssetTbl["assets"]
    end

    Chat --> StorageHttp
    Picker --> StorageHttp
    Panel --> StorageHttp
    Bridge --> InternalApi
    IntBridge --> InternalApi
    Bridge --> GrantTbl
    ExecSvc --> ACL
    ExecSvc --> Trait
    ExecSvc --> ConnTbl
    ExecSvc --> GrantTbl
    ExecSvc --> ApprovalTbl
    Trait --> Builtins
    Builtins --> HostBridge
    AssetStore --> AssetTbl
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/storage/mod.rs` | 纯数据模型（`StorageRoot`、`StorageEntry`、`StorageScope`、`StoragePermission`、`StorageBotGrant`）、`normalize_storage_relative_path`、纯函数鉴权器 `evaluate_storage_bot_access` | 授权记录、操作、目标 `(rootId, path/ancestors)`、`is_research_readonly` | `Allow` / `RequireApproval` / `Deny(reasonCode)` |
| `crates/botseat-plugins/src/manifest.rs` & `host_gate.rs` | `ConnectorStorageDef` 声明与校验（单连接器限 1 个）；将全部 `storage` 宿主工具纳入 `HostOnlyToolSet` 与角色唯一性检查 | `PluginManifest`、`DiscoveredMcpTool` | 校验结果、宿主专用工具集 |
| `crates/botseat-plugins/src/storage/` | `StorageProvider` trait、`StorageFileTransferSource`、`ExternalMcpStorageAdapter`、7 种内置连接器及工厂函数 | 连接配置、解密凭据、操作参数 | 标准化列表/祖先/字节流/写入结果 |
| `crates/botseat-db/migrations/0005_plugin_storage_bot_grants.sql` & `crates/botseat-db/src/repos/spec010_plugins.rs` | 建表与 `Spec010PluginRepo` 授权 CRUD、按 `(connection_id, bot_id)` 事务替换/单条更新、清权与含 `bot_id` 校验的审批消费 | `connection_id`、`bot_id`、`StorageBotGrant` | 持久化授权与审批记录 |
| `crates/botseat-server/src/plugins/storage_service.rs` | `StorageExecutionService`：统一解析有效存储定义（含旧安装合并升级）、权威身份校验、权限评估、OAuth 串行刷新、Provider 调度、审批生成与恢复执行 | `AuthContext` 或权威运行上下文、操作请求 | 标准化结果 / `AssetMetadataView` / 审批挂起 |
| `crates/botseat-server/src/plugins/storage_routes.rs` | HTTP 控制面：`roots`/`entries`/`thumbnail`/`import`/`bot-access`；并在 `lifecycle.rs` 扩展 `/api/plugins/composer` 与真实 `enterpriseLocked` | HTTP 请求、`AuthContext` | JSON 响应 / 图片流 |
| `crates/botseat-server/src/plugins/oauth_and_device.rs` | 统一 OAuth 凭据读写、持久化 `oauthMeta`、按 `connection_id` 的 `tokio::sync::Mutex` 串行刷新器 | OAuth `PluginConnection` | 有效 `access_token` 或 `424 storage_auth_expired` |
| `crates/botseat-server/src/spec005/internal_tools.rs` | 扩展 `POST /api/internal/tools/call` 支持 `ReadChannelAttachment` 与内部 `StorageExecute`（复用 `get_authoritative_run_context`） | Worker 内部调用请求 | 附件文本/预览或存储工具执行结果 |
| `crates/botseat-worker/src/plugins/runtime_bridge.rs` | `DbPluginToolBridge` 绑定 `bot_id` 与 `research_readonly`（5 条生产路径）；发现层按已授权连接集合合成 `storage_*` 工具，执行层转发至 Server 内部接口 | `bot_id`、`task_context`、工具调用 | Bot 可见工具清单、执行输出 |
| `apps/desktop/src/features/storage/` | `RemoteFilePickerModal`（`files`/`folders` 双模式）与 `useStorageBrowser` | `connectionId`、`mode`、剩余额度 | 导入资产或选中的 `StorageScope[]` |
| `apps/desktop/src/features/plugins/StorageAccessBlock.tsx` | 插件详情页内嵌「机器人文件访问权限」配置区 | `connection`、`bots`、`storageCapabilities` | 授权保存请求 |
| `apps/desktop/src/features/chat/` & `durable-send.ts` | `ChatView` 回形针多源菜单、`ChatCards` 渲染 `plugin-tool-write` 审批卡片、`DurableSendScheduler` 支持 `local \| preuploaded` 联合类型 | 本地文件 / 预上传资产 / 审批操作 | 消息发送与审批提交 |

### 2.3 关键流程

#### 2.3.1 主人对话框多选附加与机器人读取真实附件内容

1. `ChatView` 拉取 `GET /api/plugins/composer`，获得当前用户所有 `ready` 且具备 `storage` 能力的 `storageConnections`。
2. 用户点击回形针弹出液态玻璃 `DropdownMenu`：「上传本地文件」+ 已就绪网盘列表 + 「管理网盘插件…」（通过 `WorkspaceShell` 回调打开插件中心并定位到 `category:storage`，关闭后刷新 `composer`）。
3. 用户点击某网盘，打开 `RemoteFilePickerModal(mode="files", maxCount=20-pendingFiles.length)`；跨目录/跨共享卷多选以 `(connectionId, rootId, itemId)` 唯一跟踪。
4. 点击「附加 N 个文件」调用 `POST /api/plugin-connections/{id}/storage/import`：
   - 服务端校验 `ensure_connection_owner`、`EnterprisePluginPolicyHook` 与连接 `Ready`；
   - 按受控并发（默认 3）逐项通过 `StorageExecutionService` 拉取字节流，在聊天导入层强制 25 MiB（普通）/ 200 MiB（视频）实时流计数上限并写入 `AssetStore`；
   - 返回每项 `{ clientItemId, rootId, itemId, ok, asset, error }`，其中 `asset.fileName` 优先使用本次选中文件名或导出文件名（不因 SHA-256 去重误继承历史旧名）。
5. 成功项以 `kind: "preuploaded"`（含 `uploadedAssetSha256`、`name`、`mimeType`、`byteSize`）进入 `pendingFiles`；部分失败时保留模态框仅列出失败项供一键重试。
6. 发送消息时（允许正文为空，前提是 `metadata.attachments` 至少包含 1 个在 `assets` 表中真实存在的有效 `sha256`），`DurableSendScheduler` 跳过预上传项的 Staging 与 `uploadAsset`，直接发送。
7. 机器人执行回合时，提示词继续列出附件摘要，同时向机器人暴露受控内部工具 `ReadChannelAttachment(assetSha256, maxChars?, page?)`：
   - 经 `POST /api/internal/tools/call` 调用 Server，校验 `assetSha256` 属于当前 `channel_id` 某条消息附件或该 `bot_id` 的 `library_entries`（不需要任何网盘自主授权）；
   - UTF-8 文本/代码/Markdown/CSV/JSON 返回截断可控正文（默认 ≤ 64 KiB，支持分页 offset）；PDF/DOCX/XLSX 提取可读纯文本；图片返回视觉预览（复用现有 `inspect_image_for_vision` 模式）；其他二进制返回元信息提示不支持直接读取正文。

#### 2.3.2 机器人自主访问网盘（默认拒绝 + 全入口统一收口）

**Worker 5 条生产执行路径与权威身份表：**

| 生产执行路径 | 代码入口与构造点 | `bot_id` 来源 | 只读上下文来源 | 无有效 `bot_id` 策略 |
| --- | --- | --- | --- | --- |
| 普通 Bot 对话（DM/群聊） | `spec005/daemon_executor.rs:319` (`build_plugin_bridge`) -> `:1233` | `Some(bot.id)` | `false` | 不适用（必有 `bot.id`） |
| 子代理执行 | `spec005/daemon_executor.rs:319` -> `:1449` | `Some(parent_bot.id)` | 由 `SubagentTurnRequest.subagent_type` 推导（`research_readonly` 为 `true`） | 不适用；零工具子代理保持空工具集 |
| Routine 定时任务 | `spec005/daemon_executor.rs:319` -> `:1630` | `resolved_bot_id`（`Option<Uuid>`） | `false` | `None` 时禁用全部网盘工具，不影响非存储工具 |
| Outcome 工作项执行 | `outcome/daemon_executor.rs:82` -> `:1882` | `resolved_bot_id`（`Option<Uuid>`） | `false`（规划阶段 `:1759` 保持无插件桥接） | `None` 时禁用全部网盘工具 |
| Native Turn 执行 | `turn_worker.rs:682` | `Uuid::parse_str(&payload.bot_id).ok()` | 由运行记录 `subagent_type` 推导 | `None` 时禁用全部网盘工具 |

> 同步维护测试构造点：`crates/botseat-worker/tests/spec010_plugins_worker_pg.rs:1018, 1077, 1182`。

**全入口执行步骤：**

1. **发现层（`DbPluginToolBridge::load_catalog_and_gate`）**：
   - 若 `self.bot_id` 为 `None`，跳过全部 `storage` 连接（不暴露任何存储工具）；
   - 若 `self.bot_id` 为 `Some(bot_id)`，一次查询 `plugin_storage_bot_grants WHERE bot_id = $1` 取得当前 Bot 获授权且所有权一致的 `Ready` 连接集合；
   - **仅对已授权连接**按「连接能力 ∩ 授权权限 ∩（若 `research_readonly` 仅保留 `list`/`read`）」动态合成 `storage_*` 标准工具，并按已授权连接集合计算多账号消歧（彻底避免单账号被未授权账号干扰）；旧 `webdav_*` 工具名一律不再对外暴露。
2. **执行层（Worker 内部调用 + `POST /api/plugin-connections/{id}/invoke` + 企业 `POST /api/plugins/{plugin_key}/invoke`）**：
   - 三个入口在检测到目标连接为 `storage` 连接（或调用名属于 `storage_*` / 历史 `webdav_*`）时，统一转交 `StorageExecutionService::execute_bot_storage_tool(...)`；
   - **权威身份校验**：存在 `run_id` 时调用 `RuntimeRepo::get_authoritative_run_context(run_id)` 核验 `bot_id` 与只读子代理属性；缺少有效 `bot_id` 直接返回 `403 storage_access_denied`（`reasonCode: "missing_bot_context"`）；企业 `/api/plugins/{plugin_key}/invoke` 若存在多连接则要求明确 `connectionId`，无法唯一确定连接或 Bot 时拒绝；
   - **实时权限与所有权校验**：实时查库核验 `connection.ownerUserId == grant.owner_user_id == bot.owner_user_id`、`EnterprisePluginPolicyHook`，再执行 `evaluate_storage_bot_access(...)`（包含 `allowed_scopes` 边界校验；ID 型连接仅当 `allowed_scopes` 非空时调用 `resolve_ancestors`）；
   - **权限与审批决策**：对 `storage` 工具，**以 `StorageBotGrant` 为唯一权威源**（不叠加旧 `ToolPermissionGate` 默认 `Ask`）：
     - `Deny` -> 返回 `403 storage_access_denied`；
     - `RequireApproval`（`write`/`delete` 且 `grant.require_write_approval == true`）-> 进入 §2.3.4 审批闭环；
     - `Allow` -> 必要时触发 OAuth 串行刷新，调用 `StorageProvider` / `ExternalMcpStorageAdapter` 执行；其中 `storage_read` 对文本返回截断正文（≤ 64 KiB），对二进制/大文件直接由 Server 流式写入 `AssetStore` 返回 `{ kind: "asset", assetSha256, fileName, mimeType, byteSize }`。

#### 2.3.3 插件内机器人权限配置流程

1. `PluginsView` 将 `bots` 传入 `ConnectionPanel`；当连接器具备 `storage` 能力（由 `normalizeConnectorSummary` 透传）时，在连接卡片内渲染 `StorageAccessBlock`。
2. 组件调用 `GET /api/plugin-connections/{id}/storage/bot-access` 获取当前已保存授权，与用户活跃机器人列表合并展示（未授权机器人显示「无权限（默认拒绝）」）。
3. 用户通过快捷档位或原子权限勾选调整权限、开关「写删需主人审批」，并可点击「限定目录范围」打开 `RemoteFilePickerModal(mode="folders")` 点选共享卷/目录生成 `allowedScopes`。
4. 保存时按需求调用 `PUT .../bot-access`（全量替换当前连接授权）或 `PATCH .../bot-access/{botId}`（单机器人增量更新，避免并发编辑覆盖）。

#### 2.3.4 写删审批卡片完整闭环

1. 机器人触发需审批的写/删存储操作时，`StorageExecutionService` 复用 `approval_requests`（`kind = HostAction`），在 `request_payload` 中写入 `approvalType: "storage_bot_write"`、`connectionId`、`botId`、`pluginKey`、`accountLabel`、`toolName`、`argsHash`、`arguments`、`summary`（可读操作摘要），并在该机器人的 `bot_dm` 频道插入 `cardType: "plugin-tool-write"` 消息卡片。
2. 前端 `ChatCards.tsx` 识别 `plugin-tool-write` 卡片，展示目标网盘名称、操作、路径与高风险标识，提供三个按钮：「批准本次」「批准且不再审批此机器人对该网盘的写删」「拒绝」，调用 `api-client.ts` 新增的 `approveApprovalRequest` / `denyApprovalRequest`。
3. 服务端 `POST /api/approvals/{id}/approve` 处理 `storage_bot_write`：
   - 先复核当前 `plugin_storage_bot_grants` 仍授权该 `(connection_id, bot_id)` 及目标范围（撤权后直接拒绝 `403 storage_access_denied`）；
   - 原子消费该审批记录（校验 `owner_user_id`、`bot_id`、`connection_id`、`tool_name`、`args_hash`）；
   - 若勾选「不再审批」，**仅更新** `plugin_storage_bot_grants` 中 `(connection_id, bot_id)` 的 `require_write_approval = false`（绝不写全局 `ToolPermissionMode::Allow`）；
   - 立即由 `StorageExecutionService` 执行已批准的存储操作，将执行结果回写为系统/工具结果消息并唤醒对应 Bot 回合继续回复。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7、8

- `botseat-core::storage`：网盘领域模型、安全路径规范化、结构化范围匹配与纯函数鉴权器。
- `botseat-plugins::storage`：`StorageProvider` trait、`ExternalMcpStorageAdapter` 与 7 种内置连接器。
- `botseat-server::plugins::storage_service`：`StorageExecutionService`（唯一权限评估、OAuth 刷新、流式资产读写与审批恢复收口）。
- `botseat-server::spec005::internal_tools`：`ReadChannelAttachment` 与内部 `StorageExecute` 处理器。
- `botseat-worker::plugins::DbPluginToolBridge`：绑定 `bot_id` 与只读上下文的动态工具发现与转发层。
- `apps/desktop/src/features/storage/RemoteFilePickerModal.tsx`：多选文件 / 选目录双模式模态框。
- `apps/desktop/src/features/plugins/StorageAccessBlock.tsx`：插件内逐机器人文件访问权限配置区。

### 3.2 数据结构

覆盖需求：1、2、3、5

#### 3.2.1 `ConnectorStorageDef`（Manifest 声明，`crates/botseat-plugins/src/manifest.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `providerKind` | `StorageProviderKind` | 是 | `webdav` / `onedrive` / `google_drive` / `synology` / `fnos` / `smb` / `nfs` / `s3` / `photos` / `custom` | 枚举 |
| `listRootsTool` | `Option<String>` | 否 | 枚举共享卷/驱动器宿主工具名 | 缺省单根 `root` |
| `listEntriesTool` | `String` | 是 | 列出目录条目宿主工具名 | 非空，角色唯一 |
| `fetchFileTool` | `String` | 是 | 拉取文件宿主工具名 | 非空，角色唯一 |
| `searchTool` | `Option<String>` | 否 | 全盘搜索宿主工具名 | 可选 |
| `thumbnailTool` | `Option<String>` | 否 | 缩略图宿主工具名 | 可选 |
| `resolveAncestorsTool` | `Option<String>` | 否 | 解析 ID 型条目所属 `rootId` 及祖先目录 ID 链的宿主工具名 | 启用 ID 型目录白名单时必需 |
| `uploadFileTool` | `Option<String>` | 否 | 写入/上传文件工具名 | 可选 |
| `mkdirTool` | `Option<String>` | 否 | 创建目录工具名 | 可选 |
| `moveTool` | `Option<String>` | 否 | 移动/重命名工具名 | 可选 |
| `deleteTool` | `Option<String>` | 否 | 删除条目工具名 | 可选 |
| `capabilities` | `StorageCapabilities` | 否 | `{ multiRoot, search, thumbnails, cursorPagination, exportFormats, writable, supportsMove, supportsDelete, scopedDirectoryGrant }` | 单连接器限 1 个 `storage` 声明 |

> 规则：凡 `PluginConnectorDef` 结构体新增 `storage: Option<ConnectorStorageDef>` 字段，需同步更新 `crates/botseat-plugins/src/connectors/catalog.rs`、`crates/botseat-server/src/plugins/lifecycle.rs` 及 `crates/botseat-plugins/tests/manifest_and_gate_tests.rs` 的全部结构体字面量。

#### 3.2.2 统一浏览与传输模型（`crates/botseat-core/src/storage/mod.rs`）

- `StorageRoot`：`{ id, name, kind, readOnly, quotaBytes?, usedBytes? }`
- `StorageEntry`：`{ id, parentId?, rootId?, name, kind: "folder" | "file", path?, sizeBytes?, mimeType?, modifiedAt?, etag?, hasThumbnail, selectable, readOnly, exportFormats? }`
- `StorageBreadcrumb`：`{ id, name }`
- `StorageListResult`：`{ rootId?, parentId, breadcrumbs, entries, nextCursor?, hasMore }`
- `StorageScope`：`{ rootId: String, folderId?: String, path?: String, label?: String }`
- `StorageFileTransferSource`（定义于 `botseat-plugins/src/storage/mod.rs`）：
  ```rust
  pub enum StorageFileTransferSource {
      /// Built-in Rust connectors return a direct async byte stream.
      ByteStream {
          stream: StorageByteStream,
          content_length: Option<u64>,
          mime_type: Option<String>,
          file_name: Option<String>,
      },
      /// External MCP plugins return a short-lived download URL (validated by url_guard).
      DownloadUrl {
          url: String,
          headers: BTreeMap<String, String>,
          content_length: Option<u64>,
          mime_type: Option<String>,
          file_name: Option<String>,
      },
      /// Fallback strictly limited to <= 4 MiB raw bytes.
      InlineBytes {
          bytes: Vec<u8>,
          mime_type: Option<String>,
          file_name: Option<String>,
      },
  }
  ```

#### 3.2.3 PG17 授权表 `plugin_storage_bot_grants`

迁移文件：`crates/botseat-db/migrations/0005_plugin_storage_bot_grants.sql`

```sql
CREATE TABLE IF NOT EXISTS plugin_storage_bot_grants (
    connection_id          UUID        NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE,
    bot_id                 UUID        NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    owner_user_id          TEXT        NOT NULL,
    permissions            TEXT[]      NOT NULL DEFAULT '{}',
    allowed_scopes         JSONB       NOT NULL DEFAULT '[]'::jsonb,
    require_write_approval BOOLEAN     NOT NULL DEFAULT TRUE,
    created_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (connection_id, bot_id),
    CONSTRAINT chk_storage_permissions_subset
        CHECK (permissions <@ ARRAY['list', 'read', 'write', 'delete']::TEXT[]),
    CONSTRAINT chk_storage_allowed_scopes_array
        CHECK (jsonb_typeof(allowed_scopes) = 'array')
);

CREATE INDEX IF NOT EXISTS idx_plugin_storage_bot_grants_bot
    ON plugin_storage_bot_grants (bot_id);
CREATE INDEX IF NOT EXISTS idx_plugin_storage_bot_grants_owner
    ON plugin_storage_bot_grants (owner_user_id);
```

### 3.3 接口契约

覆盖需求：1–8

#### 3.3.1 第三方 MCP 网盘宿主协议规范（JSON-RPC `tools/call`）

`ExternalMcpStorageAdapter` 统一解析 `McpCallResult`（优先读取 `raw.structuredContent`，否则解析 `content[0].text` 中的 JSON 对象；`is_error == true` 时映射为对应 `CoreError`）：

| 宿主工具角色 | 标准入参 JSON | 标准出参 JSON | 错误码约定 |
| --- | --- | --- | --- |
| `listRootsTool` | `{}` | `{ "roots": StorageRoot[] }` | `storage_auth_expired` / `storage_upstream_error` |
| `listEntriesTool` | `{ "rootId"?: string, "parentId": string, "cursor"?: string, "limit"?: number, "sortBy"?: string, "sortOrder"?: string }` | `StorageListResult` | `storage_item_not_found` / `storage_path_invalid` |
| `searchTool` | `{ "query": string, "rootId"?: string, "cursor"?: string, "limit"?: number }` | `{ "entries": StorageEntry[], "nextCursor"?: string, "hasMore": boolean }` | `storage_upstream_error` |
| `thumbnailTool` | `{ "rootId"?: string, "itemId": string, "size"?: number }` | `{ "mimeType": string, "contentBase64": string }`（≤ 512 KiB）或 `{ "downloadUrl": string, "headers"?: object }` | `storage_item_not_found` |
| `resolveAncestorsTool` | `{ "rootId"?: string, "itemId": string }` | `{ "rootId": string, "path"?: string, "ancestorFolderIds": string[] }` | `storage_item_not_found` |
| `fetchFileTool` | `{ "rootId"?: string, "itemId": string, "exportMimeType"?: string, "maxBytes": number }` | `{ "downloadUrl": string, "headers"?: object, "contentLength"?: number, "mimeType"?: string, "fileName"?: string }` 或 `{ "contentBase64": string, "mimeType"?: string, "fileName"?: string }`（原始 ≤ 4 MiB） | `asset_too_large` / `storage_item_not_found` / `storage_auth_expired` |
| `uploadFileTool` | `{ "rootId"?: string, "parentId": string, "fileName": string, "mimeType"?: string, "overwrite"?: boolean, "contentBase64"?: string, "sourceUrl"?: string }` | `{ "entry": StorageEntry }` | `storage_conflict` / `storage_access_denied` |
| `mkdirTool` | `{ "rootId"?: string, "parentId": string, "name": string }` | `{ "entry": StorageEntry }` | `storage_conflict` |
| `moveTool` | `{ "rootId"?: string, "itemId": string, "targetRootId"?: string, "targetParentId": string, "newName"?: string }` | `{ "entry": StorageEntry }` | `storage_item_not_found` |
| `deleteTool` | `{ "rootId"?: string, "itemId": string }` | `{ "deleted": true }` | `storage_item_not_found` |

完整 JSON-RPC 示例归档于 `docs/20261223-第三方MCP网盘宿主协议示例.md`（作为任务 1.2 交付物）。

#### 3.3.2 扩展 `GET /api/plugins/composer` 与 `GET /api/plugins`

- `GET /api/plugins/composer`：保持现有 `connections` 兼容，新增 `storageConnections: ComposerStorageConnection[]`（含 `connectionId`, `pluginKey`, `pluginName`, `accountLabel`, `providerKind`, `iconUrl`, `capabilities`）。
- `GET /api/plugins`：插件卡片新增真实 `enterpriseLocked: boolean` 字段（企业空间中由 Hub 托管且禁止员工修改连接配置时为 `true`，个人空间恒为 `false`）及 `hasStorage: boolean`、`storageCapabilities`。

#### 3.3.3 主人浏览、缩略图与流式导入路由

挂载于 `crates/botseat-server/src/plugins/mod.rs`（客户端统一使用 `/api/v0/*`，由路由中间件归一化到 `/api/*`）：

1. `GET /api/plugin-connections/{id}/storage/roots` -> `{ "roots": StorageRoot[] }`
2. `GET /api/plugin-connections/{id}/storage/entries` -> `StorageListResult`（Query：`rootId?`, `parentId?`, `cursor?`, `limit?`, `sortBy?`, `sortOrder?`, `query?`）
3. `GET /api/plugin-connections/{id}/storage/thumbnail?itemId=...&rootId=...&size=256` -> 图片流（带 `CSP: sandbox; default-src 'none'`, `X-Content-Type-Options: nosniff`, `Cache-Control: private, max-age=300`）
4. `POST /api/plugin-connections/{id}/storage/import`
   - 输入：`{ "items": [{ "clientItemId": string, "rootId"?: string, "itemId": string, "name"?: string, "exportMimeType"?: string }] }`（`1..=20` 项）
   - 输出：`{ "results": [{ "clientItemId": string, "rootId"?: string, "itemId": string, "ok": boolean, "asset"?: AssetMetadataView, "error"?: { "code": string, "message": string } }] }`

#### 3.3.4 机器人标准化网盘工具与统一调用入口

| 标准化工具名 | 所需权限 | 说明 |
| --- | --- | --- |
| `storage_list` | `list`（或 `read`） | 仅返回允许范围内的条目；无目录限制时直接返回 |
| `storage_search` | `list`（或 `read`） | 仅在 `capabilities.search == true` 时暴露，结果按 `allowed_scopes` 过滤 |
| `storage_read` | `read` | 文本 ≤ 64 KiB 直接返回；二进制或大文件流式落盘 `AssetStore` 返回 `assetSha256` |
| `storage_write` | `write`（`overwrite=true` 需 `delete`） | 支持文本正文或已授权 `assetSha256` 写入；受 `requireWriteApproval` 控制 |
| `storage_mkdir` | `write` | 创建目录；受 `requireWriteApproval` 控制 |
| `storage_move` | `delete` | 源与目标路径/祖先均须在 `allowed_scopes` 内；受 `requireWriteApproval` 控制 |
| `storage_delete` | `delete` | 目标须在 `allowed_scopes` 内；受 `requireWriteApproval` 控制 |

全部三条调用路径统一经 `StorageExecutionService`：
1. Worker 内部转发：`POST /api/internal/tools/call`（工具名 `StorageExecute`）
2. 个人/通用 HTTP：`POST /api/plugin-connections/{id}/invoke`
3. 企业 HTTP：`POST /api/plugins/{plugin_key}/invoke`（[enterprise/plugin_routes.rs](../../crates/botseat-server/src/enterprise/plugin_routes.rs)）

#### 3.3.5 机器人权限配置接口

1. `GET /api/plugin-connections/{id}/storage/bot-access` -> `{ "connectionId", "defaultPolicy": "deny", "scopedDirectoryGrant": bool, "grants": StorageBotGrantView[] }`
2. `PUT /api/plugin-connections/{id}/storage/bot-access` -> **全量替换**该连接的全部机器人授权（单事务内删除未列出或空权限机器人行，写入新授权，返回完整 `grants`）
3. `PATCH /api/plugin-connections/{id}/storage/bot-access/{botId}` -> **单机器人增量更新**（空 `permissions` 删除该机器人行，避免多标签页并发覆盖其他机器人配置）

#### 3.3.6 审批接口扩展

- `POST /api/approvals/{id}/approve`：对 `request_payload.approvalType == "storage_bot_write"` 执行实时二次授权复核、按 `(owner, bot_id, connection_id, tool_name, args_hash)` 原子消费、`alwaysAllowTool == true` 时仅更新对应 `(connection_id, bot_id)` 的 `require_write_approval = false`，随后立即执行存储操作并返回 `{ approval, executionResult }`。
- `POST /api/approvals/{id}/deny`：标记拒绝并回写卡片拒绝状态，不执行任何存储操作。

#### 3.3.7 聊天附件内容消费内部工具 `ReadChannelAttachment`

- 挂载于 `POST /api/internal/tools/call`（[internal_tools.rs](../../crates/botseat-server/src/spec005/internal_tools.rs)）与 [internal_tool_bridge.rs](../../crates/botseat-worker/src/spec005/internal_tool_bridge.rs)
- 入参：`{ "assetSha256": string, "offsetChars"?: number, "maxChars"?: number }`（默认 `maxChars = 32768`，上限 `65536`）
- 鉴权：仅允许读取①当前 `effective_channel_id` 历史消息 `metadata.attachments` 中引用过的 `sha256`，或②当前 `bot_id` 绑定且归属 `bot.owner_user_id` 的 `library_entries.asset_sha256`；严禁读取任意孤立或其他用户资产。
- 解析策略：
  - UTF-8 文本/代码/JSON/YAML/CSV/Markdown -> 返回 `{ kind: "text", fileName, mimeType, content, totalChars, truncated }`；
  - 图片（PNG/JPEG/WebP/GIF，≤ 10 MiB）-> 复用 `inspect_image_for_vision` 返回缩略/视觉预览；
  - PDF/DOCX/XLSX -> 使用宽松许可纯 Rust 解析库提取文本段落/表格内容并返回 `{ kind: "text", ... }`；
  - 其他不支持格式（如压缩包、音视频、未知二进制）-> 返回 `{ kind: "binary", fileName, mimeType, byteSize, note }`。

#### 3.3.8 OAuth 2.1 统一凭据结构与串行刷新器

- `plugin_connections.config.oauthMeta` 持久化：`{ "tokenEndpoint": "...", "clientId": "...", "scope": "..." }`
- 加密 `secrets` 统一读写视图：`{ "oauth": { "accessToken": "...", "refreshToken": "...", "expiresAt": "RFC3339", "tokenType": "Bearer" } }`，读取时向后兼容旧顶层 `access_token`/`refresh_token` 与旧 `secrets["oauth"]` 结构；刷新响应未返回新 `refresh_token` 时保留原 `refresh_token`。
- `PluginServerState` 持有 `oauth_refresh_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>`，按 `connection_id` 串行执行刷新并双重检查 `expires_at`；仅上游返回终态吊销/失效错误（`invalid_grant` / `unauthorized_client`）才置连接为 `NeedsAuth` 并向前端返回 **HTTP `424 Failed Dependency`**（`error.code = "storage_auth_expired"`），普通超时/5xx/429 返回 `503 storage_upstream_error` 不改连接状态。

### 3.4 七种内置网盘/NAS 连接器技术路线表（全面交付）

| 插件键 (`plugin_key`) | 协议 / API | 认证方式 | 核心依赖与 `deny.toml` 许可 | 能力位支持 (`multiRoot` / `search` / `thumbnails` / `scopedDirectoryGrant` / `writable`) | 验收方式 |
| --- | --- | --- | --- | --- | --- |
| `webdav-nas` | RFC 4918 WebDAV（含飞牛/群晖 WebDAV 引导） | Basic / Digest 账号密码 | `reqwest`（stream）+ `quick-xml`（MIT） | `false` / `false` / `false` / `true`（路径前缀）/ `true` | Mock WebDAV 集成测试 + 真实 WebDAV/NAS 实机验收 |
| `google-drive` | Google Drive REST API v3 | OAuth 2.1 PKCE（支持自有 Client ID + 自动刷新） | `reqwest`（stream） | `true`（My Drive / Shared Drives / Shared with me）/ `true` / `true` / `true`（`parents` 祖先链）/ `true` + `exportFormats` | Mock Drive v3 全链路测试 + 真实账号验收（无账号标 `PENDING`） |
| `onedrive` | Microsoft Graph API v1.0 | OAuth 2.1 PKCE（支持自有 Client ID + 自动刷新） | `reqwest`（stream） | `true`（个人 Drive / SharePoint）/ `true` / `true` / `true`（`parentReference` 路径/祖先）/ `true` | Mock Graph API 全链路测试 + 真实账号验收（无账号标 `PENDING`） |
| `synology-nas` | Synology DSM FileStation WebAPI (`SYNO.API.Auth` + `SYNO.FileStation.*`) | 账号密码 + 可选 OTP 会话 | `reqwest`（stream，内网白名单） | `true`（共享文件夹）/ `true` / `true` / `true`（共享卷+路径）/ `true` | Mock FileStation 集成测试 + 真实群晖或容器验收 |
| `fnos-nas` | 飞牛 fnOS 专用连接器（基于飞牛标准 WebDAV/共享目录简化配置模型，预留原生扩展位） | 账号密码（主机+端口+HTTPS 开关+根共享） | `reqwest`（stream）+ `quick-xml`（MIT） | `true`（可配置共享根）/ `false` / `false` / `true`（路径前缀）/ `true` | Mock + 真实飞牛 NAS 联调验收 |
| `smb-nas` | SMB2 / SMB3 局域网文件协议 | 用户名/密码/可选域 + 共享名或枚举共享 | crates.io 宽松许可纯 Rust SMB2/3 crate（实现前执行 `cargo deny check` 确认无 GPL/AGPL） | `true`（Shares）/ `false` / `false` / `true`（共享卷+路径）/ `true` | 临时 Samba 容器（Docker 一次性测试实例）端到端读写测试 |
| `nfs-nas` | 双通道：① crates.io 宽松许可纯 Rust 用户态 NFSv3 客户端；② `botseat-host-bridge` 受控本机已挂载目录通道（解决非特权 Docker 无法 `mount` 与 NFSv4 场景） | NFSv3 UID/GID 或本机宿主桥接授权目录 | 宽松许可用户态 NFS crate（经 `cargo deny check`）+ 扩展 `botseat-host-bridge` 挂载浏览协议 | `true`（Exports / 已授权挂载根）/ `false` / `false` / `true`（路径前缀）/ `true` | 本地用户态/Mock NFSv3 与 Host Bridge 集成测试（企业空间受 `EnterprisePluginPolicyHook` 管控） |

## 4. 数据与状态模型

### 4.1 数据关系与所有权生命周期

- **表关系**：`plugin_connections (1) <--- (N) plugin_storage_bot_grants (N) ---> (1) bots`（双向 `ON DELETE CASCADE`）。
- **所有者权威来源**：当前 `plugin_connections` 表无独立 `owner_user_id` 列，所有者存储于 `plugin_connections.config.ownerUserId`：
  - 新建个人与企业连接均由服务端强制写入 `config.ownerUserId = auth.user_id`（禁止客户端在 `req.config` 中伪造或省略）；
  - 存量旧连接若 `ownerUserId` 缺失：个人单用户空间读取/保存时自动按当前登录用户回填；企业空间一律拒绝空所有者连接访问网盘。
- **生命周期边界**：
  - `disconnect`（断开连接）：保留连接行与 `plugin_storage_bot_grants`，仅因连接非 `Ready` 暂停工具发现与执行；
  - **修改存储目标地址**（如更改 `WEBDAV_BASE_URL` / `WEBDAV_ROOT_PATH` / NAS 主机）或 **OAuth 重新授权切换账号主体**：服务端在事务内显式执行 `DELETE FROM plugin_storage_bot_grants WHERE connection_id = $1`，防止旧授权跨网盘继承；
  - **删除连接或删除机器人**：外键自动级联清理；
  - **企业离职交接**：`bots.owner_user_id` 变更为新员工后，鉴权期因 `connection.ownerUserId != bot.owner_user_id` 自动拒绝访问前任网盘。

### 4.2 状态流转

#### 前端 `DurableSendScheduler` 附件联合类型

```ts
export type IncomingAttachmentFile =
  | { kind: "local"; name: string; mimeType: string; bytes: Uint8Array }
  | {
      kind: "preuploaded";
      name: string;
      mimeType: string;
      byteSize: number;
      uploadedAssetSha256: string;
      sourceLabel?: string;
    };
```

`StagedAttachmentRef` 增加 `storageKind?: "staged" | "preuploaded"`（旧日志缺省视为 `"staged"`）：
- `storageKind === "staged"`：走现有 Staging 写入 -> `uploadAsset` -> `durableSendDiscardStaged(uuid)` 全流程；
- `storageKind === "preuploaded"`：无 `stagingId`（不写入本地磁盘、不传入 `durableSendPruneOrphans` 或 `durableSendDiscardStaged`），发送时跳过 `uploadAsset` 直接携带 `uploadedAssetSha256`。

#### 批量导入交互状态

- `POST /storage/import` 为单次批量 HTTP 请求：前端提交后展示「正在导入 N 个文件…」处理中状态（支持 `AbortController` 取消），响应返回后逐项更新为「已附加」或「失败（可重试失败项）」。

## 5. 错误处理

### 5.1 错误类型与 HTTP 状态码

| 错误码 (`error.code`) | HTTP 状态 | 触发场景 | `error.details` |
| --- | --- | --- | --- |
| `storage_not_supported` | `400` | 目标连接未声明 `storage` 能力 | — |
| `storage_path_invalid` | `400` | 路径含 `..`、空字节或控制字符 | `{ path }` |
| `storage_access_denied` | `403` | Bot 未授权、缺 `bot_id`、权限不足、超出 `allowed_scopes` 或所有权不匹配 | `{ reasonCode }` |
| `storage_item_not_found` | `404` | 远端文件/目录不存在 | `{ itemId }` |
| `asset_too_large` | `413` | 聊天导入超 25 MiB（普通）/ 200 MiB（视频）或 Base64 超 4 MiB | `{ limitBytes, actualBytes? }` |
| `storage_auth_expired` | `424` | 云盘 OAuth 终态失效无法刷新，需重新授权（**绝不使用 `401`**，避免触发全局登出） | `{ connectionId }` |
| `storage_upstream_error` | `502`/`503` | 上游 NAS/云盘超时、断网或限流 | `{ provider, upstreamStatus? }` |

### 5.2 错误响应格式

严格沿用 `crates/botseat-server/src/error.rs` 真实输出格式：

```json
{
  "error": {
    "code": "storage_access_denied",
    "message": "Bot is not authorized to access this storage connection",
    "retryable": false,
    "details": {
      "reasonCode": "bot_not_granted"
    }
  }
}
```

### 5.3 处理策略

1. **输入校验与限额隔离**：聊天导入层在调用 `AssetStore::store_stream` 前封装带自定义 `max_bytes` 的流式限流器（普通 25 MiB / 视频 200 MiB），不影响 `AssetStore` 既有的通用资产限制（图片 50 MiB / 其余 200 MiB）。
2. **脱敏与防 SSRF**：外部下载 URL 走 `url_guard` 防内网 SSRF；自托管 NAS 地址走 `validate_self_hosted_endpoint(..., true)`；**预签名下载 URL 绝不写入任何日志、审计或错误 `message`/`details`**，错误输出仅保留提供者名、状态码与脱敏摘要。
3. **上游鉴权与会话隔离**：服务端对上游网盘令牌失效统一返回 HTTP `424`（`storage_auth_expired`），确保前端 `api-client.ts` 的 `401` 全局清理登录态逻辑永不误触发。

## 6. 正确性属性

### 6.1 属性 1：全入口默认拒绝不变量

*对于任何* 具备 `storage` 能力的网盘连接 $C$ 和任意机器人 $B$（含无效/缺失 `bot_id` 的上下文），当 `plugin_storage_bot_grants` 中不存在有效 `(C.id, B.id)` 记录（或 `permissions` 为空）时，系统必须同时满足：
1. 发现层（`visible_plugin_tools`、`catalog_search`、`catalog_load`）不含 $C$ 的任何 `storage_*` 或历史 `webdav_*` 工具；
2. 全部三条执行入口（Worker 内部调用、`/api/plugin-connections/{id}/invoke`、企业 `/api/plugins/{plugin_key}/invoke`）均返回 `403 storage_access_denied`。

**验证需求：** `requirements.md` 需求 2 / 验收 2.1–2.3、需求 8

### 6.2 属性 2：跨卷目录范围绑定与防穿越不变量

*对于任何* 配置了非空 `allowed_scopes` 的授权记录，目标操作必须匹配同一条 `StorageScope` 内的 `rootId` 与其绑定的目录（路径按 `/` 段边界前缀匹配，禁止 `/doc` 匹配 `/docs`；ID 型匹配可信祖先链中的 `folderId`）；绝不允许卷 A 的目录与卷 B 的 `rootId` 交叉组合放行；无法证明归属时一律 fail-closed 拒绝。

**验证需求：** `requirements.md` 需求 1 / 验收 1.4、需求 2 / 验收 2.5

### 6.3 属性 3：写删权限唯一源与审批范围不变量

*对于任何* 机器人发起的写/删存储操作，若 `StorageBotGrant` 未授予所需原子权限则直接拒绝；若授予且 `require_write_approval == true`，在对应绑定 `(owner, bot_id, connection_id, tool_name, args_hash)` 的审批记录被批准并二次复核授权前，底层连接器写/删执行次数恒为 0；批准时勾选「不再审批」仅影响该 `(connection_id, bot_id)`，绝不改变其他机器人或其他账号权限。

**验证需求：** `requirements.md` 需求 2 / 验收 2.4、需求 6 / 验收 6.1–6.4

### 6.4 属性 4：主人手动附加与机器人权限隔离不变量

*对于任何* 登录用户 $U$、其拥有的网盘连接 $C$ 与未获 $C$ 授权的机器人 $B$：$U$ 可通过 `/storage/import` 将文件附加到与 $B$ 的对话，$B$ 可通过 `ReadChannelAttachment` 读取本次附加文件的真实正文，但 `plugin_storage_bot_grants` 保持不变，$B$ 仍无法主动浏览或读取 $C$ 中的其他文件。

**验证需求：** `requirements.md` 需求 2 / 验收 2.7、需求 4 / 验收 4.5

## 7. 测试策略

### 7.1 单元测试

- `cargo test -p botseat-core`：`normalize_storage_relative_path`、`evaluate_storage_bot_access` 全矩阵（默认拒绝、跨卷 `allowed_scopes` 绑定、`/doc` vs `/docs`、`research_readonly` 降级、所有权不一致拒绝）。
- `cargo test -p botseat-plugins`：`ConnectorStorageDef` 校验、`HostOnlyToolSet` 隔离、`ExternalMcpStorageAdapter` 协议解析与 4 MiB Base64 截断、7 种连接器协议单元/Mock 测试（含多方言 WebDAV XML、Drive v3、Graph API、FileStation、fnOS、SMB、NFS）。
- `cd apps/desktop && pnpm test`：覆盖 `DurableSendScheduler`（`phase-3.test.tsx` + 新增 `storage-durable-send.test.ts`）、`ChatView` 回形针菜单与纯附件（`features-2-2.test.tsx` + 新增测试）、`ConnectionPanel` 与 `StorageAccessBlock`（`plugin-connections.test.tsx`）、`ChatCards` `plugin-tool-write` 卡片（`presentation-and-cards.test.tsx`）、`RemoteFilePickerModal` 双模式组件测试。

### 7.2 集成测试（一次性 PG17 容器）

统一运行命令：
```bash
cargo test -p botseat-core -p botseat-plugins && \
bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets
```
覆盖：
- 迁移 `0005_plugin_storage_bot_grants.sql` 约束与级联删除、修改地址/换账号清权；
- 全入口（Worker 5 路径 + 个人/企业双 `/invoke`）默认拒绝、授权读取、跨卷白名单拦截、旧 `webdav_*` 直调拦截、企业离职交接隔离；
- 聊天导入流式写 `AssetStore`（25/200 MiB 限额、部分失败、跨卷重名、去重保留选中名）、纯附件发消息与 `ReadChannelAttachment` 读取正文/拒绝跨频道资产；
- OAuth 并发刷新串行化与 `424 storage_auth_expired`；
- `storage_bot_write` 审批卡片批准/拒绝/撤权后禁止执行、一次性 Samba 容器集成测试与 NFS/Host Bridge 集成测试。

### 7.3 端到端实机业务验收

在真实运行的 BotSeat Server + PG17 + 桌面/托管 Web 端执行，验收清单与结果分别归档到：
- `specs/017-网盘插件文件访问与对话选择器/docs/20261223-端到端业务验收清单.md`
- `specs/017-网盘插件文件访问与对话选择器/docs/20261223-实机验收与复核记录.md`

包含：真实 WebDAV/NAS（及可用云盘/Samba/NFS）连接配置 -> 对话框多选导入（含带随机测试句子的文本/PDF/图片）-> 机器人准确复述随机正文 -> 未授权机器人调用被拒 -> 插件详情页配置机器人只读/目录白名单/写删审批卡片实机闭环。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §3.2.1–3.2.2、§3.3.1 | `cargo test -p botseat-core -p botseat-plugins` |
| 需求 2 | §2.3.2、§3.2.3、§3.3.4、§6.1–6.3 | PG17 集成测试（`botseat-db` + `botseat-server` + `botseat-worker`） |
| 需求 3 | §2.3.3、§3.3.5、§4.1 | PG17 HTTP 测试 + `plugin-connections.test.tsx` + 实机验收 |
| 需求 4 | §2.3.1、§3.3.3、§3.3.7、§4.2 | PG17 集成测试 + 前端测试 + 实机问答随机正文验收 |
| 需求 5 | §2.3.1、§3.1、§5.3 | `RemoteFilePickerModal` 测试 + `pnpm build` + 实机验收 |
| 需求 6 | §2.3.4、§3.3.6、§6.3 | PG17 审批闭环测试 + `presentation-and-cards.test.tsx` + 实机验收 |
| 需求 7 | §3.3.8、§3.4 | `cargo deny check` + 7 连接器 Mock/容器/实机测试 |
| 需求 8 | §1.3、§4.1、§6.4 | 企业策略与双入口集成测试 + 全量回归 |

## 8. 风险与待确认项

### 8.1 风险与缓解

- **WebDAV 方言与路径编码差异**：使用 `quick-xml` 命名空间感知解析，单测覆盖群晖、飞牛、Nextcloud、Apache 四类真实响应样本。
- **SMB / NFS 依赖与许可审计**：进入任务 6.4 前优先筛选 crates.io 宽松许可 crate 并执行 `cargo deny check`；NFS 同时具备 `botseat-host-bridge` 挂载目录通道兜底，规避非特权容器内核挂载限制。
- **云盘真实账号外部依赖**：Google Drive / OneDrive / 群晖 / 飞牛若实机验收环境缺少特定外网账号或物理硬件，须完成 100% Mock 协议与本地容器测试，并在验收报告中如实标记对应硬件/云账号实机项为 `PENDING` 与前置条件，严禁伪造实机通过。

### 8.2 待确认项

- 当前规划涉及的交付范围（全面交付 7 种连接器）、架构边界与权限策略均已明确，无阻塞实施的未决产品问题；若后续引入某特定外部云盘的官方托管 OAuth Client，可作为配置项平滑叠加，不影响用户自有 Client ID 路径。
