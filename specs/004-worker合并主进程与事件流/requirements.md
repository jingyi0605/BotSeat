# 需求文档 - `worker` 合并主进程、鉴权、事件流与活动面板

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 变更摘要**：移除 `OUTCOMEGO_*` / `x-outcomego-hub-*` 旧 Hub 兼容；`worker` 容器新增按需懒启动的 `pi-model-bridge`（Unix Socket，企业模式 0 进程，镜像预算更新为 `160–200 MB`）；`/health` 按 `BOTSEAT_SANDBOX_PROVIDER` 自适应（`none`/云沙箱模式不将本地 `computer` 离线判 `503`）；预留 `/api/internal/acp-model-proxy/*`（详见 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)）。

## 简介

在现有 BotSeat 架构中，业务服务端（`server`）、后台任务调度器（`worker`）、数据库迁移容器（`migrate`）、资产初始化容器（`asset-store-init`）以及独立 PostgreSQL 容器被拆分为多个进程与镜像，导致个人自托管部署体积大、冷启动慢、内存占用偏高，且跨进程事件唤醒链路冗余。同时，对外认证、强有序实时事件流、内容寻址附件与全文搜索、移动推送去重、Bot 活动状态面板以及对话发送后即时终止构成了所有桌面端、Web 端与移动端赖以运行的公共服务底座。

本 Spec 面向个人自托管用户、企业空间员工及后续各业务模块（`Spec 005` ～ `Spec 014`），通过对现有 BotSeat 服务端与后台 Worker 的 Rust 轻量化重写，将核心控制面收敛进单一 `worker` 容器与合并主进程 `botseat-daemon`，在 100% 保持外部协议、安全边界与用户体验行为一致的前提下，大幅降低镜像体积与常驻内存，并为后续 Bot 协作、Outcome 交付、控屏与企业双仓接入提供稳定基座。

## 术语表

- **System**：本 Spec 定义的 `worker` 容器及其内部 Rust 合并主进程 `botseat-daemon`（装配 `crates/botseat-server`、`crates/botseat-worker`、`crates/botseat-db` 与 `crates/botseat-core`）。
- **Rust PID 1（`botseat-worker-init`）**：`worker` 容器的 1 号监管进程，**仅负责**目录初始化、个人/企业双模式 PostgreSQL 17 生命周期托管（含 PG-only 离线维护/恢复入口）以及 `60s` `SIGTERM`/`SIGINT` 有序优雅停机；数据库迁移统一由 `botseat-daemon` 执行。
- **合并主进程（`botseat-daemon`）**：统一承载 HTTP/SSE/WS 服务、83 张 PG17 表自动迁移与后台 Worker 调度循环的单进程二进制，通过 `--role=all|server|worker` 控制启用的子角色（默认 `all`）。
- **空间与数据库解析**：仅由 `BOTSEAT_SERVER_KIND`（`personal` / `enterprise_employee_instance`）判定空间模式，`BOTSEAT_DB_MODE`（`embedded` / `external`）仅决定数据库位置。个人空间默认内嵌 PG17（挂新卷 `botseat_worker_pg`），亦允许外接 PG17；企业空间任一企业信号存在而外部 DB 不完整时严禁回落 `initdb`（直接 Fail-Closed 终止），外部 DB 就绪时容器内零启动内嵌 PG17。
- **提交有序事件游标（`sequence`）**：`events` 表（`sequence BIGINT PK`）在事务尾部通过 `pg_advisory_xact_lock(742300, 1)` 顺序取号生成的全局单调递增十进制序号字符串，保证序号严格按提交顺序可见，消除并发反序漏读。
- **在线活跃感知（`notification-presence`）**：桌面端与移动端上报的前台活跃租约，落库至独立物理表 `notification_presences`（每客户端独立一行、行级条件更新、无全局锁），用于桌面在线时智能抑制移动端重复推送。
- **活动状态面板（Activity Panel）**：从现有 `runs`、`run_items`、`routines`、`outcomes`、`approval_requests` 等记录派生的三层只读状态视图（全局总览、单 Bot 面板、任务详情），采用**结构化字段白名单控制为主、有界定长文本替换（`********`）为辅**的密钥脱敏策略且不设揭示路径。
- **取消围栏（Cancellation Fence）**：在发送底层 `turnCancel` 前或判定未派发时先落盘数据库的 `cancelled` 终态标记，防止调度竞态将已被用户停止的任务再次派发或卡死群聊轮次。

## 范围说明

### In Scope

