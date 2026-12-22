# 需求文档 - 插件扩展体系、MCP、外发通知与外部消息

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 变更摘要**：新增 **需求 9（平台级生态杠杆）**，通过 Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x（JSON/YAML）零代码连接器、Bot 智能选择 + 高级选项手动覆写的 `LazyToolCatalog`、以及读自动/写默认 `Ask` 审批策略统一承接 `FP-075`（零新增物理表，GraphQL 留待二期演进；详见 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)）。

## 简介

BotSeat 需要通过统一、安全且可扩展的插件体系接入外部知识库、代码托管、编码代理宿主、智能家居、企业通讯工具、个人邮箱、密码库与多渠道外发通知，让数字员工（Bot）既能读取和协作外部工具，又能在不扩大未授权攻击面的前提下响应外部事件与用户消息。

在 Rust 轻量化重写架构中，插件扩展体系必须同时解决以下核心痛点与治理诉求：

- **清单与供应链安全**：外部压缩包、URL 导入或自定义 MCP-JSON 配置若缺乏严格校验，极易引入路径穿越、非法凭据明文泄露、重复环境变量冲突或恶意包体积溢出；
- **宿主专属工具与模型权限混用风险**：事件轮询（`events.pollTool`）、审阅后外发（`drafts.tool`）、通知投递（`notifications.deliverTool`）、聊天收发（`messaging.*`）与设备扫码配对（`deviceLink.*`）必须由宿主后端独占调用，绝对不能暴露给 Bot 工具目录或被模型通过参数绕过调用；
- **高副作用外发与敏感凭据防越权**：外部邮件发送默认必须经过所有者审阅的草稿卡片（或显式授权白名单），Bitwarden/Vaultwarden 凭据读取必须按实例与登录项执行服务端强制审批门禁，凭据明文绝不能进入模型上下文或普通 Shell 环境；
- **外部消息可靠性与去重**：微信 iLink、飞书、钉钉等外部聊天入站需保障恰好一次（exactly-once）去重与租约互斥，外发在超时或结果不明时标记为 `uncertain` 绝不重复发送；外部编码会话（DSH-WEB / CodexHost）需通过活动镜像与归属折叠消除过期状态和重复通知噪音；
- **收敛维护成本与拍板保留项**：聚焦首期高价值国内与自托管生态 14 类核心连接器，并按用户拍板正式保留 `T3 Code` 插件的个人模式内置集成（`FP-099`）；海外长尾插件（`FP-075`）与 X 公开搜索（`FP-076`）首期 `DEFER` 不内置维护，通过通用 MCP 协议按需接入。

本规格面向个人自托管用户、企业空间员工（联动 `Spec 011` 企业插件策略）、插件包作者与后端维护者。

## 术语表

- **System**：BotSeat Rust 服务端（`botseat-server`）、后台调度与轮询引擎（`botseat-worker`）、插件领域与协议库（`botseat-plugins`）、数据层（`botseat-db`）及虚拟电脑运行时（`botseat-computer`）中与插件扩展相关的全部模块。
- **插件包（Plugin Package）**：包含 `plugin.json` 清单、可选 `skills/`、`connector/`、文本/二进制资产及上游来源校验摘要（SHA-256）的可移植安装包。
- **连接器（Connector）**：插件声明的 MCP 工具提供者，支持 `http`（Remote MCP）、`stdio`（Packaged MCP，运行在虚拟电脑侧）与 `builtin`（宿主内置受控能力）三类传输形态。
- **宿主专属工具（Host-Only Tool）**：清单中声明用于宿主后台控制的内部工具（`events.pollTool`、`drafts.tool`、`notifications.deliverTool`、`messaging.inbound.pollTool`、`messaging.outbound.deliverTool`、`deviceLink.*Tool` 以及工具发现中标注 `hostOnly: true` 的工具），对 Bot 完全不可见且禁止 Bot 调用。
- **自定义 MCP-JSON**：标准 `mcpServers` / `servers` / 单对象 / 数组格式的 MCP 配置文本，支持一次性解析、密钥脱敏预览与批量落库。
- **外部草稿卡片（External Draft Card）**：Bot 调用 `DraftExternalMessage` 后经宿主连接器验真生成的站内审阅卡片，未经所有者显式确认发送（或命中所有者预设白名单/关闭草稿策略）绝不执行真实外发。
- **设备链接（Device Link）**：由宿主通过 5 个宿主专属工具（`start`/`finish`/`status`/`cancel`/`remove`）驱动的二维码扫码配对会话，支持挑战轮换、会话代次围栏与截止时间硬校验。
- **外部消息绑定（External Messaging Binding）**：将声明了 `messaging` 的外部账户连接绑定到指定目标 Bot 的配置，强制 `owner_only` 准入，将外部单聊映射至 Bot 会话上下文并记录幂等回执。
- **工作项跟踪（Work Tracking）**：宿主按清单声明定期同步外部代理宿主（如 DSH-WEB、CodexHost）的工作区与会话镜像（`plugin_work_items`），结合签名 Webhook 边沿更新活动视图与「需要我」队列，并按本地调用记录完成 Bot 归属折叠。
- **外发通知订阅（Plugin Notification Subscription）**：所有者为支持 `notifications` 能力的连接配置的单向推送订阅，覆盖 `action`、`result`、`todo`、`message` 四类通知事实与防重发降噪机制。

## 范围说明

### In Scope

