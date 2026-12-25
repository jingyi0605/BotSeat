# 设计文档 - 可扩展外部插件平台与标准 MCP 运行时闭环

状态：In Progress

## 1. 概述

### 1.1 目标

- 补齐标准 MCP 协议栈（Streamable HTTP 有状态会话 + SSE 降级 + 分页 + 容错修复）与普通 `stdio` MCP 在 Server/Worker 全链路的执行闭环。
- 用最简洁的数据结构（`package_archive BYTEA` + 内容寻址 `PluginPackageCache`）持久化并安全落盘完整插件包文件，打通 `${PLUGIN_ROOT}`、`skill.path` 与完整导出。
- 兼容 `.cursor-plugin/plugin.json` 与 `agent-plugin` 包导入，提供结构化升级差异比对与标准 JSON Schema 导出。
- 将 `runtimeAssets`、`notifications.deliverTool` 与 `messaging` 全面去硬编码为 Manifest 驱动。
- 升级桌面端 `PluginStudio` 与补充外部插件开发规范，实现开箱即用的外部开发闭环。

### 1.2 覆盖需求

- `requirements.md` 需求 1：标准 MCP 协议完整兼容与全传输执行闭环
- `requirements.md` 需求 2：插件包完整资产持久化、内容寻址落盘与 `${PLUGIN_ROOT}` 解析
- `requirements.md` 需求 3：多格式标准插件包导入、升级差异审阅与 Schema 导出
- `requirements.md` 需求 4：通用运行时资产缓存与宿主能力按 Manifest 去硬编码驱动
- `requirements.md` 需求 5：开发者工坊端到端闭环与外部插件开发规范

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core` / `botseat-plugins` / `botseat-db` / `botseat-server` / `botseat-worker`），遵守单向依赖分层（`botseat-core` 零 IO/DB 依赖）。
- 前端：React + TypeScript（`apps/desktop`），复用既有 `PluginStudio.tsx` 与 `api-client.ts`。
- 数据存储：PostgreSQL 17，所有结构变更通过 `crates/botseat-db/migrations/0008_plugin_package_archives.sql` 维护，测试仅使用一次性临时 PG17 容器。
- 提示词与工具注入：严格遵循 Spec 004.2，外部插件工具全部经 `DbPluginToolBridge::dynamic_plugin_namespaces` 暴露为 Tier 3 工具，不修改顶层 `tools`。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    DEV["外部开发者 / PluginStudio"] -->|"ZIP / 目录 / URL / 模板"| API["botseat-server\n/api/plugin-drafts/*\n/api/plugins/*"]
    API -->|"多格式导入 & 校验"| IMP["botseat-plugins\npackage_import / manifest / diff"]
    IMP -->|"manifest + 脱敏 package_archive"| DB[("PostgreSQL 17\nplugin_drafts / plugin_installations\nsaved_skills / plugin_connections")]
    API -->|"安装时落盘"| CACHE["PluginPackageCache\n<plugin_state_root>/_packages/<sha256>/"]
    API -->|"连接探测 / 审批 / 通知测试"| TR["统一 MCP 传输层\nHttpMcpClient (Streamable/SSE)\nStdioMcpClient\nPersistentConnectorSupervisor"]
    WORKER["botseat-worker\nDbPluginToolBridge\nNotificationDispatcher\nExternalMessaging / EventPoller"] -->|"Tier 3 工具调用 & 后台轮询"| TR
    TR -->|"${PLUGIN_ROOT} + BOTSEAT_RUNTIME_*"| RUNTIME["ManagedRuntimeCache\n<plugin_state_root>/_runtime/managed/"]
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-plugins/src/mcp_client.rs` | Streamable HTTP 有状态会话、legacy SSE 降级、`tools/list` 分页与单工具修复、`StdioMcpClient` 握手 | MCP 端点/命令/参数/头/环境 | `McpInitializeResult`、全量 `DiscoveredMcpTool`、`McpCallResult` |
| `botseat-plugins/src/package_cache.rs` | 内容寻址插件包解压、`PLUGIN_ROOT` 与 `${FIELD}` 模板替换、通用 `ManagedRuntimeCache` | `package_archive` 字节 / `RuntimeAssetPin` | 已校验落盘路径、`BOTSEAT_RUNTIME_*` 环境变量 |
| `botseat-plugins/src/package_import.rs` | 原生 `plugin.json` / `.cursor-plugin/plugin.json` / `agent-plugin` 多格式解析、`skill.path` 解析、`package_changes` 差异比对 | 目录文件映射或 ZIP 字节 | `ImportedPluginPackage`（`manifest`、`files`、`format`、`warnings`） |
| `botseat-db/migrations/0008_plugin_package_archives.sql` & `spec010_plugins.rs` | 持久化与读取 `plugin_drafts` / `plugin_installations` 的 `package_archive BYTEA` | 脱敏 ZIP 字节 | `Option<Vec<u8>>` |
| `botseat-server/src/plugins/{lifecycle,connections,mod}.rs` | 草稿/安装归档落盘、合并导出、非持久化 `stdio` 探测、`GET /api/plugins/schema`、通知通用测试 | HTTP API 请求 | JSON 响应 / 脱敏 ZIP |
| `botseat-worker/src/plugins/{runtime_bridge,notification_dispatcher}.rs` | Bot 对话 `stdio` MCP 工具执行、`${PLUGIN_ROOT}` 与 `runtimeAssets` 注入、通用 `notifications.deliverTool` 与 `messaging` 传输 | 任务上下文 / 通知任务 / 消息绑定 | 工具输出 / 投递回执 |
| `apps/desktop/src/features/plugins/PluginStudio.tsx` | 可运行模板生成、导入格式/文件/警告/变更摘要展示 | 用户操作 | 调通草稿→安装→连接→测试闭环 |

