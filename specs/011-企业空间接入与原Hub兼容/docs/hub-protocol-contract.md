# 补充文档：BotSeat ↔ Hub 双向协议契约与 H1–H3 演进验收矩阵

> 状态：Ready for Review  
> 关联规格：`Spec 011`（`requirements.md`、`design.md`、`tasks.md`）  
> 适用范围：定义 Rust `worker` 容器与 BotSeat Hub（含原 OutcomeGo Hub）之间 100% 向前兼容的环境变量、HTTP 请求头、Ed25519 验签、双向端点、脱敏载荷、错误码映射及 H1–H3 跨仓联调验收标准。

---

## 1. 双前缀环境变量兼容映射表（`FP-097`）

解析铁律：**永远优先读取标准 `BOTSEAT_*`；仅当标准变量未设置或全为空白时，回退读取历史 `OUTCOMEGO_*`**。进程生命周期内首次命中任意旧前缀变量时，仅打印 1 条脱敏 `WARN` 日志（只输出变量名，**严禁输出任何变量值**）。

| 语义 | 标准变量（优先） | 历史兼容变量（回退） | 默认值 / 约束 |
| --- | --- | --- | --- |
| 实例运行类型（**唯一空间判定源**） | `BOTSEAT_SERVER_KIND` | `OUTCOMEGO_SERVER_KIND` | `personal`；企业员工实例为 `enterprise_employee_instance`（不引入额外空间模式环境变量；企业模式若缺外部 `DATABASE_URL`，PID 1 在 `initdb` 前 Fail-Closed 终止） |
| 数据库托管模式 | `BOTSEAT_DB_MODE` | `OUTCOMEGO_DB_MODE` | 个人默认 `embedded`；企业模式强制外部 PG17（0 内嵌 PG17），`sqlx` 迁移统一由 `botseat-daemon` 执行 |
| Hub 根地址 | `BOTSEAT_HUB_URL` | `OUTCOMEGO_HUB_URL` | 仅企业模式生效，去尾部 `/`，限 `http://` 或 `https://` |
| 企业 ID | `BOTSEAT_ENTERPRISE_ID` | `OUTCOMEGO_ENTERPRISE_ID` | 仅企业模式生效 |
| 企业展示名 | `BOTSEAT_ENTERPRISE_NAME` | `OUTCOMEGO_ENTERPRISE_NAME` | 仅企业模式生效 |
| 员工实例 ID | `BOTSEAT_INSTANCE_ID` | `OUTCOMEGO_INSTANCE_ID` | 仅企业模式生效 |
| Hub 实例内部令牌 | `BOTSEAT_HUB_INSTANCE_TOKEN` | `OUTCOMEGO_HUB_INSTANCE_TOKEN` | 敏感机密，严禁打日志；仅用于 `x-hub-internal-token` |
| Hub Ed25519 公钥 PEM | `BOTSEAT_HUB_PUBLIC_KEY_PEM` | `OUTCOMEGO_HUB_PUBLIC_KEY_PEM` | 支持字面 `\n` 自动转换行；未配置时动态拉取 Hub 公钥端点 |
| 绑定的企业所有者 ID | `BOTSEAT_ENTERPRISE_OWNER_USER_ID` | `OUTCOMEGO_ENTERPRISE_OWNER_USER_ID` | 企业模式默认所有者基线 |
| 内部控制面令牌 | `BOTSEAT_CONTROL_TOKEN` | `OUTCOMEGO_CONTROL_TOKEN` | 保护 `/api/internal/*`，恒定时间比对 |
| 公开展示地址 | `BOTSEAT_PUBLIC_URL` | `OUTCOMEGO_PUBLIC_URL` | 未配置时企业回退 `hubUrl`，个人回退 `http://127.0.0.1:<port>` |
| 插件策略缓存 TTL | `BOTSEAT_ENTERPRISE_PLUGIN_POLICY_TTL_MS` | `OUTCOMEGO_ENTERPRISE_PLUGIN_POLICY_TTL_MS` | 默认 `30000`，裁剪区间 `[5000, 60000]` |
| 企业敏感词扩展 | `BOTSEAT_ENTERPRISE_SENSITIVE_TERMS` | `OUTCOMEGO_ENTERPRISE_SENSITIVE_TERMS` | 逗号分隔，词长 `>= 2` |
| Hub 出站头兼容档位 | `BOTSEAT_HUB_COMPAT_PROFILE` | — | **`dual`**（默认双发，与 `Spec 001` 对齐）/ `botseat` / `outcomego` |

