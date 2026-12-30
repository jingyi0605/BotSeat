# 设计文档 - 移动端推送中继与多通道送达

状态：Draft

## 1. 概述

### 1.1 目标

- 官方 App 连接任意自托管服务器时，无需任何推送配置即可经官方中继收到离线提醒。
- 中继、Apple、Google、UnifiedPush 分发器只接触密文；手机端解密后展示 Bot 名称与摘要。
- Android 在无 Google 服务的手机上有两条免费兜底通道：UnifiedPush 与保持连接前台服务。
- 新通道全部复用现有发件箱、在线活跃防重推、`final_only` 暂存、静音与提醒级别逻辑，只替换“最后一跳”。
- 企业空间的推送路由由管理员下发，员工端只读。

### 1.2 覆盖需求

- `requirements.md` 需求 1～10、非功能需求 1～4

### 1.3 技术约束

- 后端：Rust（`botseat-server` / `botseat-worker` / 新增 `botseat-push`、`botseat-push-relay`），遵守单向分层：协议与加密信封类型放在 `botseat-core`（不引入网络/数据库依赖），各进程只经 `botseat-core` 契约通信。
- 数据存储：PostgreSQL 17，表结构变更只走 `crates/botseat-db/migrations/` 原生 SQL 迁移。
- 移动端：Flutter + Rust Core（`botseat-mobile-ffi`）；后台推送处理一律在原生层完成（iOS Notification Service Extension、Android Kotlin 服务），不启动 Flutter Engine。
- 加密：AES-256-GCM。Rust 用 workspace 已有的 `aes-gcm`；iOS 用 CryptoKit；Android 用 `javax.crypto`。
- 外部依赖：APNs（HTTP/2 + ES256 JWT）、FCM HTTP v1、UnifiedPush 分发器（RFC 8030 风格 HTTP POST）。
- 分发：Android 仅通过 GitHub Releases 分发，不上架 Google Play；iOS 经 TestFlight / App Store。

## 2. 架构

### 2.1 系统结构

```text
                        ┌──────────────── 官方推送中继（发布方运营，botseat-push-relay）────────────┐
自托管 BotSeat 服务端 ──▶│ 实例凭证校验 → 限流 → topic 白名单 → APNs / FCM 转发 → 结果回传            │──▶ Apple / Google ──▶ 手机
 (worker 投递器)         └───────────────────────────────────────────────────────────────────────┘
      │
      ├──（unifiedpush 设备）──▶ 用户选择的分发器服务端（ntfy.sh 或自建 ntfy）──▶ 分发器 App ──▶ BotSeat
      │
      └──（local_stream 设备）──▶ 事件表 `notification.deliver` ──▶ /api/notification-stream（SSE）──▶ Android 前台服务
```

