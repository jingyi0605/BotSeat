# 设计文档 - 移动端推送中继与多通道送达

状态：Draft

## 1. 概述

### 1.1 目标

- 默认仅本地通知：自托管服务器不向任何第三方发送推送请求，Android 经保持连接模式直连自己的服务器。
- 服务器所有者同意协议后可一键开启 BotSeat 官方推送服务，官方 App 经官方中继收到系统级离线提醒。
- 中继、Apple、Google、UnifiedPush 分发器只接触密文；手机端解密后展示 Bot 名称与摘要。
- 新通道全部复用现有发件箱、在线活跃防重推、`final_only` 暂存、静音与提醒级别逻辑，只替换“最后一跳”。
- 企业空间的推送路由由管理员下发，员工端只读。

### 1.2 覆盖需求

- `requirements.md` 需求 1～11、非功能需求 1～4

### 1.3 技术约束

- 服务端：Rust（`botseat-server` / `botseat-worker`），遵守单向分层：中继协议 DTO 与加密信封放在 `botseat-core`（只新增 `aes-gcm` 依赖，不引入网络/数据库依赖）。
- 官方中继：TypeScript Cloudflare Worker，目录 `services/push-relay/`，用 `wrangler` 部署到发布方在 Cloudflare 购买并托管的域名，官方地址固定为 `https://push.botseat.cc`。`wrangler.jsonc` 只写该自定义域名路由，不写 `account_id`，密钥全部用 `wrangler secret` 注入。
- 数据存储：PostgreSQL 17，表结构变更只走 `crates/botseat-db/migrations/` 原生 SQL 迁移；中继无数据库，仅用 Durable Object 缓存 APNs/FCM 访问令牌。
- 移动端：Flutter + Rust Core（`botseat-mobile-ffi`）；后台推送处理一律在原生层完成（iOS Notification Service Extension、Android Kotlin 服务），不启动 Flutter Engine。
- 加密：AES-256-GCM。Rust 用 workspace 已有的 `aes-gcm`；iOS 用 CryptoKit；Android 用 `javax.crypto`。
- 外部依赖：APNs（HTTP/2；Worker 的 `fetch` 由 Cloudflare 边缘以 HTTP/2 连接 Apple）、FCM HTTP v1（OAuth2 服务账号，RS256 经 WebCrypto 签名）、UnifiedPush 分发器。
- 分发：Android 仅通过 GitHub Releases 分发，不上架 Google Play；iOS 经 TestFlight / App Store。

## 2. 架构

### 2.1 系统结构

```text
默认（local_only）：
  自托管 BotSeat 服务端 ──事件表 notification.deliver──▶ /api/notification-stream（SSE）──▶ Android 前台服务
  （iOS 仅前台提醒；用户自选的 UnifiedPush 设备直接投递到分发器端点）

服务器所有者同意协议后（relay）：
                          ┌──────── 官方中继（Cloudflare Worker，发布方自有域名）────────┐
  自托管 BotSeat 服务端 ──▶│ 实例凭证校验 → 协议版本 → 限流 → topic 白名单 → APNs / FCM │──▶ Apple / Google ──▶ 手机
                          │ Durable Object：APNs JWT、FCM 访问令牌全局缓存               │
                          └──────────────────────────────────────────────────────────────┘
```

