# 设计文档 - `worker` 合并主进程、鉴权、事件流与活动面板

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录（增量适配指引）**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) §3.2（详见 `tasks.md` 阶段 5 增量收口）：
> 1. **清理旧版 OutcomeGo Hub 过渡兼容**：`SpaceEnvResolver` 移除 `OUTCOMEGO_*` 回退；`HubProxyAuthMiddleware` 移除 `x-outcomego-hub-*` 头组与 `400 hub_proxy_headers_conflict` 分支，仅校验唯一标准头组 `x-botseat-hub-*`；
> 2. **`worker` 承接大脑与按需 `pi-model-bridge`（方案 B1）**：`docker/worker.Dockerfile` 纳入轻量 Bun 与 `/app/pi-model-bridge`（Unix Socket `/run/botseat/pi-bridge.sock`，总镜像预算调整为 `160–200 MB`），个人模式按需懒启动并支持空闲回收与 `SIGTERM` 同步关闭，企业模式零启动（0 进程、0 内存）；
> 3. **健康探针按 `BOTSEAT_SANDBOX_PROVIDER` 自适应**：仅 `docker` 模式将本地 `computer:8790` 列为必需核心依赖，`none`（`computer: disabled`）与云沙箱/`local-vm`（`computer: on_demand`）均保持整机 `200 ready`；
> 4. **预留内部代理与注入点**：在 `botseat-daemon` 预留 `LlmGateway` / `SandboxDriver` 注入点与 `/api/internal/acp-model-proxy/*` 内部受保护代理路由骨架。

## 1. 概述

### 1.1 目标

- 用单一 `worker` 容器与 Rust 异步合并主进程 `botseat-daemon`（装配 `botseat-server` + `botseat-worker` + `botseat-db`）替代原多进程/多容器控制面，支持个人模式内嵌 PG17 与企业模式外部 PG17 零启内嵌库；
- 100% 精确落地 `FP-017` ～ `FP-025` 的外部 HTTP / SSE / Long-Poll / 推送 / 活动面板 / 停止契约，保持现有桌面端、Web 端、移动端与 CLI 零破坏兼容；
- 严格复用 `Spec 002` 的 PG17 表结构与 `botseat-core` 零 IO 领域契约，不引入额外表或冗余状态存储。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-017`） ～ 需求 9（`FP-025`）
- `requirements.md` 非功能需求 1（性能与资源占用）、非功能需求 2（可靠性与容错）、非功能需求 3（安全与可维护性）

### 1.3 技术约束

- **语言与运行时**：Rust（Edition 2024，MSRV `1.86+`）、`tokio`（多线程运行时）、`axum`、`tower`、`tower-http`、`reqwest`（`rustls-tls` + HTTP/2 用于 APNs/FCM）、`argon2`、`scrypt`（仅用于验证存量迁移旧密码并透明升级至 Argon2id）、`ed25519-dalek`、`p256`、`rsa`/`jsonwebtoken`、`subtle`（恒定时间比对）、`sha2`、`regex`、`tracing`
- **数据层**：严格对齐 `Spec 002` **83 张独立物理 PG17 表**单一事实源（`crates/botseat-db` + `sqlx`，`users.id`/`sessions.id` 为 `TEXT`）：`users`, `sessions`, `system_settings`, `notification_presences`, `events`, `job_queue`, `outbox_deliveries`, `push_devices`, `assets`, `search_documents`, `bots`, `channels`, `channel_members`, `channel_messages`, `channel_notifications`, `channel_rounds`, `channel_deliveries`, `channel_read_states`, `runs`, `run_items`, `bot_run_leases`, `subagents`, `routines`, `routine_executions`, `outcomes`, `outcome_work_items`, `outcome_decisions`, `approval_requests`, `process_secrets`, `plugin_connections`, `plugin_work_items`, `computers`, `host_machines`
- **容器与双仓约束**：
  - `worker` 镜像构建路径统一为 **`docker/worker.Dockerfile`**，基于精简 Debian/Alpine + PostgreSQL 17 二进制（保留 `postgres`, `initdb`, `pg_ctl`, `pg_isready`, **`pg_dump`, `psql`**）+ 静态/准静态 `botseat-worker-init`（PID 1）与 `botseat-daemon`，严禁以特权模式运行，严禁与 `computer` 共享 PID 命名空间；
  - 本仓库仅实现员工实例侧与个人侧协议，严禁包含任何企业 Hub 私有代码或配置。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph WorkerContainer["容器：worker（docker/worker.Dockerfile，无特权，目标镜像 110-140 MB，stop_grace_period=60s）"]
        Pid1["PID 1: botseat-worker-init（仅管生命周期与 60s 停机，不跑迁移）\n├── 统一空间/DB 解析：企业信号缺外部 DB 严禁回落 initdb（Fail-Closed）\n├── 个人内嵌：校验 botseat_worker_pg 无旧库标志表 + 拉起 PG17 + pg_isready\n├── 支持 --pg-only-maintenance（仅启 PG17、禁 daemon 与自动迁移，供 pg_dump/psql）\n├── 启动并监管 botseat-daemon (--role=all)\n└── SIGTERM/SIGINT (60s)：先排空 daemon (≤35s) 再 pg_ctl stop -m fast -t 20"]

        subgraph Daemon["botseat-daemon（Rust 单进程，空载 < 40 MB，唯一迁移执行者）"]
            Router["botseat-server (axum)\n├── 路径规范化 (/api/v0/* -> /api/*)\n├── 鉴权中间件 (Session / scrypt->Argon2id / Hub 双头组 Ed25519 / Control Token)\n├── Health / Version / Update / 同快照 Bootstrap / 内部协同端点\n├── 提交有序 SSE & Long-Poll EventStream（118 项主题 / 过滤 outcome.*）\n├── Assets (SHA-256 + Range) & Search\n├── Notifications & notification_presences（每客户端一行，无全局锁）\n├── Activity & Activity Panel (结构化裁剪为主 + 有界 mask_secrets)\n├── Stop Endpoints (branch/run/round/bot)\n└── System Settings (TZ/Location/Features/Sidebar)"]

            Wakeup["EventWakeupHub\n├── 进程内 tokio::sync::broadcast\n├── PG LISTEN botseat_events\n└── 单调 version 防查询/等待竞态"]

            WorkerLoop["botseat-worker\n├── sqlx 83 表自动迁移 + 启动恢复\n├── job_queue 消费 (bot-wake/bot-provision/transcript-project/automation/outcome/push/maintenance/enterprise-collab)\n├── PushNotificationDispatcher (APNs H2 / FCM v1)\n└── 周期调度 (routine 1s / push 2s / store 5s / stalled 30s)"]
        end

        EmbPg[("可选内嵌 PG17（含 pg_dump/psql）\n/data/postgres (botseat_worker_pg)\n企业模式: 0 进程")]
        AssetFs[("SHA-256 资产目录\n/data/assets")]
    end

    ExtPg[("企业外部 PG17\n(BOTSEAT_DB_MODE=external)")]
    Computer["computer 容器 (8790)"]
    Hub["BotSeat Hub (仅企业模式)"]
    ApnsFcm["APNs (HTTP/2) / FCM v1"]

    Pid1 --> EmbPg
    Pid1 --> Daemon
    Router <--> Wakeup
    WorkerLoop <--> Wakeup
    Daemon --> EmbPg
    Daemon -.企业模式.-> ExtPg
    Daemon --> AssetFs
    Daemon <--> Computer
    Daemon -.企业模式.-> Hub
    WorkerLoop --> ApnsFcm
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-daemon`（含 `botseat-worker-init`） | PID 1 监管、内嵌/外接 PG17 模式切换、`--role` 装配、全局 `CancellationToken` 优雅停机 | 环境变量、CLI 参数、POSIX 信号 | 进程生命周期与退出码 |
| `botseat_server::auth` | 会话认证、Argon2id 校验、登录限流、Origin/代理头解析、Hub Ed25519 验签与 Shadow Session、内部控制面鉴权 | HTTP 请求与 `users`/`sessions` | `AuthContext` 或 `401`/`403`/`426` |
| `botseat_server::health` | 单飞依赖探测（DB/Queue/Computer/Inference/Transcription）、2 秒缓存、版本与 `client-bootstrap` 聚合 | 探测请求与运行态 | Health / Version / Bootstrap JSON |
| `botseat_server::events` | 拉驱动背压 SSE 流、Long-Poll 聚合、游标断层判定、双路唤醒与保留裁剪 | `after` 游标、`waitMs`、唤醒信号 | `ProductEvent` 批次或 `snapshot.required` |
| `botseat_server::assets` | 双模式附件上传（JSON/流）、SHA-256 去重、Range 响应与安全头生成 | 上传流 / `:sha256` + `Range` | `201` 资产元数据 / `200`/`206`/`416` |
| `botseat_server::search` | NFKC 分词、前缀 `tsquery` 构造、企业可见性过滤与候选重排 | `q`, `category`, `actor` | `SearchResponse`（至多 24 条） |
| `botseat_server::notifications` | 推送设备登记、在线活跃租约更新、通知偏好、已读/静音事务与快照 | 推送请求与 `AuthContext` | `PushDeviceView` / `NotificationRouting` |
| `botseat_worker::push` | `outbox_deliveries` 认领、在线抑制与 `final_only` 暂挂判定、APNs H2 & FCM v1 发送 | `outbox_deliveries` 行 | 投递状态回写与失效设备禁用 |
| `botseat_server::activity_panel` | 三层活动投影、`mask_secrets` 服务端唯一打码出口、面板内审批路由与所有权校验 | `runs`/`run_items`/`routines`/`approvals`/`outcomes` | 脱敏面板响应 / 幂等审批结果 |
| `botseat_server::stop` | 分支停止、单 Run 取消围栏、群聊整轮停止与补停、Bot 停止 | 停止请求与 `expectedRunIds` | `RunCancelView` / `ChannelRoundStopView` |
| `botseat_server::settings` | 时区、位置共享乐观锁、特性开关（企业脱敏）与侧边栏偏好读写 | 设置请求与 `SpaceConfig` | `system_settings` JSONB 视图 |