- 用户入口：移动端“设置 → 推送与通知”（通道选择、状态、测试推送）；服务端路由配置（个人空间由服务器管理员设置，企业空间由 Hub 经内部接口下发）。
- 数据流：业务事件 → `outbox_deliveries`（`topic = 'push.notification'`）→ 投递器按设备通道选择实现 → 回写设备最近投递结果。

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core::push` | 中继协议 DTO、加密信封格式与加解密函数、通道/路由枚举 | 明文通知、设备密钥 | 密文信封、协议结构 |
| `crates/botseat-push`（新） | APNs、FCM、UnifiedPush 的 HTTP 客户端（从 `botseat-worker/src/push/` 抽出 `apns.rs`、`fcm.rs`） | 提供方载荷 | 投递结果 |
| `crates/botseat-push-relay`（新，二进制） | 官方中继服务 | 实例请求 | 转发结果、健康状态 |
| `botseat-server::notifications` | 设备注册（新通道与载荷密钥）、路由配置与状态、测试推送、通知事件流 | 客户端请求、Hub 内部请求 | 设备记录、路由设置 |
| `botseat-worker::push` | 投递器：路由判断、信封加密、通道分发、结果回写、中继自动注册 | 发件箱记录 | 投递结果 |
| iOS `NotificationServiceExtension` | 读取共享钥匙串密钥并解密改写通知 | APNs 提醒 | 展示内容 |
| iOS `PushBridge`（`AppDelegate`） | 生成/保存载荷密钥、上报令牌 | APNs 令牌 | 注册参数 |
| Android `PushMessagingService` | FCM 数据消息解密并展示 | FCM 消息 | 本地通知 |
| Android `UnifiedPushReceiver` | UnifiedPush 端点登记与消息解密展示 | 分发器回调 | 本地通知 |
| Android `MessageSyncForegroundService` | 保持连接模式：订阅通知事件流并展示 | SSE 事件 | 本地通知 |
| Android `PushChannelSelector` + Flutter 设置页 | 通道探测、自动选择、状态展示、测试推送 | 设备能力、服务端状态 | 用户可见状态 |

### 2.3 关键流程

#### 2.3.1 设备注册与载荷密钥登记

1. 原生层按 `notificationScope`（现有 64 位十六进制作用域）查找载荷密钥；不存在则生成 32 字节随机密钥，版本号从 1 开始，保存到安全存储（iOS 共享钥匙串，Android Keystore 包装的加密存储）。
2. 原生层取得通道令牌：APNs 令牌、FCM 令牌、UnifiedPush 端点，或保持连接模式的占位令牌。
3. Flutter 经 Rust Core 调用 `POST /api/notification-devices`，附带 `provider`、令牌、`payloadKey`（Base64）与 `payloadKeyVersion`。
4. 服务端用 `auth_secret` 加密保存密钥，返回设备记录与路由状态。
5. 解密失败或服务端返回 `payload_key_missing` 时，客户端轮换密钥（版本 +1）并重新登记。

#### 2.3.2 经中继投递（`apns` / `fcm` 设备，路由 `relay`）

1. 投递器认领发件箱记录，按现有逻辑做在线活跃、`final_only`、静音与提醒级别判断。
2. 读取设备载荷密钥，构造明文信封并加密（§3.2.3），按提供方组装载荷（§3.3.2）。`direct` 路由使用同一载荷格式，只是不经中继；设备没有载荷密钥时（旧客户端）沿用现有明文载荷。
3. 若本实例尚无中继凭证，先调用中继 `POST /v1/instances` 注册并加密保存（§2.3.6）。
4. 调用中继 `POST /v1/push`；按结果：`delivered` 标记完成；`invalid_token` 停用设备；`retry` 按退避重试；`rejected` 标记失败不重试。
5. 回写设备 `last_delivery_result`、`last_delivery_at`。

#### 2.3.3 UnifiedPush 投递

1. 投递器对 `unifiedpush` 设备直接 `POST` 到设备登记的端点：请求体为加密信封 JSON（UTF-8），头部 `TTL: 86400`、`Urgency: high`、`Content-Type: application/json`。
2. `2xx` 视为送达；`404`/`410` 停用设备；`429`/`5xx`/网络错误按退避重试。
3. 若所选 UnifiedPush 连接库版本强制 RFC 8291 Web Push 加密，则在信封外再按设备上报的 `p256dh`/`auth` 公钥做 RFC 8291 加密（以实现时连接库要求为准，见 §8.2）。

#### 2.3.4 保持连接模式（`local_stream` 设备）

1. 用户开启该模式时，Android 启动 `MessageSyncForegroundService` 并以 `provider = local_stream` 登记设备（令牌固定为 `local:<installationId>`）。
2. 投递器对 `local_stream` 设备不调用外部服务，而是在同一事务中写入一条事件：`topic = notification.deliver`，`entity_id = <user_id>`，载荷含 `installationId` 与明文通知内容（事件只存于自托管服务端，经已认证连接传输，随现有事件清理任务过期）。
   `notification.deliver` 加入 `events/stream.rs` 中 `visible_to` 的受限主题列表，`/api/events` 与 `/api/events/poll` 都只对 `entity_id` 对应的用户可见，避免其他用户读到通知正文。
3. 前台服务以原生 Kotlin（OkHttp）连接 `GET /api/notification-stream?installationId=…&cursor=…`，只接收发给本设备的 `notification.deliver` 事件，展示本地通知并持久化游标。
4. 断线后指数退避重连（1s 起，上限 30s），从持久化游标补齐期间事件。
5. 开机广播 `BOOT_COMPLETED` 时，若用户已开启该模式则重新启动前台服务（`specialUse` 不在 Android 15 开机启动受限类型之列）。

#### 2.3.5 企业空间路由下发

1. Hub 按企业管理员的选择，调用员工实例 `PUT /api/internal/enterprise/notification-route`，写入 `managedBy = "enterprise"`。该路径沿用现有 Hub 回调约定（与 `/api/internal/enterprise/collab/{events,revocations}` 相同），由 `middleware/auth.rs` 的控制令牌校验保护，Hub 已持有该令牌，不新增鉴权方式。
2. 服务端保存路由并标记为企业托管；之后个人侧 `PUT /api/notification-route` 返回 `403 route_managed_by_enterprise`。
3. 员工端设置页读取 `GET /api/notification-route`，`managedByEnterprise = true` 时只读展示。
4. 企业空间判定使用现有 `state.config.is_enterprise()`。企业实例未收到下发时只使用本地推送（需求 10.3）：路由视为 `disabled`，`GET /api/notification-route` 返回 `managedByEnterprise = true`、`enterpriseRouteConfigured = false`，Android 通道选择器据此默认开启保持连接模式，iOS 设置页显示“企业管理员尚未开启后台推送”。Hub 如何存储与下发、是否运营企业自有中继由 Hub 仓库实现，本仓库只提供接口与 `docs/中继协议.md`。

#### 2.3.6 中继实例注册

1. 投递器首次需要经中继投递时调用中继 `POST /v1/instances`。注册幂等成本很低，并发时允许重复注册，后写入的凭证覆盖先前的，不做加锁。
2. 中继生成 `instanceId`（UUID v4），签发 `instanceToken = base64url(instanceId 16 字节 ‖ HMAC-SHA256(relaySecret, "botseat-relay-instance:" ‖ instanceId))`。中继无需数据库即可校验。
3. 服务端用 `auth_secret` 加密保存 `instanceToken`。中继地址变更时清空凭证，下次投递重新注册。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `botseat_core::push::envelope`：`PushEnvelopePlain`、`seal(key, key_version, scope, nonce, plain) -> String`、`open(key, key_version, scope, enc)`，以及跨平台测试向量（供 Swift/Kotlin 单测复用）。`nonce` 由调用方生成并传入，`botseat-core` 保持纯函数，只新增 `aes-gcm` 依赖。
- `botseat_core::push::relay`：`RelayRegisterResponse`、`RelayPushRequest`、`RelayPushResponse`、`RelayHealth`。
- `botseat_core::enums`：新增 `PushProvider { Apns, Fcm, UnifiedPush, LocalStream }`、`PushRouteMode { Relay, Direct, Disabled }`、`SettingsNamespace::PushRoute`。
- `botseat_push`：`ApnsClient`、`ApnsConfig`、`ApnsEnvironment`、`FcmClient`、`FcmConfig`、`PushError`、`APNS_MAX_PAYLOAD_BYTES`（均迁移自 `botseat-worker/src/push/`）与新增的 `UnifiedPushClient`。`botseat-worker` 以 re-export 保持原有引用路径，`botseat-daemon` 的装配改为引用新 crate；`botseat-push-relay` 直接依赖它。
- `botseat_worker::push::channel`：`PushChannel` trait 与 `RelayChannel`、`DirectApnsChannel`、`DirectFcmChannel`、`UnifiedPushChannel`、`LocalStreamChannel` 实现；`PushNotificationDispatcher` 按设备 `provider` 与路由选择通道。

### 3.2 数据结构

覆盖需求：3、4、7、8、10

#### 3.2.1 `push_devices` 新增列（迁移 `0017_push_relay_channels.sql`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `provider` | `TEXT` | 是 | 投递通道 | `CHECK (provider IN ('apns','fcm','unifiedpush','local_stream'))`；存量行按 `platform` 回填 `ios→apns`、`android→fcm` |
| `payload_key_enc` | `BYTEA` | 否 | `auth_secret` 加密的设备载荷密钥 | 为空时只能发送通用文案 |
| `payload_key_version` | `INTEGER` | 否 | 密钥版本 | `>= 1` |
| `webpush_p256dh` | `TEXT` | 否 | UnifiedPush RFC 8291 公钥（仅连接库需要时） | Base64url |
| `webpush_auth` | `TEXT` | 否 | UnifiedPush RFC 8291 认证密钥 | Base64url |
| `last_delivery_result` | `TEXT` | 否 | 最近投递结果 | `delivered` / `invalid_token` / `retry` / `rejected` / `skipped` |
| `last_delivery_at` | `TIMESTAMPTZ` | 否 | 最近投递时间 | |

`token` 唯一约束保留：`unifiedpush` 存端点 URL，`local_stream` 存 `local:<installationId>`。

注册请求本就携带 `provider` 字段（现有校验只接受 `ios+apns` / `android+fcm`），本期只是把它持久化到新列并放开新取值；旧客户端请求不变，行为不变。`disabled_by_route` 状态不落库，由服务端按当前路由与 `provider` 实时计算。

#### 3.2.2 `system_settings` 命名空间 `push_route`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `mode` | `string` | 是 | `relay` / `direct` / `disabled` | 无记录时个人空间视为 `relay`；企业空间视为 `disabled` 并只用本地推送（需求 10.3） |
| `relayUrl` | `string` | 否 | 中继地址 | 默认官方地址，`https://` |
| `instanceId` | `string` | 否 | 中继实例 ID | |
| `instanceTokenEnc` | `string` | 否 | 加密的实例凭证（Base64） | |
| `managedBy` | `string` | 否 | `enterprise` 表示由 Hub 托管 | |

