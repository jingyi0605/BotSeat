# 设计文档 - Slack 个人账号接入与新消息唤醒

状态：Approved

## 1. 概述

### 1.1 目标

1. 在 `botseat-plugins` 中以纯 Rust 原生实现个人账号 Slack 常驻连接器 `botseat-connector slack-stealth`（零 Bun/Go 外部二进制依赖、零 `botseat-computer` 云电脑依赖），完整覆盖原版 9 个 Slack 工具（频道列表、当前账号、用户搜索、历史读取、线程回复、全工作区搜索、发消息、加/删表情回应）外加 `connection_status` 诊断工具与宿主专属 `slack_poll_events` 长轮询工具。
2. 针对 Slack 个人账号无二维码配对的特点，设计并落地三位一体的接入与恢复方案：
   - **（a）一键“使用本机 Chrome 连接”**：复用 Spec 013.1 宿主机桥接 Chrome Cookie 提取（`FP-095`）+ `approval_requests(kind = 'host_action')` 所有者显式审批，在内存中提取 `.slack.com` 的 `d` Cookie（`xoxd-`）并向 Slack Web 页面换取目标工作区 `xoxc-` 浏览器令牌，经 `auth.test` 校验后加密落库；
   - **（b）手动令牌粘贴降级**：支持在桌面端/Web 端随时粘贴 `xoxc-` 与 `xoxd-`（含格式防呆与脱敏报错），适配无本机桌面桥接、非 Chrome 浏览器或受限企业 SSO 场景；
   - **（c）明确的会话过期检测与重连提示**：全链路捕获 Slack 鉴权失效错误（`invalid_auth` / `token_revoked` / `token_expired` / `account_inactive` / `not_authed` / `ekm_access_denied` / HTTP 401），立即转入 `needs_auth`、停止无效轮询、推送事件通知并在桌面端呈现一键重连横幅。
3. 复用 Spec 010.5 `PersistentConnectorSupervisor` 与 Worker `LongPollSupervisor`，在 `botseat-connector slack-stealth` 内部实现**RTM WebSocket 实时监听 + Web API 水位轮询自动降级**双模事件引擎，支持按频道（`C...`/`G...`）、私信（`D...`）、发言人（`U...`/`W...`）或全工作区（`allMessages: true`）唤醒机器人例程。
4. 扩展 `PersistentConnectorSpec` 支持仅内存态传递的 `secret_env`（`#[serde(skip)]` + 脱敏 `Debug`），确保加密存放在 PG17 `plugin_connections.secrets_enc` 中的 `xoxc`/`xoxd` 凭据绝不落盘到 `supervisor.json` 或 `/data/plugin-state/`，并扩展集中脱敏器屏蔽所有 `xox*-` 令牌，保证日志、事件与转录零泄漏。

### 1.2 覆盖需求

- `requirements.md` 需求 1：个人账号一键 Chrome 连接与手动粘贴降级
- `requirements.md` 需求 2：会话过期检测与清晰重连提示
- `requirements.md` 需求 3：个人 Slack 核心工具对等与 Tier 3 契约规范
- `requirements.md` 需求 4：基于常驻运行时的新消息唤醒（按频道、私信或全工作区）
- `requirements.md` 需求 5：凭据加密、零泄漏与迁移/离职交接隔离

### 1.3 技术约束

