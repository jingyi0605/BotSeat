# 设计文档 - 企业空间接入与 Hub 协作（2026-12-22 废止旧 Hub 兼容）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 1. **废止老版 OutcomeGo Hub 过渡兼容（`FP-097` 减负）**：统一移除 `OUTCOMEGO_*` 环境变量回退、`x-outcomego-hub-*` / `x-outcomego-*` 请求头、`BOTSEAT_HUB_COMPAT_PROFILE=dual|outcomego` 与 `native → pi` 引擎名映射；所有入站/出站协议收敛为新代 BotSeat Hub 唯一标准单前缀 `BOTSEAT_*` / `x-botseat-hub-*`。
> 2. **联动 `Spec 004/008` 企业零开销约束**：企业模式除继续保证内嵌 PG17 零启动（0 进程、0 内存）外，同步保证 `pi-model-bridge` 零启动（0 进程、0 内存），全部推理直连纯 Rust `PureRustGateway` → BotSeat Hub 统一网关。

## 1. 概述

### 1.1 目标

- 在不引入任何 Hub 私有源码、不破坏个人空间零配置独立运行的前提下，为 Rust 双容器架构（`worker` + `computer`）构建完整的企业空间接入与治理适配层；
- 通过统一的 **双前缀兼容解析层（`BOTSEAT_*` / `OUTCOMEGO_*`、`x-botseat-*` / `x-outcomego-*`）**、Ed25519 反向代理验签、Shadow Session 与企业模式零启动内嵌 PG17，实现全新 Rust `worker` 容器对原 OutcomeGo Hub 的零改造接入，支撑 Hub H1–H3 平滑演进；
- 严格基于 [Spec 002 83 表单一事实源](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 PG17 物理表（`01 users`、`02 sessions`、`07 bots`、`31 retired_agents`、`77 model_usage_records`、`78 bot_handovers`、`79 enterprise_channel_bindings`、`80 enterprise_delegations`、`81 enterprise_delegation_rules`、`82 enterprise_collab_events`、`83 enterprise_assets`）实现模型治理、跨员工委派与出站脱敏、两阶段离职交接、模板/技能/知识资产闭环以及企业插件中心权限联动；
- 在全部企业安全边界（客户端能力门禁、模型断连不回退、单所有者与纪元守卫、隐私分离扫描、出站与模板脱敏、插件默认拒绝、未知强制策略拦截）全面落实 **Fail-Closed** 工程铁律。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-077`：分服连接、多端身份隔离与断连保护）
- `requirements.md` 需求 2（`FP-097`：原 OutcomeGo Hub 双向向前兼容与企业模式零启内嵌 PG17）
- `requirements.md` 需求 3（`FP-078`：企业统一模型治理、断连不回退与只读 Token 用量）
- `requirements.md` 需求 4（`FP-079`：企业目录、企业频道绑定、跨员工 Outcome 委派与出站脱敏）
- `requirements.md` 需求 5（`FP-080`：机器人单所有者数据隔离与两阶段离职交接协议）
- `requirements.md` 需求 6（`FP-081`：角色模板、Outcome 工作流模板与企业技能/知识资产闭环）
- `requirements.md` 需求 7（`FP-082`：企业版插件中心 Hub 权限联动、私有插件包与内网 HTTP-MCP）
- `requirements.md` 非功能需求 1–3（性能、可靠性、可维护性）

### 1.3 技术约束

- **后端与核心库**：Rust（Edition 2024，MSRV `1.86+`）、`tokio`、`axum`、`tower`、`reqwest`（`rustls-tls`）、`ed25519-dalek`（Ed25519 验签）、`sha2`（规范化 SHA-256 摘要）、`regex`（脱敏扫描）、`sqlx`（PG17 异步读写与事务咨询锁）、`tracing`
- **双模式数据库托管与迁移分工**：空间模式**唯一按 `BOTSEAT_SERVER_KIND`（回退 `OUTCOMEGO_SERVER_KIND`）判定**（不引入额外空间模式环境变量）。`worker` 容器 PID 1 **仅管理进程生命周期与信号转发**：当判定为 `enterprise_employee_instance` 时，在 `initdb` 前必须校验外部 `DATABASE_URL` 存在，缺失则 Fail-Closed 立即终止退出；存在则完全跳过内嵌 PostgreSQL 17 进程初始化与启动（0 进程、0 内存）。数据库 `sqlx` 迁移统一由 **`botseat-daemon` 启动阶段幂等执行**（PID 1 不跑迁移），且在恢复后台任务与外部触发消费前必须先完成与 Hub 的权威所有权对账。
- **数据存储**：严格引用 [Spec 002 83 表单一事实源](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 定义的 **83 张 PG17 物理表**（含 `users.id`/`sessions.id` 统一 `TEXT` 兼容非 UUID 外部身份、独立墓碑表 `31 retired_agents`、`enterprise_channel_bindings.after_sequence`、`enterprise_delegations.acceptance_lock_version`、`enterprise_collab_events` 复合唯一键 `(direction, enterprise_id, dedupe_key)`），不新建未登记表、不跨仓直连 Hub 内部数据库。
- **鉴权与安全**：企业模式恒定强制 `auth_mode = required`；面向 Hub 代理流量采用 Ed25519 公钥验签（5 分钟内存缓存 + `keyId` 轮转 + `±5 分钟` 时钟窗口，入站按完整同源头组校验、冲突即 `400` 拒绝）；严格分离用户 `Authorization: Bearer` 与实例 `x-hub-internal-token`（绝不互换复用）；面向 Hub 内部回调采用 `BOTSEAT_CONTROL_TOKEN` / `OUTCOMEGO_CONTROL_TOKEN` 恒定时间比对；企业接口强制校验 `x-botseat-client-capabilities`（生效集合 = 本地基线 ∪ `restricted_expired`/`exiting` 时的 `enterprise_exit_notice_v1` ∪ Hub 动态强制能力集）。
- **外部依赖**：独立维护的 BotSeat Hub（含原 OutcomeGo Hub），仅通过 [docs/hub-protocol-contract.md](docs/hub-protocol-contract.md) 定义的公开 HTTP/JSON 契约通信

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph Clients["多端客户端（Spec 012 / Spec 014）"]
        Client["Desktop / Hosted Web / Mobile\n携带 x-botseat-client-capabilities\n与 SpacePartitionKey 隔离分区"]
    end

    subgraph Hub["BotSeat Hub / 原 OutcomeGo Hub（独立仓库）"]
        HubProxy["Hub 反向代理\n签发 Ed25519 x-botseat-hub-* / x-outcomego-hub-*"]
        HubModel["模型治理与统一网关\n/api/v1/models/* & /api/v1/me/token-usage"]
        HubCollab["企业协作控制面\n/api/v1/collab/*"]
        HubTpl["模板/资产/技能/插件控制面\n/api/v1/templates/* & /api/v1/app-plugins/*"]
        HubOrch["离职交接与执行环境编排器"]
    end

    subgraph Worker["容器 1：worker（企业模式：0 内嵌 PG17）"]
        Pid1["Rust PID 1（仅管生命周期）\n企业缺外部DB于initdb前Fail-Closed\n有效外部DB跳过PG17并拉起daemon"]
        subgraph CoreLayer["crates/botseat-core::enterprise"]
            SpaceCfg["SpaceEnvResolver\nBOTSEAT_* 优先回退 OUTCOMEGO_*"]
            Guards["能力门禁 / 模型守卫 / 所有权守卫\n出站脱敏器 / 模板脱敏器 / 策略判定"]
        end
        subgraph ServerLayer["crates/botseat-server::enterprise"]
            HubAuth["HubProxyAuthMiddleware\nEd25519 验签 + Shadow Session"]
            UserRoutes["员工端企业路由\n/api/workspace/*\n/api/enterprise/{collab,templates,skills}/*"]
            InternalRoutes["Hub 内部控制路由\n/api/internal/{handover,enterprise/collab,templates,execution-environments}/*"]
        end
        subgraph Adapters["企业协议适配器与服务层"]
            ModelCli["HubModelClient & UsageMeter\n(botseat-messaging)"]
            CollabSvc["Channel / Delegation / Manifest\n(botseat-server + worker)"]
            HandoverSvc["Revocation / Exporter / Importer\n(botseat-server + db)"]
            TplSkillSvc["Template / Skill / PolicyGuard\n(botseat-server + worker)"]
            PluginPol["EnterprisePluginPolicyService\n(botseat-plugins)"]
        end
    end

    ExtPg[("企业外部 PostgreSQL 17（Spec 002 83 表）\nusers(TEXT) / sessions(TEXT) / bots / retired_agents\nbot_handovers / model_usage_records / enterprise_*")]
    Computer["容器 2：computer\n(8790 控制面 / 沙箱排空与清理)"]

    Client -->|企业空间经 Hub 代理| HubProxy
    HubProxy --> HubAuth
    HubAuth --> UserRoutes
    HubOrch --> InternalRoutes
    Pid1 --> ServerLayer
    UserRoutes & InternalRoutes --> Guards
    Guards --> Adapters
    Adapters --> ExtPg
    ModelCli --> HubModel
    CollabSvc --> HubCollab
    TplSkillSvc & PluginPol --> HubTpl
    HandoverSvc & InternalRoutes --> Computer
```

#### 双模式零开销边界

- **个人模式（`spaceKind = "personal"`）**：`HubProxyAuthMiddleware` 直接放行且忽略一切 Hub 请求头；`HubModelClient`、`EnterpriseHubCollabClient`、`EnterpriseHubTemplateClient` 工厂均返回 `None`；`EnterprisePluginPolicyService` 返回 `managed = false` 旁路结果；所有 `/api/enterprise/*` 与 `/api/internal/enterprise/*` 路由恒定返 `403`；单所有者与模型写拦截直接跳过，个人体验零回归、零额外开销。
- **企业模式（`spaceKind = "enterprise"`）**：装配全部企业适配服务，所有外部调用与策略门禁统一执行 Fail-Closed。

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core::enterprise` | 纯领域结构与无 IO 规则：双前缀环境变量模型、`SpacePartitionKey` 与 SHA-256、能力矩阵协商、模型错误归类、出站协作脱敏器、模板脱敏器与 DAG 环检测、交接包校验与规范化摘要、`OriginChain` 校验、未知强制策略检测 | 原始配置、请求载荷、能力列表、模板/交接 JSON | 规范化领域对象、脱敏结果或强类型领域错误 |
| `crates/botseat-db::enterprise` | PG17 仓储封装：`users`/`sessions` 影子 upsert、`bots` 咨询锁与所有权校验、`bot_handovers` 状态迁移、`model_usage_records` 幂等入库、`enterprise_channel_bindings`、`enterprise_delegations`、`enterprise_delegation_rules`、`enterprise_collab_events`（入站/出站统一）与 `enterprise_assets`（模板溯源/技能安装/知识挂载/交接清单） | 领域写入命令与事务上下文 | 持久化实体、幂等去重结果、审计事件 |
| `crates/botseat-server::enterprise` | `HubProxyAuthMiddleware`（Ed25519 + 公钥缓存 + Shadow Session Single-Flight）、`assert_enterprise_client_capabilities`（`426` 门禁）、员工端路由（`/api/workspace/*`、`/api/enterprise/*`）与 Hub 内部控制路由（`/api/internal/{handover,enterprise/collab,templates,execution-environments,workspace}/*`） | HTTP 请求、Hub 代理/内部回调请求 | 规范化 JSON 响应、脱敏视图与安全错误信封 |
| `crates/botseat-messaging::hub_gateway` | `HubModelClient`（授权租约 + 16 能力槽统一网关调用 + 批量用量上报 + 只读用量查询）与 `WorkspaceModelGuard`（写拦截与 8 类视图模型字段清除） | `EnterpriseModelInvocationEnvelope`、推理/转写/生图/网页请求 | Hub 授权结果、流式/同步响应、脱敏用量视图 |
| `crates/botseat-plugins::enterprise_policy` | `EnterprisePluginPolicyService`（Default-Deny 策略缓存 + Single-Flight + 断连清缓存、`catalog-sync`、实时 `install-check`、运行时拦截、Pathway 3 私有 `.zip` SHA-256 校验下载、Pathway 4 内网 HTTP-MCP 定义合成） | 成员身份、`pluginKey`、Hub 策略与指令 | `EffectiveEnterprisePluginPolicy`、合成/校验后 `PluginDefinition` 或拦截错误 |
| `crates/botseat-worker::enterprise_sync` | 异步后台任务：企业模型用量批量上报（`model_usage_records`）、出站协作事件与交接清单重试投递（`enterprise_collab_events`）、启动内置插件目录元数据同步、启动所有权与技能磁盘对账、定时拉取模板策略指令 | PG 持久队列与启动钩子 | 幂等同步回执、本地状态收敛与事件广播 |

### 2.3 关键流程

#### 2.3.1 分服连接、空间申报与强制能力门禁（`FP-077`）

1. 客户端在服务器地址页区分个人直连与勾选“连接到企业”（直连 Hub）；托管 Web 则直接请求自身访问域名的 `/api/auth/config` 与 `/api/v0/client-bootstrap`。
2. 服务端根据 `ServerSpaceConfig` 返回 `serverKind`、`space`、`SpaceContextView` 与 `compatibility`（含 `MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES`）；企业模式下强制 `mode = "required"`，且在缺少 `hubUrl` 或 `enterpriseId` 时将 `policyState` 标为 `paused_unverified`。
3. 客户端按 `<spaceKind>|<normalizedServerOrigin>|<enterpriseIdOrPersonal>|<userId>` 生成隔离分区键（SHA-256），每次请求企业路由时在 `x-botseat-client-capabilities` 声明客户端能力集。
4. 服务端中间件 `assert_enterprise_client_capabilities` 计算生效强制能力并集：`MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES`（`space_isolation_v1`、`hide_model_settings_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1`）∪（当 `policyState` 为 `restricted_expired` 或 `exiting` 时强制追加 `enterprise_exit_notice_v1`）∪ Hub 动态下发的强制能力集；客户端缺失并集内任一项即返回 `426 enterprise_capability_missing`。
5. 若运行期间 Hub 失联，服务端将任务置为暂停态并返回 fail-closed 错误；客户端显示断连暂停横幅，绝不自动切换个人服务器。

#### 2.3.2 双前缀解析、Ed25519 验签、Shadow Session 与零启内嵌 PG17（`FP-097`）

1. 空间模式唯一由 `SpaceEnvResolver` 按 `BOTSEAT_SERVER_KIND`（缺失回退 `OUTCOMEGO_SERVER_KIND`）判定（首检旧前缀仅记录 1 次脱敏告警）。`worker` 容器 PID 1 仅管理生命周期：判定为 `enterprise_employee_instance` 后在 `initdb` 前校验外部 `DATABASE_URL`，缺失则 Fail-Closed 立即退出；存在则完全跳过内嵌 PG17 进程并拉起 `botseat-daemon`。由 **`botseat-daemon` 统一执行外部库 `sqlx` 迁移**，并在恢复后台任务队列/轮询消费前，先调用 Hub `POST /api/v1/internal/handovers/reconcile-ownership` 完成权威所有权对账。
2. 企业入站请求到达 `HubProxyAuthMiddleware`：
   - **完整同源头组校验**：检查标准组 `x-botseat-hub-{context,signature,key-id}` 与历史组 `x-outcomego-hub-{context,signature,key-id}`，严禁跨组混拼（例如标准 `context` 配历史 `signature`）；若新旧两套头同时出现且存在任意值冲突，直接以 HTTP **`400`（`conflicting_hub_headers`）** 拒绝，绝不静默覆盖；仅有其一缺失另一项亦直接拒绝；
   - **认证职责硬分离**：用户级调用由 `Authorization: Bearer`（或上述经 Ed25519 验签的 Hub 代理头）承载；实例级内部请求严格由 `x-hub-internal-token`（跨仓调 Hub）或 `BOTSEAT_CONTROL_TOKEN`/`OUTCOMEGO_CONTROL_TOKEN`（Hub 回调实例）承载，二者严禁互换复用；
   - 通过配置公钥 PEM 或缓存 5 分钟的 `GET /api/v1/internal/signing-public-key`（按 `keyId` 匹配）使用 `ed25519-dalek` 校验 `base64url(signature)` 对原始 `context` 头字节的签名；
   - 解码 `base64url(context)` JSON，校验 `enterpriseId`、`memberId`、`sessionId`、`authVersion`、`issuedAt`（`|now - issuedAt| <= 5 min`），并校验若存在辅助身份头（`x-botseat-*` / `x-outcomego-*` / `x-enterprise-*`）必须同源且与签名上下文一致，冲突一律返 `400`。
3. 验签通过后调用 `ensure_hub_proxy_shadow_session`：命中 `(memberId, sessionId)` 5 分钟内存缓存则零写库；未命中则经 Single-Flight 合并，幂等 upsert `01 users`（`id TEXT PK = memberId`，直接兼容 Hub 非 UUID 外部身份，`is_shadow = true`）与 `02 sessions`（`id TEXT PK = sessionId`，`source = 'hub_shadow'`，随机不可导出令牌哈希，有效期 24 小时）。
4. 出站调用 Hub 时，根据 `BOTSEAT_HUB_COMPAT_PROFILE`（默认 `dual` 双发，与 `Spec 001` 对齐，可切 `botseat` 或 `outcomego`）构造标准及旧版兼容头（含 `x-outcomego-capability-slot`、`x-outcomego-invocation-id`），并将内部原生运行引擎 `native` 在 `dual`/`outcomego` 档位对老 Hub 兼容上报为 `pi`。

#### 2.3.3 企业模型授权、统一网关执行、副作用确认与只读用量（`FP-078`）

1. 企业空间内所有配置写路由统一前置 `WorkspaceModelGuard::assert_model_config_writable`，对服务商/模型/凭据/生图/语音/转写/`executorProfiles` 及 `FeatureSettings` 模型覆写字段一律拦截返 `403 enterprise_model_managed_by_hub`。
2. 任意 16 个能力槽触发模型调用前，先组装 `EnterpriseModelInvocationEnvelope`（含 `invocationId`、`ownerUserId`、`botId`、`ownershipEpoch`、`capability`、`runtimeEngine`——内部 `native` 在 `dual`/`outcomego` 兼容档位上报为 `pi`、`costBearer`、`sideEffectPending`）请求 Hub `POST /api/v1/models/authorize-invocation`。
3. 获得短周期执行租约 `executionLeaseId` 与 `gatewayUrl` 后，携带 `X-Hub-Execution-Lease`、`X-BotSeat-Capability-Slot`、`X-BotSeat-Invocation-Id`（在 `dual`/`outcomego` 档位同步附带旧版兼容头 `x-outcomego-capability-slot`、`x-outcomego-invocation-id`）调用 Hub 统一网关（`/v1/chat/completions`、`/v1/audio/transcriptions`、`/v1/images/*`、`/v1/web/{search,fetch}`）。
4. 若 Hub 不可达、预算耗尽、策略未确认或返回未确认外部副作用，立即按 `ModelErrorCategory` 阻断或转入 `paused_safe` / `paused_budget` / `paused_needs_verification`，绝不回退个人模型；`paused_needs_verification` 由所有者调用 `POST /api/v0/runs/:id/verification` 显式确认后继续或终止。
5. 调用完成后本地写入 `model_usage_records`（`invocation_id` 唯一），由 `botseat-worker` 批量异步上报至 `POST /api/v1/models/usage-reports`；员工查看 `GET /api/workspace/token-usage` 时经 Hub `GET /api/v1/me/token-usage` 获取并经白名单脱敏输出。

#### 2.3.4 跨员工 Outcome 委派、转派范围校验、出站脱敏与撤权中止（`FP-079`）

1. 发起委派：校验当前为企业空间、操作者身份合法且目标不是 `guest`，构造幂等键向 Hub `POST /api/v1/collab/delegations` 创建委派，并在本地 `enterprise_delegations` 落盘（`direction = 'outbound'`）。
2. 接收与自动接单：收到 Hub 推送或轮询的 `delegation.received` 事件时，经 `enterprise_collab_events`（`direction = 'inbound'`，`hub_event_id` 唯一）去重入库；若命中本地已启用且与 Hub `auto-accept-policy` 均允许的 `enterprise_delegation_rules` 低风险规则，则自动接单并绑定本人执行 Bot；否则进入 `pending_acceptance` 等待员工手工接单、收窄范围接单或拒绝。
3. 转派守卫：接收方转派（`POST /api/enterprise/collab/delegations/:id/forward`）时，先执行 `validate_forward_delegation_origin_chain`，强制校验 `originInitiatorUserId` 与 `originOutcomeRef` 不变、`allowedResources` 为原始上限的子集、不得跨出原始 `projectId` 且不超过 `maxForwardDepth`。
4. 交付与出站脱敏：提交进度、交付摘要或最小交接清单前，必经 `OutboundCollabSanitizer`：先检禁止键片段与顶层/引用字段白名单，再正则扫私钥/API Token/Bearer/明文密码/本地绝对路径/CoT 标签/私密上下文标记，再核验本地引用 `outcome_evidence` 来源非私聊/私密记忆/未批准本地文件；任一不通过直接返 `400 outbound_privacy_violation`。
5. 验收与撤权：发起方验收/打回返工必带 `expectedAcceptanceLockVersion` 乐观锁；收到 `member.revoked`/`project.member_removed`/`member.offboarded`/`delegation.revoked` 指令时，立即取消本地关联委派与运行，标出不确定副作用项，并向 Hub `/api/v1/collab/revocations/abort-ack` 回传确认。

#### 2.3.5 两阶段离职交接与跨代兼容协议（`FP-080` & `FP-097`）

```mermaid
sequenceDiagram
    participant Hub as BotSeat Hub / 原 OutcomeGo Hub
    participant Src as 源员工实例 (Rust/旧版)
    participant Dst as 目标员工实例 (Rust worker)

    Hub->>Src: 1. POST /api/internal/handover/freeze
    Src-->>Hub: 冻结成功 (取消运行/停例行/吊销审批/扫描不确定副作用)
    Hub->>Src: 2. POST /api/internal/handover/export
    Src->>Src: 白名单组装 + 隐私分离扫描 + SHA-256
    Src-->>Hub: SanitizedBotHandoverBundle (v1 / Portable Archive v1)
    Hub->>Dst: 3. POST /api/internal/handover/stage-import
    Dst->>Dst: 验签/SHA-256 + 保留原 bot_id 不可见态 + 空白 bot_dm + seq=1 快照
    Dst-->>Hub: status = "staged"
    Hub->>Hub: 4. Hub 权威事务提交 (ownershipEpoch + 1)
    Hub->>Dst: 5. POST /api/internal/handover/activate (含 authorityReceipt)
    Dst->>Dst: 原子激活 active + epoch = source + 1
    Dst-->>Hub: lifecycleStatus = "active"
    Hub->>Src: 6. POST /api/internal/handover/finalize-source-cleanup
    Src->>Src: 标为 transferred + 触发沙箱清理
    Src-->>Hub: lifecycleStatus = "transferred"
```

- **创建登记、失败回滚与防脑裂**：
  - 企业模式下新建 Bot 时，必须先调用 Hub `POST /api/v1/internal/handovers/bots/register` 登记 `(botId, enterpriseId, ownerUserId, ownershipEpoch=1, instanceId)`，确保 Hub 持有权威台账；
  - 步骤 2 隐私分离扫描不确定或步骤 3/4 取消时，Hub 调用源端 `rollback-export`（恢复 `frozen` 保留源资产）与目标端 `cleanup-staged`（清除未激活暂存）；步骤 6 源端清理同步写入 `31 retired_agents` 不可逆撤权墓碑并记录待重试清理项；
  - 步骤 5 超时时，目标端通过 `reconcile-timeout` 调用 Hub `GET /api/v1/internal/handovers/:id/authority` 查询权威回执收敛；
  - 实例启动或备份恢复后，在恢复后台任务与外部触发消费前，必须先调用 Hub `POST /api/v1/internal/handovers/reconcile-ownership` 完成全量企业 Bot 权威对账，防止脑裂或备份复活旧纪元访问。
- **跨代交接兼容**：导出/导入层同时兼容标准 `SanitizedBotHandoverBundle`（JSON schema v1）与 `Portable Archive v1` 信封转换，确保旧版 TS 员工实例 ↔ 新版 Rust `worker` 之间双向无损离职交接。

#### 2.3.6 模板脱敏提交、强制重授权实例化与企业技能/知识资产闭环（`FP-081`）

1. 导出预览与提交：`TemplateSanitizer` 对源 Bot 或已验收 Outcome 递归移除所有禁止字段（私聊、私密记忆、模型 URL、历史输出/证据/评审、凭据、实例与设备 ID），扫描 8 类密钥正则、6 类本地/内网路径正则、4 类 PII 正则、企业敏感词、未准入插件与工作流任务 DAG 环；存在 blocker 时禁止提交；提交到 Hub 前服务端强制重跑脱敏并计算规范化 `digest`。
2. 模板实例化：导入角色模板（`/import-bot`）或实例化工作流（`/instantiate-outcome`）前调用 Hub `instantiation-check` 与 `preflight-check`，剥除任何非法模型/预算覆写，校验 `WorkflowReauthInput` 中角色槽位、插件授权、执行环境、成本归属项目与 `approvalConfirmed = true`；生成归属本人的独立 Bot 或 Outcome，并在 `enterprise_assets` 登记 `asset_kind = 'template_provenance'` 及对应 `knowledge_mount`。
3. 企业技能装卸：安装时实时调用 Hub `POST /api/v1/templates/assets/:assetId/install-check`，校验 `contentSha256`，经路径越界检查写入受控隔离目录并更新 `saved_skills` 与 `enterprise_assets`（`asset_kind = 'enterprise_skill'`）。
4. 实时策略指令：接收 Hub 推送 `/api/internal/templates/directives` 或主动拉取 `/directives/pull`，按版本单调应用指令；遇到不在 `KNOWN_MANDATORY_POLICY_TYPES` 中的 `mandatory` 策略时，立即将关联实体切为 `paused_by_policy` 并阻断新导入。

#### 2.3.7 企业版插件中心 Hub 权限联动、私有插件包与内网 HTTP-MCP（`FP-082`）

1. 实例启动后异步调用 `POST /api/v1/internal/app-plugins/catalog-sync` 上报内置目录元数据（失败最多重试 1 次，绝不阻塞启动）。
2. 市场列表、连接管理与工具调用前均经 `EnterprisePluginPolicyService::get_effective_policy`（`5s–60s` 可配缓存默认 `30s`，同 `(enterpriseId, memberId)` 并发 Single-Flight 合并）；任何网络失败/超时/5xx 立即清除旧缓存并转入 `policyStatus = "unavailable"`（Fail-Closed）。
3. 安装任何插件前必执行无缓存的实时 `POST /api/v1/app-plugins/:pluginKey/install-check`，仅 `decision == "ALLOW"` 放行。
4. 聚合企业目录时，针对 `sourceOrigin = "enterprise_custom"` 下载私有 `.zip` 包并强校验字节 SHA-256 与路径安全后缓存；针对 `sourceOrigin = "enterprise_mcp"` 自动合成标准 `PluginDefinition`（`transport = "http"`），其个人 Token/OAuth 凭据独立加密保存在本实例 `plugin_connections`。
5. 收到 `APP_PLUGIN_POLICY_CHANGED`/`TOOL_SUSPENDED`/`MEMBER_REVOKED` 指令时立即清空缓存、刷新策略、停止被撤权连接并重建 Bot 插件技能投影，同时保留用户卸载与移除本地历史凭据的入口。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7

- `SpaceEnvResolver`（`botseat-core`）：集中解析 `BOTSEAT_*` / `OUTCOMEGO_*` 双前缀配置与 `BOTSEAT_HUB_COMPAT_PROFILE`，生成只读 `ServerSpaceConfig`、`SpaceContextView` 与 `AuthConfigResponse`。
- `HubProxyAuthMiddleware`（`botseat-server`）：执行 Ed25519 公钥获取/缓存/轮转、签名与时间窗校验、辅助身份头一致性校验及 Shadow User/Session 并发安全同步。
- `EnterpriseCapabilityGate`（`botseat-server`）：校验 `x-botseat-client-capabilities`，拦截缺少强制能力的旧客户端并返回 `426`。
- `WorkspaceModelGuard` & `HubModelClient`（`botseat-messaging`）：执行模型写接口 403 守卫、8 类视图字段清除、16 能力槽 Hub 授权与统一网关转发、副作用确认恢复、只读 Token 用量白名单脱敏与批量上报。
- `EnterpriseCollabEngine`（`botseat-server` + `botseat-worker`）：封装目录脱敏代理、企业频道增量同步、委派全生命周期、`OriginChain` 校验、低风险自动接单、出站脱敏器 `OutboundCollabSanitizer`、撤权中止回执与最小交接清单续接。
- `BotOwnershipGuard`、`BotRevocationService`、`BotHandoverExporter` & `BotHandoverImporter`（`botseat-server` + `botseat-db`）：保障企业 Bot 单所有者独占与纪元校验，执行冻结、不确定副作用扫描、隐私分离导出、不可见暂存导入、权威激活、回滚与对账。
- `TemplateSanitizer`、`EnterpriseTemplateService`、`EnterpriseSkillService` & `PolicyScheduleGuard`（`botseat-server` + `botseat-worker`）：执行模板脱敏与 DAG 校验、重授权实例化、企业技能 SHA-256 安装与知识挂载、未知强制策略 fail-closed 执行。
- `EnterprisePluginPolicyService`（`botseat-plugins`）：执行企业插件中心 Default-Deny 策略缓存、实时安装门禁、运行时拦截、私有 `.zip` 校验下载与内网 HTTP-MCP 定义合成。

### 3.2 数据结构

覆盖需求：1、2、3、4、5、6、7

#### 3.2.1 `ServerSpaceConfig` 与 `SpaceContextView`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `server_kind` | `Enum(personal \| enterprise_employee_instance)` | 是 | 本地实例角色 | 默认 `personal` |
| `space_kind` | `Enum(personal \| enterprise)` | 是 | 当前空间类型 | 由 `server_kind` 推导 |
| `enterprise_id` | `Option<String>` | 否 | 企业唯一标识 | 企业模式通常为 UUID |
| `enterprise_name` | `Option<String>` | 否 | 企业展示名称 | 仅展示 |
| `hub_url` | `Option<String>` | 否 | Hub 根地址（去除尾部 `/`） | 仅 `http`/`https` |
| `instance_id` | `Option<String>` | 否 | 员工实例标识 | 注入自 Hub 编排 |
| `hub_instance_token` | `Option<SecretString>` | 否 | 实例调用 Hub 的内部令牌 | 严禁写入日志 |
| `enterprise_owner_user_id` | `Option<String>` | 否 | 绑定的企业员工成员 ID | 企业模式单所有者基线 |
| `policy_state` | `Enum(active \| paused_unverified \| revoked \| restricted_expired \| exiting)` | 是 | 空间策略状态 | 缺配置或断连时 `paused_unverified` |
| `compat_profile` | `Enum(dual \| botseat \| outcomego)` | 是 | Hub 出站头兼容档位（对应 `BOTSEAT_HUB_COMPAT_PROFILE`） | 默认 `dual`（双发，与 `Spec 001` 对齐） |

#### 3.2.2 `VerifiedHubProxyIdentity`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `enterprise_id` | `String` | 是 | 签名上下文中的企业 ID | 必须等于 `space.enterprise_id` |
| `member_id` | `String` | 是 | 企业成员 ID（映射本地影子 `users.id`） | 非空字符串/UUID |
| `session_id` | `String` | 是 | Hub 会话 ID（映射本地影子 `sessions.id`） | 非空字符串/UUID |
| `auth_version` | `u64` | 是 | Hub 鉴权版本号 | 有限整数 |
| `member_type` | `String` | 是 | 成员类型（默认 `MEMBER`） | 非空 |
| `trace_id` | `String` | 否 | 跨仓链路追踪 ID | 注入 `tracing` span |
| `issued_at` | `DateTime<Utc>` | 是 | 签名签发时间 | `abs(now - issued_at) <= 300s` |

#### 3.2.3 `EnterpriseModelInvocationEnvelope` 与 `WorkspaceModelPolicyView`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `invocation_id` | `Uuid` | 是 | 单次调用全局幂等键 | 对应 `model_usage_records.invocation_id` |
| `space_mode` | `Enum(personal \| enterprise)` | 是 | 空间模式 | 企业调用必为 `enterprise` |
| `owner_user_id` | `String` | 是 | 触发调用的员工成员 ID | 非空 |
| `bot_id` | `Option<Uuid>` | 否 | 关联 Bot ID | 有 Bot 时校验 `ownership_epoch` |
| `ownership_epoch` | `i32` | 是 | Bot 所有权纪元 | `>= 1` |
| `capability` | `ModelCapabilitySlot`（16 枚举值） | 是 | 能力槽标识 | `chat` ～ `cli` |
| `runtime_engine` | `Enum(native \| acp)` | 是 | 本地执行引擎类型 | `acp` 强制 `hub_managed`；`native` 在 `dual`/`outcomego` 兼容档位向老 Hub 上报为 `"pi"` |
| `cost_bearer` | `Option<CostBearerRef>` | 否 | 部门/项目/委派费用归属 | 企业模式由 Hub 验真 |
| `side_effect_pending` | `bool` | 是 | 是否存在未确认外部副作用 | `true` 时触发确认门禁 |

#### 3.2.4 `OriginChain` 与 `SanitizedDelegationDeliveryPayload`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `origin_initiator_user_id` | `String` | 是 | 原始发起人 ID | 转派不可修改 |
| `origin_outcome_ref` | `String` | 是 | 原始 Outcome 引用 | 转派不可修改 |
| `origin_scope_ceiling` | `DelegationScope` | 是 | 原始资源范围上限 | 子委派只允许收窄 |
| `hop_count` | `u32` | 是 | 当前转派跳数 | 不得超过 `maxForwardDepth` |
| `summary_text` | `String` | 是 | 出站交付摘要 | `<= 12,000` 字符，经敏感正则校验 |
| `authorized_evidence_refs` | `Vec<DelegationAuthorizedEvidenceRef>` | 是 | 已授权证据摘要引用 | `evidence_restricted = true` 时强制清空 |
| `uncovered_gaps` | `Vec<String>` | 是 | 未覆盖缺口说明 | 每项 `<= 1,000` 字符 |
| `pending_verification_items` | `Vec<PendingVerificationItem>` | 是 | 需人工确认外部副作用项 | 非空时置 `needs_verification = true` |

#### 3.2.5 `SanitizedBotHandoverBundle`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `schema_version` | `u32` | 是 | 交接包版本 | 固定为 `1`（兼容 `Portable Archive v1` 映射） |
| `handover_id` | `Uuid` | 是 | 交接事务唯一标识 | 对应 `bot_handovers.handover_id` |
| `bot_id` | `Uuid` | 是 | 原企业机器人 ID | 目标端激活后保持不变 |
| `enterprise_id` | `String` | 是 | 所属企业 ID | 源/目标一致校验 |
| `target_epoch` | `i32` | 是 | 目标所有权纪元 | `>= 2` 且等于 `expectedSourceEpoch + 1` |
| `bundle_sha256` | `String` | 是 | 规范化 JSON 的 SHA-256 | 64 位小写 hex |
| `profile` & `business_instructions` | `Struct` & `String` | 是 | 角色外观与业务指令 | 严禁含 `inferenceProvider`/`inferenceModel`/`defaultDirectory` |
| `saved_skills` / `business_memories` / `paused_routines` | `Vec<...>` | 是 | 仅业务白名单资产 | 记忆仅限 `business_approved`；例行任务全部 `enabled = false` |
| `uncertain_side_effects` | `Vec<UncertainSideEffect>` | 是 | 冻结时扫描出的未决外部副作用 | 严禁自动重试，仅展示人工核验 |

#### 3.2.6 `EnterpriseAssetRecord`（映射到 `Spec 002` 表 83 `enterprise_assets`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `Uuid` | 是 | 主键（UUID v7） | PK |
| `enterprise_id` | `String` | 是 | 所属企业 ID | 索引 |
| `owner_user_id` | `String` | 是 | 归属员工 ID（`TEXT`） | 索引 |
| `bot_id` | `Option<Uuid>` | 否 | 关联 Bot ID | 技能/模板溯源可选关联 |
| `asset_kind` | `Enum(template_provenance \| enterprise_skill \| knowledge_mount \| handover_manifest)` | 是 | 资产类别 | 区分 4 类企业下发/溯源记录 |
| `entity_type` / `entity_id` | `Option<String>` | 否 | 关联本地实体（`bot`/`outcome`/`routine`/`workspace`） | 联合索引 |
| `asset_key` / `asset_version` / `policy_version` | `String` / `String` / `Option<String>` | 是 | Hub 侧资产/模板/清单键名、资产版本与策略版本 | 幂等唯一约束 |
| `policy_status` | `Enum(active \| review_required \| paused_by_policy \| paused_by_auth \| suspended_by_policy \| uninstalled)` | 是 | 当前策略生效状态 | 策略指令驱动流转 |
| `content_sha256` / `local_rel_path` | `Option<String>` | 否 | 内容完整性校验摘要与本地挂载相对路径 | 技能/知识下载强校验 |
| `metadata` | `JSONB` | 是 | 溯源明细、挂载扩展信息或最小交接清单正文 | 结构化存储，默认 `'{}'` |

#### 3.2.7 `EffectiveEnterprisePluginPolicy`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `managed` | `bool` | 是 | 是否受企业 Hub 托管 | 个人模式恒为 `false` |
| `policy_status` | `Enum(synced \| unavailable)` | 是 | 策略同步状态 | 异常即 `unavailable`（Fail-Closed） |
| `policy_version` | `Option<i64>` | 否 | Hub 策略版本号 | 变更时驱逐旧缓存 |
| `allow_custom_mcp` | `bool` | 是 | 是否允许自定义 MCP | 企业默认 `false` |
| `allow_custom_plugin_sources` | `bool` | 是 | 是否允许第三方插件源/本地包 | 企业默认 `false` |
| `allowed_plugins` | `Map<String, HubEffectivePluginItem>` | 是 | 当前部门白名单插件（含 `enterprise_custom` 与 `enterprise_mcp`） | `pluginKey` 小写归一化 |

### 3.3 接口契约

覆盖需求：1、2、3、4、5、6、7（全量路径、请求头、错误码与样例载荷详见补充文档 [docs/hub-protocol-contract.md](docs/hub-protocol-contract.md)）

#### 3.3.1 空间配置、客户端引导与健康探针

- 类型：`HTTP REST`
- 路径：`GET /health`、`GET /api/v0/health`、`GET /api/auth/config`、`GET /api/v0/client-bootstrap`
- 输入：标准 HTTP 请求；企业模式下可选携带 `x-botseat-hub-*` / `x-outcomego-hub-*` 代理签名头
- 输出：`AuthConfigResponse`、`SpaceContextView`、`policyState`、强制能力列表与执行环境能力列表
- 校验：企业模式永远返回 `mode = "required"`；未配置 Hub 信息时 `policyState = "paused_unverified"`
- 错误：`401 unauthorized`、`426 enterprise_capability_missing`

#### 3.3.2 企业模型策略、只读用量与副作用确认

- 类型：`HTTP REST`（员工端 + 内部控制面）
- 路径：`GET /api/workspace/model-policy`、`GET /api/workspace/token-usage`、`GET /api/workspace/token-usage/details`、`POST /api/v0/runs/:id/verification`、`GET /api/internal/workspace/token-usage`
- 输入：有效认证会话或内部控制令牌、`window` 参数、确认决策体 `{ decision, note? }`
- 输出：脱敏后的策略视图与只读本人 Token 汇总；`/details` 在企业模式固定拒绝
- 校验：前置 `assert_enterprise_client_capabilities`
- 错误：`403 enterprise_model_managed_by_hub`、`426 enterprise_capability_missing`、`503 hub_unreachable`

#### 3.3.3 跨员工协作与内部事件回调

- 类型：`HTTP REST`
- 路径：
  - 员工端：`/api/enterprise/collab/{directory,channels,channels/:id/sync,channels/:id/messages,delegations,delegations/:id/{decision,forward,progress,deliver,acceptance},auto-accept-rules*,outcomes/:id/handover-manifest,handover-manifests/:id/resume,outbox/flush}`
  - Hub 内部回调：`/api/internal/enterprise/collab/{events,revocations}`
- 输入：员工会话 + 能力头（员工端）；内部控制令牌（内部回调）
- 输出：清洗后的目录、同步消息、委派状态、交接清单与撤权确认结果
- 校验：个人模式全返 `403 enterprise_collab_disabled`；交付载荷必过 `OutboundCollabSanitizer`；转派必过 `OriginChain` 校验
- 错误：`400 outbound_privacy_violation`、`403 delegation_scope_exceeded`、`409 delegation_late_receipt_rejected`、`503 hub_unreachable_fail_closed`

#### 3.3.4 两阶段离职交接内部控制面与 Hub 权威回调

- 类型：`HTTP REST`（实例内部控制令牌 / 实例 `x-hub-internal-token` 鉴权）
- 路径：
  - Hub → BotSeat：`/api/internal/handover/{freeze,unfreeze,export,rollback-export,stage-import,cleanup-staged,activate,reconcile-timeout,finalize-source-cleanup,reconcile-ownership}`
  - BotSeat → Hub：`POST /api/v1/internal/handovers/bots/register`（建企业 Bot 必登记）、`POST /api/v1/internal/handovers/reconcile-ownership`（启动/备份恢复后恢复消费前必先完成权威对账）、`GET /api/v1/internal/handovers/:id/authority`（查询交接单权威状态）
- 输入：Hub 编排指令、交接包、权威回执 `BotHandoverAuthorityView`
- 输出：冻结统计与不确定副作用清单、校验和交接包、暂存/激活/清理/对账结果
- 校验：个人空间 Bot 必返 `403 personal_bot_enterprise_action_forbidden`；导出前必为 `frozen` 且 0 活跃运行；导入强校验 `bundleSha256`；激活强校验 `authorityReceipt.status == "committed"`；源端完成清理写入 `31 retired_agents` 不可逆撤权墓碑
- 错误：`400 handover_bundle_invalid`、`403 bot_ownership_forbidden`、`409 bot_not_frozen`、`409 privacy_separation_uncertain`、`409 ownership_epoch_stale`

#### 3.3.5 企业模板、技能、知识文件与策略指令

- 类型：`HTTP REST`（含 `multipart/form-data` 文件流）
- 路径：
  - 员工端：`/api/enterprise/templates/{permissions,assets,submissions/mine,knowledge-files,knowledge-files/:id/download,export-preview,submissions,catalog,directives/pull,provenance*,:id/import-bot,:id/instantiate-outcome}`、`/api/enterprise/skills/{catalog,sync-policy,:assetId/install}`（支持 `/api/v0/` 前缀等价归一）
  - Hub 内部回调：`POST /api/internal/templates/directives`
- 输入：脱敏预览/提交请求、重授权确认参数、技能安装作用域（`workspace`/`bot`）、Hub 指令批次
- 输出：脱敏报告与 `digest`、新 Bot/Outcome 实例、受管技能安装状态与策略指令应用汇总
- 校验：个人模式返 `403`；提交重跑服务端脱敏；安装技能强校验 Hub `install-check` 与 SHA-256；未知强制策略 fail-closed
- 错误：`400 template_sanitization_blocked`、`403 enterprise_templates_disabled`、`409 template_reauth_required`、`503 hub_unreachable`

#### 3.3.6 企业插件中心权限联动与内部执行环境兼容

- 类型：`HTTP REST`（嵌入 `Spec 010` 插件路由 + 内部执行环境回调）
- 路径：
  - 插件中心联动：在 `Spec 010` `/api/v0/plugins/*`、插件安装、连接配置、自定义 MCP、插件源导入与工具调用入口注入 `EnterprisePluginPolicyService` 门禁
  - 执行环境内部回调（Hub → BotSeat）：`GET /api/internal/execution-environments`、`POST /api/internal/execution-environments/{sync,drain-switch,freeze-reclaim,freeze-employee,callback-verify,host-machine-policy}`
  - 员工云电脑视图代理（BotSeat → Hub）：`/api/v1/me/computers/*`（查询本人已分配企业云电脑列表/详情/状态，与 `Spec 007` 协同）
- 校验：企业插件默认拒绝；私有 `.zip` 校验 SHA-256；执行环境回调验证内部令牌与所有权边界
- 错误：`403 enterprise_plugin_not_authorized`、`403 enterprise_plugin_revoked`、`403 enterprise_custom_mcp_blocked`、`403 enterprise_plugin_source_blocked`、`409 enterprise_plugin_disabled`、`503 enterprise_plugin_policy_unavailable`

## 4. 数据与状态模型

### 4.1 数据关系（严格对齐 `Spec 002` 83 表单一事实源）

本 Spec **不新增物理表**，全部企业持久化严格引用 [002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 已定义的 11 张核心表及关联业务表：

| `Spec 002` 物理表（编号） | 本 Spec 中的核心职责与关键列约束（单一事实源） |
| --- | --- |
| `01 users` | 存储经 Hub Ed25519 验签同步的影子员工（**`id TEXT PK`** 直接兼容 Hub 外部非 UUID `memberId`、`is_shadow = true`），支撑下游全部 `owner_user_id TEXT` 外键 |
| `02 sessions` | 存储 Hub 代理影子会话（**`id TEXT PK`** 直接兼容 Hub 外部非 UUID `sessionId`、`source = 'hub_shadow'`、随机高熵令牌哈希、`expires_at = now + 24h`） |
| `07 bots` | 承载 `space_type (personal\|enterprise)`、`enterprise_lifecycle (active\|frozen\|handover_pending\|transferred)`、`freeze_reason`、`ownership_epoch (INT >= 1)`、`owner_user_id (TEXT)`、`target_computer_id` 与 `template_recipe` |
| `31 retired_agents` | 独立物理表，记录不可逆撤权与清理重试墓碑（`bot_id UUID PK`、`enterprise_id`、`source_owner_user_id`、`target_epoch`、`cleanup_status`、`pending_cleanup (JSONB)`、`next_retry_at`、`last_error`、`retired_at`） |
| `77 model_usage_records` | 记录企业与个人推理计量（`invocation_id TEXT UNIQUE`、`space_mode`、`space_id`、`owner_user_id TEXT`、`bot_id`、`ownership_epoch`、`run_id`、`capability`、`runtime_engine`、`accounting_status`、`input_tokens`、`output_tokens`、`cache_read_tokens`、`cache_write_tokens`、`reasoning_tokens`、`cost_micros`、`reported_to_hub_at`） |
| `78 bot_handovers` | 记录源端导出与目标端导入状态机（`handover_id TEXT PK`、`bot_id`、`enterprise_id`、`direction`、`trigger_type`、`source_owner_user_id`、`target_owner_user_id`、`source_epoch`、`target_epoch`、`status`、`idempotency_key UNIQUE`、`handover_format`、`bundle_sha256`） |
| `79 enterprise_channel_bindings` | 绑定 Hub 企业频道与本地投影（`channel_id UNIQUE`、`enterprise_id`、`hub_channel_id`、`project_id`、**`after_sequence`**、`last_synced_sequence`、`history_visible_from_seq`、`member_role`、`permissions`；唯一索引 `(enterprise_id, hub_channel_id)`） |
| `80 enterprise_delegations` | 持久化出站/入站跨员工 Outcome 委派（`hub_delegation_id`、`direction`、`idempotency_key UNIQUE`、**复合唯一 `(direction, hub_delegation_id)`**、`enterprise_id`、`outcome_id`、`work_item_id`、`contract_revision_id`、`origin_initiator_user_id`、`origin_outcome_ref`、`origin_scope_ceiling`、`parent_delegation_id`、`sender_user_id`、`recipient_user_id`、`status`、**`acceptance_lock_version`**、`payload`） |
| `81 enterprise_delegation_rules` | 持久化员工低风险自动接单规则（`enterprise_id`、`owner_user_id`、`name`、`hub_rule_id`、`allowed_sender_user_ids`、`allowed_project_ids`、`max_risk_level = 'low'`、`executor_bot_id`、`enabled`、`expires_at`、`match_count`、`last_matched_at`） |
| `82 enterprise_collab_events` | 统一承载入站幂等事件与出站重试投递（`direction IN ('inbound','outbound')`、`enterprise_id`、`dedupe_key`、`event_type`、`hub_delegation_id`、`hub_channel_id`、`payload`、`status`、`attempts`、`available_at`、`processed_at`、`last_error`；**复合唯一键 `(direction, enterprise_id, dedupe_key)`**） |
| `83 enterprise_assets` | 统一承载 4 类企业受管资产与溯源记录（`asset_kind IN ('template_provenance','enterprise_skill','knowledge_mount','handover_manifest')`、`enterprise_id`、`owner_user_id`、`bot_id`、`entity_type`、`entity_id`、`asset_key`、`asset_version`、`policy_version`、`policy_status`、`content_sha256`、`local_rel_path`、`metadata`） |

关联跨城表协同：`memory_facts`（按 `visibility_class = personal_private | business_approved` 与 `ownership_epoch` 强隔离）、`memory_snapshots`（交接目标端重建 `seq = 1` 基线）、`bot_identity_revisions`（交接目标端写入 `handover_baseline`）、`saved_skills`（受管企业技能与交接技能隔离 slug）、`runs` / `bot_run_leases` / `subagents` / `routines` / `automation_webhooks` / `external_messaging_bindings` / `external_channel_mappings` / `approval_requests` / `voice_sessions`（冻结时原子清理/吊销）、`plugin_installations` / `plugin_connections` / `plugin_invocations`（企业插件策略拦截与撤权停运）、`events`（安全审计与增量通知）。

### 4.2 状态流转

#### 4.2.1 跨员工委派状态机（`enterprise_delegations.status`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending_acceptance` | 待接收方确认 | 发起委派成功且未命中自动接单规则 | 接收方接单/收窄接单（→ `accepted`）、拒绝（→ `rejected`）、发起方取消（→ `cancelled`）或撤权（→ `revoked_aborted`） |
| `accepted` | 已接单待执行 | 手工接单或低风险规则自动接单 | 关联 Bot/员工开始执行（→ `in_progress`）、策略暂停（→ `paused_policy`）或撤权（→ `revoked_aborted`） |
| `in_progress` | 执行中 | 首次开工或上报进度 | 提交脱敏交付（→ `delivered`）、策略/Hub 暂停（→ `paused_policy`）或撤权（→ `revoked_aborted`） |
| `paused_policy` | 策略/断连暂停 | Hub 策略指令或断连 fail-closed 触发 | 策略恢复重授权（→ `in_progress`）或撤权/取消（→ `revoked_aborted` / `cancelled`） |
| `delivered` | 已交付待验收 | 通过 `OutboundCollabSanitizer` 提交交付 | 发起方验收通过（→ `verified_accepted`）、要求返工（→ `rework_requested`）或撤权（→ `revoked_aborted`） |
| `rework_requested` | 打回返工 | 发起方携带正确锁版本要求返工 | 接收方重新执行并再次交付（→ `in_progress` → `delivered`）或撤权（→ `revoked_aborted`） |
| `verified_accepted` / `rejected` / `cancelled` / `revoked_aborted` | 终态 | 验收通过 / 拒单 / 取消 / 成员或项目撤权 | 无（终态后任何迟到进度/交付均返回 `delegation_late_receipt_rejected`） |

#### 4.2.2 企业机器人所有权与两阶段离职交接状态机（`bots.enterprise_lifecycle` & `bot_handovers.status`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `active` | 正常运行（单所有者独占） | 企业 Bot 创建完成或交接目标端 `activate` 提交 | Hub 下发 `freeze`（→ `frozen`）或所有权对账发现撤权（→ `frozen` / `transferred`） |
| `frozen` | 已冻结（零运行、零外部触发，保留原归属与纪元） | `freeze` 事务完成（或 `export` 失败/取消后 `rollback-export`） | Hub 下发 `unfreeze`（→ `active`）或下发 `export`（→ `handover_pending`） |
| `handover_pending` | 交接中（源端导出中或目标端不可见暂存态） | 源端 `export`（要求原为 `frozen` 且 0 活跃运行）或目标端 `stage-import` | 源端 `finalize-source-cleanup`（→ `transferred`）、源端 `rollback-export`（→ `frozen`）；目标端 `activate`（→ `active` 且 `epoch + 1`）、目标端 `cleanup-staged`（删除暂存） |
| `transferred` | 已移交终态（源端永久不可访问） | 源端 `finalize-source-cleanup` 完成 | 仅当未来更高纪元再次交接回本实例时，由 `stage-import` 校验 `targetEpoch > currentEpoch` 后重置并隔离旧归档频道 |

#### 4.2.3 企业模板/技能策略状态机（`enterprise_assets.policy_status`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `active` | 策略有效，允许运行 | 校验通过完成导入/实例化/技能安装 | 收到 `pause_active`/`TOOL_SUSPENDED`（→ `paused_by_policy`/`suspended_by_policy`）、收到 `require_reauth`（→ `paused_by_auth`）、升级需审阅（→ `review_required`）或卸载（→ `uninstalled`） |
| `review_required` | 待审阅新策略版本 | Hub 发布非强制更新通知 | 所有者确认或升级（→ `active`）或触发强制暂停（→ `paused_by_policy`） |
| `paused_by_policy` / `suspended_by_policy` | 策略强制暂停/停用 | Hub 强制指令、插件/技能停用或检测到未知 `mandatory` 策略 | Hub 解除限制且完成 `reauthorize`（→ `active`）或用户卸载（→ `uninstalled`） |
| `paused_by_auth` | 待重授权暂停 | 需重新确认项目/环境/插件授权 | 调用 `/provenance/:entityType/:entityId/reauthorize` 且 `approvalConfirmed = true`（→ `active`） |

#### 4.2.4 企业模型运行与断连暂停状态机

- 正常路径：`routing` → `executing` → `completed`；
- 异常与合规路径：Hub 断连/策略未确认 → `paused_safe`；预算不足 → `paused_budget`；存在未确认外部副作用 → `paused_needs_verification`（等待 `/runs/:id/verification` 人工裁决）；策略硬拒绝/ACP 未准入/所有者撤权 → `rejected_policy` / `cancelled`。**任何异常路径均禁止跳转到个人模型执行分支**。

## 5. 错误处理

### 5.1 错误类型

- **空间与能力门禁错误**：`enterprise_capability_missing`（`426`）、`space_kind_mismatch`、`enterprise_session_revoked`、`enterprise_policy_unverified`、`enterprise_member_blocked`、`enterprise_restricted_expired`、`enterprise_exiting`
- **Hub 代理验签错误**：`incomplete_hub_proxy_headers`、`hub_public_key_unavailable`、`hub_signature_invalid`、`hub_context_malformed`、`hub_context_missing_fields`、`hub_enterprise_mismatch`、`hub_enterprise_header_mismatch`、`hub_member_header_mismatch`、`hub_context_expired`
- **模型治理错误**：`enterprise_model_managed_by_hub`（`403`）及 13 类 `ModelErrorCategory`（`rate_limited`、`quota_exhausted`、`auth_invalid`、`budget_exhausted`、`no_available_model`、`capability_disabled`、`hub_unreachable`、`policy_unconfirmed`、`transient_stream_stall`、`cancelled`、`owner_revoked`、`acp_admission_denied`、`paused_needs_verification`）
- **跨员工协作错误**：`enterprise_collab_disabled`、`delegation_scope_exceeded`、`delegation_origin_mismatch`、`delegation_already_accepted`、`delegation_revoked`、`guest_action_forbidden`、`hub_unreachable_fail_closed`、`delegation_not_found`、`delegation_invalid_transition`、`delegation_late_receipt_rejected`、`delegation_acceptance_forbidden`、`outbound_privacy_violation`
- **所有权与离职交接错误**：`bot_ownership_forbidden`、`personal_bot_enterprise_action_forbidden`、`authority_unverified`、`ownership_epoch_stale`、`bot_frozen`、`bot_not_frozen`、`bot_runs_not_drained`、`bot_transferred`、`handover_assignee_invalid`、`privacy_separation_uncertain`、`handover_transfer_interrupted`、`handover_already_completed`、`handover_cancelled`、`external_side_effect_uncertain`、`source_cleanup_retry_pending`、`handover_bundle_invalid`
- **模板与插件治理错误**：`enterprise_templates_disabled`、`enterprise_skills_disabled`、`template_sanitization_blocked`、`template_reauth_required`、`enterprise_plugin_policy_unavailable`（`503`）、`enterprise_plugin_not_authorized`（`403`）、`enterprise_plugin_revoked`（`403`）、`enterprise_plugin_disabled`（`409`）、`enterprise_custom_mcp_blocked`（`403`）、`enterprise_plugin_source_blocked`（`403`）

### 5.2 错误响应格式

遵循 `Spec 002` 与现有 Hub 兼容错误信封（支持通过 `normalize_enterprise_error_code` 将老 Hub 大写码如 `MEMBER_ACCESS_BLOCKED` 映射为规范小写 snake_case）：

```json
{
  "error": {
    "code": "enterprise_capability_missing",
    "message": "Client upgrade required: missing mandatory enterprise capabilities (hide_model_settings_v1)",
    "retryable": false,
    "details": {
      "missingCapabilities": ["hide_model_settings_v1"],
      "hubErrorCode": "CLIENT_INCOMPATIBLE_MANDATORY",
      "traceId": "0194f0c2-7b2a-7d1e-9a40-112233445566"
    }
  }
}
```

### 5.3 处理策略

1. **输入与脱敏校验错误（`400`）**：在进入数据库写事务或发往 Hub 前拦截，返回精确 `field` 与规则原因，绝不部分写入或泄漏原始密文。
2. **权限、归属与能力门禁错误（`401` / `403` / `426`）**：即时拒绝并写入脱敏安全审计事件（审计写失败绝不可把 `403` 变成 `500` 或绕过拦截）。
3. **Hub 外部依赖不可达或超时（`503`）**：严格执行 Fail-Closed——删除过期放行缓存、暂停受影响企业任务、保持 `policyState = paused_unverified`，绝不回退个人模型或个人服务器。
4. **重试与补偿**：仅允许对幂等可重放写操作（`model_usage_records` 上报、`enterprise_collab_events` 出站同步、`catalog-sync`）执行指数退避重试；对不确定外部副作用（`external_side_effect_uncertain` / `paused_needs_verification`）严格禁止自动重试，必须由所有者人工核验。

## 6. 正确性属性

### 6.1 属性 1：个人模式零污染与企业模式零回退

*对于任何* 运行于 `spaceKind = "personal"` 的实例，系统发起的 Hub 网络请求总数恒为 `0`，且所有企业专属路由均返回 `403`；*对于任何* 运行于 `spaceKind = "enterprise"` 的实例，无论 Hub 断连、超时、预算耗尽还是策略未确认，系统都绝不会向任何个人 LLM 服务商、个人 OAuth 账号或个人服务器发起回退调用。

**验证需求：** 需求 1、需求 3

### 6.2 属性 2：双前缀解析优先级、完整同源头组与验签强一致性

*对于任何* 同时配置了 `BOTSEAT_*` 与 `OUTCOMEGO_*` 的环境变量，系统恒定优先采用 `BOTSEAT_*`；*对于任何* 入站 Hub 代理请求，必须按完整同源头组校验（禁止混拼新旧前缀），若同时出现新旧两套头且值冲突必返回 `400` 拒绝；且*对于任何* 签名无效、超时（`> 300s`）或企业 ID 不匹配的代理请求，系统必然拒绝并绝不创建或刷新 `01 users` / `02 sessions` 影子记录；用户 `Authorization: Bearer` 与实例 `x-hub-internal-token` 严格分离不可互换。

**验证需求：** 需求 2

### 6.3 属性 3：单所有者独占与所有权纪元单调性

*对于任何* 企业机器人 `b`，任意时刻至多存在一个活跃所有者；当 `b` 完成一次离职交接激活后，其 `ownership_epoch` 严格满足 `epoch_new = epoch_old + 1`，且任何携带 `epoch <= epoch_old` 或原所有者身份的访问必然收到 `403`（`ownership_epoch_stale` / `bot_ownership_forbidden` / `bot_transferred`），且零共控窗口（`export` 仅在 `frozen` 且活跃运行数为 `0` 时允许执行）。

**验证需求：** 需求 5

### 6.4 属性 4：出站协作与模板隐私不泄漏不变量

*对于任何* 发往 Hub 的委派交付载荷、最小交接清单或模板提交草稿，若包含任一禁止键（私聊、私密记忆、`process_secrets`、浏览器凭据、模型 URL/定价、CoT）或匹配密钥/PII/本地绝对路径规则，脱敏器必然在出站前拦截；且交接导出包中 `businessMemories` 仅含当前纪元 `visibility_class = 'business_approved'`、`pausedRoutines` 全部 `enabled = false`、`bundleSha256` 与规范化载荷严格一致。

**验证需求：** 需求 4、需求 5、需求 6

### 6.5 属性 5：转派原始链不可篡改与范围单调收窄

*对于任何* 经过 $k \ge 1$ 次转派的跨员工委派，`originInitiatorUserId` 与 `originOutcomeRef` 恒等于初始发起委派，且任意第 $i$ 跳的 `allowedResources` 恒为原始 `originScopeCeiling.allowedResources` 的子集，项目边界不可跨越。

**验证需求：** 需求 4

### 6.6 属性 6：策略默认拒绝与未知强制策略 Fail-Closed

*对于任何* 企业插件操作或模板/技能策略指令：未命中 Hub 有效白名单的插件恒定不可见且不可调用；Hub 不可达时绝不复用过期放行缓存；任何未知类型的 `enforcement = "mandatory"` 策略指令必然暂停受影响实体并阻止新导入。

**验证需求：** 需求 6、需求 7

### 6.7 属性 7：企业模式零内嵌数据库进程与缺外部 DB Fail-Closed

*对于任何* 按 `BOTSEAT_SERVER_KIND = "enterprise_employee_instance"`（或回退 `OUTCOMEGO_SERVER_KIND`）启动的 `worker` 容器：若缺少外部 `DATABASE_URL`，PID 1 必在 `initdb` 前 Fail-Closed 终止；若配置有效外部 `DATABASE_URL`，容器内 `postgres` 进程数恒为 `0`，且数据库迁移仅由 `botseat-daemon` 执行。

**验证需求：** 需求 2

## 7. 测试策略

### 7.1 单元测试

- `crates/botseat-core`：
  - `SpaceEnvResolver` 双前缀回退优先级、单次脱敏告警与 `SpacePartitionKey` SHA-256 跨端一致性（与现有客户端结果逐字节对拍）；
  - `OutboundCollabSanitizer` 与 `TemplateSanitizer` 红队样本测试（覆盖 8 类密钥、6 类本地/内网路径、4 类 PII、私密记忆前缀、CoT 标签、禁止键、DAG 环检测）；
  - `validate_forward_delegation_origin_chain` 越界资源/篡改发起人/跨项目拦截测试；
  - `validate_sanitized_bot_handover_bundle` 禁止键、`targetEpoch < 2`、非暂停例行任务、SHA-256 篡改拒绝测试；
  - `find_unknown_mandatory_policies` 与 `map_hub_gateway_error_category` / `normalize_enterprise_error_code` 完备映射测试。

### 7.2 集成测试

- 基于 `Spec 002` 一次性 PG17 容器运行 `cargo test --workspace`：
  - `HubProxyAuthMiddleware`：Ed25519 有效验签、`x-outcomego-hub-*` 回退、公钥 5 分钟缓存与 `keyId` 轮转、时钟漂移拒绝、并发 Shadow Session upsert 幂等与缓存零写库验证；
  - `WorkspaceModelGuard` + `HubModelClient`（Mock Hub）：写接口 403、8 类视图字段清除、16 能力槽授权与网关转发、Hub 断连 fail-closed 不回退个人模型、副作用确认恢复、`model_usage_records` 幂等上报与只读用量白名单校验；
  - `EnterpriseCollabEngine`（Mock Hub）：目录 `controllableBot = false`、企业频道发送不建 `ChannelRound`、委派状态机 + 乐观锁拒收迟到交付、自动接单策略校验、`enterprise_collab_events` 入站幂等与撤权中止回执；
  - `BotOwnershipGuard` + 两阶段交接全链路（Mock Hub）：单所有者越权 403、冻结清理全资产与不确定副作用扫描、导出隐私失败回滚、暂存不可见态 + 空白 `bot_dm` + `seq = 1` 快照、权威激活升纪元、前任旧会话与原 Outcome 验收权拦截、高纪元回流与超时/启动对账；
  - `EnterpriseTemplateService` + `EnterpriseSkillService` + `EnterprisePluginPolicyService`（Mock Hub）：模板脱敏提交与重授权实例化、未知强制策略暂停、技能 SHA-256 校验与路径穿越拒装、插件缓存 Single-Flight 与断连清空、安装实时 `install-check`、私有 `.zip` 坏哈希拒装与内网 HTTP-MCP 定义合成。

### 7.3 端到端测试与跨仓混合联调

- **容器模式实测**：使用外部 PG17 启动企业模式 `worker` 容器，验证 `ps` 中 `postgres` 进程数为 `0`（硬约束），并按实测口径采集验证 `/api/v0/health` 冷启动（工程预期目标 `< 100 ms`）、空闲 RSS（工程预期目标 `< 40 MB`）及单机承载密度（工程预期目标较既有方案提升 `5–10 倍`）；同时验证企业模式缺失 `DATABASE_URL` 时 PID 1 在 `initdb` 前 Fail-Closed 退出；
- **原 OutcomeGo Hub 混合联调（详见 `docs/hub-protocol-contract.md` §8）**：
  1. 向 Rust `worker` 注入原 `OUTCOMEGO_*` 环境变量接入老版 OutcomeGo Hub；
  2. 同一老 Hub 下旧版员工实例（员工 A）↔ Rust `worker`（员工 B）跨员工 Outcome 委派、交付脱敏、验收与撤权闭环；
  3. 跨代离职交接：旧版员工实例冻结导出 → 老 Hub 编排 → Rust `worker` 暂存导入并权威激活；
  4. 切断 Rust `worker` 到 Hub 网络，验证任务暂停、`policyState = paused_unverified` 且零回退个人模型。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1（`FP-077`） | `design.md` §2.3.1、§3.2.1、§3.3.1、§6.1 | 个人/企业双模式集成测试 + `426` 能力门禁单测 + 断连不回退混沌测试 |
| `requirements.md` 需求 2（`FP-097`） | `design.md` §2.3.2、§3.2.2、§6.2、§6.7、`docs/hub-protocol-contract.md` §1–§2、§8 | 双前缀单测 + Ed25519/Shadow Session 集成测试 + 企业容器 0 内嵌 PG17 实测 + 老 Hub 联调 |
| `requirements.md` 需求 3（`FP-078`） | `design.md` §2.3.3、§3.2.3、§3.3.2、§4.2.4、`docs/hub-protocol-contract.md` §3 | 模型写 403 / 视图清除 / 16 能力槽 Mock Hub / 断连不回退 / 只读用量脱敏测试 |
| `requirements.md` 需求 4（`FP-079`） | `design.md` §2.3.4、§3.2.4、§3.3.3、§4.2.1、§6.4–6.5、`docs/hub-protocol-contract.md` §4 | 跨员工委派全链路集成测试 + 出站脱敏红队测试 + 混合实例联调 |
| `requirements.md` 需求 5（`FP-080`） | `design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2、§6.3、`docs/hub-protocol-contract.md` §5 | 单所有者越权测试 + 两阶段交接/回滚/对账集成测试 + 跨代交接联调 |
| `requirements.md` 需求 6（`FP-081`） | `design.md` §2.3.6、§3.2.6、§3.3.5、§4.2.3、§6.4、§6.6、`docs/hub-protocol-contract.md` §6 | 模板脱敏与 DAG 环单测 + 重授权实例化/技能 SHA-256/未知强制策略 fail-closed 集成测试 |
| `requirements.md` 需求 7（`FP-082`） | `design.md` §2.3.7、§3.2.7、§3.3.6、§6.6、`docs/hub-protocol-contract.md` §7 | 插件 Default-Deny 缓存/Single-Flight/断连清缓存/实时 `install-check`/私有包 SHA-256/HTTP-MCP 集成测试 |

## 8. 风险与待确认项

### 8.1 风险

- **老版 OutcomeGo Hub 细微字段漂移风险**：部分历史 Hub 版本在目录或策略响应中可能使用别名字段（如 `items` vs `entries`、大写错误码 vs 小写错误码、单公钥 vs 多 `keys` 数组）。缓解措施：在协议解析层集中做宽容反序列化与规范化映射，并以录制的老 Hub 真实 HTTP Fixture 纳入 CI 回归。
- **跨代离职交接附件与技能重名冲突风险**：旧版员工实例与 Rust 实例的技能 slug 或归档结构在边界条件下可能出现碰撞。缓解措施：严格遵循目标端非碰撞隔离 slug 派生规则（`<slug>-<botId8>`）与 `SanitizedBotHandoverBundle` v1 规范化 SHA-256 对拍测试。
- **企业策略高频轮询对 Hub 的压力**：若单台宿主机高密度运行数十个 Rust 员工实例，无缓存查询会导致 Hub 负载飙升。缓解措施：公钥 5 分钟缓存、Shadow Session 5 分钟缓存、插件策略 30 秒缓存均配合进程内 Single-Flight 合并，同时优先通过 Hub 推送指令实现毫秒级撤权失效。

### 8.2 待确认项

- **待确认项 1（H2 阶段）**：老版 OutcomeGo Hub 在 H2 阶段切入 `Portable Archive v1` 跨代交接时，是否复用现有 `/api/internal/handover/export` 响应中的 `handoverFormat` 协商头（建议：`x-botseat-handover-format: bundle-v1 | portable-archive-v1`，默认 `bundle-v1` 保持 100% 向下兼容）。
- **待确认项 2（H2 阶段）**：引入高密度空闲休眠（Scale-to-Zero）时，Hub 唤醒员工实例前对 `enterprise_collab_events` 推拉兜底的时间窗口阈值（建议：实例冷启动后 5 秒内自动执行一次增量 `pollCollabEvents` 与 `directives/pull` 补齐休眠期间遗漏推送）。
