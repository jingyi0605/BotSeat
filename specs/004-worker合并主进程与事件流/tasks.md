# 任务清单 - `worker` 合并主进程、鉴权、事件流与活动面板（人话版）

状态：IN_REVIEW（2026-12-22 新增阶段 5 架构增量适配任务）

> **2026-12-22 增量开发提示**：原阶段 1～4（任务 1.1～4.2）基座已完成且**无需推翻重来**；请在当前开发/合并分支上直接执行末尾 **阶段 5（任务 5.1）** 增量收口（去旧 Hub 双前缀、健康探针按沙箱模式自适应、`pi-model-bridge` 懒启动子进程托管与内部代理入口预留）。

## 这份文档是干什么的

这份任务清单把 `Spec 004`（对应 `FP-017` ～ `FP-025`）拆成按顺序可落地、每步都能验证的施工步骤，让人一眼看明白先做什么、改哪里、怎么验收。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- 每做完一个任务，必须立刻更新这里与 `Spec 001` 对账总表

---

## 阶段 1：合并主进程、双模式 PG17 与认证基座（`FP-017`、`FP-018`、`FP-019`）

- [x] 1.1 搭建 `botseat-daemon` 合并入口与 `botseat-worker-init`（PID 1）双模式容器骨架
  - 状态：DONE
  - 这一步到底做什么：在 `docker/worker.Dockerfile` 做出 `worker` 容器的 Rust PID 1 监管程序和合并主进程 `botseat-daemon`：PID 1 仅管生命周期、目录权限、内嵌 PG17（含 `pg_dump`/`psql` 与仅启 PG 禁迁移的 `--pg-only-maintenance` 离线维护入口）与 `60s` 停机时序，企业信号缺外部 DB 直接 Fail-Closed 严禁回落 `initdb`；统一由 `botseat-daemon` 执行 83 张 PG17 表迁移并支持 `--role=all|server|worker`。
  - 做完你能看到什么：构建出 `110–140 MB` 的 `worker` 镜像，个人模式一个容器就能起服务+库（新卷 `botseat_worker_pg`，检出旧库标志表直接阻断引导迁移），企业模式外接库时容器里完全没有 `postgres` 进程，发 `SIGTERM` 后在 `60s` 内先停业务再安全关库。
  - 先依赖什么：`Spec 002`（`botseat-core`、`botseat-db` 83 表迁移与作业队列已就绪）
  - 开始前先看：
    - `requirements.md` 需求 1、非功能需求 1、非功能需求 2
    - `design.md` §2.1「系统结构」、§2.3.1「`worker` 容器双模式启动、离线维护入口与 PID 1 `60s` 优雅停机」
  - 主要改哪里：
    - `crates/botseat-daemon/src/main.rs`
    - `crates/botseat-daemon/src/bin/worker_init.rs`
    - `crates/botseat-worker/src/runtime.rs`
    - `docker/worker.Dockerfile`
  - 这一步先不做什么：不写具体业务路由，也不写 `computer` 容器（那是 `Spec 007`）。
  - 怎么算完成：
    1. 个人模式启动自动初始化新卷 `botseat_worker_pg`、由 `daemon` 跑 83 表迁移并就绪，收 `SIGTERM` 后在 `60s` 内干净退出且 PG 日志无崩溃恢复记录；`--pg-only-maintenance` 可离线执行 `pg_dump`/`psql` 且不触发自动迁移；
    2. 企业模式（`BOTSEAT_SERVER_KIND=enterprise_employee_instance` 或任一企业信号）缺外部 DB 直接 Fail-Closed 终止不触碰 `initdb`；外部 DB 就绪时容器内内嵌 PG17 进程数为 `0`；
    3. `--role=all|server|worker` 均能正常启停，业务进程空载内存 `< 40 MB`。
  - 怎么验证：
    - `cargo test -p botseat-daemon -p botseat-worker`
    - Docker 构建并跑个人/企业双模式启停与 `SIGTERM` 压测脚本
  - 对应需求：`requirements.md` 需求 1（`FP-017`）、非功能需求 1、非功能需求 2
  - 对应设计：`design.md` §2.1、§2.3.1、§3.1、§6.1