- **后端**：Rust Workspace（`botseat-core`、`botseat-db`、`botseat-plugins`、`botseat-server`、`botseat-worker`、`botseat-daemon`），严格保持单向分层依赖与零新增第三方 Crate（全部复用现有 `reqwest`、`tokio-tungstenite`、`regex`、`sha2`、`axum` 等）。
- **前端**：在 `apps/desktop/src/features/plugins/` 新增 `SlackConnectBlock.tsx` 挂载于 `ConnectionPanel.tsx`，复用现有 `SetupForm.tsx`、`api-client.ts` 与 `useConnections.ts`。
- **数据库**：零新增表，完全复用 PG17 既有 `plugin_connections`（`secrets_enc`、`config`、`status`、`last_error`、`poll_lease_*`）、`approval_requests(kind = 'host_action')`、`routines`、`routine_revisions`、`routine_executions`、`job_queue`、`event_log`。
- **工具注入红线**：严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`；所有 Slack 工具一律作为外部插件工具经 `DbPluginToolBridge` 归入 Tier 3（命名空间 `slack-stealth`，`untrusted_output: true`），绝不触碰顶层 Tier 1 `tools` 或 Layer 0/1 冻结前缀。
- **隔离与协作约束**：不修改 `crates/botseat-server/src/plugins/lifecycle.rs`，不修改 `feature-parity-matrix.md`。

---

## 2. 架构与核心裁决

### 2.1 架构裁决一：纯 Rust 原生连接器（复用 Spec 010.5 常驻运行时）

对比“下载运行上游 Go 二进制 `korotovsky/slack-mcp-server` 并外包事件轮询进程”与“纯 Rust 原生实现 `botseat-connector slack-stealth`”两种方案后，裁决采用**纯 Rust 原生实现**：

| 维度 | 封装 Go 二进制方案 | 纯 Rust 原生方案（采用） |
| --- | --- | --- |
| 镜像与磁盘体积 | 需按需下载 16 MB Go 二进制 + 额外外包进程 | **+0 MB**，直接编译进 `botseat-daemon` / `botseat-connector` |
| 跨平台兼容性 | 仅上游预编译架构，本地 macOS 需另配产物 | 原生支持 macOS、Linux x64/arm64、Alpine musl，零 glibc 依赖 |
| 新消息唤醒能力 | 上游无事件流，仍需自建 Rust 监听进程（双进程状态割裂） | 单进程内原生集成 RTM WebSocket + 轮询降级 + `inbound-events.json` 持久队列 |
| 会话过期精准检测 | 仅能启发式解析第三方 stderr 文本 | 直接识别 Slack API `ok: false, error: invalid_auth/token_revoked/...` 与 HTTP 401，零误判 |
| 凭据零泄漏保障 | 第三方进程 stderr/缓存不可控 | 全程内存持有 + `redactor.rs` 统一脱敏，绝对无明文落盘 |
| 端到端测试能力 | 依赖真实外网或复杂代理劫持 | 支持注入 `SLACK_API_BASE_URL` 对接本地模拟 HTTP + WS 服务器完成全链路真测 |

> 说明：如未来有工作区因极严格 Enterprise Grid TLS 指纹（uTLS）需求而需切换上游二进制，本连接器的 `SlackApiClient` trait 与 `botseat-connector slack-stealth` 协议边界已天然解耦，可平滑扩展而无需更改 Server/Worker/UI 契约。

### 2.2 架构裁决二：凭据加密存储与 `PersistentConnectorSupervisor` 内存态密钥注入

Spec 010.5 的 `supervisor.json` 设计为“无密钥运行态描述文件”供容器重启自恢复；而 Slack 个人账号需要 `xoxc-` 与 `xoxd-` 才能访问 Slack API。为避免任何明文凭据落盘：

1. **数据库唯一加密源**：`SLACK_BROWSER_TOKEN` 与 `SLACK_SESSION_COOKIE` 仅保存在 PG17 `plugin_connections.secrets_enc`（AES-256-GCM，密钥派生自 `BOTSEAT_AUTH_SECRET`）。
2. **`PersistentConnectorSpec` 内存态扩展**：
   - 在 `crates/botseat-core/src/plugin_triggers.rs` 的 `PersistentConnectorSpec` 新增：
     - `#[serde(skip)] pub secret_env: BTreeMap<String, String>`（自定义 `Debug` 恒输出 `[REDACTED]`，序列化时被完全跳过，**类型级保证绝不会写入 `supervisor.json`**）；
     - `#[serde(default = "default_persist_auto_start")] pub persist_auto_start: bool`（默认 `true` 兼容 WhatsApp；`slack-stealth` 设为 `false`，不在无密钥情况下由 `restore_persisted()` 盲启）。
   - `PersistentConnectorSupervisor::spawn_and_initialize` 在 `cmd.env_clear()` 后同时注入 `spec.env` 与 `spec.secret_env`（两者均过 `is_forbidden_plugin_env_key` 过滤），并在捕获子进程 `stderr` 写入 `diag_lines` 时使用 `redact_text` 脱敏。
   - `spec_changed` 比对 `a.secret_env != b.secret_env`，确保用户更新/轮换令牌后立即优雅重启子进程生效。
3. **跨重启自动恢复**：容器或 `botseat-daemon` 重启后，`botseat-worker` 的 `LongPollSupervisor` 每 5 秒扫描 PG17 中 `status = 'ready'` 且 `events.longPoll == true` 的连接，在内存中解密 `secrets_enc` 填充 `spec.secret_env`，自动拉起并恢复 `botseat-connector slack-stealth` 实时监听，全程零人工干预且零明文落盘。

### 2.3 系统结构

```mermaid
flowchart LR
    UI["Desktop / Web UI\nSlackConnectBlock + SetupForm"]
    HB["Desktop Host Bridge (FP-095)\nChromeCookieCollector (OS Keychain / DPAPI)"]
    SRV["botseat-server\nslack_chrome.rs / connections.rs"]
    WRK["botseat-worker\nDbPluginToolBridge (Tier 3)\nLongPollSupervisor + PluginEventPoller"]
    PG[("PostgreSQL 17\nplugin_connections (secrets_enc)\napproval_requests (host_action)\nroutines / job_queue / event_log")]
    SUP["PersistentConnectorSupervisor\n(in-process, memory-only secret_env)"]
    CON["botseat-connector slack-stealth\nJSON-RPC 2.0 多路复用\nSlackClient + SlackWatcher + InboundOutbox"]
    SLK["Slack Web API & RTM WebSocket\n(slack.com / app.slack.com)"]
    ST[("/data/plugin-state/slack-stealth/<accountKey>/\n0700 (仅 watch-watermarks.json & inbound-events.json，零凭据)")]

    UI -->|"discover / connect / approve"| SRV
    SRV -->|"Stage 1 枚举 & 审批后 Stage 2 提取 d Cookie"| HB
    SRV <-->|"AES-256-GCM secrets_enc & approvals"| PG
    WRK <--> PG
    SRV -->|"SupervisedConnectorTransport"| SUP
    WRK -->|"tools/call & slack_poll_events(wait=20s)"| SUP
    SUP -->|"env_clear() + 内存态 xoxc/xoxd"| CON
    CON <-->|"HTTPS Bearer xoxc + Cookie d=xoxd / WSS RTM"| SLK
    CON <--> ST
```

