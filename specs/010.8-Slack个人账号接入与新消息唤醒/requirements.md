# 需求文档 - Slack 个人账号接入与新消息唤醒

状态：Approved

## 简介

大量个人用户与团队成员希望让 BotSeat 机器人以自己的 Slack 个人账号身份搜索历史消息、阅读频道与线程、发送回复、添加表情回应，并在指定频道、私信（DM）或整个工作区有新消息到达时自动唤醒机器人处理；但许多工作区不允许普通成员自行安装自定义 Slack App 或申请 OAuth 审批。

同时，Slack 个人账号并不提供类似 WhatsApp 的手机扫码（QR Code）配对流程：必须依赖浏览器登录态凭据（`xoxc-` 浏览器令牌与 `xoxd-` `d` 会话 Cookie），且该会话在用户退出登录、修改密码或触及企业会话策略后会失效。

本 Spec 旨在 `botseat-rs` 中以纯 Rust 交付安全、易用、可长期稳定运行的 Slack 个人账号连接器（`slack-stealth`），核心收益包括：

1. 通过本机宿主机桥接（`FP-095` / Spec 013.1）提供经过所有者显式审批的**“使用本机 Chrome 一键连接”**体验，大幅降低手动抓包门槛，同时保留**手动粘贴令牌**降级通道；
2. 建立跨连接器、服务端、Worker 与桌面端的**清晰会话过期检测与重连提示闭环**；
3. 复用 Spec 010.5 常驻连接器运行时（零 `botseat-computer` 云电脑依赖），新增**按频道、私信（DM）或全工作区的新消息唤醒例程**能力；
4. 严格保证 `xoxc` / `xoxd` 凭据加密落盘且永不出现在日志、事件流、状态文件、审批载荷、子进程环境变量（`/proc/<pid>/environ`）或对话转录中。

> **合规与工作区安全可见性声明（Slack ToS / 企业安全策略）**：本能力使用用户本人的 Slack 浏览器会话凭据（`xoxc-` / `xoxd-`）以个人身份访问 Slack Web/RTM 接口。该行为可能被所在工作区管理员、企业安全审计日志（Audit Logs / DLP / EKM）或会话风控策略观察到，并可能受所属组织的可接受使用政策（AUP）及 Slack 服务条款（Terms of Service）约束；产品配置页（中/英文文案）须明确提示该风险，用户应仅在合规授权的工作区中使用，并可按需开启 `SLACK_READ_ONLY` 只读模式降低风险。

## 术语表

- **System**：BotSeat Rust 服务端、Worker、常驻连接器运行时、宿主机桥接与桌面端整体系统。
- **`xoxc` 浏览器令牌**：Slack Web 客户端使用的工作区级个人会话令牌（前缀 `xoxc-`）。
- **`xoxd` 会话 Cookie**：Slack 在 `.slack.com` 域下颁发的 `HttpOnly` 登录 Cookie `d`（前缀 `xoxd-`），必须与 `xoxc` 配对使用。
- **宿主机桥接 Chrome Cookie 提取（`FP-095`）**：Spec 013.1 已实现的桌面端本机能力 `RequestCookieOriginApproval`，分阶段枚举域名并在所有者审批后于本机解密 Chrome Cookie。
- **常驻连接器运行时**：Spec 010.5 在 `botseat-plugins` / `botseat-daemon` 中实现的 `PersistentConnectorSupervisor` 与 `events.longPoll` 长轮询调度体系。

## 范围说明

### In Scope

- 内置插件 `slack-stealth` 清单、中英文本地化文案、图标与机器人使用技能 `skills/slack-stealth/SKILL.md`；
- 三位一体的个人账号认证与恢复方案：
  1. 使用本机 Chrome 一键连接（经宿主机桥接 `FP-095` 枚举 Slack 域名 -> 所有者显式审批 -> 内存提取 `d` Cookie 并换取工作区 `xoxc` 令牌 -> 验证并加密落库）；
  2. 手动粘贴 `xoxc` 与 `xoxd` 令牌降级配置；
  3. 清晰的会话过期/吊销检测（工具调用与后台监听双路径）、状态流转回 `needs_auth` 与桌面端重连引导；
