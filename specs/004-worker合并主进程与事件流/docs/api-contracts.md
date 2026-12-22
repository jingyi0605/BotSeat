# 补充文档：`Spec 004` 外部协议与接口施工详表（`FP-018` ～ `FP-025`）

状态：Ready for Review

> 说明：所有外部接口均支持 `/api/v0/...` 与 `/api/...` 双前缀（服务端入口统一将 `/api/v0` 规范化为 `/api`，认证端点固定位于 `/api/auth/*`，基础健康探针同时响应 `/health` 与 `/api/v0/health`）。除特别注明外，所有错误响应均遵循 `Spec 002` 定义的 `{ "error": { "code", "message", "retryable", "details?" } }` 信封格式。

---

## 1. 所有者认证与内部控制面鉴权（`FP-018`）

### 1.1 公开与会话端点

| 方法与路径 | 鉴权 | 请求参数 / 请求体 | 响应与行为契约 |
| --- | --- | --- | --- |
| `GET /api/auth/config` | 免登录 | 无 | 返回 `{ mode: "required"\|"disabled", serverKind: "personal"\|"enterprise_employee_instance", space: { spaceKind, enterpriseId?, enterpriseName? }, compatibility?: { mandatoryClientCapabilities, mandatoryInstanceCapabilities, policyState } }` |
| `POST /api/auth/login` | 免登录 | JSON：`{ username, password }`；需满足 Origin 与受信任代理校验（`x-botseat-proxy` / `BOTSEAT_ACCESS_MODE=proxy\|tailscale`） | 登录频控（3 次 / 10 秒）；验证 `users.password_hash`（默认 `Argon2id`，**兼容迁移旧 `scrypt` 并在首次登录成功后透明重写为 `Argon2id`**）；存量迁移后旧会话统一失效重登；签发 7 天滑动会话（24 小时刷新窗口）写入 `sessions`（`id TEXT PK`）并返回 HttpOnly Cookie 与 Bearer 令牌；Origin 不匹配返回 `403 invalid_origin`；禁用 `/api/auth/sign-in/username` 等直接路径（返回 `404`） |
| `POST /api/auth/sign-out` | 可选会话 | 空或 JSON `{}` | 先失效当前 `sessions` 记录，再级联吊销 VNC、屏幕帧流、用户位置共享、按 `push_devices.auth_session_id` 禁用关联推送设备、将 `notification_presences` 对应活跃行置为过期及吊销宿主机临时会话 |
| `botseat-daemon owner-credentials` | 本机 CLI | **仅从 stdin 读取 JSON**：`{ operation: "setup"\|"update"\|"reset", username?, password? }` | 用户名 3–30 字符，密码 8–128 字符；单事务清空全部 `sessions` 并更新 `users`（`password_algo = 'argon2id'`），stdout 输出 `{ "username": "..." }` |

### 1.2 企业代理验签、能力门禁与内部控制面

- **企业 Hub 反向代理验签头（双同源头组兼容 + 冲突拒斥）**：同时支持 **`x-botseat-hub-*`**（`x-botseat-hub-context`、`x-botseat-hub-signature`、可选 `x-botseat-hub-key-id`）与 **`x-outcomego-hub-*`**（`x-outcomego-hub-context`、`x-outcomego-hub-signature`、可选 `x-outcomego-hub-key-id`）两组同源头组；**同一请求中两组头并存或跨组混用冲突时立即返回 `400 hub_proxy_headers_conflict` 拒绝**。载荷为 base64url JSON（含 `enterpriseId`, `memberId`, `sessionId`, `authVersion`, `memberType`, `traceId`, `issuedAt`）+ base64url Ed25519 签名；时钟偏移上限 `±5 分钟`；公钥来源 `BOTSEAT_HUB_PUBLIC_KEY_PEM` 或 `GET ${hubUrl}/api/v1/internal/signing-public-key`（5 分钟缓存）；验签通过后幂等落库 `users`（`id TEXT`, `is_shadow=true`）与 `sessions`（`id TEXT`, `source='hub_shadow'`，有效期 24 小时、5 分钟同步缓存）。
- **企业客户端能力门禁**：企业模式下所有业务 `/api/*` 必须携带 `x-botseat-client-capabilities`（入站兼容回退头 `x-outcomego-client-capabilities`）逗号分隔头并包含全部强制能力，缺失返回 `426 enterprise_capability_missing`（`details.missingCapabilities`）。
- **内部控制面鉴权**：所有 `/api/internal/*` 端点要求 `Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`（恒定时间比对），未通过返回 `401 unauthorized`。

