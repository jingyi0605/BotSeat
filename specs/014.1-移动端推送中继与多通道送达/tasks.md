# 任务清单 - 移动端推送中继与多通道送达（人话版）

状态：Draft

## 这份文档是干什么的

这份任务清单用来快速看清：

- 先做什么、后做什么
- 每一步到底改什么
- 做完后怎么判断是不是真的完成了

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：公共契约与推送客户端

- [ ] 1.1 在 `botseat-core` 定义推送契约与加密信封
  - 状态：TODO
  - 这一步到底做什么：新增中继协议结构、通道与路由枚举、`push_route` 设置命名空间，以及 AES-256-GCM 信封的加密、解密与截断函数，并产出给 Swift / Kotlin 复用的测试向量。
  - 做完你能看到什么：服务端、中继、移动端有同一份协议与信封定义，Rust 单测能证明加解密、AAD 绑定和长度上限正确。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §3.1「核心组件」、§3.2.3「加密信封 v1」、§3.3.2「中继推送接口」
  - 主要改哪里：
    - `crates/botseat-core/src/push/`（新）
    - `crates/botseat-core/src/enums.rs`
    - `crates/botseat-core/tests/fixtures/push_envelope_vectors.json`（新）
  - 这一步先不做什么：不碰网络、数据库与任何投递逻辑。
  - 怎么算完成：
    1. `seal`/`open` 往返一致，篡改任意字节、换作用域或版本都解密失败；`seal` 由调用方传入 nonce，`botseat-core` 只新增 `aes-gcm` 依赖
    2. 正文截断后整体 APNs 载荷不超过 4096 字节
    3. 测试向量文件生成并有说明
  - 怎么验证：
    - `cargo test -p botseat-core push`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2、3.5
  - 对应设计：`design.md` §3.1、§3.2.3、§6.3

- [ ] 1.2 抽出 `botseat-push` 推送客户端库
  - 状态：TODO
  - 这一步到底做什么：把 `botseat-worker/src/push/apns.rs`、`fcm.rs` 迁到新 crate `botseat-push`，并新增 `UnifiedPushClient`；worker 改为依赖新 crate，行为不变。
  - 做完你能看到什么：中继和 worker 共用一套 APNs/FCM 客户端，现有推送测试全部照常通过。
  - 先依赖什么：1.1
  - 开始前先看：
    - `design.md` §2.2「模块职责」、§3.1
    - `crates/botseat-worker/src/push/`
  - 主要改哪里：
    - `crates/botseat-push/`（新）
    - `crates/botseat-worker/src/push/mod.rs`、`apns.rs`、`fcm.rs`（迁出，保留 re-export）、`Cargo.toml`、根 `Cargo.toml`
    - `crates/botseat-daemon/src/main.rs`（`ApnsClient`/`FcmClient` 装配改引用新 crate）
  - 这一步先不做什么：不改投递器的路由与通道逻辑。
  - 怎么算完成：
    1. worker 不再直接包含 APNs/FCM 实现，`PushError`、`ApnsEnvironment`、`APNS_MAX_PAYLOAD_BYTES` 归属 `botseat-push`
    2. `UnifiedPushClient` 对 `2xx`/`404`/`410`/`429`/`5xx` 的结果映射有单测
  - 怎么验证：
    - `cargo test -p botseat-push -p botseat-worker`
    - `cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 7、非功能需求 4
  - 对应设计：`design.md` §2.2、§3.1

### 阶段检查

- [ ] 1.3 阶段 1 检查
  - 状态：TODO
  - 这一步到底做什么：确认契约稳定、依赖分层正确（`botseat-core` 无网络/数据库依赖），再进入中继与服务端开发。
  - 做完你能看到什么：后续阶段可以并行开发中继、服务端与移动端。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. `cargo deny check` 与 workspace clippy 通过
    2. 协议字段与本文档 §3.3 一致
  - 怎么验证：
    - 人工走查 + `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 3、非功能需求 4
  - 对应设计：`design.md` §1.3、§3.1

---

## 阶段 2：官方推送中继