- 用户入口：移动端“设置 → 推送与通知”（官方推送服务开启、通道选择、状态、测试推送）；桌面端不提供推送路由入口，原生桌面通知固定开启且仅窗口失焦时提醒；企业空间由 Hub 经内部接口下发。
- 数据流：业务事件 → `outbox_deliveries`（`topic = 'push.notification'`）→ 投递器按设备通道与路由选择实现 → 回写设备最近投递结果。
- 实现时发现：原有代码只为角标同步写入推送发件箱，Bot 消息从未产生推送记录。本期在 `Spec005ChatRepo::append_agent_message_in_tx` 中补充生产者：Bot 发出消息（`agent_dm` 频道除外）且其所有者有有效推送设备时，在同一事务内写入 `kind = message` 的发件箱记录（标题为 Bot 名称，群聊为“Bot · 频道名”；运行中产生的消息 `isFinal = false`）。投递器在 `final_only` 下暂存运行中的消息，运行结束后只投递该运行的最后一条 Bot 消息；频道静音时跳过。

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core::push` | 中继协议 DTO、加密信封格式与加解密函数、通道/路由枚举 | 明文通知、设备密钥、nonce | 密文信封、协议结构 |
| `services/push-relay`（新，Cloudflare Worker） | 官方中继：实例注册、协议版本校验、限流、APNs/FCM 转发、协议与隐私页面、健康检查 | 实例请求 | 转发结果、健康状态 |
| `botseat-server::notifications` | 设备注册（新通道与载荷密钥）、路由配置与协议同意、状态、测试推送、通知事件流 | 客户端请求、Hub 内部请求 | 设备记录、路由设置 |
| `botseat-worker::push` | 投递器：路由判断、信封加密、通道分发、结果回写、中继注册；新增 `UnifiedPushClient` | 发件箱记录 | 投递结果 |
| iOS `NotificationServiceExtension` | 读取共享钥匙串密钥并解密改写通知 | APNs 提醒 | 展示内容 |
| iOS `PushBridge`（`AppDelegate`） | 生成/保存载荷密钥、上报令牌 | APNs 令牌 | 注册参数 |
| Android `PushMessagingService` | FCM 数据消息解密并展示 | FCM 消息 | 本地通知 |
| Android `UnifiedPushReceiver` | UnifiedPush 端点登记与消息解密展示 | 分发器回调 | 本地通知 |
| Android `MessageSyncForegroundService` | 保持连接模式：订阅通知事件流并展示 | SSE 事件 | 本地通知 |
| Android `PushChannelSelector` + Flutter 设置页 | 通道探测、自动选择、状态展示、测试推送、官方推送开启入口 | 设备能力、服务端状态 | 用户可见状态 |

### 2.3 关键流程

#### 2.3.1 设备注册与载荷密钥登记

1. 原生层按 `notificationScope`（现有 64 位十六进制作用域）查找载荷密钥；不存在则生成 32 字节随机密钥，版本号从 1 开始，保存到安全存储（iOS 共享钥匙串，Android Keystore 包装的加密存储）。
2. 原生层取得通道令牌：APNs 令牌、FCM 令牌、UnifiedPush 端点，或保持连接模式的占位令牌。
3. Flutter 经 Rust Core 调用 `POST /api/notification-devices`，附带 `provider`、令牌、`payloadKey`（Base64）与 `payloadKeyVersion`。iOS 无论当前路由为何都登记 APNs 令牌，路由切换后无需重新登记。
4. 服务端用 `auth_secret` 加密保存密钥，返回设备记录与路由状态。
5. 解密失败或服务端返回 `payload_key_missing` 时，客户端轮换密钥（版本 +1）并重新登记。

#### 2.3.2 开启官方推送服务（协议同意）

1. 服务器所有者在移动端“推送方式”中选择“BotSeat 官方推送”（或在已选官方推送的设置中点“改用 BotSeat 官方中继”/“重新同意”）。选择后选中标记立即移到官方推送并直接弹出协议；同意后开启中继并把本机切到 FCM/APNs，设置组直接显示已开启状态；取消或失败则选中项退回原方式。中继已开启且协议有效时只切换本机通道，不弹协议。客户端调用 `GET /api/notification-route/official-terms`，服务端转发中继 `GET /v1/terms` 取得当前协议版本、摘要与完整文本链接。
2. 客户端展示协议摘要（中继会接触：实例 ID、来源 IP、设备令牌、密文、投递时间与大小；不会接触：消息明文、账号信息；第三方：Cloudflare、Apple、Google；免费、无可用性承诺、滥用可被封禁、可随时关闭）与完整协议、隐私说明链接（底部弹出面板，取消则不改动），勾选同意后提交 `PUT /api/notification-route`（`mode = relay`、官方地址、`acceptedTermsVersion`）。
3. 服务端校验操作者是服务器所有者、`acceptedTermsVersion` 等于中继当前版本，记录 `termsAcceptedVersion`、`termsAcceptedAt`、`termsAcceptedBy`，随即调用中继 `POST /v1/instances` 注册（§2.3.7）。
4. 关闭时（官方推送设置中的“停用官方推送”，二次确认）`PUT /api/notification-route`（`mode = local_only`），服务端删除实例凭证，之后不再请求中继。

#### 2.3.2a 移动端“推送与通知”设置结构

- 第一组“推送方式”单选：本地推送（Android 为保持连接，iOS 为仅前台提醒）、BotSeat 官方推送（Android 为 FCM、iOS 为 APNs，仅经中继送达）、UnifiedPush（仅 Android）。Android 选中项由本机通道决定，iOS 由路由是否为协议有效的 `relay`（`PushRouteInfo.relayActive`）决定。官方安装包的 FCM/APNs 令牌绑定发布方凭据，服务器自有凭据的 `direct` 无法送达，因此 App 在 `direct` 下与协议过期时都按本地推送处理（Android 自动选择只在 `relayActive` 时用 FCM），选择官方推送都会弹出协议。首次同步完成前不勾选任何项、不展示设置组。
- 不可选的原因写在选项副标题：设备或安装包无 Google 服务、企业管理员尚未开启、仅服务器所有者可开启、未安装分发器。
- 第二组只展示所选方式的设置：本地推送（通知权限、忽略电池优化、自启动设置、最近送达结果、发送测试推送）；官方推送（服务状态与协议版本、最近送达结果、发送测试推送、所有者可“停用官方推送”；协议过期时官方选项副标题提示“选择后重新同意即可恢复”）；UnifiedPush（分发器、推送地址登记状态、最近送达结果、发送测试推送）。
- 协议在底部弹出面板中展示，不与设置项平铺。

#### 2.3.3 经中继投递（`apns` / `fcm` 设备，路由 `relay`）

1. 投递器认领发件箱记录，按现有逻辑做在线活跃、`final_only`、静音与提醒级别判断。
2. 读取设备载荷密钥，构造明文信封并加密（§3.2.3），按提供方组装载荷（§3.3.2）。`direct` 路由使用同一载荷格式，只是不经中继；设备没有载荷密钥时（旧客户端）`direct` 沿用现有明文载荷，经中继则跳过（记为 `skipped`），保证官方中继永远只接触密文。
3. 调用中继 `POST /v1/push`；按结果：`delivered` 标记完成；`invalid_token` 停用设备；`retry` 按退避重试；`rejected` 标记失败不重试；`terms_outdated` 标记跳过并把路由状态置为“待重新同意”（不改写 `mode`，设置页提示），在重新同意前对 `apns`/`fcm` 设备按 `local_only` 处理。
4. 中继返回 `401 invalid_instance` 时清空凭证并重新注册一次（携带已记录的协议版本），再失败标记 `rejected`。
5. 回写设备 `last_delivery_result`、`last_delivery_at`。

#### 2.3.4 UnifiedPush 投递

1. 投递器对 `unifiedpush` 设备直接 `POST` 到设备登记的端点：请求体为加密信封 JSON（UTF-8），头部 `TTL: 86400`、`Urgency: high`、`Content-Type: application/json`。该通道不受 `local_only` 限制（分发器由用户自行选择）。
2. `2xx` 视为送达；`404`/`410` 停用设备；`429`/`5xx`/网络错误按退避重试。
3. 若所选 UnifiedPush 连接库版本强制 RFC 8291 Web Push 加密，则在信封外再按设备上报的 `p256dh`/`auth` 公钥做 RFC 8291 加密（以实现时连接库要求为准，见 §8.2）。

#### 2.3.5 保持连接模式（`local_stream` 设备）

1. 用户开启该模式时，Android 启动 `MessageSyncForegroundService` 并以 `provider = local_stream` 登记设备（令牌固定为 `local:<installationId>`）。
2. 投递器对 `local_stream` 设备不调用外部服务，而是在同一事务中写入一条事件：`topic = notification.deliver`，`entity_id = <user_id>`，载荷含 `installationId` 与明文通知内容（事件只存于自托管服务端，经已认证连接传输，随现有事件清理任务过期）。
3. `notification.deliver` 加入 `events/stream.rs` 中 `visible_to` 的受限主题列表，`/api/events` 与 `/api/events/poll` 都只对 `entity_id` 对应的用户可见，避免其他用户读到通知正文。
4. 前台服务以原生 Kotlin（OkHttp）连接 `GET /api/notification-stream?installationId=…&cursor=…`，只接收发给本设备的事件，展示本地通知并持久化游标。
5. 断线后指数退避重连（1s 起，上限 30s），从持久化游标补齐期间事件。
6. 开机广播 `BOOT_COMPLETED` 时，若用户已开启该模式则重新启动前台服务（`specialUse` 不在 Android 15 开机启动受限类型之列）。

#### 2.3.6 企业空间路由下发

1. Hub 按企业管理员的选择，调用员工实例 `PUT /api/internal/enterprise/notification-route`，写入 `managedBy = "enterprise"`。该路径沿用现有 Hub 回调约定（与 `/api/internal/enterprise/collab/{events,revocations}` 相同），由 `middleware/auth.rs` 的控制令牌校验保护，Hub 已持有该令牌，不新增鉴权方式。选择官方中继时，Hub 必须同时传入管理员在 Hub 中同意的 `acceptedTermsVersion`。
2. 服务端保存路由并标记为企业托管；之后个人侧 `PUT /api/notification-route` 返回 `403 route_managed_by_enterprise`。
3. 员工端设置页读取 `GET /api/notification-route`，`managedByEnterprise = true` 时只读展示，不提供官方推送开启入口。
4. 企业空间判定使用现有 `state.config.is_enterprise()`。未收到下发时路由为 `local_only`，`GET /api/notification-route` 返回 `managedByEnterprise = true`、`enterpriseRouteConfigured = false`，客户端显示“企业管理员尚未开启后台推送”。Hub 如何存储与下发、是否运营企业自有中继由 Hub 仓库实现，本仓库只提供接口与 `docs/20261230-中继协议与企业推送路由接口说明.md`。

#### 2.3.7 中继实例注册

1. 服务端调用中继 `POST /v1/instances`，携带 `acceptedTermsVersion`。注册幂等成本很低，并发时允许重复注册，后写入的凭证覆盖先前的，不做加锁。
2. 中继校验 `acceptedTermsVersion >= MIN_TERMS_VERSION`，生成 `instanceId`（UUID v4），签发 `instanceToken = base64url(instanceId 16 字节 ‖ termsVersion 2 字节 ‖ HMAC-SHA256(RELAY_SECRET, "botseat-relay-instance:" ‖ instanceId ‖ termsVersion))`。中继无需存储即可校验身份与所同意的协议版本。
3. 服务端用 `auth_secret` 加密保存 `instanceToken`。中继地址变更时清空凭证，下次投递重新注册。

#### 2.3.8 中继内部处理（Worker）

1. 校验 `Authorization` 中的实例凭证 HMAC；`instanceId` 在 `BANNED_INSTANCES` 中则 `403`；凭证内协议版本低于 `MIN_TERMS_VERSION` 则返回 `rejected` + `terms_outdated`。
2. 按实例做每分钟限流（Workers Rate Limiting 绑定；若免费方案不可用则改用 Durable Object 计数，见 §8.2）。
3. 校验 `apnsTopic` 白名单、载荷不超过 4096 字节。
4. 从名为 `global` 的 `TokenCache` Durable Object 取 APNs 提供方 JWT（ES256，50 分钟内复用，避免 Apple `TooManyProviderTokenUpdates`）或 FCM OAuth 访问令牌（服务账号 RS256 签名换取，到期前 5 分钟刷新）。
5. APNs：`fetch("https://api.push.apple.com/3/device/<token>")`（`development` 环境用 `api.sandbox.push.apple.com`），头部 `apns-topic`、`apns-push-type`、`apns-priority`、`apns-expiration`、`apns-collapse-id`；FCM：`POST https://fcm.googleapis.com/v1/projects/<FCM_PROJECT_ID>/messages:send`，仅 `data` + `android.priority = HIGH`。
6. 映射上游结果：APNs `200` / FCM `200` → `delivered`；APNs `410`、`400 BadDeviceToken`、FCM `UNREGISTERED`/`INVALID_ARGUMENT`（令牌） → `invalid_token`；`429`/`5xx`/超时 → `retry`；其他 `4xx` → `rejected`。APNs `403 ExpiredProviderToken` 时作废缓存令牌并返回 `retry`。
7. 关闭 Worker 请求追踪中的子请求 URL 记录，日志只输出实例 ID 前缀、提供方与结果分类。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、11

