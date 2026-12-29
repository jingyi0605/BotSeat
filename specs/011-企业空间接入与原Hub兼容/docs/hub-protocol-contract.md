# 补充文档：BotSeat ↔ 新代 BotSeat Hub 双向协议契约

> 状态：IN_REVIEW（2026-12-22 收敛为唯一标准单前缀协议）  
> **2026-12-22 变更说明**：`FP-097`（原旧版 OutcomeGo Hub 的 `OUTCOMEGO_*` / `x-outcomego-*` 双前缀、双发档位 `BOTSEAT_HUB_COMPAT_PROFILE`、`native → pi` 映射与旧 TS 跨代交接）已正式取消免实现；本文档仅定义 BotSeat Rust `worker` 与新代 BotSeat Hub 之间的唯一标准单前缀契约。

---

## 1. 标准单前缀环境变量契约（`FP-077`）

解析铁律：仅识别标准 `BOTSEAT_*` 与 `DATABASE_URL`，严禁隐式回退其他前缀；严禁在任何日志或错误响应中打印令牌或私钥值。

| 语义 | 标准变量 | 默认值 / 约束 |
| --- | --- | --- |
| 实例运行类型（唯一空间判定源） | `BOTSEAT_SERVER_KIND` | `personal`；企业员工实例为 `enterprise_employee_instance`（企业模式缺有效外部 `DATABASE_URL` 时 PID 1 在 `initdb` 前 Fail-Closed 终止） |
| 数据库托管模式 | `BOTSEAT_DB_MODE` | 个人默认 `embedded`；企业模式强制外部 PG17（0 内嵌 PG17，0 `pi-model-bridge`），`sqlx` 迁移统一由 `botseat-daemon` 执行 |
| Hub 根地址 | `BOTSEAT_HUB_URL` | 仅企业模式生效，去尾部 `/`，限 `http://` 或 `https://` |
| 企业 ID | `BOTSEAT_ENTERPRISE_ID` | 仅企业模式生效 |
| 企业展示名 | `BOTSEAT_ENTERPRISE_NAME` | 仅企业模式生效 |
| 员工实例 ID | `BOTSEAT_INSTANCE_ID` | 仅企业模式生效 |
| Hub 实例内部令牌 | `BOTSEAT_HUB_INSTANCE_TOKEN` | 敏感机密，严禁打日志；仅用于 `x-hub-internal-token` |
| Hub Ed25519 公钥 PEM | `BOTSEAT_HUB_PUBLIC_KEY_PEM` | 支持字面 `\n` 自动转换行；未配置时动态拉取 Hub 公钥端点 |
| 绑定的企业所有者 ID | `BOTSEAT_ENTERPRISE_OWNER_USER_ID` | 企业模式默认所有者基线（亦作为 `stage-import` 目标所有者权威校验来源之一） |
| 内部控制面令牌 | `BOTSEAT_CONTROL_TOKEN` | 保护 `/api/internal/*`，恒定时间比对 |
| 公开展示地址 | `BOTSEAT_PUBLIC_URL` | 可选展示覆盖地址 |
| 插件策略缓存 TTL | `BOTSEAT_ENTERPRISE_PLUGIN_POLICY_TTL_MS` | 默认 `30000`，裁剪区间 `[5000, 60000]` |
| 企业敏感词扩展 | `BOTSEAT_ENTERPRISE_SENSITIVE_TERMS` | 逗号分隔，词长 `>= 2` |

---

## 2. Ed25519 反向代理验签、请求头规范与 Shadow Session（`FP-077`）

### 2.1 入站与出站标准请求头及认证分离规范

> **认证职责硬分离铁律**：用户态鉴权（`Authorization: Bearer <user_token>` 或经 Ed25519 验签的 `x-botseat-hub-*` 代理上下文）与实例级内部通信鉴权（`x-hub-internal-token` / `BOTSEAT_CONTROL_TOKEN`）严格分离、禁止互换复用。

| 用途 | 标准请求头 | 校验规则 |
| --- | --- | --- |
| 代理身份上下文（Base64URL JSON） | `x-botseat-hub-context` | 个人模式彻底忽略；企业模式须与 `x-botseat-hub-signature` 成对提供，残缺返 `401` |
| Ed25519 签名（Base64URL） | `x-botseat-hub-signature` | 对 `x-botseat-hub-context` 字节验签，非法返 `401` |
| 签名密钥标识 | `x-botseat-hub-key-id` | 匹配公钥端点 `keys[]` 实现平滑轮转 |
| 客户端强制能力声明 | `x-botseat-client-capabilities` | 逗号分隔，按 `EnterpriseRuntimePolicy` 生效并集校验，缺项返 `426 enterprise_capability_missing` |
| 企业 ID 辅助头 | `x-botseat-enterprise-id` | 若存在须等于签名上下文 `enterpriseId`，冲突返 `400 hub_enterprise_header_mismatch` |
| 成员 ID 辅助头 | `x-botseat-member-id` | 若存在须等于签名上下文 `memberId`，冲突返 `400 hub_member_header_mismatch` |
| 所有权纪元头 | `x-botseat-ownership-epoch` | 正整数；不匹配当前 `bots.ownership_epoch` 返 `409 ownership_epoch_stale` |
| 用户态认证头（仅用户/成员） | `Authorization: Bearer <user_token>` | 仅用于用户会话/成员态鉴权 |
| 实例内部调用令牌（仅实例 ↔ Hub） | `x-hub-internal-token` | 仅用于员工实例调用 Hub 内部接口 |
| 出站模型网关头 | `x-hub-execution-lease`、`x-botseat-capability-slot`、`x-botseat-invocation-id` | 仅发送规范单前缀头 |

