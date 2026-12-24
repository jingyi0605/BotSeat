# 任务清单 - 机器人做梦与记忆巩固（人话版）

状态：Completed

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每做完一个任务立即更新这里。

---

## 阶段 1：数据与后端做梦链路

- [x] 1.1 迁移与模型
  - 状态：DONE
  - 这一步到底做什么：给 `memory_curations` 加控制方式、素材游标、待审阅三列，并让模型与全部查询带上它们。
  - 做完你能看到什么：迁移后表数量仍为 84，`MemoryCuration` 能读写新字段。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 1、需求 3、非功能需求 3；`design.md` §3.1
  - 主要改哪里：`crates/botseat-db/migrations/0007_memory_dreaming.sql`、`crates/botseat-core/src/models/bot.rs`、`crates/botseat-db/src/repos/spec005_memory.rs`
  - 这一步先不做什么：不新增表。
  - 怎么算完成：迁移可重复执行于临时库；`cargo check` 通过。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-db --test pg17_integration`
  - 对应需求：需求 1 / 验收 1.5，需求 3 / 验收 3.5，非功能需求 3
  - 对应设计：§3.1

- [x] 1.2 素材采集与资格判断
  - 状态：DONE
  - 这一步到底做什么：在记忆仓储中实现 `check_dream_eligibility`、`load_dream_material`、`record_dream_outcome`。
  - 做完你能看到什么：可以按游标取到分组、截断后的对话素材，并得到跳过原因。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1；`design.md` §3.2、§3.3
  - 主要改哪里：`crates/botseat-db/src/repos/spec005_memory.rs`
  - 这一步先不做什么：不改执行器。
  - 怎么算完成：零记忆有素材可做梦；无素材无变更跳过；待审阅跳过。
  - 怎么验证：Worker 集成测试（任务 1.3）
  - 对应需求：需求 1 / 验收 1.1～1.5
  - 对应设计：§3.2、§3.3

- [x] 1.3 做梦调度与执行器
  - 状态：DONE
  - 这一步到底做什么：调度器改用新资格判断并推进游标；执行器采集素材、使用四阶段提示词，按控制方式执行或记录修改，产出梦境日志。
  - 做完你能看到什么：一次做梦后 `runs.result_summary.dream` 有完整日志；审阅模式不改记忆。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 1、2、3；`design.md` §2.3.1、§3.4
  - 主要改哪里：`crates/botseat-worker/src/spec005/curation.rs`、`executor.rs`、`daemon_executor.rs`、`crates/botseat-worker/tests/spec005_worker_integration.rs`
  - 这一步先不做什么：不做 HTTP 审阅接口。
  - 怎么算完成：Worker 测试覆盖零记忆做梦、无素材跳过、待审阅跳过、游标推进、审阅模式只记录提案。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`；`bash scripts/test-db.sh -p botseat-worker --lib curation`
  - 对应需求：需求 1、需求 2、需求 3 / 验收 3.1、3.2
  - 对应设计：§2.3.1、§3.4

- [x] 1.4 做梦接口与审阅
  - 状态：DONE
  - 这一步到底做什么：新增梦境列表、详情、审阅接口；做梦配置接口追加字段；手动触发改用新资格判断。
  - 做完你能看到什么：可通过 HTTP 查看梦境日志、采纳或放弃提案。
  - 先依赖什么：1.3
  - 开始前先看：`requirements.md` 需求 3、需求 4；`design.md` §2.3.2、§3.5
  - 主要改哪里：`crates/botseat-server/src/spec005/bots.rs`、`crates/botseat-server/src/spec005/mod.rs`、`crates/botseat-db/src/repos/spec005_memory.rs`
  - 这一步先不做什么：不改前端。
  - 怎么算完成：重复审阅返回 409；部分采纳只执行选中项；放弃不改记忆。
  - 怎么验证：黑盒 E2E（任务 3.1）
  - 对应需求：需求 3 / 验收 3.3～3.5，需求 4
  - 对应设计：§2.3.2、§3.5

