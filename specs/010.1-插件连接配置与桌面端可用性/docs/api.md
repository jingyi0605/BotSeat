# 服务端插件连接接口核对记录（Spec 010.1 任务 1.1）

本文档对照 `design.md` §3.3，核对 `crates/botseat-server/src/plugins/*` 既有路由的实际请求/响应格式、字段命名与缺口结论。所有路由均挂载在 `/api/*` 且由前端通过 `/api/v0/*` 别名访问。

## 1. 缺口核对结论汇总

| 核对项（`design.md` §3.3） | 核对结果 | 处理方式 |
| --- | --- | --- |
| `GET /api/plugin-management` 返回的 `connections[]` 含 `deviceLinkState` 与 `lastError` | 模型 `PluginConnection` 已序列化 `device_link_state` 与 `last_error`（`snake_case`），且 `secrets_enc` 标记 `#[serde(skip_serializing)]` 不会泄露明文 | 无需修改模型（保持既有 Rust 契约兼容）；前端规范化函数同时兼容 `snake_case` 与 `camelCase` |
| `GET /api/plugin-connections/status?id=...` 批量状态 | 原实现仅返回 `id`、`pluginKey`、`accountLabel`、`status`、`lastError`，缺少 `deviceLinkState` | 已做最小补充：新增返回 `deviceLinkState` 字段 |
| `GET /api/plugin-connections/{id}/notifications` 未订阅态 | 原实现已对未订阅连接返回 `200 OK` 与默认关闭态 `{ subscription: { enabled: false, ... } }`，不会返回 404 | 无需修改，已补集成测试验证 |
| `POST /api/plugin-connections/{id}/notifications/test` 渠道端点与密钥映射 | 原实现与 `dispatcher.rs` 真实投递逻辑分叉，且缺少必填凭据校验与默认端点解析 | 已在 `crates/botseat-plugins/src/connectors/notify_shared.rs` 抽取共享 `build_notification_channel_request` 供测试与真实投递共同复用；Bark/PushPlus/Ntfy 等缺少必填凭据时直接返回 `400 notification_credential_missing` 不发外网请求；`feishu-bot`/`dingtalk-bot` 前端不展示测试通知按钮；`smtp-notify` 明确标注需填 HTTP 网关地址 |
| 删除最后一个账号后再新增账号 | `DELETE .../account` 保留 `plugin_installations`；但 0 个连接时无法调用 `POST /plugin-connections/{id}/accounts`，且非内置插件重调 `POST /api/plugins/install` 原返回 404 | `lifecycle.rs::install_plugin` 在未命中内置目录时回退读取已安装的 `plugin_installations.manifest`，支持自定义 MCP 删光账号后重建默认连接 |
| `POST /api/plugin-connections/{id}/authenticate` 与 `GET /api/plugin-oauth/callback` | 桌面端 Tauri 本地回环监听与服务端原先各自生成不同 `state`；网页回调页原只 `replaceState` 不回传主窗口 | `StartOAuthRequest` 新增可选 `state` 字段（桌面端透传 Tauri `state` 使双端一致）；网页回调页在 `history.replaceState` 前向 `window.opener` 发送同源 `postMessage({ type: "botseat:plugin-oauth-callback", state, code })`；前端移除虚构默认 `clientId`，支持填写 `clientId`/`tokenEndpoint`/`scope` 与手工回调链接/令牌回退 |
| 内置插件清单字段 `format` | `catalog.rs` 原将全部字段 `format` 置为 `None`，导致前端 `url`/`email` 格式校验对真实服务端不生效 | 已在 `catalog.rs` 为邮箱字段（`EMAIL_ADDRESS`、`BW_EMAIL`、`SMTP_TO`）补 `format: "email"`、URL 字段（`*_URL`、`MCP_URL`、`SMTP_HOST`）补 `format: "url"` |

---

## 2. 接口明细与返回样例

### 2.1 清单与连接列表：`GET /api/v0/plugin-management`

实现位置：`crates/botseat-server/src/plugins/lifecycle.rs::get_plugin_management`

- `installations[]` 与 `connections[]` 顶层字段为 **`snake_case`**；`installations[].manifest` 内部遵循 `PluginManifest` 定义为 **`camelCase`**。
- 实际返回样例：