---

## 2. 健康探针、版本、服务端更新与内部协同端点（`FP-019`）

| 方法与路径 | 鉴权 | 响应字段与状态码 |
| --- | --- | --- |
| `GET /health`<br>`GET /api/v0/health` | 免登录 | `{ status: "ready"\|"degraded", runtime: { server: "ready"\|"degraded", database: "ready"\|"unavailable", queue: "ready"\|"unavailable", computer: "ready"\|"unavailable", inference: "ready"\|"missing"\|"unavailable", transcription: "configured"\|"missing"\|"invalid" }, release: SystemVersionView }`；`server == "ready"` 返回 `200`，否则 `503`（单飞去重 + 2 秒缓存 + 10 秒探测超时） |
| `GET /api/v0/system/version` | 免登录 | `{ releaseVersion, apiProtocolVersion, minimumClientVersion, maximumClientVersionExclusive, recommendedClientVersion, updateChannel: "stable"\|"beta", serverKind, instanceCapabilities: string[] }`（企业模式附加交接与多云电脑能力列表，个人模式为空数组） |
| `GET /api/v0/system/update` | 会话 | 返回 `ServerUpdateView`（`currentVersion`, `agentAvailable`, `updateChannel`, `request: ServerUpdateRequest \| null`） |
| `POST /api/v0/system/update` | 所有者会话 + 显式 `Authorization: Bearer` | 排队宿主机升级请求（返回 `202` `ServerUpdateView`）；**纯 Cookie 跨站请求一律返 `403 update_auth_required`**（含 `auth_mode=disabled` 模式） |
| `GET /api/v0/system/update-channel` | 会话 | 返回 `{ updateChannel: "stable"\|"beta" }` |
| `PUT /api/v0/system/update-channel` | 所有者会话 + 显式 `Authorization: Bearer` | Body `{ channel: "stable"\|"beta" }`，原子写入通道覆写并返回 `{ updateChannel }`；非法通道返 `400 invalid_channel`；缺显式 Bearer 返 `403 update_auth_required` |
| `POST /api/internal/system/update-agent` | 内部控制令牌 | 宿主机常驻 `UpdateAgent` 每 2 秒心跳并上报进度（`requestId`, `status`, `phase`, `message`, `jobId`），返回当前待执行 `{ request }` |
| `GET /api/v0/client-bootstrap` | 会话 | 在单一 `REPEATABLE READ READ ONLY` 快照内返回 `{ cursor, notificationRouting, workspace, bots, channels, latestMessages, activeRuns, channelRounds, subagents, runtime, capabilities, spaceContext }`（**`cursor` 与实体数据严格同快照高水位**）；响应头附 `Server-Timing: bootstrap;dur=<ms>`；并发请求单飞合并 |
| `GET /api/v0/client-runtime` | 会话 | `{ runtime }` |
| `GET /api/v0/system/activity` | 会话 | 系统运行态活跃摘要 JSON |
| `GET /api/v0/system/busy-bots`<br>`GET /api/internal/busy-bots` | 会话 / 内部令牌 | `{ bots: [{ botId, name, runIds: string[] }] }`（按最长运行时间倒序，供 `update --when-idle` 使用） |
| `POST /api/internal/shell-completions` | 内部控制令牌 | `computer` 回传后台 Shell 完成通知；携带 `x-botseat-computer-id` 与 `x-botseat-control-epoch` 时先校验控制纪元防过期回调，落库并按需唤醒 Bot |
| `POST /api/internal/automation-events` | 内部控制令牌 | Body `{ owner: { kind: "bot"\|"group", id: UUID }, event }`，向所属例行任务事件触发器派发并返回 `{ executions }` |
| `POST /api/internal/models/authorize-step` | 内部控制令牌 | 企业模式向 Hub 模型网关执行单步推理配额/合规预授权并透传响应；未配置企业 Hub 返 `503 enterprise_hub_not_configured` |
| `POST /api/internal/machines/register` | 内部控制令牌 | 保存/更新宿主机登记信息至 `host_machines`（`75 host_machines`） |
| `POST /api/internal/machines/observe` | 内部控制令牌 | 上报宿主机心跳、在线态与能力观测并刷新 `last_seen_at` |
| `GET /api/internal/machines/preferred` | 内部控制令牌 | Query `botId=<UUID>&channelId=<UUID?>`，解析当前会话首选宿主机（协同 `/api/internal/machines`、`.../messages`、`.../screen`、`.../:id/screen-frame` 归属 `Spec 007`） |