官方中继地址作为编译期常量 `OFFICIAL_PUSH_RELAY_URL`，可被环境变量 `BOTSEAT_PUSH_RELAY_URL` 覆盖。

#### 3.2.3 加密信封 v1

明文（JSON，UTF-8）：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `v` | `number` | 是 | 固定 `1` |
| `kind` | `string` | 是 | `message` / `decision` / `outcome` / `test` |
| `title` | `string` | 是 | Bot 或频道名称 |
| `body` | `string` | 是 | 摘要，加密前按 UTF-8 截断到 1200 字节（含省略号） |
| `channelId` / `messageId` / `threadId` / `outcomeId` / `decisionId` | `string` | 否 | 点击跳转目标 |
| `sentAt` | `string` | 是 | RFC 3339 |

密文：`enc = base64url(nonce[12] ‖ ciphertext ‖ tag[16])`，AES-256-GCM，`nonce` 随机生成，AAD 为 `"botseat-push-v1:" ‖ notificationScope ‖ ":" ‖ keyVersion`。

### 3.3 接口契约

覆盖需求：1、2、4、7、8、9、10

#### 3.3.1 中继：`POST /v1/instances`

- 类型：HTTP
- 输入：`{"client": "botseat-server", "version": "0.1.x"}`（仅用于统计）
- 输出：`201 {"instanceId": "...", "instanceToken": "..."}`
- 校验：按来源地址每小时注册次数限流（默认 20）
- 错误：`429 registration_rate_limited`