- `FP-017`：单一 `worker` 容器（`docker/worker.Dockerfile`，内置 `pg_dump`/`psql` 与 PG-only 离线维护入口）与 `botseat-daemon` 合并主进程、`--role=all|server|worker`、统一 `daemon` 迁移、PID 1 仅管生命周期与 `60s` 优雅停机、企业缺外部 DB Fail-Closed 严禁回落 `initdb`；
- `FP-018`：所有者认证（`required`/`disabled`、`users.id`/`sessions.id` 为 `TEXT`、Cookie/Bearer 滑动会话、`Argon2id` 并兼容旧 `scrypt` 首次成功登录透明升级、存量迁移后旧会话统一失效重登、登录限流、Origin/代理头校验、登出级联吊销、改密全端吊销）、企业 Hub 代理 Ed25519 验签（双支持 `x-botseat-hub-*` 与 `x-outcomego-hub-*` 同源头组、冲突返 `400`）与 Shadow Session 钩子、企业能力门禁（`426`）与内部控制面密钥鉴权；
- `FP-019`：`/health`、`/api/v0/health`、`/api/v0/system/version`、服务端更新端点（`GET/POST /api/v0/system/update`、`GET/PUT /api/v0/system/update-channel`、`POST /api/internal/system/update-agent`）、同快照高水位 `/api/v0/client-bootstrap`、`/api/v0/client-runtime`、`/api/v0/system/activity`、`/api/v0/system/busy-bots`、`/api/internal/busy-bots` 及内部协同端点（`/api/internal/{shell-completions,automation-events,models/authorize-step,machines/{register,observe,preferred}}`）；
- `FP-020`：提交有序事件写入（事务尾部 `pg_advisory_xact_lock`）、拉驱动背压 SSE `/api/v0/events` 与长轮询 `/api/v0/events/poll`（单批上限 64 条）、进程内 `broadcast` + PG `LISTEN/NOTIFY` 双路唤醒、`snapshot.required` 断层恢复、全量 118 项公开与内部事件主题治理（过滤内部 `outcome.*`，对外 Outcome 用 `goal.*`，群目标用独立 `group_goal.*`）与事件保留清理；
- `FP-021`：SHA-256 内容寻址附件存储（JSON 与二进制流双模式上传、去重、鉴权保护的 Range 下载、强安全响应头、引用清理）与基于 `search_documents` 的权限感知全文检索 `/api/v0/search`；
- `FP-022`：APNs（HTTP/2 ES256）与 FCM v1（RS256 OAuth2）移动推送设备登记/注销/投递、`outbox_deliveries` 重试退避、通知偏好、频道已读/静音联动与 `notification-presence` 在线防重推；
- `FP-023`：`/api/v0/activity`、`/api/v0/activity/requests/:id[/stop]`、`/api/v0/needs-me`、`/api/v0/plugin-work` 以及活动状态面板三层接口（`/api/v0/activity/panel*`）、统一服务端定长打码、面板内批准/拒绝与企业 Bot 所有权校验；
- `FP-024`：对话发送后即时终止（`/channels/:id/branches/:bid/stop`、`/channels/:id/branches`、`/runs/:id/cancel`、`/channels/:id/round/stop`、`/bots/:id/stop`）、未派发取消死角修复、群聊停当前续接接力与 `expectedRunIds` 防误停；
- `FP-025`：系统基础设置聚合（`/api/v0/time-zone`、`/api/v0/location`、`/api/v0/location/sharing`、`/api/v0/feature-settings`、`/api/v0/settings`、`/api/v0/settings/sidebar`、`/api/v0/active-agent`）。

### Out of Scope

- Bot CRUD、分层记忆、群聊接力业务执行与例行任务业务引擎实现（归属 `Spec 005`）；
- Outcome 合同规划、验收评审与资料库业务端点（归属 `Spec 006`）；
- 虚拟电脑运行时、VNC RFB 代理与多云电脑调度（归属 `Spec 007`）；
- LLM 网关、生图、网页工具、实时语音与插件连接器具体实现（归属 `Spec 008` ～ `Spec 010`）；
- 企业跨员工委派、模板下发、离职交接两阶段协议与原 Hub 双前缀完整适配（归属 `Spec 011`，本 Spec 仅预留鉴权与所有权守卫挂载点）。

## 需求

### 需求 1：单一 `worker` 容器架构与合并主进程优雅生命周期（`FP-017`）

**用户故事：** 作为自托管用户与企业运维人员，我希望将服务端、后台调度器、数据库迁移与可选内嵌 PostgreSQL 17 收敛进单一 `worker` 容器，并由 Rust PID 1 托管启停，以便显著降低镜像体量与内存占用并避免数据库脏停。

#### 验收标准

