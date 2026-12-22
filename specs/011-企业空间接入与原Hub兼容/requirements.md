# 需求文档 - 企业空间接入与 Hub 协作（2026-12-22 废止旧 Hub 兼容）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 变更摘要**：依据 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) 决议 1，**不再考虑旧版 OutcomeGo Hub 兼容过渡（后续 Hub 将按新代架构重写）**。本 Spec 正式将 `FP-097` 中的 `OUTCOMEGO_*` / `x-outcomego-*` 双前缀、双发模式、`native → pi` 上报映射及旧 TS 跨代交接标记为**免实现（`CANCELLED`）**；仅保留面向新代 BotSeat Hub 的唯一标准单前缀（`BOTSEAT_*` / `x-botseat-hub-*`）Ed25519 验签、Shadow Session、企业零启内嵌 PG17 与企业零启 `pi-model-bridge` 约束。

## 简介

BotSeat 面向个人与企业两类使用形态提供统一客户端和后端运行时：个人空间直连独立部署的 BotSeat Server；企业空间则通过 BotSeat Hub（原 OutcomeGo Hub）完成组织身份认证、统一模型供给、跨员工协作治理、机器人离职交接、模板/技能/知识资产分发与企业插件准入控制。

当前在推进 BotSeat Rust 轻量化双容器重写（`worker` + `computer`）过程中，面临四项核心诉求：

1. **双模式零回归与企业强合规**：个人模式必须保持零配置、零 Hub 依赖、零额外网络请求；企业模式必须默认执行严格 fail-closed 策略，Hub 断连或授权未确认时立即暂停受影响任务，绝不自动回退个人服务器或个人模型。
2. **无缝兼容原 OutcomeGo Hub**：避免“BotSeat 与 Hub 必须同步大爆炸重写才能上线”的高风险耦合。全新 Rust `worker` 容器必须原生兼容现有 OutcomeGo Hub 的双前缀环境变量与请求头、Ed25519 代理签名、Shadow Session 同步及全量双向 HTTP 协议，并在企业模式下零启动内嵌 PG17，支持与旧版员工实例在同一 Hub 下灰度共存、跨实例委派和跨代离职交接。
3. **单所有者独占与安全协作闭环**：严格落实“一个机器人同一时间只有一个所有者，可共享模板、可跨员工委派、不可共享机器人，员工离职可完整交接给指定继任者独占使用”的产品边界，确保私聊、私密记忆、个人凭据与本地文件绝不随协作摘要、模板提交或离职交接泄漏。
4. **全链路资产与插件集中治理**：将模型、角色/工作流模板、企业技能、知识文件及企业插件中心（含私有 `.zip` 插件包与内网 HTTP-MCP）统一纳入 Hub 策略与实时指令控制。

本规格服务企业员工、企业管理员（经由独立维护的 Hub 管理后台）以及同时使用个人与企业双空间的用户，为 Rust 轻量化版本接入真实企业环境提供可逐项验收的施工依据。

## 术语表

- **System**：基于 Rust 重写的 BotSeat 员工端运行时（重点包含 `worker` 容器内的 `botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker`、`botseat-messaging`、`botseat-plugins` 及与 `computer` 容器的协同层）。
- **BotSeat Hub（原 OutcomeGo Hub）**：独立仓库维护的企业控制面平台，负责组织身份源、企业模型网关、目录与委派协调、离职交接权威仲裁、模板/技能/插件策略下发与审计。
- **Personal Space（个人空间）**：唯一由 `BOTSEAT_SERVER_KIND`（回退 `OUTCOMEGO_SERVER_KIND`）判定为 `personal`（`spaceKind = "personal"`），直连独立 BotSeat Server，不触发任何 Hub 调用，允许用户自主管理模型与插件。
- **Enterprise Employee Instance（企业员工实例）**：唯一由 `BOTSEAT_SERVER_KIND`（回退 `OUTCOMEGO_SERVER_KIND`）判定为 `enterprise_employee_instance`（`spaceKind = "enterprise"`），由 Hub 分配给单个员工的独占运行实例，必须连接企业外部 PostgreSQL 17 且不启动内嵌数据库。
- **Shadow Session（影子会话）**：针对已通过 Hub Ed25519 反向代理验签的企业成员，在本地 `users` / `sessions` 表幂等创建的影子记录，使下游外键与查询保持兼容，而 Hub 始终为唯一身份权威。
- **Ownership Epoch（所有权纪元）**：`bots.ownership_epoch` 整数版本号（初始为 `1`），每次完成企业机器人离职交接激活时严格递增 `+1`，用于彻底作废前任会话、令牌与历史上下文访问。
- **OriginChain（原始发起链）**：跨员工委派转派时不可篡改的溯源链，固定记录 `originInitiatorUserId`、`originOutcomeRef` 与 `originScopeCeiling`，转派只允许单调收紧资源范围。
- **Fail-Closed（故障关闭）**：企业模式下，当 Hub 不可达、验签失败、策略未确认、权限被撤回或存在未知强制策略时，System 拒绝放行或暂停受影响任务，绝不降级到过期放行缓存或个人模式能力。
- **Portable Archive v1**：`Spec 002` 定义的跨代标准化便携归档格式（JSONL + SHA-256 清单），支撑新旧员工实例间跨代离职交接演进。

