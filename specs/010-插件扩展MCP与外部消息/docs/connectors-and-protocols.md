# 补充文档：核心连接器契约（含 `FP-099` `T3 Code`）、外部接口与通用 MCP 替代指引

状态：Ready for Review

> 本文档是 `Spec 010` 的协议与连接器明细索引，与 [requirements.md](../requirements.md) 及 [design.md](../design.md) 配套使用。

---

## 1. 14 类核心原生连接器与 `T3 Code` 个人模式内置契约矩阵（`FP-074`、`FP-099`）

| 序号 | 连接器分类 | 插件 Key | 传输与认证 | 核心配置与密钥字段（`*` 表示 `secret: true`） | 宿主专属工具（严禁暴露 Bot） | Bot 可见核心能力与风控边界 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | **微信 iLink** | `wechat` | `stdio`（持久状态）+ `none` | 无静态字段，凭据由二维码配对原子写入 `0600` 隔离目录 | `deviceLink` 5 工具 + `messaging.inbound.pollTool` + `messaging.outbound.deliverTool` | `connection_status`、`list_peers`（只读）；仅允许 `https://*.weixin.qq.com` 域名禁重定向；落盘队列 500 条 / 1 GiB 背压；AES-128-ECB 媒体加解密；单条 1800 字分片与 60s/20 条限速；24h 窗口 + 每日续期提醒 |
| 2 | **飞书 Bot / 通知** | `feishu-bot`、`feishu-notify` | `stdio` + `none` | Bot：`FEISHU_APP_ID`、`FEISHU_APP_SECRET*`；通知：`FEISHU_WEBHOOK_URL*`、`FEISHU_WEBHOOK_SECRET*` | `feishu-bot`：`messaging.*` + `notifications.deliverTool` + `events.pollTool`；`feishu-notify`：`notifications.deliverTool` | 长连接无需公网；一次性配对码绑定所有者单聊；群通知强制加签；同平台对话已送达自动抑制通知防双发；仅暴露 `list_peers`/`connection_status` |
| 3 | **钉钉 Bot / 通知 / 个人工作区** | `dingtalk-bot`、`dingtalk-notify`、`dingtalk-workspace` | Bot/通知：`stdio` + `none`；工作区：`skills`（托管 `dws` CLI） | Bot：`DINGTALK_CLIENT_ID`、`DINGTALK_CLIENT_SECRET*`；通知：`DINGTALK_WEBHOOK_URL*`、`DINGTALK_WEBHOOK_SECRET*`；工作区：本机 OAuth 扫码态 | `dingtalk-bot`：`messaging.*` + `notifications.deliverTool` + `events.pollTool`；`dingtalk-notify`：`notifications.deliverTool` | Stream 模式无需公网；配对码单聊与强制加签群通知；`dingtalk-workspace` 固定 `dws` 版本与 SHA-256 校验，覆盖待办、消息、Drive/在线文档受控读写与便携授权包单次迁移清理 |
| 4 | **Email（IMAP/SMTP）** | `email` | `stdio` + `none`（当前实现：`SMTP_GATEWAY_URL` / `IMAP_DRAFT_URL` HTTP 网关形态，原生 `lettre`/IMAP 协议直连为后续迭代项） | `EMAIL_ADDRESS`、`EMAIL_PASSWORD*`、`EMAIL_USERNAME`、`IMAP_SERVER`、`SMTP_SERVER`、`SMTP_GATEWAY_URL`、`OWNER_ADDRESSES` | `events.pollTool`（`poll_new_mail`，`source: email`）+ `drafts.tool`（`send_reviewed_email`，`platform: email`） | 邮件检索/读取/附件/草稿；DMARC 核验识别所有者邮件；所有正式发送强制经 `ExternalDraftService` 审阅卡片（或显式白名单）；调用 `create_draft` 自动附加 `connector-draft-reminder` |
| 5 | **Bitwarden / Vaultwarden** | `bitwarden` | `builtin`（`botseat://bitwarden`）+ Vault HTTP API（当前支持返回明文字段的 Vault 管理 API + 按次审批/摘要/租约门禁；`EncString` 主密码 KDF 解密与 `botseat-computer` 消费端为后续联调项） | 每实例独立 5 受保护字段：`BW_SERVER_URL`（纯 HTTPS origin）、`BW_EMAIL`、`BW_CLIENT_ID`、`BW_CLIENT_SECRET*`、`BW_MASTER_PASSWORD*` | 受保护字段与包装脚本全部宿主托管，零 MCP 通用命名空间暴露 | 仅只读 5 动作（`status`/`search`/`username`/`password`/`totp`）；严格校验 Login 类型；读取前强制 `RequestBitwardenReadApproval` 按实例+项+`readLeaseDigest`+`botId`/`runId` 审批；明文仅存服务端短期安全填充租约，绝不入 HTTP 响应、模型上下文或普通 Shell |
| 6 | **Notion** | `notion` | `http`（Remote MCP：`https://mcp.notion.com/mcp`）+ `oauth`（公开客户端动态注册） | 无静态密钥，OAuth PKCE 动态签发 Token 存于 `secrets_enc` | 无 | 页面/数据库搜索、创建、查询、任务与会议沉淀 14 个上游工作流技能（按 SHA-256 校验锁定） |
| 7 | **GitHub** | `github` | `http`（Remote MCP：`https://api.githubcopilot.com/mcp/`）+ `token` | `token*`（Fine-Grained PAT） | 无 | 仓库检索、代码阅读、Issue 与 PR 协作；遵循 Token 最小仓库授权边界 |
| 8 | **NAS / WebDAV** | `webdav-nas` | `stdio` + `none` | `WEBDAV_BASE_URL`（公网 HTTPS / 局域网 HTTP）、`WEBDAV_USERNAME`、`WEBDAV_PASSWORD*`、`WEBDAV_ROOT_PATH`（可选） | 无 | 基于 RFC 4918 WebDAV 协议提供目录浏览、属性查看、文件读取、受控上传/创建目录/移动/删除；删除与覆盖明确标注 `destructive` 风险；防路径穿越与单次读取大小限制 |
| 9 | **思源笔记** | `siyuan` | `stdio` + `none` | `SIYUAN_BASE_URL`（公网 HTTPS / 局域网或 Tailscale HTTP）、`SIYUAN_API_TOKEN*`、`SIYUAN_DEFAULT_NOTEBOOK`（可选） | 无 | 覆盖笔记本、文档/日记、块级编辑、全文搜索、只读 SQL（强制仅允许 `SELECT`/`WITH...SELECT`，拦截写语句与多语句）、标签/反链/属性、属性视图数据库、附件上传；5 个删除工具标注 `destructive`；导出/SQL 自动分页与字符上限保护 |
| 10 | **HomeAssistant** | `home-assistant` | `stdio` + `none` | `HA_BASE_URL`（公网 HTTPS / 局域网或 Tailscale HTTP）、`HA_ACCESS_TOKEN*` | `events.pollTool`（`_host_events_poll`，`source: plugin`，`longPoll: true`） | 零 HA 侧第三方组件安装，直连 REST `/api/*` + WebSocket `/api/websocket`；支持实体查询/控制、历史/日志排错、自动化/场景/Helper/仪表盘管理、写前护栏与状态变化秒级唤醒 |
| 11 | **DSH-WEB** | `dsh-web` | `http`（Remote MCP）+ `token` | `MCP_URL`（`format: mcp-url`）、`API_TOKEN*`、`WEBHOOK_SECRET*`、`EXCLUDED_WORKSPACES`（可选） | `events.pollTool`（`session_events`）+ `workTracking` 同步与签名 Webhook | 支持一键局域网配对（`POST .../dsh-pair`）；工作区文件/Git/终端/会话队列 22 工具；`workTracking` 自动跟踪未隐藏工作区、HMAC Webhook 实时边沿、7 态归约与 Bot 归属折叠去重 |
| 12 | **CodexHost** | `codex-host` | `stdio` + `none` | `CODEXHOST_BASE_URL`、`CODEXHOST_CLIENT_TOKEN*`、`TRACKED_PATH_PREFIXES`、`EXCLUDED_WORKSPACES` | 5 个 `_host_*` 工具（`_host_events_poll` 长轮询 + `_host_work_{scopes,sessions,questions,history}`） | 暴露 18 个外部客户端工具（设备/项目/Harness 发现、委派、worktree、steer/interrupt/mailbox、待答回复、文件回传）；接入 `workTracking`（`createdBy: delegate_start` 归属折叠）与 `agentIconsPath` 动态 Harness Logo（校验 Base64 Data URL） |
| 13 | **高德 / OSM 地图** | `amap`、`openstreetmap` | `stdio` + `none` | 高德：`acceptAmapTerms`（必选同意条款）+ `AMAP_API_KEY*`（Web Service Key）；OSM：零配置免账号 | 无 | 地点检索、周边检索、营业时间与步行/骑行/驾车路线规划；高德在插件边界自动完成坐标系转换为标准 WGS-84 输出 |
| 14 | **全套单向外发通知** | `bark-notify`、`gotify-notify`、`ntfy-notify`、`pushplus-notify`、`serverchan-notify`、`smtp-notify`、`telegram-notify`、`discord-notify`、`wecom-notify`（含 #2/#3 飞书与钉钉群通知共 11 个） | `stdio` + `none` | 各渠道独立凭据字段（全部密钥/Webhook URL 标 `secret: true`；自建 ntfy/Gotify/Bark 公网强制 HTTPS、仅局域网允许 HTTP；Telegram 支持可选代理） | `notifications.deliverTool`（`deliver_notification`） | 共享统一通知投递器（限流、脱敏、重试分类）；`action` 类在 ntfy/Gotify/Bark 自动提权；Discord 总长 ≤ 2,000 字符；PushPlus/ServerChan 安装步骤明示经第三方转发；不向 Bot 暴露任何工具 |
| 15 | **`T3 Code`（`FP-099` 个人模式内置）** | `t3-code` | 按原有 `plugin.json` 规范（本地/远程编码代理适配） | 连接地址与访问令牌（密钥字段强制 `secret: true`，公网强制 HTTPS / 局域网按规则校验） | 按清单声明（若有 `_meta.hostOnly` / `events.pollTool` 全部强制隔离） | 个人空间默认内置支持连接配置、工具发现与调用回归；企业空间遵循 `Spec 011` 默认阻断策略（`403 enterprise_plugin_not_authorized`），仅当 Hub 显式放行时可用 |

