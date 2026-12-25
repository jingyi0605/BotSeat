# 需求文档 - 可扩展外部插件平台与标准 MCP 运行时闭环

状态：In Progress

## 简介

当前 `botseat-rs` 已具备插件清单校验（`manifest.rs`）、Host-Only 工具隔离栅栏（`host_gate.rs`）、逐工具分级读写审批门禁（`permission_gate.rs`）、常驻连接器托管（`PersistentConnectorSupervisor`）、OpenAPI 3.x / Pipedream / Composio 集成、统一网盘适配器（`ExternalMcpStorageAdapter`）以及桌面端“开发插件”工坊（`PluginStudio.tsx`）。

但在真实面向外部用户开发和分发插件时，仍存在 5 处关键断点：

1. **MCP 客户端与普通 `stdio` 运行断点**：`HttpMcpClient` 未处理 `Mcp-Session-Id`、`notifications/initialized` 握手、legacy SSE 降级及 `tools/list` 分页；Worker 侧 `DbPluginToolBridge` 未接入非持久化 `stdio` MCP 工具调用，导致外部 `stdio` MCP 在 Bot 对话中无法执行。
2. **插件包文件未落盘**：草稿上传（ZIP/文件夹/URL）在校验后丢弃了除 `plugin.json` 外的包内文件，安装时不解压到磁盘、`skill.path` 读取不到 `SKILL.md`、`${PLUGIN_ROOT}` 无法解析，导出时也丢失附带脚本与资源。
3. **仅支持单一原生清单格式**：无法直接导入社区常见的 `.cursor-plugin/plugin.json` 或通用 `agent-plugin`（含 `mcp.json` / `skills/*/SKILL.md`），且缺少升级前的结构化变更比对与公开 Schema 导出。
4. **部分宿主能力仍硬编码于内置插件**：`runtime_assets` 仅硬编码给 `whatsapp`，`notifications.deliverTool` 被 `NotificationChannelKind::from_plugin_key` 硬编码拦截，外部消息入站/出站未接入常驻与 `stdio` 连接器。
5. **外部开发者开箱闭环不足**：`PluginStudio` 创建的 `packaged-mcp` / `hybrid` 模板缺少可执行示例脚本，缺少面向外部开发者的标准接口规范文档。

本 Spec 旨在一次性打通上述断点，在不破坏既有安全治理（企业空间 `enterprise_stdio_forbidden`、Host-Only 隔离、Tier 3 前缀缓存稳定性、凭证零明文回显）的前提下，使外部开发者能够用标准协议开发、导入、调试、运行和分发插件。

## 术语表

- **System**：BotSeat Rust 后端（`botseat-core` / `botseat-plugins` / `botseat-db` / `botseat-server` / `botseat-worker`）及桌面端应用（`apps/desktop`）。
- **Packaged MCP**：随插件 ZIP/目录一同分发的本地 `stdio` MCP 服务，通过 `${PLUGIN_ROOT}` 引用已落盘的包内脚本与资产。
- **PluginPackageCache**：内容寻址的插件包只读落盘缓存（`<plugin_state_root>/_packages/<sha256>/`），绝不保存账号密钥。
- **ManagedRuntimeCache**：通用的跨平台运行时前置资产下载与校验缓存，按 `<platform>-<arch>` 解析并注入 `BOTSEAT_RUNTIME_<NAME>` 环境变量。
- **Streamable HTTP MCP**：符合 MCP `2025-03-26` 规范的 HTTP 传输，支持 `Mcp-Session-Id` 会话保持、`notifications/initialized` 通知与 SSE 响应。

## 范围说明

### In Scope