- [ ] 2.1 实现中继服务主体
  - 状态：TODO
  - 这一步到底做什么：新增二进制 crate `botseat-push-relay`，实现 `POST /v1/instances`、`POST /v1/push`、`GET /v1/health`，含无状态实例凭证、封禁列表、来源地址与实例两级限流、APNs topic 白名单、4096 字节上限和结果映射。
  - 做完你能看到什么：本地起一个中继，用模拟 APNs/FCM 能完整跑通注册、投递、失效令牌、限流。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §2.3.6「中继实例注册」、§3.3.1～§3.3.3
  - 主要改哪里：
    - `crates/botseat-push-relay/`（新）
  - 这一步先不做什么：不做 Cloudflare Workers 移植，不做数据库持久化。
  - 怎么算完成：
    1. 日志与内存中不出现设备令牌明文和密文
    2. 单实例常驻内存不超过 64 MiB，压测每秒 50 次投递正常
  - 怎么验证：
    - `cargo test -p botseat-push-relay`
    - 本地压测脚本记录内存与延迟
  - 对应需求：`requirements.md` 需求 1、需求 2、非功能需求 1
  - 对应设计：`design.md` §2.3.6、§3.3.1、§3.3.2、§3.3.3

- [ ] 2.2 中继打包与部署说明
  - 状态：TODO
  - 这一步到底做什么：提供中继的容器镜像构建、配置文件样例（APNs 密钥、Firebase 服务账号、relay secret、限流、封禁）与部署说明（已有常开机器 + Cloudflare Tunnel，或境外小型 VPS），以及密钥轮换步骤。
  - 做完你能看到什么：发布方按文档能在一台机器上部署官方中继并通过健康检查。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 非功能需求 3
    - `design.md` §8.1「风险」、§8.2「待确认项」
  - 主要改哪里：
    - `crates/botseat-push-relay/Dockerfile`（新）
    - `specs/014.1-移动端推送中继与多通道送达/docs/中继部署说明.md`（新）
  - 这一步先不做什么：不把任何真实密钥写进仓库；正式域名与托管位置以 §8.2 决策为准。
  - 怎么算完成：
    1. 部署后 `GET /v1/health` 返回 `apns`、`fcm` 均为 `true`
    2. 文档写清楚轮换 APNs 密钥、Firebase 服务账号与 relay secret 的步骤及影响
  - 怎么验证：
    - 按文档在一台干净机器部署并检查健康接口
  - 对应需求：`requirements.md` 需求 1.5、非功能需求 3
  - 对应设计：`design.md` §3.3.3、§8.1

### 阶段检查

- [ ] 2.3 阶段 2 检查
  - 状态：TODO
  - 这一步到底做什么：确认中继可以独立运行、可观测、可轮换密钥。
  - 做完你能看到什么：服务端接入时有一个稳定的中继目标。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`requirements.md` 需求 1、2；`design.md` §3.3
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. 中继单测、集成测试通过
    2. 部署文档经过一次实际部署验证
  - 怎么验证：
    - 人工走查 + 部署实测
  - 对应需求：`requirements.md` 需求 1、需求 2
  - 对应设计：`design.md` §2.3.6、§3.3.1～§3.3.3

---

## 阶段 3：服务端路由与投递通道

- [ ] 3.1 数据库迁移与设备注册扩展
  - 状态：TODO
  - 这一步到底做什么：新增迁移 `0017_push_relay_channels.sql`（`provider`、载荷密钥、WebPush 公钥、最近投递结果列，存量回填），扩展 `POST /api/notification-devices` 支持 `unifiedpush`、`local_stream` 与 `payloadKey`。
  - 做完你能看到什么：手机能以四种通道之一登记设备，密钥加密保存。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 3.1、需求 7.1、需求 8.1
    - `design.md` §2.3.1、§3.2.1、§3.3.4
  - 主要改哪里：
    - `crates/botseat-db/migrations/0017_push_relay_channels.sql`（新）
    - `crates/botseat-server/src/notifications/routes.rs`
  - 这一步先不做什么：不改投递器。
  - 怎么算完成：
    1. 存量 `ios`/`android` 设备回填为 `apns`/`fcm`
    2. 非法组合、错误密钥长度、非 HTTPS 端点返回 `400 invalid_push_registration`
  - 怎么验证：
    - `bash scripts/test-db.sh` 下的 PG17 集成测试
  - 对应需求：`requirements.md` 需求 3.1、7.1、8.1
  - 对应设计：`design.md` §2.3.1、§3.2.1、§3.3.4