---

## 2. 宿主专属工具强隔离总表（`FP-072`）

以下任意一类声明的工具，在 `botseat-plugins::host_gate` 中一律纳入 `HostOnlyToolSet`；此外需明确：插件声明的 `annotations.readOnlyHint` 仅用于工具发现与只读线程预筛，**不可作为真实安全权限边界**，真实写权限与防越权由下表宿主隔离门禁、外部草稿审阅、Bitwarden 按次审批、沙箱边界与最小权限连接授权共同保证。

| 来源字段 / 标记 | 典型工具名 | 合法调用方 | Bot 尝试调用时的返回值 |
| --- | --- | --- | --- |
| `connector.events.pollTool` | `poll_new_mail`、`session_events`、`_host_events_poll` | `PluginEventPoller` | `404 plugin_tool_not_found` |
| `connector.drafts.tool` | `send_reviewed_email` | `ExternalDraftService` | `404 plugin_tool_not_found` |
| `connector.notifications.deliverTool` | `deliver_notification` | `PluginNotificationDispatcher` / `test` API | `404 plugin_tool_not_found` |
| `connector.messaging.inbound.pollTool` | `poll_messages` | `ExternalInboundPoller` | `404 plugin_tool_not_found` |
| `connector.messaging.outbound.deliverTool` | `deliver_message` | `ExternalDeliveryService` | `404 plugin_tool_not_found` |
| `connector.deviceLink.{start,finish,status,cancel,remove}Tool` | `device_link_*` | 设置面 `DeviceLinkManager` | `403 plugin_host_tool_unsupported` |
| MCP `tools/list` 中 `_meta.hostOnly == true` 或 `_meta["botseat/hostOnly"] == true` | `_host_work_scopes`、`_host_work_sessions`、`_host_work_questions`、`_host_work_history` | `PluginWorkSyncer` / 宿主后台 | `404 plugin_tool_not_found` |

