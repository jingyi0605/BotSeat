# 任务清单 - 任务执行器档案与全局工具停用

状态：DONE

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：核心契约与数据库基座

- [x] 1.1 在 `botseat-core` 实现 `TaskConfiguration`、`ExecutorProfile`、校验、企业守卫与工具停用匹配
  - 状态：DONE
  - 这一步到底做什么：新增 `task_config.rs`，定义 `TaskConfiguration` / `ExecutorProfile` JSON 契约、严格/宽松解析、工具标识符匹配、执行器档案解析与提示词渲染；在 `WorkspaceModelGuard` 增加企业读写守卫与脱敏函数；扩展 `FrozenToolPlan` 与 `Subagent` 可选字段；新增 `SETTINGS_TASKS_UPDATED` 事件主题。
  - 做完你能看到什么：`botseat-core` 单元测试覆盖所有合法/非法配置、企业隔离与工具匹配边界并全部通过。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 3、需求 4、需求 5
    - `design.md` §3.2、§3.3.3、§6.3
  - 主要改哪里：
    - `crates/botseat-core/src/subagent/task_config.rs`
    - `crates/botseat-core/src/subagent/mod.rs`
    - `crates/botseat-core/src/model_governance/guard.rs`
    - `crates/botseat-core/src/tool_contracts.rs`
    - `crates/botseat-core/src/models/runtime.rs`
    - `crates/botseat-core/src/prompt_sections.rs`
    - `crates/botseat-core/src/event_topics.rs`
  - 这一步先不做什么：不写 SQL、不写 HTTP 路由、不动前端。
  - 怎么算完成：
    1. 所有校验规则（≤20 档案、正则、唯一名、≤500 描述、默认档案存在性、≤100 停用工具、未知键拒绝）单元测试全过；
    2. 企业守卫与脱敏、`Computer`->`OPENAI_COMPUTER_USE`、`SHELL`->`AwaitShell` 单测全过。
  - 怎么验证：
    - `cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 1、需求 3、需求 4、需求 5
  - 对应设计：`design.md` §3.2、§3.3.3、§6.3

- [x] 1.2 添加 PG17 迁移与 `TaskSettingsRepo` 持久化仓库
  - 状态：DONE
  - 这一步到底做什么：新增 `0009_subagent_executor_profile.sql` 为 `subagents` 表增加 `executor_profile`、`inference_provider`、`inference_reasoning` 可空列；新增 `TaskSettingsRepo` 读写 `system_settings(namespace = 'tasks')`（保留无关历史键），并在停用工具或图形化开关变更时递增 `context_sessions.compaction_epoch` 并移除 `prefixFreeze`；更新 `Spec005GroupRepo::create_subagent` 与读取 SQL。
  - 做完你能看到什么：PG17 迁移与 `TaskSettingsRepo` 可正确读写、保留历史键并记录子代理档案快照。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 4、非功能需求 2
    - `design.md` §2.3.1、§3.2.3、§4.1
  - 主要改哪里：
    - `crates/botseat-db/migrations/0009_subagent_executor_profile.sql`
    - `crates/botseat-db/src/repos/task_settings.rs`
    - `crates/botseat-db/src/repos/mod.rs`
    - `crates/botseat-db/src/lib.rs`
    - `crates/botseat-db/src/repos/spec005_groups.rs`
  - 这一步先不做什么：不改旧迁移文件，不触碰生产 `.env` 库。
  - 怎么算完成：
    1. `TaskSettingsRepo` 默认读、写读回环、保留 `activity_digests`、变更触发 Epoch 递增均工作正常；
    2. `subagents` 新列可通过迁移并在 `create_subagent` / `get_subagent` 正常持久化与读取。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-db --lib`
  - 对应需求：`requirements.md` 需求 2、需求 4、非功能需求 2
  - 对应设计：`design.md` §2.3.1、§3.2.3、§4.1

---

## 阶段 2：服务端 API 与 Worker 运行时闭环

- [x] 2.1 在 `botseat-server` 实现 `/api/server-settings/tasks` 与 `Task`/内部工具守卫
  - 状态：DONE
  - 这一步到底做什么：新增 `task_settings.rs` 实现 `GET/PATCH /api/server-settings/tasks`（含个人空间逐档案服务商/模型/推理等级核验、验证失败零脏写、企业空间 403/脱敏、事件发射）；在 `internal_tools.rs` 拦截已停用的内部工具，并在 `Task` 分派时解析所选/默认执行器档案、校验 `graphicalAvailable == false`（409）与企业空间 `executorProfile`/`model` 禁用（403）。
  - 做完你能看到什么：`/api/server-settings/tasks` 与 `/api/v0/server-settings/tasks` 均可正常响应，`Task` 正确保存执行器档案快照并拦截违规调用。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4、需求 5
    - `design.md` §2.3.1、§2.3.3、§3.3.1–3.3.2、§5.1
  - 主要改哪里：
    - `crates/botseat-server/src/model_gateway/task_settings.rs`
    - `crates/botseat-server/src/model_gateway/mod.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不改与任务设置无关的其他设置路由。
  - 怎么算完成：
    1. 个人与企业空间 GET/PATCH 全分支符合契约；
    2. `Task` 分派正确解析并写入档案快照，停用工具返回明确拒绝。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_3_task_settings`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4、需求 5
  - 对应设计：`design.md` §2.3.1、§2.3.3、§3.3.1–3.3.2