### 2.3 关键流程

#### 2.3.1 外部打包插件导入 → 安装 → 连接 → Bot 调用流程

1. 开发者在 `PluginStudio` 上传 ZIP/文件夹或点击创建 `packaged-mcp` 模板，调用 `POST /api/plugin-drafts/archive` 或 `/import`。
2. `package_import::import_plugin_archive` 自动识别 `botseat` / `cursor-plugin` / `agent-plugin` 格式，校验路径安全与大小上限，生成规范化 `PluginManifest` 与脱敏 ZIP 归档字节（`package_archive`），落库 `plugin_drafts` 并返回 `format`、`files`、`warnings` 与 `changes`（若同 key 已安装）。
3. 用户点击“测试安装”（`POST /api/plugin-drafts/:id/install`）：
   - 读取草稿的 `manifest` 与 `package_archive`（允许草稿 `manifest` 经编辑后覆盖归档中的 `plugin.json`）；
   - 将归档内 `skill.path` 对应的 `SKILL.md` 读取补全至 `saved_skills`；
   - 调用 `PluginPackageCache::materialize` 将归档解压至 `<plugin_state_root>/_packages/<sha256>/`，更新 `plugin_installations.install_path` 与 `package_archive`。
4. 用户点击“连接”（`POST /api/plugin-connections/:id/connect`）：
   - 读取安装的 `install_path` 与 `package_archive`（如缓存缺失自动重解压）；
   - 准备 `runtimeAssets`（`ManagedRuntimeCache::resolve`），解析 `command`/`args`/`cwd`/`env` 中的 `${PLUGIN_ROOT}` 与 `${FIELD}`；
   - 对普通 `stdio`（或常驻 `stdio`）执行 `initialize` + `notifications/initialized` + 分页 `tools/list`，通过 `filter_bot_visible_tools` 过滤后持久化 `tool_snapshot` 并置 `Ready`。
5. Bot 在对话中通过 Tier 3 `FindTools` 发现工具并经 `CallTool` 调用：
   - Worker `DbPluginToolBridge` 过企业策略、Host-Only 栅栏与 `ToolPermissionGate` 审批检查；
   - 命中普通 `stdio` 连接时，解析 `${PLUGIN_ROOT}`、注入解密后的 `secrets.env` 与 `runtimeAssets` 环境，经 `StdioMcpClient` 执行并返回结果。

#### 2.3.2 Streamable HTTP 有状态会话与 legacy SSE 降级流程