### 2.4 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/plugin_triggers.rs` | 扩展 `PersistentConnectorSpec`（`#[serde(skip)] secret_env`、`persist_auto_start`、脱敏 `Debug`）；新增 `slack-stealth` 触发器校验与匹配（`C`/`G`/`D` 频道与私信 ID、`U`/`W` 用户 ID、`allMessages: true`、24 位 hex `accountKey`）与离职交接脱敏 | 触发器 JSON、连接事件、连接器 Spec | 校验结果、匹配布尔值、脱敏触发器 |
| `crates/botseat-plugins/src/redactor.rs` | 扩展集中脱敏器，增加 `xox[a-zA-Z]-...` 令牌与 `d=xoxd-...` Cookie 正则屏蔽 | 任意日志/错误文本 | 零明文凭据文本 |
| `crates/botseat-plugins/src/supervisor.rs` | 内存态注入 `secret_env`、`stderr` 自动脱敏、`persist_auto_start` 控制与凭据变更触发重启 | `PersistentConnectorSpec`、RPC 请求 | 并发多路复用工具调用结果、状态 |
| `crates/botseat-plugins/src/connectors/slack/` | 纯 Rust Slack 连接器：`client.rs`（Web API、凭据格式校验、`xoxd -> xoxc` 换取与工作区解析、过期错误分类）、`inbound_events.rs`（`0600` 持久化队列与 `Notify` 长轮询）、`watcher.rs`（RTM WebSocket 优先 + Web API 水位轮询降级 + `Retry-After` 退避）、`tools.rs`（10 Bot 工具 + 1 宿主工具）、`server.rs`（并发 stdio JSON-RPC 2.0 服务） | stdio JSON-RPC 请求、内存环境变量、Slack 响应 | 工具结果、`slack_poll_events` 批次、`slack_session_expired` 信号 |
| `crates/botseat-plugins/src/connectors/catalog.rs` & `locales.rs` | 注册 `slack-stealth` 内置插件清单（`messaging` 分类）、中英文本地化与 `skills/slack-stealth/SKILL.md` | 内置目录加载 | `PluginManifest` |
| `crates/botseat-server/src/plugins/slack_chrome.rs` & `connections.rs` | 新增一键 Chrome 发现/审批/导入端点（复用 `host_bridge` `RequestCookieOriginApproval` 与 `approval_requests(kind = 'host_action')`）；在 `connect_connection` / `test_connection` / `invoke_plugin_tool` 中注入内存态 `secret_env`、验证 `auth.test` 并统一处理 `slack_session_expired` 转 `needs_auth` | HTTP 请求、宿主机桥接响应 | 发现结果、审批挂起、工作区选择或连接就绪（零凭据） |
| `crates/botseat-worker/src/plugins/{runtime_bridge,event_poller}.rs` | `DbPluginToolBridge` 挂载 `slack-stealth` 至 Tier 3（支持 `SLACK_READ_ONLY` 裁剪）并在内存中注入 `secret_env`；`LongPollSupervisor` 驱动 `slack_poll_events` 并发长轮询；捕获 `slack_session_expired` 自动标记连接 `needs_auth`、停子进程并发送事件通知；`PluginEventPoller` 支持 `slack-stealth` 整数游标、`ownerUserId` 强隔离与 `subscription_since` 水印过滤 | 就绪连接、例程订阅、工具调用 | `plugin_event_routine` 作业、Tier 3 工具执行结果 |
| `crates/botseat-db/src/{archive/mod.rs,repos/spec011_handover.rs}` | Portable Archive 导入重置 `slack-stealth` 为 `needs_auth`；企业离职交接剥离前任 `slack-stealth` `accountKey` 并置 `requiresRebind: true` | 归档行 / 交接导出 | 清理后的连接与脱敏例程 |
| `apps/desktop/src/features/plugins/SlackConnectBlock.tsx` | 桌面端 Slack 专属连接与恢复卡片：过期重连横幅、一键本机 Chrome 检测/内联所有者审批/多工作区选择、手动令牌粘贴降级切换 | 连接状态、Chrome 发现与审批 API | 用户可操作的连接与重连界面 |

### 2.5 关键流程

#### 2.5.1 流程 A：一键“使用本机 Chrome 连接”（FP-095 + 所有者审批）

1. 用户在桌面端打开 `slack-stealth` 连接详情，前端调用 `GET /api/plugin-connections/{id}/slack-chrome/discover`。
2. 服务端校验连接归属与 `FP-082` 策略，定位当前用户在线的桌面宿主机（`host_machines.device_kind == Desktop`），转发 `RequestCookieOriginApproval { origins: [] }`（阶段一枚举，零 Cookie 值读取），筛选出包含 `slack.com` / `app.slack.com` / `*.slack.com` 的 Chrome Profile 与工作区子域列表返回前端。
3. 用户点击“使用本机 Chrome 连接”，前端调用 `POST /api/plugin-connections/{id}/slack-chrome/connect`（带可选 `machineId`、`profileDir`、`workspaceDomain`）。
4. 服务端检查是否存在未消费且已批准的匹配 `approval_requests(kind = 'host_action')`：
   - 若不存在，则创建有效期 10 分钟的待审批记录（`request_payload` 仅记录 `machineId`、`connectionId`、`pluginKey: "slack-stealth"`、`capability: "RequestCookieOriginApproval"`、`origins` 列表与摘要，**不含任何凭据**），写入审计事件并返回 `{ status: "approval_required", approvalId, machineLabel, origins }`。
   - 桌面端在内联审批卡中向所有者展示宿主机名称、Profile 与目标域名，所有者点击“批准并连接”后，前端依次调用既有 `POST /api/v0/host-action-approvals/{approvalId}/decide { decision: "approve" }` 与 `POST /api/plugin-connections/{id}/slack-chrome/connect { approvalId, ... }`。