- [x] 1.2 实现所有者认证、改密全端吊销、Hub 代理验签钩子与内部控制面鉴权
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 落地 `/api/v0/*` → `/api/*` 路径规范化、`/api/auth/{config,login,sign-out}`（`users.id`/`sessions.id` 为 `TEXT`，登录兼容旧 `scrypt` 并在首次成功后透明重写为 `Argon2id`，存量迁移旧会话统一失效）、凭据管理子命令 `owner-credentials`（仅 stdin 读 JSON）、企业 Hub Ed25519 验签（双支持 `x-botseat-hub-*` 与 `x-outcomego-hub-*` 同源头组，冲突返 `400`）与 Shadow Session、企业 `426` 客户端能力门禁，以及 `/api/internal/*` 控制令牌校验。
  - 做完你能看到什么：未登录请求全部被 `401` 挡住，登录有 10 秒 3 次限流，老账号首次登录自动平滑升级为 `Argon2id`，登出或改密后所有客户端立刻下线，企业 Hub 双前缀头组验签安全且冲突必拒，缺能力头的旧客户端会被明确 `426` 提示升级。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §2.3.2「统一请求鉴权与企业门禁管线」、§3.3.1
    - `docs/api-contracts.md` §1
  - 主要改哪里：
    - `crates/botseat-server/src/auth/{mod.rs,session.rs,credentials.rs,origin.rs,hub_proxy.rs,internal.rs}`
    - `crates/botseat-server/src/middleware/auth.rs`
    - `crates/botseat-server/tests/auth_integration.rs`
  - 这一步先不做什么：不做企业跨员工委派、模板或原 Hub 双前缀环境变量完整适配（留给 `Spec 011`）。
  - 怎么算完成：
    1. 登录/登出/Cookie+Bearer/频控/禁用路径/Origin 校验全部符合契约；
    2. `owner-credentials` 改用户名或改密后 `sessions` 清空，旧令牌立刻 `401`；
    3. Hub Ed25519 验签通过自动幂等落 Shadow Session，伪造/过期签名 `401`，缺企业能力头 `426`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test auth_integration`
  - 对应需求：`requirements.md` 需求 2（`FP-018`）
  - 对应设计：`design.md` §2.3.2、§3.3.1、`docs/api-contracts.md` §1

- [x] 1.3 实现健康探针、版本声明、客户端引导与活跃 Bot 查询接口
  - 状态：DONE
  - 这一步到底做什么：实现免登录的 `/health`、`/api/v0/health`（单飞防雪崩 + 2 秒缓存 + 10 秒超时）、`/api/v0/system/version`、服务端更新与通道端点（`GET/POST /api/v0/system/update`、`GET/PUT /api/v0/system/update-channel`、`POST /api/internal/system/update-agent`）、同 `REPEATABLE READ` 快照高水位的 `/api/v0/client-bootstrap`（单飞去重 + `Server-Timing`）、`/api/v0/client-runtime`、`/api/v0/system/activity`、`/api/{v0/system,internal}/busy-bots`，以及内部协同端点 `/api/internal/{shell-completions,automation-events,models/authorize-step,machines/{register,observe,preferred}}`。
  - 做完你能看到什么：依赖正常时 `/api/v0/health` 返回 `200 ready`，断掉 DB 或 Computer 立刻降级为 `503 degraded` 并在恢复后自愈；客户端一次 `client-bootstrap` 就能拿到首屏全部轻量状态。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §3.3.2、§5.3
    - `docs/api-contracts.md` §2
  - 主要改哪里：
    - `crates/botseat-server/src/health.rs`
    - `crates/botseat-server/src/version.rs`
    - `crates/botseat-server/src/bootstrap.rs`
    - `crates/botseat-server/tests/health_bootstrap_integration.rs`
  - 这一步先不做什么：不写 CLI `status`/`doctor` 命令外壳（那是 `Spec 003`）。
  - 怎么算完成：
    1. 核心依赖异常精准返回 `503 degraded` 且不打爆连接池；
    2. `system/version` 在个人与企业模式分别输出正确 `serverKind` 与 `instanceCapabilities`；
    3. `client-bootstrap` 响应字段 100% 匹配契约并带 `Server-Timing` 头。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test health_bootstrap_integration`
  - 对应需求：`requirements.md` 需求 3（`FP-019`）
  - 对应设计：`design.md` §3.3.2、`docs/api-contracts.md` §2

### 阶段检查