1. WHEN `worker` 容器以个人空间默认内嵌模式（`BOTSEAT_SERVER_KIND=personal`、`BOTSEAT_DB_MODE=embedded`）启动 THEN System SHALL 由 Rust PID 1 自动校验新卷 `/data/postgres`（`botseat_worker_pg`，若检出旧库标志表立即 Fail-Closed 终止并提示迁移）、初始化数据与资产目录、拉起内嵌 PostgreSQL 17 并等待 `pg_isready` 就绪后启动 `botseat-daemon --role=all`；镜像内置 `pg_dump`/`psql` 并提供仅启 PG、禁启 `daemon`、禁自动迁移的独立离线维护入口（`--pg-only-maintenance`）。
2. WHEN `worker` 容器以个人外接 PG17（`BOTSEAT_SERVER_KIND=personal` + `BOTSEAT_DB_MODE=external`）或企业模式（`BOTSEAT_SERVER_KIND=enterprise_employee_instance` 或存在任一企业信号）启动 THEN System SHALL 跳过内嵌 PostgreSQL 17 启动（容器内 PG17 进程数为 `0`、内存占用为 `0`），直接连接外部 PG17 并由 `botseat-daemon` 执行 83 张表幂等迁移；**若存在任一企业信号而外部 DB 配置缺失或不完整，PID 1 必须在触碰 `/data/postgres` 与调用 `initdb` 前 Fail-Closed 非零退出，严禁回落内嵌 `initdb`**。
3. WHEN `botseat-daemon` 启动时传入 `--role=all|server|worker` THEN System SHALL 按角色分别启用 HTTP/SSE/WS 服务、后台队列与周期调度循环，或两者合一（默认 `all`），并统一由 `botseat-daemon` 在启动期完成 `Spec 002` 定义的 83 张 PG17 表幂等迁移与启动恢复（PID 1 绝不直接运行迁移）。
4. WHEN `worker` 容器收到 `SIGTERM` 或 `SIGINT` 信号 THEN System SHALL 由 Rust PID 1 严格按 `60s` 停机时序（对齐 Compose `stop_grace_period: 60s`）执行：转发 `SIGTERM` 至 `botseat-daemon` → 停止接收新 HTTP 请求并关闭活动长连接 → 排空运行中 Worker 作业与后台收敛任务（≤30s）→ 等待 `botseat-daemon` 退出（上限 35s）→ 若运行内嵌 PG17 则调用 `pg_ctl stop -m fast -w -t 20` 并等待安全落盘退出。
5. WHEN 同进程 `server` 与 `worker` 协同运行（`--role=all`）THEN System SHALL 在写入 `events` 或 `job_queue` 提交后立即通过进程内 `tokio::sync::broadcast` 唤醒事件流与消费者，同时保持 PG `LISTEN/NOTIFY` 通道兼容多副本部署。

### 需求 2：所有者认证、会话治理与内部控制面鉴权（`FP-018`）

**用户故事：** 作为个人用户或企业员工，我希望所有业务 API 都受严格会话保护、改密后全端立刻踢下线、内部管理端点仅允许受信控制令牌访问，以便防止未授权访问与凭据泄漏。

#### 验收标准

1. WHEN `BOTSEAT_AUTH_MODE=required`（默认值，且企业模式强制锁定为 `required`）且请求未携带有效会话 Cookie、Bearer 令牌或已验签企业 Hub 代理头访问受保护 `/api/v0/*` 路由 THEN System SHALL 返回 `401 unauthorized`。
2. WHEN 客户端调用 `GET /api/auth/config` THEN System SHALL 免登录返回当前 `mode`、`serverKind`、`space` 以及企业模式下的 `compatibility` 声明；调用 `POST /api/auth/login` 时校验 Origin、信任代理转发的客户端 IP、实施登录频控（10 秒内最多 3 次尝试），验证 `users.password_hash`（支持 `Argon2id` 并**兼容迁移过来的旧 `scrypt` 密码哈希，首次成功登录后透明重写为 `Argon2id` 并更新 `password_algo`**），通过后写入 `sessions` 表（`id TEXT PK`、7 天滑动过期、24 小时更新窗口）并签发 HttpOnly Cookie 与 Bearer 令牌；存量迁移后旧会话统一失效要求重新登录；禁用公开注册/改密/重置等路径。
3. WHEN 客户端调用 `POST /api/auth/sign-out` THEN System SHALL 立即吊销当前 `sessions` 记录，并基于 `push_devices.auth_session_id` / `installation_id` 与 `notification_presences` 级联清理该会话关联的实时连接（VNC/屏幕流）、用户位置共享记录、推送设备启用态、活跃租约及宿主机会话绑定。
4. WHEN 管理员通过 `owner-credentials`（仅从 stdin 读取 JSON）执行 `setup`、`update` 或 `reset` 更改所有者用户名或密码 THEN System SHALL 在同一数据库事务中清空 `sessions` 表全部历史会话并更新 `users`（`password_algo = 'argon2id'`），使所有桌面端、Web 端与移动端立即失效。
5. WHEN 请求处于企业空间并携带 Hub 代理验签头 THEN System SHALL 校验唯一标准头组 **`x-botseat-hub-*`**（`x-botseat-hub-context`/`x-botseat-hub-signature`/`x-botseat-hub-key-id`，2026-12-22 起不再维护 `x-outcomego-hub-*` 旧头组兼容）；验签使用 Hub Ed25519 公钥（5 分钟时钟偏移窗口）并在 `users`（`id TEXT`, `is_shadow=true`）与 `sessions`（`id TEXT`, `source='hub_shadow'`）幂等落库 Shadow Session；若处于企业空间且客户端缺失必需 `x-botseat-client-capabilities` 头 THEN System SHALL 返回 `426 enterprise_capability_missing`。
6. WHEN 调用 `/api/internal/*` 端点 THEN System SHALL 使用恒定时间比对校验 `Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`，失败返回 `401 unauthorized`。