- `botseat_core::push::envelope`：`PushEnvelopePlain`、`seal(key, key_version, scope, nonce, plain) -> String`、`open(key, key_version, scope, enc)`，以及跨平台测试向量（供 Swift/Kotlin 单测复用）。`nonce` 由调用方生成并传入，`botseat-core` 保持纯函数。
- `botseat_core::push::relay`：`RelayTermsInfo`、`RelayRegisterRequest/Response`、`RelayPushRequest`、`RelayPushResponse`、`RelayHealth`。中继 Worker 以 TypeScript 类型镜像同一协议，协议字段以 `docs/20261230-中继协议与企业推送路由接口说明.md` 为准。
- `botseat_core::enums`：新增 `PushProvider { Apns, Fcm, UnifiedPush, LocalStream }`、`PushRouteMode { LocalOnly, Relay, Direct }`、`PushDeliveryResult`、`SettingsNamespace::PushRoute`。
- `botseat_core::push::route`：`PushRouteSettings`（`push_route` 设置的序列化结构、有效中继地址解析、`allows_provider` 判定），服务端与 worker 共用。
- `botseat_worker::push`：现有 `ApnsClient`、`FcmClient` 保留在原位；新增 `RelayClient`（`relay.rs`）与 `UnifiedPushClient`（`unifiedpush.rs`）；`PushNotificationDispatcher::deliver_to_device` 按 `provider × 路由` 分派到本地事件流、UnifiedPush、直连或中继（实现采用枚举分派而非 trait，新增通道只需增加一个分支与 `PushProvider` 取值）。
- `services/push-relay`：`src/index.ts`（路由）、`src/auth.ts`（实例凭证）、`src/apns.ts`、`src/fcm.ts`、`src/token-cache.ts`（Durable Object）、`src/terms/`（协议与隐私说明中英文页面）。