- [ ] 3.2 推送路由配置、状态与测试推送接口
  - 状态：TODO
  - 这一步到底做什么：实现 `push_route` 设置读写（个人 `PUT /api/notification-route`、Hub 用 `/api/internal/enterprise/notification-route`）、`GET /api/notification-route` 状态、`POST /api/notification-devices/{installationId}/test`，以及企业托管时的只读保护与默认值（个人 `relay`，企业按需求 10.3）；企业空间判定用 `state.config.is_enterprise()`。
  - 做完你能看到什么：管理员能切换 `relay`/`direct`/`disabled`；企业托管后个人侧修改被拒绝；客户端能读到路由与最近投递结果。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 4、需求 9、需求 10
    - `design.md` §2.3.5、§3.2.2、§3.3.5～§3.3.8
  - 主要改哪里：
    - `crates/botseat-server/src/notifications/routes.rs`
    - `crates/botseat-server/src/router.rs`
  - 这一步先不做什么：不实现 Hub 侧下发逻辑。
  - 怎么算完成：
    1. 中继地址变更会清空实例凭证
    2. 企业托管时个人侧返回 `403 route_managed_by_enterprise`
  - 怎么验证：
    - PG17 集成测试
  - 对应需求：`requirements.md` 需求 4.1～4.4、需求 9.2、9.3、需求 10.1、10.3
  - 对应设计：`design.md` §2.3.5、§3.2.2、§3.3.5～§3.3.8

- [ ] 3.3 投递器通道化与中继自动注册
  - 状态：TODO
  - 这一步到底做什么：引入 `PushChannel` 抽象和 `RelayChannel`、`DirectApnsChannel`、`DirectFcmChannel`、`UnifiedPushChannel`、`LocalStreamChannel`；按 provider × 路由选择通道；对已登记密钥的设备投递前加密信封（`relay` 与 `direct` 一致）；首次经中继时自动注册实例；扩展 `mark_failed_retry` 支持中继给出的 `retryAfterSeconds`；回写设备最近投递结果；`disabled` 路由下跳过 `apns`/`fcm`。
  - 做完你能看到什么：同一条提醒按设备通道走不同路径，偏好与防重推逻辑完全不变。
  - 先依赖什么：2.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 3.2、需求 4、需求 7.2、7.3、需求 8.2
    - `design.md` §2.3.2～§2.3.4、§2.3.6、§3.1、§6.2、§6.4
  - 主要改哪里：
    - `crates/botseat-worker/src/push/dispatcher.rs`
    - `crates/botseat-worker/src/push/channel.rs`（新）
    - `crates/botseat-daemon/src/main.rs`（装配）
  - 这一步先不做什么：不新增华为等厂商通道。
  - 怎么算完成：
    1. 通道 × 路由矩阵测试覆盖全部组合
    2. 中继凭证失效时自动重新注册一次
    3. 失效令牌与端点 `404/410` 停用设备
  - 怎么验证：
    - PG17 集成测试 + 本地模拟中继、模拟 UnifiedPush 端点
  - 对应需求：`requirements.md` 需求 2.1、需求 3.2、需求 4、需求 7.2、7.3、需求 8.2
  - 对应设计：`design.md` §2.3.2～§2.3.4、§2.3.6、§6.2、§6.4

