# 设计文档 - 插件扩展体系、MCP、外发通知与外部消息

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 新增 **§2.3.7 平台级生态杠杆与智能 `LazyToolCatalog` 设计**（零新增表，复用表 `59～63`）：在 `crates/botseat-plugins` 增补 `ManagedConnectorProvider`（Pipedream Connect REST + Remote MCP v3 与 Composio 双轨）、纯 Rust `OpenApiConnector`（OpenAPI 3.x JSON/YAML）、智能 `LazyToolCatalog`（`catalog_search`/`catalog_load`/`catalog_execute` + Bot 智能自动 Pin/Unpin + 用户高级手动覆写）与统一按工具读写审批门禁（读自动放行、写默认 `Ask`，可切 `Allow`/`Block`）。

## 1. 概述

### 1.1 目标

- 在 `crates/botseat-plugins` 中构建零运行时污染、可独立单测的纯 Rust 插件领域内核：统一覆盖清单强校验（`plugin.json`）、路径安全与 SHA-256 校验、自定义 MCP-JSON 多格式解析与脱敏预览、宿主专属工具计算与过滤、外部消息协议校验与状态归约机；
- 在 `botseat-server` 与 `botseat-worker`（合并运行于单一 `worker` 容器）中提供完整的插件管理 REST API、OAuth 2.1 回调与 PKCE 引擎、设备扫码配对（Device Link）、外部草稿审阅与提醒（`ExternalDraftService` + `connector-draft-reminder`）、Bitwarden 按次审批门禁、插件事件泛化轮询、Provider 无关外部消息收发、工作项活动同步与 Webhook 验签以及外发通知分发引擎；
- 严格基于 [Spec 002 核心领域模型与 PG17 数据库基座（83 表单一事实源）](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的独立物理表（`59 plugin_sources` ～ `71 process_secrets` 共 13 张域 7 独立表，含 `plugin_drafts`、`plugin_activities`、`external_messaging_bindings`、`external_message_receipts`、`external_outbound_deliveries`、`approval_requests`，以及跨城复用表 `03 system_settings`、`05 idempotency_keys`、`14 saved_skills`、`15 channels`、`17 channel_messages`、`33 events`、`35 outbox_deliveries`、`37 assets`）完成零冗余、无哨兵行的清晰存储设计；
- 完整落地 14 类高频核心原生连接器与全套单向外发通知渠道（`FP-074`），正式纳入 **`FP-099`（`T3 Code` 插件个人模式内置集成）**，并自 2026-12-22 起通过**平台级生态杠杆（Pipedream Connect + Composio 双轨 + OpenAPI 3.x 零代码连接器 + 智能 `LazyToolCatalog`）**统一承接 `FP-075`（仍不手写维护单个海外长尾原生插件）；`FP-076`（X 公开搜索）与 GraphQL 连接器留待二期演进。

### 1.2 覆盖需求

- `requirements.md` 需求 1、需求 2（`FP-071`）
- `requirements.md` 需求 3（`FP-072`）
- `requirements.md` 需求 4（`FP-073`）
- `requirements.md` 需求 5、需求 6、需求 7、需求 8（`FP-074`、`FP-099`）
- `requirements.md` 非功能需求 1 ～ 3；Out of Scope 明确对齐 `FP-075`（`DEFER`）与 `FP-076`（`DEFER`）

### 1.3 技术约束

- **核心 Crate 分层**：
  - `crates/botseat-core`：提供统一错误模型（`AppError`）、事件信封（`ProductEvent`，含 `plugin_work.changed` 公开事件）、空间与企业策略 Trait（`EnterprisePluginPolicyHook`）；
  - `crates/botseat-plugins`：负责清单解析校验、自定义 MCP-JSON 解析器、宿主工具隔离器、MCP HTTP（Streamable HTTP / SSE）与 stdio 协议客户端、外部消息线协议、工作项状态归约机、外发通知模板与 14 类核心连接器 + `T3 Code`（`FP-099` 个人模式内置）目录注册；
  - `crates/botseat-db`：负责 PG17 异步仓储（`sqlx`）、咨询锁/行锁、加密凭据字段读写（AES-256-GCM 信封加密）与 `external_message_receipts`/`external_outbound_deliveries`/`outbox_deliveries`/`idempotency_keys` 事务封装；
  - `crates/botseat-server`：暴露 `/api/v0/plugins*`、`/api/v0/plugin-connections*`（含 `POST .../configure` 与 `POST .../manual-auth`）、`/api/v0/plugin-drafts*`、`/api/v0/plugin-sources*`、`/api/v0/server-settings/plugin-webhook-base-url`、`/api/v0/plugin-oauth/callback`、`/api/v0/plugin-webhooks/:id`、`/api/v0/channel-messages/:mid/external-draft` 等端点（同时兼容 `/api/*` 前缀）；
  - `crates/botseat-worker`：承载后台周期协调器 `Spec010BackgroundCoordinator`（驱动 `PluginEventPoller`、`ExternalInboundPoller`、`ExternalDeliveryService`、`ExternalReminderService`、`PluginWorkSyncer`、`PluginNotificationDispatcher`）以及 `NativeAgentLoop` 插件工具桥接（`DbPluginToolBridge`）；
  - `crates/botseat-computer`：后续增强形态中用于沙箱容器侧代理托管 Packaged `stdio` MCP 子进程、校验并缓存 `runtimeAssets`、维护受控 `exchange/{inbound,outbound}` 媒体交换目录以及承接 Bitwarden 浏览器安全填充消费端（当前个人模式单机形态采用下述 `env_clear()` 白名单隔离直跑，详见下节边界说明）。
- **双容器网络与权限约束（含个人模式单机 `stdio` 隔离边界与演进形态）**：
  - **企业空间**：服务端（`worker` / `botseat-server`）**严禁**执行任何本地 `stdio` MCP 子进程，凡涉及 `stdio` 传输一律在入口返回 `403 enterprise_stdio_forbidden`（仅允许经 Hub 审批的远端 HTTP MCP 或后续 `computer` 沙箱控制面执行）；
  - **个人空间（当前首期实现形态）**：单机部署下经用户二次确认（`confirmStdioExecution: true`）后直跑受控本地 `stdio` 子进程（含内置 `botseat-connector <plugin-key>` 多路复用二进制），进程启动**强制**先执行 `.env_clear()` 清除宿主全部敏感环境变量（绝不泄露 `DATABASE_URL`、`BOTSEAT_AUTH_SECRET`、`BOTSEAT_CONTROL_TOKEN` 等服务端密钥），仅注入安全基础白名单（`PATH`、`HOME`、`TMPDIR`、`LANG`、`LC_ALL`）及插件显式声明并解密的 `env` 键值；将 `stdio` 迁入 `botseat-computer` 沙箱代理隔离登记为后续安全增强形态；
  - 全部 `plugin_connections` 均绑定 `ownerUserId` 强制所有者隔离；OpenAPI 3.x 规格与 `ToolPermissionGate` 权限覆写持久化于 PG17（复用 `plugin_connections.config` 与 `system_settings(namespace = 'tool_catalog')` 原子 `jsonb_set`，零新增物理表）。
- **企业策略联动约束**：所有插件写操作、连接启停、配置保存与运行时调用必须经过 `EnterprisePluginPolicyHook`（个人模式默认放行，企业模式交由 `Spec 011` 实现的 Hub 策略校验实时拦截）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Clients["桌面端 / Web / 移动端 / Routine 引擎"]

    subgraph Worker["worker 容器（单进程）"]
        Routes["botseat-server 插件/OAuth/Webhook 路由\n+ EnterprisePluginPolicyHook"]
        CorePlugins["botseat-plugins 内核\n清单校验 · MCP-JSON解析 · 宿主工具隔离门禁\n外部消息协议 · 工作项归约机 · 通知渲染"]
        Services["核心业务服务\nPluginLifecycle · OAuth2.1 · DeviceLink\nExternalDraftService · BitwardenApprovalGate\nConnectorFileTransfers · ExternalMessaging"]
        BgLoops["botseat-worker 后台协程\nPluginEventPoller · ExternalInboundPoller\nExternalReminder · PluginWorkSyncer · NotificationDispatcher"]
        PG[("PostgreSQL 17（Spec 002 83 表）\nplugin_{sources,installations,drafts,connections,invocations,work_items,activities}\nexternal_{messaging_bindings,channel_mappings,message_receipts,outbound_deliveries}\napproval_requests · outbox_deliveries · assets · idempotency_keys · events")]
    end

    subgraph Computer["computer 容器（沙箱执行侧）"]
        McpHost["Stdio MCP 进程管理器\n+ runtimeAssets 校验缓存 + Exchange 媒体目录"]
        BwWrap["Bitwarden 私有受限执行器\n(仅接收已审批短期受保护凭据)"]
        Connectors["Packaged 连接器\n微信/飞书/钉钉/Email/思源/HA/CodexHost/T3 Code(个人)/WebDAV/地图/外发通知"]
    end

    RemoteMcp["Remote HTTP MCP\nNotion · GitHub · DSH-WEB · 自定义 MCP"]
    ExternalIm["外部平台\n微信 iLink · 飞书 · 钉钉 · IMAP/SMTP · 11类通知渠道"]

    Clients --> Routes
    Routes --> Services
    Services --> CorePlugins
    Services --> PG
    BgLoops --> CorePlugins
    BgLoops --> PG
    Services & BgLoops -->|Remote HTTP MCP| RemoteMcp
    Services & BgLoops -->|内部控制面 RPC / 媒体流| McpHost
    Services -->|审批放行后单次调用| BwWrap
    McpHost --> Connectors
    Connectors --> ExternalIm
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-plugins::manifest` | `plugin.json` 全量校验、路径规范化与私密文件黑名单、20 MB / 1,000 文件限额、`upstream`/`runtimeAssets` SHA-256 校验 | 原始 JSON / 压缩包文件表 | 合法 `PluginDefinition` 或确定性校验错误 |
| `botseat-plugins::custom_mcp` | 4 类 MCP-JSON 变体解析、行列错误定位、冲突检测、密钥打码预览与导出 | 原始 JSON 字符串、已存在连接名集合 | `CustomMcpImportPreview`（脱敏）与待落库配置列表 |
| `botseat-plugins::host_gate` | 汇总宿主专属工具集合、过滤 Bot 工具快照、校验调用权限（含 `research_readonly`） | 连接器清单、MCP 工具列表、调用上下文 | 过滤后 `BotVisibleTools` 或 `403/404` 拒斥 |
| `botseat-plugins::mcp_client` | 统一 MCP 客户端（Remote Streamable HTTP/SSE + Computer 代理 stdio），处理超时与 `AbortSignal` | 连接配置、工具名、参数 JSON | 结构化 `McpCallResult` |
| `botseat-server::plugin_oauth` | OAuth 2.1（PKCE、动态注册、手动凭据、Packaged 宿主代管 Refresh Token）与安全回调 HTML 页 | 授权启动请求 / 回调 Query / 手动回调 URL | 加密保存的 OAuth 凭据或 CSP 受保护 HTML 页 |
| `botseat-server::external_draft` | 外部草稿创建前 `verify`、审批卡片写入、在线编辑/发送/丢弃、二次 `verify`、`connector-draft-reminder` 注入 | `DraftExternalMessage` 工具调用 / 用户卡片动作 | 草稿状态更新、`approval_requests` 留痕与投递结果 |
| `botseat-server::bitwarden_gate` | Bitwarden 多实例连通实测、跨实例只读检索、`RequestBitwardenReadApproval` 与 `ReadBitwardenCredential` 强门禁 | 实例配置、审批决策、读取请求 | 仅在审批有效时将受保护字段派发至 `computer` 私有执行器 |
| `botseat-worker::event_poller` | `email`/`plugin` 事件周期与长轮询、事件 ID 命名空间化、Routine 匹配派发与 15 分钟静默降级 | 就绪连接与游标 | Routine 唤醒（`<plugin_event>` 块）与游标推进 |
| `botseat-worker::external_msg` | 外部消息入站长轮询、DB 租约互斥、幂等回执、Exchange 媒体登记、回复外发租约与每日续期提醒 | 连接绑定（`external_messaging_bindings`）、入站批次、Bot 回复 | `channel_messages`、`external_message_receipts`、唤醒作业、`external_outbound_deliveries` 状态 |
| `botseat-worker::work_sync` | 声明式 `workTracking` 拉取、HMAC-SHA256 Webhook 接收、状态归约、Bot 归属折叠、活动留痕与过期状态清理 | 外部工作区/会话/Webhook 请求 | `plugin_work_items` / `plugin_activities` 更新，并向 `events` 发出且供前端消费 `plugin_work.changed` 公开事件 |
| `botseat-worker::notify_dispatch` | 外发通知订阅管理、4 类通知事实渲染、60s 合并、同平台对话防双发与 24h 指数退避重试 | `outbox_deliveries`（`topic = plugin_notification`） | 通知投递回执与订阅诊断状态 |

### 2.3 关键流程

#### 2.3.1 插件包清单校验与自定义 MCP-JSON 导入流程（`FP-071`）

1. **包导入校验**：用户上传 ZIP（流式读取硬上限 `20 MiB`）、提交文件映射或提供源 URL；`manifest::validate_package` 逐一检查路径合法性（`safe_package_path`）、屏蔽私密文件（`.env*`/`node_modules`/`.git`/`credentials.json`/`auth.json`）、校验文件数 `≤ 1,000`、总解压字节 `≤ 20 MiB`、图标 Base64 长度 `≤ 256 KiB`、`upstream` 40 位 SHA 与每个文件 64 位 SHA-256。
2. **字段与环境冲突检验**：核查所有 `setupFields` 与连接 `setup.fields`，禁止 `secret: true` 字段携带 `default`，强制疑似密钥键名标记 `secret: true`，并对比现有已安装插件确保所有全局 `environment` 变量名零冲突。
3. **自定义 MCP-JSON 解析**：输入 JSON 经 `serde_json` 解析（保留行列号错误定位），归一化 `mcpServers` / `servers` / 单对象 / 数组为统一 `Vec<ParsedMcpServer>`；校验 `command` 与 `url` 互斥，将 `env` 与 `headers` 的明文值剔除并转换为预览脱敏视图（仅显示键名，导出替换为 `********`），标记重名冲突、未知字段警告、`disabled: true` 与 `stdio` 风险提示。
4. **加密落库与探活**：用户确认导入（含 `stdio` 二次确认标志）后，逐个写入 `plugin_installations`（标记自定义 MCP 来源）与 `plugin_connections`，将 `env`/`headers` 加密写入 `secrets_enc`，随即异步触发 `initialize` + `tools/list` 探活并刷新 Bot 可见工具快照。

#### 2.3.2 宿主专属工具强隔离门禁与插件事件源泛化流程（`FP-072`）

1. **宿主工具集合计算（单一事实源）**：`host_gate::collect_host_tools(connector, discovered_tools)` 合并 6 类声明式字段（`events.pollTool`、`drafts.tool`、`notifications.deliverTool`、`messaging.inbound.pollTool`、`messaging.outbound.deliverTool`、`deviceLink.{start,finish,status,cancel,remove}Tool`）及工具发现返回中 `_meta["hostOnly"] == true` 或 `_meta["botseat/hostOnly"] == true` 的工具名；清单校验阶段禁止同一工具名跨角色复用。
2. **双层拦截**：
   - **发现层**：连接就绪同步 `tool_snapshot` 到 `plugin_connections.config.tool_snapshot` 时即剔除所有宿主工具，Bot 永远看不到这些工具；
   - **调用层**：`PluginInvocations::invoke` 在校验 `host_tool == false`（即 Bot 来源）时，先验证目标工具存在 `tool_snapshot` 且**不在** `collect_host_tools` 中；任何匹配 `deviceLink.*Tool` 的调用直接返回 `403 plugin_host_tool_unsupported`，其他未授权宿主工具返回 `404 plugin_tool_not_found`；`research_readonly` 上下文进一步基于 `annotations.readOnlyHint` / `risk == "read"` 预筛并拦截非只读工具（`403 readonly_mcp_tool_required`）。**安全边界说明**：插件侧自报的 `readOnlyHint` 声明仅用于工具筛选与风险提示，不可当作真实权限隔离保证；真实权限控制由宿主专属工具强隔离门禁、外部草稿审阅、Bitwarden 按次审批、沙箱边界与最小权限连接授权（Token/OAuth Scope）共同保障。
3. **事件轮询与 Routine 唤醒**：`PluginEventPoller` 按连接 `config.event_cursor` 与租约时间戳条件抢占连接（`intervalSeconds` 周期或 `longPoll: true` 20s 长轮询，远端 HTTP 超时 30s）；收到事件后以清单 `source`、安装 `plugin_key` 和连接 `account_label` 强行覆写元字段，将事件 ID 命名空间化为 `plugin:<plugin_key>:<connection_id>:<raw_id>`（最多取前 50 条），派发至全部匹配的 `routines`（`trigger_config.type == "plugin"`），全部派发完成后才更新游标；唤醒文本将事件 JSON 经 `<` 转义包裹于 `<plugin_event>` 并声明不受信任数据。

#### 2.3.3 外部草稿审阅、提醒与安全外发流程（`FP-073`）

1. **创建前验真**：Bot 调用 `DraftExternalMessage` 时，`ExternalDraftService` 解析目标连接，通过宿主专属 `drafts.tool` 发送 `{ action: "verify", draft }` 校验发件身份与允许发件人地址列表；验真失败直接返回 `409 draft_unavailable` / `409 draft_route_unverified`，不落库草稿。
2. **路由与审阅卡片落库**：若源自群聊或 `external_dm`，卡片自动路由至所有者与该 Bot 的 `bot_dm`；在 `channel_messages` 写入 `metadata.type = "external-draft"`，并同步创建 `approval_requests`（`kind = 'external_draft'`, `status = 'pending'`, `source_call_id` 唯一索引）。**所有者白名单例外**：仅当 `waitForReview != true` 且命中该 Bot 的“关闭草稿审阅”或“收件人全部在所有者白名单内”策略时，跳过待审阅卡片直接进入 `sending` 流程。
3. **所有者动作与防重放发送**：所有者通过 `POST /api/v0/channel-messages/:mid/external-draft` 执行 `save`/`cancel`/`send`/`refresh`/`approval`。**无论人工点击 `send` 还是命中白名单例外自动发送**，进入 `sending` 前均先获取行锁把状态原子切为 `sending` 并记录 `sendStartedAt`，**强制再次调用 `drafts.tool(action: "verify")` 确认发件账号与权限未在审阅/排队期间变更**，再以固定幂等 `callId = draft-send:<message_id>:send` 调用 `drafts.tool(action: "send")`；若进程重启或超时超过 `180 秒` 仍无确定回执，依据 `plugin_invocations(call_id)` 核查，仍无法确认则收敛为 `unknown` 并告知 Bot 禁止自动重发。
4. **邮箱原生草稿提醒**：当 Bot 在已声明 `drafts.platform == "email"` 的连接上直接调用 `create_draft` 且成功返回时，响应后置拦截器自动附加 `<system_reminder>`，引导 Bot 视情况向用户展示站内 `DraftExternalMessage` 卡片。

#### 2.3.4 Bitwarden / Vaultwarden 多实例按次审批门禁流程（`FP-074`）

1. **多实例实测与隔离存储**：每个 Bitwarden 实例对应一条 `plugin_connections` 记录（`plugin_key = 'bitwarden'`），5 个字段（`BW_SERVER_URL` 强制纯 HTTPS origin、`BW_EMAIL`、`BW_CLIENT_ID`、`BW_CLIENT_SECRET`、`BW_MASTER_PASSWORD`）全部作为受保护凭据加密存于 `secrets_enc`（绝不写入普通 Shell 环境变量）。连接测试时通过 `computer` 侧私有 wrapper 在临时隔离目录执行 `status`（API Key 登录 + 邮箱核对 + 解锁 + 同步），仅验证通过后置连接为 `ready`。
2. **只读搜索与审批申请**：Bot 调用 `SearchBitwardenItems` 跨全部 `ready` 实例搜索匹配目标 hostname 的 Login 条目，结果仅含 `{ connectionId, accountLabel, itemId, title, uris }`，不含任何凭据；随后 Bot 必须调用 `RequestBitwardenReadApproval`，服务端在 `approval_requests` 写入 `kind = 'bitwarden_read'` 记录（绑定 `owner_user_id`、`bot_id`、`run_id`、`source_call_id`、`connection_id`、`item_id`、目标字段与过期时间 `expires_at`，初始 `status = 'approval_pending'`），并向所有者发送展示来源实例名称的交互审批卡片。
3. **服务端硬门禁放行与作用域清除**：所有者批准后 `approval_requests.status` 更新为 `approved` 并签发绑定该次读取的 `read_lease_digest`。Bot（或同任务内授权的 `computerUse` 子代理）调用 `ReadBitwardenCredential` 时，服务端事务内校验 `approval_requests` 存在匹配的 `approved`、未过期且 `read_lease_digest` 合法的记录；按次消费完成后将记录原子推进至 `consumed` 并写入 `consumed_at`；临时解密的受保护字段仅注入单次 `computer` 私有 wrapper 进程完成读取，并将凭据值直接写入浏览器安全填充通道（带短 TTL 内存缓存与作用域结束自动擦除），任何结果、日志和错误路径均严禁向模型上下文或普通 Shell 暴露明文。

#### 2.3.5 外部消息入站恰好一次与外发不确定态保护流程（`FP-074`）

1. **入站长轮询与去重**：`ExternalInboundPoller` 以 `5s` 周期扫描 `external_messaging_bindings` 中 `enabled = true` 的绑定，为每个连接维护单一 `tokio` 任务，通过条件更新抢占 `poll_lease_owner` / `poll_lease_expires_at`（`60s` PG 租约）；调用宿主工具 `messaging.inbound.pollTool({ cursor: inbound_cursor, limit: 20, waitMs: <=25000 })`。每条消息先校验 `peer.type == "direct"` 与 `sender.isAccountOwner == true`，再检查独立回执表 `external_message_receipts`（唯一约束 `(connection_id, provider_message_id)`）：同 `content_hash` 直接判 `duplicate`，异哈希记 `external_message_conflict` 拒斥。
2. **媒体交换与事务落盘**：含媒体时通过 `computer` 受控 Exchange 流式拉取字节、校验大小与 SHA-256 并写入 `assets`（单附件失败降级为正文占位提示，不丢整条消息）。随后在单个 PG 事务内：按 `hashtext('external-peer:<conn>:<peer>')` 加事务咨询锁 → 写入 `external_message_receipts` → 复用或按 `external_messaging_bindings.bot_id` 自动创建 `external_channel_mappings`（唯一约束 `(connection_id, external_chat_id)`）→ 在目标 Bot 的私聊频道写入 `channel_messages`（附带 `metadata.external`）→ 创建持久唤醒。仅在消息到达终态（`accepted`/`duplicate`/`rejected`/`dead_letter`）后才通过 CAS 条件更新推进 `external_messaging_bindings.inbound_cursor`；单条瞬时失败达 `20` 次或持续 `30` 分钟后转入死信并推进游标。
3. **回复外发与 `uncertain` 铁律**：Bot 在绑定会话或显式 `platform:peerId` 回复时，先在同一事务写 `channel_messages` 与独立外发表 `external_outbound_deliveries`（`delivery_key UNIQUE`、`status = 'pending'`、`lease_owner` / `lease_expires_at` 120s 租约 + 10s 心跳续租）。前置校验文本上限与媒体支持后，从 `assets` 暂存到 Exchange；仅租约持有者可将 `pending` 原子推进至 `sending` 并调用 `messaging.outbound.deliverTool`（60s 超时）。收到明确成功记 `delivered`（记录 `provider_message_id`），明确失败记 `failed`；遇到超时、进程中断、租约过期恢复（原态为 `sending`）或不可解析响应一律记为 `uncertain` 并回写 `channel_messages.metadata.externalDelivery`，**任何路径绝不自动重发**。
4. **24h 窗口每日续期提醒**：`ExternalReminderService` 每 60s 按用户本地时区检查开启提醒且 `reply_window_hours IS NOT NULL` 的 `external_messaging_bindings`；到达设定时间（6h 宽限窗内）且当日 `external_channel_mappings.last_inbound_at` 无入站消息、且未写入 `window_reminder_sent_at` 时，按幂等 `delivery_key = reminder:<binding_id>:<yyyy-mm-dd>:<mapping_id>` 发送至多一条提醒；36h 内收到简短确认回复（如 `1`/`ok`/`好`/`[微笑]`）时仅刷新窗口时间而不唤醒 Bot。

#### 2.3.6 外发通知分发与防双发流程（`FP-074`）

1. **事实入队**：当系统产生 `action`（待决策/待验收/待人工/操作卡片）、`result`（目标完结/失败）、`todo`（紧急待办/晨报）或 `message`（机器人消息）通知事实时，按已开启的订阅（存于 `plugin_connections.config.notification_subscription`）写入 `outbox_deliveries`（`topic = plugin_notification`），并在 60 秒窗口内合并同一订阅的同一目标低优先级事实。
2. **有序认领与投递前二次校验**：`PluginNotificationDispatcher` 每 `2s` 扫描到期记录，回收超过 `120s` 的僵死 `delivering` 项，按订阅串行认领（同订阅并发度 = 1）。投递前在事务内二次校验：① 事实是否仍有效（已读/已决策/已取消则放弃）；② 若为同平台聊天消息且 `external_msg` 已送达或 `uncertain`，直接以 `delivered_by_conversation` 结束防双发（仍在发送中则延迟 5s 重查）；③ 若订阅为 `final_only` 且消息尚未结算，暂挂等待结算。
3. **投递与退避**：渲染纯文本结构（截断保标题与结尾提示）后调用宿主工具 `notifications.deliverTool`。返回 `sent` 清除订阅错误并记最近成功时间；返回 `failed` 且 `retryable: true` 时按 `retryAfterSeconds` 或指数退避（`5s` 起、`300s` 封顶）重排，超过 `24 小时` 则标记 `delivery_expired` 终止；`retryable: false`（如签名/关键词/白名单错误）立即停止重试并展示原因。

#### 2.3.7 平台级生态杠杆（Pipedream + Composio + OpenAPI 3.x）与智能 `LazyToolCatalog`（`FP-075`，2026-12-22 新增）

1. **双轨托管目录适配器（`crates/botseat-plugins/src/managed_catalog/`）**：
   - **`PipedreamConnector`**：通过纯 Rust `reqwest` 访问 `https://api.pipedream.com`（缓存 App 目录 10 分钟、签发 Connect Token、管理用户连接账号），并将工具发现与执行直接委托给既有 `McpTransportRouter` 连接 `https://remote.mcp.pipedream.net/v3`（零 Node SDK 依赖）；
   - **`ComposioConnector`**：同时支持个人 Connect Remote MCP（`https://connect.composio.dev/mcp`）与部署级 `COMPOSIO_API_KEY` REST 目录，凭据均加密存于 `plugin_connections.secrets_enc`。
2. **纯 Rust OpenAPI 3.x 零代码连接器（`crates/botseat-plugins/src/openapi/`）**：
   - 解析 JSON / YAML 格式的 OpenAPI 3.0/3.1 文档（单文档 `≤ 2 MiB`，`$ref` 解析带环检测与最大深度 16），将每个 `operationId`（缺失时按 `method + path` 规范生成）转换为标准 `ToolSpec`，自动按 HTTP 方法派生只读标记（`GET`/`HEAD` → `readOnlyHint: true`，其余为写风险）；
   - 运行时执行器共享统一 SSRF 防护客户端（默认拒绝私网与云元数据 IP，受 `MCP_ALLOW_PRIVATE_ENDPOINT` 开关控制）、`30s` 超时与 `2 MiB` 响应上限。
3. **智能 `LazyToolCatalog` 与动态 Pin/Lazy 编排（`crates/botseat-plugins/src/lazy_catalog.rs`）**：
   - 汇总当前 Bot 所有已授权外部工具（剔除宿主专属工具后），当总数 `≤ threshold`（默认 `20`）时全量直出；超过阈值时激活延迟目录：
     - **直出槽位分配算法**：先放用户高级选项手动标为 `Pin` 的工具（跳过手动标为 `Lazy` 的工具）；剩余直出槽位由 **`AutoToolSelector`** 按「近期调用频次指数衰减得分 + 当前会话意图关键词匹配度」自动择优填充（Bot 亦可在运行中动态建议升格高频工具）；
     - **延迟目录三元工具**：其余全部工具归入按应用分组的延迟索引，暴露 `catalog_search(query?, group?)`、`catalog_load(tool_ids[])`（单批 Schema 上限 `100 KB`）与 `catalog_execute(tool_id, args)`；
   - **配置落库（0 新增表）**：用户的工具级覆写（`pin_mode: auto | pin | lazy`）、工具权限策略（`permission: default | allow | ask | block`）与折叠阈值直接保存在 `plugin_connections.config` JSONB 及 `system_settings(namespace = 'tool_catalog')` 中。
4. **统一读写审批执行门禁**：
   - 无论工具经由直出调用还是 `catalog_execute` 触发，均统一过 `ToolPermissionGate`：`block` 直接拒绝；`allow` 直接执行；`default` 时按只读标记自动分流（读工具放行、写工具走 `ask`）；命中 `ask` 时写入 `70 approval_requests`（`kind = 'plugin_tool_write'`）挂起等待所有者在聊天卡片确认（支持勾选“以后对该工具始终放行”一键更新为 `allow`）；邮件/消息类外发工具仍强制走 §2.3.3 外部草稿卡片。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 8

- `ManifestValidator`（`crates/botseat-plugins/src/manifest.rs`）：纯函数清单校验器、路径安全检查与 SHA-256 资产清单校验。
- `CustomMcpParser`（`crates/botseat-plugins/src/custom_mcp.rs`）：4 类 MCP-JSON 变体解析、行列诊断、冲突计算与密钥打码器。
- `HostToolFence`（`crates/botseat-plugins/src/host_gate.rs`）：宿主专属工具提取、Bot 快照过滤、调用权限守卫（含 `research_readonly`）。
- `McpTransportRouter`（`crates/botseat-plugins/src/transport.rs`）：按 `http`/`stdio`/`builtin` 统一调度工具发现与执行，管理连接健康与 `runtime_generation`。
- `PluginOAuthManager` & `DeviceLinkManager`（`crates/botseat-server/src/services/plugin/`）：OAuth 2.1 状态机、PKCE/Token 加密轮换、CSP 回调页与 Device Link 挑战轮换状态机。
- `ExternalDraftService`（`crates/botseat-server/src/services/external_draft.rs`）：草稿验真、卡片状态机、审批流与 `connector-draft-reminder` 拦截器。
- `BitwardenApprovalGate`（`crates/botseat-server/src/services/bitwarden_gate.rs`）：多实例校验、只读检索代理与基于 `approval_requests` 的硬门禁。
- `ExternalMessagingEngine`（`crates/botseat-worker/src/external_messaging/`）：入站长轮询、幂等入账、Exchange 媒体流桥接、外发租约状态机与每日续期提醒。
- `PluginWorkSyncEngine`（`crates/botseat-worker/src/plugin_work/`）：声明式 `workTracking` 同步、HMAC Webhook 接收、状态归约机、Bot 归属折叠与动态图标校验。
- `PluginNotificationEngine`（`crates/botseat-worker/src/plugin_notifications/`）：订阅配置、4 类事实渲染、同平台防双发与 24h 退避投递器。

### 3.2 数据结构

覆盖需求：1 ～ 8

#### 3.2.1 `PluginManifest`（插件清单结构，存于 `plugin_installations.manifest`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `schema_version` | `u8` | 是 | 清单模式版本 | 固定为 `1` |
| `key` | `String` | 是 | 全局唯一插件标识 | `^[a-z0-9](?:[a-z0-9.-]{0,158}[a-z0-9])?$` |
| `version` | `String` | 是 | 语义化版本号 | SemVer 正则校验 |
| `components` | `Vec<ComponentKind>` | 是 | 启用组件清单 | 枚举 `mcp\|skills\|rules\|commands\|agents\|hooks` |
| `connections` | `Vec<PluginConnectorDef>` | 是 | 连接器声明（≤ 50） | 含 `transport`/`auth`/`endpoint`/`events`/`drafts`/`device_link`/`messaging`/`notifications`/`work_tracking` |
| `skills` | `Vec<PluginSkillDef>` | 是 | 技能声明（≤ 200） | 正文 ≤ 1 MB，`agents` 枚举子集 |
| `setup_fields` | `Vec<PluginFieldDef>` | 否 | 插件级运行字段 | 声明 `environment` 须全库唯一；`secret: true` 禁止 `default` |
| `upstream` | `Option<UpstreamPin>` | 否 | 上游来源锁定 | 40 位 SHA + 每文件 64 位 SHA-256（≤ 1,000 文件） |

#### 3.2.2 `CustomMcpImportPreview`（自定义 MCP-JSON 脱敏预览）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `servers` | `Vec<ParsedMcpPreviewItem>` | 是 | 归一化后的 server 预览列表 | 每项含 `name`、`transport`、`command`/`url`、`env_keys`、`header_keys`（无明文值）、`disabled`、`conflict`、`requires_stdio_confirm`、`warnings` |
| `masked_export_json` | `String` | 是 | 打码导出 JSON | 所有 `env`/`headers` 敏感值统一替换为 `"********"` |
| `errors` | `Vec<ParseDiagnostic>` | 是 | 语法或字段校验诊断 | 含 `line`、`column`、`server_name`、`field`、`code`、`message` |

#### 3.2.3 `ExternalMessageEnvelope`（外部消息标准化入站信封）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `ack_cursor` | `String` | 是 | 本条消息确认游标 | 非空，≤ 2048 字符 |
| `provider_message_id` | `String` | 是 | 外部平台消息唯一 ID | 1..=256 字符，无损保留 64 位整数字符串 |
| `peer` | `ExternalPeer` | 是 | 会话对象 `{ id, type, display_name? }` | 首期仅准入 `type == "direct"` |
| `sender` | `ExternalSender` | 是 | 发送者 `{ id, is_account_owner, display_name? }` | 首期仅准入 `is_account_owner == true` |
| `text` | `String` | 是 | 消息文本 | ≤ 20,000 字符 |
| `occurred_at` | `DateTime<Utc>` | 是 | 发送时间 | 超前于当前时间则截断为 `now` |
| `media` | `Vec<ExternalInboundMedia>` | 否 | 入站媒体列表（≤ 100） | 含 `exchange_name`（受控正则）、`byte_size`、`sha256`、`mime_type` |
| `media_failures` | `Vec<MediaFailure>` | 否 | 连接器侧下载/解密失败项（≤ 100） | 转写为正文占位提示 |

#### 3.2.4 `BitwardenApprovalPayload`（存于 `approval_requests.request_payload`，`kind = 'bitwarden_read'`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `connection_id` | `Uuid` | 是 | 目标 Bitwarden 实例连接 ID | 必须为 `ready` 状态实例 |
| `account_label` | `String` | 是 | 来源实例展示名（邮箱或别名） | 审批卡片强制展示 |
| `item_id` | `String` | 是 | Vault Login item ID | 非空 |
| `item_title` | `String` | 是 | 登录项标题（不含密码） | 非空 |
| `target_hostname` | `String` | 是 | 目标网站主机名 | 用于核对与审计 |
| `fields` | `Vec<BitwardenFieldKind>` | 是 | 申请读取的字段集合 | 枚举子集 `username\|password\|totp` |
| `task_scope_id` | `String` | 是 | 当前任务/运行作用域 ID | 同任务同实例同项有效，跨任务失效 |

#### 3.2.5 `PluginNotificationDeliveryInput`（通知宿主工具入参）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `delivery_id` | `Uuid` | 是 | 对应 `outbox_deliveries.id` | 供连接器幂等或追踪 |
| `category` | `Enum(action\|result\|todo\|message\|test)` | 是 | 通知分类 | 影响 ntfy/Gotify/Bark 优先级 |
| `title` | `String` | 是 | 通知标题（纯文本） | 超长按连接器 `maxTextChars` 截断 |
| `body` | `String` | 是 | 通知正文（纯文本，无 @/Markdown） | 固定以“请打开 BotSeat 处理”结尾 |
| `occurred_at` | `DateTime<Utc>` | 是 | 事实发生时间 | RFC 3339 UTC |

### 3.3 接口契约

覆盖需求：1 ～ 8（全量端点明细、错误码与 14 类连接器矩阵见 [docs/connectors-and-protocols.md](docs/connectors-and-protocols.md)）

#### 3.3.1 插件源、安装与自定义 MCP-JSON 接口

- 类型：`HTTP REST`
- 路径或标识：
  - `GET /api/v0/plugins`、`GET /api/v0/plugin-management`、`GET /api/v0/plugins/composer?botId=<uuid>`
  - `POST /api/v0/plugins/install`、`DELETE /api/v0/plugins/:key`、`POST /api/v0/plugins/:key/{update,rollback}`、`PUT /api/v0/plugins/:key/environment`
  - `POST /api/v0/plugins/custom-mcp/preview`（解析脱敏预览）、`POST /api/v0/plugins/custom-mcp`（批量/单条加密导入）
  - `POST /api/v0/plugin-drafts/{archive,import,url}`、`PUT/DELETE /api/v0/plugin-drafts/:id`、`POST /api/v0/plugin-drafts/:id/install`、`GET /api/v0/{plugins,plugin-drafts}/:key/export`
  - `GET/POST /api/v0/plugin-sources`、`PUT/DELETE /api/v0/plugin-sources/:id`、`POST /api/v0/plugin-sources/:id/refresh`
- 校验：所有写接口先执行 `EnterprisePluginPolicyHook`；`/plugin-drafts/archive` 严格限制 `Content-Length` 与流读取字节 ≤ `20 MiB`；自定义 MCP 导入含 `stdio` 时校验 `confirmStdioExecution: true`。
- 错误：`400 invalid_manifest`、`400 custom_mcp_parse_error`、`403 enterprise_plugin_not_authorized`、`409 plugin_env_conflict`、`413 plugin_package_too_large`。

#### 3.3.2 连接配置、OAuth、手工认证、设备配对与工具测试接口

- 类型：`HTTP REST` / `OAuth Browser Redirect`
- 路径或标识（`/api/v0/...` 与 `/api/...` 等价兼容）：
  - `GET /api/v0/plugin-connections/status?id=<uuid>...`（单次上限 50 个 ID）
  - `GET/PUT /api/v0/plugin-connections/:id/configuration`、`POST /api/v0/plugin-connections/:id/configure`（提交配置向导与密钥更新）、`POST /api/v0/plugin-connections/:id/{connect,disconnect,restart,test,accounts}`、`PATCH/DELETE /api/v0/plugin-connections/:id/account`
  - `POST /api/v0/plugin-connections/:id/authenticate`、`POST .../authenticate/{callback,manual,cancel}`、`POST /api/v0/plugin-connections/:id/manual-auth`（显式手工认证/粘贴凭据或回调入口）、`GET /api/v0/plugin-oauth/callback`
  - `POST /api/v0/plugin-connections/:id/device-link/{poll,cancel}`
  - `POST /api/v0/plugin-connections/:id/dsh-pair`（DSH-WEB 一键局域网配对）
- 校验：`/configuration` 与设置接口绝不回显密钥明文，仅返回 `configured: bool` 与 `SecretEdit`（`keep`/`replace`/`clear`）；OAuth 回调与 `manual-auth` 严格校验 `state` 无重复 Query 参数且绑定原会话，报错绝不回显授权码或令牌。
- 错误：`400 plugin_oauth_state_invalid`、`400 plugin_link_session_invalid`、`403 enterprise_plugin_not_authorized`、`409 plugin_connection_not_ready`、`409 dsh_pairing_unsupported`。

#### 3.3.3 外部草稿、外部消息绑定、通知订阅、Bitwarden 审批、Webhook 与公开事件接口

- 类型：`HTTP REST` / `Signed Webhook` / `Public Event Stream`
- 路径或标识（`/api/v0/...` 与 `/api/...` 等价兼容）：
  - `POST /api/v0/channel-messages/:mid/external-draft`（`action: save|send|cancel|refresh|approval`）
  - `GET/PUT/DELETE /api/v0/plugin-connections/:id/messaging`
  - `GET/PUT /api/v0/plugin-connections/:id/notifications`、`POST /api/v0/plugin-connections/:id/notifications/test`
  - `POST /api/v0/approvals/:id/{approve,deny}`（承载 `bitwarden_read` 审批卡片裁决）
  - `GET/PUT /api/v0/server-settings/plugin-webhook-base-url`（配置与读取插件 Webhook 外部基址，持久化于 `system_settings(namespace = 'automation_webhook_settings')`）
  - `POST /api/v0/plugin-webhooks/:connectionId`（公开但强制 HMAC-SHA256 签名验证）
  - `GET /api/v0/plugin-work`、`POST /api/v0/plugin-work/:workId/acknowledge`（所有者在「需要我」确认已处理，仅更新本地 `acked_revision`）
  - **公开事件 `plugin_work.changed`**：由 `PluginWorkSyncer`、`PluginWebhookReceiver` 与 `/plugin-work/:workId/acknowledge` 事务写入 `33 events` 表并通过实时事件流广播，负载包含 `{ connectionId, pluginKey, workItemId, externalId, state, attention, revision, changedAt }`，供前端活动面板、侧边栏计数与工作区视图实时消费刷新。
- 校验：Webhook 请求体 ≤ `64 KiB`、时间戳偏差 `≤ 300s`、常量时间 HMAC 验签；外部消息绑定校验目标 Bot 运行中且非子代理；通知订阅校验连接声明了 `notifications`。
- 错误：`401 invalid_webhook_signature`、`403 bitwarden_approval_required`、`403 enterprise_plugin_not_authorized`、`409 draft_route_unverified`、`409 external_binding_required`、`413 webhook_payload_too_large`。

## 4. 数据与状态模型

### 4.1 数据关系（严格对齐 `Spec 002` 83 表单一事实源）

本 Spec **不新增任何未在 `Spec 002` 登记的物理表**，全部数据精确对应 [002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 域 7 独立物理表（`59` ～ `71`）与跨城复用表：

| `Spec 002` 物理表（编号） | 本 Spec 承载职责 | 关键字段与约束（单一事实源） |
| --- | --- | --- |
| `59 plugin_sources` | 插件市场源目录与本地目录缓存 | `id`, `name`, `kind`, `url`, `enabled`, `last_synced_at`, `catalog_cache (JSONB)` |
| `60 plugin_installations` | 已安装插件版本快照（**不再存放草稿**） | `id`, `plugin_key (UNIQUE)`, `version`, `source_id`, `status CHECK (status IN ('installed','error'))`, `manifest (JSONB)`, `install_path`, `sha256` |
| `61 plugin_drafts` | 独立插件草稿表（允许已安装插件并行编辑草稿） | `id`, `plugin_key`, `source_kind`, `manifest (JSONB)`, `archive_sha256`, `validation_errors (JSONB)`, `status` |
| `62 plugin_connections` | 插件多账号连接实例、配置、加密凭据、设备配对态与事件轮询租约 | `id`, `plugin_key`, `account_label`, `status`, `config (JSONB: { values, tool_snapshot, runtime_generation, event_cursor, work_allowed_scope_ids, notification_subscription, instructions })`, `secrets_enc (BYTEA)`, `device_link_state (JSONB)`, `poll_lease_owner`, `poll_lease_expires_at`, `last_error` |
| `63 plugin_invocations` | 插件工具调用幂等记录、执行审计、Bot 归属追溯与文件传输两阶段状态 | `id`, `call_id (TEXT UNIQUE NOT NULL)`, `connection_id`, `bot_id`, `run_id`, `tool_name`, `status CHECK (status IN ('running','completed','failed'))`, `duration_ms`, `error`, `created_at`, `completed_at` |
| `64 plugin_work_items` | 外部代理宿主（DSH-WEB / CodexHost）会话活动镜像与去重修订 | `id`, `connection_id`, `external_id`, `agent_type`, `bot_id`, `state`, `attention`, `summary (JSONB)`；唯一索引 `(connection_id, external_id)` |
| `65 plugin_activities` | 插件连接与工具/工作项活动留痕表 | `id`, `connection_id`, `plugin_key`, `bot_id`, `kind`, `summary`, `payload (JSONB)`, `created_at` |
| `66 external_messaging_bindings` | 独立连接级外部消息绑定、入站游标、轮询租约与回复窗口配置（**彻底取代哨兵行**） | `id`, `platform`, `connection_id (UNIQUE)`, `bot_id (UUID NOT NULL FK -> bots.id ON DELETE CASCADE, INDEX)`, `enabled`, `inbound_cursor`, `poll_lease_owner`, `poll_lease_expires_at`, `reply_window_hours`, `config (JSONB)` |
| `67 external_channel_mappings` | 纯会话级 `(connection_id, external_chat_id)` → `(bot_id, channel_id)` 映射 | `id`, `platform`, `connection_id`, `external_chat_id`, `bot_id`, `channel_id`, `last_inbound_at`, `window_reminder_sent_at`；唯一索引 `(connection_id, external_chat_id)` |
| `68 external_message_receipts` | 独立外部消息入站幂等回执表 | `id`, `connection_id`, `provider_message_id`, `content_hash`, `channel_message_id`, `received_at`；**唯一索引 `(connection_id, provider_message_id)`** |
| `69 external_outbound_deliveries` | 独立外部消息外发状态与租约表（`uncertain` 终态严禁自动重发） | `id`, `connection_id`, `mapping_id`, `delivery_key (UNIQUE)`, `source_message_id`, `status CHECK (status IN ('pending','sending','delivered','failed','uncertain'))`, `lease_owner`, `lease_expires_at`, `provider_message_id`, `payload (JSONB)`, `attempts`, `last_error` |
| `70 approval_requests` | 统一高风险门禁：Bitwarden 按次读取审批（`bitwarden_read`）与外部草稿审批（`external_draft`） | `id`, `kind`, `owner_user_id`, `bot_id`, `run_id`, `channel_id`, `message_id`, `source_call_id (TEXT UNIQUE NULL)`, `status CHECK (status IN ('verification_pending','approval_pending','pending','approved','denied','expired','consumed'))`, `policy_version`, `read_lease_digest`, `request_payload`, `decision_payload`, `expires_at`, `decided_at`, `consumed_at` |
| `71 process_secrets` | 插件级与系统级长期命名受保护运行环境变量 | 复合主键 `(owner_key, name)`、`bot_id`、`protected`、`secret_enc (BYTEA)` |
| *跨城复用表*：`05 idempotency_keys`、`35 outbox_deliveries`、`33 events`、`37 assets`、`03 system_settings`、`15 channels`/`17 channel_messages`、`14 saved_skills` | 分别承接 Webhook 去重与通用接口幂等（复合主键 `(scope, key)`）、单向外发通知队列（`topic = 'plugin_notification'`）、公开事件广播（含 `plugin_work.changed`）、媒体与文件传输存储、`plugin-webhook-base-url` 与通知订阅设置、外部草稿卡片与 `external_dm`、插件技能缓存 | 均严格复用 `Spec 002` 原定义，零私自扩表 |

### 4.2 状态流转

#### 4.2.1 插件连接状态机（`plugin_connections.status`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `disconnected` | 未连接或已主动断开 | 新建账号、用户 `disconnect` 或字段更新重置 | 启动 OAuth/DeviceLink 进入 `needs_auth`，或直接连接成功进入 `ready` |
| `needs_auth` | 等待 OAuth 授权、二维码扫码或会话过期需重连 | 启动认证、Token 刷新失效、微信 `-14` 过期 | 认证/配对完成进入 `ready`，取消回到 `disconnected`，凭据作废进入 `revoked` |
| `ready` | 已就绪且通过健康/工具探活 | `initialize` + `tools/list`（或 Bitwarden `status`）通过 | 断开进入 `disconnected`，持续探测失败进入 `error`，认证过期进入 `needs_auth` |
| `error` | 运行时故障、配置错误或网络不可达 | 启动失败、健康探活连续异常 | 用户修复配置并重连进入 `ready`/`needs_auth`，或断开进入 `disconnected` |
| `revoked` | 凭据已吊销或被企业策略强制禁用 | 上游吊销 Token 或企业策略撤销 | 仅重新授权或策略解禁后可回到 `disconnected`/`needs_auth` |

#### 4.2.2 设备配对状态机（`plugin_connections.device_link_state`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `idle` | 无进行中的扫码会话 | 初始、取消、完成或过期清理后 | 调用 `deviceLink.startTool` 进入 `pending` |
| `pending` | 二维码已展示，等待扫码确认（支持挑战轮换 `challengeGeneration++`） | `startTool` 返回 `sessionId`、`qrCodeDataUrl`、`expiresAt` | 扫码确认 `linked = true` 进入 `ready`；超过固定 `sessionExpiresAt` 进入 `expired`；用户调用 `cancel` 回到 `idle`；`sessionId` 不匹配忽略为 `stale` |
| `ready` / `expired` | 配对终态 | 确认成功或总截止时间到期 | 清理临时 `device_link_state`，成功时连接升迁为 `ready` |

#### 4.2.3 外部草稿卡片状态机（`channel_messages.metadata.cardState` & `approval_requests`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending` | 等待所有者审阅或编辑 | `DraftExternalMessage` 验真通过落库 | 用户点击发送进入 `sending`；用户取消进入 `dismissed` |
| `sending` | 已锁定并正在调用连接器发送 | 所有者点击 `send` 或命中免审白名单 | 连接器明确成功进入 `sent`；发送前校验失败可退回 `pending`；连接器明确失败进入 `failed`；超时 `>180s` 无法确认进入 `unknown` |
| `sent` / `dismissed` / `failed` / `unknown` | 草稿终态 | 发送完成、丢弃、明确失败或结果不明 | 终态不可再次发送；`unknown` 严禁自动重试 |

#### 4.2.4 外部消息外发状态机（`69 external_outbound_deliveries`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending` | 已写入 Bot 消息并创建外发租约（`lease_owner`/`lease_expires_at`），尚未调用连接器 | Bot 回复或每日续期提醒事务提交 | 租约持有者前置校验通过进入 `sending`；前置校验不通过或租约过期回收进入 `failed`（`external_delivery_abandoned`） |
| `sending` | 正在调用 `messaging.outbound.deliverTool`（60s 超时） | 仅持有有效租约的发送方 CAS 成功 | 明确成功进入 `delivered`；明确失败进入 `failed`；超时/断连/租约过期恢复/结果不可解析进入 `uncertain` |
| `delivered` / `failed` / `uncertain` | 外发终态 | 投递完成或结果不明 | **`uncertain` 与所有终态永不自动重发**；同 `delivery_key` / `callId` 重放直接返回已记录终态 |

#### 4.2.5 Bitwarden 按次读取审批状态机（`70 approval_requests`，`kind = 'bitwarden_read'`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `approval_pending`（兼容 `pending`） | 审批卡片已发送至所有者，等待裁决 | Bot 调用 `RequestBitwardenReadApproval`（写 `source_call_id`） | 所有者点击批准进入 `approved`（写 `read_lease_digest`）；拒绝/关闭进入 `denied`；超过 `expires_at` 进入 `expired` |
| `approved` | 已授权在当前任务作用域读取该实例的该登录项 | 所有者显式批准 | 单次读取放行完毕进入 `consumed`（记录 `consumed_at`）；任务结束或 `expires_at` 到期自动失效（`expired`） |
| `consumed` / `denied` / `expired` | 已消费、拒绝或失效终态 | 读取消费完成、拒绝或过期 | 任何后续 `ReadBitwardenCredential` 必拒，须重新发起审批 |

## 5. 错误处理

### 5.1 错误类型

- `ManifestValidationError`（`400` / `413`）：非法插件 key/version、路径穿越、私密文件、超出 20 MB / 1,000 文件限额、SHA-256 不匹配、环境变量名冲突、宿主工具角色冲突。
- `CustomMcpParseError`（`400`）：JSON 语法错（含行列号）、`command`/`url` 缺失或同时存在、非法传输类型、未确认 `stdio` 风险。
- `HostGateForbiddenError`（`403` / `404`）：Bot 试图调用宿主专属工具、研究只读线程调用写工具、企业策略禁用插件、Bitwarden 未审批或审批过期。
- `ExternalWorkflowConflictError`（`409`）：草稿路由验真失败、账号在审阅期变更、外部消息绑定缺失/目标不可用、重放冲突 `plugin_call_conflict`、`plugin_call_outcome_unknown`。
- `WebhookSecurityError`（`401` / `413`）：HMAC 签名失败、时间戳超 `±300s`、负载超 `64 KiB`。
- `UpstreamTransportError`（`502` / `503`）：远程 MCP 不可达、Computer 控制面断开、外部平台限流（`429`）或 5xx。

### 5.2 错误响应格式

严格沿用 `Spec 001` 与 `Spec 002` 全仓统一错误信封：

```json
{
  "error": {
    "code": "bitwarden_approval_required",
    "message": "Reading credentials from this Bitwarden instance requires owner approval for the selected item.",
    "retryable": false,
    "details": {
      "connectionId": "01941234-5678-7abc-8def-0123456789ab",
      "itemId": "login-item-001"
    }
  }
}
```

### 5.3 处理策略

1. **输入验证与脱敏优先**：清单、MCP-JSON、配置字段与 Webhook 签名在触碰数据库或调用连接器前即完成校验；所有错误构建函数通过集中脱敏器（redactor）过滤已登记密钥、Authorization Header、Webhook URL Token 与 OAuth `code`。
2. **明确区分可重试与不可重试**：外部消息入站瞬时错误（DB 抖动、Computer 暂不可达、媒体暂不可读）保留游标按 `2s → 60s` 退避，达 `20` 次或 `30` 分钟转死信；外发通知仅对 `retryable: true` 执行 `5s → 300s` 退避（24h 封顶），对签名/白名单/地址无效立即终止。
3. **写副作用防重放铁律**：外部草稿发往连接器后、外部消息外发进入 `sending` 后、插件文件上传已启动后，若发生超时或网络断连一律收敛为 `unknown` / `uncertain`，绝不静默重放。
4. **跨连接故障隔离**：每个连接器的事件轮询、外部消息轮询、工作项同步与通知投递运行在独立异步任务中，并按 10 分钟窗口对重复告警日志限频，单一插件异常绝不影响其他连接或主服务健康。

## 6. 正确性属性

### 6.1 属性 1：清单路径安全与资产完整性

*对于任何* 导入的插件压缩包、文件映射或 `upstream` 声明，系统都应该满足：所有文件路径经规范化后均严格落于包根目录内且不含任何私密/生成文件（`.env*`/`node_modules`/`.git`/`credentials.json`/`auth.json`），总大小 `≤ 20 MiB` 且文件数 `≤ 1,000`，任何 SHA-256 校验失败都不会覆盖已有的健康安装。

**验证需求：** 需求 1（`FP-071`）

### 6.2 属性 2：宿主专属工具零泄露与不可调用

*对于任何* 已安装插件连接与任意 Bot（含主 Bot 与全部子代理）工具发现或调用请求，系统都应该满足：集合 `H = { events.pollTool, drafts.tool, notifications.deliverTool, messaging.inbound.pollTool, messaging.outbound.deliverTool, deviceLink.*Tool, _meta.hostOnly }` 与 Bot 可见工具快照交集恒为空；任何非宿主上下文对 `t ∈ H` 的直接调用必被拒斥；`research_readonly` 上下文按 `readOnlyHint`/`risk == read` 预筛并拒绝非只读工具（同时明确 `readOnlyHint` 仅作筛选用途，真实权限仍由宿主边界与显式最小权限授权保证）。

**验证需求：** 需求 3（`FP-072`）

### 6.3 属性 3：外部草稿审阅边界、白名单例外与发前二次账号验真

*对于任何* 未命中所有者显式白名单/关闭草稿策略（或携带 `waitForReview = true`）的外部草稿，系统都应该满足：在所有者显式触发 `send` 之前绝不调用 `drafts.tool(action = "send")`；*对于任何* 即将触发 `drafts.tool(action = "send")` 的草稿（包含所有者白名单例外自动发送与人工点击发送），执行前均必须通过二次 `verify` 账号与允许发件人校验；任何进入 `sent`、`dismissed` 或 `unknown` 终态的草稿均不可再次外发。

**验证需求：** 需求 4（`FP-073`）

### 6.4 属性 4：Bitwarden 按次审批不可绕过与零明文入模型

*对于任何* `ReadBitwardenCredential` 调用，系统都应该满足：仅当 `approval_requests` 存在属于当前所有者、匹配 `(connection_id, item_id, task_scope_id)` 且处于 `approved` 未过期状态的记录时才允许访问受保护字段；`BW_*` 受保护凭据绝不进入普通 Shell 环境，读取到的凭据明文绝不出现在模型上下文、聊天消息、活动日志或错误返回中。

**验证需求：** 需求 5（`FP-074`）

### 6.5 属性 5：外部消息入站恰好一次与外发 `uncertain` 零重发

*对于任何* 外部入站消息序列（含重复投递、并发轮询、进程崩溃与乱序）及任意外发调用序列（含超时、断连、租约过期恢复与 `callId` 重放），系统都应该满足：相同 `(connection_id, provider_message_id)` 最多写入 1 条用户消息与 1 次 Bot 唤醒（异哈希必报冲突）；同一 `callId` 的外发最多调用连接器 1 次，且进入 `uncertain` 后任何路径绝不自动重发。

**验证需求：** 需求 6（`FP-074`）

### 6.6 属性 6：企业插件策略全域生效与密钥零回显

*对于任何* 处于企业空间的插件操作（安装、自定义 MCP、插件源、连接配置、连接启停、工具调用）及任意公开配置读取/导出请求，系统都应该满足：企业策略禁用项实时拦截返回 `403`；任何 REST 响应、自定义 MCP 预览/导出 JSON、插件导出 ZIP 与日志中绝不包含密钥字段明文。

**验证需求：** 需求 1、需求 2、需求 8（`FP-071`、`FP-074`）

## 7. 测试策略

### 7.1 单元测试

- `crates/botseat-plugins`：
  - `manifest` 测试：恶意路径穿越（`../`、绝对路径、`\x00`、反斜杠、`.env`）、超 20 MB / 1,000 文件拒装、宿主工具角色冲突、`secret` 带默认值拒绝、环境变量跨插件冲突；
  - `custom_mcp` 测试：4 类 JSON 变体解析、行列错误定位、冲突标注、打码导出 `********`、`stdio` 风险标识；
  - `host_gate` 与 `proptest`：随机生成清单与工具列表，验证属性 2（宿主工具零泄露）与 `research_readonly` 拦截；
  - `external_messaging` 与 `work_tracking` 状态归约机单测：覆盖 7 态归约、乱序边沿、24h 续期回复识别（`is_renewal_reply`）、HMAC-SHA256 签名与时间窗边界；
  - 14 类核心连接器与 11 类通知渠道离线单元测试（注入 Mock HTTP / Mock iLink Simulator / Mock SiYuan / Mock HA / Mock CodexHost / Mock WebDAV）。

### 7.2 集成测试（临时 PG17 容器，统一通过 `bash scripts/test-db.sh`）

- 插件安装/更新/回滚/卸载、多账号 `secrets_enc` 加密读写与 `plugin_sources` 刷新；
- `PluginEventPoller` 并发租约抢占、命名空间化 ID 去重、派发失败游标不推进与 `-32601` 静默降级；
- `ExternalDraftService` 验真拒斥、卡片状态流转、账号变更拦截、180s 超时收敛 `unknown` 与 `connector-draft-reminder` 注入；
- `BitwardenApprovalGate` 跨实例检索、未审批/已拒绝/已过期/跨项调用全拒、审批有效放行；
- `ExternalMessagingEngine` 并发入站去重、异哈希冲突、20 次失败死信、Exchange 路径穿越拦截、外发租约过期恢复（`pending → failed`，`sending → uncertain`）；
- `PluginWorkSyncer` + `PluginWebhookReceiver` 验签、幂等去重、Bot 归属折叠与交接窗口；
- `PluginNotificationDispatcher` 4 类过滤、60s 合并、同平台对话防双发、`final_only` 挂起与 24h 退避过期。

### 7.3 端到端与黑盒测试

- **安全黑盒套件**：构造恶意 ZIP 包、伪造 Bot 调用宿主工具请求、未审批 Bitwarden 读取请求、无审阅强发草稿请求、伪造 Webhook 签名请求，逐项验证 100% 拦截且错误零明文泄露；
- **通用 MCP 替代链路验证（对应 `FP-075` / `FP-076` 延后边界）**：通过自定义 MCP-JSON 导入 1 个公开免 Key Remote MCP 与 1 个本地 `stdio` 样例 MCP，验证 `initialize` + `tools/list` + 只读工具调用端到端跑通；
- **核心连接器模拟对拍**：微信 iLink 本地 Simulator 全链路（扫码 → 落盘队列 → 媒体解密 → 回复分片 → 24h 续期）、Email 本地 Mock IMAP/SMTP（入站触发 Routine + 审阅草稿发送）、CodexHost/DSH-WEB Mock 联调。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1（`FP-071` 插件包校验与市场） | §2.3.1、§3.2.1、§3.3.1、§6.1 | `botseat-plugins` 清单单测 + 临时 PG17 安装/回滚/卸载集成测试 + 恶意包黑盒测试 |
| 需求 2（`FP-071` 自定义 MCP-JSON） | §2.3.1、§3.2.2、§3.3.1、§6.6 | `custom_mcp` 全变体与脱敏单测 + 公开 Remote/本地 stdio 真 MCP 实连测试 |
| 需求 3（`FP-072` 宿主工具隔离与事件源） | §2.3.2、§3.1、§6.2 | `host_gate` 属性测试 + `PluginEventPoller` PG17 集成测试 + Bot 越权调用安全黑盒测试 |
| 需求 4（`FP-073` 草稿/配对/OAuth/文件传输） | §2.3.3、§3.3.2–3.3.3、§4.2.2–4.2.3、§6.3 | `ExternalDraftService` / `DeviceLink` / OAuth CSP / `ConnectorFileTransfers` 集成测试 |
| 需求 5（`FP-074` Bitwarden 按次审批） | §2.3.4、§3.2.4、§4.2.5、§6.4 | `BitwardenApprovalGate` PG17 集成测试 + 未审批/过期/脱敏安全黑盒测试 |
| 需求 6（`FP-074` 外部消息服务框架） | §2.3.5、§3.2.3、§4.2.4、§6.5 | `ExternalInboundPoller` / `ExternalDeliveryService` / `ExternalReminder` PG17 并发与崩溃恢复测试 |
| 需求 7（`FP-074` 工作项同步与去重） | §2.2、§3.3.3、§4.1 | `PluginWorkSyncer` / `PluginWebhookReceiver` 签名、`plugin_work.changed` 公开事件发布消费、归约与归属折叠集成测试 |
| 需求 8（`FP-074` 14 类连接器与外发通知、`FP-099` `T3 Code` 个人模式集成） | §2.3.6、§3.2.5、`docs/connectors-and-protocols.md` | 14 类核心连接器 + `T3 Code` 个人模式离线契约与调用测试 + 11 类通知渠道与 `PluginNotificationDispatcher` PG17 集成测试 |

## 8. 风险与待确认项

### 8.1 风险

- **内置连接器分层交付（已拍板零冗余原则）**：① 凡上游原生支持标准 Remote MCP 的内置连接器（如 Notion、GitHub、DSH-WEB）**零专用 Rust 包装代码**，仅保留声明式 `plugin.json` + 通用 Streamable HTTP MCP 客户端直连；② 仅需本地协议转换的连接器（外发通知、WebDAV/NAS、高德/OSM、思源、HomeAssistant、CodexHost、个人模式 `T3 Code`、Email、微信 iLink）统一编入单一多路复用二进制 `botseat-connector <name>`（原生 Rust `stdio` MCP 子命令，零额外运行时依赖、内存 `< 10 MB`）；③ 仅对用户外部导入的社区插件保留通用 `stdio` 命令执行。
- **微信 iLink 协议演进波动**：iLink 协议无公开长期 SLA，需保持连接器协议层与通用外部消息服务彻底解耦，并在连接器内保留未知错误码降级记录与 Simulator 回归测试。
- **多端并发认领与时钟偏差**：`ExternalInboundPoller`、`ExternalDeliveryService` 与 `PluginNotificationDispatcher` 全部使用 PostgreSQL 数据库服务端时钟（`NOW()`）计算租约过期时间，避免容器宿主机时钟漂移导致双消费。

### 8.2 待确认项

- **内置连接器封装形态已锁定**：纯 Remote MCP 连接器（Notion、GitHub、DSH-WEB 等）采用零代码声明式 `plugin.json` + 通用 Streamable HTTP MCP 客户端；仅需本地协议转换的连接器与个人模式 `T3 Code`（`FP-099`）统一编入单一 `botseat-connector <name>` 原生 Rust 多路复用子命令二进制，仅对外部导入的社区插件保留通用 `stdio` 命令执行。
- **数据模型确认已闭合**：草稿（`61 plugin_drafts`）、活动（`65 plugin_activities`）、外部消息绑定/回执/外发（`66`/`68`/`69`）与审批状态（`70 approval_requests`）均已在 `Spec 002` 83 表单一事实源中独立建模，无需对 `plugin_installations` 或 `external_channel_mappings` 做状态复用或哨兵行变通。