### 阶段检查

- [x] 1.5 后端阶段检查
  - 状态：DONE
  - 这一步到底做什么：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与相关测试全部通过。
  - 先依赖什么：1.1～1.4
  - 怎么验证：上述命令
  - 对应需求：全部后端需求
  - 对应设计：§3

---

## 阶段 2：前端做梦卡片与梦境日志

- [x] 2.1 类型、API 客户端、演示模式与词典
  - 状态：DONE
  - 这一步到底做什么：补齐 `BotDream` 等类型、三个新接口、`applyMode` 更新、演示适配器与中英文词条。
  - 先依赖什么：1.4
  - 开始前先看：`design.md` §4
  - 主要改哪里：`apps/desktop/src/lib/types.ts`、`api-client.ts`、`demo-adapter.ts`、`apps/desktop/src/i18n/zh-CN.ts`、`en-US.ts`
  - 怎么算完成：`npm run typecheck` 通过；中英文键对称。
  - 对应需求：需求 5 / 验收 5.5、5.6
  - 对应设计：§4

- [x] 2.2 做梦卡片
  - 状态：DONE
  - 这一步到底做什么：用 `DreamCard` 替换 `MemoryCurationCard`，支持开关、入梦时间、控制方式、立即做梦、状态与待审阅提示。
  - 先依赖什么：2.1
  - 主要改哪里：`apps/desktop/src/features/memory/DreamCard.tsx`、`BotMemoryModal.tsx`
  - 怎么算完成：组件测试覆盖切换控制方式与待审阅跳转。
  - 对应需求：需求 5 / 验收 5.1、5.2
  - 对应设计：§4

- [x] 2.3 梦境日志
  - 状态：DONE
  - 这一步到底做什么：实现 `DreamJournal` 列表与详情、审阅采纳/放弃、撤销整场梦、记忆快照二级入口与旧服务端降级。
  - 先依赖什么：2.1
  - 主要改哪里：`apps/desktop/src/features/memory/DreamJournal.tsx`、`BotMemoryModal.tsx`、`apps/desktop/src/test/inspector-settings-and-memory.test.tsx`
  - 怎么算完成：组件测试覆盖列表、详情、部分采纳、放弃、撤销、降级。
  - 对应需求：需求 5 / 验收 5.3～5.5
  - 对应设计：§4

---

## 阶段 3：验证与复核

- [x] 3.1 真实链路端到端验收
  - 状态：DONE
  - 这一步到底做什么：真实 `botseat-daemon` + 临时 PG17 + 模拟 OpenAI 兼容模型，跑通自动做梦、审阅做梦（部分采纳、放弃）、撤销整场梦全链路，并记录到 `docs/` 验收记录。
  - 先依赖什么：1.5
  - 主要改哪里：`tests/blackbox/spec005_2_dreaming_e2e.rs`、`crates/botseat-daemon/Cargo.toml`、`docs/20261224-实机业务验收记录.md`
  - 怎么验证：`bash scripts/test-db.sh -p botseat-daemon --test spec005_2_dreaming_e2e`
  - 对应需求：需求 1～4
  - 对应设计：§5

- [x] 3.2 前端测试与构建
  - 状态：DONE
  - 先依赖什么：2.2、2.3
  - 怎么验证：`cd apps/desktop && npm run typecheck && npx vitest run src/test/inspector-settings-and-memory.test.tsx src/test/memory-core.test.ts && npm run build`
  - 对应需求：需求 5
  - 对应设计：§5

- [x] 3.3 独立 Agent 复核
  - 状态：DONE
  - 这一步到底做什么：委派独立 Agent 复核本 Spec 实现（最多 2 轮复核与整改），结论记录到 `docs/` 复核报告。
  - 先依赖什么：3.1、3.2
  - 复核结论：第 1 轮发现 3 个 P1 + 4 个 P2，整改并回归验证后第 2 轮复核结论 **PASS**，详见 `docs/20261224-独立复核报告.md`。
  - 对应需求：全部
  - 对应设计：全部