- [ ] 3.4 通知事件流接口
  - 状态：TODO
  - 这一步到底做什么：实现 `GET /api/notification-stream`，复用现有事件流的游标与鉴权，只下发发给指定设备的 `notification.deliver` 事件并带心跳；把 `notification.deliver` 加入 `visible_to` 受限主题，使 `/api/events` 与 `/api/events/poll` 只对所属用户可见。
  - 做完你能看到什么：保持连接模式的前台服务能只订阅自己的提醒并按游标补齐。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 8.2、8.3
    - `design.md` §2.3.4、§3.3.9
    - `crates/botseat-server/src/events/stream.rs`
  - 主要改哪里：
    - `crates/botseat-server/src/events/stream.rs`
    - `crates/botseat-server/src/router.rs`
  - 这一步先不做什么：不改现有 `/api/events` 行为。
  - 怎么算完成：
    1. 其他设备与其他主题的事件不会下发；其他用户经 `/api/events`、`/api/events/poll` 看不到 `notification.deliver`
    2. 断线后带游标重连能补齐期间事件
  - 怎么验证：
    - PG17 集成测试
  - 对应需求：`requirements.md` 需求 8.2、8.3
  - 对应设计：`design.md` §2.3.4、§3.3.9

### 阶段检查

- [ ] 3.5 阶段 3 检查
  - 状态：TODO
  - 这一步到底做什么：确认服务端经本地中继、模拟 UnifiedPush、事件流三条路径都能端到端走通。
  - 做完你能看到什么：移动端可以开始真机联调。
  - 先依赖什么：3.1～3.4
  - 开始前先看：`requirements.md` 需求 3、4、7、8；`design.md` §2.3、§6
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. PG17 集成测试全部通过
    2. 抓取中继与 UnifiedPush 请求确认只有密文
  - 怎么验证：
    - `bash scripts/test-db.sh`、`cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 3、4、7、8、非功能需求 3
  - 对应设计：`design.md` §2.3、§6.1、§6.2

---

## 阶段 4：iOS

- [ ] 4.1 iOS 载荷密钥、注册与扩展解密
  - 状态：TODO
  - 这一步到底做什么：`PushBridge` 生成并保存载荷密钥到共享钥匙串（`kSecAttrAccessibleAfterFirstUnlock`），注册时上报密钥；Notification Service Extension 增加钥匙串共享权限，用 CryptoKit 解密并改写标题、正文、线程与跳转信息，超时或失败展示通用文案；Release 构建使用 `production` APNs 环境。
  - 做完你能看到什么：iPhone 锁屏显示 Bot 名称和消息摘要，点击直达会话。
  - 先依赖什么：1.1、3.3
  - 开始前先看：
    - `requirements.md` 需求 3.3、3.4、需求 5
    - `design.md` §2.3.1、§3.2.3、§3.3.2
  - 主要改哪里：
    - `apps/mobile/ios/Runner/AppDelegate.swift`、`PushBridge.swift`（新）
    - `apps/mobile/ios/NotificationServiceExtension/NotificationService.swift`、`.entitlements`
    - `apps/mobile/ios/Runner/Runner.entitlements`（Release 配置）
    - `apps/mobile/lib/live/live_push_and_share_service.dart`
  - 这一步先不做什么：不做本地推送连接（`NEAppPushProvider`）。
  - 怎么算完成：
    1. Swift 单测用 1.1 的测试向量解密通过
    2. 解密失败展示“你有一条新消息”
  - 怎么验证：
    - Xcode 单测 + iPhone 真机（TestFlight 构建）
  - 对应需求：`requirements.md` 需求 3.3、3.4、需求 5
  - 对应设计：`design.md` §2.3.1、§3.2.3、§6.3

---

## 阶段 5：Android

- [ ] 5.1 Android FCM 客户端
  - 状态：TODO
  - 这一步到底做什么：接入 Firebase Messaging，新增 `PushMessagingService` 处理令牌刷新与高优先级数据消息解密展示；`google-services.json` 只在构建时由 `scripts/mobile/build-android-apk.sh` 注入（文件不存在时构建照常成功、FCM 通道不可用）；载荷密钥经 `KeystoreBridge` 加密保存。
  - 做完你能看到什么：带 Google 服务的手机在 App 被划掉后仍能收到解密后的提醒。
  - 先依赖什么：1.1、3.3
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.2、§3.3.2
    - `docs/development/20261226-安卓端打包流程与产物目录规范.md`
  - 主要改哪里：
    - `apps/mobile/android/app/build.gradle.kts`
    - `apps/mobile/android/app/src/main/kotlin/com/botseat/android/PushMessagingService.kt`（新）、`PushEnvelope.kt`（新）
    - `apps/mobile/android/app/src/main/kotlin/com/botseat/android/PushTokenStore.kt`、`KeystoreBridge.kt`（修改）
    - `apps/mobile/android/app/src/main/AndroidManifest.xml`
    - `scripts/mobile/build-android-apk.sh`
  - 这一步先不做什么：不提交 `google-services.json`，不接厂商通道。
  - 怎么算完成：
    1. Kotlin 单测用 1.1 的测试向量解密通过
    2. 没有 `google-services.json` 时 APK 仍能构建
  - 怎么验证：
    - `bash scripts/mobile/build-android-apk.sh` + 带 GMS 的真机
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.2、§3.3.2、§6.3

- [ ] 5.2 Android UnifiedPush 客户端
  - 状态：TODO
  - 这一步到底做什么：接入 UnifiedPush 原生连接库，实现端点登记、端点变更、取消注册与消息解密展示；根据连接库要求决定是否上报 RFC 8291 公钥（见 `design.md` §8.2）。
  - 做完你能看到什么：装了 ntfy 的无 Google 服务手机能收到提醒。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §2.3.3
  - 主要改哪里：
    - `apps/mobile/android/app/src/main/kotlin/com/botseat/android/UnifiedPushReceiver.kt`（新）
    - `apps/mobile/android/app/src/main/AndroidManifest.xml`、`build.gradle.kts`
  - 这一步先不做什么：不内置 ntfy，不做 FCM 内嵌分发器。
  - 怎么算完成：
    1. 端点变更后服务端设备记录同步更新
    2. 端点失效后客户端提示重新选择通道
  - 怎么验证：
    - 装 ntfy（公共 ntfy.sh 与自建 ntfy 各一次）的真机
  - 对应需求：`requirements.md` 需求 7
  - 对应设计：`design.md` §2.3.3

- [ ] 5.3 Android 保持连接前台服务
  - 状态：TODO
  - 这一步到底做什么：新增 `specialUse` 类型的 `MessageSyncForegroundService`（声明 `FOREGROUND_SERVICE_SPECIAL_USE` 与子类型属性），用原生 Kotlin 订阅 `/api/notification-stream` 并展示本地通知；断线退避重连与游标持久化；`BOOT_COMPLETED` 自动恢复；首次开启时引导通知权限、忽略电池优化与机型自启动设置。
  - 做完你能看到什么：国内无 Google 服务的手机锁屏 30 分钟后仍能收到提醒，重启后自动恢复。
  - 先依赖什么：3.4
  - 开始前先看：
    - `requirements.md` 需求 8
    - `design.md` §2.3.4、§3.3.9
  - 主要改哪里：
    - `apps/mobile/android/app/src/main/kotlin/com/botseat/android/MessageSyncForegroundService.kt`（新）、`BootReceiver.kt`（新）
    - `apps/mobile/android/app/src/main/AndroidManifest.xml`
  - 这一步先不做什么：不启动 Flutter Engine，不做与推送无关的后台同步。
  - 怎么算完成：
    1. 前台服务不依赖 Flutter 界面存活
    2. 网络恢复后 30 秒内重连
  - 怎么验证：
    - 至少两台不同品牌的国内 Android 真机长时间锁屏与重启测试
  - 对应需求：`requirements.md` 需求 8、非功能需求 2.2
  - 对应设计：`design.md` §2.3.4、§3.3.9

- [ ] 5.4 通道自动选择与设置页
  - 状态：TODO
  - 这一步到底做什么：实现 Android 通道探测与自动选择（FCM → UnifiedPush → 提示保持连接），以及 iOS/Android 共用的“推送与通知”设置区：当前通道、服务端路由、最近投递结果、手动切换通道、发送测试推送；企业托管时路由只读。
  - 做完你能看到什么：用户能看懂自己用的是哪条通道、是否正常，并能一键测试。
  - 先依赖什么：4.1、5.1、5.2、5.3
  - 开始前先看：
    - `requirements.md` 需求 9、需求 10.2
    - `design.md` §3.3.5、§3.3.8、§4.2
  - 主要改哪里：
    - `apps/mobile/android/app/src/main/kotlin/com/botseat/android/PushChannelSelector.kt`（新）
    - `apps/mobile/lib/features/settings/`
    - `apps/mobile/lib/live/live_push_and_share_service.dart`
  - 这一步先不做什么：不在移动端提供服务端路由修改入口（路由由服务器管理员或企业管理员设置）。
  - 怎么算完成：
    1. 四种状态（`active`/`degraded`/`invalid`/`disabled_by_route`）都有对应展示
    2. 企业空间未下发路由时，Android 默认开启保持连接模式，iOS 显示“企业管理员尚未开启后台推送”
    3. 测试推送能显示投递结果
  - 怎么验证：
    - Flutter 组件测试 + 真机
  - 对应需求：`requirements.md` 需求 9、需求 10.2、10.3
  - 对应设计：`design.md` §3.3.5、§3.3.8、§4.2

---

## 阶段 6：企业空间、验收与收尾

- [ ] 6.1 企业路由接口说明与中继协议文档
  - 状态：TODO
  - 这一步到底做什么：编写供 Hub 仓库使用的 `/api/internal/enterprise/notification-route` 接口说明（含控制令牌鉴权方式）与版本化中继协议文档，使 Hub 可自行实现下发与企业自有中继，不依赖本仓库代码。
  - 做完你能看到什么：Hub 侧开发者只看文档就能对接。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 10
    - `design.md` §2.3.5、§3.3.1～§3.3.3、§3.3.7
    - `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
  - 主要改哪里：
    - `specs/014.1-移动端推送中继与多通道送达/docs/中继协议.md`（新）
  - 这一步先不做什么：不在本仓库编写或引用任何 Hub 私有代码。
  - 怎么算完成：
    1. 文档覆盖鉴权、字段、错误码、版本策略
  - 怎么验证：
    - 人工走查
  - 对应需求：`requirements.md` 需求 10.4
  - 对应设计：`design.md` §2.3.5、§3.3.7

