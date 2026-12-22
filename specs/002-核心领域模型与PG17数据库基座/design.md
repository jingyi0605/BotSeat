# 设计文档 - 核心领域模型、PG17 精简库与数据迁移

状态：Ready for Review

## 1. 概述

### 1.1 目标

- 建立严格单向的 Rust Workspace 骨架与零 IO 纯领域核心 `crates/botseat-core`；
- 在 `crates/botseat-db` 中以 **83 张高内聚独立物理 PG17 表**（精确单一事实源见 [docs/schema-and-migration.md](docs/schema-and-migration.md)）无损承载原 119 个模型的全部业务语义与唯一约束；
- 用 PG17 原生 `job_queue`（`SKIP LOCKED` + `lease_token`）与严格提交有序的 `events`（事务尾部串行取号 + `LISTEN/NOTIFY`）替代外部队列组件；
- 设计 `Portable Archive v1` 标准格式（含逐文件 JSONL 摘要、随迁卷清单与密钥重加密），统一承接旧版迁入、日常备份与跨代离职交接。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-001`）、需求 2（`FP-002`）、需求 3（`FP-003`）、需求 4（`FP-004`、`FP-005`）、需求 5（`FP-006`）
- `requirements.md` 非功能需求 1–3

### 1.3 技术约束

- Rust Edition 2024（MSRV `1.86+`）
- `botseat-core` 仅允许纯计算依赖：`serde`、`serde_json`、`uuid`（v7）、`chrono`、`thiserror`、`schemars`、`sha2`
- `botseat-db` 使用 `sqlx`（`postgres`, `runtime-tokio`, `tls-rustls`, `migrate`, `uuid`, `chrono`, `json`），开启离线编译校验（`.sqlx/`）
- 测试库约束：严禁连接非本机或开发调试库，统一由 `scripts/test-db.sh` 启停一次性 `postgres:17-alpine` 容器

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Core["crates/botseat-core (零 IO)\n├── ids & errors\n├── enums & space_policy\n├── models (User/Bot/Channel/Outcome/Plugin/Enterprise)\n└── state_machines (Outcome/Decision/Relay/ControlLease)"]
    Db["crates/botseat-db (sqlx + PG17)\n├── migrations/ (0001_init.sql = 精确83表)\n├── repos/ (8大领域强类型仓储)\n├── queue.rs (SKIP LOCKED + lease_token 队列)\n├── events.rs (事务提交有序发号 + LISTEN/NOTIFY)\n└── archive/ (Portable Archive v1 导入/导出/重加密)"]
    PG[(PostgreSQL 17)]

    Db --> Core
    Db --> PG
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat_core::error` | 统一错误枚举、HTTP 状态码映射、脱敏错误载荷 | 内部/校验/冲突错误 | `ApiErrorEnvelope` |
| `botseat_core::space` | 个人/企业空间守卫、模型权限判定、离职交接可见性过滤 | `SpaceContext` + 操作请求 | 允许或确定性 `403` 错误 |
| `botseat_core::fsm` | Outcome 合同/验收、Decision、ChannelRound、ControlLease 纯状态机 | 当前状态 + 领域事件 | 下一状态 + 待发射领域事件 |
| `botseat_db::migrate` | 启动期幂等执行内置 PG17 迁移并校验 Schema 版本 | `PgPool` | 迁移就绪状态 |
| `botseat_db::queue` | 入队、延迟调度、并发抢占、心跳续租、失败退避与死信转移 | `EnqueueJob` / `WorkerId` | `ClaimedJob` / 状态回写 |
| `botseat_db::events` | 追加全局有序事件、触发 `NOTIFY`、按游标读窗口与断层判定 | `NewEvent` / `after_seq` | `EventWindow`（事件列表或 `CursorGap`） |
| `botseat_db::archive` | 导出/校验/事务导入 `Portable Archive v1`（含旧 119 表适配器） | 源库连接或归档目录 | 校验报告与完整性摘要 |

### 2.3 关键流程

#### 2.3.1 PG 原生作业抢占与超时回收

1. 生产者写入 `job_queue`（`queue_name` 统一采用 `bot-wake`/`bot-provision`/`transcript-project`/`automation`/`outcome`/`push`/`maintenance`/`enterprise-collab`），并通过 `NOTIFY botseat_jobs` 通知活跃 Worker。
2. Worker 执行原子认领 SQL：先将 `status = 'running' AND lease_expires_at < now() AND attempts >= max_attempts` 的超限僵尸作业转为 `dead_letter`；再筛选 `status = 'queued' AND run_at <= now()` 或 `status = 'running' AND lease_expires_at < now() AND attempts < max_attempts`，按 `priority DESC, run_at ASC` 排序，`FOR UPDATE SKIP LOCKED LIMIT $batch`，生成全新 `lease_token = uuid_v7()`，原子更新 `status = 'running'`、`locked_by`、`lease_token`、`lease_expires_at`、`attempts + 1`。
3. 所有续租、完成、失败写回必须带条件 `WHERE id = $1 AND lease_token = $2`（受影响行数为 0 说明租约已失效，旧执行者不得覆盖新结果）；失败且 `attempts < max_attempts` 按指数退避写回 `queued`，否则转 `dead_letter`。

