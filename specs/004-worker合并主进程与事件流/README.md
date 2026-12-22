# Spec 004：`worker` 合并主进程、鉴权、事件流与活动面板

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录（开发中/已进 IN_REVIEW 增量指引）**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)，本 Spec 本次做以下 4 项明确增量修订（原阶段 1～4 已完成基座不受推翻，请直接按 `tasks.md` 阶段 5 增量收口）：
> 1. **删除旧版 OutcomeGo Hub 过渡兼容（删减项）**：`SpaceEnvResolver` 移除 `OUTCOMEGO_*` 回退；`HubProxyAuthMiddleware` 移除 `x-outcomego-hub-*` 历史头组及双头组冲突（`400 hub_proxy_headers_conflict`）逻辑，仅校验唯一标准头组 `x-botseat-hub-{context,signature,key-id}`。
> 2. **`worker` 容器正式承接大脑 + 按需 `pi-model-bridge`（新增项）**：配合 `Spec 007/008` 将 `NativeAgentLoop` 与 `ModelExecutionGateway` 迁回 `worker`，`docker/worker.Dockerfile` 纳入轻量 Bun + `pi-model-bridge`（Unix Socket `/run/botseat/pi-bridge.sock`，总镜像预算由 110–140 MB 调整为 **160–200 MB**）；**企业模式走 Hub 网关时 `pi-model-bridge` 零启动（0 进程、0 内存）**，个人模式按需懒启动并支持空闲回收，PID 1 `SIGTERM` 停机时同步安全关闭。
> 3. **健康探针按 `BOTSEAT_SANDBOX_PROVIDER` 自适应（调整项）**：当 `BOTSEAT_SANDBOX_PROVIDER=none` 或云沙箱（`wuying`/`e2b`/`daytona`/`boat`/`local-vm`）按需休眠时，`/health` 与 `/api/v0/health` **不再将缺失本地 `computer:8790` 判为 `503 degraded`**（仅 `docker` 模式将其列为必需核心依赖）。
> 4. **预留内部代理与路由注入点（新增项）**：在 `botseat-daemon` 预留 `LlmGateway` / `SandboxDriver` 依赖注入点，并为沙箱内可选 `AcpRuntimeAdapter` 预留受短期单回合令牌保护的 `/api/internal/acp-model-proxy/*` 内部代理入口。

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程第二波的核心服务层施工规格，覆盖 `Spec 001` 全量功能对账总表中的 **`FP-017` ～ `FP-025`**，定义：

1. **单一 `worker` 容器与合并主进程（`FP-017`）**：构建路径统一为 `docker/worker.Dockerfile`，将原 `server`、`worker`、`migrate` 与 `asset-store-init` 合为单个 Rust 异步主进程 `botseat-daemon`（保留 `--role=all|server|worker`，默认 `all`，**统一由 `daemon` 执行迁移**）；镜像内置可选 PostgreSQL 17（含 `pg_dump`/`psql`）及仅启 PG、禁自动迁移的离线恢复入口。PID 1（`botseat-worker-init`）仅管生命周期与 `60s` 停机时序：个人空间默认托管内嵌 PG17（挂新卷 `botseat_worker_pg`，亦允许外接 PG17），企业空间或任一企业信号存在时缺外部 DB 严禁回落 `initdb`（直接 Fail-Closed 终止），外部 DB 就绪时零启动内嵌 PG17（0 进程、0 内存）；
2. **所有者鉴权与内部控制面守卫（`FP-018`）**：`required`/`disabled` 认证模式、`Argon2id` 密码哈希（登录兼容旧 `scrypt` 并在首次成功后透明重写为 `Argon2id`，存量迁移后旧会话统一失效重登）、Cookie/Bearer 滑动会话、登录限流与代理头校验、改密全端吊销、企业 Hub 代理 Ed25519 验签（同时支持 `x-botseat-hub-*` 与 `x-outcomego-hub-*` 同源头组，冲突即 `400` 拒绝）与 Shadow Session 钩子、企业强制能力门禁（`426`）及 `BOTSEAT_CONTROL_TOKEN` 内部控制面鉴权；
3. **健康探针、版本、更新编排与客户端引导（`FP-019`）**：`/health`、`/api/v0/health`、`/api/v0/system/version`、服务端更新与通道端点（`/api/v0/system/update`、`/api/v0/system/update-channel`、`/api/internal/system/update-agent`）、同快照高水位 `/api/v0/client-bootstrap`、`/api/v0/client-runtime` 及内部协同端点；
4. **提交有序增量事件流与全量主题总表（`FP-020`）**：`events` 事务尾部 `pg_advisory_xact_lock` 顺序取号、拉驱动背压 SSE（`/api/v0/events`）与长轮询兜底（`/api/v0/events/poll`，单批 64 条）、同进程 `broadcast` + PG `LISTEN/NOTIFY` 双路唤醒、`snapshot.required` 断层恢复，以及完整登记 118 项公开与内部事件主题（服务端过滤内部 `outcome.*`，对外 Outcome 用 `goal.*`，群目标用独立 `group_goal.*`）；
5. **内容寻址资产存储与全文检索（`FP-021`）**：SHA-256 附件上传/去重/Range 下载/安全响应头/引用清理，以及基于 PG17 `search_documents`（`TSVECTOR` + GIN）的权限感知全文检索；
6. **移动推送与在线活跃感知防重推（`FP-022`）**：APNs（HTTP/2 ES256）与 FCM v1（RS256 OAuth2）设备登记（`push_devices` 使用 `installation_id` + `auth_session_id` 实现登出级联吊销）与投递、基于独立物理表 `notification_presences` 每客户端一行的无全局锁并发租约（`POST /api/v0/notification-presence`，兼容 `PUT`）、桌面在线抑制移动推送与通知偏好控制；
7. **Bot 活动状态面板与队列摘要（`FP-023`）**：`/api/v0/activity`、`/api/v0/needs-me`、`/api/v0/plugin-work` 与三层活动状态面板（总览 / 单 Bot / 任务详情），密钥脱敏以结构化字段白名单控制为主、有界定长文本替换（`********`，阈值 ≥8 字符）为辅，面板内幂等 `approve`/`reject`（删除固定返回 `501` 的 `undo` 端点）与企业 Bot 所有权校验；
8. **对话发送后即时终止（`FP-024`）**：分支停止（`/channels/:id/branches/:bid/stop`）、单 Run 取消（`/runs/:id/cancel`）、群聊整轮停止（`/channels/:id/round/stop`）与 Bot 停止（`/bots/:id/stop`），彻底收敛未派发取消死角、群聊停当前续接接力与 `expectedRunIds` 防迟到误停；
9. **系统基础设置聚合（`FP-025`）**：基于 `Spec 002` 83 张独立物理表中的 `system_settings` 管理用户时区、位置共享（乐观锁修订）、特性开关（企业模型拒绝码统一 `enterprise_model_managed_by_hub`）与侧边栏偏好。

