# 需求文档 - 核心领域模型、PG17 精简库与数据迁移

状态：Ready for Review

## 简介

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 的 `FP-001` ～ `FP-006`，解决现有数据库 119 张历史表分散冗余、命名大小写混杂、依赖 Node `pg-boss` 队列以及前后端类型定义重复的问题，为全新 Rust Workspace 建立纯领域核心库 `botseat-core` 与原生 PostgreSQL 17 异步存储层 `botseat-db`。

## 术语表

- **System**：BotSeat Rust 核心基座（`crates/botseat-core` 与 `crates/botseat-db`）。
- **零 IO 领域核心**：不引入任何网络、文件、数据库或异步运行时依赖的纯 Rust crate，可被服务端、CLI、虚拟电脑及 Flutter 移动端（经 `UniFFI` / `flutter_rust_bridge`）共同复用。
- **PG 原生队列（`job_queue`）**：基于 PostgreSQL 17 `SELECT ... FOR UPDATE SKIP LOCKED` 实现的持久异步任务表，取代外部脚本队列引擎。
- **Portable Archive v1**：由 `manifest.json`、按实体拆分的规范化 `*.jsonl` 文件以及 SHA-256 内容寻址附件目录组成的便携式迁移与备份归档包。

## 范围说明

### In Scope

- `FP-001`：8 大 Crate Cargo Workspace 骨架、`rust-toolchain.toml`、`deny.toml` 依赖质量门禁与临时 PG17 容器测试脚本 `scripts/test-db.sh`；
- `FP-002`：`botseat-core` 全部共享领域枚举、DTO、统一错误结构与 5 大纯函数状态机（Outcome 合同/验收、Decision 卡片、ChannelRound 接力、ControlHandoff 屏幕租约、SpaceMode 空间策略）；
- `FP-003`：`botseat-db` 8 大数据域 **83 张独立物理 PG17 表**迁移脚本（`sqlx::migrate!`）、主键/外键/唯一约束/索引规范与强类型仓储接口；
- `FP-004`：PG17 原生 `job_queue`（并发抢占、`lease_token` 防晚到覆盖、延迟定时、死信重试）、`(bot_id, scope)` 并行租约与严格提交有序的 `events` 游标表 + `LISTEN/NOTIFY` 唤醒机制；
- `FP-005`：`(scope, key)` 复合主键 `idempotency_keys` 请求幂等表与 `run_side_effects` 高副作用外部动作防重放记录；
- `FP-006`：`Portable Archive v1` 规范、旧版 119 模型 → 新版 83 表无损导入导出、旧密码 `scrypt → Argon2id` 兼容升级、随迁卷清单与密钥重加密机制。

### Out of Scope

- HTTP 路由、WebSocket 代理与鉴权中间件（归属 `Spec 004`）；
- 具体 LLM、语音、插件连接器与虚拟电脑工具实现（归属 `Spec 007` ～ `Spec 010`）；
- 移动端 UI 与桌面端界面（归属 `Spec 012` ～ `Spec 014`）。

## 需求

### 需求 1：Workspace 分层架构与依赖质量门禁（对应 `FP-001`）

**用户故事：** 作为项目架构师与维护者，我希望全仓建立严格单向的 Cargo Workspace 分层与自动化依赖检查，以便阻止循环依赖、隐性 IO 耦合与不合规第三方依赖混入。

#### 验收标准