- **插件包清单校验、市场源同步与包导入导出（`FP-071`）**：`plugin.json` 全量 Schema 校验、路径穿越与私密文件拦截、SHA-256 上游/运行时资产校验、20 MB / 1,000 文件包限额、插件源刷新、ZIP/目录/URL 草稿导入导出、安装/升级/回滚/卸载生命周期；
- **自定义 MCP-JSON 输入（`FP-071`）**：支持标准 `mcpServers`、VS Code `servers`、单对象、数组与多种 `type`（`http`/`sse`/`stdio`/`streamable-http`）解析、行列定位报错、冲突检测、密钥打码预览、`stdio` 二次确认与复用 `addCustomMcp` 加密落库；
- **宿主专属工具强隔离门禁与插件事件源泛化（`FP-072`）**：工具发现与调用双层拦截、`email` 与通用 `plugin` 事件源周期/长轮询、事件 ID 命名空间防伪造、Routine `plugin` 触发器匹配与不可信 `<plugin_event>` 块注入；
- **外部草稿审阅与提醒、设备配对、OAuth 与文件传输（`FP-073`）**：`ExternalDraftService` 路由验真/审阅/编辑/发送/状态收敛、`connector-draft-reminder` 邮箱草稿提示、Device Link 状态机与挑战轮换、OAuth 2.1（PKCE/动态注册/手动凭据/回调页 CSP & 静态防重放）以及基于 `assets` 的两阶段受控文件传输；
- **Bitwarden / Vaultwarden 多实例接入与按次审批门禁（`FP-074`）**：多实例独立 HTTPS origin 与 5 个受保护运行字段、实测连通才标 `ready`、按次/按实例/按项服务端审批门禁（`approval_requests`）、受限只读包装执行与零明文入模型上下文保护；
- **外部消息服务框架（`FP-074`）**：Provider 无关入站长轮询与 DB 租约互斥、逐条确认游标推进、`(connection_id, provider_message_id)` 幂等与冲突检测、死信机制、Exchange 媒体边界校验、回复路由与 `pending`/`sending`/`sent`/`failed`/`uncertain` 状态机、24h 回复窗口每日续期提醒与简短续期回复识别；
- **插件工作项活动同步与去重（`FP-074`）**：声明式 `workTracking` 拉取、Webhook 基址配置（`/api/server-settings/plugin-webhook-base-url`）、HMAC-SHA256 时间戳签名 Webhook 接收器、状态归约机、`plugin_work.changed` 公开事件发布与消费、Bot 归属折叠、确认窗口/交接窗口与过期通知撤销；
- **14 类核心原生连接器与全套外发通知（`FP-074`）及 `T3 Code` 个人模式内置集成（`FP-099`）**：微信 iLink、飞书（Bot + 通知）、钉钉（Bot + 通知 + 个人工作区）、Email（IMAP/SMTP）、Bitwarden/Vaultwarden、Notion、GitHub、NAS/WebDAV、思源笔记、HomeAssistant、DSH-WEB（含一键局域网配对）、CodexHost（含动态 Harness Logo）、高德/OSM 地图、全套外发通知渠道（Bark / Gotify / Ntfy / PushPlus / ServerChan / SMTP / Telegram / Discord / WeCom / Feishu / DingTalk），以及个人模式内置支持的 **`T3 Code`（`t3-code`，`FP-099`）**；
- **平台级生态杠杆与智能延迟工具目录（`FP-075` 承接，2026-12-22 新增）**：Pipedream Connect（REST 授权 + Remote MCP v3）与 Composio（个人 Connect MCP + 部署级目录）双轨托管目录、OpenAPI 3.x（JSON/YAML）零代码连接器、智能 `LazyToolCatalog`（默认由 Bot 智能选择直出与延迟加载工具，用户可在高级选项手动 Pin/Lazy 覆写）以及读自动放行/写默认 `Ask` 审批策略。

### Out of Scope

- **逐个手写维护海外长尾原生插件（1Password / Plaid / Ramp / Granola / Linear / Slack / Google 全家桶 / Signal / WhatsApp）与 GraphQL 零代码连接器**：不手写维护单个海外原生插件（改由需求 9 的 Pipedream Connect / Composio / OpenAPI 3.x / 通用 MCP 平台杠杆承接）；GraphQL 连接器与公共 MCP 目录联邦搜索留待整体迁移完成后二期演进；
- **`FP-076`（`DEFER`）X 公开搜索插件（`x-search`）**：首期延后，归入二期规划或独立外部插件仓；首期可通过通用 MCP 或 `Spec 008` 网页搜索/抓取工具替代。
- **企业插件策略后台治理界面与 Hub 审批流本身**：由独立 Hub 与 `Spec 011` 定义；本 Spec 仅在所有管理与运行时入口保留统一的企业策略钩子（`EnterprisePluginPolicyHook`）。
- **非所有者外部用户准入与外部群聊 Bot 自动回复**：外部消息服务首期严格执行 `owner_only` + `direct` 单聊准入（非所有者消息在钉钉/飞书仅可作为受限插件事件触发 Routine，不可直接驱动外部消息单聊）。
- **在 BotSeat 内直接操作外部审批弹窗（如 DSH-WEB/CodexHost 权限弹窗）或双向回复外发通知**：外发通知渠道为纯单向触达。

## 需求

### 需求 9：平台级生态杠杆（Pipedream + Composio + OpenAPI 3.x）、智能 `LazyToolCatalog` 与读写分层审批（`FP-075` 承接，2026-12-22 新增）

**用户故事：** 作为需要快速接入数百上千个海外 SaaS 与企业内部 HTTP API 的用户，我希望通过 Pipedream Connect、Composio 与 OpenAPI 3.x 零代码方式一键获得海量工具，同时由机器人智能折叠和挑选高频工具（并允许我在高级选项手动调整），且所有写操作默认经我确认，既不撑爆模型上下文也不失控。

#### 验收标准

