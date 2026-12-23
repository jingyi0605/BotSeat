# Spec 010.1 插件连接配置与 `OutcomeGo` 对照报告

对照基准：
- 参考实现仓库：`/Volumes/MacData/Users/jackson/Code/OutcomeGo`（只读）
- 目标实现仓库：`/Volumes/MacData/Users/jackson/Code/botseat-rs`（Spec 010.1）

结论标签说明：
- **一致**：行为、字段、状态机或接口语义已与 `OutcomeGo` 一致。
- **已修正对齐**：对照发现真实逻辑偏差，已在本次改动中直接修正。
- **保留架构差异**：属于 BotSeat 合理架构差异（如多租户 `ownerUserId`、Hub 双仓策略、`SecretEdit { mode, value }`、Tauri 桌面端宿主桥、Rust 原生连接器实现、`botseat-worker` 兼容约束等），有意保留并说明理由。
- **仍未对齐**：依赖跨模块重构或新增外部 crate 依赖，暂不强改，如实记录。

---

## 一、内置 27 个插件清单与通知/分发器对照

| 项目 | OutcomeGo 位置 | botseat 位置 | 结论及原因 |
| --- | --- | --- | --- |
| `wechat` 清单与扫码工具 | `packages/plugins/wechat/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **一致（含工具名架构差异）**：均 `transport: stdio`、`auth: none`、`persistentState: true`、无 setup 表单字段、声明 5 个 `deviceLink` 工具与 24h 回复窗口。Rust 原生分发器采用标准化工具名 `device_link_*` / `poll_messages` / `deliver_message`（`OutcomeGo` 为 `wechat_*`），且文本单段上限 1800 匹配 `comm.rs` 分片逻辑，属保留架构差异。 |
| `feishu-bot` 清单 | `packages/plugins/feishu-bot/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **保留架构差异**：字段 `FEISHU_APP_ID` / `FEISHU_APP_SECRET` 均必填；`OutcomeGo` 将 `FEISHU_APP_ID` 标为 `secret: true`，`botseat` 保持 `secret: false`（App ID 属应用标识且演示适配器及既有测试将其存于 `values`）。 |
| `feishu-notify` 清单与签名投递 | `packages/plugins/feishu-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：字段 `FEISHU_WEBHOOK_URL` / `FEISHU_WEBHOOK_SECRET` 均必填且 `secret: true`；`max_text_chars` 从 `4000` 对齐为 `2000`；报文格式由 `msg_type: "text"` 对齐为 `msg_type: "post"`（`zh_cn.title + content`）；限流重试码对齐为 `11232`（移除错误标记为可重试的格式错误码 `9499`）。 |
| `dingtalk-bot` 清单 | `packages/plugins/dingtalk-bot/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **已修正对齐**：补齐缺失的必填密钥字段 `DINGTALK_ROBOT_CODE`（`secret: true`）；`DINGTALK_CLIENT_ID` 保留非密钥与 `feishu-bot` 一致。 |
| `dingtalk-notify` 清单与签名投递 | `packages/plugins/dingtalk-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：字段 `DINGTALK_WEBHOOK_URL` / `DINGTALK_WEBHOOK_SECRET` 一致；`max_text_chars` 从 `4000` 对齐为 `600`；正文分隔对齐为 `{title}\n\n{body}`；限流重试码补齐 `45009`。 |
| `dingtalk-workspace` 清单 | `packages/plugins/dingtalk-workspace/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **一致**：纯 `skills` 插件，`connections: []`，无连接配置表单。 |
| `email` 清单 | `packages/plugins/email/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **已修正对齐**：`IMAP_SERVER`、`SMTP_SERVER` 由 `required: true` 修正为 `required: false` 且默认值 `"auto"`；补齐 `EMAIL_USERNAME` 默认值 `"auto"`、`OWNER_ADDRESSES` 默认值 `"none"` 与说明文案。 |
| `bitwarden` 清单与 URL 格式 | `packages/plugins/bitwarden/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **已修正对齐（含部分差异）**：`BW_SERVER_URL` 的 `format` 由 `"url"` 对齐为 `"https-origin"`；`BW_MASTER_PASSWORD` 在前端不 trim 以保留首尾空白。`BW_CLIENT_ID` 保持 `secret: false` 以兼容既有集成测试（`OutcomeGo` 为 `secret: true`）。 |
| `notion` 清单 | `packages/plugins/notion/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **一致（OAuth 动态注册见下节）**：`transport: http`、`auth: oauth`、`endpoint: "https://mcp.notion.com/mcp"`、`setup: None`。 |
| `github` 清单与令牌传递 | `packages/plugins/github/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs`、`crates/botseat-server/src/plugins/connections.rs` | **已修正对齐（含字段名兼容）**：`endpoint: "https://api.githubcopilot.com/mcp/"` 与 `auth: token` 一致；修复服务端 `connect`/`test`/`invoke` 未解析清单 `endpoint` 及未读取 `GITHUB_TOKEN`/`token` 注入 `Authorization: Bearer` 的逻辑缺陷。清单保留 `GITHUB_TOKEN`（`OutcomeGo` 为 `token`）以兼容 `demo-adapter` 及既有测试，服务端同时兼容两者。 |
| `webdav-nas` 清单 | 无（`OutcomeGo` 未包含） | `crates/botseat-plugins/src/connectors/catalog.rs` | **保留架构差异**：BotSeat 内置扩展插件，保持原样。 |
| `siyuan` 清单 | `packages/plugins/siyuan/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **已修正对齐**：3 个字段名、必填与密钥属性完全一致；为 `SIYUAN_DEFAULT_NOTEBOOK` 补齐默认值 `""` 与说明。 |
| `home-assistant` 清单 | `packages/plugins/home-assistant/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **已修正对齐**：补齐缺失的 3 个可选字段 `HA_ACCESS_PROFILE`（默认 `"device_control"`）、`HA_ALLOWED_HIGH_RISK_DOMAINS`、`HA_WATCH_RULES`。 |
| `dsh-web` 清单 | `packages/plugins/dsh-web/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs`、`connections.rs` | **已修正对齐（含字段名兼容）**：将 `MCP_URL` 的 `format` 从 `"url"` 对齐为 `"mcp-url"`，并在服务端 URL 校验与端点解析中同时兼容 `MCP_URL` 与 `mcpUrl`、`API_TOKEN` 与 `token`。字段名保留大写（`MCP_URL` / `API_TOKEN` / `WEBHOOK_SECRET` / `EXCLUDED_WORKSPACES`）以兼容 `webhooks_and_catalog.rs` 及既有 PG 集成测试。 |
| `codex-host` 清单 | `packages/plugins/codex-host/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs`、`dispatcher.rs` | **保留架构差异**：`OutcomeGo` 使用单一 `CODEXHOST_LOGIN_LINK`（含 `#token=`）+ `EXCLUDED_WORKSPACES`；`botseat` 的原生 `CodexHostClient` 显式拆分 `CODEXHOST_BASE_URL`、`CODEXHOST_CLIENT_TOKEN`、`TRACKED_PATH_PREFIXES`、`EXCLUDED_WORKSPACES`。 |
| `amap` 清单与条款校验 | `packages/plugins/amap/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs`、`dispatcher.rs` | **已修正对齐（含合规字段差异）**：修复 `dispatcher.rs` 中 `acceptAmapTerms` 仅认 `Value::as_bool` 导致前端 `SetupForm` 保存字符串 `"true"` 始终校验失败的 Bug，现同时接受布尔值与 `"true"/"1"/"yes"`。保留 `acceptAmapTerms` 字段（BotSeat 显式条款确认要求，`OutcomeGo` 仅声明 `AMAP_API_KEY`）。 |
| `openstreetmap` 清单 | `packages/plugins/openstreetmap/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs` | **一致**：免配置、`transport: stdio`、`auth: none`、`setup: None`。 |
| `bark-notify` 清单与 `/push` 归一化 | `packages/plugins/bark-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：补齐 3 个可选字段 `BARK_GROUP`（默认 `"BotSeat"`）、`BARK_SOUND`、`BARK_LEVEL`；`max_text_chars` 从 `4000` 对齐为 `1000`；`build_notification_channel_request` 为用户填写的 `BARK_SERVER_URL` 自动补齐 `/push` 后缀（对齐 `parseBarkServerUrl`）；投递载荷补齐 `"group": "BotSeat"`。 |
| `gotify-notify` 清单与 `/message` 归一化 | `packages/plugins/gotify-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：`max_text_chars` 对齐为 `2000`；`build_notification_channel_request` 为 `GOTIFY_SERVER_URL` 自动补齐 `/message` 后缀（对齐 `parseGotifyServerUrl`）；响应错误码解析补齐 Gotify 的 `errorCode` 字段。 |
| `ntfy-notify` 清单与限流码 | `packages/plugins/ntfy-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐（含 worker 兼容保留）**：`max_text_chars` 对齐为 `2000`；`notify_shared.rs` 限流码补齐 `42900..=42999`。`NTFY_TOPIC` 在 `OutcomeGo` 为 `secret: true`，在 `botseat` 暂保持 `secret: false`（因 `botseat-worker/src/plugins/notification_dispatcher.rs` 直接从 `config.values.NTFY_TOPIC` 读取，超出 Spec 010.1 改动范围）。 |
| `pushplus-notify` 清单与投递 | `packages/plugins/pushplus-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：字段 `PUSHPLUS_TOKEN`、端点 `https://www.pushplus.plus/send`、载荷 `{ token, title, content, template: "txt" }` 及成功码 `200` 一致；`max_text_chars` 对齐为 `2000`。 |
| `serverchan-notify` 清单与字段名 | `packages/plugins/serverchan-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：清单字段名由 `SERVERCHAN_SEND_KEY` 对齐为 `SERVERCHAN_SENDKEY`（`notify_shared.rs` 同时回退兼容旧键 `SERVERCHAN_SEND_KEY`）；`max_text_chars` 对齐为 `2000`。 |
| `smtp-notify` 清单与投递协议 | `packages/plugins/smtp-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **仍未对齐（已标注说明）**：`OutcomeGo` 通过 `nodemailer` 直连原生 SMTP（7 字段：`SMTP_HOST` 主机名、`SMTP_PORT`、`SMTP_TLS`、`SMTP_USERNAME`、`SMTP_PASSWORD`、`SMTP_FROM`、`SMTP_TO`）；`botseat` 当前无原生 SMTP crate 依赖，保留 HTTP 网关形态并在 `instructions` 明示限制；`max_text_chars` 已对齐为 `5000`。 |
| `telegram-notify` 清单与载荷/错误解析 | `packages/plugins/telegram-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐（含 worker 兼容保留）**：`max_text_chars` 对齐为 `2000`；载荷补齐 `disable_web_page_preview: true` 与数字 `chat_id` 解析；响应解析补齐 `ok === false`、`error_code` 与 `parameters.retry_after`。`TELEGRAM_PROXY_URL` 暂保持 `secret: false`（`botseat-worker` 从 `config.values` 读取，且现有单测显式校验）。 |
| `discord-notify` 清单与载荷安全 | `packages/plugins/discord-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐**：`max_text_chars` 对齐为 `1800`；载荷对齐为 `**{title}**\n{body}`、补齐 `username: "BotSeat"` 与 `allowed_mentions: { parse: [] }` 防止误触 `@everyone`/`@here`；补齐响应体 `retry_after` 解析。 |
| `wecom-notify` 清单与 2048 字节上限 | `packages/plugins/wecom-notify/plugin.json`、`connector/server.ts` | `crates/botseat-plugins/src/connectors/catalog.rs`、`notify_shared.rs` | **已修正对齐（含 worker 兼容保留）**：`max_text_chars` 对齐为 `2000`；`notify_shared.rs` 支持 `WECOM_WEBHOOK_KEY`（自动拼接 `https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...`）并回退兼容 `WECOM_WEBHOOK_URL`；正文按 UTF-8 字节严格截断至 `2048` 字节；限流码补齐 `45009`。清单保留 `WECOM_WEBHOOK_URL` 以兼容 `botseat-worker`。 |
| `t3-code` 清单与鉴权 | `packages/plugins/t3-code/plugin.json` | `crates/botseat-plugins/src/connectors/catalog.rs`、`dispatcher.rs` | **保留架构差异**：`OutcomeGo` 为 `http + oauth + mcpUrl`；`botseat` 为 `stdio + personal_mode_only: true`（由 `T3CodeClient` 使用 `T3_CODE_BASE_URL` / `T3_CODE_ACCESS_TOKEN`，并在企业空间默认阻断，受 Spec 010/011 集成测试约束）。 |