5. 服务端原子消费该审批单（`mark_host_action_approval_consumed`），经宿主机桥接调用 `RequestCookieOriginApproval` 提取已审批 Slack 域的未过期 Cookie，仅在内存中定位 `name == "d"` 的 `xoxd-...` Cookie（自动兼容 URL 编码格式 `xoxd-...` / `xoxd%2D...`）。
6. 服务端在内存中用 `Cookie: d=<xoxd>` 访问目标工作区（若用户指定或发现 `<domain>.slack.com` 则请求 `https://<domain>.slack.com/`，否则请求 `https://app.slack.com/client` 并跟随重定向），从 Slack Web 响应中的 `boot_data` / `api_token` / teams JSON 解析出工作区列表与 `xoxc-...` 令牌：
   - 若发现多个已登录工作区且用户尚未指定 `workspaceDomain`，返回 `{ status: "select_workspace", workspaces: [{ teamId, teamName, domain, url }] }`（**不含任何令牌**），待用户点选工作区后重新提交（复用同一次审批或短暂内存选择会话，避免重复审批）；
   - 若因企业 SSO/SAML 无法自动换取 `xoxc-`，返回 `422 slack_xoxc_bootstrap_failed` 引导用户使用手动令牌粘贴降级。
7. 服务端使用 `(xoxc, xoxd)` 调用 `POST https://slack.com/api/auth.test` 校验有效性，获取 `team_id`、`team`、`user_id`、`user`，随后加密写入 `plugin_connections.secrets_enc`，更新非敏感工作区元数据与递增 `runtime_generation`，启动常驻连接器同步 `tool_snapshot`，置状态为 `ready` 并发出 `PLUGIN_CONNECTION_READY` 事件。

#### 2.5.2 流程 B：手动令牌粘贴降级

1. 用户在 `SetupForm`（或展开“手动粘贴令牌”面板）填入 `SLACK_BROWSER_TOKEN`（`xoxc-`）与 `SLACK_SESSION_COOKIE`（`xoxd-`），调用 `PUT /api/plugin-connections/{id}/configuration`（服务端校验前缀与禁止空白/分号/换行后加密落库，回包仅含 `{ configured: true }` 掩码）。
2. 用户点击“连接”，调用 `POST /api/plugin-connections/{id}/connect`：服务端解密凭据到内存 -> 校验格式 -> `auth.test` 验证工作区 -> 拉起常驻 `botseat-connector slack-stealth` -> 拉取并过滤 Bot 可见工具 -> 写入 `tool_snapshot` 与工作区元数据 -> 状态变为 `ready`。

#### 2.5.3 流程 C：会话过期检测与重连闭环

1. 任意时刻（工具调用或后台 RTM/轮询监听）若 Slack 返回鉴权失败错误码（`invalid_auth`、`token_revoked`、`token_expired`、`account_inactive`、`not_authed`、`ekm_access_denied`）或 HTTP 401：
   - 连接器立即将内部 `session_health` 标记为 `expired`、停止后台监听循环，并在工具调用返回 `isError: true` + `code: "slack_session_expired"`，在 `slack_poll_events` 返回 `{ "sessionExpired": true, "errorCode": "...", "events": [] }`。
2. `botseat-worker`（`LongPollSupervisor` / `DbPluginToolBridge`）与 `botseat-server`（`connect_connection` / `test_connection` / `invoke_plugin_tool`）识别 `slack_session_expired` 后统一执行：
   - 将数据库 `plugin_connections.status` 置为 `needs_auth`，`last_error` 写入清晰脱敏重连提示，`config.sessionHealth = "expired"`、`config.sessionExpiredReason`、`config.sessionExpiredAt`；
   - 停止该连接的常驻子进程，避免后台继续用失效令牌请求 Slack；
   - 向 `event_log` 写入 `plugin.connection.disconnected`（附 `reason: "session_expired"`）并触发 `wakeup.notify()`。
3. 桌面端 `ConnectionPanel` / `SlackConnectBlock` 实时感知 `status === "needs_auth"`，立即弹出过期重连警示横幅，用户可一键点击“使用本机 Chrome 重新连接”或展开手动粘贴表单更新令牌，连接成功后立即恢复 `ready` 与新消息监听。

#### 2.5.4 流程 D：实时新消息唤醒例程（频道 / DM / 全工作区）

1. `botseat-worker` 启动 `LongPollSupervisor`，发现 `status = 'ready'` 的 `slack-stealth` 连接，在内存中解密 `secrets_enc` 注入 `PersistentConnectorSpec.secret_env`，持续并发调用 `slack_poll_events(cursor, waitSeconds=20)`。
2. `botseat-connector slack-stealth` 内的 `SlackWatcher`：
   - 启动时先调用 `auth.test` 记录 `self_user_id` 与 `team_id`，再尝试 `rtm.connect` 建立加密 WebSocket（握手附带 `Cookie: d=<xoxd>`）；
   - 若 RTM 可用，实时接收 `type == "message"` 帧；
   - 若工作区返回 `not_allowed_token_type` / `rtm_not_allowed` / `method_deprecated` 或 RTM 连续失败，自动切换为 Web API 轮询模式（默认每 15 秒，支持 `SLACK_WATCH_POLL_SECONDS` 配置与 `429 Retry-After` 退避），首次启动仅将所有已加入频道与 DM 的最新消息 `ts` 写入 `<state_dir>/watch-watermarks.json`（不补发旧消息），后续仅采集 `ts > watermark` 的新消息。
