# Spec 011：企业空间接入与 Hub 协作（2026-12-22 废止旧 Hub 过渡兼容）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) 决议 1：**确认不再维护老版 OutcomeGo Hub 的过渡兼容，后续 Hub 将按新代纯 Rust 架构重写**。因此本 Spec 同步做以下减负收敛：
> 1. **`FP-097`（原 OutcomeGo Hub 双前缀/跨代兼容）正式变更为 `CANCELLED（免实现）`**：删除 `OUTCOMEGO_*` 环境变量回退、`x-outcomego-hub-*` / `x-outcomego-*` 历史请求头组、`BOTSEAT_HUB_COMPAT_PROFILE=dual|outcomego` 双发模式、`native → pi` 上报映射以及旧 TS 员工实例跨代交接兼容；
> 2. **保留新代 BotSeat Hub 的核心纯协议能力**：继续完整实现标准单前缀 `BOTSEAT_*` / `x-botseat-hub-*` 的 Ed25519 验签与 Shadow Session、企业模式零启内嵌 PG17（以及企业模式零启 `pi-model-bridge`）、`FP-077` ～ `FP-082` 全部企业治理能力。

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程（第四波）的**企业空间接入、跨仓治理与原 OutcomeGo Hub 双向兼容施工级规格**，完整承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 功能对账总表中的 **`FP-077` ～ `FP-082`** 与 **`FP-097`**，严格遵守 [BotSeat 与 Hub 双仓协作规范](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md) 及 [原 OutcomeGo Hub 兼容策略与后续改造方案](../001-BotSeat-Rust轻量化重写总体规划/docs/hub-compatibility-and-evolution.md)。

本 Spec 坚持**双仓绝对边界**：BotSeat 仓库保持独立构建、测试与发布，绝不包含 Hub 私有源码、内部表直连或混合打包；所有企业能力均通过标准 HTTP/JSON 协议、Ed25519 反向代理签名与环境变量契约与 Hub 协同，并严格基于 [Spec 002 核心领域模型与 PG17 数据库基座（83 表单一事实源）](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的 11 张企业核心与共享物理表落地：

- **身份与会话表**：`01 users`（`id TEXT PK` 兼容非 UUID 外部身份，支持 `is_shadow` 影子用户）、`02 sessions`（`id TEXT PK`，支持 `source = local | hub_shadow`）
- **机器人、离职交接与撤权墓碑表**：`07 bots`（含 `space_type`、`enterprise_lifecycle`、`ownership_epoch`、`target_computer_id`）、`31 retired_agents`（独立不可逆撤权与清理重试墓碑表）、`78 bot_handovers`
- **企业模型计量表**：`77 model_usage_records`
- **企业协作与资产表**：`79 enterprise_channel_bindings`（含 `after_sequence`）、`80 enterprise_delegations`（含 `acceptance_lock_version`）、`81 enterprise_delegation_rules`、`82 enterprise_collab_events`（复合唯一键 `(direction, enterprise_id, dedupe_key)`）、`83 enterprise_assets`

### 对账条目覆盖总表（`FP-077` ～ `FP-082`、`FP-097`）

| 编号 | 能力主题 | 处置 | 对应需求 | 对应设计章节 | 对应任务阶段 |
| --- | --- | --- | --- | --- | --- |
| `FP-077` | 个人/企业分服连接、多端身份与分区隔离、强制客户端能力门禁、断连 fail-closed 不回退个人服务器 | **`KEEP`** | `requirements.md` 需求 1 | `design.md` §2.1、§2.3.1、§3.2.1、§3.3.1 | `tasks.md` 阶段 1 |
| `FP-097` | 原 OutcomeGo Hub 双向向前兼容层（`OUTCOMEGO_*` / `x-outcomego-*` 双前缀、双发模式与跨代 TS 交接） | **`CANCELLED`（2026-12-22 拍板移除；仅保留新代单前缀 `BOTSEAT_*` / `x-botseat-hub-*` 验签、Shadow Session 与零启内嵌 PG17）** | `requirements.md` 需求 2（已精简） | `design.md` §2.3.2（已精简） | `tasks.md` 阶段 1（按单前缀精简实施） |
| `FP-078` | 企业统一模型治理（16 能力槽全走 Hub 网关、全端隐藏模型配置、403 拦截写操作、断连不回退个人模型、只读脱敏本人 Token 用量） | **`KEEP`** | `requirements.md` 需求 3 | `design.md` §2.3.3、§3.2.3、§3.3.3、`docs/hub-protocol-contract.md` §3 | `tasks.md` 阶段 2 |
| `FP-079` | 企业目录、企业频道绑定、跨员工 Outcome 委派、转派 `OriginChain` 范围上限、自动接单规则、出站脱敏器与撤权中止 | **`KEEP`** | `requirements.md` 需求 4 | `design.md` §2.3.4、§3.2.4、§3.3.4、§4.2.1、`docs/hub-protocol-contract.md` §4 | `tasks.md` 阶段 3 |
| `FP-080` | 机器人单所有者数据隔离与两阶段离职交接协议（`freeze` → `export` → `stage-import` → `activate` → `finalize` / `rollback`、`ownership_epoch` 递增与旧会话/原验收权阻断） | **`KEEP`** | `requirements.md` 需求 5 | `design.md` §2.3.5、§3.2.5、§3.3.5、§4.2.2、`docs/hub-protocol-contract.md` §5 | `tasks.md` 阶段 4 |
| `FP-081` | 角色模板、Outcome 工作流模板提交审核与脱敏、强制重授权实例化、企业技能/知识资产闭环与策略指令实时生效 | **`KEEP`** | `requirements.md` 需求 6 | `design.md` §2.3.6、§3.2.6、§3.3.6、§4.2.3、`docs/hub-protocol-contract.md` §6 | `tasks.md` 阶段 5 |
| `FP-082` | 企业版插件中心 Hub 权限联动（默认拒绝）、实时安装校验、运行时拦截、企业私有 `.zip` 插件包 SHA-256 校验下载与内网 HTTP-MCP 集成 | **`KEEP`** | `requirements.md` 需求 7 | `design.md` §2.3.7、§3.2.7、§3.3.7、`docs/hub-protocol-contract.md` §7 | `tasks.md` 阶段 5 |

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 7 项核心功能需求（100% 追踪 `FP-077` ～ `FP-082` 与 `FP-097`）、3 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — Rust 企业适配分层架构、核心组件、PG17 表精确映射、状态机、错误处理、正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 分 6 阶段的人话版施工任务清单、FP 逐项追踪矩阵与验收命令
- 补充文档：
  - [docs/hub-protocol-contract.md](docs/hub-protocol-contract.md) — BotSeat ↔ Hub 双向 HTTP/JSON 协议全表、双前缀变量与请求头映射、Ed25519 验签规范、错误码全表、脱敏与交接载荷契约及 H1–H3 演进验收矩阵
  - [docs/README.md](docs/README.md) — 补充文档目录说明