---

## 二、服务端连接状态机、OAuth、扫码配对与自定义 MCP 对照

| 项目 | OutcomeGo 位置 | botseat 位置 | 结论及原因 |
| --- | --- | --- | --- |
| 连接状态集合与初始态 | `apps/server/src/services/plugin/values.ts`、`management.ts` | `crates/botseat-server/src/plugins/lifecycle.rs`、`connections.rs` | **保留架构差异**：五态集合（`disconnected` / `needs_auth` / `ready` / `error` / `revoked`）对齐；`OutcomeGo` 额外维护 `setupPhase`，安装 OAuth/Token 插件即置 `needs_auth`；`botseat` 无 `setupPhase`，以 `disconnected` 表示未启动、`needs_auth` 表示正在等待交互授权/扫码并驱动前端 2 秒轮询（符合 Spec 010.1 `design.md` §2.3.1）。 |
| `GET/PUT /configuration` 与 `SecretEdit` | `apps/server/src/services/plugin/configuration.ts` | `crates/botseat-server/src/plugins/connections.rs` | **已修正对齐（含架构差异）**：零明文密钥回显一致；新增 `#[serde(alias = "action")]` 使 `SecretEdit` 同时兼容 BotSeat `mode` 与 `OutcomeGo` 的 `action`；保存配置时补齐清除旧 `oauth` 令牌、递增 `runtime_generation`、重置 `disconnected` 并清理 `device_link_state`；URL 校验补齐 `mcpUrl`。多租户 `ownerUserId` 校验与 Hub 策略钩子属保留架构差异。 |
| `POST /connect` 与失败状态落库 | `apps/server/src/services/plugin-service.ts` (`beginConnect`) | `crates/botseat-server/src/plugins/connections.rs` (`connect_connection`) | **已修正对齐**：补齐 Token/OAuth 缺失凭证时的 `NeedsAuth` 落库与 `409 plugin_token_required` / `plugin_oauth_required`；补齐对清单 `endpoint` 及 `token`/`GITHUB_TOKEN`/`API_TOKEN`/`access_token`/`oauth.access_token` 的统一解析与 Bearer 注入；HTTP MCP 探测失败时按 401 分类落库 `NeedsAuth` 或 `Error` 及脱敏 `last_error`（修复原失败不落库缺陷）。 |
| `POST /disconnect` 与 `POST /restart` | `apps/server/src/services/plugin-service.ts` (`disconnect`, `restart`) | `crates/botseat-server/src/plugins/connections.rs` | **一致**：`disconnect` 置 `disconnected`、清理配对态、取消未投递通知并发送 `plugin.connection.disconnected` 事件；`restart` 递增 `runtime_generation` 并重新 `connect`。 |
| `POST /test` | `apps/server/src/services/plugin-service.ts` (`testTool`) | `crates/botseat-server/src/plugins/connections.rs` (`test_connection`) | **已修正对齐（含接口语义差异）**：`OutcomeGo` 的 `/test` 用于按 `{ toolName, arguments }` 试跑指定工具；`botseat` 按 Spec 010.1 §3.3 定义为无参连接连通性健康检查。已修复原先盲目返回 `ok: true` 的缺陷，对已配置 HTTP MCP 端点真实执行 `initialize()` 探活并在失败时落库脱敏 `Error`。 |
| 多账号增删（删除最后一个账号） | `apps/server/src/services/plugin-service.ts` (`addAccount`, `removeAccount`) | `crates/botseat-server/src/plugins/connections.rs` | **保留架构差异**：`OutcomeGo` 删除最后一个账号时重置该记录为 `alias: "default"`；`botseat` 删除行本身而保留安装记录，前端展示“新建连接”按钮（符合 Spec 010.1 任务 3.4 及既有 PG/前端测试）。 |
| OAuth 2.1（PKCE / 单次 state / 回调页 / 手工回调） | `apps/server/src/plugins/oauth-callback.ts`、`oauth-provider.ts`、`services/plugin-service.ts` | `crates/botseat-server/src/plugins/oauth_and_device.rs` | **已修正对齐（含动态注册缺口）**：state 有效期从 10 分钟对齐为 15 分钟；`post_manual_auth` 补齐 Safari 复制 loopback URL 缺 `http://` 前缀的自动补全、重复 `error`/`iss` 参数拦截及 `?error=...` 取消处理；`complete_oauth_exchange` 失败时落库脱敏 `Error`，成功时同步写入 `secrets["access_token"]` 与 `secrets["oauth"]`。公开回调页严格 CSP/nonce/`history.replaceState` 一致。**仍未对齐**：RFC 9728/8414/7591 动态客户端注册（DCR）服务端自动化尚未实现（如 Notion 仍需传入或配置 `clientId`）。 |
| 扫码设备配对（`device-link/poll`、`cancel`） | `apps/server/src/services/plugin/device-link.ts`、`plugin-service.ts` | `crates/botseat-server/src/plugins/oauth_and_device.rs` | **已修正对齐**：固定 `sessionExpiresAt`、单调递增 `challengeGeneration`、PNG Data URL `<= 70KB` 校验一致；调整 `poll_device_link` 状态机判定顺序为 `deadline -> session fence -> readiness`（对齐 `OutcomeGo` 的 `deviceLinkTransition`）。 |
| DSH-WEB 局域网一键配对（`/dsh-pair`） | `apps/server/src/services/plugin/dsh-pairing.ts`、`plugin-service.ts` (`pairDsh`) | `crates/botseat-server/src/plugins/connections.rs` (`post_dsh_pair`) | **仍未对齐（兼容既有契约）**：`OutcomeGo` 接收 `{ hostUrl, username, password }`，登录 DSH `/__codingns/login` 后通过 `workspaceMcp/pair-botseat` 与 `webhook-test` RPC 自动换取并验证 token/webhookSecret；`botseat` 接收 `{ mcpUrl, pairingCode?, apiToken?, webhookSecret? }` 直接写入配置并置 `ready`（已由 Spec 010.1 前端与单测锁定）。 |
| 通知订阅与测试通知 | `apps/server/src/routes/plugin-query.ts`、`plugin-mutation.ts` | `crates/botseat-server/src/plugins/connections.rs` | **一致**：未订阅连接 `GET /notifications` 返回默认关闭态；禁用订阅时取消待投递通知；`POST /notifications/test` 与运行时共用 `build_notification_channel_request` + `deliver_outbound_notification`。 |
| 自定义 MCP（预览/导入/脱敏/企业禁 stdio） | `apps/server/src/services/plugin/installations.ts`、`management.ts` | `crates/botseat-server/src/plugins/lifecycle.rs` | **一致**：预览脱敏、stdio 显式确认、企业空间禁 stdio、`env`/`headers` 仅加密存 `secrets_enc`、导入时真实探测并过滤 host-only 工具。 |