---

## 3. 强有序增量事件流（`FP-020`）

| 方法与路径 | 查询参数 / 请求头 | 输出契约 |
| --- | --- | --- |
| `GET /api/v0/events` | Query `after`（或 `Last-Event-ID` 头），十进制非负整数，缺省 `0` | `Content-Type: text/event-stream`、`Connection: keep-alive`、`X-Accel-Buffering: no`；首帧 `: connected\n\n`；事件帧 `id: <seq>\nevent: product\ndata: <ProductEvent JSON>\n\n`（单批上限 `64` 条，拉驱动背压）；空闲 15 秒发 `: keepalive\n\n`；查询错误发 `event: stream-error\ndata: {"message":"..."}\n\n` 并退避 `1500 ms` |
| `GET /api/v0/events/poll` | Query `after`（或 `Last-Event-ID`），`waitMs`（整数 `0..=25000`，默认 `25000`） | `200` JSON `{ events: ProductEvent[] }`（最多 `64` 条）；非法游标返回 `400 invalid_cursor`，越界 `waitMs` 返回 `400 invalid_query_parameter` |

**断层恢复载荷（`snapshot.required`）**：

```json
{
  "sequence": "10420",
  "topic": "snapshot.required",
  "entityId": null,
  "payload": {
    "reason": "cursor_expired",
    "oldestAvailable": "421",
    "latestAvailable": "10420"
  },
  "createdAt": "2026-12-21T14:30:00.000Z"
}
```

- `cursor_expired` 条件：`after > 0 && oldest != null && after < oldest - 1`
- `cursor_ahead` 条件：`after > 0 && (latest == null || after > latest)`
- 事件裁剪策略：保留 `events` 表最新 `100_000` 条，且豁免尚未完成消费回执的 Outcome 证据源事件。

---

## 4. 内容寻址资产存储与全局搜索（`FP-021`）

### 4.1 附件资产

| 方法与路径 | 请求格式 | 响应与安全契约 |
| --- | --- | --- |
| `POST /api/v0/assets` | 模式 A（JSON，无 `x-file-name` 且 `Content-Type: application/json`）：`{ fileName, mimeType?, bytesBase64, alt? }`（`bytesBase64` 上限 `280_000_000`）；<br>模式 B（原始二进制流）：`Content-Type` + URI 编码 `x-file-name` 头 | 校验文件类型大小上限（超限 `413 asset_too_large`；空体 `400 asset_body_required`）；流式计算 SHA-256 去重落盘并写入 `assets` 表；返回 `201` 资产元数据 |
| `GET /api/v0/assets/:sha256`<br>`HEAD /api/v0/assets/:sha256` | 受会话鉴权保护；`:sha256` 必须匹配 `^[a-f0-9]{64}$`；可选 Query `name`、`download=1`；可选头 `Range: bytes=<start>-<end>` | 正常返回 `200` 或 `206 Partial Content`（非法 Range 返回 `416` + `Content-Range: bytes */<size>`）；强制下发安全头：`Accept-Ranges: bytes`、`Content-Security-Policy: sandbox; default-src 'none'`、`X-Content-Type-Options: nosniff`、`Cross-Origin-Resource-Policy: same-origin`、`Cache-Control: private, max-age=31536000, immutable`、`ETag: "<sha256>"`、`Content-Disposition`（含 ASCII 兜底与 RFC 5987 `filename*=UTF-8''...`） |

### 4.2 全局全文搜索

