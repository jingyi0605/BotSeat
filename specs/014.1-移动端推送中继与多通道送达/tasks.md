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

## 阶段 1：公共契约

- [x] 1.1 在 `botseat-core` 定义推送契约与加密信封
  - 状态：DONE
  - 这一步到底做什么：新增中继协议结构（含协议版本信息 `RelayTermsInfo`）、通道枚举 `PushProvider`、路由枚举 `PushRouteMode { LocalOnly, Relay, Direct }`、`SettingsNamespace::PushRoute`，以及 AES-256-GCM 信封的加密、解密与截断函数，并产出给 Swift / Kotlin / TypeScript 复用的测试向量。
  - 做完你能看到什么：服务端、中继、移动端有同一份协议与信封定义，Rust 单测能证明加解密、AAD 绑定和长度上限正确。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 3、需求 4、需求 11
    - `design.md` §3.1「核心组件」、§3.2.2「`push_route`」、§3.2.3「加密信封 v1」、§3.3.3「中继推送接口」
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
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2、3.5；需求 4.1；需求 11
  - 对应设计：`design.md` §3.1、§3.2.2、§3.2.3、§6.4

### 阶段检查

- [x] 1.2 阶段 1 检查
  - 状态：DONE
  - 这一步到底做什么：确认契约稳定、依赖分层正确（`botseat-core` 无网络/数据库依赖），再进入中继与服务端开发。
  - 做完你能看到什么：后续阶段可以并行开发中继、服务端与移动端。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. `cargo deny check` 与 workspace clippy 通过
    2. 协议字段与 `design.md` §3.3 一致
  - 怎么验证：
    - 人工走查 + `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 3、非功能需求 4
  - 对应设计：`design.md` §1.3、§3.1

---

## 阶段 2：官方推送中继（Cloudflare Worker）

- [x] 2.1 实现中继 Worker
  - 状态：DONE
  - 这一步到底做什么：新增 `services/push-relay/`（TypeScript + `wrangler`），实现 `GET /v1/terms`、`/terms`、`/privacy`、`POST /v1/instances`、`POST /v1/push`、`GET /v1/health`；含带协议版本的无状态实例凭证、`MIN_TERMS_VERSION` 门槛、封禁列表、来源地址与实例两级限流、APNs topic 白名单、4096 字节上限、上游结果映射；`TokenCache` Durable Object 缓存 APNs JWT（50 分钟）与 FCM OAuth 令牌（WebCrypto RS256 换取）；关闭子请求 URL 追踪，日志不含令牌与密文。`wrangler.jsonc` 不写 `account_id`，密钥只经 `wrangler secret` 注入。CI 增加中继的类型检查与单测。
  - 做完你能看到什么：用 Vitest（`@cloudflare/vitest-pool-workers`）和模拟上游，能完整跑通协议查询、注册、投递、失效令牌、限流、封禁、协议过期。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 11.4、非功能需求 1.2
    - `design.md` §2.3.7、§2.3.8、§3.2.4、§3.3.1～§3.3.4
    - `services/pi-model-bridge/`（现有 TypeScript 服务的目录与 CI 约定）
  - 主要改哪里：
    - `services/push-relay/`（新）
    - `.github/workflows/ci.yml`
  - 这一步先不做什么：不部署，不写真实域名与密钥；协议正文在 2.2 完成，本步只放占位页面。
  - 怎么算完成：
    1. 单测覆盖 `design.md` §7.1 中继部分全部条目
    2. 令牌缓存测试证明连续投递不会重复签名 APNs JWT
    3. 日志断言：输出中不出现设备令牌与 `enc` 字段
  - 怎么验证：
    - `cd services/push-relay && bun install && bun run typecheck && bun run test`
  - 对应需求：`requirements.md` 需求 1.1～1.5、需求 2、需求 11.4、非功能需求 1.2
  - 对应设计：`design.md` §2.3.7、§2.3.8、§3.2.4、§3.3.1～§3.3.4、§7.1

- [ ] 2.2 起草官方推送服务协议与隐私说明
  - 状态：IN_REVIEW
  - 这一步到底做什么：起草中英文《BotSeat 官方推送服务协议》与《隐私说明》（中继会接触的数据、不会接触的数据、Cloudflare/Apple/Google 第三方、免费且无可用性承诺、滥用封禁、可随时关闭与停止服务的通知方式），以及客户端开启弹窗使用的协议摘要；放入 Worker 的 `/terms`、`/privacy` 与 `GET /v1/terms`。
  - 做完你能看到什么：开启弹窗与网页都能看到一致的协议内容和版本号。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 11.1
    - `design.md` §2.3.2、§3.3.1
  - 主要改哪里：
    - `services/push-relay/src/terms/`
  - 这一步先不做什么：不做法律审核（由发布方自行完成，见 `requirements.md` Out of Scope）。
  - 怎么算完成：
    1. 摘要、完整协议、隐私说明中英文版本齐全，版本号为 1
    2. 发布方确认文本可以对外启用（未确认前任务保持 `IN_REVIEW`）
  - 怎么验证：
    - 人工走查 + 发布方确认
  - 对应需求：`requirements.md` 需求 11.1
  - 对应设计：`design.md` §2.3.2、§3.3.1、§8.1

- [ ] 2.3 部署到发布方域名并实测
  - 状态：IN_PROGRESS（2026-12-30 已用 `wrangler deploy` 部署到发布方 Cloudflare 账号，自定义域名 `push.botseat.cc` 生效；已写入 `RELAY_SECRET`、`APNS_KEY_P8`/`APNS_KEY_ID`/`APNS_TEAM_ID`（团队级、Sandbox & Production 的新 APNs 密钥）与 `FCM_SERVICE_ACCOUNT_JSON`（Firebase 项目 `botseat`，已登记 `com.botseat.android` 与 `com.botseat.android.debug`）；`/v1/health` 返回 `apns=true`、`fcm=true`，以伪造设备令牌冒烟测试 APNs 生产/开发环境均返回 `BadDeviceToken`、FCM 返回 `INVALID_ARGUMENT`，证明上游鉴权通过。待真机令牌完成真实送达验证）
  - 这一步到底做什么：在发布方 Cloudflare 账号上创建 Durable Object、注入密钥、把 Worker 绑定到自定义域名 `push.botseat.cc`，用真实 iPhone 与带 GMS 的 Android 各发一条测试推送；确认 §8.2 中限流绑定、Durable Object 免费额度两项待确认项；编写部署与密钥轮换说明。部署是对外操作，执行前需发布方确认。
  - 做完你能看到什么：`https://push.botseat.cc/v1/health` 返回 `apns`、`fcm` 均为 `true`，真机收到中继转发的提醒。
  - 先依赖什么：2.1、2.2
  - 开始前先看：
    - `requirements.md` 需求 1.5、1.6、非功能需求 3.3
    - `design.md` §3.2.4、§8.1、§8.2
  - 主要改哪里：
    - `services/push-relay/wrangler.jsonc`（只加非敏感配置，路由为 `push.botseat.cc`）
    - `specs/014.1-移动端推送中继与多通道送达/docs/中继部署说明.md`（新）
  - 这一步先不做什么：不把账号 ID、真实密钥、`google-services.json` 写进仓库。
  - 怎么算完成：
    1. 真实 APNs（`production` 与 `development` 各一次）与 FCM 投递成功；若 APNs 经 Worker 失败，任务置 `BLOCKED` 并记录上游响应
    2. `workers.dev` 地址已关闭，只保留自有域名
    3. 文档写清楚部署、轮换 APNs 密钥 / Firebase 服务账号 / `RELAY_SECRET`、升级协议版本、封禁实例的步骤及影响
  - 怎么验证：
    - 部署后执行健康检查与真机投递，记录结果
  - 对应需求：`requirements.md` 需求 1.1、1.5、1.6、非功能需求 3.3
  - 对应设计：`design.md` §3.2.4、§7.3、§8.1、§8.2