---

## 三、桌面端前端（`apps/desktop/src/features/plugins/*`）对照

| 项目 | OutcomeGo 位置 | botseat 位置 | 结论及原因 |
| --- | --- | --- | --- |
| `SetupForm` 表单生成、校验与密钥语义 | `apps/desktop/src/renderer/components/botseat/plugin-detail-view.tsx`、`lib/plugin-setup-values.ts` | `apps/desktop/src/features/plugins/SetupForm.tsx` | **已修正对齐**：补齐 `https-origin`（Bitwarden 严格纯 HTTPS 源）与 `mcp-url`（拒绝内嵌凭据/fragment、公网强制 HTTPS、局域网/localhost 允许 HTTP）前端校验；为非密钥字段补齐 `field.description` 帮助说明展示；密钥 `keep`/`replace`/`clear` 与首尾空白保留语义一致。 |
| `AuthBlock` OAuth 与手工授权 | `apps/desktop/src/renderer/components/botseat/plugins/plugin-authorization.tsx` | `apps/desktop/src/features/plugins/AuthBlock.tsx` | **已修正对齐（含 Tauri 桥差异）**：手工粘贴输入补齐 Safari 缺失 `http://` 的 loopback 回调 URL 识别（避免误判为 `accessToken`）；等待授权横幅新增“重新打开（Reopen）”按钮防止误关浏览器标签后无法重开；Tauri `pluginOAuthStart` 统一 state 与 Web `postMessage` 回调属 BotSeat 桌面端合理架构保留。 |
| `DeviceLinkBlock` 扫码配对与 DSH 配对 | `apps/desktop/src/renderer/components/botseat/plugins/device-link-panel.tsx`、`plugins/dsh-pairing.tsx` | `apps/desktop/src/features/plugins/DeviceLinkBlock.tsx` | **已修正对齐（含 DSH 表单差异）**：补齐前端渲染层严格 PNG Data URL 正则与 70,000 字节上限守卫（对齐 `deviceLinkImage`）、二维码 `imageRendering: "pixelated"` 防平滑失真、以及 `qrCodeDataUrl` 为空时的等待刷新提示。DSH 配对表单按服务端 `/dsh-pair` 契约保留 `MCP 地址 + 配对码/令牌` 形态。 |
| `NotificationBlock` 通知订阅与测试 | `apps/desktop/src/renderer/components/botseat/plugins/notification-settings.tsx` | `apps/desktop/src/features/plugins/NotificationBlock.tsx` | **已修正对齐**：补齐 4 类通知（`action` / `result` / `todo` / `message`）逐项勾选（至少保留一项）、勾选 `message` 时展示消息推送级别（`final_only` / `all`）下拉、以及 `lastSuccessAt` 与 `lastError` 送达状态展示；保持“已配置即可发测试通知”的原有交互及对非 `*-notify` 插件隐藏测试按钮。 |
| `ConnectionPanel` 生命周期与多账号 | `apps/desktop/src/renderer/components/botseat/plugins/plugin-accounts.tsx`、`plugin-detail-view.tsx` | `apps/desktop/src/features/plugins/ConnectionPanel.tsx` | **一致（含交互布局差异）**：覆盖五态展示、`lastError`、连接/测试/重连/二次确认断开、多账号增删、安装后自动聚焦与企业 `enterpriseLocked` 只读态隐藏编辑操作。 |
| `useConnections` 轮询合并与串行化 | `apps/desktop/src/renderer/components/botseat/plugin-settings.tsx`、`lib/plugin-settings-scale.ts` | `apps/desktop/src/features/plugins/useConnections.ts` | **一致**：单一定时器 2 秒轮询同时覆盖扫码 `device-link/poll` 与合并批量 `/status`、关闭详情即停止、未变更引用保活、同连接 FIFO 串行队列。 |