#### 2.3.2 严格提交有序的事件发号与 `snapshot.required` 断层检测

1. 写入 `events` 时禁止直接依赖 `BIGSERIAL` 在事务中途预取序号；改为在业务事务尾部提交前获取事务级全局锁 `pg_advisory_xact_lock(742300, 1)`，执行 `SELECT COALESCE(MAX(sequence), 0) + 1 FROM events` 插入新事件并立即提交（锁定耗时亚毫秒级），从而保证对外可见的 `sequence` 严格按事务提交顺序递增，杜绝并发反序提交导致的永久漏读。
2. `GET /api/v0/client-bootstrap` 在同一数据库只读快照事务中同时读取业务视图与 `current_event_sequence` 高水位返回给客户端；客户端安装快照后从该高水位开始拉取增量事件。
3. 读窗口查询传入 `after = seq`：若 `seq > max_seq` 或 `min_seq > 1 && seq < min_seq - 1`，返回 `EventWindow::CursorGap`，上层发射 `topic = "snapshot.required"`。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5

- `SpacePolicyGuard`：校验企业空间禁止自定义模型、禁止绕过 Hub 策略、离职交接屏蔽 `personal_private` 记忆与前任私聊。
- `OutcomeFsm` / `DecisionFsm` / `ControlLeaseFsm` / `ChannelRoundFsm`：纯函数状态转移器，直接支持 `proptest` 随机序列不变量验证。
- `PgPoolFactory`：构建连接池，测试模式下强制校验 host 属于 `127.0.0.1` / `localhost` 且库名含 `test` 前缀。

### 3.2 数据结构

覆盖需求：2、3、4、5（完整 **83 张**物理表字段定义见 [docs/schema-and-migration.md](docs/schema-and-migration.md)）

#### 3.2.1 `ApiErrorEnvelope`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `error.code` | `String` | 是 | 稳定机器错误码 | `snake_case` |
| `error.message` | `String` | 是 | 面向用户的可读提示 | 非空，不含密钥 |
| `error.retryable` | `bool` | 是 | 客户端/调用方是否可重试 | 显式布尔 |
| `error.details` | `Option<Value>` | 否 | 结构化字段校验或实体上下文 | 脱敏 JSON |

#### 3.2.2 `JobRecord`（`job_queue` 表核心字段）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `UUID` | 是 | 作业主键（UUID v7） | PK |
| `queue_name` | `TEXT` | 是 | 队列分类（`bot-wake`/`bot-provision`/`transcript-project`/`automation`/`outcome`/`push`/`maintenance`/`enterprise-collab`） | 建组合索引 |
| `dedupe_key` | `TEXT` | 否 | 幂等去重键 | 部分唯一索引（活跃态唯一） |
| `status` | `TEXT` | 是 | `queued`/`running`/`completed`/`dead_letter`/`cancelled` | `CHECK` 约束 |
| `priority` | `INT` | 是 | 调度优先级（默认 `0`） | 数值大优先 |
| `payload` | `JSONB` | 是 | 作业参数载荷 | 非空 |
| `run_at` | `TIMESTAMPTZ` | 是 | 最早可执行时间 | 默认 `now()` |
| `attempts` / `max_attempts` | `INT` | 是 | 已尝试次数与上限 | 默认 `0 / 5` |
| `lease_token` / `locked_by` / `lease_expires_at` | `UUID` / `TEXT` / `TIMESTAMPTZ` | 否 | 单次认领防晚到覆盖令牌、持锁 Worker 与租约过期时间 | 所有状态更新强校验 `lease_token` |

### 3.3 接口契约

覆盖需求：2、4、5

#### 3.3.1 `JobQueueRepo::claim_batch`

- 类型：`Rust Async Trait`
- 标识：`async fn claim_batch(&self, queues: &[&str], worker_id: &str, lease_secs: i64, limit: i64) -> Result<Vec<JobRecord>, DbError>`
- 校验：`limit` 裁剪在 `1..=64`，`lease_secs >= 10`
- 错误：`DbError::Connection`（`retryable = true`）

#### 3.3.2 `PortableArchive::import_into`

- 类型：`Rust Async Function`
- 标识：`async fn import_into(pool: &PgPool, archive_dir: &Path, asset_root: &Path) -> Result<ImportSummary, ArchiveError>`
- 校验：校验 `manifest.json` 版本号、逐文件校验 SHA-256、整批单事务写入并在提交前核对每张表计数与外键
- 错误：`ArchiveError::ChecksumMismatch`、`ArchiveError::UnsupportedVersion`、`ArchiveError::RecordCountMismatch`