---

## 2. Ed25519 反向代理验签、请求头双兼容与 Shadow Session（`FP-077` & `FP-097`）

### 2.1 入站与出站请求头兼容及认证分离规范

> **入站同源头组铁律**：Hub 代理签名头组（`x-botseat-hub-{context,signature,key-id}` vs `x-outcomego-hub-{context,signature,key-id}`）与辅助身份头组必须按**完整同源头组**提供，禁止混拼一半标准前缀、一半历史前缀；若新旧两套头同时出现且存在值冲突，**直接以 HTTP `400` 拒绝**，绝不静默覆盖。  
> **认证职责硬分离铁律**：用户态鉴权（`Authorization: Bearer <user_token>` 或经 Ed25519 验签的 Hub 代理上下文）与实例级内部通信鉴权（`x-hub-internal-token` / `BOTSEAT_CONTROL_TOKEN`）**严格分离、禁止互换复用**。

| 用途 | 标准请求头（优先） | 历史兼容请求头（回退） | 校验规则 |
| --- | --- | --- | --- |
| 代理身份上下文（Base64URL JSON） | `x-botseat-hub-context` | `x-outcomego-hub-context` | 个人模式彻底忽略；企业模式须与同源 signature 成对完整提供，混拼或新旧冲突返 `400` |
| Ed25519 签名（Base64URL） | `x-botseat-hub-signature` | `x-outcomego-hub-signature` | 对同源 `context` 头原始 UTF-8 字节验签 |
| 签名密钥标识 | `x-botseat-hub-key-id` | `x-outcomego-hub-key-id` | 用于匹配公钥端点 `keys[]` 实现平滑轮转，须与同源头组一致 |
| 客户端强制能力声明 | `x-botseat-client-capabilities` | `x-outcomego-client-capabilities` | 逗号分隔，按生效并集校验，缺项返 `426 enterprise_capability_missing`；新旧并存冲突返 `400` |
| 企业 ID 辅助头 | `x-botseat-enterprise-id` | `x-outcomego-enterprise-id`、`x-enterprise-id` | 若存在须等于实例配置及签名上下文 `enterpriseId`，冲突返 `400` |
| 成员 ID 辅助头 | `x-botseat-member-id` | `x-outcomego-member-id` | 若存在须等于签名上下文 `memberId`，冲突返 `400` |
| 操作者用户/角色头 | `x-botseat-actor-user-id` / `x-botseat-actor-role` | `x-enterprise-user-id` / `x-enterprise-actor-role` | `required` 认证模式下永远以已验签会话为准，不信任裸身份头；冲突返 `400` |
| 所有权纪元头 | `x-botseat-ownership-epoch` | `x-bot-ownership-epoch` | 正整数；不匹配当前 `bots.ownership_epoch` 返 `403 ownership_epoch_stale` |
| **用户态认证头（仅用户/成员）** | `Authorization: Bearer <user_token>` | — | 仅用于用户会话/成员态鉴权，**严禁当作实例内部令牌使用** |
| **实例内部调用令牌（仅实例 ↔ Hub）** | `x-hub-internal-token` | — | 仅用于员工实例调用 Hub 内部接口（拉公钥、登记 Bot、权威对账等），**严禁与用户 `Authorization: Bearer` 互换** |
| 出站能力槽与调用幂等头（`dual` 双发） | `x-botseat-capability-slot` / `x-botseat-invocation-id` | `x-outcomego-capability-slot` / `x-outcomego-invocation-id` | 默认 `BOTSEAT_HUB_COMPAT_PROFILE=dual` 同时发送新旧两套头以兼容老 Hub；H2 切 `botseat` 单头 |

### 2.2 公钥拉取与 Ed25519 验签规则

