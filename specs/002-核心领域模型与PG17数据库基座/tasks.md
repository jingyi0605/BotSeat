# 任务清单 - 核心领域模型、PG17 精简库与数据迁移（人话版）

状态：Ready for Review

## 状态说明

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：Workspace 骨架与质量门禁

- [x] 1.1 初始化 Rust Cargo Workspace、`deny.toml` 与临时 PG17 测试脚本
  - 状态：DONE
  - 这一步到底做什么：创建根 `Cargo.toml`（注册 8 个核心 crate 占位）、`rust-toolchain.toml`、`deny.toml` 许可安全策略，以及启动一次性 `postgres:17-alpine` 容器跑测试的 `scripts/test-db.sh`。
  - 做完你能看到什么：一键跑通 `cargo check --workspace`、`cargo clippy`、`cargo deny check` 和自动建库/删库的临时 PG 测试脚本。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 1、`design.md` §1.3、§2.1
  - 主要改哪里：`Cargo.toml`、`deny.toml`、`rust-toolchain.toml`、`scripts/test-db.sh`、`.github/workflows/ci.yml`
  - 这一步先不做什么：不写业务表 SQL 和 HTTP 路由。
  - 怎么算完成：1. 8 个 crate 依赖单向无环且 `botseat-core` 零 IO 依赖；2. `cargo clippy` 与 `cargo deny check` 零报错。
  - 怎么验证：执行 `cargo check --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
  - 对应需求：`requirements.md` 需求 1（`FP-001`）
  - 对应设计：`design.md` §1.3、§2.1

---

## 阶段 2：`botseat-core` 纯领域模型与状态机

- [x] 2.1 定义全量共享领域模型、枚举、错误码与空间安全守卫
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-core` 实现全仓共享的领域实体结构体、枚举、统一 `ApiErrorEnvelope` 以及 `SpacePolicyGuard` / `OwnershipGuard` 规则函数。
  - 做完你能看到什么：所有后续 crate 直接引入 `botseat-core` 就能拿到一致的类型和企业/个人隔离规则。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 2、`design.md` §2.2、§3.1、§3.2.1、§5
  - 主要改哪里：`crates/botseat-core/src/{error.rs,enums.rs,space.rs,models/**}`
  - 这一步先不做什么：不引入 `tokio` 或数据库依赖。
  - 怎么算完成：1. 错误码和空间隔离守卫单测全绿；2. `cargo tree -p botseat-core` 零异步/网络/DB 依赖。
  - 怎么验证：执行 `cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 2（`FP-002`）
  - 对应设计：`design.md` §2.2、§3.1、§3.2.1、§5

- [x] 2.2 实现 4 大核心纯函数状态机与 `proptest` 属性测试
  - 状态：DONE
  - 这一步到底做什么：实现 Outcome 合同与验收、Decision 卡片、控屏代次与 Bot 交接 4 套核心纯函数状态机及对应随机属性测试，其余状态转移与边界使用常规单测覆盖。
  - 做完你能看到什么：随机事件轰炸下，核心状态不变量（单控制者、禁非所有者验收、终态不可回退）稳稳守住，且不过度堆砌冗余属性测试。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 2、`design.md` §4.2、§6、§7.1
  - 主要改哪里：`crates/botseat-core/src/fsm/**`、`crates/botseat-core/tests/fsm_proptest.rs`
  - 这一步先不做什么：不做数据库持久化。
  - 怎么算完成：1. 4 大核心状态机正常/异常分支覆盖率 ≥ 90% 且 `proptest` 零反例；2. 其余模块常规单测全绿。
  - 怎么验证：执行 `cargo test -p botseat-core --all-targets`
  - 对应需求：`requirements.md` 需求 2（`FP-002`）
  - 对应设计：`design.md` §4.2、§7.1

---

## 阶段 3：`botseat-db` 83 张 PG17 表、队列与归档迁移

- [x] 3.1 编写 83 张 PG17 原生迁移 SQL 与 8 大数据域强类型仓储
  - 状态：DONE
  - 这一步到底做什么：严格按照 `docs/schema-and-migration.md` 编写 `crates/botseat-db/migrations/0001_init.sql`（精确 83 张独立物理表）与 8 个领域仓储模块，并加上旧 Prisma 标志表 Fail-Closed 防误认与测试库守卫。
  - 做完你能看到什么：连上空 PG17 容器不到 2 秒建完精确 83 张表与全部索引，重复运行完全幂等，企业非 UUID 身份与 `(bot_id, scope)` 并行租约原生落库。
  - 先依赖什么：2.2
  - 开始前先看：`requirements.md` 需求 3、非功能需求 1、`design.md` §4.1、`docs/schema-and-migration.md`
  - 主要改哪里：`crates/botseat-db/migrations/**`、`crates/botseat-db/src/{pool.rs,repos/**}`
  - 这一步先不做什么：不写具体业务编排逻辑。
  - 怎么算完成：1. 临时 PG17 系统目录精确等于 83 张表且建表 `< 2 s`、重复迁移幂等；2. 非 UUID 企业身份与 `(bot_id, scope)` 并发租约集成测试全绿。
  - 怎么验证：执行 `bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 3（`FP-003`）、非功能需求 1、2
  - 对应设计：`design.md` §4.1、`docs/schema-and-migration.md`

- [x] 3.2 实现 PG 原生 `job_queue`、提交有序 `events`、幂等表与 `Portable Archive v1`
  - 状态：DONE
  - 这一步到底做什么：实现带 `lease_token` 防晚到覆盖与死信的 `SKIP LOCKED` 队列、事务尾部串行取号 `events`、`(scope, key)` 幂等表、`scrypt` 旧密码验证升级，以及覆盖 119 模型→83 表且含逐文件 JSONL 摘要与密钥重加密的 `Portable Archive v1`。
  - 做完你能看到什么：8 个并发 Worker 抢 1,000 个任务零重复、并发反序提交事件零漏读，模拟旧版 119 模型样本可一键无损迁入新 83 表并校验业务查询一致。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md` 需求 4、需求 5、非功能需求 1、2、`design.md` §2.3、§3.2.2、§3.3、§6
  - 主要改哪里：`crates/botseat-db/src/{queue.rs,events.rs,idempotency.rs,archive/**}`
  - 这一步先不做什么：不写 CLI 子命令外壳（留给 `Spec 003` 调用）。
  - 怎么算完成：1. 并发抢占（1,000 作业 `< 3 s`）、旧执行者晚到拦截与并发反序提交测试全绿；2. 119 模型样本导出→导入（含换密钥重加密与 `scrypt` 升级）业务查询 100% 一致。
  - 怎么验证：执行 `bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 4（`FP-004`/`005`）、需求 5（`FP-006`）、非功能需求 1、2
  - 对应设计：`design.md` §2.3、§3.3、§6.1、§6.2

### 最终检查

- [x] 3.3 Spec 002 最终验收检查点
  - 状态：DONE
  - 这一步到底做什么：全量运行 `Spec 002` 门禁，确保底座无漏洞后放行第一波其余任务与第二波服务端开发。
  - 做完你能看到什么：`FP-001` ～ `FP-006` 全部回填 `DONE`，83 表精确计数与非功能需求 1–3 全部实测通过，测试总耗时 `< 30 s`。
  - 先依赖什么：3.2
  - 开始前先看：`requirements.md`、`design.md`、`docs/schema-and-migration.md`
  - 主要改哪里：回写本 `tasks.md` 与 `Spec 001/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不提前写服务端接口。
  - 怎么算完成：1. `cargo test --workspace` + `scripts/test-db.sh` + `cargo deny check` 100% 通过；2. 119→83 迁移端到端业务查询验证通过。
  - 怎么验证：运行 CI 全量基座检查命令
  - 对应需求：`requirements.md` 需求 1–5、非功能需求 1–3（`FP-001` ～ `FP-006`）
  - 对应设计：`design.md` 全文

---

## 后续技术债（第 3 轮定向终审 `Conditional Go` 经用户裁决放行登记）

以下 3 项 P1 问题均不涉及修改 `0001_init.sql` 的 83 张表结构，经用户裁决同意记录为后续技术债并放行 `Spec 002`：

1. **TD-002-1（旧库例行任务软删/暂停状态与部分扩展列折叠）**：`crates/botseat-db/src/archive/legacy_v1.rs` 中旧库 `Routine.deletedAt` / `pausedAt` 及约 10 张直映射表的非物理扩展列需补齐过滤/折叠（如跳过已软删例行任务、`pausedAt` 映射为 `enabled = false`、其余扩展列折叠进 JSONB 并在 `docs/schema-and-migration.md` 精确登记）。
2. **TD-002-2（多行设置表集合折叠）**：`ComputerDisplaySettings`、`BrowserNetworkSettings`、`ComputerNetworkPolicy`、`UserLocation`、`LibraryPreferences` 在真实旧库中按电脑或所有者多行存储，需改为集合折叠保留全部行而非仅取首行。
3. **TD-002-3（真实旧库 54 个迁移 SQL 全量种子验证）**：`crates/botseat-db/tests/pg17_integration.rs` 需扩充其余 62 张旧表种子数据并直接按序执行真实 54 个 `migration.sql` 做全表逐字段对拍。