### 需求 3：健康探针、系统版本与客户端引导（`FP-019`）

**用户故事：** 作为客户端与运维脚本，我希望无需登录即可探测服务健康状态与协议兼容窗口，并在登录后一次拉取轻量级启动快照，以便快速呈现主界面并准确告警降级故障。

#### 验收标准

1. WHEN 客户端或探针调用 `GET /health` 或 `GET /api/v0/health` THEN System SHALL 免登录并行探测 `database`、`queue`、`computer`（按 `BOTSEAT_SANDBOX_PROVIDER` 自适应）、`inference` 与 `transcription`（单次探测超时 10 秒、单飞防重入、2 秒缓存）：核心依赖（`database`、`queue`，以及仅当 `BOTSEAT_SANDBOX_PROVIDER=docker` 时的本地 `computer`）全部就绪时返回 `200` 与 `status: "ready"`（`none` 模式上报 `computer.status = "disabled"`，云沙箱按需休眠态上报 `computer.status = "on_demand"`，不触发 `503`），任一必需核心依赖故障时返回 `503` 与 `status: "degraded"`，并附带 `release` 元数据。
2. WHEN 客户端调用 `GET /api/v0/system/version` THEN System SHALL 免登录返回 `releaseVersion`、`apiProtocolVersion`、`minimumClientVersion`、`maximumClientVersionExclusive`、`recommendedClientVersion`、`updateChannel`、`serverKind` 与 `instanceCapabilities`（企业模式自动宣告交接与多云电脑能力，个人模式为空数组）。
3. WHEN 已认证客户端调用 `GET /api/v0/client-bootstrap` THEN System SHALL 在单一 `REPEATABLE READ READ ONLY` 事务快照内单飞并发合并查询，保证返回的 `cursor` 与 `bots`、`channels`、`latestMessages`、`activeRuns`、`channelRounds`、`subagents` 等业务状态出自**同一快照高水位**（零并发漏事件窗口），并附带 `notificationRouting`、`workspace`、`runtime`、`capabilities`、`spaceContext` 与 `Server-Timing` 响应头；调用 `GET /api/v0/client-runtime` 仅返回 `{ runtime }`。
4. WHEN 调用服务端更新与内部协同端点 THEN System SHALL 完整支持 `GET/POST /api/v0/system/update`、`GET/PUT /api/v0/system/update-channel`（写操作需所有者会话 + 显式 Bearer 头防跨站触发）、`POST /api/internal/system/update-agent`（宿主机更新代理心跳）、`GET /api/v0/system/activity`、`GET /api/v0/system/busy-bots`、`GET /api/internal/busy-bots`，以及内部协同端点 `/api/internal/shell-completions`、`/api/internal/automation-events`、`/api/internal/models/authorize-step`、`/api/internal/machines/{register,observe,preferred}`。

### 需求 4：强有序增量事件流与断层恢复（`FP-020`）

**用户故事：** 作为多端客户端，我希望通过 SSE 或长轮询实时接收严格递增的业务事件，并在慢连接不打爆服务端内存、断网游标过期时能可靠触发快照对齐。

#### 验收标准