### 2.3 关键流程

#### 2.3.1 `worker` 容器双模式启动、离线维护入口与 PID 1 `60s` 优雅停机（`FP-017`）

1. **统一空间与数据库模式解析（Fail-Closed，对齐 `Spec 003`）**：
   - PID 1（`botseat-worker-init`）与 `botseat-daemon` 统一调用 `botseat-core::SpaceEnvResolver`（同时识别标准 `BOTSEAT_*` 与旧前缀 `OUTCOMEGO_*` 回退）：空间模式仅由 `BOTSEAT_SERVER_KIND`（回退 `OUTCOMEGO_SERVER_KIND`，`personal` | `enterprise_employee_instance`）决定，非空 `BOTSEAT_HUB_URL`/`OUTCOMEGO_HUB_URL`、`BOTSEAT_ENTERPRISE_ID`/`OUTCOMEGO_ENTERPRISE_ID`、`BOTSEAT_HUB_INSTANCE_TOKEN`/`OUTCOMEGO_HUB_INSTANCE_TOKEN` 视为企业信号；`BOTSEAT_DB_MODE`（`embedded` | `external`）仅决定数据库位置。
   - **企业空间 Fail-Closed**：只要解析结果为 `enterprise_employee_instance` 或存在任一 `BOTSEAT_*`/`OUTCOMEGO_*` 企业信号（含老 Hub 零改配置仅注入 `OUTCOMEGO_*` 场景），必须满足外部 `DATABASE_URL` 完整有效且禁用内嵌库；否则 PID 1 在**触碰 `/data/postgres` 与调用 `initdb` 前立即 Fail-Closed 非零退出**，严禁回落内嵌库。
   - **外部数据库模式**（个人配置 `BOTSEAT_DB_MODE=external` 或企业完整外部库）：**绝不初始化、绝不拉起内嵌 PG17（0 进程、0 内存）**。
   - **个人内嵌数据库模式**（`BOTSEAT_SERVER_KIND=personal` 且 `BOTSEAT_DB_MODE=embedded`）：挂载新卷 **`botseat_worker_pg`** 到 `/data/postgres`。检查 `/data/postgres/PG_VERSION`：若为空目录，以非 root `postgres` 用户执行 `initdb -D /data/postgres --encoding=UTF8 --locale=C.UTF-8`；拉起内嵌 PG17（仅监听 `127.0.0.1:5432` 或 Unix Socket `/run/postgresql`）并等待 `pg_isready`（上限 30s）；随后校验库中不存在旧版 Prisma/v1 标志表（否则立即 Fail-Closed 终止并提示使用 `Spec 003` `botseat migrate export/import` 迁移）。