## 4. 数据与状态模型

### 4.1 8 大数据域唯一事实源引用

为消除多处重复维护表清单导致的漂移，全部 **83 张独立物理 PG17 表**的编号、字段、主键、唯一约束、索引及 119 个历史模型的完整映射表**统一仅在 [docs/schema-and-migration.md](docs/schema-and-migration.md) 中维护**，按 8 大数据域分布为：域 1（6 张）+ 域 2（8 张）+ 域 3（10 张）+ 域 4（12 张）+ 域 5（15 张）+ 域 6（7 张）+ 域 7（13 张）+ 域 8（12 张）= **精确 83 张**。

### 4.2 状态流转说明

- Outcome 合同/验收与 Decision 卡片状态机见 `Spec 006`；
- 虚拟电脑屏幕控制权状态机统一以 `Spec 007`（§4.2）为单一权威定义，本文档不再重复维护第二套表述，错误码统一复用 `stale_control_generation`；
- Bot 并行运行租约按 `(bot_id, scope)` 区分 `foreground`、`outcome:<id>`、`outcome-thread:<id>`、`automation:<id>`，允许同一 Bot 在不同作用域合法并行。

## 5. 错误处理

### 5.1 错误类型

- `CoreError::Validation`（400）、`CoreError::Unauthorized`（401）、`CoreError::Forbidden`（403）、`CoreError::NotFound`（404）、`CoreError::Conflict`（409）、`CoreError::Unavailable`（503）。

### 5.2 错误响应格式

```json
{
  "error": {
    "code": "stale_control_generation",
    "message": "Screen control lease has been transferred to a newer session",
    "retryable": false,
    "details": {
      "expectedGeneration": 4,
      "currentGeneration": 5
    }
  }
}
```

### 5.3 处理策略

1. `sqlx` 唯一键冲突（`23505`）在仓储层统一转为语义化 `Conflict` 错误，绝不把底层 SQL 报错透传给客户端。
2. 迁移或归档导入错误均触发事务回滚并输出结构化诊断定位。

## 6. 正确性属性

### 6.1 属性 1：作业并发认领互斥性

*对于任何* N 个并发 Worker 与 M 条待执行作业，`claim_batch` 返回的作业 ID 集合两两交集必为空，且在单次租约窗口内无作业被重复执行。

**验证需求：** 需求 4

### 6.2 属性 2：全量旧表迁移无损性

*对于任何* 合法的旧版 119 模型导出归档，导入新 83 张 PG17 表后，业务查询结果、外键完整性、消息排序序号与全部 JSONL/附件 SHA-256 摘要必须 100% 匹配。

**验证需求：** 需求 3、需求 5

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：全部 5 大状态机的正常路径、非法转移与 `proptest` 随机序列属性测试；错误码映射单测。

### 7.2 集成测试

- 一次性临时 PG17 容器测试（`scripts/test-db.sh`）：83 表建表计数断言与幂等重跑、8 并发 Worker 抢占 1,000 作业压测、旧执行者晚到覆盖拦截与超限死信、并发反序提交事件不漏读、`(bot_id, scope)` 同 Bot 多作用域并行、非 UUID 企业身份落库、`scrypt` 旧密码验证升级，以及样本 `Portable Archive v1` 完整导出→导入与换密钥重加密校验。

### 7.3 端到端测试

- 构造包含真实历史 119 表结构的临时源 PG 库，灌入多 Bot/群聊/Outcome/决策/资料/例行任务与附件，执行 `export` → `import` 端到端核对。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1（`FP-001`） | §1.3、§2.1 | `cargo tree` 零 IO 校验 + `cargo clippy` + `cargo deny check` |
| 需求 2（`FP-002`） | §2.2、§3.1、§4.2、§5 | `cargo test -p botseat-core` + `proptest` |
| 需求 3（`FP-003`） | §4.1、`docs/schema-and-migration.md` | `scripts/test-db.sh` 迁移幂等与全表核对 |
| 需求 4（`FP-004`/`005`） | §2.3.1、§2.3.2、§6.1 | 并发队列压测 + 游标断层集成测试 |
| 需求 5（`FP-006`） | §3.3.2、§6.2 | 119 模型→83 表 `Portable Archive v1` 端到端业务查询对拍与重加密测试 |

## 8. 风险与待确认项

### 8.1 风险

- `system_settings` 按命名空间聚合原 15+ 张配置表后，各模块必须通过 `botseat-core` 强类型结构体编解码 `JSONB`，避免弱类型键名拼写错误。

### 8.2 待确认项

- 编码启动前由自动化脚本对 `0001_init.sql` 做 83 表计数与源模型 119 项逐列核对，确认无漏列后冻结为 M1 施工输入。