1. WHEN 业务事务写入 `events` 表并由客户端通过 `GET /api/v0/events?after=<seq>`（兼容 `Last-Event-ID`）订阅 THEN System SHALL 在写事务尾部先获取 `pg_advisory_xact_lock(742300, 1)` 顺序取号 `COALESCE(MAX(sequence), 0) + 1` 后即刻提交（严禁裸 `BIGSERIAL` 反序提交），SSE 返回 `Content-Type: text/event-stream`、`X-Accel-Buffering: no`，首帧发送 `: connected\n\n`，以拉驱动背压模式每次最多输出 `64` 条公开事件（自动过滤内部 `outcome.*` 主题，对外 Outcome 用 `goal.*`，群目标用独立 `group_goal.*`，`id: <sequence>\nevent: product\ndata: <json>\n\n`），空闲满 `15 秒` 发送 `: keepalive\n\n`。
2. WHEN 客户端调用 `GET /api/v0/events/poll?after=<seq>&waitMs=<0..25000>` THEN System SHALL 在有新事件时立即返回最多 `64` 条事件，无新事件时挂起等待至多 `waitMs`（默认并上限 `25000 ms`）或在收到唤醒信号后复查返回 `{ events }`。
3. WHEN 客户端传入的 `after` 游标已早于 `events` 表最小保留序号（`after > 0 && after < oldest - 1`）或超前于最新序号（`after > latest` 或日志为空）THEN System SHALL 不跳过历史，而是下发单条 `topic = "snapshot.required"` 事件（`sequence = latest ?? "0"`，`payload` 含 `reason: "cursor_expired" | "cursor_ahead"`、`oldestAvailable`、`latestAvailable`）。
4. WHEN 传入非法 `after`（非十进制非负整数）或越界 `waitMs` THEN System SHALL 返回 `400 invalid_cursor` 或 `400 invalid_query_parameter`。
5. WHEN PG `LISTEN botseat_events` 临时断开 THEN System SHALL 自动后台重连并在断连期间降级为 `1500 ms` 短轮询兜底，不丢失任何已提交事件；后台定期裁剪 `events` 表保留最新 `100_000` 条且不删除未回执的 Outcome 证据源事件。

### 需求 5：SHA-256 内容寻址附件资产存储与全局全文搜索（`FP-021`）

**用户故事：** 作为聊天与资料库用户，我希望上传的附件自动去重、支持大文件流式传输与视频/PDF 断点续播，并能在全站快速检索消息、Bot、频道、文件、链接与例行任务，同时绝不泄露非本人权限内的数据。

#### 验收标准

1. WHEN 已认证客户端调用 `POST /api/v0/assets` 上传 JSON Base64 信封（上限 `280 MB`）或原始二进制流（携带 `Content-Type` 与 URI 编码 `x-file-name` 请求头）THEN System SHALL 按文件类型校验大小上限（超限返回 `413 asset_too_large`）、流式计算 SHA-256 去重写入存储并记录至 `assets` 表，返回 `201` 及资产元数据。
2. WHEN 已认证客户端调用 `GET` 或 `HEAD /api/v0/assets/:sha256` THEN System SHALL 强制校验当前会话权限（知晓哈希不绕过鉴权），支持单段 HTTP `Range` 请求（返回 `206 Partial Content` 或 `416 Range Not Satisfiable`）、支持 `?name=` 自定义下载名（RFC 5987 `filename*` + ASCII 兜底）与 `?download=1` 强制下载，并恒定附加安全头 `Content-Security-Policy: sandbox; default-src 'none'`、`X-Content-Type-Options: nosniff`、`Cross-Origin-Resource-Policy: same-origin`、`Cache-Control: private, max-age=31536000, immutable` 与 `ETag`。
3. WHEN 已认证客户端调用 `GET /api/v0/search?q=<query>&category=<all|messages|bots|channels|files|links|routines>` THEN System SHALL 基于 `search_documents` 表（`tsv` `TSVECTOR` + GIN 索引）执行 NFKC 规范化与最多 8 词前缀匹配（1 字符精确、≥2 字符前缀 `:*`，兼容连字符数字），仅检索当前用户可见的未归档非子代理 Bot 与频道（企业空间严格限定 `owner_user_id = actor` 且 `enterprise_lifecycle = 'active'`），结合近邻窗口 `512` 条与精确标题匹配加权排序，返回至多 `24` 条结果与 `Server-Timing` 头。
4. WHEN `category` 非法 THEN System SHALL 返回 `400 invalid_search_category`；当 `category=messages` 且 `q` 为空时直接返回空结果列表而非转储历史消息。

### 需求 6：移动推送、通知偏好与在线活跃感知防重推（`FP-022`）

**用户故事：** 作为同时使用桌面端与手机端的用户，我希望离线时及时收到 iOS（APNs）和 Android（FCM）推送，而在电脑前活跃使用 BotSeat 时手机不再被重复消息轰炸。