1. **公钥获取端点**：`GET {hubUrl}/api/v1/internal/signing-public-key`（超时 `5s`，附 `x-hub-internal-token`）。
2. **响应兼容结构**：同时支持 `{ keyId, publicKeyPem }` 与 `{ keys: [{ keyId, publicKeyPem }] }`；按 `(hubUrl, keyId)` 缓存 **5 分钟**。
3. **签名上下文 JSON 必填字段**：`enterpriseId`（string）、`memberId`（string）、`sessionId`（string）、`authVersion`（finite integer）、`issuedAt`（RFC 3339 时间戳），可选 `memberType`（默认 `"MEMBER"`）、`traceId`。
4. **时钟偏移窗口**：`|nowMs - Date.parse(issuedAt)| <= 300_000 ms`（±5 分钟）。
5. **Shadow Session 同步（对齐 `Spec 002` `TEXT` 主键）**：验签成功后按 `(memberId, sessionId)` 查 5 分钟 TTL 内存缓存；未命中则经 Single-Flight 幂等 upsert：
   - `01 users`：`id (TEXT PK) = memberId`（兼容非 UUID 外部身份）、`username = memberId`、`email = hub-member-<memberId>@enterprise.local`、`is_shadow = true`；
   - `02 sessions`：`id (TEXT PK) = sessionId`、`user_id = memberId`、`source = 'hub_shadow'`、`token_hash = sha256(random_24_bytes)`（绝不返回客户端）、`expires_at = now + 24h`。

### 2.3 强制能力清单（含 `enterprise_exit_notice_v1` 与 Hub 动态并集）及 `SpacePartitionKey`

- **`MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES`（基线）**：`space_isolation_v1`、`hide_model_settings_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1`
- **受限过期/退出态附加强制能力**：当 `policyState` 为 `restricted_expired` 或 `exiting` 时，强制追加 **`enterprise_exit_notice_v1`**。
- **生效强制客户端能力集计算规则**：`effectiveMandatoryClientCapabilities = baseline ∪ (restricted_expired|exiting ? { enterprise_exit_notice_v1 } : ∅) ∪ hubDynamicMandatoryCapabilities`（三者取并集执行 `426` 门禁校验）。
- **`MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES`**：`enterprise_model_lock_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1`
- **`MANDATORY_ENTERPRISE_COLLAB_CAPABILITIES`**：`collab.delegation_origin_chain`、`collab.minimal_outbound_sanitizer`、`collab.revocation_abort`、`collab.handover_manifest_sync`
- **执行环境申报能力**：`multi_computer_routing`、`multi_computer_routing_v1`、`isolation_tier_enforcement`、`isolation_tier_enforcement_v1`、`reclaim_preservation_gate`、`reclaim_preservation_gate_v1`
- **分区键公式**：
  - 个人：`personal|<lowercase_origin>|__personal__|<userId_or___local__>`
  - 企业：`enterprise|<lowercase_origin>|<enterpriseId>|<userId>`
  - 禁止 URL 携带内嵌用户名密码，禁止段内含 `|` / `\r` / `\n` / `\0`，摘要为 UTF-8 字节的 64 位小写 SHA-256。

---

## 3. 企业模型治理与网关协议（`FP-078`）

### 3.1 16 个受控能力槽（`ModelCapabilitySlot`）

`chat`、`planning`、`review`、`background`、`compression`、`automation`、`image_gen`、`image_edit`、`realtime_stt`、`realtime_tts`、`voice_narration`、`transcription`、`plugin`、`template_import`、`acp`、`cli`。

### 3.2 双向接口与请求头