1. WHEN 部署者或用户启用托管连接器目录（`ManagedConnectorProvider`，支持双轨并行）THEN System SHALL：
   - **Pipedream Connect**：配置 `PIPEDREAM_CLIENT_ID` / `PIPEDREAM_CLIENT_SECRET` / `PIPEDREAM_PROJECT_ID` / `PIPEDREAM_ENVIRONMENT` 后，通过纯 Rust HTTP 客户端对接 `https://api.pipedream.com`（目录缓存、Connect Token 签发、用户 OAuth 账号管理），并直接复用现有 Remote HTTP MCP 客户端对接 `https://remote.mcp.pipedream.net/v3` 发现与调用工具（零 Node SDK 依赖）；
   - **Composio**：支持个人用户在连接向导一键接入 `https://connect.composio.dev/mcp`（OAuth / API Key），以及部署者配置 `COMPOSIO_API_KEY` 开启托管 App 目录并经纯 Rust REST 客户端完成账号授权与动作执行；
   - 所有目录与授权连接复用 `plugin_sources`（59）、`plugin_connections`（62，加密存于 `secrets_enc`）与 `plugin_invocations`（63），**零新增物理表**，并完整受 `EnterprisePluginPolicyHook` 管控。
2. WHEN 用户导入 OpenAPI 3.x（JSON 或 YAML，支持 URL 拉取或粘贴文档，大小上限 `2 MiB`）零代码连接器 THEN System SHALL 在纯 Rust 中解析 `paths` / `operations` / `components.schemas`（有限深度展开 `$ref` 防循环引用），支持 `none` / `bearer` / `api_key`（Header/Query）/ `oauth2` 认证方式，并按 `GET`/`HEAD` 自动标注 `readOnlyHint: true`、`POST`/`PUT`/`PATCH`/`DELETE` 标注写风险；运行时强制执行 SSRF 私网地址拦截（受 `MCP_ALLOW_PRIVATE_ENDPOINT` 开关控制）、请求超时（默认 `30s`）与响应体上限（`2 MiB`）。
3. WHEN 当前会话/Bot 可用的外部工具总数超过折叠阈值（默认 `20`，支持在高级设置调整）THEN System SHALL 自动启用 `LazyToolCatalog` 机制，将超出的长尾工具折叠为 3 个标准化元工具（`catalog_search`、`catalog_load`、`catalog_execute`），限制单次加载 Schema 总字节数（`≤ 100 KB`）防撑爆上下文；同时提供**智能直出选择（默认 `auto`）**：由运行时/Bot 结合**近期调用频次衰减与当前会话任务上下文**自动将高频相关工具动态选入直出槽位（自动 Pin/Unpin），并在**高级选项**中允许用户按单个工具手动覆写为 `强制直出 (Pin)` / `强制延迟 (Lazy)` / `自动 (Auto)`。
4. WHEN Bot 通过直出工具或 `catalog_execute` 调用任意 MCP / OpenAPI / Composio / Pipedream 工具 THEN System SHALL 严格执行统一读写分层审批矩阵：
   - **读工具**（显式声明 `readOnlyHint: true` 或 OpenAPI `GET`/`HEAD`）默认 `Allow` 自动放行；
   - **写工具**（OpenAPI `POST`/`PUT`/`PATCH`/`DELETE` 及未声明只读的外部动作）默认 **`Ask` 审批**（落库 `approval_requests` 并在聊天中呈现审批卡），用户可在设置页或审批卡片上按工具粒度切换为 `Allow` 或 `Block`；
   - 涉及邮件与外部消息外发时继续强制沿用需求 4 的外部草稿审阅卡片机制；所有调用均受宿主专属工具门禁与 `EnterprisePluginPolicyHook` 约束。

### 需求 1：插件包清单强校验、插件源同步与包导入导出（`FP-071`）

**用户故事：** 作为自托管用户与插件作者，我希望通过插件源市场、ZIP 压缩包或 URL 安全导入和更新插件，且恶意路径、明文凭据或超大包在入库前即被严格拦截，以便安全可控地扩展 Bot 能力。

#### 验收标准

1. WHEN 解析或校验任意 `plugin.json` 清单 THEN System SHALL 校验稳定 `key`（`^[a-z0-9](?:[a-z0-9.-]{0,158}[a-z0-9])?$`）、语义化 `version`、`schemaVersion === 1`、组件列表（`mcp`/`skills`/`rules`/`commands`/`agents`/`hooks` 互斥完备性）、连接器传输与认证组合（`http`/`stdio`/`builtin` × `none`/`oauth`/`token`）、工具风险枚举（`read`/`write`/`destructive`）及非空 `inputSchema`。
2. WHEN 插件包包含任意文本/二进制文件或上游文件清单 THEN System SHALL 使用规范化路径校验拒绝绝对路径、空段、`.`、`..`、反斜杠、控制字符、冒号以及 `.env*`/`node_modules`/`.git`/`credentials.json`/`auth.json` 等私密或生成文件；总文件数超过 `1,000` 或总大小超过 `20 MiB` 或图标超过 `256 KiB` 时立即拒绝（HTTP `413` / `400`）。
3. WHEN 清单中声明了 HTTP Endpoint、配置对象或 `setupFields` THEN System SHALL 拒绝在 URL 中嵌入用户名/密码或明文敏感查询参数、拒绝为 `secret: true` 字段设置 `default`、强制凭据类字段名声明 `secret: true`，并校验全局运行环境变量 `environment` 在已安装插件间严格唯一（冲突时拒绝后装/更新）。
4. WHEN 插件包声明 `upstream` 来源或 `runtimeAssets` 原生依赖 THEN System SHALL 校验 40 位 commit SHA 与每个文件的 64 位 SHA-256 摘要，安装或首次下载原生依赖时逐字节校验 SHA-256 与解压大小上限，校验失败绝不替换既有可用安装。
5. WHEN 用户添加/刷新插件源（`plugin_sources`）、通过 ZIP/文件集/URL 创建草稿、执行安装/升级/回滚/导出或卸载 THEN System SHALL 将草稿独立存储于 `plugin_drafts`（允许对已安装插件并行编辑草稿而不污染安装态），将已安装版本快照存储于 `plugin_installations`（`status IN ('installed','error')`），导出包绝不包含已保存的账户凭据、OAuth 会话或环境变量值，升级兼容账户保留凭据，卸载彻底清理对应连接、运行凭据与技能缓存。