#### 验收标准

1. WHEN 移动客户端调用 `POST /api/v0/notification-devices` 注册设备令牌 THEN System SHALL 校验平台与通道一致性（APNs 校验 64–200 位十六进制令牌并转小写且要求 `apnsEnvironment`/`apnsTopic`/`notificationScope`；FCM 保留原字节大小写），同令牌换绑时自动清理旧归属，写入 `push_devices`（使用 `installation_id` + `auth_session_id` 实现登出级联吊销），返回 `201`；调用 `DELETE /api/v0/notification-devices/:installationId` 禁用该设备（不存在返回 `404`）。
2. WHEN 客户端调用 `POST /api/v0/notification-presence`（主方法 `POST`，兼容 `PUT` 别名）上报 `(clientId, sequence, platform, active, idleSeconds?)` THEN System SHALL 在独立物理表 `notification_presences` 中按每客户端独立一行执行行级原子条件更新（仅当 `client_seq < new_seq` 且归属用户与 `platform` 一致时更新，**不使用全局咨询锁串行化**），防止迟到请求复活已释放租约，桌面端租约受 `MAC_NOTIFICATION_IDLE_SECONDS = 300s` 与 `TTL = 60s` 双重限制，返回最新 `NotificationRouting`。
3. WHEN 客户端读写 `GET/PATCH /api/v0/notification-preferences`、`GET /api/v0/notification-state`、`POST /api/v0/channels/:id/read` 或 `PATCH /api/v0/channels/:id/notification-mute` THEN System SHALL 原子更新偏好或已读/静音水位、发布对应事件并向有效移动设备入队 `badge-sync` 静默推送。
4. WHEN 后台推送调度器从 `outbox_deliveries`（`FOR UPDATE SKIP LOCKED`）投递 `push.notification` THEN System SHALL 在 `smartEnabled=true` 且移动端非活跃但桌面端活跃时抑制移动端弹窗推送；当 `botMessageLevel="final_only"` 时暂挂进度消息待结算后释放；APNs 返回 `410`/`BadDeviceToken`/`DeviceTokenNotForTopic` 或 FCM 返回 `404`/`UNREGISTERED` 时自动禁用失效设备，其余瞬时失败按指数退避最多重试 `5` 次。

### 需求 7：Bot 活动状态面板、统一打码与队列聚合（`FP-023`）

**用户故事：** 作为同时指挥多个 Bot 工作的用户，我希望在统一活动面板中一眼掌握每个 Bot 的实时状态、待我处理的审批与任务操作步骤，并直接在面板里安全批准或拒绝，同时绝不暴露任何密钥原文。

#### 验收标准

1. WHEN 所有者调用 `GET /api/v0/activity`、`GET /api/v0/activity/requests/:id`、`POST /api/v0/activity/requests/:id/stop`、`GET /api/v0/needs-me`、`GET /api/v0/plugin-work` 或 `POST /api/v0/plugin-work/:workId/acknowledge` THEN System SHALL 实时聚合运行进度、待处理事项、待办与插件工作项，并确保这些路由绝不对 Bot 工具开放。
2. WHEN 所有者调用活动状态面板三层只读接口 `GET /api/v0/activity/panel`、`GET /api/v0/activity/panel/bots/:botId` 与 `GET /api/v0/activity/panel/tasks/:taskId`（及 `POST /api/v0/activity/panel/tasks/:taskId/dismiss`）THEN System SHALL 不新增持久化表，直接从既有表投影出按优先级排序的标题状态（`waiting_approval > failed > running > queued > submitted > idle`）、按用户时区切分的 `today`/`earlier` 任务列表（未解决任务永不沉入 `earlier`）、连续 `reasoning` 合并后的操作列表（截断时明确设置 `truncated: true`）。
3. WHEN 活动状态面板构造响应与下发自由文本字段（标题、详情、命令、输出、草稿预览、合同摘要、规则摘要）THEN System SHALL 采用**结构化字段白名单控制为主、文本扫描替换为辅**的双层脱敏：投影 DTO 构造阶段直接排除所有密文/密钥/令牌字段；仅对自由文本字段运行服务端唯一出口 `mask_secrets`，将命中的已知密钥（仅加载长度 `≥ 8` 字符的原文、URL 编码与 Base64 形态，避免短串误伤）与线性正则模式替换为定长掩码 `********`（截断上限：标题 `120`、详情 `300`、命令 `4,000`、输出 `8,000` 字符），不泄漏长度/前后缀，且不提供任何揭示接口。
4. WHEN 所有者调用 `POST /api/v0/activity/panel/approvals/:id/(approve|reject)` THEN System SHALL 先解析对应事项背后的 Bot 并执行企业 Bot 所有权守卫校验（非所有者/epoch 过期/冻结/已转移返回 `403` 且原记录不动），再路由至真实底层机制落地：重复同决定幂等返回 `idempotent: true`；反向决定或需在聊天卡片选择时返回 `409`；拒绝后以批准 ID 为幂等键自动唤醒 Bot（不提供固定返回 `501` 的 `undo` 占位端点）。
5. WHEN 企业员工访问 `GET /api/v0/activity/panel` 总览 THEN System SHALL 自动剔除非本人所有的企业 Bot 且不向全局计数泄漏他人数据。