### 阶段检查

- [ ] 2.4 阶段 2 检查
  - 状态：TODO
  - 这一步到底做什么：确认中继可以独立运行、可观测、可轮换密钥、可升级协议版本。
  - 做完你能看到什么：服务端接入时有一个稳定的中继目标。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：`requirements.md` 需求 1、2、11；`design.md` §3.3
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. 中继单测通过，部署实测通过
    2. Cloudflare 仪表盘的请求与 CPU 时间处于免费方案限额内
  - 怎么验证：
    - 人工走查 + 部署实测
  - 对应需求：`requirements.md` 需求 1、需求 2、非功能需求 1.2、3.3
  - 对应设计：`design.md` §2.3.7、§2.3.8、§3.3.1～§3.3.4

---

## 阶段 3：服务端路由与投递通道

- [x] 3.1 数据库迁移与设备注册扩展
  - 状态：DONE（迁移 `0017_push_relay_channels.sql` 回填 `provider` 并以触发器兼容旧客户端；`push_route_integration` 覆盖四种通道登记、密钥长度错误与非 HTTPS 端点 `400`，`stage2`/`auth_integration` 旧注册路径回归通过）
  - 这一步到底做什么：新增迁移 `0017_push_relay_channels.sql`（`provider`、载荷密钥、WebPush 公钥、最近投递结果列，存量回填），扩展 `POST /api/notification-devices` 支持 `unifiedpush`、`local_stream` 与 `payloadKey`，并把请求中已有的 `provider` 字段持久化。
  - 做完你能看到什么：手机能以四种通道之一登记设备，密钥加密保存。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 3.1、需求 5.1、需求 7.1、需求 8.1
    - `design.md` §2.3.1、§3.2.1、§3.3.5
  - 主要改哪里：
    - `crates/botseat-db/migrations/0017_push_relay_channels.sql`（新）
    - `crates/botseat-server/src/notifications/routes.rs`
  - 这一步先不做什么：不改投递器。
  - 怎么算完成：
    1. 存量 `ios`/`android` 设备回填为 `apns`/`fcm`
    2. 非法组合、错误密钥长度、非 HTTPS 端点返回 `400 invalid_push_registration`
    3. 旧客户端（不带新字段）注册行为不变
  - 怎么验证：
    - `bash scripts/test-db.sh` 下的 PG17 集成测试
  - 对应需求：`requirements.md` 需求 3.1、5.1、7.1、8.1
  - 对应设计：`design.md` §2.3.1、§3.2.1、§3.3.5