| 方向 | 方法与路径 | 用途与关键约束 |
| --- | --- | --- |
| BotSeat → Hub | `GET /api/v1/models/workspace-policy` | 拉取启用的能力槽与 `acpAllowed` / `acpRuntimes`，恒强制 `allowModelConfiguration = false`、`hideModelSettings = true` |
| BotSeat → Hub | `POST /api/v1/models/authorize-invocation` | 提交 `EnterpriseModelInvocationEnvelope`（在 `dual`/`outcomego` 兼容档位将内部原生引擎 `native` 上报为 `pi`），返回 `executionLeaseId`、`gatewayUrl`、`expiresAt`、`retryBudget`；`allowed = false` 按错误归类 fail-closed |
| BotSeat → Hub | `POST {gatewayUrl}/v1/chat/completions` | 附 `X-Hub-Execution-Lease`、`x-botseat-capability-slot`、`x-botseat-invocation-id`、`x-botseat-enterprise-id`、`x-botseat-member-id`；`BOTSEAT_HUB_COMPAT_PROFILE=dual`（默认）同步附带旧版兼容头 `x-outcomego-capability-slot`、`x-outcomego-invocation-id` |
| BotSeat → Hub | `POST {gatewayUrl}/v1/audio/transcriptions` | Multipart 音频转写，无语音返 `422 no_speech` |
| BotSeat → Hub | `POST {gatewayUrl}/v1/images/*` & `/v1/web/{search,fetch}` | 生图/修图与企业受控网页搜索/抓取 |
| BotSeat → Hub | `POST /api/v1/models/usage-reports` | 按 `invocationId` 批量幂等上报 `model_usage_records` |
| BotSeat → Hub | `GET /api/v1/me/token-usage?window=<label>` | 查询本人在当前企业的只读 Token 汇总，严格白名单脱敏（绝不含模型单价/供应商/路由密钥） |
| Client → BotSeat | `GET /api/workspace/model-policy` | 返回空间模型策略（`cache-control: no-store`） |
| Client → BotSeat | `GET /api/workspace/token-usage` | 返回脱敏本人只读 Token 汇总；`/details` 在企业模式恒返 `403 enterprise_model_managed_by_hub` |
| CLI → BotSeat | `GET /api/internal/workspace/token-usage` | 内部控制令牌鉴权，支撑 `botseat model usage` |
| Client → BotSeat | `POST /api/v0/runs/:id/verification` | 对 `paused_needs_verification` 运行提交人工确认决策（别名 `/verification-decision`） |

### 3.3 写接口拦截与默认阻断插件

- 拦截全部模型/服务商/凭据/生图/语音/转写/`executorProfiles` 写路由及 `FeatureSettings` 的 `plannerModel`/`reviewerModel`/`utilityModel`/`routineModel` 字段 → `403 enterprise_model_managed_by_hub`。
- 默认阻断自带密钥/外部 Agent 桥接插件集合（除非 Hub 显式放行）：`codex-host`、`dsh-web`、`t3-code`、`x-search`。

---

## 4. 跨员工协作、委派与出站脱敏协议（`FP-079`）

### 4.1 双向端点总表

| 方向 | 端点路径 | 说明 |
| --- | --- | --- |
| BotSeat → Hub | `GET /api/v1/collab/directory` | 企业成员目录（响应逐条清洗，强制 `controllableBot = false`，`guest` 强制 `delegatable = false`） |
| BotSeat → Hub | `GET /api/v1/collab/channels`、`GET/POST /api/v1/collab/channels/:id/messages` | 企业频道查询、按 `afterSequence` 增量同步与发消息（发消息不建 `ChannelRound`） |
| BotSeat → Hub | `POST /api/v1/collab/delegations`、`POST /api/v1/collab/delegations/:id/{decision,forward,progress,deliver,acceptance}` | 委派全生命周期同步与乐观锁验收 |
| BotSeat → Hub | `GET /api/v1/collab/auto-accept-policy`、`PUT /api/v1/collab/auto-accept-rules` | 校验企业允许低风险自动接单并同步规则 |
| BotSeat → Hub | `PUT/GET /api/v1/collab/handover-manifests/:outcomeRef` | 同步/拉取离职最小交接清单（`MinimalHandoverManifestPayload`） |
| BotSeat → Hub | `POST /api/v1/collab/revocations/abort-ack` | 回传成员/项目撤权后的委派与运行中止回执 |
| BotSeat → Hub | `GET /api/v1/collab/events?afterEventId=...` | 轮询兜底拉取协作与撤权事件 |
| Hub → BotSeat | `POST /api/internal/enterprise/collab/events` | 实时推送 11 类协作与撤权事件，落 `82 enterprise_collab_events` 按复合唯一键 `(direction, enterprise_id, dedupe_key)` 去重（`dedupe_key = hubEventId`） |
| Hub → BotSeat | `POST /api/internal/enterprise/collab/revocations` | 实时推送撤权中止指令 |
| Client → BotSeat | `/api/enterprise/collab/{directory,channels*,delegations*,auto-accept-rules*,outcomes/:id/handover-manifest,handover-manifests/:id/resume,outbox/flush}` | 员工端协作 API，个人模式恒返 `403 enterprise_collab_disabled` |

### 4.2 出站脱敏器（`OutboundCollabSanitizer`）白名单规范