- `HttpMcpClient` Streamable HTTP 有状态会话（`Mcp-Session-Id` + `notifications/initialized` + `404` 会话恢复）、legacy SSE 降级、`tools/list` 分页（`nextCursor`）与单工具 Schema 容错修复。
- 普通 `stdio` MCP（自定义 MCP-JSON 与打包插件）在 Server `connect`/`test` 探测以及 Worker `DbPluginToolBridge` Bot 对话调用中的完整闭环（严格保留企业空间禁止 `stdio` 红线）。
- `plugin_drafts` 与 `plugin_installations` 持久化脱敏插件包归档（`package_archive BYTEA`），`PluginPackageCache` 内容寻址落盘、`${PLUGIN_ROOT}` / `${FIELD_NAME}` 占位符替换、`skill.path` -> `SKILL.md` 同步以及保留包内文件的 ZIP 导出。
- 原生 `plugin.json`、`.cursor-plugin/plugin.json` 及通用 `agent-plugin` 多格式包导入与警告提示、`package_changes` 升级差异计算、以及 `GET /api/plugins/schema` 标准 JSON Schema 导出。
- 通用 `ManagedRuntimeCache` 支持任意第三方插件声明的 `runtimeAssets`（兼容旧单 URL 格式与多平台 `sources` 映射）。
- 宿主通知（`notifications.deliverTool`）与外部消息（`messaging`）去硬编码，支持通过 HTTP / Stdio / 常驻连接器通用投递与轮询。
- 桌面端 `PluginStudio` 可运行起步模板（含内置示例 `connector/server.mjs`）、导入格式/包文件清单/警告展示，以及外部插件开发规范文档。

### Out of Scope

- 不在宿主机无沙箱环境下执行第三方 `.cursor-plugin` 的任意 shell `hooks`（导入时解析并给出清晰 warning，不执行不可信宿主机 shell hook）。
- 不新增或修改 LLM 顶层 `tools` 列表（继续严格遵循 Spec 004.2 Tier 3 `FindTools` + `CallTool` 架构）。
- 不修改企业空间自定义模型或 Hub 私有策略协议（严格遵守双仓协作规范）。

## 需求

### 需求 1：标准 MCP 协议完整兼容与全传输执行闭环

**用户故事：** 作为外部 MCP 开发者，我希望符合官方规范的有状态 Streamable HTTP、legacy SSE 以及本地 `stdio` MCP 服务都能稳定连接、拉取全量工具并在 Bot 对话中正常调用，而不需要针对 BotSeat 做特殊魔改。

#### 验收标准

1. WHEN 连接有状态 Streamable HTTP MCP Server 时 THEN System SHALL 在 `initialize` 成功后保存响应头 `Mcp-Session-Id`、发送 `notifications/initialized` 通知并在后续 `tools/list` 与 `tools/call` 请求中自动携带该会话头；若服务端返回 `404` 会话失效，System SHALL 自动清理会话并重新初始化一次（不重放不确定的 `tools/call`）。
2. WHEN 远程 MCP 端点不支持 Streamable HTTP POST 而仅提供 legacy SSE 端点时 THEN System SHALL 自动降级建立 SSE 流读取 `endpoint` 事件，并通过该回传地址完成 `initialize`、`tools/list` 与 `tools/call`。
3. WHEN MCP Server 的 `tools/list` 返回 `nextCursor` 分页或包含个别缺失 `inputSchema.type` / 畸形工具项时 THEN System SHALL 循环拉取全部分页（上限 100 页 / 10,000 工具且拒绝重复游标循环），对缺失 `inputSchema.type` 的工具自动补齐 `"object"` 并跳过无法解析的单条工具，避免整服务连接失败。
4. WHEN 个人空间用户连接、测试或在 Bot 对话中调用非持久化 `stdio` 自定义/打包 MCP 工具时 THEN System SHALL 在 `connect`/`test` 阶段真实探测并保存 `tool_snapshot`，并在 Worker `DbPluginToolBridge` 中通过 `StdioMcpClient` 注入解密后的连接环境变量与 `${PLUGIN_ROOT}` 正常执行；企业空间非白名单常驻 `stdio` 仍须严格返回 `403 enterprise_stdio_forbidden`。

### 需求 2：插件包完整资产持久化、内容寻址落盘与 `${PLUGIN_ROOT}` 解析

**用户故事：** 作为外部插件作者，我希望上传包含 `connector/` 脚本、`skills/*/SKILL.md`、参考文档、多语言文件和图标的插件 ZIP/目录后，系统能完整保存、安全解压并在运行时注入 `${PLUGIN_ROOT}`，且导出 ZIP 时不丢失任何非密钥文件。

#### 验收标准