- [x] 2.2 在 `botseat-worker` 接入 Epoch 冻结工具停用、档案提示词与子代理多服务商路由
  - 状态：DONE
  - 这一步到底做什么：在 `model_provider.rs` 的 `TurnModelContext` 新增 `provider_override` 与 `reasoning_override` 支持跨服务商档案执行；在 `executor.rs`/`relay.rs`/`daemon_executor.rs` 传递子代理档案快照并在个人空间生效（企业空间强制忽略）；在 `internal_tool_bridge.rs`、`prompt_context.rs`、`loop_runner.rs` 与 `daemon_executor.rs` 将 `graphical_available` 与 `disabled_tool_identifiers` 冻结进 `FrozenToolPlan`，在目录构建期全局过滤 Tier 1/2/3/插件/子代理/例程工具，并在 Layer 1 注入确定性执行器档案描述。
  - 做完你能看到什么：停用工具从顶层 `tools`、`<preloaded_tool_schemas>`、`<dynamic_tool_catalog>`、`FindTools` 与 `CallTool` 全部消失；同 Epoch 跨轮 `tools_sha`/`system_sha` 100% 恒定；`executor`/`knowledgeWork` 子代理实际使用档案指定的服务商、模型与推理等级。
  - 先依赖什么：2.1
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `requirements.md` 需求 4、需求 5
    - `design.md` §2.3.2、§2.3.3、§4.2、§6.2
  - 主要改哪里：
    - `crates/botseat-worker/src/model_provider.rs`
    - `crates/botseat-worker/src/spec005/executor.rs`
    - `crates/botseat-worker/src/spec005/relay.rs`
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
    - `crates/botseat-worker/src/spec005/prompt_context.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
  - 这一步先不做什么：绝不在轮中或同 Epoch 改写顶层 `tools`，绝不修改 `assets/tool_contracts.json`。
  - 怎么算完成：
    1. 既有 `spec004_2_prefix_and_parity` 全绿；
    2. 新增 `botseat-worker` 测试证明停用工具不可见、前缀稳定且子代理按档案实际路由模型。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_3_task_runtime`
  - 对应需求：`requirements.md` 需求 4、需求 5
  - 对应设计：`design.md` §2.3.2、§2.3.3、§4.2、§6.2

---

## 阶段 3：桌面端界面、全量测试、业务验收与复核闭环

- [x] 3.1 在 `apps/desktop` 实现「任务与执行器」设置面板与 `zh-CN` / `en-US` 国际化
  - 状态：DONE
  - 这一步到底做什么：在 `types.ts`、`api-client.ts`、`demo-adapter.ts` 新增 `TaskConfiguration`/`ExecutorProfile` 类型与 `getTaskSettings`/`updateTaskSettings` 方法；新增 `TasksSection.tsx` 并挂载到 `settingsNavigation.ts` 与 `SettingsView.tsx`；在 `zh-CN.ts` 与 `en-US.ts` 补齐双语翻译；确保企业空间隐藏全部执行器档案与模型选择器，仅保留图形化开关与全局停用工具管理。
  - 做完你能看到什么：桌面端设置中出现「任务与执行器 / Tasks」页签，个人空间可完整增删改档案与默认档案并保存，企业空间零模型控件泄露，双语切换正常。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 3、需求 6
    - `design.md` §2.2、§6.3
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/demo-adapter.ts`
    - `apps/desktop/src/features/settings/TasksSection.tsx`
    - `apps/desktop/src/features/settings/settingsNavigation.ts`
    - `apps/desktop/src/features/settings/SettingsView.tsx`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
    - `apps/desktop/src/test/spec005-3-task-settings.test.tsx`
  - 这一步先不做什么：不修改移动端（`apps/mobile/**`）与无关设置页。
  - 怎么算完成：
    1. `npm run typecheck` 与 `npm test` 全部通过；
    2. 新增测试覆盖个人空间增删改保存、企业空间隐藏模型控件与双语渲染。
  - 怎么验证：
    - `cd apps/desktop && npm run typecheck && npm test`
  - 对应需求：`requirements.md` 需求 3、需求 6
  - 对应设计：`design.md` §2.2、§6.3

- [x] 3.2 工程门禁、真实后端业务验收与独立 Agent 复核闭环
  - 状态：DONE
  - 这一步到底做什么：运行全部 Rust 与前端质量门禁（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、PG17 集成测试与 Parity/前缀稳定性测试）；启动真实 `botseat-server` 连接临时 PG17 容器，使用真实 HTTP 请求端到端验收个人空间/企业空间 `/api/v0/server-settings/tasks`、执行器档案验证、子代理分派快照与停用工具拦截，留存 `docs/20261226-验收记录.md`；委派独立复核 Agent 审查规格、代码与验收证据，整改发现问题并回写本清单。
  - 做完你能看到什么：所有门禁通过、验收文档证据齐全、独立复核无阻塞缺陷且本清单所有任务状态均为 `DONE`。
  - 先依赖什么：2.2、3.1
  - 开始前先看：
    - `requirements.md` 全部需求
    - `design.md` §7
  - 主要改哪里：
    - `specs/005.3-任务执行器档案与全局工具停用/docs/20261226-验收记录.md`
    - `specs/005.3-任务执行器档案与全局工具停用/tasks.md`
    - `specs/005.3-任务执行器档案与全局工具停用/README.md`
    - `specs/005.3-任务执行器档案与全局工具停用/requirements.md`
    - `specs/005.3-任务执行器档案与全局工具停用/design.md`
  - 这一步先不做什么：不提交/推送 Git，不触碰远端 `10.255.0.45`，不修改他人未提交文件。
  - 怎么算完成：
    1. 所有门禁与测试命令全绿；
    2. `docs/20261226-验收记录.md` 记录真实请求/响应证据；
    3. 独立复核 Agent 审查通过，所有问题已闭环。
  - 怎么验证：
    - `cargo fmt --check`
    - `cargo clippy --workspace --all-targets -- -D warnings`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_3_task_settings`
    - `bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling`
    - `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_3_task_runtime`
    - `cd apps/desktop && npm run typecheck && npm test`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
