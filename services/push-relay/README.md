# BotSeat 官方推送中继（push-relay）

运行在 Cloudflare Workers 上的推送中继，把 BotSeat 服务端生成的**加密通知**转发给 Apple APNs / Google FCM。中继只看到密文、设备推送令牌、实例编号与来源 IP，看不到消息明文。协议与设计见 `specs/014.1-移动端推送中继与多通道送达/design.md` §2.3.7、§2.3.8、§3.3；Rust 侧协议镜像见 `crates/botseat-core/src/push/relay.rs`。

## 接口

| 方法与路径 | 说明 |
| --- | --- |
| `GET /v1/terms` | 协议版本、最低版本、中英文摘要、协议与隐私页面地址（按请求来源拼接） |
| `GET /terms`、`GET /privacy` | 中英文 HTML 页面，按 `Accept-Language` 选择语言，`?lang=zh\|en` 可覆盖 |
| `POST /v1/instances` | 注册实例，返回 `201 {instanceId, instanceToken}`；`412 terms_not_accepted`、`429 registration_rate_limited` |
| `POST /v1/push` | `Authorization: Bearer <instanceToken>`，返回 `{result, reason?, retryAfterSeconds?}`；`401 invalid_instance`、`403 instance_banned` |
| `GET /v1/health` | `{ok, apns, fcm, termsVersion, version}`，仅检查密钥是否存在且可解析，不访问上游 |

## 本地检查

```bash
cd services/push-relay
bun install --frozen-lockfile
bun run typecheck
bun run test
```

测试在 Workers 运行时（`@cloudflare/vitest-plugin`，即原 `@cloudflare/vitest-pool-workers` 的后继包）内运行，上游 APNs/FCM 用桩 `fetch` 模拟；测试用的 EC P-256 与 RSA 密钥每次运行临时生成，不落盘。

**真实的 APNs / FCM 投递只能在部署后验证**（任务 2.3）：`wrangler dev` 不提供 APNs 所需的边缘 HTTP/2 环境，本地无法与 Apple 真实联通。部署步骤见 Spec 014.1 任务 2.3，本文档不重复。

## 配置

`wrangler.jsonc` 不含 `account_id`，`workers_dev` 关闭，仅绑定自定义域名 `push.botseat.cc`。

| 名称 | 类型 | 说明 |
| --- | --- | --- |
| `RELAY_SECRET` | secret | 实例凭证 HMAC 密钥 |
| `APNS_KEY_P8`、`APNS_KEY_ID`、`APNS_TEAM_ID` | secret | APNs 提供方密钥（PKCS#8 PEM）、密钥 ID、团队 ID |
| `FCM_SERVICE_ACCOUNT_JSON` | secret | Firebase 服务账号 JSON |
| `TERMS_VERSION`、`MIN_TERMS_VERSION` | var | 当前协议版本、最低可接受版本（默认 1、1） |
| `BANNED_INSTANCES` | var | 逗号分隔的封禁实例 ID |
| `APNS_TOPICS` | var | APNs topic 白名单（`dev.botseat.mobile`） |
| `FCM_PROJECT_ID` | var | Firebase 项目 ID；留空时取服务账号中的 `project_id` |
| `REGISTER_LIMIT_PER_HOUR`、`PUSH_LIMIT_PER_MINUTE` | var | 注册（每来源 IP 每小时）与推送（每实例每分钟）限流，默认 20、600 |
| `TOKEN_CACHE` | Durable Object | 全局缓存 APNs JWT（50 分钟）与 FCM OAuth 令牌（到期前 5 分钟刷新） |
| `RATE_LIMITER` | Durable Object | 固定窗口计数器，免费方案可用，不依赖 Rate Limiting 绑定 |

密钥只经 `wrangler secret put <名称>` 注入，禁止写入仓库；本地调试复制 `.dev.vars.example` 为 `.dev.vars`（已被 git 忽略）。

## 隐私与日志

每次推送仅输出一行结构化日志：实例 ID 前 8 位、提供方、结果分类。日志、响应与错误中不得出现设备令牌、`enc` 密文或载荷，`wrangler.jsonc` 已关闭调用日志。协议正文位于 `src/terms/`，实质性修改必须同步提升 `TERMS_VERSION`，且需发布方自行完成法律审核后才可对外启用。