- [x] 3.2 推送路由、协议同意、状态与测试推送接口
  - 状态：DONE（`push_route.rs`；`push_route_integration` 7/7 覆盖默认 `local_only`、缺失/错误协议版本 `409`、自定义中继免同意、关闭删除凭证、企业实例个人侧 `403 route_managed_by_enterprise`、Hub 内部接口与个人实例 `403 enterprise_only`；个人空间会话均为服务器所有者，`owner_required` 分支保留但无独立用例）
  - 这一步到底做什么：实现 `push_route` 设置读写：`GET /api/notification-route`（含 `canManage`、协议状态）、`GET /api/notification-route/official-terms`（代理中继 `GET /v1/terms`）、`PUT /api/notification-route`（仅服务器所有者；官方地址需 `acceptedTermsVersion`，否则 `409 terms_acceptance_required`；记录同意版本、时间、账号；关闭时删除实例凭证）、Hub 用 `GET|PUT|DELETE /api/internal/enterprise/notification-route`（控制令牌，官方地址同样需协议版本）、`POST /api/notification-devices/{installationId}/test`；默认 `local_only`；企业空间判定用 `state.config.is_enterprise()`；官方地址常量 `OFFICIAL_PUSH_RELAY_URL` 可被 `BOTSEAT_PUSH_RELAY_URL` 覆盖（覆盖后仍按官方推送服务要求同意协议，见 `design.md` §3.2.2）。
  - 做完你能看到什么：服务器所有者同意协议后路由变为 `relay`；关闭后回到 `local_only` 且凭证被删除；企业托管后个人侧修改被拒绝；客户端能读到路由与最近投递结果。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 4.1、4.4、需求 9.3、9.4、需求 10、需求 11
    - `design.md` §2.3.2、§2.3.6、§3.2.2、§3.3.6～§3.3.10
  - 主要改哪里：
    - `crates/botseat-server/src/notifications/routes.rs`
    - `crates/botseat-server/src/router.rs`
  - 这一步先不做什么：不实现 Hub 侧下发逻辑，不写客户端界面。
  - 怎么算完成：
    1. 未配置时 `GET` 返回 `mode = local_only`
    2. 未带或带错协议版本切换官方中继返回 `409`；非所有者返回 `403`；自定义地址与 `direct` 不要求协议版本
    3. 中继地址变更或关闭官方推送时清空实例凭证
    4. 企业托管时个人侧返回 `403 route_managed_by_enterprise`
  - 怎么验证：
    - PG17 集成测试（中继协议查询用本地模拟中继）
  - 对应需求：`requirements.md` 需求 4.1、4.4、需求 9.3、9.4、需求 10.1～10.3、需求 11.1～11.3、11.5、11.6
  - 对应设计：`design.md` §2.3.2、§2.3.6、§3.2.2、§3.3.6～§3.3.10