```json
{
  "installations": [
    {
      "id": "019b4c...",
      "plugin_key": "bark-notify",
      "version": "1.0.0",
      "source_id": null,
      "status": "installed",
      "manifest": {
        "schemaVersion": 1,
        "key": "bark-notify",
        "version": "1.0.0",
        "name": { "en": "Bark Notify", "zhCn": "Bark 推送通知" },
        "description": { "en": "...", "zhCn": "..." },
        "components": ["mcp"],
        "connections": [
          {
            "id": "bark-notify",
            "transport": "stdio",
            "auth": "none",
            "setup": {
              "fields": [
                { "name": "BARK_SERVER_URL", "label": "Bark Server URL", "required": false, "secret": false },
                { "name": "BARK_DEVICE_KEY", "label": "Bark Device Key", "required": true, "secret": true }
              ],
              "instructions": null
            },
            "notifications": {
              "deliverTool": "deliver_notification",
              "maxTextChars": 4000,
              "supportsPriority": true
            }
          }
        ],
        "setupFields": []
      },
      "install_path": "plugins/bark-notify",
      "sha256": "...",
      "created_at": "2026-12-23T02:00:00Z",
      "updated_at": "2026-12-23T02:00:00Z"
    }
  ],
  "drafts": [],
  "sources": [],
  "connections": [
    {
      "id": "019b4c...",
      "plugin_key": "bark-notify",
      "account_label": "Bark Notify",
      "status": "disconnected",
      "config": { "ownerUserId": "owner-1", "values": {}, "tool_snapshot": [], "runtime_generation": 1 },
      "device_link_state": null,
      "poll_lease_owner": null,
      "poll_lease_expires_at": null,
      "last_error": null,
      "created_at": "2026-12-23T02:00:00Z",
      "updated_at": "2026-12-23T02:00:00Z"
    }
  ]
}
```

### 2.2 批量状态：`GET /api/v0/plugin-connections/status?id=uuid1,uuid2`

实现位置：`crates/botseat-server/src/plugins/connections.rs::batch_connection_status`（最多 50 个 ID）

```json
{
  "connections": [
    {
      "id": "019b4c...",
      "pluginKey": "wechat",
      "accountLabel": "WeChat iLink",
      "status": "needs_auth",
      "lastError": null,
      "deviceLinkState": {
        "status": "pending",
        "sessionId": "sid-1",
        "challengeGeneration": 1,
        "sessionExpiresAt": "2026-12-23T02:05:00Z",
        "qrCodeDataUrl": "data:image/png;base64,..."
      }
    }
  ]
}
```

### 2.3 读/写配置

- `GET /api/v0/plugin-connections/{id}/configuration`
- `PUT /api/v0/plugin-connections/{id}/configuration`（及别名 `POST .../configure`）

请求体（`PUT`/`POST`）：

```json
{
  "values": { "BARK_SERVER_URL": "https://api.day.app/push" },
  "secrets": {
    "BARK_DEVICE_KEY": { "mode": "replace", "value": "<secret>" },
    "OPTIONAL_SECRET": { "mode": "keep" },
    "OLD_SECRET": { "mode": "clear" }
  },
  "accountLabel": "我的手机"
}
```

返回样例（绝不回显明文密钥）：

```json
{
  "connectionId": "019b4c...",
  "pluginKey": "bark-notify",
  "accountLabel": "我的手机",
  "status": "disconnected",
  "values": { "BARK_SERVER_URL": "https://api.day.app/push" },
  "secrets": {
    "BARK_DEVICE_KEY": { "configured": true }
  },
  "instructions": null
}
```

### 2.4 生命周期与测试

- `POST /api/v0/plugin-connections/{id}/connect` → `{ "connection": PluginConnection }`
- `POST /api/v0/plugin-connections/{id}/disconnect` → `{ "connection": PluginConnection, "cancelledNotifications": 0 }`
- `POST /api/v0/plugin-connections/{id}/restart` → `{ "connection": PluginConnection }`
- `POST /api/v0/plugin-connections/{id}/test` → `{ "ok": true, "connection": PluginConnection }`

### 2.5 多账号

- `POST /api/v0/plugin-connections/{id}/accounts`：请求 `{ "accountLabel": "Work" }` → `201 { "connection": PluginConnection }`
- `PATCH /api/v0/plugin-connections/{id}/account`：请求 `{ "accountLabel": "Renamed" }` → `200 { "connection": PluginConnection }`
- `DELETE /api/v0/plugin-connections/{id}/account` → `200 { "deleted": true }`（保留 `plugin_installations` 记录）

### 2.6 扫码配对与 DSH 配对

- `POST /api/v0/plugin-connections/{id}/device-link/poll`
  - 请求：`{ "action": "start" | "poll" | "rotate" | "finish", "sessionId"?: string, "qrCodeDataUrl"?: string, "ttlSeconds"?: number, "linked"?: boolean }`
  - 返回：`{ "deviceLink": { "status": "pending", "sessionId": "...", "challengeGeneration": 1, "sessionExpiresAt": "...", "qrCodeDataUrl": "..." } }`，或完成/过期/失效态 `{ "status": "ready" | "expired" | "stale", ... }`
