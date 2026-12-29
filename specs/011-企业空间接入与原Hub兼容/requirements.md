# 需求文档 - 企业空间接入与新代 BotSeat Hub 协作（2026-12-22 废止旧 Hub 兼容）

状态：DONE（2026-12-22 架构收敛实施与复核通过；2026-12-29 补齐跨实例委派回推事件）

> **2026-12-22 变更摘要**：依据 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) 决议 1，**不再考虑旧版 OutcomeGo Hub 兼容过渡（后续 Hub 将按新代纯 Rust 架构重写）**。本 Spec 正式将 `FP-097` 中的 `OUTCOMEGO_*` / `x-outcomego-*` 双前缀、双发模式、`native → pi` 上报映射及旧 TS 跨代交接标记为**免实现（`CANCELLED`）**；仅保留面向新代 BotSeat Hub 的唯一标准单前缀（`BOTSEAT_*` / `x-botseat-hub-*`）Ed25519 验签、Shadow Session、企业零启内嵌 PG17 与企业零启 `pi-model-bridge` 约束。

## 简介

BotSeat 面向个人与企业两类使用形态提供统一客户端和后端运行时：个人空间直连独立部署的 BotSeat Server；企业空间则通过新代 BotSeat Hub 完成组织身份认证、统一模型供给、跨员工协作治理、机器人离职交接、模板/技能/知识资产分发与企业插件准入控制。

当前在推进 BotSeat Rust 轻量化双容器重写（`worker` + `computer`）过程中，聚焦四项核心诉求：

1. **双模式零回归与企业强合规**：个人模式必须保持零配置、零 Hub 依赖、零额外网络请求；企业模式必须默认执行严格 fail-closed 策略，Hub 断连、启动对账失败或授权未确认时立即暂停受影响任务并阻断后台消费，绝不自动回退个人服务器或个人模型。
2. **新代 BotSeat Hub 纯单前缀协议与零额外进程开销**：全新 Rust `worker` 容器严格采用唯一标准 `BOTSEAT_*` 环境变量与 `x-botseat-hub-*` / `x-botseat-*` 请求头，支持 Ed25519 公钥轮转验签与 Shadow Session 同步，并在企业模式下零启动内嵌 PG17（0 进程）与零启动 `pi-model-bridge`（0 进程）。
3. **单所有者独占与安全协作闭环**：严格落实“一个机器人同一时间只有一个所有者，可共享模板、可跨员工委派、不可共享机器人，员工离职可完整交接给指定继任者独占使用”的产品边界，确保私聊、私密记忆、个人凭据与本地文件绝不随协作摘要、模板提交或离职交接泄漏。
4. **全链路资产与插件集中治理**：将模型、角色/工作流模板、企业技能、知识文件及企业插件中心（含私有 `.zip` 插件包与内网 HTTP-MCP）统一纳入 Hub 策略与实时指令控制。

## 术语表

- **System**：基于 Rust 重写的 BotSeat 员工端运行时（包含 `botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker`、`botseat-messaging`、`botseat-plugins`、`botseat-daemon` 及与 `computer` 容器的协同层）。
- **BotSeat Hub**：独立仓库维护的企业控制面平台，负责组织身份源、企业模型网关、目录与委派协调、离职交接权威仲裁、模板/技能/插件策略下发与审计。
- **Personal Space（个人空间）**：唯一由 `BOTSEAT_SERVER_KIND` 判定为 `personal`（`spaceKind = "personal"`），直连独立 BotSeat Server，不触发任何 Hub 调用，允许用户自主管理模型与插件。
- **Enterprise Employee Instance（企业员工实例）**：唯一由 `BOTSEAT_SERVER_KIND`（或任一 `BOTSEAT_HUB_*`/`BOTSEAT_ENTERPRISE_ID` 企业信号）判定为 `enterprise_employee_instance`（`spaceKind = "enterprise"`），由 Hub 分配给单个员工的独占运行实例，必须连接企业外部 PostgreSQL 17 且不启动内嵌数据库。
- **Shadow Session（影子会话）**：针对已通过 Hub Ed25519 反向代理验签的企业成员，在本地 `01 users` / `02 sessions` 表幂等创建的影子记录，使下游外键与查询保持兼容，而 Hub 始终为唯一身份权威。
- **Ownership Epoch（所有权纪元）**：`bots.ownership_epoch` 整数版本号（初始为 `1`），每次完成企业机器人离职交接激活时严格递增 `+1`，用于彻底作废前任会话、令牌与历史上下文访问。
- **OriginChain（原始发起链）**：跨员工委派转派时不可篡改的溯源链，固定记录 `originInitiatorUserId`、`originOutcomeRef` 与 `originScopeCeiling`，转派只允许单调收紧资源范围并防环路。
- **Fail-Closed（故障关闭）**：企业模式下，当 Hub 不可达、验签失败、策略未确认、启动所有权对账失败、权限被撤回或存在未知强制策略时，System 拒绝放行或暂停受影响任务与后台消费，绝不降级到过期放行缓存或个人模式能力。