- [x] 1.4 阶段 1 检查点：主进程、认证与健康基座站稳
  - 状态：DONE
  - 这一步到底做什么：联合跑一遍阶段 1 的双模式启停、认证与健康混沌测试，确认基座没漏洞再往下做业务流。
  - 做完你能看到什么：`worker` 容器可启可停、鉴权严密、健康与引导接口稳定。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：`requirements.md` 需求 1–3、`design.md` §2.3.1–§2.3.2
  - 主要改哪里：阶段 1 涉及文件与测试用例
  - 这一步先不做什么：不提前开发事件流、推送或面板。
  - 怎么算完成：
    1. `FP-017` ～ `FP-019` 对应单测与集成测试全部通过；
    2. `cargo clippy --workspace --all-targets -- -D warnings` 零告警。
  - 怎么验证：执行 `cargo clippy --workspace --all-targets -- -D warnings && bash scripts/test-db.sh -p botseat-server`
  - 对应需求：`requirements.md` 需求 1–3（`FP-017` ～ `FP-019`）
  - 对应设计：`design.md` §2.1、§2.3.1、§2.3.2、§3.3.1、§3.3.2

---

## 阶段 2：实时事件流、资产存储、搜索与移动推送（`FP-020`、`FP-021`、`FP-022`）

- [x] 2.1 实现拉驱动背压 SSE / Long-Poll 增量事件流与双路唤醒
  - 状态：DONE
  - 这一步到底做什么：实现提交有序事件写入（事务尾部 `pg_advisory_xact_lock(742300, 1)` 顺序取号，禁用裸 `BIGSERIAL`）、`EventWakeupHub`（进程内 `broadcast` + PG `LISTEN botseat_events` + 断连 `1500 ms` 轮询兜底）、`GET /api/v0/events`（单批上限 64 条、过滤内部 `outcome.*` 主题、15 秒心跳、异常 `stream-error`）、`GET /api/v0/events/poll`（`waitMs` `0..=25000`）、`snapshot.required` 游标断层恢复与事件保留清理任务，并核对全量 118 项事件主题常量表。
  - 做完你能看到什么：事件写入后同进程几乎零延迟推给在线客户端，慢客户端不会撑爆内存，旧游标或超前游标能稳稳触发 `snapshot.required`。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 4、非功能需求 1
    - `design.md` §2.3.3「拉驱动背压 SSE 与双路唤醒」、§3.2.1、§3.3.3、§6.2
    - `docs/api-contracts.md` §3
  - 主要改哪里：
    - `crates/botseat-server/src/events/{mod.rs,wakeup.rs,stream.rs,prune.rs}`
    - `crates/botseat-server/tests/events_integration.rs`
  - 这一步先不做什么：不实现各业务领域自己的事件发射逻辑（各领域在后续 Spec 调用 `append_event`）。
  - 怎么算完成：
    1. 并发写 500 条事件时 SSE/Poll 序号严格递增且单批不超过 64 条；
    2. `cursor_expired` 与 `cursor_ahead` 均精准返回 `snapshot.required`；
    3. 模拟断掉 `LISTEN` 连接仍可在 1.5 秒内收到事件并在重连后恢复即时唤醒。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test events_integration`
  - 对应需求：`requirements.md` 需求 4（`FP-020`）、非功能需求 1
  - 对应设计：`design.md` §2.3.3、§3.2.1、§3.3.3、§6.2

- [x] 2.2 实现 SHA-256 内容寻址附件资产存储与全局全文搜索
  - 状态：DONE
  - 这一步到底做什么：实现 `POST /api/v0/assets`（JSON Base64 与原始二进制流双模式上传、类型限额校验、SHA-256 去重）、`GET`/`HEAD /api/v0/assets/:sha256`（会话鉴权、HTTP Range `206`/`416`、`filename*` 与全套安全头）、孤立资产清理，以及基于 `search_documents` 的 `GET /api/v0/search`（NFKC 分词、前缀 `tsquery`、企业可见性过滤与标题加权重排）。
  - 做完你能看到什么：重复文件上传不占双份空间，视频/PDF 支持拖动断点播放，未登录拿不到附件，全文搜索结果快且绝不串出别人或已归档 Bot 的内容。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §3.3.4、`docs/api-contracts.md` §4
  - 主要改哪里：
    - `crates/botseat-server/src/assets/{mod.rs,store.rs,http.rs}`
    - `crates/botseat-server/src/search.rs`
    - `crates/botseat-server/tests/assets_search_integration.rs`
  - 这一步先不做什么：不做资料空间（Library）笔记与 Outcome 关联视图（那是 `Spec 006`）。
  - 怎么算完成：
    1. 相同内容重复上传复用同一 `sha256`，超限返回 `413 asset_too_large`；
    2. Range 下载返回正确 `206`/`416` 与 `CSP: sandbox; default-src 'none'` 等安全头，未登录 `401`；
    3. 全文搜索 7 种分类（`all`/`messages`/`bots`/`channels`/`files`/`links`/`routines`）与企业可见性过滤全部通过测试。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test assets_search_integration`
  - 对应需求：`requirements.md` 需求 5（`FP-021`）
  - 对应设计：`design.md` §3.3.4、`docs/api-contracts.md` §4