- [x] 3.3 投递器通道化与中继自动注册
  - 状态：DONE（枚举分派实现于 `dispatcher.rs`；`push_relay_integration` 4/4 覆盖 `local_only` 跳过厂商通道并投递本地通道、中继注册与密文投递及 401 重新注册、`terms_outdated` 暂停、UnifiedPush `410` 停用设备、Bot 消息生产者；`unifiedpush.rs` 状态映射单测）
  - 这一步到底做什么：补充 Bot 消息推送生产者（原代码缺失，见 `design.md` §2.1）；在 `botseat-worker::push` 的 `PushNotificationDispatcher::deliver_to_device` 中按 provider 枚举分派到中继、直连 APNs/FCM、UnifiedPush 与本地事件流（采用枚举分派而非 trait，见 `design.md` §3.1），新增 `RelayClient` 与 `UnifiedPushClient`；按 provider × 路由 × 协议状态选择通道；对已登记密钥的设备投递前加密信封（`relay`、`direct`、UnifiedPush 一致）；同意协议后首次投递或凭证缺失时注册实例；处理 `terms_outdated`（置 `termsOutdated`，之后 `apns`/`fcm` 按 `local_only` 跳过）；扩展 `mark_failed_retry` 支持 `retryAfterSeconds`；回写设备最近投递结果；`local_only` 路由下 `apns`/`fcm` 记录标记 `skipped`。
  - 做完你能看到什么：同一条提醒按设备通道走不同路径，偏好与防重推逻辑完全不变；默认部署没有任何对外推送请求。
  - 先依赖什么：2.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 2.1、需求 3.2、需求 4、需求 7.2、7.3、需求 8.2、需求 11.4
    - `design.md` §2.3.3～§2.3.5、§2.3.7、§3.1、§6.1、§6.3、§6.5
  - 主要改哪里：
    - `crates/botseat-worker/src/push/dispatcher.rs`
    - `crates/botseat-worker/src/push/relay.rs`（新）、`unifiedpush.rs`（新）
    - `crates/botseat-worker/src/runtime.rs`（装配）
    - `crates/botseat-db/src/repos/spec005_chat.rs`（Bot 消息推送生产者）
  - 这一步先不做什么：不新增华为等厂商通道；`ApnsClient`、`FcmClient` 保持原位不迁移。
  - 怎么算完成：
    1. 通道 × 路由 × 协议状态矩阵测试覆盖全部组合
    2. 中继凭证失效时自动重新注册一次
    3. 失效令牌与端点 `404/410` 停用设备
    4. `UnifiedPushClient` 对 `2xx`/`404`/`410`/`429`/`5xx` 的结果映射有单测
  - 怎么验证：
    - PG17 集成测试 + 本地模拟中继、模拟 UnifiedPush 端点
  - 对应需求：`requirements.md` 需求 2.1、需求 3.2、需求 4、需求 7.2、7.3、需求 8.2、需求 11.4、非功能需求 4.1
  - 对应设计：`design.md` §2.3.3～§2.3.5、§2.3.7、§6.1、§6.3、§6.5