## 范围说明

### In Scope

- `FP-077`：个人/企业分服连接语义、空间上下文与认证配置申报、强制客户端能力门禁（`426`）、空间隔离分区键规范化、Hub 断连 fail-closed 暂停与切回个人空间状态清理。
- `FP-097`：原 OutcomeGo Hub 双向协议向前兼容层（`BOTSEAT_*`/`OUTCOMEGO_*` 双前缀环境变量、`x-botseat-*`/`x-outcomego-*` 与 `x-enterprise-*` 请求头兼容、Ed25519 代理验签与公钥缓存轮转、Shadow User/Session 幂等同步、企业模式零启内嵌 PG17、执行环境内部控制面 `/api/internal/execution-environments/*` 兼容、与 Hub H1–H3 演进路线衔接）。
- `FP-078`：企业统一模型治理（16 个能力槽统一走 Hub 授权与网关、禁止自定义模型与写接口 `403` 拦截、视图模型字段清除、断连不回退个人模型、副作用人工确认恢复、只读脱敏本人 Token 用量与批量幂等用量上报）。
- `FP-079`：企业目录脱敏代理、企业频道绑定与增量同步、跨员工 Outcome 委派全生命周期、转派 `OriginChain` 范围上限校验、低风险自动接单规则、严格白名单出站脱敏器、入站事件与撤权中止回执、最小离职交接清单同步与离线继任恢复。
- `FP-080`：企业机器人单所有者数据隔离守卫（`BotOwnershipGuard`）、立即冻结与不确定副作用扫描（`BotRevocationService`）、两阶段离职交接导出/暂存导入/激活/清理/回滚/超时与启动所有权对账、跨代交接格式兼容与原 Outcome 验收权阻断。
- `FP-081`：企业角色模板与 Outcome 工作流模板导出预览/确定性脱敏/提交审核/目录浏览、独立新 Bot 导入与强制重授权 Outcome 实例化、`TemplateProvenance` 与企业技能/知识文件挂载闭环、Hub 策略指令实时执行与未知强制策略 fail-closed。
- `FP-082`：企业版插件中心 Hub 权限联动（默认拒绝 + 短缓存 Single-Flight + 断连不复用）、启动内置目录元数据同步、安装前实时 `install-check`、运行时工具调用拦截、策略撤销实时停止连接、企业私有 `.zip` 插件包 SHA-256 校验下载与内网 HTTP-MCP 自动合成接入。

### Out of Scope

- BotSeat Hub（原 OutcomeGo Hub）仓库自身的管理后台 UI、组织架构、租户计费报表与内部数据库实现（由独立 Hub 仓库维护，本 Spec 仅定义跨仓协议与 H1–H3 衔接契约）。
- 客户端视觉与页面布局实现细节（归属 `Spec 012` Tauri v2 桌面端/托管 Web 与 `Spec 014` 跨平台移动端，本 Spec 仅规定服务端申报契约与客户端必须遵守的能力门禁与分区键规则）。
- 单机多云电脑调度底层与 ACP 运行时细节（归属 `Spec 007`，本 Spec 仅覆盖企业模式下 Hub 对执行环境的控制面兼容入口与模型准入校验）。
- 个人空间自定义 LLM 服务商适配细节与个人插件市场通用机制（分别归属 `Spec 008` 与 `Spec 010`）。

## 需求

### 需求 1：个人/企业分服连接、多端身份隔离与断连保护（`FP-077`）

**用户故事：** 作为同时可能使用个人空间与企业空间的员工，我希望通过明确的分服连接入口区分个人服务器与企业 Hub，且在企业连接中断或切换空间时严格隔离任务、凭据和费用，以便防止企业数据泄漏或误走个人资源。

#### 验收标准

