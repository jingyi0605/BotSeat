# 需求文档 - 企业空间非 MCP 插件运行时

状态：DONE

## 简介

在 BotSeat 企业空间中，管理员可通过 BotSeat Hub 的应用插件中心向特定企业或部门开放两类核心非 MCP 能力：

1. **内置原生连接器**：例如飞书机器人（`feishu-bot`）、钉钉机器人（`dingtalk-bot`）、思源笔记（`siyuan`）、Home Assistant（`home-assistant`）、高德/OSM 地图（`amap` / `openstreetmap`）、邮件（`email`）、微信（`wechat`）、通知通道（`dingtalk-notify`、`feishu-notify` 等 11 个通道）以及经 Hub 显式放行的外置代理连接器（`codex-host`、`t3-code`）。
2. **企业私有插件包（Pathway 3 `enterprise_custom`）**：由企业管理员上传至 Hub、带权威 SHA-256 摘要的 `.zip` 插件包，内部可声明标准 `stdio` MCP 子进程（一次性或常驻 `persistentState: true`）或 HTTP MCP 连接器。

当前 `POST /api/plugins/{plugin_key}/invoke` 仅实现了存储插件转发与 Pathway 4 内网 HTTP-MCP JSON-RPC 调用，对其余所有插件一律记录 `failed` 并返回 `501 plugin_runtime_unavailable`，导致企业空间实际无法运行内置连接器与私有插件包。本 Spec 补齐该运行时缺口，直接复用个人空间已验证的连接器分发器与包运行时，同时严格保留调用期 Hub 权限门禁与完整调用审计。

## 术语表

- **System**：BotSeat 服务端（`botseat-server`）、插件运行时（`botseat-plugins`）、后台工作器（`botseat-worker`）及合并守护进程（`botseat-daemon`）。
- **内置原生连接器（Built-in Native Connector）**：在 `botseat-plugins` 中内置声明并由 `dispatch_builtin_connector_tool` 执行真实协议请求的连接器。
- **企业私有插件包（Enterprise Private Package / Pathway 3）**：Hub 策略中 `sourceOrigin = "enterprise_custom"` 的 `.zip` 插件包，具备 `packageDownloadPath` 与权威 `packageSha256`。
- **受控常驻连接器（Supervised Persistent Connector）**：声明 `persistentState = true`、由 `PersistentConnectorSupervisor` 管理的常驻 `stdio` MCP 子进程。
- **调用审计记录（`plugin_invocations`）**：PG17 中持久化记录每次插件工具调用状态（`completed` / `failed`）与错误摘要的审计表。

## 范围说明

### In Scope

- `POST /api/plugins/{plugin_key}/invoke` 接入企业内置原生连接器执行路径（复用 `dispatch_builtin_connector_tool`）。
- `POST /api/plugins/{plugin_key}/invoke` 接入企业私有 `.zip` / stdio 插件包执行路径（一次性 `StdioMcpClient`、常驻 `SupervisedConnectorTransport` 以及包内声明的 `HttpMcpClient`），并在调用期执行 SHA-256 完整性校验与缺盘自愈。
- `POST /api/plugins/{plugin_key}/install` 完善 Pathway 3 私有包解压目录标记（`.package.json`）、包装目录剥离、`sourceOrigin` 标记与 `package_archive` 持久化。
- `POST /api/plugins/{plugin_key}/connections` 兼容结构化 `values` / `secrets` 与既有 `accessToken` 加密存储，支持企业员工为内置连接器和私有包配置本人独立凭据。
- `botseat-worker` 的 `DbPluginToolBridge` 支持已准入且通过 SHA-256 校验的 `enterprise_custom` 私有包执行，同时保持未准入本地 stdio 插件仍返回 `403 enterprise_stdio_forbidden`。
- 撤权指令（`APP_PLUGIN_POLICY_CHANGED` / `TOOL_SUSPENDED` / `MEMBER_REVOKED`）除撤销 DB 连接外，同步停止 `PersistentConnectorSupervisor` 中对应常驻子进程。
- 单元测试、PG17 集成测试与基于真实 `botseat-daemon` + 临时 PG17 + 本地 Mock Hub 的 HTTP 端到端业务验收。