- [x] 2.3 实现移动推送（APNs/FCM）、通知偏好与在线活跃防重推（`notification-presence`）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 实现 `push_devices`（`installation_id` + `auth_session_id` 登出级联吊销）登记/注销、基于独立物理表 `notification_presences` 每客户端一行的无全局锁行级条件更新（主方法 `POST /api/v0/notification-presence`，兼容 `PUT`）、通知偏好、通知状态快照、频道已读与静音联动；在 `botseat-worker` 用纯 Rust 实现 `PushNotificationDispatcher`、`ApnsClient`（HTTP/2 ES256）与 `FcmClient`（RS256 OAuth2），支持桌面在线抑制手机推送与 `final_only` 暂挂。
  - 做完你能看到什么：手机登进来能收 APNs/FCM 推送，人在电脑前活跃时手机不再狂响，失效令牌自动下线，退登时推送和在线租约一并失效。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.3.4「移动推送在线防重推与投递」、§3.2.2、§3.3.5、§6.5
    - `docs/api-contracts.md` §5
  - 主要改哪里：
    - `crates/botseat-server/src/notifications/{mod.rs,presence.rs,routes.rs}`
    - `crates/botseat-worker/src/push/{mod.rs,apns.rs,fcm.rs,dispatcher.rs}`
    - `crates/botseat-worker/tests/push_integration.rs`
  - 这一步先不做什么：不做外发第三方通知插件（Bark/Gotify/邮件等归 `Spec 010`）。
  - 怎么算完成：
    1. 乱序 `sequence` 上报被安全忽略，桌面活跃时移动端非 `badge-sync` 推送被抑制；
    2. `final_only` 模式下进度消息暂挂、结算后释放；
    3. Mock APNs/FCM 校验 JWT 签名、4096 字节截断、`410`/`404` 自动禁用设备与指数退避重试。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server -p botseat-worker --test push_integration`
  - 对应需求：`requirements.md` 需求 6（`FP-022`）
  - 对应设计：`design.md` §2.3.4、§3.2.2、§3.3.5、§6.5、`docs/api-contracts.md` §5

### 阶段检查

- [x] 2.4 阶段 2 检查点：事件流、资产搜索与推送主链路闭环
  - 状态：DONE
  - 这一步到底做什么：复核并联动验证事件流、附件搜索和移动推送的集成用例，确保无内存泄漏和锁冲突。
  - 做完你能看到什么：实时通信、文件检索、移动通知三大公共设施全部跑通。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：`requirements.md` 需求 4–6、`design.md` §2.3.3–§2.3.4
  - 主要改哪里：阶段 2 涉及文件与集成测试
  - 这一步先不做什么：不提前写面板和停止逻辑。
  - 怎么算完成：
    1. `FP-020` ～ `FP-022` 全部单元与 PG17 集成测试通过；
    2. 并发 SSE 与推送压测无死锁或连接泄漏。
  - 怎么验证：执行 `bash scripts/test-db.sh -p botseat-server -p botseat-worker`
  - 对应需求：`requirements.md` 需求 4–6（`FP-020` ～ `FP-022`）
  - 对应设计：`design.md` §2.3.3、§2.3.4、§3.3.3–§3.3.5

---

## 阶段 3：活动状态面板、对话即时终止与系统基础设置（`FP-023`、`FP-024`、`FP-025`）

- [x] 3.1 实现 Bot 活动状态面板、服务端定长打码与活动/待我处理队列
  - 状态：DONE
  - 这一步到底做什么：实现结构化字段白名单裁剪为主、有界定长文本替换 `mask_secrets`（已知密钥阈值 ≥8 字符 + 线性正则 + 截断上限，`********`）为辅的双层脱敏、`/api/v0/activity*`、`/api/v0/needs-me`、`/api/v0/plugin-work*` 以及三层活动面板（总览 / 单 Bot / 任务详情 / 隐藏已完成任务 / 面板内 `approve`/`reject`，不建 `501 undo` 端点），并接入企业 Bot 所有权守卫与 `PanelApprovalPorts` Trait。
  - 做完你能看到什么：打开面板能一眼看到每个 Bot 状态、今日/更早任务与打码后的操作步骤，任何密钥原文都绝不会漏出，非本人企业 Bot 不可见也不可批。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §2.3.5「活动状态面板密钥脱敏与审批路由」、§3.2.3、§3.3.6、§4.2、§6.3
    - `docs/api-contracts.md` §6
  - 主要改哪里：
    - `crates/botseat-server/src/activity/{mod.rs,service.rs,panel.rs,mask.rs,routes.rs}`
    - `crates/botseat-server/tests/activity_panel_integration.rs`
  - 这一步先不做什么：不新建任何数据库表，不实现具体插件同步器或 Outcome 规划器内部逻辑（通过 Trait 解耦）。
  - 怎么算完成：
    1. 结构化字段控制 + `mask_secrets`（≥8 字符阈值、线性正则与截断上限）回归矩阵全绿，掩码恒为 `********` 且无揭示接口；
    2. 状态优先级、连续 `reasoning` 合并、截断标记 `truncated` 与企业总览隔离全部通过；
    3. 审批同决定幂等 `idempotent: true`、反方向 `409`、拒绝唤醒 Bot、越权 `403` 全通过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test activity_panel_integration`
  - 对应需求：`requirements.md` 需求 7（`FP-023`）
  - 对应设计：`design.md` §2.3.5、§3.2.3、§3.3.6、§4.2、§6.3、`docs/api-contracts.md` §6