1. WHEN System 启动于默认个人模式（唯一按 `BOTSEAT_SERVER_KIND` / 回退 `OUTCOMEGO_SERVER_KIND` 判定，未配置 `enterprise_employee_instance`）THEN System SHALL 将 `serverKind` 设为 `personal`、`spaceKind` 设为 `personal`，遵循配置的认证模式（`required` 或 `disabled`），并在全生命周期内发起 0 次 Hub 网络请求。
2. WHEN System 运行于企业员工实例模式（`BOTSEAT_SERVER_KIND = "enterprise_employee_instance"`）THEN System SHALL 强制将有效认证模式锁定为 `required`（忽略 `disabled` 配置），并在 `GET /api/auth/config` 与 `GET /api/v0/client-bootstrap` 中准确返回 `SpaceContextView`、`policyState`（缺少 `hubUrl` 或 `enterpriseId` 时默认 `paused_unverified`）、`MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES`（含 `restricted_expired`/`exiting` 态所需的 `enterprise_exit_notice_v1` 及 Hub 动态下发强制能力并集）与 `MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES`。
3. WHEN 客户端请求企业受控接口（模型、协作、模板、技能、插件等）且未携带 `x-botseat-client-capabilities` 请求头或缺少生效强制能力并集（本地基线 `space_isolation_v1`、`hide_model_settings_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1` ∪ 当 `policyState` 为 `restricted_expired` 或 `exiting` 时的 `enterprise_exit_notice_v1` ∪ Hub 动态强制能力集）中的任一项 THEN System SHALL 以 HTTP `426` 与错误码 `enterprise_capability_missing`（附 `missingCapabilities` 列表）拒绝访问，防止无法隐藏模型入口或无法渲染退出/受限过期提示的旧客户端进入企业空间。
4. WHEN 客户端或托管 Web 生成本地缓存、会话或凭据分区 THEN System SHALL 提供确定性的 `SpacePartitionKey` 规范化规则 `<spaceKind>|<normalizedServerOrigin>|<enterpriseIdOrPersonal>|<userId>` 与 64 位小写 SHA-256 摘要，确保同机多空间、多企业或多用户间状态绝对隔离；项目切换仅切换业务上下文而不切换服务器。
5. WHEN 企业连接中断、Hub 不可达或策略无法确认 THEN System SHALL 将受影响任务置为暂停/等待验证态并将 `policyState` 标为 `paused_unverified`，且 SHALL NOT 自动回退到个人服务器、个人模型或本地历史放行缓存。
6. WHEN 用户主动切回个人服务器或退出企业空间 THEN System SHALL 要求客户端清理企业会话与企业态缓存，仅恢复原个人配置，且不得携带企业任务、企业凭据或企业费用归属进入个人空间。

### 需求 2：原 OutcomeGo Hub 双向协议向前兼容与企业模式外接 DB 运行（`FP-097`）

**用户故事：** 作为企业运维与平台架构师，我希望全新 Rust `worker` 容器能够零改造直接接入现有 OutcomeGo Hub，不启动无用的内嵌 PG17，并与旧版员工实例灰度共存，以便平滑推进 H1–H3 渐进升级。

#### 验收标准

1. WHEN System 读取企业配置环境变量 THEN System SHALL 优先解析 `BOTSEAT_*` 命名，当该变量未设置或为空时自动回退读取对应 `OUTCOMEGO_*` 历史环境变量（涵盖 `SERVER_KIND`、`HUB_URL`、`ENTERPRISE_ID`、`ENTERPRISE_NAME`、`INSTANCE_ID`、`HUB_INSTANCE_TOKEN`、`HUB_PUBLIC_KEY_PEM`、`ENTERPRISE_OWNER_USER_ID`），并在进程首次命中旧前缀时仅打印 1 条脱敏告警日志（绝不打印任何令牌或私钥值）。
2. WHEN System 运行于企业员工实例模式（按 `BOTSEAT_SERVER_KIND = "enterprise_employee_instance"` 判定）THEN `worker` 容器 PID 1 SHALL 仅管理容器进程生命周期，并在执行 `initdb` 之前先检查外部 `DATABASE_URL`：若缺少外部 `DATABASE_URL` 则 Fail-Closed 立即报错终止（绝不静默初始化内嵌 PG17 或降级个人模式）；检测到有效外部 `DATABASE_URL` 后完全跳过内嵌 PostgreSQL 17 进程初始化与启动（0 进程、0 内存占用），由 `botseat-daemon` 启动阶段统一面向外部 PG17 执行幂等 `sqlx` 迁移并在恢复后台任务/外部触发消费前先完成所有权对账。
3. WHEN 企业模式下入站请求携带 Hub 反向代理签名头（同时兼容 `x-botseat-hub-{context,signature,key-id}` 与历史别名 `x-outcomego-hub-{context,signature,key-id}`）THEN System SHALL 按完整同源头组校验（禁止混拼新旧前缀，新旧两套头并存且冲突时直接返回 `400` 拒绝），并使用配置的公钥或从 `GET /api/v1/internal/signing-public-key` 拉取并缓存 5 分钟（支持按 `keyId` 轮转）的 Ed25519 公钥校验签名、校验 `issuedAt` 在 `±5 分钟` 时钟偏移窗口内、校验 `enterpriseId` 与辅助身份头一致性；个人模式下 SHALL 彻底忽略一切 Hub 代理头。
4. WHEN Hub 代理身份通过 Ed25519 验签 THEN System SHALL 幂等在 `01 users`（`id TEXT PK` 兼容非 UUID `memberId`，`is_shadow = true`）与 `02 sessions`（`id TEXT PK` 兼容非 UUID `sessionId`，`source = 'hub_shadow'`，随机令牌绝不对客户端暴露）中维护本地影子记录，并结合 5 分钟内存 TTL 缓存与并发 single-flight 去重避免高频写库。
5. WHEN System 接收或发送企业内部与代理身份头 THEN System SHALL 入站按完整同源头组兼容 `x-botseat-{enterprise-id,member-id,instance-id,actor-user-id,actor-role}`、`x-outcomego-*` 与 `x-enterprise-{id,user-id,actor-role}`（同源头组残缺或新旧冲突一律返 `400` 拒绝），严格分离用户鉴权头 `Authorization: Bearer` 与实例内部令牌 `x-hub-internal-token`（禁止互换复用）；出站统一采用 `BOTSEAT_HUB_COMPAT_PROFILE`（默认 `dual`，可切 `botseat` / `outcomego`），在 `dual`/`outcomego` 档位附带旧版兼容头 `x-outcomego-capability-slot`、`x-outcomego-invocation-id` 并将内部引擎 `native` 对老 Hub 兼容上报为 `pi`。
6. WHEN 原 Hub 调用 `GET /health`、`GET /api/v0/health`、`GET /api/v0/client-bootstrap` 以及 `/api/internal/execution-environments/{sync,drain-switch,freeze-employee,freeze-reclaim,host-machine-policy,callback-verify}`、`/api/internal/handover/*`、`/api/internal/enterprise/collab/*`、`/api/internal/templates/directives`，或员工实例向 Hub 调用 `/api/v1/internal/handovers/{bots/register,reconcile-ownership,:id/authority}` 与 `/api/v1/me/computers/*` THEN System SHALL 100% 保持路径、鉴权与响应语义兼容，并向 Hub 申报执行环境能力集（`multi_computer_routing_v1`、`isolation_tier_enforcement_v1`、`reclaim_preservation_gate_v1`）。