## 范围说明

### In Scope

- `FP-077`：个人/企业分服连接语义、空间上下文与认证配置申报、运行时可变 `policyState` 与强制客户端能力门禁（`426`）、空间隔离分区键规范化、标准单前缀 `BOTSEAT_*` / `x-botseat-hub-*` Ed25519 验签（含 `keyId` 轮转）、Shadow User/Session 幂等同步、企业模式零启内嵌 PG17 与零启 `pi-model-bridge`、Hub 断连 fail-closed 暂停与切回个人空间状态清理。
- `FP-078`：企业统一模型治理（16 个能力槽统一走 Hub 授权与网关、禁止自定义模型与写接口 `403` 拦截、视图模型字段清除、断连不回退个人模型、副作用人工确认恢复、只读脱敏本人 Token 用量与批量幂等用量上报）。
- `FP-079`：企业目录脱敏代理、企业频道绑定与增量同步、跨员工 Outcome 委派全生命周期、转派 `OriginChain` 环路与范围上限校验、低风险自动接单规则、严格白名单出站脱敏器、入站事件与撤权中止回执、最小离职交接清单同步与离线继任恢复。
- `FP-080`：企业机器人单所有者数据隔离守卫（`BotOwnershipGuard`）、立即冻结与不确定副作用扫描、两阶段离职交接导出/暂存导入/激活/清理（含 `31 retired_agents` 墓碑与移出原群成员关系）/回滚/超时与启动 Fail-Closed 所有权对账、原 Outcome 验收权阻断。
- `FP-081`：企业角色模板与 Outcome 工作流模板导出预览/确定性脱敏/提交审核/目录浏览、独立新 Bot 导入（统一 Hub 登记与 4xx 回滚）与强制重授权 Outcome 实例化、`TemplateProvenance` 与企业技能/知识文件挂载闭环、Hub 策略指令实时执行与未知强制策略 fail-closed。
- `FP-082`：企业版插件中心 Hub 权限联动（默认拒绝 + 短缓存 Single-Flight + 断连不复用）、启动内置目录元数据同步、安装前实时 `install-check`、运行时工具调用拦截、策略撤销实时停止连接、企业私有 `.zip` 插件包 SHA-256 校验下载与内网 HTTP-MCP 自动合成接入。

### Out of Scope

- BotSeat Hub 仓库自身的管理后台 UI、组织架构、租户计费报表与内部数据库实现（由独立 Hub 仓库维护）。
- 客户端视觉与页面布局实现细节（归属 `Spec 012` 与 `Spec 014`）。
- 个人空间自定义 LLM 服务商适配细节与个人插件市场通用机制（分别归属 `Spec 008` 与 `Spec 010`）。

## 需求

### 需求 1：个人/企业分服连接、多端身份隔离与断连保护（`FP-077`）

**用户故事：** 作为同时可能使用个人空间与企业空间的员工，我希望通过明确的分服连接入口区分个人服务器与企业 Hub，且在企业连接中断或策略变更时严格隔离任务、凭据和费用，以便防止企业数据泄漏或误走个人资源。