### 2.2 公钥拉取与 Ed25519 验签规则

1. **公钥获取端点**：`GET {hubUrl}/api/v1/internal/signing-public-key`（超时 `5s`，附 `x-hub-internal-token`）。
2. **响应结构**：支持 `{ keyId, publicKeyPem }` 与 `{ keys: [{ keyId, publicKeyPem }] }`；按 `keyId` 缓存 **5 分钟**，遇未知 `keyId` 触发刷新轮转。
3. **签名上下文 JSON 必填字段**：`enterpriseId`、`memberId`、`sessionId`、`issuedAt`（RFC 3339 时间戳），可选 `authVersion`、`memberType`、`traceId`。
4. **时钟偏移窗口**：`|now - issuedAt| <= 300s`（±5 分钟），超时返 `401`。
5. **Shadow Session 同步**：命中 `(memberId, sessionId)` 5 分钟 TTL 内存缓存零写库；未命中则 Single-Flight 幂等 upsert `01 users`（`is_shadow = true`）与 `02 sessions`（`source = 'hub_shadow'`，24 字节 CSPRNG 令牌哈希，失败返 `500 internal_crypto_error`）。

### 2.3 强制能力清单及 `SpacePartitionKey`

- **`MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES`（基线）**：`space_isolation_v1`、`hide_model_settings_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1`
- **受限过期/退出态附加强制能力**：当运行时 `EnterpriseRuntimePolicy.policyState` 为 `restricted_expired` 或 `exiting` 时，强制追加 `enterprise_exit_notice_v1`。
- **生效强制客户端能力集**：`baseline ∪ (restricted_expired|exiting ? { enterprise_exit_notice_v1 } : ∅) ∪ hubDynamicMandatoryCapabilities`。
- **分区键公式**：
  - 个人：`personal|<lowercase_origin>|__personal__|<userId_or___local__>`
  - 企业：`enterprise|<lowercase_origin>|<enterpriseId>|<userId>`
  - 禁止 URL 内嵌凭据及 `|` / `\r` / `\n` / `\0`，摘要为 UTF-8 字节的 64 位小写 SHA-256。

---

## 3. 企业模型治理与网关协议（`FP-078`）

- **16 个受控能力槽**：`chat`、`planning`、`review`、`background`、`compression`、`automation`、`image_gen`、`image_edit`、`realtime_stt`、`realtime_tts`、`voice_narration`、`transcription`、`plugin`、`template_import`、`acp`、`cli`。
- **双向接口**：`GET /api/v1/models/workspace-policy`、`POST /api/v1/models/authorize-invocation`（如实上报 `runtimeEngine = "native" | "acp"`）、`POST {gatewayUrl}/v1/{chat/completions,audio/transcriptions,images/*,web/*}`、`POST /api/v1/models/usage-reports`、`GET /api/v1/me/token-usage`；员工端 `GET /api/workspace/model-policy`、`GET /api/workspace/token-usage`（8 字段白名单）、`GET /api/workspace/token-usage/details`（企业模式返 `403 enterprise_model_managed_by_hub`）、`GET /api/internal/workspace/token-usage`、`POST /api/v0/runs/:id/verification`。

---

## 4. 跨员工协作、委派与出站脱敏协议（`FP-079`）