### 需求 3：企业统一模型治理、断连不回退与只读 Token 用量（`FP-078`）

**用户故事：** 作为企业管理者与员工，我希望企业空间内全部 AI 能力统一使用 Hub 下发的企业模型，员工端彻底隐藏模型配置并仅展示本人在当前企业的只读 Token 用量，以便保障合规、成本归集与零绕过。

#### 验收标准

1. WHEN System 运行于企业空间 THEN System SHALL 对全部模型、服务商、凭据、生图/语音/转写模型及 `executorProfiles` 写接口返回 HTTP `403` 与错误码 `enterprise_model_managed_by_hub`；对 `FeatureSettings` 仅允许修改非模型开关（如 `outcomesEnabled`、`streamBotReplies`、`environmentNote`），拒绝任何 `plannerModel`/`reviewerModel`/`utilityModel`/`routineModel` 写入。
2. WHEN System 在企业空间返回配置与业务视图（`ServerSettingsView`、`FeatureSettingsView`、`BotView`、`RoutineView`、`OutcomeThreadTurnView`、`VoiceSettingsView`、`VoiceSessionRouteSummary`、`TaskConfiguration`）THEN System SHALL 自动清除底层 provider、model、推理覆写、计费单价与密钥字段，且 `GET /api/workspace/model-policy` 恒定返回 `allowModelConfiguration = false`、`hideModelSettings = true`、`modelSourceMode = "hub_managed"`。
3. WHEN 企业空间内触发任意 16 个能力槽（`chat`、`planning`、`review`、`background`、`compression`、`automation`、`image_gen`、`image_edit`、`realtime_stt`、`realtime_tts`、`voice_narration`、`transcription`、`plugin`、`template_import`、`acp`、`cli`）的模型或网页工具调用 THEN System SHALL 先调用 Hub `POST /api/v1/models/authorize-invocation` 获取短周期执行租约（`executionLeaseId`），再经 Hub 统一网关（`/api/v1/models/gateway/v1/{chat/completions,audio/transcriptions,images/*,web/*}`）执行；模板、历史配置、第三方 Agent（ACP）及后台任务均不得绕过 Hub。
4. WHEN Hub 模型授权或网关返回不可达、预算耗尽、策略未确认、ACP 准入拒绝或所有者已撤权 THEN System SHALL 将错误归类为标准 `ModelErrorCategory` 并按 fail-closed 暂停或拒绝当前运行（绝不回退个人模型、个人 OAuth 账号或本地服务商）；若运行存在未确认外部副作用，SHALL 转入 `paused_needs_verification` 状态并支持所有者通过 `POST /api/v0/runs/:id/verification` 提交人工确认决策。
5. WHEN 员工查询 `GET /api/workspace/token-usage` 或本机 CLI 查询 `GET /api/internal/workspace/token-usage` THEN System SHALL 从 Hub `GET /api/v1/me/token-usage` 获取并经严格白名单脱敏后仅返回本人在当前企业的只读 Token 汇总（绝不暴露模型单价、底层供应商、路由密钥或他人/全企成本）；企业空间访问 `GET /api/workspace/token-usage/details` SHALL 返回 `403 enterprise_model_managed_by_hub`。
6. WHEN 企业空间模型调用完成 THEN System SHALL 将标准化 `UsageReportEvent` 落库 `model_usage_records`（以 `invocation_id` 幂等去重）并批量异步上报至 Hub `POST /api/v1/models/usage-reports`。

### 需求 4：企业目录、企业频道绑定、跨员工 Outcome 委派与出站脱敏（`FP-079`）

**用户故事：** 作为企业员工，我希望能够通过企业目录和企业频道与同事协作，向同事委派 Outcome 子任务并按规则接收低风险委派，同时保证我的私聊、私人记忆、凭据和本地文件绝不外泄。