### 需求 8：对话发送后即时终止与取消死角收敛（`FP-024`）

**用户故事：** 作为聊天用户，我希望在发完消息后随时点击停止，单聊可精准终止当前回复或指定分支，群聊可选择“停止当前机器人（后续继续接力）”或“停止全部（整轮终止）”，且绝不因并发竞态漏停、卡死轮次或误停新一轮回复。

#### 验收标准

1. WHEN 用户在单聊分支调用 `POST /api/v0/channels/:id/branches/:bid/stop`（或查询 `GET /api/v0/channels/:id/branches`）THEN System SHALL 精准定位该 `questionScopeId` 分支的全部关联 Run、嵌套子代理与后台 Shell 并逐级终止；传输未完全落地时返回可重试 `503 outcome_stop_incomplete`。
2. WHEN 用户调用 `POST /api/v0/runs/:id/cancel`（单聊停止或群聊“停止当前机器人”）THEN System SHALL 取消目标 Run 及其关联子代理并返回 `{ ok: true, status, backgroundWorkPending }`；若 Run 处于 `queued` 态，须与 Worker 认领锁序列化后直接落 `cancelled`；若 Run 已 `running` 但目标 Computer 返回 `409 run_not_dispatched` 或 `400 Run is not actively executing`，须先落盘 `cancelled` 围栏并补发一次 `turnCancel` 覆盖派发竞态；若该未派发 Run 属于群聊投递，须由服务端幂等补结算该 `channel_deliveries`（`failed / cancelled_by_user`）并推进轮次给下一位成员，严禁卡死。
3. WHEN 用户在群聊调用 `POST /api/v0/channels/:id/round/stop`（可选请求体 `{ expectedRunIds?: string[] }`）THEN System SHALL 仅针对包含活跃 `running` 轮次的非 routine root 链落盘不可逆停止围栏（跳过未完成 `channel_deliveries`、标记 `channel_rounds` 为 `completed`、发布 `channel.round.stopped`），按各成员 Run 实际所在的 `target_computer_id` 路由发送 `turnCancel` 并终止其子代理（含已回复完成员的遗留子代理），同时保留纯 `queued` 后续消息与 routine 自身执行链。
4. WHEN 群聊整轮停止携带的 `expectedRunIds` 与当前运行链无交集 THEN System SHALL 不误停新轮次，返回 `{ ok: true, stoppedRunIds: [], backgroundWorkPending, stale: true }`（并顺带补齐此前半途失败的对应旧轮次停止）；若任一 `turnCancel` 或子代理停止传输失败，返回可重试 `503 round_stop_incomplete`，用户重调时按最近 24 小时内最多 20 条 `channel.round.stopped` 事件补停。
5. WHEN 用户调用 `POST /api/v0/bots/:id/stop` THEN System SHALL 停止该 Bot 全部 `queued`/`running` Run、活跃 Outcome 工作项与子代理并返回 `{ hadActiveRun }`，部分失败时返回可重试 `503 bot_stop_incomplete`。

### 需求 9：系统基础设置聚合（`FP-025`）

**用户故事：** 作为跨端用户，我希望在任意客户端调整时区、位置共享、特性开关与侧边栏偏好后，所有端能即时一致生效，且企业空间自动隐藏和锁定受管控的模型配置字段。

#### 验收标准