- [ ] 6.2 端到端真机验收
  - 状态：TODO
  - 这一步到底做什么：在正式部署的官方中继上，完成 iPhone、带 GMS 的 Android、装 ntfy 的 Android、开启保持连接的国内 Android 四类设备的后台/锁屏提醒、点击直达、测试推送与抓包隐私检查，并记录结果。
  - 做完你能看到什么：有一份可复查的验收记录，证明四类设备都在 10 秒内收到提醒。
  - 先依赖什么：2.3、3.5、4.1、5.4、6.1
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §7.3、§7.4
  - 主要改哪里：
    - `specs/014.1-移动端推送中继与多通道送达/docs/验收记录.md`（新）
  - 这一步先不做什么：不扩展新通道。
  - 怎么算完成：
    1. 四类设备全部通过，未通过项写明原因与 `BLOCKED` 状态
    2. 中继日志与转发请求中无明文
  - 怎么验证：
    - 真机实测 + 抓包记录
  - 对应需求：`requirements.md` 需求 1～10、成功定义
  - 对应设计：`design.md` §7.3、§7.4

### 最终检查

- [ ] 6.3 最终检查点
  - 状态：TODO
  - 这一步到底做什么：确认需求、设计、任务、验证证据一一对应，并把 Spec 014 任务 5.2 中的推送部分标记为由本 Spec 承接。
  - 做完你能看到什么：Spec 014.1 可以交付，Spec 014 的推送遗留项有明确去向。
  - 先依赖什么：6.2
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`、`docs/`
  - 主要改哪里：
    - 当前 Spec 全部文件
    - `specs/014-Flutter跨平台移动端液态玻璃/tasks.md`（任务 5.2 状态说明）
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 每个任务都能追踪到需求与设计
    2. 风险、延期项（华为推送、Workers 移植）已记录
    3. 独立 Agent 复核通过
  - 怎么验证：
    - 按本清单逐项核对
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