3. 收到新消息后，过滤掉自身发送消息（`user == self_user_id`）及非用户发言子类型（如 `message_deleted`/`channel_join` 等噪声），构造规范化收件事件（`eventType: "message.received"`、`resourceId: channel_id`、`actor: sender_user_id`、`messageId: ts`、`text` ≤ 2,000 字符、`payload` 含 `channelType`：`channel`/`group`/`im`/`mpim`、`threadTs`、`teamId`、`workspaceName`），持久化写入 `inbound-events.json` 并 `Notify` 唤醒 `slack_poll_events`。
4. `PluginEventPoller` 强制覆写 `source = "plugin"`、`plugin = "slack-stealth"`、`accountKey = SHA-256(connectionId)[..24]`，匹配属主用户的启用例程（支持按频道 `C...`/`G...`、按私信 `D...`、按发言人 `U...`/`W...`、或全工作区 `allMessages: true`），校验 `received_at >= subscription_since`，事务内幂等写入 `routine_executions` 与 `job_queue(Automation)`，全部成功后再推进 `plugin_connections.config.event_cursor`。

---

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5

- `botseat_core::plugin_triggers`：共享 Slack 触发器校验/匹配与 `PersistentConnectorSpec` 内存态 `secret_env`。
- `botseat_plugins::connectors::slack`：纯 Rust Slack Web API 客户端、`xoxd -> xoxc` 换取器、RTM/轮询双模监听器、持久化事件队列与并发 stdio MCP 服务。
- `botseat_server::plugins::slack_chrome`：一键本机 Chrome 发现、所有者审批门禁、Cookie 提取与工作区绑定 HTTP 接口。
- `botseat_worker::plugins::{runtime_bridge, event_poller}`：Tier 3 插件桥接、长轮询调度、过期状态自动收敛与例程唤醒。
- `apps/desktop/src/features/plugins/SlackConnectBlock.tsx`：一键 Chrome 连接、内联审批、多工作区选择、手动降级与过期重连横幅 UI。

### 3.2 数据结构

#### 3.2.1 `PersistentConnectorSpec` 扩展（`crates/botseat-core/src/plugin_triggers.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `secret_env` | `BTreeMap<String, String>` | 否 | 仅内存态传递的子进程密钥环境变量 | `#[serde(skip)]`，永不序列化落盘，`Debug` 输出 `[REDACTED]` |
| `persist_auto_start` | `bool` | 否 | 是否允许无密钥 `restore_persisted()` 自启 | 默认 `true`；`slack-stealth` 设为 `false`（由 Worker 解密拉起） |

#### 3.2.2 Slack 例程触发器（`routines.trigger_config`）

```json
{
  "type": "plugin",
  "plugin": "slack-stealth",
  "accountKey": "<24位小写hex>",
  "events": ["message.received"],
  "resourceIds": ["C0123456789", "D0987654321"],
  "actors": ["U0123456789"],
  "allMessages": false
}
```

- `resourceIds`：Slack 频道 ID（`C...` / `G...`）或私信 DM ID（`D...`），格式 `^[CGD][A-Z0-9]{7,20}$`，上限 50 项；
- `actors`：Slack 用户 ID（`U...` / `W...`），格式 `^[UW][A-Z0-9]{7,20}$`，上限 50 项；与 `resourceIds` 同时配置时采用 `AND` 语义；
- `allMessages: true`：监听整个工作区全部频道与私信的新消息，此时 `resourceIds` 与 `actors` 必须均为空。

### 3.3 接口契约

#### 3.3.1 服务端新增 HTTP 接口（`crates/botseat-server/src/plugins/slack_chrome.rs`）

1. **`GET /api/plugin-connections/{id}/slack-chrome/discover?machineId=<optional>`**
   - 权限：连接所有者 + `PluginPolicyAction::ConfigureConnection`。
   - 返回：`{ available, machineId, machineLabel, chromeInstalled, slackProfiles: [{ profileDir, profileName, origins, workspaceDomains }], reason? }`。
2. **`POST /api/plugin-connections/{id}/slack-chrome/connect`**
   - 请求体：`{ machineId?, profileDir?, workspaceDomain?, approvalId? }`。
   - 响应分支：
     - `status: "approval_required"`：返回 `{ approvalId, machineId, machineLabel, origins, message }`（零凭据）；
     - `status: "select_workspace"`：返回 `{ approvalId, workspaces: [{ teamId, teamName, domain, url }] }`（零凭据）；
     - `status: "ready"`：返回 `{ connection, workspace: { teamId, teamName, userId, userName } }`（零凭据）。
   - 错误码：`machine_disconnected`、`approval_required`、`approval_denied`、`chrome_slack_cookie_missing`、`slack_xoxc_bootstrap_failed`、`slack_session_expired`。

#### 3.3.2 Slack MCP 工具清单（Tier 3 `slack-stealth` 命名空间）