### 3.2 数据结构

覆盖需求：3、4、7、8、10、11

#### 3.2.1 `push_devices` 新增列（迁移 `0017_push_relay_channels.sql`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `provider` | `TEXT` | 是 | 投递通道 | `CHECK (provider IN ('apns','fcm','unifiedpush','local_stream'))`；存量行按 `platform` 回填 `ios→apns`、`android→fcm` |
| `payload_key_enc` | `BYTEA` | 否 | `auth_secret` 加密的设备载荷密钥 | 为空时沿用明文载荷 |
| `payload_key_version` | `INTEGER` | 否 | 密钥版本 | `>= 1` |
| `webpush_p256dh` | `TEXT` | 否 | UnifiedPush RFC 8291 公钥（仅连接库需要时） | Base64url |
| `webpush_auth` | `TEXT` | 否 | UnifiedPush RFC 8291 认证密钥 | Base64url |
| `last_delivery_result` | `TEXT` | 否 | 最近投递结果 | `delivered` / `invalid_token` / `retry` / `rejected` / `skipped` |
| `last_delivery_at` | `TIMESTAMPTZ` | 否 | 最近投递时间 | |

另增 `notification_scope TEXT`（登记时的 64 位十六进制作用域，作为信封 AAD 的一部分）。`provider` 由触发器在缺省时按 `platform` 补全（兼容旧版归档导入），并约束 `apns` 只能用于 `ios`。`payload_key_enc` 与 `push_route.instanceTokenEnc` 已纳入可移植归档的密钥重加密列表。