- **端点**：`GET /api/v0/search?q=<query>&category=<category>`
- **`category` 枚举**：`all`（默认）| `messages` | `bots` | `channels` | `files` | `links` | `routines`（非法值返回 `400 invalid_search_category`）
- **查询规范**：NFKC 规范化、上限 `200` 字符、最多提取 `8` 个词元；单字符精确匹配、≥2 字符前缀 `:*` 匹配；兼容 `-0916` 类连字符编号；`category=messages` 且 `q` 为空直接返回空列表。
- **可见性与排序**：基于 `search_documents`（`tsv` + GIN），剔除归档 Bot/频道与子代理 Bot，企业模式限定 `owner_user_id = actor && enterprise_lifecycle = 'active'`；合并最近 `512` 条候选与标题精确匹配（最多 `24` 条），按 `ts_rank_cd + (精确标题 +4 / 前缀标题 +1.5)` 降序返回至多 `24` 条，响应头附 `Server-Timing: search;dur=<ms>`：

```json
{
  "query": "release plan",
  "results": [
    {
      "id": "...",
      "kind": "message",
      "title": "...",
      "subtitle": "...",
      "channelId": "...",
      "messageId": "...",
      "botId": "...",
      "url": null,
      "createdAt": "2026-12-21T14:00:00.000Z"
    }
  ]
}
```

---

## 5. 移动推送与在线防重推（`FP-022`）

| 方法与路径 | 请求体 | 响应与约束 |
| --- | --- | --- |
| `POST /api/v0/notification-devices` | `{ installationId (8..200), platform: "ios"\|"android", pushToken (20..4096), provider: "apns"\|"fcm", apnsEnvironment?: "development"\|"production", apnsTopic?, notificationScope (64位hex), timeZone?, locale? }` | APNs 令牌转小写校验十六进制且须带 `apnsEnvironment`/`apnsTopic`；FCM 原样保留大小写；同令牌换绑先清旧设备；写入 `36 push_devices`（保存 `installation_id` 与 `auth_session_id` 实现登出级联吊销），返回 `201` `{ installationId, platform, enabled, lastSeenAt }`；模式冲突 `409 auth_mode_changed` |
| `DELETE /api/v0/notification-devices/:installationId` | 无 | 禁用设备返回 `{ ok: true }`；不存在返回 `404 push_device_not_found` |
| `POST /api/v0/notification-presence`<br>（主方法 `POST`，兼容 `PUT` 别名） | `{ clientId (TEXT/UUID), sequence (int64), platform: "macos"\|"windows"\|"ios"\|"android", active: bool, idleSeconds?: number, channelId?: UUID }` | 写入独立物理表 `06 notification_presences`（**每客户端独立一行，行级条件 `WHERE client_seq < EXCLUDED.client_seq`，无全局锁**）；绑定 `user_id` 与 `platform`；桌面租约 `clamp(0, 60000, (300 - idleSeconds)*1000)` ms，移动 `60000` ms，`active=false` 为 `0`；返回 `NotificationRouting`：`{ smartEnabled, botMessageLevel, serverTime, iosActiveUntil, androidActiveUntil?, macActiveUntil, windowsActiveUntil? }` |
| `GET /api/v0/notification-preferences` | 无 | 返回当前 `NotificationRouting`（`Cache-Control: no-store`） |
| `PATCH /api/v0/notification-preferences` | `{ smartEnabled?: bool, botMessageLevel?: "every_message"\|"final_only" }` | 仅更新传入字段，发 `notification.presence.changed` 事件，返回最新 `NotificationRouting` |
| `GET /api/v0/notification-state` | 无 | `RepeatableRead` 快照返回 `{ outcomeNotifications, mutedChannelIds, notificationRouting, cursor, badgeCount, readStates: [{ channelId, lastReadSequence, lastReadNotificationSequence }] }` |
| `POST /api/v0/channels/:id/read` | `{ throughSequence?: /^\d+$/, throughNotificationSequence?: /^\d+$/ }` | 单调递增更新 `channel_read_states`，发 `channel.read` 并向有效设备入队 `badge-sync` 推送，返回 `{ channelId, lastReadSequence, lastReadNotificationSequence, unreadCount }` |
| `PATCH /api/v0/channels/:id/notification-mute` | `{ muted: bool }` | 切换群聊静音并入队 `badge-sync`（含 `mutedChannelId`），返回 `{ channelId, muted }` |
| `GET`/`PUT`/`DELETE /api/internal/server-settings/notifications` | 内部控制令牌；`PUT` 写入 APNs `keyId`/`teamId`/`topic`/`privateKey`（加密存储于 `system_settings` `namespace='apns'`） | 查询脱敏配置状态、保存或清除 APNs 凭据 |