- [x] 3.4 通知事件流接口
  - 状态：DONE（`/api/notification-stream` 复用 `sse_response`；`push_route_integration` 覆盖按设备过滤、游标补齐与 `/api/events/poll` 私有可见性，`stream.rs` 过滤单测）
  - 这一步到底做什么：实现 `GET /api/notification-stream`，复用现有事件流的游标与鉴权，只下发发给指定设备的 `notification.deliver` 事件并带心跳；把 `notification.deliver` 加入 `visible_to` 受限主题，使 `/api/events` 与 `/api/events/poll` 只对所属用户可见。
  - 做完你能看到什么：保持连接模式的前台服务能只订阅自己的提醒并按游标补齐。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 8.2、8.3
    - `design.md` §2.3.5、§3.3.11
    - `crates/botseat-server/src/events/stream.rs`
  - 主要改哪里：
    - `crates/botseat-server/src/events/stream.rs`
    - `crates/botseat-server/src/router.rs`
  - 这一步先不做什么：不改现有 `/api/events` 的其他行为。
  - 怎么算完成：
    1. 其他设备与其他主题的事件不会下发；其他用户经 `/api/events`、`/api/events/poll` 看不到 `notification.deliver`
    2. 断线后带游标重连能补齐期间事件
  - 怎么验证：
    - PG17 集成测试
  - 对应需求：`requirements.md` 需求 8.2、8.3
  - 对应设计：`design.md` §2.3.5、§3.3.11

### 阶段检查