---

## 四、保留架构差异与未对齐项汇总

### 保留的 BotSeat 合理架构差异
1. **多租户与企业治理**：连接按 `ownerUserId` 隔离（`connection_visible_to` / `ensure_connection_owner`），全路由经 `EnterprisePluginPolicyHook` 管控，企业空间只读态隐藏编辑并禁止服务端 stdio。
2. **密钥编辑协议**：`SecretEdit` 采用 `{ mode: "keep" | "replace" | "clear", value? }`，并在服务端新增 `#[serde(alias = "action")]` 兼容 `OutcomeGo` 写法。
3. **Tauri 桌面端 OAuth 宿主桥**：桌面端通过 `bridge.pluginOAuthStart` 启本地 loopback 并将 `state` 透传服务端保持一致，网页端通过同源 `window.opener.postMessage` 回收回调。
4. **Rust 原生内置连接器与 Worker 兼容**：27 个内置连接器直接由 `botseat-plugins` 原生 Rust 客户端分发（含 BotSeat 独有 `webdav-nas`、`t3-code` 个人模式内置、`amap` 条款确认）；`NTFY_TOPIC`、`TELEGRAM_PROXY_URL`、`WECOM_WEBHOOK_URL` 等清单键保持与 `botseat-worker` 读取位置兼容（`notify_shared.rs` 额外兼容 `WECOM_WEBHOOK_KEY` / `SERVERCHAN_SENDKEY`）。
5. **简化五态与删除末账号策略**：无独立 `setupPhase`，安装默认 `disconnected`（进入交互授权/扫码才转 `needs_auth` 触发轮询）；删除最后一个账号保留插件安装态而非重置为 `default` 行。