---

## 3. 完整外部 HTTP / OAuth / Webhook 接口清单

| 分组 | 方法与路径（前缀 `/api/v0`，兼容 `/api`） | 说明与关键守卫 |
| --- | --- | --- |
| **目录与安装** | `GET /plugins`、`GET /plugin-management`、`GET /plugins/composer?botId=<uuid>` | 查询市场目录、已安装快照与指定 Bot 可用插件视图 |
| | `POST /plugins/install`、`DELETE /plugins/:key`、`POST /plugins/:key/{update,rollback}`、`POST /plugins/sync` | 安装/卸载/升级/回滚/重试同步；写操作过企业策略钩子 |
| | `PUT /plugins/:key/environment` | 更新插件级运行环境变量（`keep`/`replace`/`clear`） |
| | `GET /plugins/:key/package`、`GET /{plugins,plugin-drafts}/:key/export` | 导出包清单与 ZIP（严格剔除凭据与运行值） |
| **草稿与插件源** | `POST /plugin-drafts/{archive,import,url}`、`PUT/DELETE /plugin-drafts/:id`、`POST /plugin-drafts/:id/install` | 压缩包（≤ 20 MiB）/文件集/URL 导入草稿与安装 |
| | `GET/POST /plugin-sources`、`PUT/DELETE /plugin-sources/:id`、`POST /plugin-sources/:id/refresh` | 插件源管理与目录缓存刷新 |
| **自定义 MCP-JSON** | `POST /plugins/custom-mcp/preview`、`POST /plugins/custom-mcp` | 4 类 JSON 变体解析脱敏预览（含打码导出）与批量加密导入（`stdio` 须显式确认） |
| **连接与多账号** | `GET /plugin-connections/status?id=...` | 批量查询连接实时状态（每次最多 50 个 ID） |
| | `GET/PUT /plugin-connections/:id/configuration`、`POST /plugin-connections/:id/configure`、`POST /plugin-connections/:id/{connect,disconnect,restart,test}` | 配置读写（零明文回显）、向导配置提交（`/configure`）、连接启停、重启与测试工具 |
| | `POST /plugin-connections/:id/accounts`、`PATCH/DELETE /plugin-connections/:id/account`、`PATCH /plugin-connections/:id/instructions` | 多账号增删改名与连接级补充指令 |
| **OAuth & 配对** | `POST /plugin-connections/:id/authenticate`、`POST .../authenticate/{callback,manual,cancel}`、`POST /plugin-connections/:id/manual-auth`、`GET /plugin-oauth/callback` | OAuth 2.1 启动、桌面深度链接回调、显式手工认证（`/manual-auth`）与回调粘贴、取消及浏览器 CSP 回调页 |
| | `POST /plugin-connections/:id/device-link/{poll,cancel}` | 轮询设备链接状态/挑战轮换与取消扫码会话 |
| | `POST /plugin-connections/:id/dsh-pair` | DSH-WEB 局域网一键登录配对与 Webhook 测试 |
| **草稿/审批/消息/通知** | `POST /channel-messages/:mid/external-draft` | 外部草稿审阅卡片 `save`/`send`/`cancel`/`refresh`/`approval`（含白名单例外与发前二次 `verify`） |
| | `POST /approvals/:id/{approve,deny}` | Bitwarden 按次读取审批等高风险门禁裁决 |
| | `GET/PUT/DELETE /plugin-connections/:id/messaging` | 外部消息入口绑定配置（`external_messaging_bindings`）与每日续期提醒时间（`HH:MM`） |
| | `GET/PUT /plugin-connections/:id/notifications`、`POST /plugin-connections/:id/notifications/test` | 外发通知订阅（4 类 + `final_only`/`all`）与立即测试发送 |
| **Webhook & 活动** | `GET/PUT /server-settings/plugin-webhook-base-url` | 读取与配置插件 Webhook 外部可达基址（供 DSH-WEB 等外部宿主回推回调） |
| | `POST /plugin-webhooks/:connectionId` | 外部工作项签名 Webhook 入站（≤ 64 KiB、±300s 时间窗、HMAC-SHA256 常量时间比较、`idempotency_keys` 24h 去重） |
| | `GET /plugin-work`、`POST /plugin-work/:workId/acknowledge`、公开事件 **`plugin_work.changed`** | 查询插件工作项镜像、确认已处理（仅改本地 `acked_revision`），并经 `events` 表与实时流发出及消费 `plugin_work.changed` 公开事件 |