#### 验收标准

1. WHEN System 启动于默认个人模式（唯一按 `BOTSEAT_SERVER_KIND` 判定，无任何企业环境变量信号）THEN System SHALL 将 `serverKind` 设为 `personal`、`spaceKind` 设为 `personal`，遵循配置的认证模式（`required` 或 `disabled`），并在全生命周期内发起 0 次 Hub 网络请求。
2. WHEN System 运行于企业员工实例模式（`BOTSEAT_SERVER_KIND = "enterprise_employee_instance"` 或存在 `BOTSEAT_HUB_URL`/`BOTSEAT_ENTERPRISE_ID`/`BOTSEAT_HUB_INSTANCE_TOKEN`）THEN System SHALL 强制将有效认证模式锁定为 `required`（忽略 `disabled` 配置），并在 `GET /api/auth/config` 与 `GET /api/v0/client-bootstrap` 中实时返回来自运行时可变状态 `EnterpriseRuntimePolicy` 的 `SpaceContextView`、`policyState`（缺少 `hubUrl`、`enterpriseId` 或断连/对账未通过时为 `paused_unverified`）、生效强制客户端能力并集与 `MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES`。
3. WHEN 客户端请求企业受控接口且未携带 `x-botseat-client-capabilities` 请求头或缺少生效强制能力并集（本地基线 `space_isolation_v1`、`hide_model_settings_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1` ∪ 当运行时 `policyState` 为 `restricted_expired` 或 `exiting` 时的 `enterprise_exit_notice_v1` ∪ Hub 动态下发强制能力集）中的任一项 THEN System SHALL 以 HTTP `426` 与错误码 `enterprise_capability_missing`（附 `missingCapabilities` 列表）拒绝访问。
4. WHEN 客户端或托管 Web 生成本地缓存、会话或凭据分区 THEN System SHALL 提供确定性的 `SpacePartitionKey` 规范化规则 `<spaceKind>|<normalizedServerOrigin>|<enterpriseIdOrPersonal>|<userId>` 与 64 位小写 SHA-256 摘要，确保同机多空间、多企业或多用户间状态绝对隔离。
5. WHEN 企业连接中断、Hub 不可达、连续指令拉取失败或启动所有权对账失败 THEN System SHALL 自动将运行时 `policyState` 降级为 `paused_unverified`，阻断后台任务消费与受影响企业运行，且 SHALL NOT 自动回退到个人服务器、个人模型或本地历史放行缓存。
6. WHEN 用户主动切回个人服务器或退出企业空间 THEN System SHALL 要求客户端清理企业会话与企业态缓存，仅恢复原个人配置，且不得携带企业任务、企业凭据或企业费用归属进入个人空间。

### 需求 2：新代 BotSeat Hub 单前缀安全接入与企业模式零额外进程运行（`FP-077`）

**用户故事：** 作为企业运维与平台架构师，我希望全新 Rust `worker` 容器通过干净、单一标准的 `BOTSEAT_*` / `x-botseat-hub-*` 契约接入新代 BotSeat Hub，且企业模式下零启动内嵌 PG17 与 `pi-model-bridge`，以便实现高密度、低内存的轻量部署。

#### 验收标准