`token` 唯一约束保留：`unifiedpush` 存端点 URL，`local_stream` 存 `local:<installationId>`。

注册请求本就携带 `provider` 字段（现有校验只接受 `ios+apns` / `android+fcm`），本期只是把它持久化到新列并放开新取值；旧客户端请求不变，行为不变。`local_only_route` 设备状态不落库，由服务端按当前路由与 `provider` 实时计算。

#### 3.2.2 `system_settings` 命名空间 `push_route`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `mode` | `string` | 是 | `local_only` / `relay` / `direct` | 无记录时视为 `local_only`（个人与企业空间一致）；兼容：无记录但运维已配置自有 APNs 密钥或 `BOTSEAT_FCM_*` 时视为 `direct`，保持升级前行为 |
| `relayUrl` | `string` | 否 | 中继地址 | 默认官方地址，`https://` |
| `instanceId` | `string` | 否 | 中继实例 ID | |
| `instanceTokenEnc` | `string` | 否 | 加密的实例凭证（Base64） | 关闭官方推送时删除 |
| `termsAcceptedVersion` | `number` | 否 | 已同意的官方推送服务协议版本 | 使用官方地址时必填 |
| `termsAcceptedAt` | `string` | 否 | 同意时间（RFC 3339） | |
| `termsAcceptedBy` | `string` | 否 | 同意者用户 ID；企业托管时为 `enterprise-admin` | |
| `termsOutdated` | `bool` | 否 | 中继返回 `terms_outdated` 后置真，重新同意后清除 | |
| `managedBy` | `string` | 否 | `enterprise` 表示由 Hub 托管 | |

官方中继地址作为编译期常量 `OFFICIAL_PUSH_RELAY_URL = "https://push.botseat.cc"`，可被环境变量 `BOTSEAT_PUSH_RELAY_URL` 覆盖（服务端读入 `ServerConfig.push_relay_url_override`，Worker 读入 `PushNotificationDispatcher` 构造参数，用于预发环境与集成测试）。`relayUrl` 为空或等于官方常量时视为“官方推送服务”（`PushRouteSettings::uses_official_relay`），请求中显式传入的官方常量会被规整为空，使覆盖地址生效；官方推送服务始终要求同意该中继 `GET /v1/terms` 发布的当前协议版本，覆盖地址也不例外。只有显式填写的其他地址才视为自定义中继，不要求同意协议。协议版本在接口中一律为整数（`version`、`minVersion`、`acceptedTermsVersion`、`termsAcceptedVersion`）。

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

密文：`enc = base64url(nonce[12] ‖ ciphertext ‖ tag[16])`，AES-256-GCM，`nonce` 由调用方随机生成，AAD 为 `"botseat-push-v1:" ‖ notificationScope ‖ ":" ‖ keyVersion`。

#### 3.2.4 中继 Worker 配置

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `RELAY_SECRET` | secret | 实例凭证 HMAC 密钥 |
| `APNS_KEY_P8`、`APNS_KEY_ID`、`APNS_TEAM_ID` | secret | APNs 提供方密钥 |
| `FCM_SERVICE_ACCOUNT_JSON` | secret | Firebase 服务账号 |
| `FCM_PROJECT_ID`、`APNS_TOPICS` | var | 目标项目与 topic 白名单（`dev.botseat.mobile`） |
| `TERMS_VERSION`、`MIN_TERMS_VERSION` | var | 当前协议版本与最低可接受版本 |
| `BANNED_INSTANCES` | var | 逗号分隔的封禁实例 ID |
| `REGISTER_LIMIT_PER_HOUR`、`PUSH_LIMIT_PER_MINUTE` | var | 限流阈值（默认 20、600） |
| `TOKEN_CACHE` | Durable Object 绑定 | APNs/FCM 访问令牌全局缓存 |

### 3.3 接口契约

覆盖需求：1、2、4、7、8、9、10、11

#### 3.3.1 中继：`GET /v1/terms`、`GET /terms`、`GET /privacy`

- `GET /v1/terms` 输出：`{"version": 1, "minVersion": 1, "summary": {"zh-CN": "...", "en-US": "..."}, "termsUrl": "https://push.botseat.cc/terms", "privacyUrl": "https://push.botseat.cc/privacy"}`
- `/terms`、`/privacy`：中英文 HTML 页面，按 `Accept-Language` 选择语言。

#### 3.3.2 中继：`POST /v1/instances`