1. WHEN 用户通过 `/api/plugin-drafts/archive`、`/api/plugin-drafts/import` 或 `/api/plugin-drafts/url` 导入插件包时 THEN System SHALL 在校验全部路径、防符号链接、拒绝私密文件与校验 SHA-256 后，将脱敏后的完整包归档持久化到 `plugin_drafts.package_archive`；后续通过 `PUT /api/plugin-drafts/:id` 编辑 `manifest` JSON 时不得丢失已附带的包内文件。
2. WHEN 用户安装草稿或插件包（`POST /api/plugin-drafts/:id/install` / `POST /api/plugins/install`）时 THEN System SHALL 将完整归档持久化到 `plugin_installations.package_archive`，通过 `PluginPackageCache` 内容寻址解压到 `<plugin_state_root>/_packages/<sha256>/`，并更新 `install_path`；对于声明了 `skill.path` 且未内联 `skill.content` 的技能，System SHALL 自动从包内 `<path>/SKILL.md`（或指定文件路径）读取正文同步到 `saved_skills`。
3. WHEN 启动打包型 `stdio` 连接器或解析 HTTP 端点模板时 THEN System SHALL 将 `command`、`args`、`cwd`、`endpoint` 及非密钥 `env` 中的 `${PLUGIN_ROOT}` 替换为已验证的包落盘绝对路径，并将 `${FIELD_NAME}` 替换为对应配置值（密钥仅注入子进程内存环境，绝不写入磁盘或回显 API）。
4. WHEN 用户导出草稿或已安装插件（`GET /api/plugin-drafts/:id/export`、`GET /api/plugins/:key/export`）或查看包文件（`GET /api/plugins/:key/package`）时 THEN System SHALL 返回包含最新 `plugin.json` 与全部非密钥附带文件的脱敏 ZIP / 文件清单。

### 需求 3：多格式标准插件包导入、升级差异审阅与 Schema 导出

**用户故事：** 作为插件用户或外部开发者，我希望直接导入社区已有的 `.cursor-plugin/plugin.json` 或标准 `agent-plugin` 包，并在升级插件前查看明确的变化清单，同时能获取官方 `PluginManifest` JSON Schema。

#### 验收标准

1. WHEN 导入的目录或 ZIP 不包含原生 BotSeat `plugin.json`，但包含 `.cursor-plugin/plugin.json` 或通用 `agent-plugin`（含 `mcp.json`/`.mcp.json`、`skills/*/SKILL.md`、`variables`）时 THEN System SHALL 自动转换为合法的 `PluginManifest`（保留包内全部支持文件），在响应中标明 `format`（`botseat` / `cursor-plugin` / `agent-plugin`）与结构化 `warnings`（例如未自动采纳上游固定 OAuth Client ID、忽略不支持的 shell hook 等）。
2. WHEN 草稿或待更新版本对应的 `plugin_key` 已安装时 THEN System SHALL 计算并返回 `changes` 变更摘要（新增/修改/删除连接器及是否需要重连、技能变更、配置字段变更、支持文件变更）。
3. WHEN 外部工具或 IDE 请求 `GET /api/plugins/schema` 时 THEN System SHALL 返回由 `PluginManifest` 派生生成的标准 JSON Schema 文档。

### 需求 4：通用运行时资产缓存与宿主能力按 Manifest 去硬编码驱动

**用户故事：** 作为外部插件开发者，我希望我的插件声明的 `runtimeAssets`、`notifications.deliverTool` 以及 `messaging` 能力都能被宿主统一驱动，而无需向 `botseat-server` 或 `botseat-worker` 提交厂商硬编码代码。

#### 验收标准

1. WHEN 任意插件连接器声明了 `runtimeAssets`（兼容单 URL 扁平格式与按平台 `<os>-<arch>` 映射的 `sources` 格式）时 THEN System SHALL 通过通用 `ManagedRuntimeCache` 按当前运行平台下载、验证字节数与 SHA-256、安全解压（防路径穿越与符号链接越界）并持久化 `.runtime.json` 校验标记，将产物路径以 `BOTSEAT_RUNTIME_<NAME>` 注入连接器子进程环境。
2. WHEN 具备 `notifications.deliverTool` 的外部插件连接被开启通知订阅或触发测试发送（`POST /api/plugin-connections/:id/notifications/test`）时 THEN System SHALL 通过通用 MCP 传输（HTTP / Stdio / 常驻连接器）调用该 `deliverTool` 并解析 `{ status: "sent" | "failed", retryable?, error? }` 结果，仅对内置 Rust 通知通道保留 `NotificationChannelKind` 快速路径。
3. WHEN 具备 `messaging` 声明的外部打包 `stdio`/常驻连接器绑定了 Bot 对话时 THEN System SHALL 在 Worker 入站轮询与出站投递（`LiveConnectorOutboundTransport`）中统一支持 `PersistentConnectorSupervisor` 与 `StdioMcpClient`，与 HTTP MCP / 内置连接器保持一致。