- [x] 3.2 实现对话发送后即时终止全链路（分支/单 Run/群聊整轮/Bot 停止与死角收敛）
  - 状态：DONE
  - 这一步到底做什么：实现 `POST /api/v0/channels/:id/branches/:bid/stop`（及 `GET .../branches`）、`POST /api/v0/runs/:id/cancel`、`POST /api/v0/channels/:id/round/stop` 与 `POST /api/v0/bots/:id/stop`，完整落地 `queued` 锁取消、未派发 `409/400` 取消围栏+补发 `turnCancel`、群聊停当前服务端补结算接力、`expectedRunIds` 防误停与 `503` 重试补停。
  - 做完你能看到什么：单聊、分支、群聊停当前（继续接力）和群聊停全部都能秒级刹住，不会卡死下一位成员，不会误停新消息或 routine，传输抖动也能安全重试补停。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 8
    - `design.md` §2.3.6「对话发送后即时终止与取消死角收敛」、§3.3.7、§4.2、§6.4
    - `docs/api-contracts.md` §7
  - 主要改哪里：
    - `crates/botseat-server/src/stop/{mod.rs,run_cancel.rs,round_stop.rs,branch_stop.rs,routes.rs}`
    - `crates/botseat-server/tests/stop_integration.rs`
  - 这一步先不做什么：不做前端输入框 UI 菜单（那是 `Spec 012` / `Spec 014`）。
  - 怎么算完成：
    1. 未派发 Run 取消不报 409，且群聊停当前自动补结算并推进下一位成员；
    2. 群聊整轮停止正确排除 routine 链、保留 `queued` 后续消息、`expectedRunIds` 过期返回 `stale: true`；
    3. 模拟 Computer `turnCancel` 失败返回 `503 round_stop_incomplete`，再次调用按 `channel.round.stopped` 成功补停；
    4. `backgroundWorkPending` 正确从 `run_items` 推导后台 Shell 未结束状态。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test stop_integration`
  - 对应需求：`requirements.md` 需求 8（`FP-024`）
  - 对应设计：`design.md` §2.3.6、§3.3.7、§4.2、§6.4、`docs/api-contracts.md` §7

- [x] 3.3 实现系统基础设置聚合（时区、位置共享、特性开关与侧边栏偏好）
  - 状态：DONE
  - 这一步到底做什么：基于 `Spec 002` 的 `system_settings` 表实现 `/api/v0/time-zone`、`/api/v0/location`、`/api/v0/location/sharing`、`/api/v0/feature-settings`、`/api/v0/settings`、`/api/v0/settings/sidebar` 与 `/api/v0/active-agent`，落实位置共享开关与 `sharingRevision` 乐观锁以及企业模式模型字段脱敏/禁写。
  - 做完你能看到什么：所有基础设置统一按命名空间强类型读写，并发改位置开关不会串脏数据，登出自动清空位置，企业员工看不到也改不了模型覆盖项。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §3.3.8、§6.5
    - `docs/api-contracts.md` §8
  - 主要改哪里：
    - `crates/botseat-server/src/settings/{mod.rs,time_zone.rs,location.rs,features.rs,sidebar.rs}`
    - `crates/botseat-server/tests/settings_integration.rs`
  - 这一步先不做什么：不做 LLM 服务商 CRUD、语音或浏览器网络设置（分属 `Spec 007` ～ `Spec 009`）。
  - 怎么算完成：
    1. 时区正确按 `override ?? detected ?? "UTC"` 计算生效值；
    2. `BOTSEAT_LOCATION_ENABLED != 1` 时返回 `404 location_disabled`，启用后旧 `sharingRevision` 返回 `409`，登出自动清零并轮换修订号；
    3. 企业模式下 `feature-settings` 与 `settings` 自动脱敏，写入模型覆盖字段返回 `403 enterprise_model_managed_by_hub`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test settings_integration`
  - 对应需求：`requirements.md` 需求 9（`FP-025`）
  - 对应设计：`design.md` §3.3.8、§6.5、`docs/api-contracts.md` §8