- 输入：`{"acceptedTermsVersion": 1, "client": "botseat-server", "version": "0.1.x"}`
- 输出：`201 {"instanceId": "...", "instanceToken": "..."}`
- 校验：按来源地址每小时注册次数限流（默认 20）；`acceptedTermsVersion >= MIN_TERMS_VERSION`
- 错误：`429 registration_rate_limited`、`412 terms_not_accepted`

#### 3.3.3 中继：`POST /v1/push`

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
- 输出：`200 {"result": "delivered" | "invalid_token" | "retry" | "rejected", "reason": "terms_outdated | ...", "retryAfterSeconds": 30}`
- 校验：见 §2.3.8 第 1～3 步。
- 错误：`401 invalid_instance`、`403 instance_banned`

#### 3.3.4 中继：`GET /v1/health`

- 输出：`{"ok": true, "apns": true, "fcm": true, "termsVersion": 1, "version": "x.y.z"}`

#### 3.3.5 服务端：设备注册扩展 `POST /api/notification-devices`

- 新增输入字段（均可选，旧客户端不带时行为不变）：`payloadKey`（Base64，32 字节）、`payloadKeyVersion`、`webpushP256dh`、`webpushAuth`。
- `provider` 新增取值：`unifiedpush`（`platform = android`，令牌为 `https://` 端点）、`local_stream`（`platform = android`，令牌由服务端生成）。
- 输出新增：`route`（见 §3.3.6 的结构）。
- 错误：`invalid_push_registration`（组合非法、密钥长度不对、端点非 HTTPS）；组合校验的错误文案同步更新为列出四种合法组合。

#### 3.3.6 服务端：`GET /api/notification-route?installationId=…`

- 输出：`{"mode": "local_only", "relayUrl": "...", "official": true, "relayRegistered": false, "termsAcceptedVersion": null, "termsOutdated": false, "canManage": true, "managedByEnterprise": false, "enterpriseRouteConfigured": false, "device": {"provider": "local_stream", "lastResult": "delivered", "lastAt": "..."}}`
- `canManage`：当前用户是否为服务器所有者且未被企业托管。

#### 3.3.7 服务端：`GET /api/notification-route/official-terms`

- 行为：服务端代为请求中继 `GET /v1/terms`（客户端无需直连中继），原样返回。中继不可达时返回 `502 relay_unreachable`。

#### 3.3.8 服务端：`PUT /api/notification-route`

- 输入：`{"mode": "local_only" | "relay" | "direct", "relayUrl": "<可选>", "acceptedTermsVersion": 1}`
- 权限：服务器所有者；企业托管时返回 `403 route_managed_by_enterprise`。
- 校验：`mode = relay` 且使用官方地址时，`acceptedTermsVersion` 必须等于中继当前版本，否则 `409 terms_acceptance_required`（响应附带当前协议信息）；自定义地址与 `direct` 不需要。
- 行为：切换到官方 `relay` 时记录同意信息并注册实例；`relayUrl` 变化时清空实例凭证；切回 `local_only` 时删除实例凭证。

#### 3.3.9 服务端：`GET|PUT|DELETE /api/internal/enterprise/notification-route`

- 供 Hub 下发企业路由，沿用现有 Hub 回调的控制令牌校验（同 `/api/internal/enterprise/collab/*`）；输入同 §3.3.8，选择官方中继时必须带管理员同意的 `acceptedTermsVersion`；写入 `managedBy = "enterprise"`；`DELETE` 解除托管并回到 `local_only`；个人空间实例返回 `403 enterprise_only`。

#### 3.3.10 服务端：`POST /api/notification-devices/{installationId}/test`

- 行为：写入一条 `kind = test` 的发件箱记录，跳过在线活跃与提醒级别判断；`local_only` 路由下的 `apns`/`fcm` 设备直接返回 `409 route_local_only`。
- 输出：`202 {"outboxId": "..."}`；客户端随后轮询 §3.3.6 读取结果。

#### 3.3.11 服务端：`GET /api/notification-stream?installationId=…&cursor=…`

- 类型：SSE，复用 `events/stream.rs` 的游标与鉴权机制，只下发 `topic = notification.deliver`、`entity_id` 为当前用户且 `installationId` 匹配的事件；沿用事件流的 15 秒心跳；未带 `cursor` 时从当前最新序号开始，避免重放历史提醒。

## 4. 数据与状态模型

### 4.1 数据关系

- 一个用户有多个 `push_devices`；每台设备一个通道与一把载荷密钥（按 `notificationScope` 区分服务器）。
- 一个服务端实例有一条 `push_route` 设置；中继只知道 `instanceId` 与所同意的协议版本，不知道用户与设备归属。
- `outbox_deliveries` 记录与设备一一对应（沿用现有扇出逻辑）。

### 4.2 状态流转