#### 验收标准

1. WHEN System 运行于个人模式且收到任何 `/api/enterprise/collab/*` 或 `/api/internal/enterprise/collab/*` 请求 THEN System SHALL 立即返回 HTTP `403` 与错误码 `enterprise_collab_disabled`。
2. WHEN 企业员工查询目录 `GET /api/enterprise/collab/directory` THEN System SHALL 经 Hub `/api/v1/collab/directory` 拉取并清洗每一条成员记录，强制置 `controllableBot = false`、移除任何远端 Bot 标识或直连链接，且 `guest` 成员强制 `delegatable = false`。
3. WHEN 员工查看、增量同步或发送企业频道消息（`/api/enterprise/collab/channels*`）THEN System SHALL 将频道绑定与同步游标持久化到 `enterprise_channel_bindings`，通过 Hub `/api/v1/collab/channels/*` 收发消息，且发消息时 SHALL NOT 创建本地多 Bot 接力 `ChannelRound` 或唤醒同事机器人。
4. WHEN 员工发起委派、接收/收窄/拒绝委派、转派委派、上报进度、提交交付或验收/打回返工（`/api/enterprise/collab/delegations*`）THEN System SHALL 将本地委派状态持久化到 `enterprise_delegations` 并与 Hub `/api/v1/collab/delegations*` 强一致同步；转派操作 SHALL 校验 `OriginChain` 保持 `originInitiatorUserId` 与 `originOutcomeRef` 不可变更，且 `allowedResources` 与 `projectId` 严格受限于原始范围上限（越界返回 `400/403 delegation_scope_exceeded` 或 `delegation_origin_mismatch`）；验收操作 SHALL 携带 `expectedAcceptanceLockVersion` 防止并发覆盖与迟到回执（`delegation_late_receipt_rejected`）。
5. WHEN 员工配置低风险自动接单规则（`/api/enterprise/collab/auto-accept-rules*`）THEN System SHALL 先向 Hub `/api/v1/collab/auto-accept-policy` 校验企业允许自动接单且风险级别上限为 `low`，规则持久化到 `enterprise_delegation_rules` 并同步至 Hub；Hub 禁止或不可达时 fail-closed 拒绝自动接单。
6. WHEN System 通过任意路径向外提交委派交付、进度或最小交接清单 THEN System SHALL 执行严格白名单出站脱敏器（`OutboundCollabSanitizer`），仅放行允许字段（如 `summaryText`、`authorizedEvidenceRefs`、`evidenceRestricted`、`uncoveredGaps`、`pendingVerificationItems`），拦截任何含私聊/私密记忆/凭据/原始文件/本地绝对路径/思考链（CoT）/模型定价的键名、来源类型或文本模式，违规即返回 `400 outbound_privacy_violation`。
7. WHEN Hub 通过 `/api/internal/enterprise/collab/{events,revocations}` 推送协作事件或撤权指令 THEN System SHALL 基于 `82 enterprise_collab_events` 的复合唯一键 `(direction, enterprise_id, dedupe_key)`（入站 `dedupe_key` 取 `hubEventId`）幂等去重；遇到成员撤权、移出项目或离职指令时立即中止受影响委派与运行，记录需人工确认项并向 Hub `/api/v1/collab/revocations/abort-ack` 回传确认回执；同时支持基于 `83 enterprise_assets` 同步与拉取最小交接清单（`MinimalHandoverManifestPayload`）实现离职后继任者离线续接。

### 需求 5：机器人单所有者数据隔离与两阶段离职交接协议（`FP-080`）

**用户故事：** 作为企业管理者与接手离职同事工作的继任员工，我希望企业机器人严格遵循单所有者独占，离职时能按无共控窗口的两阶段协议将同一机器人安全交接给指定继任者，彻底切断前任访问且不带入前任私密数据。

#### 验收标准