### 需求 5：开发者工坊端到端闭环与外部插件开发规范

**用户故事：** 作为第一次接触 BotSeat 插件开发的外部用户，我希望在桌面端“开发插件”工坊中一键生成可运行的 MCP 插件模板，完成安装、连接与工具测试，并有清晰完整的开发规范文档可供查阅。

#### 验收标准

1. WHEN 用户在桌面端 `PluginStudio` 选择 `packaged-mcp` 或 `hybrid` 并点击“创建插件”时 THEN System SHALL 生成包含可执行 `connector/server.mjs`（零外部依赖、标准 JSON-RPC 2.0 `initialize`/`tools/list`/`tools/call`）、`${PLUGIN_ROOT}` 启动参数及 `SKILL.md` 的完整草稿包；用户无需写代码即可完成“测试安装 → 连接 → 测试工具”。
2. WHEN 用户在 `PluginStudio` 查看已导入草稿时 THEN System SHALL 展示识别格式（`format`）、包内文件清单（`files`）、导入告警（`warnings`）及与已安装版本的变更摘要（`changes`）。
3. WHEN 外部开发者查阅仓库文档时 THEN System SHALL 在 `docs/开发规范/20261225-外部插件开发与标准接口规范.md` 提供完整的 Manifest v1、MCP 协议、`${PLUGIN_ROOT}`、`runtimeAssets`、Host-Only 角色、`.cursor-plugin` 兼容及调试验收说明。

## 非功能需求

### 非功能需求 1：性能与资源边界

1. 单个插件包压缩与解压总体积上限保持 `20 MiB`、文件数上限 `1,000`；`tools/list` 分页上限 `100` 页 / `10,000` 工具，避免无限分页或内存放大。
2. `PluginPackageCache` 与 `ManagedRuntimeCache` 按 SHA-256 去重，相同版本/资产只解压与下载一次，并原子重命名落盘防止并发读到半成品。

### 非功能需求 2：安全与兼容性

1. 严格保持既有安全红线：企业空间默认禁止非白名单普通 `stdio` 子进程（`enterprise_stdio_forbidden`）；子进程一律 `env_clear()` 白名单隔离；账号密钥绝不落盘到 `PluginPackageCache` 或导出 ZIP；Host-Only 工具绝不暴露给 Bot；Tier 3 工具注入绝不改写顶层 `tools`。
2. 数据库迁移必须向下兼容存量 `plugin_drafts` 与 `plugin_installations` 记录（新增列可为 `NULL`，旧记录按既有逻辑正常运行）。

### 非功能需求 3：可维护性与验证

1. 外部插件能力全部通过纯契约（`botseat-plugins`）与统一适配层落地，禁止在 `botseat-server` / `botseat-worker` 中新增面向特定第三方插件的硬编码分支。
2. 全部新增能力须覆盖 Rust 单元测试、一次性临时 PG17 集成测试（端到端跑通外部 HTTP 有状态 MCP、SSE 降级 MCP、打包 `stdio` MCP、通知 `deliverTool`、`.cursor-plugin` 导入与 Bot 工具调用）以及桌面端 Vitest 单测。

## 成功定义

- 外部用户可在桌面端 `PluginStudio` 一键创建 `packaged-mcp` / `hybrid` 插件，安装、连接并在 Bot 真实链路中成功调用工具。
- 符合官方规范的有状态 Streamable HTTP MCP、legacy SSE MCP、分页 MCP 以及自定义 `stdio` MCP 均通过端到端自动化验证。
- 外部 `.cursor-plugin` ZIP 可直接导入为草稿、安装同步 `SKILL.md` 并完整脱敏导出。
- 外部插件通过 Manifest 声明的 `runtimeAssets`、`notifications.deliverTool`、`messaging` 均能由宿主通用驱动。
- 通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、相关 PG17 集成测试、前端单测以及独立 Agent 复核闭环。