服务端推送路由：

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `local_only` | 仅本地通知 | 默认；所有者关闭官方推送；企业未下发或解除托管 | 所有者同意协议开启；改为 `direct`；企业下发 |
| `relay`（正常） | 经中继投递 | 同意协议并注册成功；或设置自定义中继 | 关闭；中继返回 `terms_outdated` |
| `relay`（待重新同意） | 协议已升级，暂停经中继投递 | 中继返回 `terms_outdated` | 所有者同意新版本；关闭 |
| `direct` | 自有凭据直连 | 运维设置 | 运维变更 |

设备通道状态（客户端展示）：

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `unregistered` | 未登记 | 首次安装、权限未授予 | 登记成功 |
| `active` | 正常 | 登记成功或最近投递 `delivered` | 投递失效或用户切换通道 |
| `degraded` | 暂时失败 | 最近结果为 `retry` | 下一次成功或转为失效 |
| `invalid` | 已失效 | `invalid_token`、端点 `404/410` | 重新登记 |
| `local_only_route` | 路由不允许该通道 | 路由为 `local_only`（或待重新同意）且通道为 `apns`/`fcm` | 路由变更 |

## 5. 错误处理

### 5.1 错误类型

- `relay_unavailable` / `relay_unreachable`：中继超时或 `5xx`，投递按退避重试；读取协议时提示稍后再试。
- `invalid_instance`：中继凭证失效，清空凭证后重新注册一次，再失败标记 `rejected`。
- `terms_acceptance_required` / `terms_outdated`：未同意或协议已升级，设置页引导所有者阅读并同意。
- `payload_key_missing`：设备无密钥，沿用明文载荷并在注册响应中提示客户端补登记。
- `route_managed_by_enterprise`：个人侧尝试修改企业托管路由。
- `route_local_only`：在仅本地通知路由下对 `apns`/`fcm` 设备发测试推送。
- `unifiedpush_endpoint_gone`：端点 `404/410`，停用设备。

### 5.2 错误响应格式

沿用服务端现有 `ApiError` 结构：

```json
{
  "detail": "Accept the BotSeat official push service terms to enable relay delivery",
  "error_code": "terms_acceptance_required",
  "timestamp": "2026-12-30T00:00:00Z"
}
```

### 5.3 处理策略

1. 输入验证错误：注册接口直接 `400`，客户端提示并保持原通道。
2. 业务规则错误：企业托管返回 `403`，未同意协议返回 `409`，客户端展示对应引导。
3. 外部依赖错误：沿用发件箱 `MAX_PUSH_DELIVERY_ATTEMPTS = 5` 与现有退避；中继返回 `retryAfterSeconds` 时，扩展 `mark_failed_retry` 接受可选的最早重试时间并取两者较大值。
4. 降级：解密失败展示通用文案；保持连接断线自动重连并按游标补齐；协议过期时对 `apns`/`fcm` 设备按仅本地通知处理。

## 6. 正确性属性

### 6.1 属性 1：默认不出网

*对于任何* 未经服务器所有者（或企业管理员经 Hub）同意协议的服务端，系统都应该满足：不向官方中继、APNs、FCM 发出任何请求。

**验证需求：** 需求 4.1、需求 11、非功能需求 3.1

### 6.2 属性 2：内容不出端

*对于任何* 经中继、APNs、FCM 或 UnifiedPush 投递、且设备已登记载荷密钥的提醒，系统都应该满足：传输载荷中除通用文案、作用域标识、密钥版本与角标数外不含任何通知明文。例外：`local_stream` 的 `notification.deliver` 事件以明文保存在自托管服务端事件表中，只对所属用户可见；未登记密钥的旧客户端仅在 `direct` 路由下沿用现有明文载荷，经中继时被跳过。

**验证需求：** 需求 3、非功能需求 3.2

### 6.3 属性 3：偏好一致

*对于任何* 投递通道，系统都应该满足：同一条发件箱记录在相同的在线活跃、`final_only`、静音与提醒级别条件下得到相同的“发送/暂存/跳过”决定。

**验证需求：** 需求 4.6

### 6.4 属性 4：信封可互解

*对于任何* 由 Rust `seal` 产生的信封，Swift 与 Kotlin 实现都应该能用同一密钥、作用域与版本解出相同明文；篡改任意字节都应解密失败。

**验证需求：** 需求 3.3、3.4

### 6.5 属性 5：失效设备不再投递

*对于任何* 返回 `invalid_token` 或端点 `404/410` 的设备，系统都应该满足：该设备被停用，后续发件箱扇出不再包含它，直到重新登记。

**验证需求：** 需求 1.3、7.3

## 7. 测试策略

### 7.1 单元测试

- Rust：信封加解密、AAD 绑定、截断边界、4096 字节上限；共享测试向量的 Swift / Kotlin 单测。
- 中继（Vitest + `@cloudflare/vitest-pool-workers`，模拟上游 `fetch`）：实例凭证签发与校验、协议版本门槛、封禁、限流、topic 白名单、APNs/FCM 错误映射、令牌缓存复用与过期刷新、日志不含令牌。
- 投递器通道选择矩阵（provider × 路由 × 协议状态）。