- `POST /api/v0/plugin-connections/{id}/device-link/cancel` → `{ "status": "idle", "cancelled": true }`
- `POST /api/v0/plugin-connections/{id}/dsh-pair`
  - 请求：`{ "mcpUrl": "http://192.168.1.10:3000/mcp", "pairingCode"?: "...", "apiToken"?: "...", "webhookSecret"?: "..." }`
  - 返回：`{ "paired": true, "connection": PluginConnection }`

### 2.7 OAuth 与手工授权

- `POST /api/v0/plugin-connections/{id}/authenticate`
  - 请求：`{ "authorizationEndpoint": "https://...", "tokenEndpoint"?: "https://...", "clientId": "...", "redirectUri": "http://127.0.0.1:.../callback", "scope"?: "...", "state"?: "<16..256 chars>" }`
  - 返回：`{ "authorizationUrl": "https://...", "state": "...", "codeChallengeMethod": "S256" }`
- `POST /api/v0/plugin-connections/{id}/authenticate/callback`
  - 请求：`{ "state": "...", "code": "..." }`
  - 返回：`{ "authenticated": true, "connection": PluginConnection }`
- `GET /api/v0/plugin-oauth/callback?state=...&code=...`
  - 网页回调页（严格 CSP + `Referrer-Policy: no-referrer` + `Cache-Control: no-store`）：参数有效时先通过同源 `window.opener.postMessage({ type: "botseat:plugin-oauth-callback", state, code }, window.location.origin)` 回传给主窗口，再执行 `history.replaceState` 擦除 URL 参数。
- `POST /api/v0/plugin-connections/{id}/authenticate/manual`（及别名 `/manual-auth`）
  - 请求：`{ "callbackUrl"?: "https://.../callback?state=...&code=...", "accessToken"?: "...", "refreshToken"?: "..." }`
  - 返回：`{ "authenticated": true, "connection": PluginConnection }`
- `POST /api/v0/plugin-connections/{id}/authenticate/cancel` → `{ "cancelled": true }`

### 2.8 推送渠道通知订阅与测试通知

- `GET /api/v0/plugin-connections/{id}/notifications`
  - 返回：`{ "subscription": { "enabled": false, "categories": ["action", "result"], "messageLevel": "final_only", "lastSuccessAt": null, "lastError": null } }`
- `PUT /api/v0/plugin-connections/{id}/notifications`
  - 请求：`NotificationSubscriptionConfig`（`enabled`、`categories`、`messageLevel`）
  - 返回：`{ "subscription": NotificationSubscriptionConfig }`
- `POST /api/v0/plugin-connections/{id}/notifications/test`
  - 返回：`{ "outcome": { "sent": true, "retryable": false, "retryAfterSeconds": null, "error": null } }`

## 3. 已知边界与限制

1. `PluginConnection` 在 `/api/plugin-management` 与生命周期接口返回 `snake_case`，在 `/api/plugin-connections/status` 与 `/configuration` 返回 `camelCase`；前端规范化层双格式兼容，不假设单一命名风格。
2. **OAuth 应用参数与网页回调限制**：
   - Notion 等内置 OAuth 插件的清单不携带公开动态注册后的 `clientId`；桌面端/网页端不会伪造 `clientId`，需用户在“OAuth 应用参数设置”中填入真实 `clientId`（及按需填写 `tokenEndpoint`/`scope`），或直接使用“手工粘贴回调链接/访问令牌”回退入口。
   - 网页版自动回调依赖弹窗与主窗口同源（`window.opener.postMessage(..., window.location.origin)`）；若前后端跨源部署或浏览器阻断 `window.opener`，请使用手工粘贴回调链接/访问令牌回退入口。
3. **通知渠道与 `smtp-notify` 限制**：
   - 仅 11 个 `*-notify` 推送渠道支持 `POST .../notifications/test`；`feishu-bot` / `dingtalk-bot` 虽有通知订阅开关但不支持该测试接口，前端已隐藏其“发送测试通知”按钮。
   - `smtp-notify` 当前实现为 HTTP 网关转发形态（`SMTP_HOST` 需填写 `http(s)://` 网关地址，受 `url_guard` 校验保护），不支持直连原始 SMTP `host:port`。
4. 微信 / 钉钉 / 飞书的真实外网扫码会话生成依赖真实连接器运行时（`botseat-connector`）；若服务端尚未由连接器写入 `qrCodeDataUrl`，界面展示配对说明与刷新/取消入口，并在本地演示/测试模式完整覆盖二维码轮询、轮换与取消状态机。
5. 邮件连接器当前为 `SMTP_GATEWAY_URL`/`IMAP_DRAFT_URL` 或标准字段配置，真实邮箱验收需结合用户提供的真实测试凭据。