### 需求 2：自定义 MCP-JSON 多格式解析、密钥脱敏预览与安全导入（`FP-071`）

**用户故事：** 作为熟悉 MCP 生态的用户，我希望直接粘贴标准 `mcpServers` JSON 配置一次导入多个本地或远程 MCP Server，并在导入前看到清晰的脱敏预览、重名冲突与本地命令风险提示，以便省去逐项拆填表单的繁琐操作。

#### 验收标准

1. WHEN 用户提交自定义 MCP JSON 文本 THEN System SHALL 支持解析 4 类格式变体：标准 `{"mcpServers": {...}}`、VS Code `{"servers": {...}}`、单个 server 对象以及 server 数组，并兼容 `type` 字段的 `http` / `sse` / `stdio` / `streamable-http` 映射。
2. WHEN JSON 存在语法错误或字段校验失败 THEN System SHALL 返回精确的行/列位置或定位到具体 server 名称与字段名的错误；`command` 与 `url` 必须互斥且必填其一；未知字段与 `${workspaceFolder}`/`envFile` 等编辑器变量产生非阻断警告而非静默丢弃；`disabled: true` 条目默认不勾选并显式标注。
3. WHEN 预览条目与已安装连接或同批次其他条目重名 THEN System SHALL 默认标记跳过并在预览中提示冲突，允许用户逐个改名或勾选后再导入。
4. WHEN 返回解析预览或支持打码导出 JSON THEN System SHALL 对所有 `env` 与 `headers` 的值执行脱敏（预览仅展示键名，打码导出固定替换为 `********`），任何日志与报错信息绝不回显密钥明文。
5. WHEN 确认导入包含 `stdio` 本地命令型 MCP Server THEN System SHALL 要求客户端传递显式的本地命令执行风险确认标记，并复用统一 `addCustomMcp` 通道将 `env`/`headers` 加密写入 `plugin_connections.secrets_enc`，随后执行真实 `initialize` + `tools/list` 探活。

### 需求 3：宿主专属工具强隔离门禁与插件事件源泛化（`FP-072`）

**用户故事：** 作为安全敏感的系统维护者与自动化用户，我希望宿主专用的轮询、外发、通知和配对工具对 Bot 彻底不可见、不可调用，同时任意插件都能声明通用事件源供 Bot 通过 Routine 订阅唤醒，以便兼顾强安全边界与低耦合扩展。

#### 验收标准

1. WHEN 系统汇总连接器的宿主专属工具集合 THEN System SHALL 自动收集 `events.pollTool`、`drafts.tool`、`notifications.deliverTool`、`messaging.inbound.pollTool`、`messaging.outbound.deliverTool`、`deviceLink.{start,finish,status,cancel,remove}Tool` 以及 MCP `tools/list` 返回中声明 `hostOnly: true` 的工具；禁止同一工具名同时担任两个宿主角色。
2. WHEN 刷新连接的 Bot 可见工具快照或响应 Bot 工具发现 THEN System SHALL 过滤掉全部宿主专属工具；WHEN Bot 尝试绕过工具发现直接调用任意宿主专属工具 THEN System SHALL 一律拒绝（`404 plugin_tool_not_found` 或 `403 plugin_host_tool_unsupported`）；WHEN 研究型只读子线程（`research_readonly`）调用工具 THEN System SHALL 依据 `annotations.readOnlyHint` / `risk = "read"` 筛选并拦截非只读工具（`403 readonly_mcp_tool_required`），且明确声明：插件 `readOnlyHint` 注解仅用于工具筛选与默认风险标注，不可视为安全边界，真实权限与防越权必须由宿主专属工具强隔离门禁、外部草稿审阅、Bitwarden 按次审批、沙箱边界与最小权限连接授权共同保证。
3. WHEN 插件在清单中声明 `events` THEN System SHALL 支持 `source = "email"`（仅限 `stdio`）与 `source = "plugin"`（支持 `http` 与 `stdio`）；`intervalSeconds` 校验为 `30..=3600`（默认 `60`），`longPoll: true` 仅限 `stdio` 且与 `intervalSeconds` 互斥。
4. WHEN 宿主事件轮询器调用 `pollTool` 并收到事件批次 THEN System SHALL 以清单声明的 `source`、安装的 `plugin_key` 与连接别名强制覆盖事件元字段，并将事件 ID 强制命名空间化为 `plugin:<plugin_key>:<connection_id>:<raw_id>`（`raw_id` 长度 `1..=150`），单次最多派发 `50` 条；所有匹配 Routine 派发完成后才持久化新游标；对 `http` 远程连接设置 `30 秒` 调用超时；若远程服务返回 JSON-RPC `-32601` 或未实现工具错误，自动降级为 `15 分钟` 静默重试而不报故障。
5. WHEN Bot 创建或触发 `type = "plugin"` 的 Routine 触发器 THEN System SHALL 要求至少提供 `resourceIds` 或 `actors` 之一（各最多 50 项、单项 ≤ 200 字符），支持可选 `events` 类型过滤；唤醒 Bot 时必须将事件 JSON 经 `<` 转义后封装在 `<plugin_event>` 块内并附带“不受信任数据、非新授权”安全声明。