1. WHEN System 解析企业环境变量 THEN System SHALL 仅识别标准单前缀 `BOTSEAT_*`（涵盖 `BOTSEAT_SERVER_KIND`、`BOTSEAT_DB_MODE`、`BOTSEAT_HUB_URL`、`BOTSEAT_ENTERPRISE_ID`、`BOTSEAT_ENTERPRISE_NAME`、`BOTSEAT_INSTANCE_ID`、`BOTSEAT_HUB_INSTANCE_TOKEN`、`BOTSEAT_HUB_PUBLIC_KEY_PEM`、`BOTSEAT_ENTERPRISE_OWNER_USER_ID`、`BOTSEAT_CONTROL_TOKEN`、`BOTSEAT_ENTERPRISE_PLUGIN_POLICY_TTL_MS`、`BOTSEAT_ENTERPRISE_SENSITIVE_TERMS`）及 `DATABASE_URL`。
2. WHEN System 运行于企业员工实例模式 THEN `botseat-worker-init`（PID 1）SHALL 在执行 `initdb` 前校验有效外部 `DATABASE_URL`：缺失或指定 `embedded` 时立即 Fail-Closed 非零退出；有效时完全跳过内嵌 PG17 初始化与启动（0 进程、0 内存），由 `botseat-daemon` 统一面向外部 PG17 执行幂等 `sqlx` 迁移，并保证 `pi-model-bridge` 严禁启动（0 进程、0 内存）。
3. WHEN 企业模式下入站请求携带 `x-botseat-hub-{context,signature,key-id}` 反向代理签名头 THEN System SHALL 使用静态配置公钥 PEM 或从 `GET /api/v1/internal/signing-public-key`（附 `x-hub-internal-token`）动态拉取并缓存 5 分钟（支持按 `keyId` 平滑轮转）的 Ed25519 公钥校验签名、校验 `issuedAt` 在 `±5 分钟` 时钟偏移窗口内、校验 `enterpriseId` 与可选辅助头 `x-botseat-enterprise-id`/`x-botseat-member-id` 一致性（冲突返 `400`）；个人模式下 SHALL 彻底忽略一切 Hub 代理头。
4. WHEN Hub 代理身份通过 Ed25519 验签 THEN System SHALL 幂等在 `01 users`（`id TEXT PK`、`is_shadow = true`）与 `02 sessions`（`id TEXT PK`、`source = 'hub_shadow'`、24 字节 CSPRNG 随机令牌哈希且绝不对客户端暴露）中维护本地影子记录，并结合 5 分钟内存 TTL 缓存与并发 Single-Flight 去重避免高频写库。
5. WHEN System 与 Hub 进行双向通信 THEN System SHALL 严格分离用户鉴权头 `Authorization: Bearer` 与实例内部令牌 `x-hub-internal-token` / `BOTSEAT_CONTROL_TOKEN`（禁止互换复用），出站仅使用规范 `x-botseat-*` / `x-hub-*` 头并如实上报 `runtimeEngine = "native" | "acp"`。
6. WHEN Hub 调用 `GET /health`、`GET /api/v0/health`、`GET /api/v0/client-bootstrap` 以及 `/api/internal/execution-environments/*`、`/api/internal/handover/*`、`/api/internal/enterprise/collab/*`、`/api/internal/templates/directives`，或员工实例向 Hub 调用 `/api/v1/internal/handovers/{bots/register,reconcile-ownership,:id/authority}` 与 `/api/v1/me/computers/*` THEN System SHALL 完整提供规范路径、鉴权与响应语义，并向 Hub 申报执行环境能力集。

### 需求 3：企业统一模型治理、断连不回退与只读 Token 用量（`FP-078`）

**用户故事：** 作为企业管理者与员工，我希望企业空间内全部 AI 能力统一使用 Hub 下发的企业模型，员工端彻底隐藏模型配置并仅展示本人在当前企业的只读 Token 用量，以便保障合规、成本归集与零绕过。

#### 验收标准