- 完整工具能力对等（共 10 个 Bot 可见工具 + 1 个宿主专属长轮询工具）：频道列表、当前账号信息、用户搜索、频道/私信历史读取、线程回复读取、工作区消息搜索、发送消息/线程回复、添加/移除表情反应、连接诊断状态与 `slack_poll_events`；
- 基于 Spec 010.5 常驻运行时的新消息唤醒（Slack RTM WebSocket 实时订阅 + Web API 游标轮询自动降级），支持按频道（`C...`/`G...`）、私信（`D...`）、发言人（`U...`/`W...`）或全工作区（`allMessages: true`）触发例程；
- 全链路加密存储（`plugin_connections.secrets_enc`）、内存态密钥传递、集中脱敏与 Portable Archive / 企业离职交接隔离。

### Out of Scope

- 不支持需要工作区管理员审批的 Slack OAuth App / Bot Token（`xoxb-`）注册流程（该场景可继续通过托管目录或自定义 MCP 接入）；
- 不直接修改 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`（仅在 Spec 文档内输出建议变更条目）；
- 不修改 `crates/botseat-server/src/plugins/lifecycle.rs`；
- 不依赖 `botseat-computer` 云电脑容器。

## 需求

### 需求 1：个人账号一键 Chrome 连接与手动粘贴降级

**用户故事：** 作为个人用户，我希望在无二维码配对的情况下能够一键从本机 Chrome 导入已登录的 Slack 会话，并在无本机 Chrome 或特殊企业环境下随时降级为手动粘贴令牌，以便快速安全地接入个人 Slack 账号。

#### 验收标准

1. WHEN 用户在桌面端打开 `slack-stealth` 连接详情并触发检测本机 Chrome THEN System SHALL 通过现有宿主机桥接 `RequestCookieOriginApproval`（空 `origins` 阶段一）枚举本机 Chrome Profile 中已登录的 `*.slack.com` 域名，且此阶段不读取任何 Cookie 明文值。
2. WHEN 用户点击“使用本机 Chrome 连接” THEN System SHALL 创建或校验匹配的 `approval_requests(kind = 'host_action')` 所有者审批单（载荷不含任何 Cookie/令牌明文），在获得所有者明确批准并单次消费后，仅在内存中提取 `d` Cookie（`xoxd-`）并向 Slack 换取目标工作区 `xoxc-` 令牌（若存在多个工作区则允许用户选择目标工作区，且不向前端回传任何令牌明文）。
3. WHEN 本机无在线桌面宿主机桥接、Chrome 未登录 Slack、或工作区因 SAML/SSO 限制无法自动换取 `xoxc-` 时 THEN System SHALL 返回明确错误指引，并允许用户通过手动表单粘贴 `SLACK_BROWSER_TOKEN`（`xoxc-`）与 `SLACK_SESSION_COOKIE`（`xoxd-`）完成保存与连接。
4. WHEN 用户提交格式非法的令牌（非 `xoxc-`/`xoxd-` 前缀或含空白/换行/分号）THEN System SHALL 拒绝保存或连接并返回脱敏校验错误（绝不回显原始输入）。
5. WHEN 凭据通过 `auth.test` 校验成功 THEN System SHALL 将令牌加密存入 `plugin_connections.secrets_enc`，在 `config` 中仅记录非敏感工作区元数据（`teamId`、`workspaceName`、`userId`、`userName`、`authMethod`），拉起常驻连接器并进入 `ready` 状态。

### 需求 2：会话过期检测与清晰重连提示

**用户故事：** 作为用户，当我的 Slack 浏览器会话因登出、改密或策略轮换失效时，我希望系统立即识别过期状态并给出清晰的重连入口，而不是静默失败或不断报错。

#### 验收标准

1. WHEN 任何 Slack 工具调用或后台新消息监听收到 Slack 鉴权失效响应（`invalid_auth`、`token_revoked`、`token_expired`、`account_inactive`、`not_authed`、`ekm_access_denied`、`org_login_required`、`user_disabled`、`team_access_not_granted` 或 HTTP 401）THEN System SHALL 统一归类为 `slack_session_expired`，并立即停止无效重试循环。
2. WHEN 检测到 `slack_session_expired` THEN System SHALL 将对应 `plugin_connections` 更新为 `status = 'needs_auth'`，写入脱敏的过期提示与原因（`config.sessionHealth = "expired"`），向 `event_log` 写入状态变更事件并唤醒订阅客户端，且向机器人返回引导用户重连的清晰工具结果。
3. WHEN 桌面端展示处于 `needs_auth` 或会话过期状态的 Slack 连接 THEN System SHALL 醒目展示过期重连提示横幅，并直接提供“使用本机 Chrome 一键重连”与“手动更新令牌”两个操作入口。

### 需求 3：个人 Slack 核心工具对等与 Tier 3 契约规范

**用户故事：** 作为机器人使用者，我希望机器人能够搜索消息、读取频道与线程、查询用户、发送消息及添加/移除表情回应，同时不破坏机器人上下文前缀缓存与权限边界。

#### 验收标准

1. WHEN Slack 连接处于 `ready` 状态 THEN System SHALL 经 `DbPluginToolBridge` 仅在 Tier 3 `<dynamic_tool_catalog>`（命名空间 `slack-stealth`，标记 `untrusted_output: true`）暴露 Bot 可见工具：`connection_status`、`channels_list`、`channels_me`、`users_search`、`conversations_history`、`conversations_replies`、`conversations_search_messages`、`conversations_add_message`、`reactions_add`、`reactions_remove`；绝不改写顶层 Tier 1 `tools` 数组。
2. WHEN 宿主专属工具 `slack_poll_events` 被模型尝试发现或调用 THEN System SHALL 通过 `HostOnlyToolSet` 严格隐藏并拦截（返回 `404 plugin_tool_not_found`）。
3. WHEN 用户开启只读模式（`SLACK_READ_ONLY = true`）或调用来自 `research_readonly` 子代理 THEN System SHALL 隐藏/拒绝 `conversations_add_message`、`reactions_add`、`reactions_remove`，仅保留只读查询工具。
4. WHEN 写操作（发消息/加表情）请求超时或网络结果不确定 THEN System SHALL 返回明确错误且绝不自动重试，避免重复发消息。

### 需求 4：基于常驻运行时的新消息唤醒（按频道、私信或全工作区）

**用户故事：** 作为用户，我希望当指定的 Slack 频道、某个私信（DM）或整个工作区有新消息到达时，系统能自动唤醒我的机器人执行例程，且不会因历史消息或重复拉取导致误触发。

#### 验收标准

1. WHEN Slack 连接进入 `ready` 状态 THEN `botseat-worker` 的 `LongPollSupervisor` SHALL 通过 Spec 010.5 `PersistentConnectorSupervisor` 维护单连接唯一常驻 `botseat-connector slack-stealth` 进程并并发长轮询 `slack_poll_events(cursor, waitSeconds=20)`（零 `botseat-computer` 依赖，长轮询不阻塞普通工具调用）。
2. WHEN 常驻进程启动监听 THEN System SHALL 优先使用当前会话建立 Slack RTM WebSocket 实时监听；若目标工作区禁用或不支持 RTM（如 `not_allowed_token_type` / `rtm_not_allowed` / Enterprise Grid），则自动无感降级为带每频道时间戳水位的 Web API 轮询模式（遵守 `Retry-After` 限流），且冷启动首次仅记录水位不补发历史旧消息。
3. WHEN 收到他人发送的新消息（自动过滤本账号自身发言与非消息子类型噪声）THEN 连接器 SHALL 计算确定性 `eventId = SHA-256(JSON.stringify([teamId, channelId, ts]))`，持久化至 `0600` 的 `inbound-events.json`（保留 24 小时、上限 5,000 条）并立即唤醒阻塞中的 `slack_poll_events`。
4. WHEN 用户为机器人配置 `type = "plugin"`、`plugin = "slack-stealth"` 的事件例程 THEN System SHALL 支持：
   - 按频道唤醒（`resourceIds` 为频道 ID `C...` / 私有频道 `G...`）；
   - 按私信唤醒（`resourceIds` 为 DM ID `D...`）；
   - 按发言人过滤（`actors` 为用户 ID `U...` / `W...`，与 `resourceIds` 同时配置时采用 `AND` 语义）；
   - 按全工作区唤醒（`allMessages: true` 且 `resourceIds`/`actors` 均为空）；
   且强制校验 24 位小写十六进制 `accountKey` 与 `events: ["message.received"]`。
5. WHEN 新消息进入 `PluginEventPoller` THEN System SHALL 强制覆写 `source`/`plugin`/`account`/`accountKey`，按所属用户（`ownerUserId`）与 `accountKey` 隔离，过滤早于最新订阅修订创建时间（`received_at < subscription_since`）的旧积压事件，并通过 `routine_executions(dedupe_key)` 与 `job_queue(dedupe_key)` 保证幂等唤醒，全部派发成功后才推进游标。

### 需求 5：凭据加密、零泄漏与迁移/离职交接隔离

**用户故事：** 作为安全合规负责人，我希望个人 Slack 凭据全程加密且绝不泄漏到任何日志、事件、磁盘明文文件、归档包或离职交接包中。

#### 验收标准

1. WHEN `SLACK_BROWSER_TOKEN` 与 `SLACK_SESSION_COOKIE` 被保存或传递给常驻连接器 THEN System SHALL 仅在 PG17 `plugin_connections.secrets_enc` 中加密持久化；`PersistentConnectorSupervisor` 写入磁盘的 `supervisor.json` 绝对不包含任何 `secret_env` 明文，且凭据通过私有 stdin 管道在 MCP `initialize` 握手帧内传入子进程（不经环境变量 `/proc/<pid>/environ` 或命令行参数），内存中由 `zeroize::Zeroizing` 保护，`inbound-events.json` 与 `watch-watermarks.json` 绝不写入凭据。
2. WHEN 任意模块记录日志、错误消息、诊断缓冲、审计事件或工具输出 THEN 集中脱敏器（`redactor.rs`）SHALL 自动屏蔽所有 `xox[a-zA-Z]-...`、`xapp-...`、`xoxe.xoxp-...`、`xoxd%2D...`、`d=xoxd-...` 与 `d%3Dxoxd-...` 字符串，确保日志、事件与对话转录零泄漏。
3. WHEN 执行 Portable Archive 导出/导入或企业离职交接（`FP-080`）THEN System SHALL 在 Archive 导出与导入两端均剥离/置空 `slack-stealth` 的 `secrets_enc` 与工作区身份/健康态元数据并重置为 `needs_auth`（清理游标与租约）；离职交接导出包严禁包含任何 `plugin_connections` 凭据，且必须剥离前任 `slack-stealth` 例程的 `accountKey` 并标记 `requiresRebind: true`。

## 非功能需求

### 非功能需求 1：性能与资源占用

1. WHEN `botseat-worker` 在轻量 `alpine:3.21` 容器运行 THEN 本 Spec 不引入任何外部重型运行时或镜像体积膨胀（纯 Rust 实现，零额外二进制下载负担）。
2. WHEN `slack_poll_events` 处于 20 秒长轮询等待 THEN 同连接上的普通工具调用（如 `channels_list`、`conversations_add_message`）SHALL 在 500ms 内完成路由分发，无队头阻塞。

### 非功能需求 2：可靠性与容错

1. WHEN `botseat-daemon` 重启或容器升级 THEN `LongPollSupervisor` SHALL 自动从 PG17 加载 `status = 'ready'` 的 Slack 连接并在内存中解密凭据拉起常驻连接器，无需人工重新连接。
2. WHEN 常驻连接器意外崩溃 THEN `PersistentConnectorSupervisor` SHALL 按指数退避（`1s -> 2s -> 5s -> 10s -> 30s`）自动重启，并通过持久化的 `inbound-events.json` 与 `watch-watermarks.json` 续接未确认事件。

### 非功能需求 3：可维护性与测试诚实性

1. WHEN 新增或调整工具 THEN System SHALL 严格遵守 `20261224-机器人提示词与工具注入架构及新增工具开发规范.md` 六条红线，并通过服务端 Parity 与跨轮前缀稳定性 PG17 回归测试。
2. WHEN 缺少真实个人 Slack 账号完成外网真机验收 THEN 验收文档与任务清单 SHALL 如实将对应真机项标记为 `BLOCKED`，绝不伪造成功。

## 成功定义

- 需求 1～5 全部代码实现落地并通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 与桌面端 `npx tsc --noEmit`；
- 单元测试与一次性 PG17 临时容器集成测试（经 `bash scripts/test-db.sh`）覆盖一键 Chrome 审批导入、手动粘贴、过期会话检测与自动降级 `needs_auth`、全量 10 个工具与只读/宿主隔离、RTM WebSocket 与轮询降级新消息唤醒（按频道/DM/全工作区/去重/时间水印/跨账号隔离）、前缀稳定性与全链路零明文泄漏；
- 验收记录如实区分已通过的真实本地端到端链路与因缺少真实 Slack 账号而标记 `BLOCKED` 的项，供独立 Agent 复核。