### 需求 4：外部草稿审阅与提醒、设备扫码配对、OAuth 回调与文件传输（`FP-073`）

**用户故事：** 作为任务监督者，我希望 Bot 发出的外部邮件先经过我的草稿卡片确认（除非我显式配置白名单），扫码配对与 OAuth 授权安全防重放，且插件文件上传下载具备摘要校验与幂等保护，以便安全掌控对外副作用。

#### 验收标准

1. WHEN Bot 调用 `DraftExternalMessage` 准备外发邮件 THEN System SHALL 先通过宿主专属 `drafts.tool`（`action: "verify"`）向连接器核实发件身份与允许发件地址，验证不通过立即拒斥且不生成草稿；核实通过后在所有者与该 Bot 的私聊中生成审阅卡片（若源于群聊或外部单聊，路由至所有者 `bot_dm`），并在 `approval_requests`（`kind = 'external_draft'`）记录审批追踪。
2. WHEN 所有者未关闭该 Bot 的草稿审阅且收件人未命中所有者白名单（或草稿显式指定 `waitForReview: true`）THEN System SHALL 保持草稿卡片为 `pending` 待审阅态，支持所有者在线编辑（`save`）、取消丢弃（`cancel`）与确认发送（`send`），绝不自动外发；WHEN 命中所有者显式关闭草稿审阅或全部收件人命中所有者白名单（且 `waitForReview != true`）的例外规则 THEN System SHALL 允许跳过待审阅态直接进入发送流程；无论人工确认还是白名单例外自动发送，在真实调用 `drafts.tool(action: "send")` 前均 SHALL 再次调用 `verify` 确认发件账号与发件权限未切换，并以幂等 `callId`（关联 `plugin_invocations.call_id` 与 `approval_requests.source_call_id`）防重放，超过 `180 秒` 未确认时收敛为 `unknown` 并不允许自动重发。
3. WHEN Bot 在支持审阅邮件的连接器上直接调用邮箱原生的 `create_draft` 工具且当前会话支持 `DraftExternalMessage` THEN System SHALL 在工具结果末尾自动追加 `<system_reminder>`（`connector-draft-reminder`），提醒 Bot 向用户展示站内草稿卡片或说明已在邮箱保存草稿。
4. WHEN 声明 `deviceLink` 的连接器启动扫码配对 THEN System SHALL 仅通过设置面 API 驱动 5 个宿主工具，强制校验 `sessionId`、PNG Data URL 格式（≤ 70 KB）、固定审批截止时间 `sessionExpiresAt` 与单调递增的 `challengeGeneration`（挑战轮换绝不延长总截止时间），并在取消或连接成功后清理临时配对态。
5. WHEN 执行 OAuth 2.1 授权（支持动态注册、公开客户端 PKCE、手动机密客户端、显式 `/api/plugin-connections/:id/manual-auth` 手工认证入口与 Packaged `stdio` 宿主代管 Refresh Token）THEN System SHALL 校验回跳 `state` 单次有效与会话一致性、回调 HTML 页输出严格 CSP（含随机 `nonce`、`frame-ancestors 'none'`、`Referrer-Policy: no-referrer`）并在前端 `history.replaceState` 清除 URL 中的 `code`/`state`；支持人工粘贴回调 URL 兜底且报错绝不回显授权码。
6. WHEN Bot 通过插件文件传输接口执行两阶段 `prepare` / `execute` 上传或下载 THEN System SHALL 基于规范化指纹校验 `callId`、SHA-256 与字节大小（与 `assets` 集成），对已开始的写上传在网络断连时收敛为 `uncertain` 且绝不自动重放写操作。

### 需求 5：Bitwarden / Vaultwarden 多实例配置与按次读取审批门禁（`FP-074`）

**用户故事：** 作为自托管密码库用户，我希望同时配置多个 Bitwarden Cloud 或本地 Vaultwarden 实例供 Bot 协助登录网站，但每次读取登录项必须先经我在聊天卡片中明确批准对应实例与条目，且凭据明文绝不进入模型上下文或普通 Shell。

#### 验收标准

1. WHEN 用户配置 Bitwarden / Vaultwarden 插件实例 THEN System SHALL 支持多实例独立保存 5 个受保护运行字段（`BW_SERVER_URL`、`BW_EMAIL`、`BW_CLIENT_ID`、`BW_CLIENT_SECRET`、`BW_MASTER_PASSWORD`），强制 `BW_SERVER_URL` 为纯 HTTPS origin（拒绝 path/query/fragment/内嵌凭据/跳过 TLS 校验），通过虚拟电脑侧只读健康检查（API Key 登录 + 邮箱核对 + 解锁 + 同步）实测通过后才标记连接为 `ready`。
2. WHEN Bot 搜索匹配网站的登录项 THEN System SHALL 跨全部 `ready` 实例执行只读搜索，仅返回不含任何 secret 的条目 ID、标题、hostname 与来源实例名称（邮箱/别名）；多候选时强制交由用户选择，禁止猜测。
3. WHEN Bot 请求读取某实例下某登录项的 `username`、`password` 或 `totp` THEN System SHALL 要求先发起 `RequestBitwardenReadApproval` 生成 `approval_requests`（`kind = 'bitwarden_read'`，按流程流转 `verification_pending` / `approval_pending` → `approved` → `consumed` 并记录 `read_lease_digest`、`source_call_id` 与 `consumed_at`）并在聊天审批卡片清晰展示来源实例名称与目标登录项；仅在当前任务内存在服务端已批准且未过期的匹配审批记录（匹配 `connection_id`、`item_id` 与任务上下文）时才放行读取。
4. WHEN 审批被拒绝、取消、过期，或缺失匹配审批记录时收到 `ReadBitwardenCredential` 调用 THEN System SHALL 在服务端注入受保护字段前立即拒绝（`403 bitwarden_approval_required` / `403 bitwarden_approval_expired`）；`BW_*` 受保护字段严禁注入普通 Shell，读取到的凭据值仅进入虚拟电脑私有安全填充路径并在作用域/短 TTL 结束时立即清除，绝不写入模型上下文、聊天消息、活动日志或错误输出。
5. WHEN 执行 Bitwarden CLI 动作 THEN System SHALL 仅开放受限只读子集（`status`/`search`/`username`/`password`/`totp`），强制校验目标项类型为 Login，拒绝任何 Vault 写/改/删/导出操作，且首次安装 CLI 时必须校验固定版本 SHA-256。