1. WHEN System 运行于企业空间 THEN System SHALL 对全部模型、服务商、凭据、生图/语音/转写模型及 `executorProfiles` 写接口返回 HTTP `403` 与错误码 `enterprise_model_managed_by_hub`；对 `FeatureSettings` 仅允许修改非模型开关，拒绝任何 `plannerModel`/`reviewerModel`/`utilityModel`/`routineModel` 写入。
2. WHEN System 在企业空间返回配置与业务视图 THEN System SHALL 自动清除底层 provider、model、推理覆写、计费单价与密钥字段，且 `GET /api/workspace/model-policy` 恒定返回 `allowModelConfiguration = false`、`hideModelSettings = true`、`modelSourceMode = "hub_managed"`。
3. WHEN 企业空间内触发任意 16 个能力槽的模型或网页工具调用 THEN System SHALL 先调用 Hub `POST /api/v1/models/authorize-invocation` 获取短周期执行租约，再经 Hub 统一网关执行；模板、历史配置、ACP 及后台任务均不得绕过 Hub。
4. WHEN Hub 模型授权或网关返回不可达、预算耗尽、策略未确认、ACP 准入拒绝或所有者已撤权 THEN System SHALL 按 fail-closed 暂停或拒绝当前运行（绝不回退个人模型或本地服务商）；若存在未确认外部副作用，SHALL 转入 `paused_needs_verification` 状态并支持所有者通过 `POST /api/v0/runs/:id/verification` 提交人工确认决策。
5. WHEN 员工查询 `GET /api/workspace/token-usage` 或本机 CLI 查询 `GET /api/internal/workspace/token-usage` THEN System SHALL 从 Hub `GET /api/v1/me/token-usage` 获取并经严格 8 字段白名单脱敏后仅返回本人在当前企业的只读 Token 汇总；企业空间访问 `GET /api/workspace/token-usage/details` SHALL 返回 `403 enterprise_model_managed_by_hub`。
6. WHEN 企业空间模型调用完成 THEN System SHALL 将标准化用量落库 `77 model_usage_records`（以 `invocation_id` 幂等去重）并批量异步上报至 Hub `POST /api/v1/models/usage-reports`。

### 需求 4：企业目录、企业频道绑定、跨员工 Outcome 委派与出站脱敏（`FP-079`）

**用户故事：** 作为企业员工，我希望能够通过企业目录和企业频道与同事协作，向同事委派 Outcome 子任务并按规则接收低风险委派，同时保证我的私聊、私人记忆、凭据和本地文件绝不外泄。

#### 验收标准

1. WHEN System 运行于个人模式且收到任何 `/api/enterprise/collab/*` 或 `/api/internal/enterprise/collab/*` 请求 THEN System SHALL 立即返回 HTTP `403` 与错误码 `enterprise_collab_disabled`。
2. WHEN 企业员工查询目录 `GET /api/enterprise/collab/directory` THEN System SHALL 经 Hub `/api/v1/collab/directory` 拉取并清洗每一条成员记录，强制置 `controllableBot = false`、移除任何远端 Bot 标识或直连链接，且 `guest` 成员强制 `delegatable = false`。
3. WHEN 员工查看、增量同步或发送企业频道消息（`/api/enterprise/collab/channels*`）THEN System SHALL 将频道绑定与同步游标持久化到 `79 enterprise_channel_bindings`，通过 Hub `/api/v1/collab/channels/*` 收发消息，且发消息时 SHALL NOT 创建本地多 Bot 接力 `ChannelRound` 或唤醒同事机器人。
4. WHEN 员工发起委派、接收/收窄/拒绝委派、转派委派、上报进度、提交交付或验收/打回返工（`/api/enterprise/collab/delegations*`）THEN System SHALL 将本地委派状态持久化到 `80 enterprise_delegations` 并与 Hub 强一致同步（决策与验收前先做本地状态机预校验）；转派操作 SHALL 校验 `OriginChain` 环路与不可变发起人/Outcome，且 `allowedResources` 与 `projectId` 严格受限于原始范围上限；验收操作 SHALL 携带 `expectedAcceptanceLockVersion` 乐观锁。
5. WHEN 员工配置低风险自动接单规则（`/api/enterprise/collab/auto-accept-rules*`）THEN System SHALL 先向 Hub `/api/v1/collab/auto-accept-policy` 校验企业允许自动接单且风险级别上限为 `low`，规则持久化到 `81 enterprise_delegation_rules` 并同步至 Hub；Hub 禁止或不可达时 fail-closed 拒绝自动接单。
6. WHEN System 通过任意路径向外提交委派交付、进度或最小交接清单 THEN System SHALL 执行严格白名单出站脱敏器（`OutboundCollabSanitizer`），拦截任何含私聊/私密记忆/凭据/原始文件/本地绝对路径/思考链/模型定价的键名、来源类型或文本模式，违规即返回 `400 outbound_privacy_violation`。
7. WHEN Hub 通过 `/api/internal/enterprise/collab/{events,revocations}` 推送协作事件或撤权指令 THEN System SHALL 基于 `82 enterprise_collab_events` 的复合唯一键 `(direction, enterprise_id, dedupe_key)` 幂等去重；遇到撤权指令时立即中止受影响委派与运行并向 Hub `/api/v1/collab/revocations/abort-ack` 回传确认回执；同时支持基于 `83 enterprise_assets` 同步与拉取最小交接清单实现离职后继任者离线续接。