- [x] 3.5 阶段 3 检查
  - 状态：DONE（PG17 集成测试通过；`local_only` 下模拟中继零请求、`relay` 下模拟中继与 UnifiedPush 端点仅收到可解密密文（测试内断言）；`cargo clippy --workspace --all-targets -D warnings` 通过。`push_integration::startup_recovery_interrupts_orphaned_running_runs_without_live_lease` 在 origin/main 上同样失败，与本 Spec 无关）
  - 这一步到底做什么：确认服务端在 `local_only` 与 `relay` 两种路由下，经本地模拟中继、模拟 UnifiedPush、事件流三条路径都能端到端走通。
  - 做完你能看到什么：移动端可以开始真机联调。
  - 先依赖什么：3.1～3.4
  - 开始前先看：`requirements.md` 需求 3、4、7、8、11；`design.md` §2.3、§6
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. PG17 集成测试全部通过
    2. `local_only` 下抓包确认无对外推送请求；`relay` 下抓取中继与 UnifiedPush 请求确认只有密文
  - 怎么验证：
    - `bash scripts/test-db.sh`、`cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 3、4、7、8、11、非功能需求 3
  - 对应设计：`design.md` §2.3、§6.1、§6.2

---

## 阶段 4：iOS

- [ ] 4.1 iOS 载荷密钥、注册、扩展解密与仅本地模式
  - 状态：IN_REVIEW（移动端代码已实现并本地验证：Swift 信封解密对共享测试向量 2/2 通过、NSE target 模拟器构建通过、`flutter analyze`/`flutter test` 全绿；`flutter build ios` 与 RunnerTests 因本机 Flutter native-assets 钩子在 Xcode 27 下失败未能整包构建；待真机 + APNs 凭据验证锁屏解密、点击直达、Release `production` 环境）
  - 这一步到底做什么：`PushBridge` 生成并保存载荷密钥到共享钥匙串（`kSecAttrAccessibleAfterFirstUnlock`），注册时上报密钥（无论路由为何都登记 APNs 令牌）；Notification Service Extension 增加钥匙串共享权限，用 CryptoKit 解密并改写标题、正文、线程与跳转信息，超时或失败展示通用文案；Release 构建使用 `production` APNs 环境；`local_only` 路由下 App 在前台时以应用内方式提醒。
  - 做完你能看到什么：开启官方推送后，iPhone 锁屏显示 Bot 名称和消息摘要，点击直达会话；未开启时前台仍有提醒。
  - 先依赖什么：1.1、3.3
  - 开始前先看：
    - `requirements.md` 需求 3.3、3.4、需求 5
    - `design.md` §2.3.1、§3.2.3、§3.3.3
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
  - 对应设计：`design.md` §2.3.1、§3.2.3、§6.4

---

## 阶段 5：Android

- [ ] 5.1 Android FCM 客户端
  - 状态：IN_REVIEW（`PushMessagingService`、密钥存储与解密展示已实现；Kotlin 单测对共享测试向量通过，无 `google-services.json` 时 `build-android-apk.sh` 构建成功；待发布方提供 Firebase 项目与 `BOTSEAT_GOOGLE_SERVICES_JSON` 后用真机验证 FCM 令牌与消息）
  - 这一步到底做什么：接入 Firebase Messaging，新增 `PushMessagingService` 处理令牌刷新与高优先级数据消息解密展示；`google-services.json` 只在构建时由 `scripts/mobile/build-android-apk.sh` 注入（文件不存在时构建照常成功、FCM 通道不可用）；载荷密钥经 `KeystoreBridge` 加密保存。
  - 做完你能看到什么：服务端开启官方推送后，带 Google 服务的手机在 App 被划掉后仍能收到解密后的提醒。
  - 先依赖什么：1.1、3.3
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.2、§3.3.3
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
  - 对应设计：`design.md` §2.2、§3.3.3、§6.4

- [ ] 5.2 Android UnifiedPush 客户端
  - 状态：IN_REVIEW（接入 UnifiedPush connector 3.3.6，端点登记/变更/取消、解密展示、无分发器引导已实现；服务端当前发送明文 JSON 信封，连接库会自动解密 RFC 8291 密文，故不上报 webpush 公钥；待真机 + ntfy 验证）
  - 这一步到底做什么：接入 UnifiedPush 原生连接库，实现端点登记、端点变更、取消注册与消息解密展示；根据连接库要求决定是否上报 RFC 8291 公钥（见 `design.md` §8.2）；未安装分发器时提示安装方式并可改用保持连接。
  - 做完你能看到什么：用户手动选择 UnifiedPush 后，装了 ntfy 的无 Google 服务手机能收到提醒（不依赖服务端是否开启官方推送）。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §2.3.4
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
  - 对应设计：`design.md` §2.3.4

- [ ] 5.3 Android 保持连接前台服务
  - 状态：IN_REVIEW（`MessageSyncForegroundService`（specialUse）、原生 SSE、1s→30s 退避、游标持久化、`BootReceiver`、首次开启引导已实现，退避/SSE 解析有 Kotlin 单测；原生后台所需会话令牌与空间请求头已通过 FFI `native_push_credentials` 提供；待真机验证）
  - 这一步到底做什么：新增 `specialUse` 类型的 `MessageSyncForegroundService`（声明 `FOREGROUND_SERVICE_SPECIAL_USE` 与子类型属性），用原生 Kotlin 订阅 `/api/notification-stream` 并展示本地通知；断线退避重连与游标持久化；`BOOT_COMPLETED` 自动恢复；首次开启时引导通知权限、忽略电池优化与机型自启动设置。
  - 做完你能看到什么：默认 `local_only` 的自托管服务器下，国内无 Google 服务的手机锁屏 30 分钟后仍能收到提醒，重启后自动恢复。
  - 先依赖什么：3.4
  - 开始前先看：
    - `requirements.md` 需求 8
    - `design.md` §2.3.5、§3.3.11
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
  - 对应设计：`design.md` §2.3.5、§3.3.11

- [ ] 5.4 通道自动选择与移动端推送设置
  - 状态：IN_REVIEW（通道自动选择、回到前台重选并提示、“推送与通知”设置区、手动切换、测试推送、企业只读提示已实现，状态映射与设置区有 Flutter 单测；待真机与服务端联调）
  - 这一步到底做什么：实现 Android 通道探测与自动选择（路由为 `relay`/`direct` 且有 GMS → FCM；否则保持连接；UnifiedPush 仅手动），路由变化后在启动或回到前台时重新选择并提示；iOS/Android 共用的“推送与通知”设置区：当前通道、服务端路由、最近投递结果、手动切换通道、发送测试推送；企业托管时路由只读。
  - 做完你能看到什么：用户能看懂自己用的是哪条通道、是否正常，并能一键测试。
  - 先依赖什么：4.1、5.1、5.2、5.3
  - 开始前先看：
    - `requirements.md` 需求 5.4、需求 9、需求 10.2、10.3
    - `design.md` §3.3.6、§3.3.10、§4.2
  - 主要改哪里：
    - `apps/mobile/android/app/src/main/kotlin/com/botseat/android/PushChannelSelector.kt`（新）
    - `apps/mobile/lib/features/settings/`
    - `apps/mobile/lib/live/live_push_and_share_service.dart`
  - 这一步先不做什么：官方推送开启流程在 6.1 实现。
  - 怎么算完成：
    1. 五种状态（`unregistered`/`active`/`degraded`/`invalid`/`local_only_route`）都有对应展示
    2. `local_only` 路由下 iOS 显示“服务器未开启后台推送”（企业空间显示“企业管理员尚未开启后台推送”），Android 默认开启保持连接模式
    3. 测试推送能显示投递结果
  - 怎么验证：
    - Flutter 组件测试 + 真机
  - 对应需求：`requirements.md` 需求 5.4、需求 9、需求 10.2、10.3
  - 对应设计：`design.md` §3.3.6、§3.3.10、§4.2

---

## 阶段 6：官方推送开启、企业空间、验收与收尾

- [ ] 6.1 官方推送服务开启与协议同意界面
  - 状态：IN_PROGRESS（按 2026-12-30 用户决定仅在移动端提供入口：`push_settings_section.dart` 已按 §2.3.2a 重构为“推送方式”单选 + 所选方式设置组，选择官方推送时立即弹出协议、同意后直接进入已开启状态、取消退回原选项，`direct` 与协议过期均按本地推送处理，Flutter 单测 15 项通过，已在 Android 真机确认布局，待真实送达验证；桌面端移除推送路由行，原生桌面通知固定开启且仅窗口失焦时提醒，测试按钮改为“测试”）
  - 这一步到底做什么：在移动端“推送与通知”中，为服务器所有者（`canManage = true`）提供“开启 BotSeat 官方推送服务”入口：读取 `GET /api/notification-route/official-terms`，展示协议摘要与完整协议、隐私说明链接，勾选同意后提交 `PUT /api/notification-route`；已开启时显示同意版本与时间并可关闭；`termsOutdated` 时提示重新同意；普通成员与企业员工只读展示。
  - 做完你能看到什么：服务器所有者能从手机一步开启或关闭官方推送服务，开启前必须看到并同意协议。
  - 先依赖什么：2.2、3.2、5.4
  - 开始前先看：
    - `requirements.md` 需求 5.4、需求 10.2、需求 11
    - `design.md` §2.3.2、§3.3.6～§3.3.8、§4.2
    - `apps/desktop/src/app/showcase/ComponentsTab.tsx`（组件参考）
  - 主要改哪里：
    - `apps/desktop/src/features/settings/GeneralSection.tsx`
    - `apps/mobile/lib/features/settings/`
  - 这一步先不做什么：不提供在客户端修改自定义中继地址或 `direct` 的入口（运维经服务端配置）。
  - 怎么算完成：
    1. 未勾选同意时无法提交；提交后路由显示为 `relay`、版本与时间正确
    2. 关闭后路由回到 `local_only`
    3. 非所有者、企业员工看不到开启入口
  - 怎么验证：
    - 前端单测 + 执行 `sync-preview.sh` 后在主目录常驻的 `8985`/`5175` 上实机检查；移动端真机检查
  - 对应需求：`requirements.md` 需求 5.4、需求 10.2、需求 11.1～11.5
  - 对应设计：`design.md` §2.3.2、§2.3.2a、§3.3.6～§3.3.8、§4.2

- [ ] 6.2 企业路由接口说明与中继协议文档
  - 状态：IN_REVIEW（文档已完成，覆盖鉴权、字段、错误码、协议版本策略与自部署步骤，并注明自建中继只能推送企业自行构建的客户端；部署步骤待任务 2.3 实际部署后核对）
  - 这一步到底做什么：编写供 Hub 仓库使用的 `/api/internal/enterprise/notification-route` 接口说明（含控制令牌鉴权方式、管理员协议同意版本字段）与版本化中继协议文档，并说明企业如何把同一个中继 Worker 部署到自己的 Cloudflare 账号，使 Hub 不依赖本仓库代码即可对接。
  - 做完你能看到什么：Hub 侧开发者只看文档就能对接。
  - 先依赖什么：3.2、2.3
  - 开始前先看：
    - `requirements.md` 需求 10
    - `design.md` §2.3.6、§3.3.1～§3.3.4、§3.3.9
    - `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
  - 主要改哪里：
    - `specs/014.1-移动端推送中继与多通道送达/docs/20261230-中继协议与企业推送路由接口说明.md`（新）
  - 这一步先不做什么：不在本仓库编写或引用任何 Hub 私有代码。
  - 怎么算完成：
    1. 文档覆盖鉴权、字段、错误码、协议版本策略、自部署步骤
  - 怎么验证：
    - 人工走查
  - 对应需求：`requirements.md` 需求 10.1、10.4
  - 对应设计：`design.md` §2.3.6、§3.3.9