| 方向 | 端点路径 | 说明 |
| --- | --- | --- |
| BotSeat → Hub | `GET /api/v1/collab/directory` | 响应逐条清洗，强制 `controllableBot = false`，`guest` 强制 `delegatable = false` |
| BotSeat → Hub | `GET /api/v1/collab/channels`、`GET/POST /api/v1/collab/channels/:id/messages` | 按 `afterSequence` 增量同步与发消息（绝不建本地 `channel_rounds`） |
| BotSeat → Hub | `POST /api/v1/collab/delegations`、`POST /api/v1/collab/delegations/:id/{decision,forward,progress,deliver,acceptance}` | 缺 `delegationId` 返 `502`；决策/验收前置本地状态机校验与乐观锁 |
| BotSeat → Hub | `GET /api/v1/collab/auto-accept-policy`、`PUT /api/v1/collab/auto-accept-rules` | 校验低风险自动接单策略并同步规则 |
| BotSeat → Hub | `PUT/GET /api/v1/collab/handover-manifests/:outcomeRef` | 同步/拉取离职最小交接清单 |
| BotSeat → Hub | `POST /api/v1/collab/revocations/abort-ack` | 回传撤权中止回执（失败入 outbox 持久重试） |
| Hub → BotSeat | `POST /api/internal/enterprise/collab/{events,revocations}` | 落 `82 enterprise_collab_events` 按 `(direction, enterprise_id, dedupe_key)` 去重；支持 `delegation.received` 及跨实例委派生命周期回推事件（`delegation.accepted`/`narrowed`/`rejected`/`declined`/`progress`/`paused_policy`/`delivered`/`verified_accepted`/`completed`/`rework_requested`/`rework`/`cancelled`/`revoked`/`forwarded`），自动同步本地 `80 enterprise_delegations` 状态与乐观锁版本（终态拒绝回退并记 `late_receipt`） |
| Client → BotSeat | `/api/enterprise/collab/*` | 个人模式恒返 `403 enterprise_collab_disabled`；出站必经 `OutboundCollabSanitizer`（违规返 `400 outbound_privacy_violation`） |

---

## 5. 两阶段离职交接与启动对账协议（`FP-080`）

- **Hub → BotSeat 10 个内部端点（`POST /api/internal/handover/*`，`BOTSEAT_CONTROL_TOKEN` 鉴权）**：
  `/freeze`、`/unfreeze`、`/export`、`/rollback-export`、`/stage-import`（须外部显式 `expectedTargetOwnerUserId` 或配置 `BOTSEAT_ENTERPRISE_OWNER_USER_ID`，绝不从 bundle 自证）、`/cleanup-staged`、`/activate`（强验 `committed` 回执）、`/reconcile-timeout`、`/finalize-source-cleanup`（标 `transferred`、移出原群 `channel_members` 并释放群任务、写 `31 retired_agents` 墓碑）、`/reconcile-ownership`。
- **BotSeat → Hub 3 个权威端点（`x-hub-internal-token` 鉴权）**：
  - `POST /api/v1/internal/handovers/bots/register`：创建企业 Bot（含模板导入）统一调用，4xx 回滚删除本地 Bot，5xx/断网入 outbox 重试；
  - `POST /api/v1/internal/handovers/reconcile-ownership`：`botseat-daemon` 启动开放后台消费前有界退避重试调用，耗尽失败进入 Fail-Closed（`paused_unverified` + 阻断后台消费 + `authority_unverified`）；
  - `GET /api/v1/internal/handovers/:id/authority`：超时激活收敛查询。

---

## 6. 模板、企业技能、知识文件与策略指令协议（`FP-081`）

- **员工端端点**：`/api/enterprise/templates/{permissions,assets,submissions/mine,catalog,catalog/:id,export-preview,submissions,knowledge-files,knowledge-files/:id/download,:id/import-bot,:id/instantiate-outcome,directives/pull,provenance*}`、`/api/enterprise/skills/{catalog,:assetId/install,sync-policy}`。
- **Hub 内部推送**：`POST /api/internal/templates/directives`（支持下发资产策略、插件撤权以及运行时 `policyState` / `mandatoryClientCapabilities` 更新；遇未识别 `enforcement = "mandatory"` 立即 Fail-Closed 暂停关联实体）。

---

## 7. 企业版插件中心与内网 HTTP-MCP 协议（`FP-082`）

- **BotSeat → Hub**：`POST /api/v1/internal/app-plugins/catalog-sync`（启动异步元数据上报）、`GET /api/v1/app-plugins/policy`（30s TTL + Single-Flight，异常立删缓存返 `unavailable`）、`POST /api/v1/app-plugins/:pluginKey/install-check`（无缓存实时校验）、`GET {packageDownloadPath}`（Pathway 3 `.zip` 强验 SHA-256 与防路径穿越）。
- **员工端端点**：`GET /api/plugins/{catalog,installed}`、`POST /api/plugins/:key/install`、`DELETE /api/plugins/:key`（恒允许 `canUninstall = true`）、`POST /api/plugins/:key/connections`、`DELETE /api/plugins/connections/:id`、`POST /api/plugins/:key/invoke`（Pathway 4 内网 HTTP-MCP 执行真实 JSON-RPC；未挂载执行宿主的非 MCP 插件返 `501 plugin_runtime_unavailable` 并记 `failed`）、`POST /api/plugins/{custom-mcp,sources}`（默认拦截 `403`）。

---

## 8. 执行环境内部控制面与员工云电脑视图（`FP-077` / `Spec 007` 协同）

- **Hub → BotSeat**：`GET /api/internal/execution-environments`、`POST /api/internal/execution-environments/{sync,drain-switch,freeze-reclaim,freeze-employee,callback-verify}`、`PATCH|POST /api/internal/execution-environments/host-machine-policy`。
- **BotSeat → Hub**：`GET /api/enterprise/me/computers` 与 `GET /api/enterprise/me/computers/:id` 代理至 Hub `/api/v1/me/computers/*`。