1. WHEN 检查 Cargo 依赖树 THEN System SHALL 保证 `crates/botseat-core` 零依赖 `tokio`、`sqlx`、`axum`、`reqwest` 等任何 IO/运行时库。
2. WHEN 执行 Workspace 静态检查 THEN System SHALL 通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check licenses bans advisories`。
3. WHEN 运行数据库集成测试 THEN System SHALL 通过一次性临时 PostgreSQL 17 容器执行，测试启动前强校验目标连接串仅限本机临时测试实例，拒绝连接开发调试库。

### 需求 2：纯领域模型、错误契约与核心状态机（对应 `FP-002`）

**用户故事：** 作为全栈服务与客户端开发者，我希望所有业务状态转移、权限边界与错误码集中在 `botseat-core` 统一定义，以便服务端、Worker、Computer、CLI 与 Flutter 移动端保持 100% 语义一致。

#### 验收标准

1. WHEN 任意模块返回业务错误 THEN System SHALL 统一序列化为 `{ "error": { "code", "message", "retryable", "details" } }`，并映射确定的 HTTP 状态码。
2. WHEN 对 Outcome 合同修订、Decision 决策卡片、ChannelRound 接力、ControlHandoff 租约执行任意合法或非法转移 THEN System SHALL 由纯函数状态机精确返回下一状态或确定性 `DomainConflictError`。
3. WHEN 处于企业空间或执行离职交接校验 THEN System SHALL 由 `SpaceGuard` 与 `OwnershipGuard` 纯函数拒绝自定义模型配置、拒绝非所有者验收 Outcome、拒绝导出 `personal_private` 记忆。

### 需求 3：PostgreSQL 17 精简表结构与内置迁移（对应 `FP-003`）

**用户故事：** 作为后端与运维工程师，我希望数据库表结构规范简洁且随二进制自动演进，以便彻底摆脱 119 张历史表的维护包袱与独立迁移容器。

#### 验收标准

1. WHEN `worker` 启动连接空 PG17 库（个人内嵌库或企业外部库）THEN System SHALL 自动执行 `sqlx` 内置迁移创建全部 8 大数据域 **83 张独立物理表**（系统目录计数排除 `_sqlx_*` 严格等于 83）与索引，重复启动保持完全幂等；若检测到旧版 Prisma 标志表则立即 Fail-Closed 终止启动并引导迁移。
2. WHEN 检视全部 83 张表命名与主键类型 THEN System SHALL 全部采用 `snake_case` 表名与列名、`TIMESTAMPTZ` 时间戳、`JSONB` 扩展载荷；新业务实体默认使用 UUID v7，同时保留自然主键/复合主键/内容散列主键，并将 `users.id`、`sessions.id` 及全部 `owner*` 列统一为 `TEXT` 以无缝兼容企业 Hub 外部非 UUID 字符串身份。
3. WHEN 覆盖原 119 个历史模型业务语义 THEN System SHALL 在 `docs/schema-and-migration.md` 中对每一个源模型给出无语义失真的精确映射与唯一约束，并保留 `(bot_id, scope)` 并行租约与 `(scope, key)` 作用域幂等主键。

### 需求 4：原生 PG 作业队列、事件游标日志与防重放（对应 `FP-004`、`FP-005`）

**用户故事：** 作为后台调度与前端同步开发者，我希望无需额外消息中间件即可在 PG17 内实现高并发不重复作业消费、强有序实时事件唤醒和副作用防重放。

#### 验收标准

1. WHEN 多个 Worker 并发拉取 `job_queue` THEN System SHALL 基于 `FOR UPDATE SKIP LOCKED` 分配独立 `lease_token`，所有续租/完成/失败/回收均校验 `lease_token` 防旧执行者晚到覆盖；租约过期且达到 `max_attempts` 时转入 `dead_letter`。
2. WHEN 任意业务写入 `events` 表 THEN System SHALL 通过事务尾部串行取号（`pg_advisory_xact_lock`）保证公开事件序号严格按事务提交顺序单调递增（彻底消除并发反序提交漏读）并触发 `NOTIFY botseat_events`；当查询游标小于当前最小留存序号或大于最大序号时，仓储层返回 `CursorGap` 触发 `snapshot.required`。
3. WHEN 重复提交相同 `(scope, key)` 幂等键或重复触发同一高副作用外部动作 THEN System SHALL 返回既定结果或拦截重复外部调用。

### 需求 5：`Portable Archive v1` 旧版无损迁移与备份（对应 `FP-006`）

**用户故事：** 作为现有 BotSeat 用户，我希望把老版本数据库与附件无损导入到全新 Rust 轻量化版本，以便平滑升级不丢历史记忆、对话、交付目标与文件。

#### 验收标准

1. WHEN 从旧版 119 模型库导出 `Portable Archive v1` THEN System SHALL 在一致性快照下生成 `manifest.json`（含逐文件 JSONL SHA-256 摘要、附件 SHA-256 摘要、工作区摘要与随迁卷清单），明确分层：数据库 + 附件资产 + `/workspace` 强制无损，凭据/浏览器卷随迁，运行时缓存与旧会话按重建/重登处理。
2. WHEN 向全新 Rust PG17 库导入 `Portable Archive v1` THEN System SHALL 按外键拓扑序写入 83 张新表，逐文件校验 JSONL 与附件 SHA-256、按需以 `--source-secret-stdin` 完成密文重加密，任一校验失败则整批事务回滚并报告精确原因；导入完成后重置全部序列高水位，旧密码保留 `scrypt` 验证兼容并于首次登录升级 `Argon2id`。
3. WHEN 校验导入结果 THEN System SHALL 通过迁移前后业务查询结果比对（而不仅是记录计数）验证 Bot 身份与记忆、频道消息顺序、Outcome 合同/证据/决策及资产哈希 100% 一致。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 对空 PG17 容器执行全量内置迁移 THEN System SHALL 在 `< 2 s` 内完成全部 83 张表与索引创建。
2. WHEN 8 并发 Worker 同时抢占 1,000 条 `job_queue` 作业 THEN System SHALL 在 `< 3 s` 内完成零重复认领与状态提交。

### 非功能需求 2：可靠性

1. WHEN 迁移或归档导入中途异常中断 THEN System SHALL 通过 PostgreSQL 事务原子回滚，不残留半初始化表或半导入脏数据。
2. WHEN 数据库连接闪断 THEN System SHALL 通过 `sqlx` 连接池健康探测自动重连并向上层返回 `retryable = true` 错误。

### 非功能需求 3：可维护性

1. WHEN 后续子 Spec 需要调整表结构 THEN System SHALL 只能以递增编号的新 SQL 迁移文件追加演进，严禁篡改已发布迁移。
2. WHEN 跨端共享类型（含未来 `Spec 014` Flutter 移动端）THEN System SHALL 保持 `botseat-core` 类型兼容 `serde` 与 FFI 导出边界。

## 成功定义

- `crates/botseat-core` 与 `crates/botseat-db` 完整通过编译、`clippy`、`cargo deny check`、4 大核心状态机（Outcome、Decision、控屏、交接）属性测试（分支覆盖率 ≥ 90%）以及临时 PG17 集成测试（系统目录精确 83 张表、并发乱序事件测试通过、总耗时 `< 30 s`）；
- `docs/schema-and-migration.md` 中 119 个源模型到 83 张新表的映射覆盖率达 100%，并完成模拟旧库样本的 `Portable Archive v1` 导出→导入业务查询一致性与旧密码 `scrypt` 升级校验。