### Out of Scope

- 不修改 BotSeat Hub 仓库代码，不在本仓库引入任何 Hub 私有逻辑或内部包。
- 不修改企业空间模型隔离策略、不新增数据库迁移表（复用现有 `plugin_installations`、`plugin_connections`、`plugin_invocations`）。
- 不改动桌面端或移动端 UI 界面。
- 不修改 OAuth 2.1 授权流程与 Spec 017 存储默认拒绝框架。

## 需求

### 需求 1：企业内置原生连接器运行时

**用户故事：** 作为企业空间员工，我希望在管理员通过 Hub 放行内置连接器后，能够配置个人凭据并通过统一调用接口执行该连接器的真实工具，而不是收到 `501 plugin_runtime_unavailable`。

#### 验收标准

1. WHEN 企业员工调用已获 Hub 放行的内置原生连接器工具（涵盖 11 个通知通道及 `wechat`、`feishu-bot`、`dingtalk-bot`、`email`、`siyuan`、`home-assistant`、`codex-host`、`amap`、`openstreetmap`、`t3-code` 等，以及规范别名 `feishu`→`feishu-bot`、`dingtalk`→`dingtalk-bot`）THEN System SHALL 解密该员工当前实例本地的 `plugin_connections.secrets_enc`，补齐连接 `values` 与必要的上下文信息（如 `wechat`/`feishu-bot`/`dingtalk-bot` 的已知 peer、`email` 的 `BOTSEAT_PLUGIN_ACCOUNT_ID`），并复用 `dispatch_builtin_connector_tool` 执行真实协议调用。
2. WHEN 内置原生连接器执行成功 THEN System SHALL 在 `plugin_invocations` 中持久化 `status = 'completed'` 且 `error = NULL`，并返回 HTTP 200（包含 `callId`、`pluginKey`、`transport = "builtin"` 与 `result`）。
3. WHEN 内置原生连接器因配置缺失、工具不存在或上游服务失败返回错误 THEN System SHALL 在 `plugin_invocations` 中持久化 `status = 'failed'` 与脱敏后的错误原因，并返回对应的错误状态码（绝不返回伪造成功响应）。
4. WHEN 调用涉及存储插件或存储工具 THEN System SHALL 继续路由至 Spec 017 `StorageExecutionService`，不得被内置分发分支绕过。

### 需求 2：企业私有 `.zip` 与 stdio 插件包运行时

**用户故事：** 作为企业管理员和员工，我希望管理员上传到 Hub 并带 SHA-256 摘要的私有 `.zip` 插件包在安装后能够真实运行其声明的 `stdio`（一次性或常驻）或 `http` MCP 工具，同时未通过 Hub 准入的任意本地 stdio 命令仍被阻断。

#### 验收标准