2. **PG-only 离线维护与恢复入口（配合升级备份/回滚，与 [Spec 003 设计文档](../003-单静态二进制CLI与双容器编排/design.md#233-持久化升级与自动回滚状态机) 双向约定）**：
   - 镜像（`docker/worker.Dockerfile`）保留 `pg_dump` 与 `psql` 二进制，内嵌 PG17 默认库与角色固定为 `-U botseat -d botseat`；
   - **在线维护模式备份**（`worker` 运行态、`computer` 已停）：CLI 执行 `docker compose exec -T worker pg_dump -U botseat -d botseat --clean --if-exists`；
   - **离线 PG-only 备份**：CLI 执行 `docker compose run --rm --no-deps --entrypoint botseat-worker-init worker --pg-only-maintenance -- pg_dump -U botseat -d botseat --clean --if-exists`；
   - **离线 PG-only 还原**：CLI 执行 `docker compose run --rm -T --no-deps --entrypoint botseat-worker-init worker --pg-only-maintenance -- psql -v ON_ERROR_STOP=1 -U botseat -d botseat`（stdin 喂入备份 SQL）；
   - 当以 `botseat-worker-init --pg-only-maintenance -- <cmd...>` 启动一次性维护容器时，PID 1 **仅拉起内嵌 PG17 并执行 `--` 后的指定维护命令（如 `pg_dump` / `psql`），严禁拉起 `botseat-daemon`、严禁触发 `sqlx` 自动迁移**，命令完成后即执行 `pg_ctl stop -m fast` 退出。
3. **主进程启动（唯一迁移执行者）**：
   - PID 1 仅管进程生命周期，拉起 `botseat-daemon --role=${BOTSEAT_DAEMON_ROLE:-all}`；
   - **统一由 `botseat-daemon` 执行 `botseat_db::migrate::run(&pool)`** 完成 83 张 PG17 表幂等建表/升级；
   - 若角色包含 `worker`：依次执行启动恢复（`recover_rounds`、`recover_durable_work`、`recover_request_progress`、`recover_routine_executions`、`recover_outcome_work_items`、`recover_memory_curation`、`push_dispatcher.drain()`），然后严格对齐 `Spec 002` `job_queue.queue_name` 白名单拉起队列消费者（`bot-wake` 并发 `BOTSEAT_WORKER_CONCURRENCY` 默认 8、`bot-provision` 1、`transcript-project` 1、`automation` 1〔含例行任务派发〕、`outcome` 2、`push` 1、`maintenance` 1、`enterprise-collab` 1）及 5 个周期循环（routine pass `1s`、push drain `2s`、agent-store reconcile `5s`、memory review `5s`、stalled wake `30s`）；
   - 若角色包含 `server`：启动 `axum` 监听 `BOTSEAT_SERVER_HOST:BOTSEAT_PORT`（默认 `0.0.0.0:8787`，宿主机由 Compose 映射 `BOTSEAT_API_PORT -> BOTSEAT_PORT`），并初始化 `EventWakeupHub` 与托管静态 Web 处理器（`BOTSEAT_WEB_ROOT`）。
4. **`60s` 优雅停机时序（严格匹配 Compose `stop_grace_period: 60s`）**：
   - PID 1 收到 `SIGTERM` / `SIGINT` 后转发 `SIGTERM` 给 `botseat-daemon`；
   - `botseat-daemon` 触发全局 `CancellationToken`：停止接受新 HTTP 请求、关闭 SSE/WS 连接、停止全部周期定时器、停止认领新 `job_queue` 作业、等待在途作业与并发任务收敛（默认宽限 `30s`）、关闭数据库连接池后返回 `0`；
   - PID 1 等待 `botseat-daemon` 退出（超时 `35s` 强停子进程，为 PG17 留足安全停库预算）；
   - 若为内嵌 PG17 模式，PID 1 执行 `pg_ctl -D /data/postgres -m fast -w -t 20 stop`，确认 PG17 干净落盘退出后 PID 1 退出 `0`（总耗时 `≤ 55s < 60s` 宽限期）。

#### 2.3.2 统一请求鉴权与企业门禁管线（`FP-018`）

1. **路径前缀规范化**：所有 `/api/v0/...` 请求先在入口中间件无损映射为内部标准路径 `/api/...`（保持 `/api/auth/*`、`/health`、`/calendar/feed/*`、`/caldav/*` 原样路由）。
2. **三类路由分流**：
   - **免登录公开路由**：`GET /health`、`GET /api/health`、`GET /api/system/version`、`GET /api/auth/config`、`POST /api/auth/login`、`POST /api/auth/sign-out`、`GET /api/plugin-oauth/callback`、`GET /api/templates/:uuid`、Webhook 接收端点；
   - **内部控制面路由（`/api/internal/*`）**：使用 `subtle::ConstantTimeEq` 校验 `Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`，失败立即 `401`；
   - **受保护业务路由（含 `/api/assets/:sha256`）**：当 `effective_auth_mode == Required`（企业模式强制为 `Required`）时：
     - 若处于企业模式且存在 Hub 代理验签头：**同时支持 `x-botseat-hub-*` 与 `x-outcomego-hub-*` 两组同源头组**；若同一请求同时携带两组头或出现跨组混用/冲突，立即返回 **`400 hub_proxy_headers_conflict`** 拒绝；同源头组经 Hub Ed25519 公钥验签、校对 `enterpriseId`/`memberId` 头与 `±5 分钟` 时钟偏移后，调用 `ensure_hub_proxy_shadow_session` 在 `users`（`id TEXT`, `is_shadow=true`）与 `sessions`（`id TEXT`, `source='hub_shadow'`，5 分钟内存缓存 + single-flight）幂等落库，注入 `AuthContext`；验签失败返回 `401`；
     - 否则从 Cookie 或 `Authorization: Bearer` 解析会话令牌，SHA-256 查 `sessions` 表（校验 `revoked_at IS NULL AND expires_at > now()`），命中且距上次刷新满 24 小时则滑动续期 7 天；未命中返回 `401`；
   - **密码哈希兼容升级**：`POST /api/auth/login` 按 `users.password_algo` 验证密码——新账号与改密默认 `argon2id`，**存量迁移账号兼容旧 `scrypt` 哈希，首次登录验密成功后在同一请求中透明重算为 `argon2id` 并更新 `password_hash` 与 `password_algo`**；存量迁移后历史旧会话统一失效要求重新登录。
   - **企业强制客户端能力门禁**：在企业模式下对所有业务 `/api/*` 请求校验 `x-botseat-client-capabilities` 必须包含全部强制能力，否则 fail-closed 返回 `426 enterprise_capability_missing`。
3. **改密与登出级联吊销**：
   - `POST /api/auth/sign-out`：先删除/吊销 `sessions` 行，再回收该会话的 VNC/屏幕流连接、清零用户位置共享、按 `push_devices.auth_session_id = $sessionId` 将关联推送设备置为 `active = false`、将 `notification_presences` 对应活跃行置为 `active = false, expires_at = epoch(0)`、吊销宿主机临时会话；
   - `botseat-daemon owner-credentials`（仅从 stdin 读 JSON）：在单事务内 `DELETE FROM sessions` 并更新 `users.username`/`password_hash`（`password_algo = 'argon2id'`），立即让所有端会话失效。

#### 2.3.3 提交有序事件写入、同快照 `client-bootstrap` 与拉驱动背压 SSE（`FP-020`）

1. **事务尾部顺序取号与同快照高水位（消除并发反序漏读）**：
   - **`events` 提交有序写入**：`events.sequence` 为 `BIGINT PK`（**严禁使用裸 `BIGSERIAL`**，防止并发事务先取号后提交引发反序漏读）。每次 `append_event` 必须在业务事务**最尾部**获取 `pg_advisory_xact_lock(742300, 1)`，执行 `SELECT COALESCE(MAX(sequence), 0) + 1 FROM events` 后插入并立即提交，确保对外可见序号严格等同于提交顺序。
   - **`client-bootstrap` 同快照高水位**：`GET /api/v0/client-bootstrap` 在单一 `BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY` 快照内同时查询 `cursor = COALESCE(MAX(sequence), 0)` 与全量首屏实体，客户端随后以 `after=<cursor>` 订阅 SSE/Long-Poll，绝对不漏、不乱序。
2. **双路零竞态 `EventWakeupHub`**：
   - 维护原子单调递增计数器 `version: AtomicU64` 与 `tokio::sync::watch::Sender<u64>`；
   - 同进程每次 `append_event` 事务提交后立即调用 `hub.notify()`（递增 `version` 并广播）；同时独立后台任务维持一条 PG `LISTEN botseat_events` 连接，收到跨进程 `NOTIFY` 时同样调用 `hub.notify()`；
   - 当 `LISTEN` 连接断开时，标记 `listen_healthy = false`，按 `1s` 间隔重连，等待窗口上限临时降级为 `1500 ms` 轮询兜底。
3. **拉驱动有界流式输出与事件主题过滤**：
   - 客户端连接 `GET /api/v0/events?after=<seq>` 后，先发送 `: connected\n\n`；
   - 仅当底层 HTTP 写缓冲就绪拉取下一帧时，先读取 `observed = hub.version()`，再查询 `event_window_after(cursor, 64)`（**按 `topic NOT LIKE 'outcome.%'` 过滤内部 Outcome 事实主题**；对外 Outcome 用 `goal.*`，统筹群目标用独立 `group_goal.*`，全量 118 项主题见 [docs/api-contracts.md](docs/api-contracts.md) §9）：
     - 若 `cursor_expired || cursor_ahead`：发射单条 `topic = "snapshot.required"` 事件并将本地 `cursor` 重置为 `latest ?? 0`；
     - 若 `events.len() > 0`：更新 `cursor` 为末条序号并打包输出至多 64 条 `id: ...\nevent: product\ndata: ...\n\n`；
     - 若为空：等待 `hub.wait_change(observed, 15_000ms)`；超时未变则输出 `: keepalive\n\n`，若唤醒则立刻在本轮复查输出，避免等待下一次心跳。
   - 查询出错时发射 `event: stream-error\ndata: {"message":"..."}\n\n` 并执行 `1500 ms` 退避。

#### 2.3.4 移动推送在线防重推与投递（`FP-022`）

1. **在线活跃上报（`POST /api/v0/notification-presence`，兼容 `PUT`）**：
   - 严格使用独立物理表 `06 notification_presences`（**每客户端一行 `client_id TEXT PK`，彻底去除全局咨询锁串行更新**）；
   - 计算租约时长：`active = false` 时为 `0`；`ios`/`android` 为 `60_000 ms`；`macos`/`windows` 为 `clamp(0, 60_000, (300 - idleSeconds) * 1000)`；
   - 通过单条原子 SQL `INSERT INTO notification_presences (...) VALUES (...) ON CONFLICT (client_id) DO UPDATE SET active = EXCLUDED.active, client_seq = EXCLUDED.client_seq, channel_id = EXCLUDED.channel_id, expires_at = EXCLUDED.expires_at, updated_at = now() WHERE notification_presences.client_seq < EXCLUDED.client_seq AND notification_presences.user_id = EXCLUDED.user_id AND notification_presences.platform = EXCLUDED.platform` 保证行级强有序防乱序与零全局锁竞争；后台定期清理超过 24 小时过期的孤立行。
2. **投递判定与发送**：
   - `PushNotificationDispatcher` 每 2 秒或受通知唤醒触发 `drain()`，通过 `FOR UPDATE SKIP LOCKED` 认领最多 `100` 条 `outbox_deliveries`（`topic = 'push.notification'`，`status IN ('pending', 'failed')`，`attempts < 5`，`available_at <= now()`）；
   - 复核 `push_devices`（`active = true` 且关联 `auth_session_id` 未被吊销/过期）、计算最新 `unread_badge_count`、聚合 `notification_presences` 活跃水位得到 `notification_routing`：
     - 若 `payload.kind != "badge-sync"` 且 `suppress_mobile_notification(routing, device.platform, now)` 为真（`smartEnabled && mobileActiveUntil <= now && max(macActiveUntil, windowsActiveUntil) > now`），直接标记该条投递为已退场（`delivered`），抑制手机弹窗；
     - 若 `botMessageLevel == "final_only"` 且 `payload.kind == "message"` 非结算消息，标记暂挂（`held: "not_final"`）待轮次结算后释放；
   - 外部 HTTP/2 网络调用完全位于数据库事务之外：通过原生 Rust `ApnsClient`（ES256 P-256 JWT 50 分钟缓存、4096 字节超限安全降级摘要）或 `FcmClient`（RS256 OAuth2 令牌缓存）并发投递；遇到永久失效令牌（APNs `410` / `400 BadDeviceToken` / `DeviceTokenNotForTopic`；FCM `404` / `UNREGISTERED`）立即置 `push_devices.active = false`；瞬时错误按 `min(5min, 2^(attempts-1) * 5s)` 退避重排。

#### 2.3.5 活动状态面板密钥脱敏与审批路由（`FP-023`）

1. **结构化字段控制为主、有界文本替换为辅的密钥脱敏**：
   - **主防线（结构化字段控制）**：面板投影与响应 DTO 通过显式白名单字段构造，源头禁止将 `process_secrets`、`secrets_enc`、`credentials_enc`、`control_token_enc`、OAuth 令牌、私钥及原始认证头对象序列化进输出结构；
   - **辅助防线（自由文本兜底 `mask_secrets(text, known_secrets)`）**：仅对命令字符串、stdout/stderr 片段、标题/详情等不可结构化的自由文本运行，输出固定定长掩码 `********` 且明确阈值：
     - 已知密钥精准替换仅加载长度 **`>= 8` 字符**的敏感值（放弃 `< 8` 字符短串以避免误伤常规文本），按长度降序同时抹除原文、`encodeURIComponent` 与 Base64 形态；
     - 自由文本先按有界截断上限裁剪（标题 `120`、详情 `300`、命令 `4,000`、输出 `8,000` 字符，超限显式标 `commandTruncated`/`outputTruncated`），再过线性时间 `regex` 模式层（PEM 私钥块、`Authorization`/`Cookie`/`Bearer`/`Basic`、URL userinfo/敏感 query 参数、常见 webhook 路径、命令行密码参数与常见 API Key/JWT 形态），杜绝 ReDoS。
2. **三层只读投影与所有权守卫**：
   - `GET /api/v0/activity/panel`（总览）：企业空间按 `owner_user_id = actor && enterprise_lifecycle = 'active' && ownership_epoch` 过滤 Bot，确保他人企业 Bot 既不出现在列表也不计入 `global.pendingTotal`；
   - `GET /api/v0/activity/panel/bots/:botId` 与 `GET /api/v0/activity/panel/tasks/:taskId`：先解析目标 Bot 再执行 `assert_bot_ownership`，非所有者/过期代次/冻结/已转移返回 `403`；
   - `POST /api/v0/activity/panel/approvals/:id/(approve|reject)`：解析事项背后 Bot 并过所有权守卫，路由至真实机制（`approval_requests`、Outcome 合同批准、外部草稿发送/丢弃），重复同决定返回 `idempotent: true`，反向决定返回 `409 approval_already_decided`，拒绝后以 `panel-reject:<approvalId>` 幂等键唤醒对应 Bot（**删除固定返回 `501` 的 `undo` 占位端点**）。

#### 2.3.6 对话发送后即时终止与取消死角收敛（`FP-024`）

1. **单聊停止 & 群聊“停止当前机器人”（`POST /api/v0/runs/:id/cancel`）**：
   - `queued` 态：获取 `pg_advisory_xact_lock(hashtext('bot-run-claim:' || bot_id))` 与 Worker 认领互斥，原子置 `runs.status = 'cancelled'` 并结束待处理作业，发布 `run.cancelled`；
   - `running` 态：按 `run.target_computer_id`（缺省走 Bot 绑定 Computer）调用 `POST /v1/turns/:runId/cancel`；若返回 `409 run_not_dispatched` 或 `400 Run is not actively executing`，判定为**未派发取消死角**：先落盘 DB `cancelled` 围栏并结束待处理队列项，再立即补发一次 `turnCancel` 覆盖派发竞态（Worker 派发前亦复查 `runs.status`）；
   - 并行停止该 Run 及其请求关联的子代理；若取消落地后 `run` 已 `cancelled`、作业已终态且关联 `channel_deliveries`（群聊停当前落在未派发成员），由服务端直接幂等调用 `complete_delivery(delivery_id, "failed", "cancelled_by_user")` 推进下一位成员接力，防止轮次永久卡死。
2. **群聊“停止全部”（`POST /api/v0/channels/:id/round/stop`）**：
   - 校验频道为未归档 `group`；仅扫描含 `running` 轮次的**非 routine** root 链（排除以 `routine_executions.channel_message_id` 为根的链，保留纯 `queued` 后续消息）；
   - 若传入 `expectedRunIds` 且与当前运行链无交集：不围栏新轮次，仅按 `expectedRunIds` 匹配近 24 小时内最近 20 条 `channel.round.stopped` 事件补发未完成的 `turnCancel`/子代理停止，返回 `{ ok: true, stoppedRunIds: [], backgroundWorkPending, stale: true }`；
   - 命中时在单事务内先落不可逆停止围栏：将链上所有未完成 `channel_deliveries` 标记 `skipped`、`runs` 标记 `cancelled`、`channel_rounds` 标记 `completed`、发布 `channel.round.stopped`（载荷携带 `channelId`, `roundId`, `stoppedRunIds`, `memberRunIds`）；
   - 事务提交后按每个成员的 `target_computer_id` 并发发送 `turnCancel` 并终止其子代理（含已回复完成员的遗留子代理）；任一传输失败返回可重试 `503 round_stop_incomplete`。
3. **分支停止（`POST /api/v0/channels/:id/branches/:bid/stop`）**：
   - 在 `bot_dm` 频道按 `metadata->>'branched' = 'true'` 且 `metadata->>'questionScopeId' = :bid` 定位全部关联 Run，先 `stop_request_progress`，再循环取消全部 Run、递归捕获并停止全部嵌套 `subagents`，最后通知对应 Computer 停止关联后台 Shell（`/v1/bots/:botId/background-shells/stop`），仅释放终态 Run 的 `bot_run_leases`。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 9

- `WorkerInitSupervisor`（`crates/botseat-daemon/src/bin/worker_init.rs`）：PID 1 进程监管、目录权限初始化、个人/企业模式 PG17 条件启停与有序 `SIGTERM` 编排；
- `DaemonApp`（`crates/botseat-daemon/src/main.rs`）：解析 `--role=all|server|worker` 与 `owner-credentials` 子命令，装配共享 `PgPool`、`EventWakeupHub`、`axum::Router` 与 `WorkerRuntime`；
- `AuthLayer & HubProxyVerifier`（`crates/botseat-server/src/auth/`）：会话鉴权、登录频控、Argon2id、Origin/代理校验、Hub Ed25519 验签与企业能力门禁；
- `HealthProbeService`（`crates/botseat-server/src/health.rs`）：单飞依赖探测、2 秒缓存与 `client-bootstrap` 聚合；
- `EventStreamService`（`crates/botseat-server/src/events.rs`）：拉驱动背压 SSE、`eventPoll`、游标断层检测与 `EventWakeupHub`；
- `AssetStoreService & SearchService`（`crates/botseat-server/src/{assets,search}.rs`）：SHA-256 流式写入/Range 读取与 PG17 `TSVECTOR` 权限感知检索；
- `NotificationService & PushNotificationDispatcher`（`crates/botseat-server/src/notifications.rs` + `crates/botseat-worker/src/push/`）：设备管理、`notification-presence` 租约状态机、APNs HTTP/2 & FCM v1 客户端；
- `ActivityPanelService & SecretMasker`（`crates/botseat-server/src/activity_panel.rs`）：三层投影、定长掩码器与面板内批准路由；
- `StopCoordinator`（`crates/botseat-server/src/stop.rs`）：分支/单 Run/群聊整轮/Bot 停止与未派发死角收敛。

### 3.2 数据结构

覆盖需求：4、6、7、8（完整请求/响应模型详见 [docs/api-contracts.md](docs/api-contracts.md)）

#### 3.2.1 `ProductEvent` 与 `SnapshotRequiredPayload`（`FP-020`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `sequence` | `String` | 是 | 全局单调递增事件序号 | 正则 `^\d+$`，`snapshot.required` 时为 `latest ?? "0"` |
| `topic` | `String` | 是 | 事件主题 | 断层时固定 `"snapshot.required"` |
| `entityId` | `Option<String>` | 否 | 关联业务实体 ID | 断层时为 `null` |
| `payload` | `Value` | 是 | 事件载荷 | 断层时为 `{ reason: "cursor_expired" \| "cursor_ahead", oldestAvailable, latestAvailable }` |
| `createdAt` | `String` | 是 | RFC 3339 UTC 时间戳 | ISO-8601 |

#### 3.2.2 `NotificationPresenceRow`（对齐 `Spec 002` 表 `06 notification_presences`，`FP-022`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `client_id` | `String`（`TEXT PK`） | 是 | 单次客户端生命周期标识 | 表主键，每客户端独立一行 |
| `user_id` | `String`（`TEXT`） | 是 | 归属用户 ID（对齐 `users.id TEXT`） | 创建后不可变更 |
| `platform` | `Enum(macos\|windows\|ios\|android)` | 是 | 客户端平台 | 创建后不可变更 |
| `channel_id` | `Option<Uuid>` | 否 | 当前停留频道（可选） | — |
| `client_seq` | `i64`（`BIGINT`） | 是 | 客户端单调递增请求序号 | 行级条件更新 `WHERE client_seq < EXCLUDED.client_seq` |
| `active` | `bool` | 是 | 是否处于前台活跃 | 登出置 `false` |
| `expires_at` | `DateTime<Utc>` | 是 | 活跃租约过期时间 | 桌面受 300s 空闲上限约束，最大 60s |
| `updated_at` | `DateTime<Utc>` | 是 | 最近更新时间 | 后台清理超过 24 小时过期行 |

#### 3.2.3 `PanelBotSummary`（`FP-023`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `botId` | `Uuid` | 是 | Bot ID | 活跃且归当前用户可见 |
| `name` | `String` | 是 | 已打码 Bot 名称 | 经 `mask_line(_, 120)` |
| `headlineStatus` | `Enum(waiting_approval\|failed\|running\|queued\|submitted\|idle)` | 是 | 最高优先级状态 | 严格按优先级推导 |
| `headlineText` | `String` | 是 | 英文模板标题（供端侧翻译） | 已打码，限 120 字符 |
| `headlineParams` | `{ pendingApprovals, waitingTasks, running }` | 是 | 标题结构化计数 | 非负整数 |
| `sinceAt` | `String` | 是 | 胜出优先级最早开始时间 | RFC 3339 |
| `pendingApprovals` / `waitingTasks` / `runningCount` | `u32` | 是 | 各类计数 | 取消 Run 上的审批不计入 |

### 3.3 接口契约

覆盖需求：2 ～ 9（全部端点的完整字段、头、校验与错误码清单见 [docs/api-contracts.md](docs/api-contracts.md)）

#### 3.3.1 认证与内部鉴权（`FP-018`）

- 端点：`GET /api/auth/config`、`POST /api/auth/login`、`POST /api/auth/sign-out`、`/api/internal/*`、`botseat-daemon owner-credentials`（stdin JSON）
- 校验：登录校验 Origin 与代理信任链、10 秒 3 次频控；密码 8–128 字符、用户名 3–30 字符，兼容旧 `scrypt` 首次成功登录自动重写为 `Argon2id`；企业 Hub 代理验签支持 `x-botseat-hub-*` 与 `x-outcomego-hub-*` 同源头组（混用冲突返 `400`）；企业强制检查 `x-botseat-client-capabilities`
- 错误：`400 hub_proxy_headers_conflict`、`401 unauthorized`、`403 invalid_origin`、`426 enterprise_capability_missing`、`429 rate_limited`

#### 3.3.2 健康、版本、更新与内部协同（`FP-019`）

- 端点：`GET /health`、`GET /api/v0/health`、`GET /api/v0/system/version`、`GET/POST /api/v0/system/update`、`GET/PUT /api/v0/system/update-channel`、`POST /api/internal/system/update-agent`、`GET /api/v0/client-bootstrap`（同快照高水位）、`GET /api/v0/client-runtime`、`GET /api/v0/system/activity`、`GET /api/v0/system/busy-bots`、`GET /api/internal/busy-bots`、`POST /api/internal/shell-completions`、`POST /api/internal/automation-events`、`POST /api/internal/models/authorize-step`、`POST /api/internal/machines/{register,observe}`、`GET /api/internal/machines/preferred`
- 输出：健康端点就绪 `200` / 降级 `503`；`client-bootstrap` 附 `Server-Timing: bootstrap;dur=...`；更新写操作需所有者会话 + 显式 Bearer 头防跨站触发

#### 3.3.3 增量事件流（`FP-020`）

- 端点：`GET /api/v0/events?after=<seq>`（SSE）、`GET /api/v0/events/poll?after=<seq>&waitMs=<0..25000>`
- 输出：单批至多 64 条；断层输出 `snapshot.required`
- 错误：`400 invalid_cursor`、`400 invalid_query_parameter`、`401 unauthorized`

#### 3.3.4 附件资产与全局搜索（`FP-021`）

- 端点：`POST /api/v0/assets`、`GET`/`HEAD /api/v0/assets/:sha256`、`GET /api/v0/search?q=&category=`
- 校验：资产上传超限 `413 asset_too_large`；非法 Range `416`；非法搜索分类 `400 invalid_search_category`

#### 3.3.5 移动推送与在线防重推（`FP-022`）

- 端点：`POST /api/v0/notification-devices`、`DELETE /api/v0/notification-devices/:id`、`POST`（兼容 `PUT`）`/api/v0/notification-presence`、`GET`/`PATCH /api/v0/notification-preferences`、`GET /api/v0/notification-state`、`POST /api/v0/channels/:id/read`、`PATCH /api/v0/channels/:id/notification-mute`、`GET`/`PUT`/`DELETE /api/internal/server-settings/notifications`
- 错误：`400 invalid_push_registration`、`404 push_device_not_found`、`409 auth_mode_changed`

#### 3.3.6 活动列表、待我处理与活动状态面板（`FP-023`）

- 端点：`GET /api/v0/activity`、`GET /api/v0/activity/requests/:id`、`POST /api/v0/activity/requests/:id/stop`、`GET /api/v0/needs-me`、`GET /api/v0/plugin-work`、`POST /api/v0/plugin-work/:workId/acknowledge`、`GET /api/v0/activity/panel`、`GET /api/v0/activity/panel/bots/:botId`、`GET /api/v0/activity/panel/tasks/:taskId`、`POST /api/v0/activity/panel/tasks/:taskId/dismiss`、`POST /api/v0/activity/panel/approvals/:id/(approve|reject)`
- 响应头：全部带 `Cache-Control: no-store`
- 错误：`403 bot_ownership_forbidden` / `ownership_epoch_stale` / `bot_frozen` / `bot_transferred`、`404`、`409 approval_already_decided`

#### 3.3.7 对话发送后即时终止（`FP-024`）

- 端点：`GET /api/v0/channels/:id/branches`、`POST /api/v0/channels/:id/branches/:bid/stop`、`POST /api/v0/runs/:id/cancel`、`POST /api/v0/channels/:id/round/stop`、`POST /api/v0/bots/:id/stop`
- 错误：`404 run_not_found` / `group_not_found` / `bot_not_found`、`503 round_stop_incomplete` / `bot_stop_incomplete` / `outcome_stop_incomplete`（均 `retryable: true`）

#### 3.3.8 系统基础设置聚合（`FP-025`）

- 端点：`GET`/`PATCH /api/v0/time-zone`、`GET`/`PUT`/`DELETE /api/v0/location`、`PUT /api/v0/location/sharing`、`GET`/`PATCH /api/v0/feature-settings`、`GET /api/v0/settings`、`PATCH /api/v0/settings/sidebar`、`GET`/`PATCH /api/v0/active-agent`
- 错误：`404 location_disabled`、`409 location_sharing_changed`、`403 enterprise_model_managed_by_hub`（企业禁写模型字段）

## 4. 数据与状态模型

### 4.1 数据关系（严格复用 `Spec 002` 83 张独立物理 PG17 表）

| 本 Spec 能力域 | 复用的 `Spec 002` 表 | 使用方式 |
| --- | --- | --- |
| 认证与会话（`FP-018`） | `01 users`, `02 sessions` | 主键均为 `TEXT`；本地所有者凭据（`Argon2id`，兼容旧 `scrypt` 透明升级）、滑动会话哈希存储、Hub Shadow Session（`is_shadow`, `source='hub_shadow'`） |
| 事件与队列（`FP-017`/`020`） | `33 events`, `34 job_queue` | `events.sequence BIGINT PK`（事务尾部 `pg_advisory_xact_lock(742300, 1)` 顺序取号）+ `LISTEN/NOTIFY`；PG 原生 `SKIP LOCKED` 队列 |
| 资产与搜索（`FP-021`） | `37 assets`, `58 search_documents`, `07 bots`, `15 channels`, `16 channel_members` | SHA-256 主键去重与引用计数；`tsv` 生成列 + GIN 索引结合企业 Bot 可见性 CTE 过滤 |
| 推送与防重推（`FP-022`） | `06 notification_presences`, `36 push_devices`, `35 outbox_deliveries`, `18 channel_notifications`, `21 channel_read_states`, `15 channels`, `03 system_settings` | `notification_presences` 每客户端一行无全局锁；`push_devices` 以 `installation_id` + `auth_session_id` 支撑登出级联吊销；`system_settings` 仅承载 `apns` 与 `notification_preferences` |
| 活动状态面板（`FP-023`） | `26 runs`, `27 run_items`, `52 routines`, `54 routine_executions`, `38 outcomes`, `49 outcome_decisions`, `70 approval_requests`, `64 plugin_work_items`, `71 process_secrets`, `62 plugin_connections` | **纯只读投影，零新建表**；批准写回原业务表 |
| 对话停止（`FP-024`） | `26 runs`, `27 run_items`, `19 channel_rounds`, `20 channel_deliveries`, `17 channel_messages`, `30 bot_run_leases`, `32 subagents`, `54 routine_executions`, `33 events` | 取消围栏、群聊投递跳过/补结算与 `channel.round.stopped` 补停依据 |
| 宿主机协同与基础设置（`FP-019`/`025`） | `75 host_machines`, `74 computers`, `03 system_settings` | 内部宿主机登记/观测/首选查询；`system_settings` 承载 `user_time_zone`、`user_location`、`features`、`sidebar` |

### 4.2 状态流转

#### 对话停止围栏与 Run 状态流转（`FP-024`）

| 初始状态 | 触发动作 | 事务/围栏动作 | 终态与后续行为 |
| --- | --- | --- | --- |
| `queued` | `/runs/:id/cancel` | 获取 `bot-run-claim:<botId>` 锁，更新 `runs.status='cancelled'` 并结束待处理作业，发 `run.cancelled` | 若属群聊投递则补结算 `channel_deliveries` 推进下一位 |
| `running`（已派发） | `/runs/:id/cancel` | 向目标 Computer 发送 `turnCancel`，落 `cancelled` 围栏与 `run.cancel_requested` | 活 Worker 自行收尾并结算群聊投递 |
| `running`（未派发死角） | `/runs/:id/cancel` | Computer 返回 `409 run_not_dispatched` / `400` → 先落 `cancelled` 围栏并结束待处理作业 → 补发一次 `turnCancel` | 派发前复查拦停；若属群聊投递由服务端补结算推进下一位 |
| 群聊 `running` 轮次 | `/channels/:id/round/stop` | 校验 `expectedRunIds` → 跳过未完成 `channel_deliveries`、置 `channel_rounds='completed'`、发 `channel.round.stopped` → 路由各 Computer 发 `turnCancel` 并停子代理 | 全部成功返回 `200`；任一传输失败返回 `503 round_stop_incomplete` 待重调补停 |

#### 面板审批状态流转（`FP-023`）

| 当前状态 | 面板动作 | 处理结果 |
| --- | --- | --- |
| `pending`（未过期、单候选项） | `approve` / `reject` | 走真实底层机制落地；返回 `200`（`idempotent: false`）；`reject` 额外幂等唤醒 Bot |
| `approved` / `denied`（同方向） | 重复 `approve` / `reject` | 不重复执行副作用，返回 `200`（`idempotent: true`, `pending: false`） |
| `approved` / `denied`（反方向） | 反向决定 | 返回 `409 approval_already_decided` |
| `pending`（已过期） | `approve` / `reject` | 落 `expired` 态并返回 `409` |
| 需卡片交互（多候选项/表单/手交） | `approve` | 返回 `409` 提示在聊天卡片完成，不伪造成功 |

## 5. 错误处理

### 5.1 错误类型

- 严格复用 `Spec 002` 的 `botseat_core::error::CoreError` 与 `ApiErrorEnvelope`：
  - `400`：`invalid_request`、`invalid_cursor`、`invalid_query_parameter`、`invalid_search_category`、`invalid_push_registration`、`asset_body_required`、`invalid_sidebar_preferences`、`hub_proxy_headers_conflict`、`invalid_channel`
  - `401`：`unauthorized`
  - `403`：`invalid_origin`、`update_auth_required`、`bot_ownership_forbidden`、`ownership_epoch_stale`、`bot_frozen`、`bot_transferred`、`enterprise_model_managed_by_hub`
  - `404`：`not_found`、`bot_not_found`、`run_not_found`、`group_not_found`、`channel_not_found`、`task_not_found`、`request_not_found`、`push_device_not_found`、`location_disabled`
  - `409`：`auth_mode_changed`、`approval_already_decided`、`location_sharing_changed`、`request_context_inactive`
  - `413`：`asset_too_large`
  - `416`：Range Not Satisfiable（空响应体 + `Content-Range: bytes */<size>`）
  - `426`：`enterprise_capability_missing`
  - `503`：`round_stop_incomplete`、`bot_stop_incomplete`、`outcome_stop_incomplete`、`turn_cancel_incomplete`、`enterprise_hub_not_configured`（可重试项标 `retryable: true`）

### 5.2 错误响应格式

```json
{
  "error": {
    "code": "round_stop_incomplete",
    "message": "Some member turns could not be stopped on their computer. Try Stop again.",
    "retryable": true,
    "details": {
      "channelId": "01941234-5678-7abc-8def-0123456789ab"
    }
  }
}
```

### 5.3 处理策略

1. **输入与协议校验**：在路由提取器层第一时间校验 UUID、非负整数游标、Range 语法、文件大小与企业能力头，非法输入绝不触发 DB 查询。
2. **外部依赖失败降级**：Health 探针采用单飞防重入 + 10s 超时 + 2s 缓存，DB 或 Computer 故障时精准返回 `503 degraded`；`LISTEN` 断连自动切换 `1500 ms` 轮询；APNs/FCM 瞬时故障指数退避最多 5 次。
3. **停止部分失败补偿**：所有停止接口先落不可逆数据库围栏再发外部取消指令，传输失败绝不伪造 `200`，返回可重试 `503` 并支持客户端重调幂等补停。

## 6. 正确性属性

### 6.1 属性 1：双模式 PG17 隔离与优雅停机零脏停

*对于任何* 以 `BOTSEAT_DB_MODE=external` 或外部 `DATABASE_URL` 启动的 `worker` 容器，容器内永不启动内嵌 PG17 进程；*对于任何* 个人模式 `worker` 容器收到的 `SIGTERM`，在 `botseat-daemon` 完全退出前绝不提前终止内嵌 PG17，且 PG17 必经 `pg_ctl stop -m fast` 正常退出。

**验证需求：** 需求 1、非功能需求 2

### 6.2 属性 2：事件游标线性单调与断层必可恢复

*对于任何* 并发事件写入、慢速 SSE 消费与事件裁剪序列，单条连接收到的 `ProductEvent.sequence` 严格单调递增、单次下发不超过 64 条；当 `after` 过期或超前时必然返回 `snapshot.required` 并引导客户端无损重对齐。

**验证需求：** 需求 4

### 6.3 属性 3：活动面板定长打码无泄漏与企业所有权强封闭

*对于任何* 包含已知密钥、凭证头、带密 URL 或命令行密码的运行记录，经由 `/api/v0/activity/panel*` 返回的任意字符串均不包含原文、URL 编码或 Base64 密钥片段，且掩码恒为定长 `********`；企业空间下非所有者读取单 Bot/任务或操作审批必返 `403` 且总览计数零泄漏。

**验证需求：** 需求 7

### 6.4 属性 4：对话停止无死角且防迟到误停

*对于任何* 处于 `queued`、已认领未派发或已派发的 Run，以及携带过期 `expectedRunIds` 的群聊停止请求：未派发成员停止绝不抛 409 亦不卡死群聊接力；过期 `expectedRunIds` 绝不误停新一轮回复；群聊 routine 执行链永不被用户停止键误停。

**验证需求：** 需求 8

### 6.5 属性 5：在线活跃租约防乱序复活与位置共享乐观锁

*对于任何* 乱序到达的 `notification-presence` 请求或并发修改的 `location/sharing` 请求，旧 `sequence` 绝不覆盖新租约，登出后绝不复活已关闭会话的推送/位置；旧 `sharingRevision` 写入位置必返 `409`。

**验证需求：** 需求 2、需求 6、需求 9

## 7. 测试策略

### 7.1 单元测试

- `botseat-server`：`mask_secrets`（全量已知密钥与正则模式矩阵、定长断言、零泄漏回归）、`derive_panel_task_status` & `summarize_bot`（状态优先级与计数去重）、`notification_presence_lifetime` & `suppress_mobile_notification`、Range 头部解析、`prefix_ts_query` 与 `normalize_search_query`、Origin/代理头解析、Ed25519 Hub 代理验签；
- `botseat-worker`：APNs 载荷 4096 字节截断与 ES256 JWT 缓存、FCM v1 载荷构造与错误码分类。

### 7.2 集成测试（基于 `scripts/test-db.sh` 一次性 PG17 容器）

- 认证全流程：登录频控、滑动续期、登出级联吊销、`owner-credentials` 改密全端吊销、Hub Shadow Session 并发幂等创建、`426` 企业能力门禁；
- 事件流与唤醒：并发写入 500 条事件验证 SSE 单批 64 条背压、Long-Poll 唤醒延迟、`cursor_expired` & `cursor_ahead` 触发 `snapshot.required`、`LISTEN` 断连降级轮询；
- 资产与搜索：JSON/二进制流上传去重、`413` 超限、Range `206`/`416` 与安全头、未登录 `401`、`search_documents` 企业可见性隔离与排序加权；
- 推送与在线去重：设备换绑、`notification-presence` 乱序 `sequence` 拒绝、桌面活跃抑制移动推送、`final_only` 暂挂与结算释放、模拟 APNs `410` / FCM `404` 自动禁用设备；
- 活动面板与停止：面板三层投影与企业越权 `403`、审批幂等/`409`/拒绝唤醒、单 Run 队列/未派发死角取消、群聊停当前续接接力、群聊整轮停止 `stale: true` 防误停与 `503` 补停、分支停止递归清理子代理；
- 基础设置：时区回退链、位置共享 `sharingRevision` 并发冲突 `409` 与登出清空、企业特性设置脱敏与禁写 `403`。

### 7.3 端到端与黑盒混沌测试

- **容器双模式与优雅停机测试**：构建 `worker` 镜像，分别以个人模式（内嵌 PG17）与企业模式（外部 PG17，断言 `pgrep postgres` 为空）启动，验证空载 RSS `< 40 MB` 与镜像体积 `110–140 MB`，连续执行 `SIGTERM` 停机重启断言 PG 日志零脏停恢复；
- **认证 E2E 与健康混沌测试**：完整对拍原 `test:auth:e2e` 与 `test:health:chaos`（模拟 DB/Computer 宕机降级 `503 degraded` 及恢复自愈 `200 ready`）。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1（`FP-017`） | §2.1、§2.3.1、§6.1 | 双模式容器启动验收、`SIGTERM` 优雅停机测试、内存与镜像体积实测 |
| 需求 2（`FP-018`） | §2.3.2、§3.3.1、`docs/api-contracts.md` §1 | 认证全链路 E2E、Hub 验签单测、`426` 门禁集成测试 |
| 需求 3（`FP-019`） | §3.3.2、`docs/api-contracts.md` §2 | 健康混沌测试、Version 与 `client-bootstrap` 契约集成测试 |
| 需求 4（`FP-020`） | §2.3.3、§3.2.1、§6.2 | SSE 背压、Long-Poll、`snapshot.required` 与 `LISTEN` 断连恢复测试 |
| 需求 5（`FP-021`） | §3.3.4、`docs/api-contracts.md` §4 | 附件去重/Range/安全头测试、`search_documents` 权限隔离与排序测试 |
| 需求 6（`FP-022`） | §2.3.4、§3.2.2、§6.5 | `notification-presence` 乱序/抑制集成测试、Mock APNs/FCM 投递与退避测试 |
| 需求 7（`FP-023`） | §2.3.5、§3.2.3、§6.3 | 结构化白名单裁剪与 `mask_secrets` 回归矩阵、面板三层投影、审批幂等/409 与越权 403 测试 |
| 需求 8（`FP-024`） | §2.3.6、§4.2、§6.4 | 取消死角、群聊停当前接力、整轮停止 `stale`/`503` 补停与分支停止集成测试 |
| 需求 9（`FP-025`） | §3.3.8、§6.5、`docs/api-contracts.md` §8 | 时区、位置乐观锁与登出清理、企业特性设置脱敏/禁写集成测试 |

## 8. 风险与待确认项

### 8.1 风险

- **内嵌 PG17 镜像体积控制**：Debian 默认 `postgresql-17` 附带较多语言包与工具，在 `docker/worker.Dockerfile` 构建镜像时需通过多阶段裁剪保留运行与备份恢复必需二进制（`postgres`, `initdb`, `pg_ctl`, `pg_isready`, **`pg_dump`, `psql`**）及最小 locale，确保 `worker` 总镜像稳定落在 `110–140 MB`；
- **`events` 事务尾部取号锁持锁时长**：`pg_advisory_xact_lock(742300, 1)` 必须在业务事务的**最后一步**（执行完所有业务表写入后、即将 `COMMIT` 前）才获取，确保锁内仅包含取号与插入 1 行 `events` 的微秒级操作，严禁在取号后继续发起慢查询或外部调用。

### 8.2 待确认项

- **与 `Spec 005` / `Spec 006` / `Spec 010` 的审批回调 Trait 对接**：面板审批接口（`POST /api/v0/activity/panel/approvals/:id/(approve|reject)`）需通过定义在 `botseat-server` 内的 `PanelApprovalPorts` Trait 注入卡片应答、Outcome 合同批准与外发草稿变更能力，待 `Spec 005`/`006`/`010` 实现落地后逐项接通真实适配器（本 Spec 阶段先以 Trait + Mock 适配器完成全链路测试）。