- **Bot 可见只读工具（7 个，`readOnlyHint: true`、`untrusted_output: true`）**：
  - `connection_status`：返回当前登录账号与工作区身份元数据（`teamId`、`teamName`、`userId`、`userName`）、监听模式（`rtm_web_socket` / `polling`）、会话健康度与 `subscription_account_key`；
  - `channels_list`：列举工作区公开频道、私有频道、多人私信（`mpim`）与私信（`im`），支持 Enterprise Grid `team_id`；
  - `channels_me`：经 `users.conversations` 列举当前个人账号已加入的频道与私信（支持 `channel_types`、`limit`、`cursor`、`exclude_archived` 与 `team_id`）；
  - `users_search`：经分页 `users.list`（带 5 分钟 TTL 内存缓存与页数上限）按用户名/显示名/邮箱搜索工作区成员；
  - `conversations_history`：读取频道或私信消息历史（支持 `C/G/D` ID、`#channel-name`、`@username`，自动压缩大体积 `blocks`/`files`/`attachments` 在 48 KB 内并保留 `nextCursor`/`hasMore`/`truncated`）；
  - `conversations_replies`：读取消息线程回复（同上支持名称解析与紧凑裁剪）；
  - `conversations_search_messages`：在工作区范围内搜索消息（ID 自动转为 `in:<#C...>` / `from:<@U...>`，并紧凑裁剪返回结果）。
- **Bot 可见写工具（3 个，`ToolRisk::Write`、`SLACK_READ_ONLY=true` 时隐藏，不确定结果绝不自动重试）**：
  - `conversations_add_message`：向频道、私信或线程发送消息；
  - `reactions_add`：为指定消息添加表情回应；
  - `reactions_remove`：移除指定消息的表情回应。
- **宿主专属工具（1 个，`_meta["botseat/hostOnly"] = true` + `_meta["hostOnly"] = true`，Bot 不可见且不可调）**：
  - `slack_poll_events`：Worker 长轮询拉取新消息事件（`cursor`, `waitSeconds`），在会话过期时返回 `{ sessionExpired: true, errorCode, events: [] }`。

---

## 4. 数据与状态模型

### 4.1 数据关系

- `plugin_connections`（PG17）：保存 `plugin_key = "slack-stealth"`、`account_label`、`status`、`last_error`、`secrets_enc`（加密的 `SLACK_BROWSER_TOKEN` + `SLACK_SESSION_COOKIE`）、`config`（`ownerUserId`、`values`、`tool_snapshot`、`runtime_generation`、`event_cursor`、`persistentState: true`、`workspaceName`、`teamId`、`userId`、`userName`、`authMethod`、`sessionHealth`、`sessionExpiredReason`、`sessionExpiredAt`）。
- `/data/plugin-state/slack-stealth/<accountKey>/`（`0700`，位于 `asset_root` 之外）：仅存放无密钥的 `supervisor.json`、`watch-watermarks.json`、`inbound-events.json`（均 `0600`）。

### 4.2 状态流转

| 连接状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `disconnected` | 新建/已保存配置或已手动断开 | 新建连接、修改配置、用户点击断开 | 一键 Chrome 连接或手动点击连接 -> `ready`；删除账号 |
| `ready` | 会话校验通过，常驻监听运行中 | `auth.test` 通过且常驻连接器拉起成功 | 检测到 `slack_session_expired` -> `needs_auth`；用户断开 -> `disconnected`；删除账号 |
| `needs_auth` | 会话过期/吊销或归档导入待重连 | Slack 返回 `invalid_auth`/`token_revoked` 等鉴权失效错误，或 Portable Archive 导入 | 一键 Chrome 重连或更新令牌并连接 -> `ready`；删除账号 |
| `error` | 非鉴权类持续异常（如网络不可达） | 连接或探测遇非鉴权故障 | 重试/重连恢复 -> `ready` |

---

## 5. 错误处理

### 5.1 错误类型与脱敏映射

- `invalid_slack_credentials`（400）：`xoxc-` 或 `xoxd-` 格式非法（空白、换行、分号或前缀错误），绝不回显原值。
- `slack_session_expired`（401）：Slack 返回 `invalid_auth`、`token_revoked`、`token_expired`、`account_inactive`、`not_authed`、`ekm_access_denied` 或 HTTP 401；自动触发 `status = needs_auth` 与重连引导。
- `chrome_slack_cookie_missing`（422）：Chrome 中未找到未过期的 `.slack.com` `d` Cookie，提示先在 Chrome 登录 Slack 或改用手动粘贴。
- `slack_xoxc_bootstrap_failed`（422）：拿到 `d` Cookie 但工作区页面因 SSO/SAML 跳转未返回 `xoxc-` 令牌，提示改用手动粘贴令牌。
- `slack_rate_limited`（429）：尊重 `Retry-After` 响应头退避重试（仅只读与监听，写操作不自动重试）。

### 5.2 处理策略

1. 写操作（`conversations_add_message`、`reactions_add`、`reactions_remove`）网络超时或不确定失败时绝不自动重试。
2. 所有日志、错误消息、诊断缓冲与事件输出统一经过 `redact_text`，屏蔽所有 `xox[a-zA-Z]-...` 与 `d=xoxd-...`。
3. 监听循环收到 `slack_session_expired` 后立即停止轮询/RTM 连接，等待用户重新连接后由递增 `runtime_generation` 重新启动。

---

## 6. 正确性属性

### 6.1 属性 1：凭据零明文泄漏

*对于任何*配置保存、一键 Chrome 导入、工具调用、异常报错、长轮询事件、磁盘状态文件（`supervisor.json`、`inbound-events.json`、`watch-watermarks.json`）或对话转录，输出与落盘文本中均绝对不包含 `xoxc-` 或 `xoxd-` 明文。

**验证需求：** 需求 1、需求 5

### 6.2 属性 2：Chrome Cookie 提取严格审批门禁