本 Spec 严格复用 `Spec 002` 定义的 **83 张独立物理 PG17 表**单一事实源（`users.id`/`sessions.id` 统一为 `TEXT`）与 `botseat-core` 领域契约，不另建冗余表，且严禁在当前仓库包含任何企业 Hub 私有实现。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 9 项核心功能需求（逐项映射 `FP-017` ～ `FP-025`）与 3 项非功能需求
- 设计文档：[design.md](design.md) — 双模式 PID 1 监管架构、Crate 装配、事件流背压状态机、推送防重推、面板打码与停止围栏、错误处理与正确性属性
- 任务清单：[tasks.md](tasks.md) — 分 4 阶段的人话版施工任务清单与逐项验证门禁
- 补充文档：
  - [docs/api-contracts.md](docs/api-contracts.md) — `FP-018` ～ `FP-025` 全量 HTTP / SSE / Long-Poll 外部路由、请求头、JSON 载荷、错误码与打码规则施工详表
  - [docs/README.md](docs/README.md) — 补充文档目录说明

## FP 覆盖速查表

| 对账编号 | 能力摘要 | 对应需求 | 对应设计章节 |
| --- | --- | --- | --- |
| `FP-017` | 单一 `worker` 容器与合并主进程、双模式 PG17 与 PID 1 优雅停机 | `requirements.md` 需求 1 | `design.md` §2.1、§2.3.1、§3.1 |
| `FP-018` | 所有者认证、改密全端吊销、Hub 代理验签钩子与内部控制面鉴权 | `requirements.md` 需求 2 | `design.md` §2.3.2、§3.3.1、`docs/api-contracts.md` §1 |
| `FP-019` | `/health`、`/system/version`、`/client-bootstrap` 与 `/client-runtime` | `requirements.md` 需求 3 | `design.md` §3.3.2、`docs/api-contracts.md` §2 |
| `FP-020` | SSE / Long-Poll 强有序增量事件流、双路唤醒与 `snapshot.required` | `requirements.md` 需求 4 | `design.md` §2.3.3、§3.2.1、§3.3.3、`docs/api-contracts.md` §3 |
| `FP-021` | SHA-256 内容寻址附件资产存储与全局全文搜索 `/api/v0/search` | `requirements.md` 需求 5 | `design.md` §3.3.4、`docs/api-contracts.md` §4 |
| `FP-022` | APNs/FCM 移动推送、通知偏好与 `notification-presence` 防重推 | `requirements.md` 需求 6 | `design.md` §2.3.4、§3.2.2、§3.3.5、`docs/api-contracts.md` §5 |
| `FP-023` | Bot 活动状态面板三层投影、定长打码、面板内批准与 `/needs-me` | `requirements.md` 需求 7 | `design.md` §2.3.5、§3.2.3、§3.3.6、`docs/api-contracts.md` §6 |
| `FP-024` | 对话发送后即时终止（分支/单 Run/群聊整轮停止与取消死角收敛） | `requirements.md` 需求 8 | `design.md` §2.3.6、§3.3.7、§4.2、`docs/api-contracts.md` §7 |
| `FP-025` | 系统基础设置聚合（时区、位置共享、特性开关、侧边栏排序） | `requirements.md` 需求 9 | `design.md` §3.3.8、`docs/api-contracts.md` §8 |