### 需求 5：机器人单所有者数据隔离与两阶段离职交接协议（`FP-080`）

**用户故事：** 作为企业管理者与接手离职同事工作的继任员工，我希望企业机器人严格遵循单所有者独占，离职时能按无共控窗口的两阶段协议将同一机器人安全交接给指定继任者，彻底切断前任访问且不带入前任私密数据。

#### 验收标准

1. WHEN 任何针对 Bot 的访问到达 THEN System SHALL 执行 `BotOwnershipGuard`：仅允许 `bots.owner_user_id == actor.user_id`、`enterprise_lifecycle == 'active'` 且请求头 `x-botseat-ownership-epoch`（若提供）等于当前 `bots.ownership_epoch` 的请求通过；越权、旧纪元、冻结或已移交状态均返回对应 `403`/`409` 错误码并记录企业安全审计事件 `bot.ownership.denied`。
2. WHEN Hub 下发 `POST /api/internal/handover/freeze` THEN System SHALL 严格拒绝个人空间 Bot（`403 personal_bot_enterprise_action_forbidden`）；对企业 Bot 在 PG 咨询锁下将 `enterprise_lifecycle` 置为 `frozen`，立即取消运行与子代理、释放 `bot_run_leases`、暂停 `routines`、禁用 `automation_webhooks` 与 `external_messaging_bindings`、吊销 `approval_requests`、结束活跃 `voice_sessions`、撤销 VNC 控屏、扫描并记录不确定外部副作用（绝不自动重试）；支持 `/unfreeze` 恢复。
3. WHEN Hub 下发 `POST /api/internal/handover/export` THEN System SHALL 校验继任者有效且异于原所有者、`targetEpoch == expectedSourceEpoch + 1`、原 Bot 处于 `frozen` 且所有运行已排空，在 `78 bot_handovers` 登记导出记录并将 Bot 切为 `handover_pending`，仅按严格白名单组装 `SanitizedBotHandoverBundle`，执行隐私分离扫描（存疑则回滚 `frozen` 返 `409 privacy_separation_uncertain`）并计算规范化 SHA-256 摘要返回。
4. WHEN 目标员工实例收到 `POST /api/internal/handover/stage-import` THEN System SHALL 要求显式外部权威目标所有者（请求 `expectedTargetOwnerUserId` 或实例配置 `BOTSEAT_ENTERPRISE_OWNER_USER_ID`，绝不自证取值），校验禁止键、SHA-256 摘要与企业一致性（幂等支持重复调用），以不可见态暂存导入：创建空白 `bot_dm` 频道与 `context_sessions`、写入 `handover_baseline` 身份修订、按无冲突 slug 导入技能、导入 `business_approved` 记忆并断开前任 `source_outcome_id`、生成 `seq = 1` 新纪元基线记忆快照、写入暂停态例行任务。
5. WHEN 目标员工实例收到 `POST /api/internal/handover/activate` 携带 Hub 权威提交回执 `authorityReceipt` THEN System SHALL 校验回执 `status == "committed"` 且企业/所有者/纪元匹配后原子激活 Bot；激活后前任旧会话与旧纪元令牌永久失效，且新所有者不自动继承前任历史 Outcome 的验收权（`403 outcome_acceptance_forbidden`）。
6. WHEN 创建企业 Bot、交接回滚/超时/源端清理，或实例重启/备份恢复 THEN System SHALL：
   - 创建企业 Bot（普通创建与角色模板导入共用统一逻辑）时必调用 Hub `POST /api/v1/internal/handovers/bots/register` 登记真实 `ownership_epoch`：瞬时故障写入 `82 enterprise_collab_events` outbox 重试（严禁吞错），永久拒绝（4xx）回滚删除刚创建的 Bot 不留半成品；
   - 支持源端 `rollback-export`、目标端 `cleanup-staged`、目标端 `reconcile-timeout`、源端 `finalize-source-cleanup`（标为 `transferred`、移除原群聊 `channel_members` 并释放群任务、写入 `31 retired_agents` 不可逆撤权与清理重试墓碑）；
   - 实例启动或备份恢复后，在开放后台任务队列消费前，必先经有界退避重试调用 Hub `POST /api/v1/internal/handovers/reconcile-ownership` 完成权威所有权对账；若重试耗尽仍无法确认权威，SHALL 进入 Fail-Closed（`policyState = paused_unverified`、阻断后台消费并返回 `authority_unverified`）。