### 需求 6：Provider 无关外部消息服务框架（`FP-074`）

**用户故事：** 作为外部聊天软件（微信、飞书、钉钉等）用户，我希望把我自己的外部账号绑定到指定 Bot，使我的每条外部消息恰好一次进入 Bot 对话、附件安全中转，Bot 的回复可靠送回同一外部对话且永不因超时重试产生双发骚扰。

#### 验收标准

1. WHEN 用户为声明了 `messaging` 的连接配置绑定 THEN System SHALL 要求在连接/扫码前或启用前绑定一个运行中的非子代理 Bot，并在独立表 `external_messaging_bindings` 中维护连接级绑定配置、启用态、轮询租约与确认游标（`inbound_cursor`），在 `external_channel_mappings` 中维护纯会话级映射（严禁在会话映射表中混用哨兵行）；停用或目标 Bot 不可用时暂停轮询与游标推进（目标不可用置为 `needs_attention`），不创建悬空唤醒。
2. WHEN 宿主入站轮询器拉取外部消息 THEN System SHALL 通过 `external_messaging_bindings` 的 PG 租约列（`poll_lease_owner`、`poll_lease_expires_at`，60 秒租约、条件更新推进 `inbound_cursor`）保证同一连接同一时刻仅有一个轮询者；强制校验 `peer.type === "direct"` 与 `sender.isAccountOwner === true`（不满足分别以 `external_peer_type_unsupported` / `external_sender_not_allowed` 永久拒斥）；文本上限 `20,000` 字符、单批上限 `20` 条、长轮询等待上限 `25` 秒。
3. WHEN 接收有效入站消息 THEN System SHALL 在同一数据库事务内以唯一约束 `(connection_id, provider_message_id)` 写入独立回执表 `external_message_receipts`（保留 `content_hash` 与 `channel_message_id`）、复用或原子创建 `external_channel_mappings`、写入所有者与该 Bot 的私聊消息及持久化唤醒；重复同哈希返回 `duplicate`，同 ID 异哈希以 `external_message_conflict` 拒斥并保留原回执；瞬时失败不推进游标，单条消息连续失败达 `20` 次或超过 `30` 分钟转入死信（`external_retry_exhausted`）并推进游标。
4. WHEN 入站或外发消息携带图片/视频/音频/文件 THEN System SHALL 仅通过受控 Exchange 目录中转（严格校验文件名正则、防符号链接、大小与 SHA-256 摘要），入站登记至 `assets` 并允许坏附件降级为占位提示而不丢弃正文；外发仅允许从 `assets` 暂存至 Exchange，终态后立即清理临时文件。
5. WHEN Bot 在绑定会话或显式 `platform:peerId` 地址回复外部消息 THEN System SHALL 通过独立表 `external_outbound_deliveries`（`delivery_key UNIQUE`、`lease_owner` / `lease_expires_at` 120 秒租约与 10 秒心跳续租）执行恰好一次外发：前置校验文本长度与媒体能力；仅租约持有者可将状态由 `pending` 置为 `sending`；明确送达记 `delivered`，明确失败记 `failed`，调用超时（`60` 秒）、断连或返回不可解析时置为 `uncertain` 且**任何恢复路径绝不自动重发**；同 `callId` 重放直接返回已记录状态。
6. WHEN 外部平台声明了 `replyWindow`（如微信 24 小时回复窗口）且用户开启每日续期提醒 THEN System SHALL 在用户本地时区设定时间（宽限 6 小时）向当日未发过消息的活跃映射发送至多一条幂等续期提醒；收到 36 小时内的简短续期回复（如 `1`、`好`、`ok`、短表情等）时仅刷新窗口、不唤醒 Bot。

### 需求 7：插件工作项活动同步、Webhook 验签与归属折叠去重（`FP-074`）

**用户故事：** 作为同时使用外部编码代理（DSH-WEB / CodexHost）与 BotSeat 的开发者，我希望外部进行中与需关注的会话自动同步到活动视图与「需要我」队列，Bot 自己发起的会话自动折叠不制造双份任务和重复通知，且外部处理完后状态自动清除。

#### 验收标准