---

## 4. 自定义 MCP-JSON 兼容变体解析规则（`FP-071`）

1. **支持 4 种顶层结构**：
   - 标准对象：`{ "mcpServers": { "<name>": { ... } } }`
   - VS Code 对象：`{ "servers": { "<name>": { ... } } }`
   - 单 server 对象：`{ "name"?: "...", "command" | "url": ... }`
   - Server 数组：`[ { "name": "...", "command" | "url": ... }, ... ]`
2. **传输类型归一化**：
   - 携带 `command`（字符串）且 `type` 为空或 `"stdio"` → `transport = "stdio"`；
   - 携带 `url`（HTTPS 或局域网 HTTP）且 `type` 为空或 `"http"` / `"sse"` / `"streamable-http"` → `transport = "http"`（记录子传输提示）；
   - 同时包含 `command` 与 `url`，或两者均缺失 → 报错定位至对应 server 名称与字段。
3. **冲突与警告处理**：
   - 存在未知键名、`${workspaceFolder}` / `${env:...}` 编辑器占位符或 `envFile` 字段 → 产出可读 `warnings`，不阻断合法字段预览；
   - `disabled: true` → 默认反选并标注“配置中已禁用”；
   - 同批次重名或与已安装连接重名 → 默认跳过并提示可改名导入；
   - 任意 `env` 与 `headers` 敏感值在预览对象中仅保留键名列表，打码导出时值全部替换为 `"********"`。

