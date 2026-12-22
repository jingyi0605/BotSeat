# 设计文档 - 企业空间接入与新代 BotSeat Hub 协作（2026-12-22 废止旧 Hub 兼容）

状态：IN_REVIEW（2026-12-22 架构收敛实施完成）

> **2026-12-22 架构修订变更记录**
> 1. **废止老版 OutcomeGo Hub 过渡兼容（`FP-097` 减负）**：统一移除 `OUTCOMEGO_*` 环境变量回退、`x-outcomego-hub-*` / `x-outcomego-*` 请求头、`BOTSEAT_HUB_COMPAT_PROFILE=dual|outcomego` 与 `native → pi` 引擎名映射；所有入站/出站协议收敛为新代 BotSeat Hub 唯一标准单前缀 `BOTSEAT_*` / `x-botseat-hub-*`。
> 2. **联动 `Spec 004/008` 企业零开销约束**：企业模式同时保证内嵌 PG17 零启动（0 进程、0 内存）与 `pi-model-bridge` 零启动（0 进程、0 内存），全部推理直连纯 Rust `PureRustGateway` → BotSeat Hub 统一网关。

## 1. 概述

### 1.1 目标

- 在不引入任何 Hub 私有源码、不破坏个人空间零配置独立运行的前提下，为 Rust 双容器架构（`worker` + `computer`）构建完整的企业空间接入与治理适配层；
- 通过唯一标准单前缀 **`BOTSEAT_*` / `x-botseat-hub-*` / `x-botseat-*`**、Ed25519 反向代理验签（含 `keyId` 轮转）、CSPRNG Shadow Session、运行时可变 `EnterpriseRuntimePolicy` 以及企业模式零启动内嵌 PG17 & `pi-model-bridge`，对接新代纯 Rust BotSeat Hub；
- 严格基于 [Spec 002 83 表单一事实源](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 11 张既有物理表（`01 users`、`02 sessions`、`07 bots`、`31 retired_agents`、`77 model_usage_records`、`78 bot_handovers`、`79 enterprise_channel_bindings`、`80 enterprise_delegations`、`81 enterprise_delegation_rules`、`82 enterprise_collab_events`、`83 enterprise_assets`）实现全链路持久化，严禁新增迁移文件或物理表；
- 在全部企业安全边界全面落实 **Fail-Closed** 工程铁律。

### 1.2 覆盖需求

- `requirements.md` 需求 1–2（`FP-077`：分服连接、单前缀 Ed25519 验签、Shadow Session、动态 426 门禁、断连保护与零启内嵌 PG17）
- `requirements.md` 需求 3（`FP-078`：企业统一模型治理、断连不回退与只读 Token 用量）
- `requirements.md` 需求 4（`FP-079`：企业目录、企业频道绑定、跨员工 Outcome 委派与出站脱敏）
- `requirements.md` 需求 5（`FP-080`：机器人单所有者数据隔离、两阶段离职交接协议与启动 Fail-Closed 所有权对账）
- `requirements.md` 需求 6（`FP-081`：角色模板、Outcome 工作流模板与企业技能/知识资产闭环）
- `requirements.md` 需求 7（`FP-082`：企业版插件中心 Hub 权限联动、私有插件包与内网 HTTP-MCP）

### 1.3 技术约束

- **核心纯领域零依赖纪律**：`botseat-core` 严格保持 8 项纯依赖（`chrono`、`hex`、`schemars`、`serde`、`serde_json`、`sha2`、`thiserror`、`uuid`），零 IO / 零 async / 零 DB；运行时策略容器 `EnterpriseRuntimePolicy` 基于 `std::sync::RwLock` 实现，零额外外部依赖。
- **双模式数据库托管与迁移分工**：空间模式唯一按 `BOTSEAT_SERVER_KIND` 及 `BOTSEAT_*` 企业信号判定。`botseat-worker-init`（PID 1）仅管进程生命周期：企业模式缺外部 `DATABASE_URL` 时于 `initdb` 前 Fail-Closed 退出；存在外部库时完全跳过内嵌 PG17。`botseat-daemon` 统一执行幂等 `sqlx` 迁移，并在开放后台队列消费前通过有界退避重试执行 `enforce_startup_ownership_reconciliation_fail_closed`。
- **鉴权与安全**：企业模式恒定强制 `auth_mode = required`；面向 Hub 代理流量采用单前缀 `x-botseat-hub-{context,signature,key-id}` Ed25519 公钥验签（5 分钟缓存 + `keyId` 轮转 + `±5 分钟` 时钟窗 + 辅助头冲突 `400` 拒绝）；严格分离用户 `Authorization: Bearer` 与实例 `x-hub-internal-token` / `BOTSEAT_CONTROL_TOKEN`；企业接口强制按 `EnterpriseRuntimePolicy` 动态并集校验 `x-botseat-client-capabilities`（缺项返 `426`）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph Clients["多端客户端（Spec 012 / Spec 014）"]
        Client["Desktop / Hosted Web / Mobile\n携带 x-botseat-client-capabilities\n与 SpacePartitionKey 隔离分区"]
    end

    subgraph Hub["新代 BotSeat Hub（独立仓库）"]
        HubProxy["Hub 反向代理\n签发 Ed25519 x-botseat-hub-*"]
        HubModel["模型治理与统一网关\n/api/v1/models/* & /api/v1/me/token-usage"]
        HubCollab["企业协作控制面\n/api/v1/collab/*"]
        HubTpl["模板/资产/技能/插件控制面\n/api/v1/templates/* & /api/v1/app-plugins/*"]
        HubOrch["离职交接与执行环境编排器"]
    end

    subgraph Worker["容器 1：worker（企业模式：0 内嵌 PG17 / 0 pi-model-bridge）"]
        Pid1["botseat-worker-init (PID 1)\n企业缺外部DB于initdb前Fail-Closed\n有效外部DB跳过PG17并拉起daemon"]
        subgraph CoreLayer["crates/botseat-core::enterprise"]
            SpaceCfg["SpaceEnvResolver & EnterpriseRuntimePolicy\n唯一标准 BOTSEAT_* 与运行时可变策略状态"]
            Guards["能力门禁 / 模型守卫 / 所有权守卫\n出站脱敏器 / 模板脱敏器 / 策略判定"]
        end
        subgraph ServerLayer["crates/botseat-server::enterprise"]
            HubAuth["HubProxyAuthMiddleware\nEd25519 keyId 轮转 + CSPRNG Shadow Session"]
            UserRoutes["员工端企业路由\n/api/workspace/*\n/api/enterprise/{collab,templates,skills}/*\n/api/plugins/*"]
            InternalRoutes["Hub 内部控制路由\n/api/internal/{handover,enterprise/collab,templates,execution-environments}/*"]
        end
        subgraph Adapters["企业协议适配器与服务层"]
            ModelCli["HubModelClient & UsageMeter"]
            CollabSvc["Collab / Delegation / Manifest"]
            HandoverSvc["Handover & BotRegistration (统一原子登记)"]
            TplSkillSvc["Template / Skill / Directives"]
            PluginPol["EnterprisePluginPolicyService\n(botseat-plugins)"]
        end
    end

    ExtPg[("企业外部 PostgreSQL 17（Spec 002 83 表）\nusers / sessions / bots / retired_agents\nbot_handovers / model_usage_records / enterprise_*")]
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

### 2.2 模块职责

| 模块 | 职责 |
| --- | --- |
| `crates/botseat-core/src/enterprise/` | 零 IO 领域规则：`SpacePartitionKey`、`EnterpriseRuntimePolicy`、能力矩阵、`OutboundCollabSanitizer`、`OriginChain` 与委派状态机、`SanitizedBotHandoverBundle` 与隐私分离扫描、`TemplateSanitizer` 与 DAG 环检测、`KNOWN_MANDATORY_POLICY_TYPES`、企业插件 Default-Deny 与 HTTP-MCP 定义合成 |
| `crates/botseat-db/src/repos/spec011_*.rs` | 基于 83 张既有表的 4 个专用仓储：`spec011_handover.rs`、`spec011_collab.rs`、`spec011_assets.rs`、`spec011_plugins.rs` |
| `crates/botseat-plugins/src/enterprise_policy/` | `EnterprisePluginPolicyService`（Default-Deny + Single-Flight + 断连清缓存 + 实时 `install-check`）、Pathway 3 `.zip` SHA-256 校验与防路径穿越解压、Pathway 4 内网 HTTP-MCP JSON-RPC 客户端 |
| `crates/botseat-server/src/enterprise/` | `EnterpriseHubClient`、`ownership_guard.rs`、`bot_registration.rs`（统一原子创建登记与 4xx 回滚）、`collab_routes.rs`、`handover_routes.rs`、`template_routes.rs`、`plugin_routes.rs` |
| `crates/botseat-worker/src/enterprise/` | 启动 Fail-Closed 所有权对账重试、异步内置插件目录元数据同步、出站协作 outbox 重试、`retired_agents` 清理重试、周期策略指令拉取与连续失败降级 `paused_unverified` |

### 2.3 关键流程

#### 2.3.1 分服连接、动态策略状态与强制能力门禁（`FP-077`）

1. `AppState` 与 `WorkerRuntime` 共享同一个 `Arc<EnterpriseRuntimePolicy>`。
2. `GET /api/auth/config`、`GET /api/v0/client-bootstrap` 与 `auth_middleware` 统一读取 `EnterpriseRuntimePolicy::snapshot()`。
3. 当 Hub 通过 `POST /api/internal/templates/directives` 推送或 `POST /api/enterprise/templates/directives/pull` / 后台周期轮询拉取到新的 `policyState`（如 `exiting`、`restricted_expired`）或 `mandatoryClientCapabilities` 时，实时更新 `EnterpriseRuntimePolicy`；下一次 HTTP 请求即刻生效并返回 `426 enterprise_capability_missing`。
4. 当后台周期指令拉取连续失败达到阈值或启动所有权对账失败时，自动将 `policyState` 置为 `paused_unverified` 并阻断后台任务消费。

#### 2.3.2 单前缀 Ed25519 验签（含 `keyId` 轮转）与 Shadow Session（`FP-077`）

1. 个人模式下彻底忽略一切 Hub 代理头。
2. 企业模式下仅识别标准组 `x-botseat-hub-{context,signature,key-id}`（残缺即 `401`）；未配置静态 `BOTSEAT_HUB_PUBLIC_KEY_PEM` 时携 `x-hub-internal-token` 拉取 `GET /api/v1/internal/signing-public-key` 并按 `keyId` 缓存 5 分钟（遇未知 `keyId` 触发平滑刷新）。
3. 校验 Ed25519 签名、`±5 分钟` 时钟窗口、实例 `enterpriseId` 一致性以及可选辅助头 `x-botseat-enterprise-id`/`x-botseat-member-id` 一致性（冲突返 `400`）。
4. 验签通过后经 Single-Flight 合并幂等写入 `01 users`（`is_shadow = true`）与 `02 sessions`（`source = 'hub_shadow'`，24 字节 CSPRNG 哈希；若 CSPRNG 异常返回 `500 internal_crypto_error`）。

#### 2.3.3 企业统一模型治理与只读用量（`FP-078`）

1. 协同已落地的 Spec 008 `model_gateway` 与 `WorkspaceModelGuard`：写接口统一 `403 enterprise_model_managed_by_hub`，视图模型字段清除，16 能力槽统一经 Hub 授权租约与统一网关执行，如实上报 `runtimeEngine = "native" | "acp"`，严禁回退个人模型或启动 `pi-model-bridge`。
2. `GET /api/workspace/token-usage` 与 `/api/internal/workspace/token-usage` 经严格 8 字段白名单脱敏输出；`/details` 返 `403`。

#### 2.3.4 跨员工 Outcome 委派、转派 `OriginChain`、出站脱敏与撤权中止（`FP-079`）

1. 企业目录清洗强制 `controllableBot = false`、`guest` 强制 `delegatable = false`；企业频道收发绑定 `79 enterprise_channel_bindings`（`after_sequence` 递增），发消息绝不创建本地 `channel_rounds`。
2. 发起/转派委派强校验 Hub 响应包含有效 `delegationId`（缺失返 `502 hub_invalid_response`，绝不伪造）；决策与验收前先执行本地 `validate_delegation_transition` 与 `expectedAcceptanceLockVersion` 预校验。
3. 交付、进度与最小交接清单出站前必经 `OutboundCollabSanitizer` 白名单扫描，违规返 `400 outbound_privacy_violation`。
4. 入站 `/events` 与 `/revocations` 按 `82 enterprise_collab_events` `(direction, enterprise_id, dedupe_key)` 幂等去重；撤权后中止关联委派与运行并回传 `/api/v1/collab/revocations/abort-ack`（失败入 outbox 持久重试）。

#### 2.3.5 两阶段离职交接与启动 Fail-Closed 对账（`FP-080`）

```mermaid
sequenceDiagram
    participant Hub as BotSeat Hub
    participant Src as 源员工实例 (员工 A)
    participant Dst as 目标员工实例 (继任主管 B)

    Hub->>Src: 1. POST /api/internal/handover/freeze
    Src-->>Hub: 冻结成功 (取消运行/停例行/吊销审批/关VNC/扫描不确定副作用)
    Hub->>Src: 2. POST /api/internal/handover/export
    Src->>Src: 白名单组装 + 隐私分离扫描 + 规范化 SHA-256
    Src-->>Hub: SanitizedBotHandoverBundle (v1)
    Hub->>Dst: 3. POST /api/internal/handover/stage-import (含权威目标所有者)
    Dst->>Dst: 验禁止键/SHA-256 + 不可见暂存 + 空白 bot_dm + seq=1 基线快照
    Dst-->>Hub: status = "staged"
    Hub->>Hub: 4. Hub 权威事务提交 (ownershipEpoch + 1)
    Hub->>Dst: 5. POST /api/internal/handover/activate (含 committed authorityReceipt)
    Dst->>Dst: 原子激活 active + epoch = source + 1
    Dst-->>Hub: lifecycleStatus = "active"
    Hub->>Src: 6. POST /api/internal/handover/finalize-source-cleanup
    Src->>Src: 标为 transferred + 移出原群 channel_members/释放群任务 + 写 31 retired_agents 墓碑
    Src-->>Hub: lifecycleStatus = "transferred"
```

- **统一创建登记**：普通创建与模板导入统一调用 `create_and_register_enterprise_bot`（携带真实 `created.ownership_epoch`）；Hub 4xx 永久拒绝时原子回滚删除刚创建的 Bot 与 `bot_dm`，Hub 5xx/断网瞬时失败时严格入 `82 enterprise_collab_events` outbox 重试。
- **启动对账 Fail-Closed**：`botseat-daemon` 启动阶段调用 `enforce_startup_ownership_reconciliation_fail_closed`（有界指数退避重试）；耗尽仍失败时置 `ownership_reconciled = false` 与 `policyState = paused_unverified`，标记遗留活跃企业 `runs` 为 `interrupted (authority_unverified)`，并由 `WorkerRuntime` 阻断全部后台队列与例行任务消费，直至周期对账恢复。

#### 2.3.6 模板/技能/知识闭环与企业插件中心（`FP-081`、`FP-082`）

1. `TemplateSanitizer` 确定性剥离私密/模型/凭据字段并扫描密钥、内网 IP、本地路径、PII、企业敏感词、未准入插件与工作流 DAG 环；工作流实例化强验重授权确认。
2. 策略指令遇未识别 `enforcement = "mandatory"` 立即暂停受影响实体；遇插件撤权指令立即清缓存并停用对应 `plugin_connections`。
3. `EnterprisePluginPolicyService` 坚持 Default-Deny + Single-Flight + 断连立删缓存；安装绕过缓存实时调 `install-check`；Pathway 3 `.zip` 强验 SHA-256 与路径安全；Pathway 4 内网 HTTP-MCP 经加密个人凭据执行真实 JSON-RPC 调用；未挂载本地执行宿主的非 MCP 插件调用明确返回 `501 plugin_runtime_unavailable` 并记 `failed`。

## 3. 数据与接口契约（严格对齐 83 表单一事实源）

全部持久化严格复用 `crates/botseat-db/migrations/0001_init.sql` 既有 11 张表（`01 users`、`02 sessions`、`07 bots`、`31 retired_agents`、`77 model_usage_records`、`78 bot_handovers`、`79 enterprise_channel_bindings`、`80 enterprise_delegations`、`81 enterprise_delegation_rules`、`82 enterprise_collab_events`、`83 enterprise_assets`）与插件表（`59`–`63`），零迁移修改。完整端点与请求头规范见 [docs/hub-protocol-contract.md](docs/hub-protocol-contract.md)。

## 4. 正确性属性与验证映射

| 属性 / 需求 | 验证方式 |
| --- | --- |
| 个人模式零污染 & 单前缀 `BOTSEAT_*`/`x-botseat-hub-*`（`FP-077`） | `botseat-core` 单测 + `auth_integration` + `spec011_enterprise_e2e::fp077_*`（含错误签名 401、超时窗口 401、keyId 轮转、动态 426） |
| 企业模型零绕过与 8 字段只读用量（`FP-078`） | `spec008_enterprise_governance` + `botseat-core` 单测 |
| 跨员工委派、`OriginChain`、出站脱敏与撤权（`FP-079`） | `botseat-core` 单测 + `spec011_enterprise_e2e::fp079_*` |
| 单所有者隔离、双用户两阶段交接、回滚、原群移出、启动对账 Fail-Closed（`FP-080`） | `botseat-core` 单测 + `spec011_enterprise_e2e::fp080_*`（含 4xx 登记回滚、5xx outbox、启动对账 5xx 阻断消费） |
| 模板脱敏、技能 SHA-256、未知强制策略与企业插件中心（`FP-081`、`FP-082`） | `botseat-plugins` 单测 + `spec011_enterprise_e2e::fp081_fp082_*`（含非 MCP 501 `plugin_runtime_unavailable`） |