---

## 6. 活动队列与 Bot 活动状态面板（`FP-023`）

### 6.1 路由清单（全部需所有者会话鉴权，响应带 `Cache-Control: no-store`，绝不对 Bot 工具开放）

| 方法与路径 | 参数 / 请求体 | 响应摘要 |
| --- | --- | --- |
| `GET /api/v0/activity` | Query `botId?` (UUID), `includeAll?` (`true`\|`false`), `recentHours?` (策略允许范围内整数) | `{ items, outcomeDigests, upcoming, pluginWork?, pluginWorkSync?, outcomeFoldedWork?, truncated }` |
| `GET /api/v0/activity/requests/:requestRunId` | 路径 UUID | 单条追踪请求详情；不存在 `404 request_not_found` |
| `POST /api/v0/activity/requests/:requestRunId/stop` | 路径 UUID | 停止该追踪请求及其关联工作项 |
| `GET /api/v0/needs-me` | 无 | `{ items: NeedsMeItem[], approvals?: PanelApprovalItem[], todos?, upcomingTodos?, todoDigest?, pluginWork?, pluginWorkSync? }`（按 zone `exception > blocked > review`、最早等待时间升序） |
| `GET /api/v0/plugin-work` | Query 二选一：`requestRunId=<UUID>` 或 `outcomeId=<UUID>`（+ `botId`/`includeAll`/`recentHours`） | 返回折叠后的插件工作项详情列表 |
| `POST /api/v0/plugin-work/:workId/acknowledge` | Body `{ revision: non-negative int32 }` | 确认已读该插件工作项指定修订版 |
| `GET /api/v0/activity/panel` | 无 | `PanelOverviewResponse`: `{ global: { pendingTotal, pendingApprovals, waitingTasks }, bots: PanelBotSummary[], generatedAt, truncated }`（企业模式自动剔除非本人所有企业 Bot） |
| `GET /api/v0/activity/panel/bots/:botId` | 路径 UUID | `PanelBotResponse`: `{ summary, scheduled: PanelScheduledTask[], today: PanelTaskSummary[], earlier: PanelTaskSummary[], approvals: PanelApprovalItem[], goals: PanelGoalSummary[], failedSince?, generatedAt, truncated }`（所有权校验 `403`，不存在 `404 bot_not_found`） |
| `GET /api/v0/activity/panel/tasks/:taskId` | 路径 UUID | `PanelTaskDetailResponse`: `{ task, ops: PanelOp[], truncated, generatedAt }`（合并连续 `reasoning` 为单条带 `repeatCount`，保留全部失败 `op`；所有权校验 `403`，不存在 `404 task_not_found`） |
| `POST /api/v0/activity/panel/tasks/:taskId/dismiss` | 路径 UUID | 隐藏已结束任务，返回 `{ id, dismissed: true }` |
| `POST /api/v0/activity/panel/approvals/:approvalId/(approve\|reject)` | 路径 UUID + 动作 | `PanelApprovalDecisionResponse`: `{ id, kind, action, status, pending, idempotent }`；同决定幂等 `idempotent: true`；反方向或需卡片操作返回 `409`；越权返回 `403`（已移除固定返 `501` 的 `undo` 占位端点） |

### 6.2 服务端密钥脱敏规范（结构化字段控制为主、有界文本替换为辅）