#### 3.3.2 中继：`POST /v1/push`

- 类型：HTTP，`Authorization: Bearer <instanceToken>`
- 输入：

```json
{
  "provider": "apns",
  "token": "<设备令牌>",
  "apnsEnvironment": "production",
  "apnsTopic": "dev.botseat.mobile",
  "apnsPushType": "alert",
  "priority": "high",
  "collapseId": "<可选>",
  "ttlSeconds": 86400,
  "apnsPayload": {
    "aps": { "alert": { "loc-key": "PUSH_GENERIC_BODY" }, "mutable-content": 1, "sound": "default", "badge": 3 },
    "bs": { "v": 1, "sc": "<notificationScope>", "kv": 1, "enc": "<密文>" }
  }
}
```

  FCM 请求以 `fcmData`（字符串键值：`bs_v`、`bs_sc`、`bs_kv`、`bs_enc`）代替 `apnsPayload`，中继组装为仅含 `data` 的高优先级消息。
- 输出：`200 {"result": "delivered" | "invalid_token" | "retry" | "rejected", "retryAfterSeconds": 30, "detail": "..."}`
- 校验：实例凭证 HMAC；封禁列表；`apnsTopic` 必须在白名单（`dev.botseat.mobile`）；载荷序列化后不超过 4096 字节；实例每分钟请求数限流（默认 600）。
- 错误：`401 invalid_instance`、`403 instance_banned`、`413 payload_too_large`（以 `rejected` 结果返回也可）

#### 3.3.3 中继：`GET /v1/health`

- 输出：`{"ok": true, "apns": true, "fcm": true, "version": "x.y.z"}`

#### 3.3.4 服务端：设备注册扩展 `POST /api/notification-devices`

- 新增输入字段（均可选，旧客户端不带时行为不变）：`payloadKey`（Base64，32 字节）、`payloadKeyVersion`、`webpushP256dh`、`webpushAuth`。
- `provider` 新增取值：`unifiedpush`（`platform = android`，令牌为 `https://` 端点）、`local_stream`（`platform = android`，令牌由服务端生成）。
- 输出新增：`route`（见 §3.3.5 的结构）。
- 错误：`invalid_push_registration`（组合非法、密钥长度不对、端点非 HTTPS）；组合校验的错误文案同步更新为列出四种合法组合。