*对于任何*来自桌面端或 API 的 `slack-chrome/connect` 请求，在不存在有效且已批准的 `approval_requests(kind = 'host_action')` 时，服务端绝不向宿主机桥接发起带非空 `origins` 的 Cookie 解密请求；已批准单据在单次消费后不可重放。

**验证需求：** 需求 1

### 6.3 属性 3：过期会话确定性收敛

*对于任何*触发 `invalid_auth` / `token_revoked` / HTTP 401 的工具调用或长轮询周期，系统必将连接状态原子切换为 `needs_auth`、停止常驻进程、记录 `sessionHealth = "expired"` 并推送状态事件。

**验证需求：** 需求 2

### 6.4 属性 4：事件唤醒至少一次、幂等去重与作用域隔离

*对于任何*来自 Slack 频道、私信或全工作区的新消息，事件 ID 确定性去重、早于 `subscription_since` 的积压消息绝不触发、不同用户/不同 `accountKey` 严格隔离，且仅在全部匹配例程入队后推进游标。

**验证需求：** 需求 4

### 6.5 属性 5：Tier 3 与前缀缓存零漂移

*对于任何*启用 `slack-stealth` 的对话轮次，全部 10 个 Bot 工具均位于 Tier 3 `<dynamic_tool_catalog>`（`untrusted_output: true`），`slack_poll_events` 对 Bot 完全不可见，同 Compaction Epoch 内顶层 `tools` 与 `system` 前缀字节恒定。

**验证需求：** 需求 3

---

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`slack-stealth` 触发器校验与匹配（频道 `C`/`G`、私信 `D`、发言人 `U`/`W`、AND 语义、`allMessages: true`、跨账号隔离、离职交接脱敏）与 `PersistentConnectorSpec.secret_env` 零序列化 + `Debug` 脱敏。
- `botseat-plugins`：`redactor` 屏蔽 `xoxc-`/`xoxd-`；`PersistentConnectorSupervisor` 内存态注入 `secret_env` 且 `supervisor.json` 零明文；Slack 凭据校验、`xoxd -> xoxc` HTML/JSON 解析（单工作区、多工作区、SSO 失败）、全部 10 个工具与 `slack_poll_events` 对接本地模拟 HTTP/WS 服务器、RTM WebSocket 实时唤醒 + 轮询降级 + 冷启动水位过滤 + 自身发言过滤 + 429 退避、过期错误分类与 `HostOnlyToolSet`/`ToolPermissionGate` 测试。
- `apps/desktop`：`SlackConnectBlock` 组件单测（过期重连横幅、一键 Chrome 审批流程、多工作区选择、手动降级表单）与 `npx tsc --noEmit`。

### 7.2 集成测试（PG17 临时容器，经 `bash scripts/test-db.sh`）

- `botseat-db`：Portable Archive 导入重置 `slack-stealth` 为 `needs_auth`；企业离职交接剥离 `slack-stealth` `accountKey`。
- `botseat-server`：一键 Chrome 发现 -> 无审批返回 `approval_required` -> 批准并单次消费 -> 经真实 `HostBridgeWorker` + `ChromeCookieCollector` 提取加密测试 DB 中的 `d` Cookie -> 对接本地模拟 Slack 服务器换取 `xoxc` 并完成 `auth.test` 加密落库 -> 工具调用 -> 模拟 `invalid_auth` 触发自动转 `needs_auth` -> 手动粘贴更新凭据重连 -> 检查数据库/日志/HTTP 响应零明文泄漏。
- `botseat-worker`：`LongPollSupervisor` + `PluginEventPoller` 对接真实 `PersistentConnectorSupervisor` 与本地模拟 Slack HTTP/WS 服务器，验证按频道、按私信（DM）、按全工作区新消息唤醒例程、时间水印过滤、去重、跨用户/跨账号隔离、长轮询遇 `invalid_auth` 自动收敛为 `needs_auth`、以及 `spec004_2_prefix_and_parity` 前缀稳定性回归。

### 7.3 真实账号端到端验收与诚实 `BLOCKED` 边界

- 所有可在本地闭环验证的真实链路（真实 PG17 + 真实 `botseat-server` + 真实 `botseat-worker` + 真实 `PersistentConnectorSupervisor` + 真实 `HostBridgeWorker`/`ChromeCookieCollector` + 本地模拟 Slack HTTP/WS 服务器 + 桌面端构建/单测）必须实跑并记录真实命令输出；
- 涉及**真实外部 Slack 个人工作区账号**的联调项（真实 Chrome 登录 Slack 工作区一键导入、真实 Slack 频道收发消息与外网 RTM/轮询唤醒、真实登出触发外网会话过期）在无真实测试账号时必须如实标记为 **`BLOCKED`** 并清晰列出未验证项。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2.5.1、§2.5.2、§3.3.1 | `botseat-server` PG17 Chrome 审批导入与手动粘贴测试 + 桌面端 `SlackConnectBlock` 单测 |
| 需求 2 | §2.5.3、§4.2、§5.1 | `botseat-plugins` 过期分类单测 + Server/Worker PG17 过期自动收敛测试 + 前端横幅测试 |
| 需求 3 | §3.3.2、§6.5 | Slack 工具集单测 + `HostOnlyToolSet` / `SLACK_READ_ONLY` + `spec004_2` 前缀与 Parity 测试 |
| 需求 4 | §2.5.4、§3.2.2、§6.4 | `plugin_triggers` 单测 + RTM/轮询双模单测 + Worker 长轮询 PG17 集成测试 |
| 需求 5 | §2.2、§6.1 | `supervisor` 零落盘单测 + `redactor` 单测 + DB Archive/Handover 与全链路零明文断言 |