1. `HttpMcpClient` 维护线程安全会话状态（`session_id: RwLock<Option<String>>`、`legacy_post_endpoint: RwLock<Option<String>>`）。
2. `initialize()` 先尝试 Streamable HTTP POST：
   - 若成功且响应头包含 `Mcp-Session-Id`，记录 `session_id`；
   - 立即发送无 `id` 的 JSON-RPC 通知 `{"jsonrpc":"2.0","method":"notifications/initialized"}`（服务端返回 200/202/204 均视为成功）；
   - 若 POST 返回 404/405/501 或 `text/event-stream` 不兼容错误（非 401/403 鉴权错误），自动降级向端点发 `GET` (`Accept: text/event-stream`) 读取首条 `event: endpoint` 的 POST URL，完成 legacy SSE 握手。
3. 后续 `list_tools()` / `call_tool()` 携带 `Mcp-Session-Id`；若 `list_tools()` 收到 HTTP 404，清除 `session_id` 并重跑 `initialize()` 后重试一次（`call_tool()` 收到 404 时清除会话并报错，绝不静默重放有副作用的调用）。
4. `list_tools()` 循环传递 `params.cursor`，最多 100 页 / 10,000 工具，遇到重复 cursor 报错中止；对单条工具缺失 `inputSchema.type` 自动补 `"object"`，解析失败的单条记录 warn 并跳过。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5

- `HttpMcpClient` & `StdioMcpClient`（`crates/botseat-plugins/src/mcp_client.rs`）：完整 MCP 协议客户端。
- `PluginPackageCache` & `ManagedRuntimeCache`（`crates/botseat-plugins/src/package_cache.rs`）：内容寻址包落盘、模板变量替换与跨平台运行时资产缓存。
- `import_plugin_files` / `import_plugin_zip` / `package_changes`（`crates/botseat-plugins/src/package_import.rs`）：多格式包导入与结构化更新差异。

### 3.2 数据结构

覆盖需求：2、3、4

#### 3.2.1 `PluginConnectorDef` 与 `RuntimeAssetPin` 兼容扩展（`crates/botseat-plugins/src/manifest.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `PluginConnectorDef.cwd` | `Option<String>` | 否 | `stdio` 子进程工作目录，支持 `${PLUGIN_ROOT}` | 默认 `None`（使用包根目录或状态目录） |
| `PluginConnectorDef.env` | `BTreeMap<String, String>` | 否 | 清单级非密钥环境映射，支持 `${FIELD}` 与 `${PLUGIN_ROOT}` | 默认空 Map |
| `RuntimeAssetSource` | struct | 否 | 平台源定义：`url`, `sha256`, `max_bytes`, `format` (`file`/`tar.gz`), `path`, `executable` | `https://` 且 64 位 SHA-256 |
| `RuntimeAssetPin.sources` | `BTreeMap<String, RuntimeAssetSource>` | 否 | 按 `linux-x64` / `darwin-arm64` 等平台键映射的资产源 | 与旧版扁平 `url`/`sha256`/`max_bytes` 向下兼容 |
| `RuntimeAssetPin.optional` | `bool` | 否 | 当前平台无对应源时是否允许跳过 | 默认 `false` |

#### 3.2.2 数据库迁移（`crates/botseat-db/migrations/0008_plugin_package_archives.sql`）

```sql
ALTER TABLE plugin_drafts
    ADD COLUMN IF NOT EXISTS package_archive BYTEA;

ALTER TABLE plugin_installations
    ADD COLUMN IF NOT EXISTS package_archive BYTEA;
```

- 存量记录 `package_archive` 为 `NULL`，完全兼容。
- Rust 领域模型 `PluginDraft` / `PluginInstallation` 保持 `#[serde(skip_serializing)]` 或独立仓库读写方法，不在列表 JSON 接口中回传大块二进制 `BYTEA`。

### 3.3 接口契约

覆盖需求：1、2、3、4、5

#### 3.3.1 `GET /api/plugins/schema`

- 类型：HTTP GET（受认证保护，沿用 `/api/*` 与 `/api/v0/*` 双挂）
- 输出：`200 OK`，`PluginManifest` 的标准 JSON Schema（`schemars::schema_for!(PluginManifest)`）。