- **主防线（结构化字段控制）**：面板投影与响应 DTO 在类型构造阶段直接按字段白名单裁剪，源头不装载 `process_secrets`、`secrets_enc`、`credentials_enc`、`control_token_enc`、OAuth 令牌、私钥与原始认证头对象。
- **辅助防线（自由文本 `mask_secrets` 兜底与明确阈值）**：
  - 固定掩码：`********`（绝不暴露原文长度、前缀或后缀，无揭示接口）。
  - 已知密钥匹配阈值：仅从 `process_secrets` 与 `plugin_connections` 加载长度 **`>= 8` 字符**的密钥值（跳过 `< 8` 字符短串防正常文本误伤），按长度降序同时抹除原文、`encodeURIComponent` 与 Base64 形态。
  - 有界截断阈值：`title` `120`、`detail` `300`、`command` `4,000`（设 `commandTruncated: true`）、`output` `8,000`（设 `outputTruncated: true`）；仅对截断后的有界文本执行线性时间 `regex` 模式覆盖层（PEM 私钥块、`Cookie`/`Set-Cookie`/`Authorization`/`Bearer`/`Basic`/Digest 参数、URL userinfo 密码/非安全名单查询参数/长 fragment、`/webhooks/`/`/hooks/`/`/topics/`/`/notify/`/`/bark/`/`/trigger/`/`/callback/` 路径、`hooks.<domain>/...`、`ntfy` 主题、Telegram Bot 令牌、ServerChan `SCT...`、`curl -u`/`sshpass -p`/`mysql -p`/`redis-cli -a`/`mongo -p` 命令行密码、`sk-`/`ghp_`/`github_pat_`/`xox*-`/`AKIA`/`AIza`/`eyJ...` 令牌及敏感 KV 键值）。

---

## 7. 对话发送后即时终止（`FP-024`）

| 方法与路径 | 请求参数 / 请求体 | 响应与语义契约 |
| --- | --- | --- |
| `GET /api/v0/channels/:id/branches` | Query `archived=true\|false`, `before=<seq>` | 返回单聊（`bot_dm`）分支分页（每页 40 条，含 `id`, `messageId`, `title`, `updatedAt`, `sequence`, `running`） |
| `POST /api/v0/channels/:id/branches/:bid/stop` | 路径双 UUID（频道 ID + `questionScopeId`） | 停止该分支全部关联 Run、嵌套子代理与后台 Shell，返回 `{ ok: true }`；未完全停妥返回可重试 `503 outcome_stop_incomplete` |
| `POST /api/v0/runs/:id/cancel` | 路径 Run UUID（校验 Run 所属 Bot 所有权） | 取消单个 Run 及关联子代理（单聊停止 / 群聊“停止当前机器人”），返回 `{ ok: true, status, backgroundWorkPending }`；修复未派发 `409/400` 取消死角，未派发群聊成员自动补结算 `channel_deliveries` 推进接力 |
| `POST /api/v0/channels/:id/round/stop` | 可选 JSON `{ expectedRunIds?: string[] }`（最多 64 项） | 群聊“停止全部”：仅停含活跃 `running` 轮次的非 routine root 链，保留纯 `queued` 后续消息与 routine 链；返回 `{ ok: true, stoppedRunIds: string[], backgroundWorkPending: bool, stale?: bool }`；`expectedRunIds` 失配返回 `stale: true` 不误停新轮；传输失败返回可重试 `503 round_stop_incomplete` |
| `POST /api/v0/bots/:id/stop` | 路径 Bot UUID（校验 Bot 所有权） | 停止 Bot 全部 `queued`/`running` Run、活跃 Outcome 工作项与子代理，返回 `{ hadActiveRun: bool }`；部分失败返回可重试 `503 bot_stop_incomplete` |

---

## 8. 系统基础设置聚合（`FP-025`）

| 方法与路径 | 对应 `system_settings` 命名空间 | 请求体与响应契约 |
| --- | --- | --- |
| `GET /api/v0/time-zone`<br>`PATCH /api/v0/time-zone` | `user_time_zone` | `PATCH` Body：`{ detectedTimeZone?: string, overrideTimeZone?: string \| null }`；响应：`{ detectedTimeZone, overrideTimeZone, timeZone }`（`override ?? detected ?? "UTC"`） |
| `GET /api/v0/location`<br>`PUT /api/v0/location`<br>`DELETE /api/v0/location` | `user_location` | 受 `BOTSEAT_LOCATION_ENABLED=1` 门控（关闭返回 `404 location_disabled`）；`PUT` Body：`{ fix: { latitude, longitude, accuracyMeters?, capturedAt, device: "phone"\|"computer" }, sharingRevision: UUID }`；`sharingRevision` 不匹配或未开启返回 `409 location_sharing_changed`；`GET`/`DELETE` 返回 `{ sharing: { enabled, revision }, location }` |
| `PUT /api/v0/location/sharing` | `user_location` | Body：`{ enabled: bool, expectedRevision: UUID }`；校验乐观锁并轮换 `revision`、清空旧坐标；冲突返回 `409 location_sharing_changed` |
| `GET /api/v0/feature-settings`<br>`PATCH /api/v0/feature-settings` | `features` | 字段：`outcomesEnabled`, `streamBotReplies`, `plannerBotId`, `reviewerBotId`, `plannerModel`, `reviewerModel`, `utilityModel`, `routineModel`, `environmentNote`（≤8000 字符）, `taskPolicy`（键值按策略元数据校验，`null` 恢复默认）；企业模式读取自动脱敏模型字段，修改模型覆盖字段返回 `403 enterprise_model_managed_by_hub` |
| `GET /api/v0/settings`<br>`PATCH /api/v0/settings/sidebar` | `sidebar` | `GET` 返回根设置视图（企业模式脱敏）；`PATCH` Body 为非数组 JSON 对象，更新侧边栏排序与折叠偏好并返回脱敏后根设置视图 |
| `GET /api/v0/active-agent`<br>`PATCH /api/v0/active-agent` | `sidebar` | `GET` 返回 `{ activeAgentId }`；`PATCH` Body `{ activeAgentId: string }` 返回 `{ activeAgentId }` |