---

## 8. 风险与待确认项

### 8.1 风险

- **Slack 服务条款（ToS）与工作区安全可见性风险**：本连接器使用用户个人浏览器会话（`xoxc-` / `xoxd-`）以本人身份访问 Slack，并非官方 OAuth App；所有 API/RTM 活动均可能出现在工作区管理员审计日志、企业 DLP/EKM 监控或异常会话告警中，且可能受所在组织安全规范或 Slack 服务条款约束。插件配置页（`locales/{en,zh-CN}.json` 与 `catalog.rs`）已显式声明上述风险，建议用户在确认合规的前提下使用并按需开启只读模式（`SLACK_READ_ONLY`）。
- **Enterprise Grid / SAML 工作区限制**：部分高度受限的 Slack 企业工作区可能同时禁用 `rtm.connect` 并通过 Cloudflare/TLS 指纹或 SAML 拦截 `d` Cookie 自动换取 `xoxc`；本设计通过“自动降级 Web API 轮询”与“手动令牌粘贴降级”保证可用性，并在实机验收时需真实观察。
- **Web API 轮询频率与 429 限流**：在未启用 RTM 的工作区中，频道数量较多时轮询会受 Slack Tier 3 限流约束；连接器通过分页 `users.conversations` 仅发现已加入频道与私信、单轮上限 20 个频道（活跃优先 + 其余轮转）与请求节流控制配额，并在只读 GET 上执行有界 429 `Retry-After` 重试（写操作绝不自动重试）。

### 8.2 待确认项（需真实账号验收）

- 需使用真实已登录 Slack 个人账号的本机 Chrome 进行外网一键导入、真机频道/DM 收发与真实会话过期重连验收（当前环境无可用测试 Slack 账号，将在验收记录中标注为 `BLOCKED`）。

### 8.3 与 010.7 Signal 的合并注意

本分支（`spec/010.8-slack`）与并行开发分支 `spec/010.7-signal` 存在若干共享触点；后续统一合入 `main` 时需注意以下文件与约定（本分支已按易合并形态收口）：

1. **`crates/botseat-core/src/plugin_triggers.rs`**：本分支保留原函数名 `sanitize_whatsapp_handover_trigger` 作为主入口，并已同时覆盖 `Some("whatsapp" | "signal" | SLACK_STEALTH_PLUGIN_KEY)`，同时保留 `sanitize_personal_account_handover_trigger` 别名；合并时保持三者并集即可。`PersistentConnectorSpec.secret_env` 与 `persist_auto_start` 字段已保持兼容，Signal 分支不使用 `secret_env` 时默认为 `BTreeMap::new()`，不会产生破坏性冲突。
2. **`crates/botseat-worker/src/plugins/event_poller.rs`**：个人账号连接器判断已统一收口为 `matches!(plugin_key, "whatsapp" | "signal" | SLACK_STEALTH_PLUGIN_KEY)`，合并时无需再叠加独立 `if` 分支。
3. **`crates/botseat-plugins/src/connectors/catalog.rs`**：内置插件数组 `ALL_BUILTIN_PLUGIN_KEYS`、`builtin_manifests_without_locales`、`builtin_plugin_package_files` 与 `plugin_category` 均会同时新增 `signal` 与 `slack-stealth`，合并时保留双方条目即可。
4. **`crates/botseat-db/src/archive/mod.rs`**：`export_from_v2` 与 `import_into` 已对 `slack-stealth` 剥离 `secrets_enc` 与会话元数据，并在 `import_into` 提前纳入 `Some("whatsapp" | "signal" | "slack-stealth")`；合并时确保 `signal` 的导出/导入剥离规则与 `slack-stealth` 保持一致。
5. **`crates/botseat-plugins/src/mcp_client.rs`**：`build_persistent_connector_spec` 与 `apply_persistent_connector_secrets` 同时服务 WhatsApp / Signal / Slack，合并时保留 `persist_auto_start` 与 `secret_env`（经 stdio 私有握手帧传递）支持即可。
6. **`crates/botseat-plugins/src/permission_gate.rs`**：若 Signal 与 Slack 均扩展默认工具权限规则，合并时取两者条目并集并核对单测。
7. **`crates/botseat-plugins/src/supervisor.rs`**：与 `spec/010.7-signal` 合并时必须同时保留双方能力：
   - 保留 Signal 在 `remove_state` 中通过 `REMOVE_TOOL_TIMEOUT`（15 秒）临时 `ensure_started` 后执行 `removeTool` 的逻辑；
   - 保留 Slack 的停机/拆卸状态收口块（`supervise_restart = false`、`persist_auto_start = false`、`stopping = true`、中止 `restart_task`、`restart_task_active = false`），以及重启循环在 `Ok(())` 后的 `child.is_none()` 二次检查与 `ensure_started()` 先中止休眠 `restart_task` 的防护；
   - 合并 `init_timeout` 保留 Signal 对 `whatsapp | signal` 的 150 秒冷启动超时，同时保留 Slack 的 `_botseatPrivateSecrets` 私有 stdio 握手注入与 `initialized` 门禁（`initialize` 成功后才置 `initialized = true` 并发送 `notifications/initialized`）；
   - Signal 侧单测构造 `PersistentConnectorSpec` 时需补齐新增字段 `secret_env` 与 `persist_auto_start`。