#### 3.3.2 草稿导入响应增强（向下兼容）

- 路径：`POST /api/plugin-drafts/archive`、`POST /api/plugin-drafts/import`、`POST /api/plugin-drafts/url`
- 输出在原有 `{ "draft": ... }` 基础上追加字段：
  - `format`: `"botseat" | "cursor-plugin" | "agent-plugin"`
  - `warnings`: `string[]`
  - `files`: `string[]`（包内非 `plugin.json` 文件路径清单）
  - `changes`: `string[]`（若同 `plugin_key` 已安装，与已安装版本的差异清单）

#### 3.3.3 通知 `deliverTool` 契约

- 宿主调用参数：`{ deliveryId, category, title, body, occurredAt }`（含兼容嵌套 `notification: { title, body, category }`）。
- 预期工具返回（`structuredContent` 或 JSON 文本）：
  - 成功：`{ "status": "sent", "providerMessageId"?: "..." }` 或 `{ "sent": true }`
  - 失败：`{ "status": "failed", "retryable": true|false, "code"?: "...", "message"?: "..." }` 或 `{ "sent": false, "retryable": ... }`

## 4. 数据与状态模型

### 4.1 数据关系

- `plugin_drafts (1) --(install)--> plugin_installations (1)`：安装时继承草稿的 `package_archive`，并与最新 `manifest` 合并生成落盘目录 `<plugin_state_root>/_packages/<sha256>/`。
- `plugin_installations (1) --(has)--> plugin_connections (N)`：连接读取所属安装的 `install_path` / `package_archive` 与 `manifest`，解析 `${PLUGIN_ROOT}`、`runtimeAssets` 和 `env`，绝不将账号 `secrets_enc` 写入包目录。
- 卸载插件（`DELETE /api/plugins/:key`）时清理安装记录、连接与持久化状态目录（内容寻址包缓存可在无引用时按目录清理或由重启回收）。

### 4.2 状态流转

连接状态继续沿用既有状态机（`disconnected` / `needs_auth` / `ready` / `error` / `revoked`）：
- `stdio` 连接调用 `connect` 成功完成 `initialize` + `tools/list` 后进入 `ready` 并刷新 `tool_snapshot`；探测失败进入 `error` 并记录脱敏 `last_error`。

## 5. 错误处理

### 5.1 错误类型

- `mcp_pagination_invalid`：`tools/list` 返回重复游标或超过 100 页 / 10,000 工具上限。
- `enterprise_stdio_forbidden`：企业空间尝试连接或调用普通 `stdio` MCP 子进程（403）。
- `runtime_asset_missing` / `runtime_asset_too_large` / `sha256_mismatch`：缺失当前平台必需资产、超限或哈希不匹配。
- `unsafe_package_path` / `unsafe_archive_link` / `plugin_package_too_large`：非法路径、符号链接或超过 20 MiB / 1,000 文件。

### 5.2 处理策略

1. **单工具容错**：`tools/list` 遇到单条畸形工具记录 warning 并跳过，不中断其余正常工具加载。
2. **会话失效恢复**：Streamable HTTP `tools/list` 遇 404 时清除 `session_id` 重试初始化一次；`tools/call` 遇 404 仅清除会话并报错，防止重复执行写操作。
3. **密钥脱敏**：所有进程错误输出、HTTP 错误片段与通知回执均经过 `redact_text` 处理，绝不回显明文密钥。

## 6. 正确性属性

### 6.1 属性 1：包资产落盘与密钥隔离不变量

*对于任何* 通过草稿或 ZIP 安装的插件包，解压后的 `<plugin_state_root>/_packages/<sha256>/` 目录内仅包含经过路径与符号链接校验的静态包文件，绝不包含任何 `plugin_connections.secrets_enc` 账号凭据；且 `${PLUGIN_ROOT}` 替换后的路径永远位于已规范化的包目录内。

**验证需求：** 需求 2、非功能需求 2

### 6.2 属性 2：MCP 会话与分页一致性