---

## 5. 统一核心错误码速查

| HTTP | 错误码 | 触发场景 |
| --- | --- | --- |
| `400` | `invalid_manifest` / `unsafe_package_path` | 清单 Schema 不合法或包含路径穿越/私密文件 |
| `400` | `custom_mcp_parse_error` | MCP-JSON 语法错误或字段互斥校验失败 |
| `400` | `plugin_oauth_state_invalid` / `plugin_oauth_callback_invalid` | OAuth `state` 失效或手工回调 URL 格式错误（绝不回显授权码） |
| `400` | `external_reminder_time_invalid` | 续期提醒时间不符合 `HH:MM` 格式 |
| `401` | `invalid_webhook_signature` | 工作项 Webhook 签名无效或时间戳超出 `±300s` |
| `403` | `enterprise_plugin_not_authorized` | 企业空间策略未授权或禁用该插件、插件源或自定义 MCP（与 `Spec 011` 错误码统一） |
| `403` | `plugin_host_tool_unsupported` / `readonly_mcp_tool_required` | Bot 调用设备配对等宿主工具，或只读研究线程调用写工具 |
| `403` | `bitwarden_approval_required` / `bitwarden_approval_expired` | 缺失或已过期/拒绝的服务端 Bitwarden 读取审批记录 |
| `404` | `plugin_tool_not_found` / `plugin_connection_unavailable` | 工具不存在（含被隐藏的宿主工具）或连接未安装 |
| `409` | `plugin_env_conflict` | 两个插件声明了同名全局 `environment` 变量 |
| `409` | `draft_unavailable` / `draft_route_unverified` | 外部草稿验真失败、连接未就绪或账号已变更 |
| `409` | `external_binding_required` / `external_target_unavailable` | 未绑定目标 Bot 或目标 Bot 不可运行 |
| `409` | `external_channel_read_only` / `external_peer_unknown` | 站内尝试直发只读外部会话，或显式外发地址无活跃映射 |
| `409` | `plugin_call_conflict` / `plugin_call_outcome_unknown` | `callId` 被复用于不同操作或上次结果不明禁止自动重放 |
| `413` | `plugin_package_too_large` / `webhook_payload_too_large` | 插件包超过 `20 MiB` 或 Webhook 请求体超过 `64 KiB` |