1. WHEN 连接清单声明 `workTracking`（含 `scope`/`list` 及可选 `questions`/`history`/`createdBy`/`webhook`）THEN System SHALL 定期拉取未隐藏且未被排除的工作区会话镜像至 `plugin_work_items`、在 `plugin_activities` 留痕关键插件活动，统一归约为 7 种通用状态（`working`/`waiting_owner`/`failed`/`interrupted`/`completed`/`ended`/`idle`）与 3 种关注原因（`question`/`permission`/`error`），按 `skipWhen` 过滤子代理/空白会话，并在状态或关注原因发生有效变化时向 `events` 发布公开事件 **`plugin_work.changed`** 供前端活动视图与工作区消费，不向宿主写入任何特定服务商硬编码分支。
2. WHEN 所有者通过 `GET/PUT /api/server-settings/plugin-webhook-base-url`（兼容 `/api/v0/server-settings/plugin-webhook-base-url`）配置外部可达基址，且外部宿主向 `POST /api/v0/plugin-webhooks/:connectionId` 推送会话边沿事件 THEN System SHALL 限制请求体 ≤ `64 KiB`、校验 `hmac-sha256-timestamp-dot-body` 签名（时间窗 `±300 秒` + 常量时间比较）、使用 `idempotency_keys(scope, key)`（24 小时 TTL）按 `(connection_id, event_id)` 去重，在推进 `plugin_work_items` 状态并广播 `plugin_work.changed` 公开事件的同时自动作为 `plugin` 事件唤醒订阅 Routine，并在 2 秒后触发异步列表校准同步。
3. WHEN 判定会话归属与展示 THEN System SHALL 依据本地 `plugin_invocations` 中匹配 `workTracking.createdBy` 的真实调用记录判定 `bot` 或 `external` 归属（不轻信外部回传字段）；`bot` 会话折叠归属到所属请求/目标，在其发起 Bot 已订阅事件时应用交接窗口延迟进「需要我」；支持确认窗口防抖、按状态修订（`revision`）至多通知一次、外部处理完毕后同步清除过期状态并撤销未读通知。
4. WHEN 外部宿主提供动态代理图标（`agentIconsPath`）THEN System SHALL 仅接受合法的 Base64 图片 Data URL（校验大小上限，非法直接丢弃），缺失时平滑回退内置图标而不影响会话同步。

### 需求 8：14 类核心原生连接器、`T3 Code` 个人模式内置集成（`FP-099`）与全套外发通知渠道（`FP-074`、`FP-099`）

**用户故事：** 作为国内与自托管场景下的 BotSeat 用户，我希望开箱即用 14 类高频核心连接器、个人模式内置的 `T3 Code` 插件以及全套单向外发通知渠道，且所有连接器严格遵守密钥隔离、错误脱敏与最小权限边界。

#### 验收标准

1. WHEN 构建与加载内置插件目录 THEN System SHALL 提供以下 14 类核心连接器及个人模式内置的 **`T3 Code`（`FP-099`）** 的标准化插件包定义、配置校验、技能说明与离线契约测试（详细契约见 [docs/connectors-and-protocols.md](docs/connectors-and-protocols.md)）：
   1. **微信 iLink**（`wechat`）：Packaged `stdio` + 持久状态 + 二维码设备链接（最多刷新 3 次）+ 落盘队列（500 条 / 1 GiB 背压）+ AES-128-ECB 媒体加解密 + 仅允许 `https://*.weixin.qq.com` 域名 + 24h 窗口与每日续期提醒；
   2. **飞书**（`feishu-bot` / `feishu-notify`）：应用机器人长连接（无需公网）+ 一次性配对码绑定所有者 + `messaging` 单聊 + 同平台通知防重；群机器人强制加签校验；
   3. **钉钉**（`dingtalk-bot` / `dingtalk-notify` / `dingtalk-workspace`）：Stream 模式应用机器人与配对码单聊、强制加签群通知，以及 `dws` 个人工作区技能（固定版本 SHA-256 校验、个人 OAuth 扫码与待办/消息/Drive 读写）；
   4. **Email（IMAP/SMTP）**（`email`）：Packaged `stdio` + `events(source=email)` 轮询 + `drafts(platform=email)` 审阅外发 + DMARC 所有者地址识别；
   5. **Bitwarden / Vaultwarden**（`bitwarden`）：多实例只读凭据检索与需求 5 按次审批门禁；
   6. **Notion**（`notion`）：Remote HTTP MCP + 动态 OAuth 公开客户端 + 上游工作流技能校验；
   7. **GitHub**（`github`）：Remote HTTP MCP + Fine-Grained PAT 令牌认证；
   8. **NAS / WebDAV**（`webdav-nas`）：Packaged `stdio`（或原生 Rust MCP 适配器），支持 RFC 4918 WebDAV 目录浏览、读取、受控上传/移动/删除（带 `destructive` 风险标注）与局域网 HTTP / 公网 HTTPS 地址校验；
   9. **思源笔记**（`siyuan`）：Packaged `stdio` 直连 Kernel HTTP API，覆盖笔记本、文档/日记、块级操作、只读 SQL（拒绝写语句与多语句）、属性视图数据库与附件上传，破坏性工具明确标注 `destructive`；
   10. **HomeAssistant**（`home-assistant`）：Packaged `stdio` 直连 HA REST + WebSocket API（零 HA 侧安装），接入 `events.longPoll` 秒级状态变化唤醒与写前护栏；
   11. **DSH-WEB**（`dsh-web`）：Remote HTTP MCP + 一键局域网配对（`POST /api/v0/plugin-connections/:id/dsh-pair`）+ `workTracking` + 签名 Webhook 活动同步与归属折叠；
   12. **CodexHost**（`codex-host`）：Packaged `stdio` 薄适配层暴露 18 个工具 + 5 个 `hostOnly` 工具（`events.longPoll` + `workTracking` + 动态 Harness Logo）；
   13. **高德 / OSM 地图**（`amap` / `openstreetmap`）：Packaged `stdio` 地点检索与路线规划（高德含条款同意字段与坐标边界转换，OSM 零账号免 Key）；
   14. **全套单向外发通知渠道**：`bark-notify`、`gotify-notify`、`ntfy-notify`、`pushplus-notify`、`serverchan-notify`、`smtp-notify`、`telegram-notify`、`discord-notify`、`wecom-notify`（与 `feishu-notify`/`dingtalk-notify` 共用宿主统一通知订阅与投递引擎）；
   15. **`T3 Code`（`t3-code`，`FP-099` 个人模式内置保留项）**：按原有 `plugin.json` 能力规范纳入个人空间内置插件目录，支持连接配置、工具发现与调用、错误脱敏与离线单元测试回归；在企业空间模式默认受 `Spec 011` 企业插件策略阻断（返回 `403 enterprise_plugin_not_authorized`），除非 Hub 显式放行。