*对于任何* 遵循 MCP `2025-03-26` 的有状态 HTTP Server，`HttpMcpClient` 在首次 `initialize` 后必定发送 `notifications/initialized` 并在后续请求携带一致的 `Mcp-Session-Id`；分页拉取的结果集包含全部有效页且不会因恶意循环游标无限执行。

**验证需求：** 需求 1

### 6.3 属性 3：宿主能力去硬编码一致性

*对于任何* 声明了 `notifications.deliverTool` 或 `messaging` 的外部 HTTP / Stdio / 常驻插件，宿主均直接通过其声明的 MCP 工具名调用，不依赖任何内置 `plugin_key` 枚举白名单。

**验证需求：** 需求 4

## 7. 测试策略

### 7.1 单元测试（`crates/botseat-plugins`）

- `HttpMcpClient`：模拟有状态 Streamable HTTP Server（校验 `Mcp-Session-Id`、`notifications/initialized`、`404` 会话重建）、legacy SSE Server、`nextCursor` 多页分页 + 循环游标拒绝 + 畸形单工具容错。
- `PluginPackageCache` & `ManagedRuntimeCache`：内容寻址解压、`${PLUGIN_ROOT}` / `${FIELD}` 替换、`file` 与 `tar.gz` 资产校验解压与路径穿越拦截。
- `package_import`：原生 `plugin.json`、`.cursor-plugin/plugin.json`、`agent-plugin` 导入、警告生成与 `package_changes` 差异比对。

### 7.2 集成测试（一次性临时 PG17）

- 端到端测试：上传包含真实可执行 `stdio` MCP 脚本与 `skills/*/SKILL.md` 的 ZIP → 创建草稿 → 编辑 Manifest → 安装落盘 → 验证 `saved_skills` 正文已同步 → `connect` 探测工具 → 通过 Worker `DbPluginToolBridge`（Bot 路径）真实调用工具并校验审批门禁与输出 → 导出脱敏 ZIP 验证文件完整。
- 端到端测试：导入外部带 `notifications.deliverTool` 的 HTTP/Stdio 插件 → 启用通知订阅 → 验证 `test_notification_subscription` 与 Worker `PluginNotificationDispatcher` 真实调用 `deliverTool` 完成投递。
- 企业空间红线测试：验证企业空间对非白名单普通 `stdio` 仍返回 `403 enterprise_stdio_forbidden`。

### 7.3 前端与端到端验收

- `apps/desktop` Vitest 单测：验证 `PluginStudio` 新模板生成完整可执行文件集合、展示 `format`/`warnings`/`files`/`changes`，且保留草稿导入与导出交互。
- 完整工具链检查：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、PG17 测试与前端 `typecheck`/`test`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.2、§3.1 | `botseat-plugins` 单测 + `spec010_6` PG17 集成测试 |
| `requirements.md` 需求 2 | `design.md` §2.3.1、§3.2.2 | `package_cache` 单测 + `spec010_6` PG17 集成测试 |
| `requirements.md` 需求 3 | `design.md` §3.1、§3.3.1、§3.3.2 | `package_import` 单测 + Server API PG17 测试 |
| `requirements.md` 需求 4 | `design.md` §3.2.1、§3.3.3 | `runtime_assets` 单测 + 通知/消息 PG17 集成测试 |
| `requirements.md` 需求 5 | `design.md` §2.2 | `apps/desktop` Vitest 单测 + 规范文档检查 |

## 8. 风险与待确认项

### 8.1 风险

- **跨平台脚本运行时差异**：`PluginStudio` 生成的示例 `packaged-mcp` 模板若依赖 `node` 或 `bun`，在缺少对应运行时的容器环境可能无法启动；因此示例模板与集成测试需提供明确运行时说明，并优先兼容 `node` / `sh` 等常见环境。
- **ZIP 包体积与数据库存储**：单个包上限 `20 MiB`，在个人/小型部署下存入 PG17 `BYTEA`（自动 TOAST 压缩）简单可靠；需确保列表查询接口绝不 `SELECT package_archive` 以免拖慢列表响应。

### 8.2 待确认项

- 后续如需在沙箱内执行 `.cursor-plugin` 的 `hooks`，可在 Spec `007.2` OS 沙箱能力成熟后单独立项演进。