---

## 9. 全量事件主题总表（118 项公开与内部事件主题分组清单）

> **权威流过滤与命名空间隔离规则**：
> 1. **提交有序取号**：全部持久化事件均在事务尾部经 `pg_advisory_xact_lock(742300, 1)` 写入 `33 events`（`sequence BIGINT PK`），保证全量主题严格按提交顺序可见；
> 2. **服务端内部事件过滤**：`/api/v0/events` 与 `/api/v0/events/poll` 统一按 `topic NOT LIKE 'outcome.%'` 过滤全部 **内部 `outcome.*` 事实主题**（保留在 `events` 表供 Outcome 证据链、恢复与日程审计使用，不直接推送给普通前端）；
> 3. **对外目标与群目标命名空间隔离**：对外 Outcome 交付目标统一使用 **`goal.*`**；统筹群目标（`group_goals`）使用独立命名空间 **`group_goal.*`**，严禁与 Outcome `goal.*` 混用冲突。

### 9.1 公开事件流主题分组表（对 SSE / Long-Poll 客户端下发）

| 业务域（数量） | 完整事件主题清单 | 归属 Spec |
| --- | --- | --- |
| **1. Bot 生命周期与状态（17 项）** | `bot.created`, `bot.updated`, `bot.archived`, `bot.ready`, `bot.provisioning_retry`, `bot.provisioning_retried`, `bot.provisioning_failed`, `bot.state.updated`, `bot.state.filesystem_changed`, `bot.bootstrap.queued`, `bot.bootstrap.started`, `bot.bootstrap.completed`, `bot.bootstrap.failed`, `bot.bootstrap.retry_queued`, `bot.bootstrap.cancel_requested`, `bot.bootstrap.skipped`, `agent.profile_updated_by_agent` | `Spec 005` / `007` |
| **2. 频道、消息与群聊协作（25 项）** | `channel.created`, `channel.created_by_agent`, `channel.deleted`, `channel.renamed`, `channel.profile.updated`, `channel.avatar.updated`, `channel.members.updated`, `channel.members_updated_by_agent`, `channel.message.accepted`, `channel.message.created`, `channel.message.updated`, `channel.message.reaction`, `channel.message.user_reaction`, `channel.read`, `channel.notification_mute.updated`, `channel.sidebar_visibility.updated`, `channel.round.created`, `channel.round.completed`, `channel.round.stopped`, `channel.round.superseded`, `channel.delivery.completed`, `channel.delivery.redelivery_queued`, `channel.coordination.updated`, `channel.group_tasks.changed`, `message.accepted` | `Spec 004` / `005` |
| **3. 统筹群目标（独立命名空间，2 项）** | `group_goal.updated`, `group_goal.progress.updated`（独立于 Outcome `goal.*`） | `Spec 005` |
| **4. Outcome 对外目标投影（5 项）** | `goal.updated`, `goal.status.changed`, `goal.progress.updated`, `goal.thread.updated`, `goal.schedule.changed` | `Spec 006` |
| **5. 运行、队列、请求进度与系统（15 项）** | `run.cancelled`, `run.cancel_requested`, `run.interrupted`, `run.priority_interrupted`, `run.retry_queued`, `run.inference_fallback`, `run.verification_decided`, `run_item.completed`, `inbox.claimed`, `inbox.completed`, `request.progress`, `request.stopped`, `runtime.recovered`, `admin.broadcast.queued`, `snapshot.required`（断层合成事件） | `Spec 004` / `007` |
| **6. 记忆、待办与通知（6 项）** | `memory.changed`, `memory.curation.changed`, `todo.updated`, `notification.created`, `notification.presence.changed`, `draft.notification.published` | `Spec 004` / `005` / `010` |
| **7. 子代理（10 项）** | `subagent.created`, `subagent.message_accepted`, `subagent.progress`, `subagent.waiting`, `subagent.continued`, `subagent.resumed`, `subagent.recovery_scheduled`, `subagent.completed`, `subagent.failed`, `subagent.stopped` | `Spec 005` |
| **8. 例行任务（9 项）** | `routine.created`, `routine.updated`, `routine.deleted`, `routine.paused`, `routine.resumed`, `routine.execution.queued`, `routine.execution.completed`, `routine.execution.failed`, `routine.execution.cancelled` | `Spec 005` |
| **9. 插件、连接器工作项与外部消息（8 项）** | `plugin.installed`, `plugin.uninstalled`, `plugin.custom_mcp.added`, `plugin.connection.created`, `plugin.connection.ready`, `plugin.connection.disconnected`, `plugin_work.changed`, `external.delivery.updated` | `Spec 004` / `010` |
| **10. 企业频道、委派、技能、模板与交接（27 项）** | `enterprise.channel.synced`, `enterprise.channel.revoked`, `enterprise.delegation.created`, `enterprise.delegation.received`, `enterprise.delegation.accepted`, `enterprise.delegation.delivered`, `enterprise.delegation.decided`, `enterprise.delegation.forwarded`, `enterprise.delegation.rework_requested`, `enterprise.delegation.rework_received`, `enterprise.delegation.late_receipt`, `enterprise.delegation.revoked_aborted`, `enterprise.handover_manifest.updated`, `enterprise.handover_manifest.resumed`, `enterprise.skill.installed`, `enterprise.skill.uninstalled`, `enterprise.skill.suspended_by_policy`, `enterprise.knowledge.suspended_by_policy`, `enterprise.template.submitted`, `enterprise.template.applied_to_bot`, `enterprise.template.bot_imported`, `enterprise.template.outcome_instantiated`, `enterprise.template.policy_paused`, `enterprise.template.preflight_blocked`, `enterprise.template.reauthorized`, `enterprise.template.revoked`, `enterprise.template.version_notified` | `Spec 011` |