---

## 6. `FP-075` 平台生态杠杆承接、`FP-076` 延后边界与首期实现边界说明

1. **`FP-075`（平台杠杆承接，2026-12-22 升级）**：不再手写维护海外长尾原生插件，统一通过 `Spec 010` 需求 9（Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x JSON/YAML 零代码连接器与智能 `LazyToolCatalog`）承接。
2. **`FP-076`（`DEFER`）**：X 公开搜索（`x-search`）归入二期或外部插件仓，首期通过自定义 MCP-JSON 与 `Spec 008` 网页工具替代。
3. **首期实现边界与后续联调登记**：
   - **R-1（Bitwarden）**：当前支持返回明文字段的 Vault 管理 API + 服务端按次审批 / `readLeaseDigest` / `botId` 门禁（HTTP 响应零明文）；`EncString` 主密码 KDF 客户端解密与 `botseat-computer` 浏览器安全填充消费端登记为后续联调项；
   - **R-2（Email）**：当前为经 `validate_ssrf_safe_url` 与草稿审阅二次验真保护的 `SMTP_GATEWAY_URL` / `IMAP_DRAFT_URL` HTTP 网关形态；原生 `lettre` SMTP / IMAP 协议直连登记为后续迭代项；
   - **P2-7（`stdio` 隔离）**：个人模式采用 `env_clear()` 白名单隔离单机直跑（含 `botseat-connector` 二进制），企业模式严格禁止服务端直跑 `stdio`（`403 enterprise_stdio_forbidden`）；`botseat-computer` 沙箱代理隔离登记为后续增强形态。

| 编号 | 延后/平台承接范围 | 处置口径 | 接入与替代路径 |
| --- | --- | --- | --- |
| **`FP-075`** | 海外/长尾原生插件：1Password、Plaid、Ramp、Granola、Linear、Slack、Google 全家桶（Calendar / Drive / Docs / Sheets / Slides / Maps）、Signal、WhatsApp | 海外金融/通讯协议维护成本高、部分依赖重型上游 OAuth 审批或特定逆向协议，首期聚焦国内高频与自托管核心 14 类连接器 | 1. **Remote MCP**：Linear、Slack、Plaid 等官方远程 MCP 可直接通过 `FP-071` 自定义 MCP-JSON（`url` + OAuth/Bearer Header）一键导入；<br>2. **Packaged / Local stdio MCP**：1Password、Google Workspace 社区 MCP Server 可通过自定义 MCP-JSON（`command`/`args`/`env`）或可移植 ZIP 包导入，复用宿主加密凭据、工具发现与企业策略门禁；<br>3. **同位原生替代**：密码库首期以 Bitwarden/Vaultwarden 替代，日历同步由 `Spec 005` CalDAV 覆盖，地图由高德/OSM 覆盖，IM 由微信/飞书/钉钉覆盖 |
| **`FP-076`** | X 公开搜索插件（`x-search`） | 外部平台检索接口波动频繁，非首期主链路刚需，归入二期或独立外部插件仓 | 1. 通过 `Spec 008` 网页搜索/抓取多提供商（Brave/Exa/Perplexity/Firecrawl）覆盖公开信息检索；<br>2. 如有官方或社区 X MCP Server，可直接经 `FP-071` 自定义 MCP-JSON 接入 |