### 7.2 集成测试

- PG17（`bash scripts/test-db.sh`）：迁移回填、设备注册新字段、路由设置与协议同意、企业托管、测试推送、`notification.deliver` 写入、SSE 过滤与 `/api/events` 可见性。
- 投递器 + 本地模拟中继 / 模拟 UnifiedPush 端点：成功、失效令牌、重试、凭证失效重新注册、`terms_outdated` 回退。

### 7.3 端到端测试

- 部署后的官方中继：用真实 iPhone 令牌发送一条 APNs 提醒、用真实 Android 令牌发送一条 FCM 消息（`wrangler dev` 无 HTTP/2 边缘，只能在部署后验证）。
- 新部署服务器默认 `local_only`：抓包确认无对外推送请求；Android 保持连接模式收到提醒。
- 所有者同意协议开启后：iPhone、带 GMS 的 Android 后台收到解密后的提醒并点击直达。
- 无 Google 服务的 Android 装 ntfy 经 UnifiedPush 收到提醒。
- 国内无 Google 服务的 Android 开启保持连接模式，锁屏 30 分钟后仍收到提醒，重启手机后自动恢复。
- 抓取中继日志与转发请求，确认无明文。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1、2 | §2.3.7、§2.3.8、§3.2.4、§3.3.1～§3.3.4 | 中继单元测试 + 部署后真实投递 |
| 需求 3 | §2.3.1、§3.2.3、§6.2、§6.4 | 跨语言测试向量 + 抓包检查 |
| 需求 4 | §2.3.3、§3.2.2、§3.3.6、§3.3.8、§6.1、§6.3 | PG17 集成测试（通道 × 路由矩阵） |
| 需求 5 | §2.2、§3.3.3、§4.2 | iPhone 真机 |
| 需求 6 | §2.2、§3.3.3 | 带 GMS 的 Android 真机 |
| 需求 7 | §2.3.4 | 装 ntfy 的 Android 真机 + 模拟端点集成测试 |
| 需求 8 | §2.3.5、§3.3.11 | 国内 Android 真机长时间锁屏、重启测试 |
| 需求 9 | §3.3.6、§3.3.10、§4.2 | Flutter 组件测试 + 真机 |
| 需求 10 | §2.3.6、§3.3.9 | PG17 集成测试 + 员工端只读界面检查 |
| 需求 11 | §2.3.2、§3.2.2、§3.3.1、§3.3.7、§3.3.8、§4.2 | PG17 集成测试 + 移动端开启流程实机检查 |

## 8. 风险与待确认项

### 8.1 风险

- 官方中继是单点：Cloudflare 或 Worker 故障时所有已开启官方推送服务的用户离线提醒中断（应用内消息与保持连接模式不受影响）。
- 2026-12 有开发者报告在 Worker 定时任务中请求 APNs 被拒；普通请求处理路径在其他项目中可用。必须以部署后的真实投递验证为准（任务 2.3）。
- 中国大陆访问 Cloudflare 免费方案可能有延迟；使用发布方自有域名而非 `workers.dev`。
- 国产 ROM 可能无视电池优化豁免强杀前台服务，保持连接模式的到达率因机型而异。
- 发布方 Apple 账号或 Firebase 项目若因滥用被处罚，会影响全部已开启用户；依赖实例限流与封禁控制。
- 协议文本需要发布方自行做法律审核后才能对外启用。

### 8.2 待确认项

- Workers Rate Limiting 绑定在免费方案是否可用；不可用时改用 Durable Object 计数。
- Durable Objects 免费额度是否满足令牌缓存需要；不满足时改用 Workers KV（每小时少量写入）。
- UnifiedPush Android 连接库当前版本是否强制 RFC 8291 加密（决定 §2.3.4 第 3 步是否实施）。

### 8.3 独立复核遗留项（2026-12-30 第 1 轮）

第 1 轮独立复核的 2 个重要问题已修复：Android 手动选择 UnifiedPush 时不再受 `local_only` 限制（需求 7.2）；某台设备瞬时失败时只重试该设备（outbox 载荷记录 `retryDeviceIds`），已送达的设备不会重复收到提醒。以下次要项经评估暂不处理：

- `final_only` 被暂缓的提醒依赖每 15 秒重新判定放行，`release_held_for_run` 沿用 origin/main 现状无生产调用方；对应 run 被删除时该行会持续暂缓。属既有行为，不在本 Spec 范围。
- 服务端设置页与 Worker 对“未保存路由时默认 `direct`”的判定来源不同（配置是否存在 / 客户端是否构造成功），凭据无效时设置页显示 `direct` 而投递为 `skipped`，可从设备最近投递结果看出。
- 同一设备重新登记且未带 `payloadKey` 时旧密钥被清除；当前移动端每次登记都会携带密钥，仅影响旧客户端。
- `local_stream` 提醒明文写入本机服务器 `events` 表，随事件表统一保留策略处理，不经过任何第三方。