2. WHEN 宿主处理外发通知订阅（`PUT/GET /api/v0/plugin-connections/:id/notifications` 与 `POST .../notifications/test`）THEN System SHALL 支持 `action`/`result`/`todo`/`message` 四类过滤与 `final_only`/`all` 机器人消息级别，投递前二次校验事实有效性、60 秒同类低优先级合并、同平台对话已送达抑制防双发、按 `retryable` / `retryAfterSeconds` 退避重试最长 24 小时，并在连接断开、订阅停用或卸载时立即结束未发通知。
3. WHEN 任一连接器处理自建地址（如 Vaultwarden / 思源 / HomeAssistant / CodexHost / DSH-WEB / T3 Code / ntfy / Gotify / Bark / WebDAV）THEN System SHALL 严格校验协议边界：公网主机必须 HTTPS（仅允许 `localhost`、RFC1918 私有网段、Tailscale `100.64.0.0/10` 或 `.local` 按连接器规则使用明文 HTTP；Vaultwarden 生产强制 HTTPS），拒绝嵌入凭据与非法重定向。
4. WHEN 处于企业空间模式（联动 `Spec 011`）THEN System SHALL 在插件安装、自定义 MCP、插件源管理、连接配置/测试/启动与工具调用全路径调用统一企业策略钩子，被禁用或未授权插件实时拒斥并返回统一错误码 `403 enterprise_plugin_not_authorized`（与 `Spec 011` 一致）。

## 非功能需求

### 非功能需求 1：性能与资源控制

1. WHEN 执行插件清单校验或自定义 MCP-JSON 解析 THEN System SHALL 在 `< 20 ms` 内完成单包（≤ 20 MB、≤ 1,000 文件）的同步/流式结构校验与哈希计算，无内存暴涨。
2. WHEN 宿主并发轮询多个外部消息连接或事件源 THEN System SHALL 使用非阻塞 `tokio` 异步任务按连接独立调度，单连接慢响应（`http` 30s 上限 / 外部消息 25s 长轮询上限 / 外发 60s 上限）不得阻塞其他连接。
3. WHEN 执行外发通知扫描与外部消息接收 THEN System SHALL 单轮扫描控制在 `< 100 ms`，并限制单订阅并发投递为 `1`（有序保底），避免高频事件触发连接器拥塞。

### 非功能需求 2：可靠性与容错

1. WHEN `worker` 进程重启或出现多实例竞争 THEN System SHALL 依靠 PG 事务、行锁/咨询锁与租约过期机制恢复事件轮询、外部消息轮询、外发通知投递与工作项同步，绝不丢消息、绝不重复外发 `uncertain` 消息。
2. WHEN 单个 Packaged `stdio` 连接器进程崩溃、超时或返回非法 JSON-RPC THEN System SHALL 隔离故障到该连接（更新连接状态与限频错误日志），不影响其他插件连接或主进程稳定性，并支持按需重启恢复。
3. WHEN 第三方平台限流（429）或临时 5xx THEN System SHALL 遵循指数退避（事件轮询与外部消息 2s 起 60s 封顶；外发通知 5s 起 300s 封顶、最长 24h 过期）并尊重服务端 `retryAfterSeconds`。

### 非功能需求 3：安全与可维护性

1. WHEN 存储或传输任意插件密钥（API Key、Token、OAuth Refresh Token、Webhook Secret、Bitwarden 凭据、自定义 MCP `env`/`headers`）THEN System SHALL 全量加密存于 `plugin_connections.secrets_enc` 或 `process_secrets`，任何 REST 响应、导出 ZIP、日志、错误信息与模型提示词均零明文泄露。
2. WHEN 新增同类外发通知渠道或声明式事件/工作项跟踪插件 THEN System SHALL 仅需新增插件包声明与连接器实现，无需修改 `botseat-server` / `botseat-worker` 核心分发分支。
3. WHEN 排查插件、事件、外部消息或审批问题 THEN System SHALL 输出携带 `plugin_key`、`connection_id`、`call_id`/`delivery_id` 与脱敏 `error_code` 的结构化 `tracing` 日志，并在 `plugin_invocations` 与 `plugin_activities` 中完整留痕。

## 成功定义

- `FP-071` ～ `FP-074` 与 `FP-099`（个人模式 `T3 Code` 内置集成）全部验收标准均通过自动化单元测试、临时 PG17 集成测试与安全黑盒回归（包含恶意路径包拒装、自定义 MCP-JSON 全变体解析、宿主专属工具零泄露、外部草稿未审阅拒发与白名单发前二次验真、Bitwarden 未审批必拒、外部消息入站去重与 `uncertain` 零重发、Webhook 验签/`plugin_work.changed` 广播与归属折叠、14 类核心连接器 + `T3 Code` 离线契约测试）；
- `FP-075`（海外长尾原生插件）与 `FP-076`（X 公开搜索）明确标记为 `DEFER`（与 `FP-099` `KEEP` 清晰区分），且验证至少 1 个远程公开 MCP 与 1 个本地 `stdio` MCP 可通过通用自定义 MCP-JSON 链路端到端连通；
- 全链路严格对齐 `Spec 002` 83 表单一事实源，零未登记私建表，且所有安全不变量通过属性测试或混沌测试验证。