---

## 阶段 4：全链路黑盒验收与门禁收口

- [x] 4.1 编写并执行 `Spec 004` 语言无关黑盒测试与资源压测
  - 状态：DONE
  - 这一步到底做什么：把认证 E2E、健康混沌、SSE/Long-Poll 断层恢复、附件 Range/搜索、推送防重推、活动面板打码/越权、对话停止竞态与双模式容器优雅停机串成可重复运行的黑盒测试套件，并实测镜像体积与空载内存。
  - 做完你能看到什么：一键跑出全部 `FP-017` ～ `FP-025` 的黑盒实测绿灯报告与性能指标数据。
  - 先依赖什么：3.1、3.2、3.3
  - 开始前先看：
    - `requirements.md` 非功能需求 1–3、成功定义
    - `design.md` §7.3、§7.4
  - 主要改哪里：
    - `tests/blackbox/worker_lifecycle.rs`
    - `tests/blackbox/auth_and_health.rs`
    - `tests/blackbox/events_push_panel_stop.rs`
  - 这一步先不做什么：不新增超出 `FP-017` ～ `FP-025` 范围的功能。
  - 怎么算完成：
    1. 全量黑盒测试 100% 通过；
    2. 实测 `worker` 镜像 `~80 MB`（优于 `110–140 MB` 预算上限）、业务进程空载 RSS `< 40 MB`、企业模式内嵌 PG17 进程数为 `0`、`SIGTERM` 零脏停。
  - 怎么验证：
    - 运行黑盒套件与容器压测脚本（`scripts/docker-smoke.sh`）并核对输出指标
  - 对应需求：`requirements.md` 全部需求与非功能需求 1–3
  - 对应设计：`design.md` §7.3、§7.4

### 最终检查

- [x] 4.2 Spec 004 最终检查点
  - 状态：DONE
  - 这一步到底做什么：逐项核对 `FP-017` ～ `FP-025` 的需求、设计、代码、测试与对账状态，确认零遗漏并完成第 2 轮独立复核 `Go` 后放行 `Spec 005` / `Spec 006` 联调（实测镜像体积 `~80 MB`，优于 `110–140 MB` 预算上限）。
  - 做完你能看到什么：`FP-017` ～ `FP-025` 全部标记 `DONE`，风险与 Trait 对接项记录清晰。
  - 先依赖什么：4.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`、`docs/api-contracts.md`
  - 主要改哪里：回写本 `tasks.md` 与 `Spec 001/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. `cargo clippy`、`cargo deny check`、临时 PG17 集成测试与黑盒套件 100% 通过；
    2. `FP-017` ～ `FP-025` 全部可逐条追溯到实测验证证据；
    3. `PanelApprovalPorts` 等跨 Spec 接口契约无歧义，后续接手者可直接开发。
  - 怎么验证：
    - 按 `design.md` §7.4 验证映射表逐项核对
  - 对应需求：`requirements.md` 全部需求（`FP-017` ～ `FP-025`）
  - 对应设计：`design.md` 全文