1. WHEN 客户端调用 `GET` / `PATCH /api/v0/time-zone` THEN System SHALL 读写 `system_settings`（`namespace = 'user_time_zone'`）并返回 `{ detectedTimeZone, overrideTimeZone, timeZone }`（生效优先级 `override ?? detected ?? "UTC"`）。
2. WHEN `BOTSEAT_LOCATION_ENABLED=1` 且客户端调用 `GET`/`PUT`/`DELETE /api/v0/location` 或 `PUT /api/v0/location/sharing` THEN System SHALL 按认证用户隔离读写 `system_settings`（`namespace = 'user_location'`）并强制校验 `sharingRevision` UUID 乐观锁（不匹配或已关闭返回 `409 location_sharing_changed`）；开关未启用时统一返回 `404 location_disabled`；用户登出时自动清零位置并轮换 `sharingRevision`。
3. WHEN 客户端调用 `GET` / `PATCH /api/v0/feature-settings` THEN System SHALL 校验并持久化 `outcomesEnabled`、`streamBotReplies`、`plannerBotId`、`reviewerBotId`、各角色模型选择、`environmentNote` 与 `taskPolicy` 至 `system_settings`（`namespace = 'features'`）；处于企业空间时，读取视图脱敏隐藏模型字段，写入模型覆盖字段返回 `403 enterprise_model_managed_by_hub`。
4. WHEN 客户端调用 `GET /api/v0/settings`、`PATCH /api/v0/settings/sidebar` 或 `GET`/`PATCH /api/v0/active-agent` THEN System SHALL 读写 `system_settings`（`namespace = 'sidebar'`）并在企业空间同步应用根设置脱敏视图。

## 非功能需求

### 非功能需求 1：性能与资源占用

1. WHEN `worker` 容器以 `--role=all` 空载运行 THEN System SHALL 将 Rust 主进程 `botseat-daemon` 常驻 RSS 内存控制在 `< 40 MB`；`pi-model-bridge` 按需懒启动并在空闲后回收（个人活跃推理时增量 `< 60 MB`，企业模式 `0 MB` / `0` 进程）；含可选内嵌 PostgreSQL 17 与 `pi-model-bridge` 的单镜像体积控制在 `160–200 MB`（纯无 `pi-model-bridge` 精简构建保持 `110–140 MB`）。
2. WHEN 处于企业模式（外部 PG17）启动 `worker` 容器 THEN System SHALL 保证内嵌 PostgreSQL 17 占用 `0` 进程、`0 MB` 内存，且 `botseat-daemon` 冷启动至 `/api/v0/health` 可响应耗时 `< 500 ms`。
3. WHEN `100` 个并发 SSE 客户端同时订阅 `/api/v0/events` 且每秒产生 `50` 条业务事件 THEN System SHALL 在 P99 `< 50 ms` 内完成同进程事件推送，且慢消费者不会引发服务端内存无界增长。
4. WHEN 执行 `/api/v0/search` 或 `/api/v0/client-bootstrap` THEN System SHALL 在常规数据集（10 万条消息、20 个 Bot）下 P95 响应耗时 `< 150 ms`。

### 非功能需求 2：可靠性与容错

1. WHEN `worker` 容器收到 `SIGTERM` 停机 THEN System SHALL 在连续 `50` 次启停压测中实现 `0` 次 PostgreSQL 崩溃恢复日志（clean shutdown）与 `0` 条 `outbox_deliveries`/`job_queue` 作业永久卡死。
2. WHEN PostgreSQL、`computer` 或外部推送通道（APNs/FCM）发生瞬时宕机或超时 THEN System SHALL 通过单飞防雪崩探测、指数退避重试与 `LISTEN` 自动重连降级，确保接口不阻塞主线程并在依赖恢复后 30 秒内自愈。
3. WHEN 并发修改通知在线状态、位置共享开关或停止同一轮次 THEN System SHALL 通过 PG 咨询锁、行锁或乐观锁保证状态机最终一致，绝不出现旧请求覆盖新状态或误停新轮次。

### 非功能需求 3：安全与可维护性

1. WHEN 路由处理 `/api/v0/*` 与 `/api/*` THEN System SHALL 在统一中间件层完成路径标准化、鉴权、企业能力校验、所有权守卫与脱敏错误信封封装，禁止在单个 Handler 重复拼装鉴权逻辑。
2. WHEN 记录结构化日志（`tracing`）或返回活动面板/错误响应 THEN System SHALL 严禁打印或回传明文密码、会话令牌、APNs/FCM 私钥、`BOTSEAT_CONTROL_TOKEN`、`process_secrets` 或未打码命令参数。

## 成功定义

- `FP-017` ～ `FP-025` 全部 9 项对账条目通过对应的单元、PG17 集成与语言无关黑盒测试，覆盖率与门禁 100% 达标；
- `worker` 单容器在个人模式（内嵌 PG17）与企业模式（外部 PG17、0 内嵌 PG 进程）均完成实测验收，`SIGTERM` 优雅停机无脏停，业务进程空载内存 `< 40 MB`，镜像体积 `110–140 MB`；
- 认证 E2E、健康混沌、SSE/Long-Poll 断层恢复、资产 Range 与全文搜索、APNs/FCM 在线防重推、活动面板定长打码与越权拒绝、对话停止竞态全部通过自动化回归验证。