### 仍未对齐项（需后续独立需求/依赖决策）
1. **OAuth 动态客户端注册（RFC 9728 / 8414 / 7591）**：`OutcomeGo` 通过 MCP SDK 对 `notion` / `t3-code` 自动发现授权服务器并动态注册客户端（零 `clientId` 输入）；`botseat` 当前仍需显式提供或配置 `clientId`。
2. **DSH-WEB 账号密码自动配对 RPC**：`OutcomeGo` 的 `pairDshHost` 登录 DSH `/__codingns/login` 并调用 `workspaceMcp/pair-botseat` + `webhook-test` 自动签发凭证；`botseat` 当前 `/dsh-pair` 由用户直接粘贴 `mcpUrl + pairingCode/apiToken`。
3. **原生 SMTP 协议通知投递（`smtp-notify`）**：`OutcomeGo` 使用 `nodemailer` 直连 SMTP（支持 `SMTP_PORT` / `SMTP_TLS` / `SMTP_FROM`）；`botseat` 当前无原生 SMTP crate 依赖，保留 HTTP 网关形态。
4. **Worker 侧通知字段密钥化对齐**：`botseat-worker/src/plugins/notification_dispatcher.rs` 仍直接手工拼装 `NotificationChannelRequest` 且从 `config.values` 读取 `NTFY_TOPIC`/`TELEGRAM_PROXY_URL`、从 `secrets` 读取 `WECOM_WEBHOOK_URL`；后续将其改为复用 `build_notification_channel_request` 后，可将这三项在清单中完全统一为 `OutcomeGo` 的密钥/字段名定义。