1. WHEN 任何针对企业 Bot（含 Bot CRUD、私聊频道、会话、例行任务、运行、消息、语音会话、VNC 控屏等）的访问到达 THEN System SHALL 执行 `BotOwnershipGuard`：仅允许 `bots.owner_user_id == actor.user_id`、`enterprise_id` 匹配、`enterprise_lifecycle == 'active'` 且请求头 `x-botseat-ownership-epoch`（若提供）等于当前 `bots.ownership_epoch` 的请求通过；管理员、同事、协作者、旧纪元令牌或已冻结/已移交状态均返回 HTTP `403`（`bot_ownership_forbidden` / `ownership_epoch_stale` / `bot_frozen` / `bot_transferred`）并记录分段安全审计事件；个人空间 Bot（`space_type = 'personal'`）零回归不受影响。
2. WHEN Hub 下发 `POST /api/internal/handover/freeze` THEN System SHALL 严格拒绝个人空间 Bot（返回 `403 personal_bot_enterprise_action_forbidden`）；对企业 Bot 在事务锁下将 `enterprise_lifecycle` 置为 `frozen`（保持 `owner_user_id` 与 `ownership_epoch` 不变），立即取消全部运行中/排队 `runs` 与 `subagents`、释放 `bot_run_leases`、暂停 `routines`、禁用 `automation_webhooks`、`external_messaging_bindings` 与 `external_channel_mappings`、过期吊销 `approval_requests`（Bitwarden 与网络审批）、结束活跃 `voice_sessions`、撤销 VNC 控屏、扫描并记录不确定外部副作用（绝不自动重试）；并支持 `POST /api/internal/handover/unfreeze` 恢复。
3. WHEN Hub 下发 `POST /api/internal/handover/export` THEN System SHALL 校验目标继任者有效且异于原所有者、`targetEpoch == expectedSourceEpoch + 1`、原 Bot 处于 `frozen` 且所有运行已排空（零共控窗口），在 `bot_handovers` 登记导出记录并将 Bot 切为 `handover_pending`，仅按严格白名单组装 `SanitizedBotHandoverBundle`（含 profile、业务 instructions、已存 skills、当前纪元 `visibility_class = 'business_approved'` 记忆、强制 `enabled = false` 的暂停例行任务及不确定副作用摘要），排除全部私聊、私密记忆、`process_secrets`、浏览器 Profile、模型覆写与外部绑定；执行隐私分离扫描，若无法确定完全分离则 fail-closed 回滚为 `frozen` 并返回 `409 privacy_separation_uncertain`；否则计算规范化 JSON 的 SHA-256 摘要返回。
4. WHEN 目标员工实例收到 `POST /api/internal/handover/stage-import` THEN System SHALL 校验交接包结构、禁止键、SHA-256 摘要、目标企业与目标所有者一致性（幂等支持重复调用），在事务锁下保留原 `bots.id` 以不可见状态（`status = 'provisioning'`、`enterprise_lifecycle = 'handover_pending'`、`ownership_epoch = target_epoch`）暂存导入：创建全新空白 `bot_dm` 频道与 `context_sessions`、写入 `handover_baseline` 身份修订、按无冲突 slug 导入技能、将 `business_approved` 记忆重置归属并断开前任 `source_outcome_id`、生成 `seq = 1` 新纪元基线记忆快照（防回滚触达前任快照）、写入暂停态例行任务，并在 `bot_handovers` 记为 `staged`。
5. WHEN 目标员工实例收到 `POST /api/internal/handover/activate` 携带 Hub 权威提交回执 `authorityReceipt` THEN System SHALL 校验回执状态为 `committed` 且 `authoritativeEpoch`/`authoritativeOwnerUserId` 匹配后，原子激活 Bot（`status = 'active'`、`enterprise_lifecycle = 'active'`）并完成 `bot_handovers` 记录；激活后前任会话与旧纪元令牌永久失效，且新所有者仅获得该 Bot 独占控制权，不自动继承前任历史 Outcome 的验收权。
6. WHEN 创建企业 Bot、交接在提交前取消/失败/超时，或实例重启/备份恢复 THEN System SHALL：
   - 创建企业 Bot 时必调用 Hub `POST /api/v1/internal/handovers/bots/register` 登记归属与初始纪元；
   - 支持源端 `rollback-export`（回退为 `frozen` 保留源资产）、目标端 `cleanup-staged`（彻底清理暂存数据）、目标端 `reconcile-timeout`（调用 Hub `GET /api/v1/internal/handovers/:id/authority` 查询权威状态决定激活或清理）、源端提交后 `finalize-source-cleanup`（标为 `transferred`、写入 `31 retired_agents` 不可逆撤权与清理重试墓碑并触发运行环境清理）；
   - 实例启动或备份恢复后，在恢复后台任务与外部触发消费前，必先调用 Hub `POST /api/v1/internal/handovers/reconcile-ownership` 完成权威所有权对账，防止脑裂或备份复活旧纪元访问。

### 需求 6：角色模板、Outcome 工作流模板与企业技能/知识资产闭环（`FP-081`）

**用户故事：** 作为企业员工与业务负责人，我希望将经过脱敏检查的优秀机器人角色和工作流提交为企业模板，并在权限允许下安全复用企业模板、一键安装企业技能与挂载知识文件，同时遵守 Hub 下发的强制策略与撤销指令。

#### 验收标准