1. WHEN 安装 `sourceOrigin = "enterprise_custom"` 的私有 `.zip` 插件包 THEN System SHALL 校验下载字节流与 Hub 下发的 `packageSha256` 严格一致，拦截路径穿越与符号链接，解压至内容寻址目录并写入包含 `sourceOrigin: "enterprise_custom"` 与 `sha256` 的 `.package.json` 标记，同时持久化 `package_archive` 并在安装清单中保留 `sourceOrigin = "enterprise_custom"`。
2. WHEN 调用已准入 `enterprise_custom` 私有插件包工具 THEN System SHALL 核对当前安装摘要与 Hub 策略 `packageSha256` 及磁盘解压目录完整性；若摘要更新或缓存目录缺失且 Hub 提供了下载地址，则重新下载并强制校验 SHA-256，校验不通过时 Fail-Closed 返回 `plugin_package_sha256_mismatch` 并记录 `failed`。
3. WHEN 校验通过的私有插件包声明一次性 `stdio` MCP 连接器 THEN System SHALL 复用 `resolve_stdio_connector_launch_with_manifest` 解析 `${PLUGIN_ROOT}`、非密钥 `values`、解密后的 `secrets` 与 `runtimeAssets` 环境变量，通过 `StdioMcpClient` 执行真实 MCP `tools/call`，并在 `plugin_invocations` 记录 `completed` 或 `failed`。
4. WHEN 校验通过的私有插件包声明常驻 `stdio` MCP 连接器（`persistentState = true`）THEN System SHALL 在不将明文密钥写入磁盘 `supervisor.json` 的前提下，复用 `PersistentConnectorSupervisor`（`SupervisedConnectorTransport`）执行调用并记录 `completed` 或 `failed`。
5. WHEN 校验通过的私有插件包或内置插件声明 `transport = "http"` MCP 端点 THEN System SHALL 复用 `HttpMcpClient` 携带员工个人凭据执行调用并记录 `completed` 或 `failed`。
6. WHEN 后台 Bot 运行时（`botseat-worker` 的 `DbPluginToolBridge`）在企业空间调用已安装且经 SHA-256 核验的 `enterprise_custom` 私有包 THEN System SHALL 在 `policy_hook` 放行后允许执行；对于非 Hub 准入的普通本地 stdio 插件，Server 与 Worker SHALL 继续返回 `403 enterprise_stdio_forbidden` 且不留下卡死的 `running` 记录。

### 需求 3：调用期 Hub 权限门禁、撤权停机与无宿主兜底

**用户故事：** 作为企业安全合规管理员，我希望插件在被禁用、移出白名单或 Hub 不可达时立刻阻断调用并停止运行中的常驻进程，而纯说明/技能包在无执行宿主时仍明确报错。

#### 验收标准

1. WHEN 企业空间发起任何 `/api/plugins/{plugin_key}/invoke` 请求 THEN System SHALL 在执行任何内置连接器或 stdio 子进程之前调用 `enforce_runtime_invocation` 校验当前 Hub 策略状态。
2. WHEN Hub 策略中插件被停用（`enabled = false`）或从白名单移除 THEN System SHALL 拦截调用并返回 `403 enterprise_plugin_revoked`（已安装插件）或 `403 enterprise_plugin_not_authorized` / `409 enterprise_plugin_disabled`（未安装插件），绝不执行连接器或启动子进程。
3. WHEN Hub 不可达、超时或返回 5xx THEN System SHALL 立即清除策略缓存并 Fail-Closed 返回 `503 enterprise_plugin_policy_unavailable`。
4. WHEN 收到 `APP_PLUGIN_POLICY_CHANGED`、`TOOL_SUSPENDED`、`MEMBER_REVOKED`、`PLUGIN_DISABLED` 或 `PLUGIN_SUSPENDED` 策略指令 THEN System SHALL 立即失效策略缓存、撤销受影响连接状态并停止 `PersistentConnectorSupervisor` 中对应的常驻子进程；同时卸载接口（`DELETE /api/plugins/{plugin_key}`）仍始终允许（`canUninstall = true`）。
5. WHEN 插件既非 Pathway 4 内网 HTTP-MCP、非存储插件、非内置原生连接器，也未在清单或连接配置中声明可执行 stdio / HTTP MCP 宿主（例如纯说明/技能私有包）THEN System SHALL 在 `plugin_invocations` 记录 `status = 'failed'` 并返回 `501 plugin_runtime_unavailable`。

### 需求 4：个人加密凭据兼容与个人模式零回归

**用户故事：** 作为个人或企业空间用户，我希望通过企业插件连接接口既能传入简单的 `accessToken`，也能传入内置连接器或私有包所需的 `values` 与 `secrets` 键值，且个人空间行为不受任何影响。

#### 验收标准