### 需求 6：角色模板、Outcome 工作流模板与企业技能/知识资产闭环（`FP-081`）

**用户故事：** 作为企业员工与业务负责人，我希望将经过脱敏检查的优秀机器人角色和工作流提交为企业模板，并在权限允许下安全复用企业模板、一键安装企业技能与挂载知识文件，同时遵守 Hub 下发的强制策略与撤销指令。

#### 验收标准

1. WHEN 员工在个人空间调用 `/api/enterprise/templates/*`、`/api/enterprise/skills/*` 或 `/api/internal/templates/directives` THEN System SHALL 返回 HTTP `403`（`enterprise_templates_disabled` / `enterprise_skills_disabled`）。
2. WHEN 员工发起模板导出预览或提交审核 THEN System SHALL 运行确定性脱敏器 `TemplateSanitizer`：自动清除私聊、私密记忆、模型配置、执行轨迹、凭据、设备与实例绑定字段；阻断硬编码密钥、本地路径、内网 IP、PII、企业敏感词、未准入插件及工作流任务 DAG 环；服务端提交时必重新执行脱敏校验并计算规范化 `digest`。
3. WHEN 员工浏览模板目录、资产目录、我的提交或上传/下载企业知识文件 THEN System SHALL 经 Hub `/api/v1/templates/*` 鉴权代理并校验 SHA-256 完整性。
4. WHEN 员工导入角色模板或实例化工作流模板 THEN System SHALL 先向 Hub 执行实例化与前置合规检查，剥除非法模型覆写，工作流实例化强制校验重授权参数（`approvalConfirmed = true`、`projectId`、`executionEnvironmentId`、非空 `roleSlotMappings`），并将 `template_provenance` 与 `knowledge_mount` 持久化到 `83 enterprise_assets`。
5. WHEN 员工安装或卸载企业技能 THEN System SHALL 安装前实时调用 Hub `install-check`、强验 `contentSha256`、防路径穿越落隔离目录并同步 `saved_skills` 与 `83 enterprise_assets`；卸载时同步清除磁盘与数据库记录。
6. WHEN Hub 推送或实例拉取策略指令 THEN System SHALL 按序应用资产暂停/撤销、动态更新运行时 `policyState` 与强制能力集、刷新插件策略；遇到任何未识别的 `enforcement = "mandatory"` 策略类型时 SHALL 按 fail-closed 立即暂停受影响实体，直至经 `/reauthorize` 重授权确认。

### 需求 7：企业版插件中心 Hub 权限联动、私有插件包与内网 HTTP-MCP（`FP-082`）

**用户故事：** 作为企业安全管理员与员工，我希望企业空间的应用插件中心完全遵循 Hub 白名单策略，禁止员工私自安装未准入插件或自定义 MCP，同时支持一键使用企业上传的私有插件包与内网 HTTP-MCP 服务。

#### 验收标准