1. WHEN 员工在个人空间调用 `/api/enterprise/templates/*`、`/api/enterprise/skills/*` 或 `/api/internal/templates/directives` THEN System SHALL 返回 HTTP `403`（`enterprise_templates_disabled` / `enterprise_skills_disabled`）。
2. WHEN 员工发起模板导出预览（`POST /api/enterprise/templates/export-preview`）或提交审核（`POST /api/enterprise/templates/submissions`）THEN System SHALL 运行确定性脱敏器 `TemplateSanitizer`：自动清除私聊、私密记忆（`personal_private`/`scope = user`）、自定义模型 URL、历史输出/证据/评审记录、执行轨迹、凭据、设备与实例绑定字段；扫描并阻断硬编码密钥（API Key/JWT/PEM/Bearer/连接串密码）、本地路径、内网 IP、手机号/身份证/银行卡/邮箱等 PII、未准入插件及工作流任务 DAG 环；服务端提交时必重新执行脱敏校验并计算规范化摘要 `digest`。
3. WHEN 员工浏览企业模板目录、查询提交权限/我的提交、查看企业资产目录或上传/下载企业知识文件（`/api/enterprise/templates/{permissions,assets,submissions/mine,catalog,knowledge-files*}`）THEN System SHALL 经 Hub `/api/v1/templates/*` 鉴权代理并保留文件 SHA-256 校验与内容处置头。
4. WHEN 员工将角色模板导入为独立新 Bot（`/import-bot`）或将工作流模板实例化为新 Outcome（`/instantiate-outcome`）THEN System SHALL 先向 Hub 执行实例化与前置合规检查（`/instantiation-check`、`/preflight-check`），清除任何非法模型/预算绑定，要求显式提供并确认重授权参数（角色槽位映射、插件授权、执行环境、成本归属项目与 `approvalConfirmed = true`），新建归属本人的独立实体（绝不共享他人机器人），并将溯源记录（`TemplateProvenance`）与知识挂载记录（`EnterpriseKnowledgeMount`）持久化到 `enterprise_assets` 表。
5. WHEN 员工浏览企业技能目录、一键安装或卸载企业技能（`/api/enterprise/skills/{catalog,:assetId/install,sync-policy}`）THEN System SHALL 在安装前实时调用 Hub `POST /api/v1/templates/assets/:assetId/install-check`，校验技能内容 SHA-256 摘要，写入路径防穿越的隔离技能目录并同步受管 `saved_skills` 与 `enterprise_assets`（`asset_kind = 'enterprise_skill'`）；卸载时同步清除磁盘与数据库记录并刷新受影响 Bot 投影。
6. WHEN Hub 推送或实例拉取策略/撤销/版本指令（`POST /api/internal/templates/directives` 或 `POST /api/enterprise/templates/directives/pull`）THEN System SHALL 按版本序执行 `pause_active`、`block_new_import`、`require_reauth`、停用技能/知识挂载及刷新插件策略；遇到任何不识别的 `enforcement = "mandatory"` 策略类型时 SHALL 按 fail-closed 立即暂停受影响实体并阻止新导入，直至策略恢复或经 `/provenance/:entityType/:entityId/reauthorize` 重授权确认。

### 需求 7：企业版插件中心 Hub 权限联动、私有插件包与内网 HTTP-MCP（`FP-082`）

**用户故事：** 作为企业安全管理员与员工，我希望企业空间的应用插件中心完全遵循 Hub 白名单策略，禁止员工私自安装未准入插件或自定义 MCP，同时支持一键使用企业上传的私有插件包与内网 HTTP-MCP 服务。

#### 验收标准

1. WHEN System 运行于个人空间 THEN 企业插件策略服务 SHALL 完全旁路（`managed = false`、0 次 Hub 请求、允许用户自由配置插件源与自定义 MCP）。
2. WHEN System 启动于企业空间 THEN System SHALL 异步尽力将内置插件目录元数据（仅 `pluginKey`、中英文名称/描述、分类、组件与版本，绝不含可执行脚本或凭据）同步至 Hub `POST /api/v1/internal/app-plugins/catalog-sync`，同步失败不得阻塞实例启动。
3. WHEN 企业员工浏览插件市场、查看已安装插件或触发插件连接/配置/更新/工具调用 THEN System SHALL 通过 `EnterprisePluginPolicyService` 向 Hub `GET /api/v1/app-plugins/policy` 拉取当前成员有效白名单策略（内存缓存 TTL 可配 `5s–60s` 默认 `30s`，并发 Single-Flight 合并）；遵循 Default-Deny 与 Fail-Closed——Hub 不可达、超时或 5xx 时立即删除过期缓存并置 `policyStatus = "unavailable"`，拒绝放行受控操作并返回 `503 enterprise_plugin_policy_unavailable`。
4. WHEN 企业员工请求安装任意插件 THEN System SHALL 绕过本地缓存，实时向 Hub 发起 `POST /api/v1/app-plugins/:pluginKey/install-check` 校验；仅当 Hub 明确返回 `decision = "ALLOW"` 时放行，否则按 Hub 状态返回 `403 enterprise_plugin_not_authorized`、`409 enterprise_plugin_disabled` 或 `503 enterprise_plugin_policy_unavailable`。
5. WHEN 企业员工尝试添加未准入自定义 MCP、导入第三方插件源/本地包，或使用默认阻断插件（如 `codex-host`、`dsh-web`、`t3-code`、`x-search` 且未在 Hub 放行）THEN System SHALL 拒绝操作并返回 `403 enterprise_custom_mcp_blocked`、`403 enterprise_plugin_source_blocked` 或 `403 enterprise_plugin_not_authorized`。
6. WHEN Hub 授权列表包含企业私有 `.zip` 插件包（`sourceOrigin = "enterprise_custom"`）或企业内网 HTTP-MCP（`sourceOrigin = "enterprise_mcp"`）THEN System SHALL：
   - 对私有插件包从 `packageDownloadPath` 下载并强制校验字节 SHA-256 与 Hub 权威 `packageSha256` 一致，通过 `Spec 010` 路径穿越校验与清单解析后缓存；摘要不匹配时 fail-closed 拒装；
   - 对内网 HTTP-MCP 自动合成为标准 `PluginDefinition`（`transport = "http"`、`auth = none|token|oauth`、中文本地化与个人凭据配置引导），个人访问令牌仅加密保存在本人实例 `plugin_connections`，不与他人共享。