1. WHEN 调用 `POST /api/plugins/{plugin_key}/connections` 传入 `accessToken`、`values` 或 `secrets` 对象 THEN System SHALL 将敏感凭据加密保存于实例本地 `plugin_connections.secrets_enc`，合并非敏感配置至 `config.values`，并由服务端权威写入 `config.ownerUserId`。
2. WHEN 调用路径读取历史以纯文本 token 加密存储的 `secrets_enc` 或 JSON 对象加密存储的 `secrets_enc` THEN System SHALL 双格式兼容解密，且响应与错误消息中绝不回显明文密钥。
3. WHEN 请求显式指定 `connectionId` 但该连接不存在、未就绪或不属于当前用户 THEN System SHALL 返回 `404 plugin_connection_unavailable`，不得静默回退到其他连接。
4. WHEN System 运行于个人空间 THEN `POST /api/plugins/{plugin_key}/invoke` SHALL 零次请求 Hub，直接允许内置原生连接器与本地 stdio/HTTP 插件调用。

### 需求 5：端到端实机业务验收

**用户故事：** 作为交付负责人，我希望看到真实 `botseat-daemon` 连接临时 PG17 与本地 Mock Hub 的全链路 HTTP 业务验收证据，而非仅有单测编译通过。

#### 验收标准

1. WHEN 启动真实 `botseat-daemon` 进程连接一次性临时 PostgreSQL 17 容器与本地 Mock Hub THEN 经真实 HTTP 依次完成：内置原生连接器安装→凭据连接→工具调用成功（`completed`）；Pathway 3 私有 `.zip`（含真实可执行 stdio MCP 脚本）安装→SHA-256 校验→工具调用成功（`completed`）；篡改摘要包被 Fail-Closed 拒绝；Hub 撤权指令下发→后续调用被 `403 enterprise_plugin_revoked` 阻断；撤权后卸载仍成功。
2. WHEN 验收完成后 THEN System SHALL 将完整的命令、HTTP 响应证据、PG17 `plugin_invocations` 审计核对记录写入 `specs/011.2-企业空间非MCP插件运行时/docs/` 下的带日期中文验收文档，并由独立 Agent 完成复核闭环。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 命中企业策略 TTL 缓存（5s–60s）执行内置原生连接器调用 THEN 本地策略评估与凭据解密开销 SHALL 小于 20ms。
2. WHEN 常驻 stdio 私有包连续接收多次工具调用 THEN `PersistentConnectorSupervisor` SHALL 复用已启动子进程，避免每次调用冷启动进程。

### 非功能需求 2：可靠性

1. WHEN 磁盘缓存中的已安装私有包目录丢失但 Hub 或 PG17 `package_archive` 仍存在且 SHA-256 匹配 THEN System SHALL 自动恢复解压目录并完成调用；若摘要不匹配则立即 Fail-Closed 拒绝执行。
2. WHEN 子进程执行超时、异常退出或返回 `isError = true` THEN System SHALL 清理状态并在 `plugin_invocations` 准确记录 `failed` 与脱敏错误摘要。

### 非功能需求 3：可维护性

1. WHEN 复用个人空间运行时组件 THEN System SHALL 直接调用 `botseat-plugins` 现有的 `dispatch_builtin_connector_tool`、`resolve_stdio_connector_launch_with_manifest`、`StdioMcpClient`、`HttpMcpClient` 与 `PersistentConnectorSupervisor`，不复制重复协议实现。
2. WHEN 区分 Hub 准入私有包与未准入本地 stdio 插件 THEN `botseat-server` 与 `botseat-worker` SHALL 共用 `botseat-plugins` 中统一的完整性判定函数，避免两处口径漂移。

## 成功定义

- 企业空间内置原生连接器与 Pathway 3 私有 `.zip`/stdio 插件包均可在 `POST /api/plugins/{plugin_key}/invoke` 上真实执行并写入 `plugin_invocations` 的 `completed` / `failed` 审计记录。
- Hub 启用/停用/撤权/断连与 SHA-256 篡改防护全部有自动化单元与 PG17 集成测试覆盖，且 `spec011_enterprise_e2e`、`spec010_6_extensible_plugins_pg`、`spec010_6_plugins_worker_pg` 零回归通过。
- 真实 `botseat-daemon` + 临时 PG17 + 本地 Mock Hub 的 HTTP 业务验收全部通过并落盘中文验收记录，且通过独立 Agent 复核。