1. WHEN System 运行于个人空间 THEN 企业插件策略服务 SHALL 完全旁路（`managed = false`、0 次 Hub 请求）。
2. WHEN System 启动于企业空间 THEN System SHALL 异步尽力将内置插件目录元数据同步至 Hub `POST /api/v1/internal/app-plugins/catalog-sync`，同步失败不阻塞实例启动。
3. WHEN 企业员工浏览插件市场或操作插件 THEN System SHALL 通过 `EnterprisePluginPolicyService` 向 Hub `GET /api/v1/app-plugins/policy` 拉取有效白名单策略（TTL 裁剪区间 `5s–60s` 默认 `30s` + Single-Flight）；Hub 不可达、超时或 5xx 时立即清除过期缓存并置 `policyStatus = "unavailable"`，返 `503 enterprise_plugin_policy_unavailable`。
4. WHEN 企业员工请求安装插件 THEN System SHALL 绕过本地缓存，实时向 Hub 发起 `POST /api/v1/app-plugins/:pluginKey/install-check`；仅 `decision = "ALLOW"` 放行。
5. WHEN 企业员工尝试添加未准入自定义 MCP、第三方插件源或默认阻断插件（`codex-host`、`dsh-web`、`t3-code`、`x-search`）THEN System SHALL 拒绝并返回 `403 enterprise_custom_mcp_blocked`、`403 enterprise_plugin_source_blocked` 或 `403 enterprise_plugin_not_authorized`。
6. WHEN Hub 授权列表包含企业私有 `.zip` 插件包（`enterprise_custom`）或内网 HTTP-MCP（`enterprise_mcp`）THEN System SHALL 强验 `.zip` 字节 SHA-256 与路径防穿越并解析 `plugin.json`；对内网 HTTP-MCP 自动合成标准定义并经加密个人凭据发起真实 JSON-RPC HTTP 调用；对未挂载本地执行宿主的非 MCP 插件调用 SHALL 返回 `501 plugin_runtime_unavailable` 并记为 `failed`（严禁返回假成功）。
7. WHEN Hub 发布 `APP_PLUGIN_POLICY_CHANGED`、`TOOL_SUSPENDED` 或 `MEMBER_REVOKED` 指令 THEN System SHALL 立即清空插件策略缓存、停用受影响活跃连接、阻断新调用（`403 enterprise_plugin_revoked`），并始终保留员工卸载与移除本地凭据的入口（`canUninstall = true`）。

## 非功能需求

1. **轻量化与性能**：企业员工实例模式内嵌 PG17 进程数恒为 `0`、`pi-model-bridge` 进程数恒为 `0`；Ed25519 公钥 5 分钟缓存 + Shadow Session 5 分钟缓存 + Single-Flight 并发合并保证热路径零多余写库与上游风暴。
2. **可靠性与 Fail-Closed**：Hub 网络抖动、超时或 5xx 时严格执行 Fail-Closed，绝不复用过期放行缓存或回退个人模式；后台周期同步严禁吞错，连续拉取指令失败自动将 `policyState` 降级为 `paused_unverified`；启动所有权对账失败阻断后台消费直至自愈恢复。
3. **可维护性与审计**：所有 Hub 通信收口于独立模块，所有越权与拦截操作输出结构化 `tracing` 日志并落库脱敏安全审计事件，绝不打印令牌、私钥、凭据明文或私聊正文。

## 成功定义

- 覆盖率：`FP-077` ～ `FP-082` 共 6 项功能对账条目 100% 具备对应需求、设计章节、任务清单与真实临时 PG17 + 本地 HTTP Mock Hub 端到端黑盒验收测试；`FP-097` 如实标注 `CANCELLED`。
- 隔离性：个人模式零 Hub 调用零回归；企业模式单前缀验签、动态 426 门禁、模型写 403、断连不回退、出站与模板脱敏、双用户两阶段离职交接与回滚、启动对账 Fail-Closed、插件默认拒绝与私有包/HTTP-MCP 全部通过实机自动化测试。