---

## 阶段 5：2026-12-22 架构增量适配（BYO 沙箱健康适配 + `pi-model-bridge` 宿主 + 去旧 Hub 兼容）

- [x] 5.1 完成 `Spec 004` 2026-12-22 架构增量收口（基于已完成阶段 1～4 增量改造）
  - 状态：DONE
  - 这一步到底做什么：在不破坏已通过验收的阶段 1～4 主链路前提下，按 2026-12-22 决议完成 4 处精准增量改动：
    1. **清理旧 Hub 兼容**：在 `SpaceEnvResolver` 中移除 `OUTCOMEGO_*` 环境变量回退；在 `crates/botseat-server/src/auth/hub_proxy.rs` 中移除 `x-outcomego-hub-*` 头组与 `400 hub_proxy_headers_conflict` 分支，仅校验标准 `x-botseat-hub-*`；
    2. **健康探针按 `BOTSEAT_SANDBOX_PROVIDER` 自适应**：在 `crates/botseat-server/src/health.rs` 中，仅当 `BOTSEAT_SANDBOX_PROVIDER=docker` 时把本地 `computer:8790` 列为必需核心依赖；`none` 模式回报 `computer: disabled`、云沙箱/`local-vm` 回报 `computer: on_demand`，均保持整机 `200 ready`；
    3. **托管按需 `pi-model-bridge`（方案 B1）**：在 `docker/worker.Dockerfile` 预置轻量 Bun 运行时与 `/app/pi-model-bridge`（镜像预算更新为 `160–200 MB`），在 `botseat-daemon` / `botseat-worker-init` 中实现按需懒启动（Unix Socket `/run/botseat/pi-bridge.sock`）、空闲自动回收与 `SIGTERM` 同步回收；企业空间下严禁拉起 `pi-model-bridge`（0 进程、0 内存）；
    4. **预留大脑与 ACP 代理挂载点**：在 `botseat-daemon` 中预留 `LlmGateway` / `SandboxDriver` 注入点与 `/api/internal/acp-model-proxy/*` 内部受保护路由骨架（具体推理与沙箱驱动由 `Spec 007` / `Spec 008` 填充）。
  - 做完你能看到什么：`worker` 单容器可在 `BOTSEAT_SANDBOX_PROVIDER=none` 下独立返回 `200 ready`，企业空间 0 启动 `pi-model-bridge` 且仅走纯新代 `x-botseat-hub-*` 协议，为 `Spec 007/008` 迁回大脑做好无缝衔接。
  - 先依赖什么：4.2（已完成）
  - 开始前先看：
    - `docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md` §2、§3.2
    - 本 Spec `README.md` 顶部变更记录、`requirements.md` 需求 2/3 与 `design.md` §2.3.1/§2.3.2
  - 主要改哪里：
    - `crates/botseat-core/src/space.rs`
    - `crates/botseat-server/src/auth/hub_proxy.rs`
    - `crates/botseat-server/src/health.rs`
    - `crates/botseat-daemon/src/{main.rs,bin/worker_init.rs}`
    - `docker/worker.Dockerfile`
  - 这一步先不做什么：不在本任务实现具体云沙箱驱动或 `pi-ai` 协议细节（归属 `Spec 007` / `Spec 008`）。
  - 怎么算完成：
    1. `BOTSEAT_SANDBOX_PROVIDER=none` 单容器启动下 `/api/v0/health` 返回 `200 ready`（`computer.status = "disabled"`）；
    2. `x-outcomego-hub-*` 与 `OUTCOMEGO_*` 代码与用例清理完毕，标准 `x-botseat-hub-*` 验签回归全绿；
    3. 企业模式断言 `pi-model-bridge` 进程数为 `0`；个人模式 `SIGTERM` 停机无孤儿进程与 PG 脏停。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test auth_integration --test health_bootstrap_integration`
    - `scripts/docker-smoke.sh`（增加 `--sandbox=none` 单容器与企业模式断言）
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、非功能需求 1
  - 对应设计：`design.md` §2.3.1、§2.3.2、§3.3.2