- [ ] 6.3 端到端真机验收
  - 状态：TODO
  - 这一步到底做什么：先在默认 `local_only` 下验证无对外推送请求、Android 保持连接与 UnifiedPush 可用、iOS 前台提醒；再由服务器所有者同意协议开启官方推送，完成 iPhone、带 GMS 的 Android 的后台/锁屏提醒、点击直达、测试推送；最后关闭官方推送并确认不再请求中继；全程抓包检查隐私，记录结果。
  - 做完你能看到什么：有一份可复查的验收记录，证明各类设备在对应路由下都在 10 秒内收到提醒。
  - 先依赖什么：2.4、3.5、4.1、5.4、6.1、6.2
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §7.3、§7.4
  - 主要改哪里：
    - `specs/014.1-移动端推送中继与多通道送达/docs/验收记录.md`（新）
  - 这一步先不做什么：不扩展新通道。
  - 怎么算完成：
    1. 各项全部通过，未通过项写明原因与 `BLOCKED` 状态
    2. 中继日志与转发请求中无明文；`local_only` 期间无对外推送请求
  - 怎么验证：
    - 真机实测 + 抓包记录
  - 对应需求：`requirements.md` 需求 1～11、成功定义
  - 对应设计：`design.md` §7.3、§7.4

### 最终检查

- [ ] 6.4 最终检查点
  - 状态：TODO
  - 这一步到底做什么：确认需求、设计、任务、验证证据一一对应，并把 Spec 014 任务 5.2 中的推送部分标记为由本 Spec 承接。
  - 做完你能看到什么：Spec 014.1 可以交付，Spec 014 的推送遗留项有明确去向。
  - 先依赖什么：6.3
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`、`docs/`
  - 主要改哪里：
    - 当前 Spec 全部文件
    - `specs/014-Flutter跨平台移动端液态玻璃/tasks.md`（任务 5.2 状态说明）
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 每个任务都能追踪到需求与设计
    2. 风险、延期项（华为推送、协议法律审核）已记录
    3. 独立 Agent 复核通过
  - 怎么验证：
    - 按本清单逐项核对
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