7. WHEN Hub 发布 `APP_PLUGIN_POLICY_CHANGED`、`TOOL_SUSPENDED` 或 `MEMBER_REVOKED` 指令 THEN System SHALL 立即清空插件策略缓存、强制刷新有效策略，阻断被撤权插件的新工具调用（返回 `403 enterprise_plugin_revoked`）并停止对应活跃运行时与重建 Bot 技能投影，同时保留用户本地历史凭据且始终允许用户断开连接、移除账号或卸载插件（`canUninstall = true`）。

## 非功能需求

### 非功能需求 1：性能（工程预期目标，需实测口径验证）

1. WHEN System 运行于企业员工实例模式（外接 PG17）THEN 内嵌 PG17 进程数 SHALL 为 `0`（硬约束）；`worker` 容器常驻空闲内存 `< 40 MB`、冷启动至 `/api/v0/health` 返回 `ready` 时间 `< 100 ms`（不含外部 DB 首次建表时间）以及相较既有方案 `5–10 倍` 的单机员工实例承载密度提升均为**工程预期目标**（非已实测承诺，须在交付前按统一压测口径实测验真）。
2. WHEN 高并发入站请求经由 Hub 反向代理到达 THEN Ed25519 本地签名验证（公钥命中 5 分钟缓存）工程预期目标 P99 耗时 `< 1 ms`（须基准压测验证），Shadow Session 命中内存缓存路径 SHALL 零数据库写入。
3. WHEN 多协程并发读取企业插件策略或同步同一 Shadow Session THEN Single-Flight 合并机制 SHALL 保证同键并发只触发 1 次上游 Hub 请求或数据库 upsert。

### 非功能需求 2：可靠性

1. WHEN Hub 网络抖动、超时（默认模型/协作 `10s`、插件策略 `5s`、私有包下载 `15s`）或返回 5xx THEN System SHALL 严格执行 fail-closed 暂停/拒绝语义，绝不复用过期放行缓存、绝不回退个人模型或个人服务器，并在 Hub 恢复后支持状态自愈与对账。
2. WHEN 离职交接过程遭遇进程重启、网络超时或重复回调 THEN System SHALL 依赖 `bot_handovers` 状态机、PG 事务咨询锁（`pg_advisory_xact_lock`）与幂等键保证至多一次激活、零双活共控窗口，并可通过 `reconcile-timeout` 与 `reconcile-ownership` 收敛至 Hub 权威状态。
3. WHEN 发生企业模式数据写入或出站协作同步 THEN `82 enterprise_collab_events` 与 `77 model_usage_records` SHALL 通过唯一业务键（`(direction, enterprise_id, dedupe_key)` 与 `invocation_id`）实现投递与上报的严格幂等。

### 非功能需求 3：可维护性

1. WHEN 后续演进 Hub 协议（H1 → H2 → H3）或新增企业策略指令类型 THEN System SHALL 将所有 Hub 通信封装在独立适配模块内（空间与双前缀配置、Ed25519 鉴权、模型客户端、协作客户端、模板与技能客户端、插件策略客户端），禁止业务路由直接拼接原始 Hub URL 或散落读取旧前缀环境变量。
2. WHEN 排查企业接入、验签失败、策略拦截、离职交接或插件撤权问题 THEN System SHALL 输出结构化 `tracing` 日志（携带 `trace_id`、`enterprise_id`、`instance_id`、`bot_id`、`ownership_epoch`、`error_code`）并写入关键安全审计事件，且严禁在任何日志或错误响应中打印令牌、私钥、凭据明文或私聊正文。

## 成功定义

- 覆盖率：`FP-077`、`FP-078`、`FP-079`、`FP-080`、`FP-081`、`FP-082`、`FP-097` 共 7 项功能对账条目 100% 具备对应需求、设计章节、人话版任务与自动化验收测试。
- 兼容性：向全新 Rust `worker` 容器注入老版 `OUTCOMEGO_*` 环境变量与 `x-outcomego-hub-*` Ed25519 代理请求头后，无需改造老版 OutcomeGo Hub 即可完成建连、验签、模型授权、跨员工委派与插件策略同步。
- 隔离性：个人模式零 Hub 调用零回归；企业模式单所有者拦截、旧纪元阻断、模型写接口 403、断连不回退、出站脱敏与模板脱敏全部通过红队越权与泄漏测试用例。
- 轻量化：企业模式 `worker` 容器实测内嵌 PG17 进程数为 `0`（硬约束），常驻内存 `< 40 MB`、冷启动 `< 100 ms` 与 `5–10 倍` 承载密度提升等工程预期目标按实测口径采集数据并形成基线报告。