#### 3.3.5 服务端：`GET /api/notification-route?installationId=…`

- 输出：`{"mode": "relay", "relayUrl": "...", "relayRegistered": true, "managedByEnterprise": false, "enterpriseRouteConfigured": false, "device": {"provider": "fcm", "lastResult": "delivered", "lastAt": "..."}}`

#### 3.3.6 服务端：`PUT /api/notification-route`

- 输入：`{"mode": "relay" | "direct" | "disabled", "relayUrl": "<可选>"}`
- 权限：服务器管理员；企业托管时返回 `403 route_managed_by_enterprise`。
- 行为：`relayUrl` 变化时清空实例凭证。

#### 3.3.7 服务端：`GET|PUT|DELETE /api/internal/enterprise/notification-route`

- 供 Hub 下发企业路由，沿用现有 Hub 回调的控制令牌校验（同 `/api/internal/enterprise/collab/*`）；输入同 §3.3.6 并写入 `managedBy = "enterprise"`；`DELETE` 解除托管；个人空间实例返回 `403 enterprise_only`。

#### 3.3.8 服务端：`POST /api/notification-devices/{installationId}/test`

- 行为：写入一条 `kind = test` 的发件箱记录，跳过在线活跃与提醒级别判断（静音频道不适用）。
- 输出：`202 {"outboxId": "..."}`；客户端随后轮询 §3.3.5 读取结果。

#### 3.3.9 服务端：`GET /api/notification-stream?installationId=…&cursor=…`

- 类型：SSE，复用 `events/stream.rs` 的游标与鉴权机制，只下发 `topic = notification.deliver`、`entity_id` 为当前用户且 `installationId` 匹配的事件；每 25 秒心跳。

## 4. 数据与状态模型

### 4.1 数据关系

- 一个用户有多个 `push_devices`；每台设备一个通道与一把载荷密钥（按 `notificationScope` 区分服务器）。
- 一个服务端实例有一条 `push_route` 设置；中继只知道 `instanceId`，不知道用户与设备归属。
- `outbox_deliveries` 记录与设备一一对应（沿用现有扇出逻辑）。

### 4.2 状态流转

设备通道状态（客户端展示）：

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `unregistered` | 未登记 | 首次安装、权限未授予 | 登记成功 |
| `active` | 正常 | 登记成功或最近投递 `delivered` | 投递失效或用户切换通道 |
| `degraded` | 暂时失败 | 最近结果为 `retry` | 下一次成功或转为失效 |
| `invalid` | 已失效 | `invalid_token`、端点 `404/410` | 重新登记 |
| `disabled_by_route` | 被路由关闭 | 路由为 `disabled` 且通道为 `apns`/`fcm` | 路由变更 |

## 5. 错误处理

### 5.1 错误类型

- `relay_unavailable`：中继超时或 `5xx`，按退避重试。
- `invalid_instance`：中继凭证失效，清空凭证后重新注册一次，再失败标记 `rejected`。
- `payload_key_missing`：设备无密钥，发送通用文案并在注册响应中提示客户端补登记。
- `route_managed_by_enterprise`：个人侧尝试修改企业托管路由。
- `unifiedpush_endpoint_gone`：端点 `404/410`，停用设备。

### 5.2 错误响应格式

沿用服务端现有 `ApiError` 结构：

```json
{
  "detail": "Push route is managed by your enterprise administrator",
  "error_code": "route_managed_by_enterprise",
  "timestamp": "2026-12-30T00:00:00Z"
}
```

### 5.3 处理策略

1. 输入验证错误：注册接口直接 `400`，客户端提示并保持原通道。
2. 业务规则错误：企业托管返回 `403`，客户端隐藏修改入口。
3. 外部依赖错误：沿用发件箱 `MAX_PUSH_DELIVERY_ATTEMPTS = 5` 与现有退避；中继返回 `retryAfterSeconds` 时，扩展 `mark_failed_retry` 接受可选的最早重试时间并取两者较大值。
4. 降级：解密失败展示通用文案；保持连接断线自动重连并按游标补齐。

## 6. 正确性属性

### 6.1 属性 1：内容不出端