### 9.2 内部保留事件主题（服务端事件流过滤 `outcome.*`，不直接下发前端）

| 分组（数量） | 完整内部事件主题清单 | 用途与对外映射 |
| --- | --- | --- |
| **Outcome 内部事实与交接重分配（24 项，全量被 `topic NOT LIKE 'outcome.%'` 过滤）** | `outcome.created`, `outcome.status_changed`, `outcome.contract.revision_created`, `outcome.contract.revision_approved`, `outcome.plan.saved`, `outcome.replan.requested`, `outcome.work_item.created`, `outcome.work_item.updated`, `outcome.progress.updated`, `outcome.output.recorded`, `outcome.task_review.decided`, `outcome.review.required`, `outcome.prereview.submitted`, `outcome.review.recorded`, `outcome.decision.required`, `outcome.decision.resolved`, `outcome.decision.closed`, `outcome.human_action.required`, `outcome.human_receipt.submitted`, `outcome.accepted`, `outcome.recovered`, `outcome.schedule.changed`, `outcome.calendar_sync.write`, `outcome.owner.reassigned` | 落库 `events` 支撑 Outcome 证据溯源、崩溃恢复、CalDAV 审计（`source = "calendar_sync"`）与事件裁剪豁免；面向客户端一律收敛投影为公开 `goal.*` 主题 |

> 合计完整覆盖源仓全部 **118 项基础事件写入主题 + `group_goal.*` 独立命名空间 + `outcome.*` 内部事实集合 + `snapshot.required` 合成断层事件**，供全仓 `Spec 004` ～ `Spec 014` 统一查表复用。