- **顶层仅允许字段**：`delegationId`、`deliveryVersion`、`summaryText`、`authorizedEvidenceRefs`、`evidenceRestricted`、`uncoveredGaps`、`pendingVerificationItems`、`progressMilestone`、`needsVerification`。
- **`authorizedEvidenceRefs[]` 仅允许字段**：`evidenceId`、`title`、`summary`、`contentHash`、`sourceType`；`evidenceRestricted = true` 时强制置空数组。
- **禁止来源类型**：`bot_dm`、`private_chat`、`personal_private`、`memory_fact`、`private_memory`、`process_secret`、`bitwarden`、`credential`、`raw_file`、`local_file`、`browser_cookie`、`chain_of_thought`。
- **禁止键片段（归一化去符号小写匹配）**：含 `privatechat`、`dmhistory`、`botdm`、`memoryfact`、`privatememory`、`transcript`、`secret`、`credential`、`password`、`apikey`、`accesstoken`、`cookie`、`bitwarden`、`privatekey`、`rawfile`、`localpath`、`filepath`、`reasoning`、`thinking`、`chainofthought`、`rawprompt`、`modelname`、`modelpricing`、`budget` 等全部拦截。
- **禁止内容正则**：PEM 私钥、API Secret（`sk-`/`ghp_`/`AKIA`）、`Bearer <token>`、内联密码赋值、本地绝对路径（`/Users/`、`/home/`、`/Volumes/`、`/workspace/bots/`、`/agent-data/`、`C:\Users\`）、思考链标签（`<think>`/`<reasoning>`）及私密上下文标记（`bot_dm`/`personal_private`/`process_secret`/`bitwarden_vault`）。命中即返 `400 outbound_privacy_violation`。

---

## 5. 两阶段离职交接与跨代兼容协议（`FP-080` & `FP-097`）

### 5.1 Hub → BotSeat 10 个内部交接端点

全部位于 `/api/internal/handover/*`（`POST`，仅接受内部控制令牌）：

| 端点 | 作用 | 关键前置条件与结果 |
| --- | --- | --- |
| `/freeze` | 冻结企业 Bot | 禁个人 Bot；不改归属与纪元；取消运行/子代理、停例行、禁 Webhook/外部绑定、吊销审批、关语音/VNC、扫描不确定副作用 |
| `/unfreeze` | 解冻恢复 `active` | 仅限未进入移交终态的 `frozen` Bot |
| `/export` | 导出脱敏交接包 | 必为 `frozen` 且 0 活跃运行；`targetEpoch == expectedSourceEpoch + 1`；隐私分离扫描失败回滚 `frozen` 并返 `409 privacy_separation_uncertain` |
| `/rollback-export` | 导出取消回滚 | 将 `handover_pending` 回退为 `frozen`，保留源资产 |
| `/stage-import` | 目标端不可见暂存 | 校验禁止键、SHA-256、`enterpriseId`、`targetOwnerUserId`；保留原 `bots.id`，建空白 `bot_dm`、新 `context_sessions`、`seq = 1` 基线快照、暂停态例行任务 |
| `/cleanup-staged` | 清理未激活暂存 | 彻底移除未激活暂存 Bot/频道/记忆/技能，记录 `cancelled` |
| `/activate` | 权威提交激活 | 必须携带 Hub `authorityReceipt`（`status = "committed"` 且归属与纪元匹配），原子切换 `status = 'active'`、`enterprise_lifecycle = 'active'` |
| `/reconcile-timeout` | 激活超时对账 | 主动调用 Hub `GET /api/v1/internal/handovers/:id/authority` 查询权威状态，按 `committed` 激活或按 `cancelled/failed` 清理 |
| `/finalize-source-cleanup` | 源端提交后清理 | 校验 `targetEpoch >= 2`，标源端为 `transferred`、写入 `31 retired_agents` 不可逆撤权与清理重试墓碑并触发计算环境与工作区清理 |
| `/reconcile-ownership` | 所有权批量对账 | 对比本地全部企业 Bot 与 Hub 权威表，发现撤权或纪元落后立即冻结/移交 |

### 5.1.1 BotSeat → Hub 3 个交接权威与登记端点（使用 `x-hub-internal-token`）

| 端点 | 调用时机 | 核心约束 |
| --- | --- | --- |
| `POST /api/v1/internal/handovers/bots/register` | 创建企业 Bot 时必调 | 向 Hub 登记 `(botId, enterpriseId, ownerUserId, ownershipEpoch=1, instanceId)`，确保 Hub 持有权威台账 |
| `POST /api/v1/internal/handovers/reconcile-ownership` | 实例启动或备份恢复后，**在恢复后台任务与外部触发消费前必先调用** | 拉取 Hub 权威所有权表并完成本地对账，防止脑裂或备份复活已移交/旧纪元 Bot |
| `GET /api/v1/internal/handovers/:id/authority` | 目标端激活超时对账（`reconcile-timeout`）或核验回执时调用 | 返回 `BotHandoverAuthorityView`（`status`, `authoritativeOwnerUserId`, `authoritativeEpoch`）驱动幂等收敛 |

### 5.2 交接包禁止键清单（导出与导入双端强校验）

- **顶层禁止键**：`conversation`、`messages`、`channelMessages`、`memorySnapshots`、`pendingMemoryExchanges`、`processSecrets`、`credentials`、`browserProfile`、`externalMessagingBindings`、`identityRevisions`。
- **`profile` 禁止键**：`inferenceProvider`、`inferenceModel`、`inferenceReasoning`、`draftAllowedRecipients`、`draftingDisabled`、`defaultDirectory`。
- **跨代格式协商**：通过可选请求头 `x-botseat-handover-format`（默认 `bundle-v1`，H2 扩展 `portable-archive-v1`）支持旧版 TS 员工实例与 Rust `worker` 间跨代无损互转。

---

## 6. 模板、企业技能、知识文件与策略指令协议（`FP-081`）

### 6.1 双向端点清单

| 方向 | 端点路径 | 说明 |
| --- | --- | --- |
| BotSeat → Hub | `GET /api/v1/templates/{permissions,assets,submissions/mine,catalog,catalog/:id}` | 权限、企业资产目录、我的提交与模板目录 |
| BotSeat → Hub | `POST /api/v1/templates/submissions`、`POST /api/v1/templates/knowledge-files`、`GET /api/v1/templates/knowledge-files/:id/download` | 提交脱敏草稿、上传/下载带 SHA-256 校验的企业知识文件 |
| BotSeat → Hub | `POST /api/v1/templates/:id/versions/:v/instantiation-check`、`POST /api/v1/templates/preflight-check` | 导入/实例化前置合规检查 |
| BotSeat → Hub | `POST /api/v1/templates/assets/:assetId/install-check` | 企业技能安装前实时审批与内容 SHA-256 下发 |
| BotSeat → Hub | `GET /api/v1/templates/directives?afterDirectiveId=...` | 增量拉取策略/撤销/版本指令 |
| Hub → BotSeat | `POST /api/internal/templates/directives` | 实时推送模板、技能、知识与插件策略指令 |
| Client → BotSeat | `/api/enterprise/templates/*`、`/api/enterprise/skills/*`（等价支持 `/api/v0/` 前缀） | 员工端预览/提交/导入/实例化/重授权/技能一键装卸 |

### 6.2 已识别强制策略类型（`KNOWN_MANDATORY_POLICY_TYPES`）

`plugin_disabled`、`plugin_suspended`、`asset_suspended`、`approval_gate_required`、`external_egress_restricted`、`template_force_revoked`、`reauth_required`、`compliance_rule_updated`。

**Fail-Closed 规则**：任何 `enforcement == "mandatory"` 但 `policyType` 不在上述集合中的策略，**严禁静默忽略**，必须立即将对应实体置为 `paused_by_policy` 并阻断新导入。

---

## 7. 企业版插件中心与内网 HTTP-MCP 协议（`FP-082`）

| 方向 | 端点路径 | 行为与安全要求 |
| --- | --- | --- |
| BotSeat → Hub | `POST /api/v1/internal/app-plugins/catalog-sync` | 启动异步上报内置目录元数据（绝不含脚本与凭据），失败不阻塞启动 |
| BotSeat → Hub | `GET /api/v1/app-plugins/policy` | 获取当前成员有效白名单与开关（`allowCustomMcp`、`allowCustomPluginSources`）；内存缓存 `30s` + Single-Flight，异常立删缓存返 `unavailable` |
| BotSeat → Hub | `POST /api/v1/app-plugins/:pluginKey/install-check` | 安装前无缓存实时校验，仅 `decision == "ALLOW"` 放行 |
| BotSeat → Hub | `GET {packageDownloadPath}`（Pathway 3） | 下载企业私有 `.zip` 插件包，超时 `15s`，强制校验字节 `sha256 == packageSha256` 与路径防穿越 |
| 本地合成（Pathway 4） | `sourceOrigin = "enterprise_mcp"` | 基于 `mcpConfig`（`endpoint`, `transport = "http"`, `auth = none\|token\|oauth`, `headers`）合成标准 `PluginDefinition`，个人凭据加密仅存本实例 |

---

## 8. 执行环境兼容控制面与 H1–H3 演进验收矩阵（`FP-097`）

### 8.1 执行环境双向兼容端点（Hub ↔ BotSeat）

| 方向 | 端点 | 用途 |
| --- | --- | --- |
| Hub → BotSeat | `GET /api/internal/execution-environments` | 查询当前员工实例已注册云电脑与隔离状态快照 |
| Hub → BotSeat | `POST /api/internal/execution-environments/sync` | 同步 Hub 分配的云电脑列表、隔离层级与默认路由 |
| Hub → BotSeat | `POST /api/internal/execution-environments/drain-switch` | 排空旧云电脑任务并切换至新目标云电脑 |
| Hub → BotSeat | `POST /api/internal/execution-environments/freeze-reclaim` | 冻结并回收指定云电脑前执行保留门禁校验（`reclaim_preservation_gate_v1`） |
| Hub → BotSeat | `POST /api/internal/execution-environments/freeze-employee` | 员工停用/离职时冻结全部执行环境 |
| Hub → BotSeat | `POST /api/internal/execution-environments/host-machine-policy` | 下发企业宿主机桥接与网络出口合规策略 |
| Hub → BotSeat | `POST /api/internal/execution-environments/callback-verify` | Hub 回调连通性与控制令牌双向验真 |
| BotSeat → Hub | `/api/v1/me/computers/*` | 员工端查询/同步本人已分配的企业云电脑列表、状态与详情（用户态鉴权，衔接 `Spec 007`） |

### 8.2 原 Hub H1–H3 演进衔接与跨仓冻结验收矩阵

| 演进阶段 | Hub 侧最小配合动作 | Rust `worker` 侧契约保障 | 必过跨仓联调验收项 |
| --- | --- | --- | --- |
| **H1：双容器编排与新旧共存** | 新增 `runtime_profile = "botseat-rust-v1"`，仅拉起 `worker`（外接 DB）+ 按需 `computer`，反代维持 `8787` 端口与 `/api/v0/health` | 双前缀变量与 `BOTSEAT_HUB_COMPAT_PROFILE=dual` 双头兼容（`native` 上报 `pi`）；企业模式 0 内嵌 PG17、缺外部 DB 于 `initdb` 前 Fail-Closed、`botseat-daemon` 统一迁移；Ed25519 + Shadow Session 零改造接入 | ① 注入老 `OUTCOMEGO_*` 接入老 Hub 成功；② 旧实例（员工 A）↔ 老 Hub ↔ Rust `worker`（员工 B）跨员工委派、交付脱敏、验收与撤权全通；③ 断网验证零回退个人模型 |
| **H2：协议标准化、跨代交接与高密度弹性** | 切换标准 `BOTSEAT_*` / `x-botseat-*`；识别 `handoverFormat` 支持跨代交接；引入空闲休眠与毫秒唤醒；登记新桌面/移动端最低版本 | 兼容 `bundle-v1` 与 `Portable Archive v1` 跨代交接；工程预期目标冷启动 `< 100 ms`、RSS `< 40 MB`、承载密度较既有方案提升 `5–10 倍`（均须实测口径验证）；启动恢复消费前先跑 `reconcile-ownership` 并自动补拉 `events` 与 `directives` | ① 旧实例冻结导出 → Hub → Rust `worker` 暂存激活，旧会话与原验收权 100% 拦截；② 休眠唤醒后无丢失委派与策略撤权指令；③ 缺能力旧客户端（含 `restricted_expired`/`exiting` 缺 `enterprise_exit_notice_v1`）收 `426` |
| **H3：Hub 热路径按需轻量化** | 按需抽离模型网关计量代理与 Ed25519 签发反代为独立轻量网关 | 协议路径与头语义零破坏，完全透传 `traceId` 与幂等键 `invocationId` | 高并发压测下验证 Ed25519 验签（工程预期目标 P99 `< 1 ms`）与用量幂等零重复扣费 |