*对于任何* 经中继、APNs、FCM 或 UnifiedPush 投递、且设备已登记载荷密钥的提醒，系统都应该满足：传输载荷中除通用文案、作用域标识、密钥版本与角标数外不含任何通知明文。例外：`local_stream` 的 `notification.deliver` 事件以明文保存在自托管服务端事件表中，只对所属用户可见；未登记密钥的旧客户端沿用现有明文载荷。

**验证需求：** 需求 3、非功能需求 3

### 6.2 属性 2：偏好一致

*对于任何* 投递通道，系统都应该满足：同一条发件箱记录在相同的在线活跃、`final_only`、静音与提醒级别条件下得到相同的“发送/暂存/跳过”决定。

**验证需求：** 需求 4.6

### 6.3 属性 3：信封可互解

*对于任何* 由 Rust `seal` 产生的信封，Swift 与 Kotlin 实现都应该能用同一密钥、作用域与版本解出相同明文；篡改任意字节都应解密失败。

**验证需求：** 需求 3.3、3.4

### 6.4 属性 4：失效设备不再投递

*对于任何* 返回 `invalid_token` 或端点 `404/410` 的设备，系统都应该满足：该设备被停用，后续发件箱扇出不再包含它，直到重新登记。

**验证需求：** 需求 1.3、7.3

## 7. 测试策略

### 7.1 单元测试

- 信封加解密、AAD 绑定、截断边界、4096 字节上限（Rust），以及共享测试向量的 Swift / Kotlin 单测。
- 中继实例凭证签发与校验、封禁、两级限流、topic 白名单、APNs/FCM 错误映射。
- 投递器通道选择矩阵（provider × route mode）。

### 7.2 集成测试

- PG17（`bash scripts/test-db.sh`）：迁移回填、设备注册新字段、路由设置读写与企业托管、测试推送、`notification.deliver` 事件写入与 SSE 过滤。
- 投递器 + 本地模拟中继 / 模拟 APNs/FCM / 模拟 UnifiedPush 端点：成功、失效令牌、重试、凭证失效重新注册。

### 7.3 端到端测试

- iPhone（TestFlight 构建）经官方中继收到解密后的提醒并点击直达。
- 带 Google 服务的 Android 经 FCM 收到提醒。
- 无 Google 服务的 Android 装 ntfy 经 UnifiedPush 收到提醒。
- 国内无 Google 服务的 Android 开启保持连接模式，锁屏 30 分钟后仍收到提醒，重启手机后自动恢复。
- 抓取中继日志与转发请求，确认无明文。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1、2 | §2.3.6、§3.3.1～§3.3.3 | 中继单元测试 + 模拟 APNs/FCM 集成测试 + 部署后健康检查 |
| 需求 3 | §2.3.1、§3.2.3、§6.1、§6.3 | 跨语言测试向量 + 抓包检查 |
| 需求 4 | §2.3.2、§3.2.2、§3.3.5、§3.3.6、§6.2 | PG17 集成测试（通道 × 路由矩阵） |
| 需求 5 | §2.2、§3.3.2 | iPhone 真机 |
| 需求 6 | §2.2、§3.3.2 | 带 GMS 的 Android 真机 |
| 需求 7 | §2.3.3 | 装 ntfy 的 Android 真机 + 模拟端点集成测试 |
| 需求 8 | §2.3.4、§3.3.9 | 国内 Android 真机长时间锁屏、重启测试 |
| 需求 9 | §3.3.5、§3.3.8、§4.2 | Flutter 组件测试 + 真机 |
| 需求 10 | §2.3.5、§3.3.7 | PG17 集成测试 + 员工端只读界面检查 |

## 8. 风险与待确认项

### 8.1 风险

- 官方中继是单点：宕机时所有官方 App 用户的离线提醒中断（应用内消息不受影响）。缓解：健康检查告警、无状态设计便于快速重建。
- 中继需部署在中国大陆以外（FCM 在大陆不可达），大陆服务端访问境外中继可能有延迟；建议绑定自有域名而非 `workers.dev`。
- 国产 ROM 可能无视电池优化豁免强杀前台服务，保持连接模式的到达率因机型而异。
- 发布方 Apple 账号或 Firebase 项目若因滥用被处罚，会影响全部用户；依赖实例限流与封禁控制。

### 8.2 待确认项

- 官方中继的正式域名与托管位置（已有常开机器 + Cloudflare Tunnel，或境外小型 VPS）。
- UnifiedPush Android 连接库当前版本是否强制 RFC 8291 加密（决定 §2.3.3 第 3 步是否实施）。
