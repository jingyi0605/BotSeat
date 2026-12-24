# 任务清单 - 机器人工具契约对齐与前缀缓存优化（人话版）

状态：Draft

## 这份文档是干什么的

这份任务清单把 Spec 004.2 拆成 5 个可独立验证的推进阶段，明确每一步改什么、不改什么、怎么算做完，确保既彻底解决“不能新建定时任务、基础工具残缺、右栏不即时刷新、单次提醒不触发”的痛点，又把 Prompt Cache 命中率稳稳拉高。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：最终生效契约资产单一真源与核心加载基座

- [x] 1.1 编写最终生效契约导出脚本并生成 `botseat-core` 静态资产
  - 状态：DONE
  - 这一步到底做什么：编写导出脚本，求值并导出 `/Volumes/MacData/Users/jackson/Code/OutcomeGo` 经运行时适配后的**最终生效资产**：
    1. 工具契约（来自 `tool-contracts.ts` 与 `outcome-chat.ts`，固定上游版本、移除 `WebSearch` 动态当天日期、将模型可见引用统一替换为 `FindTools`/`CallTool`，并显式保留 Spec 016 `SendToUser(presentation/question/secret)`、Spec 018 `SendToUser(file/desktop_job)` 与 `ReadChannelAttachment`、Spec 011 `GetTokenUsage` 与企业模板边界，新增 `ReadSkill` 与 `UpdateRoutine(list)`）；
    2. 完整组装后的平台系统提示词（合并 `platform.json` 与 `platform-system-prompt.ts` 的 `## Routines`、`## Skills`、`## Enterprise Templates` 等段落）；
    3. 经 `managed-catalog.ts` 修订后的 25 项托管技能正文。
  - 做完你能看到什么：`crates/botseat-core/assets/` 下有三份干净、键序确定、跨日不漂移的最终生效静态 JSON 资产。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §2.1「系统结构」、§3.1「核心组件」
  - 主要改哪里：
    - `scripts/sync-tool-contracts.mjs`（新增）
    - `crates/botseat-core/assets/tool_contracts.json`（新增）
    - `crates/botseat-core/assets/platform_prompt.json`（新增）
    - `crates/botseat-core/assets/managed_skills.json`（新增）
  - 这一步先不做什么：先不改 Worker 执行循环和 Server 路由。
  - 怎么算完成：
    1. 不同日期环境变量（模拟跨日）运行两次导出脚本，产物 SHA-256 完全一致
    2. 资产内不含 `GetDynamicTools` / `CallDynamicTool` / `DiscoverTools` 残影，且 Spec 016/018/011 增强字段完整保留
    3. `routines` 托管技能正文包含单次安排分流至 `CreateOutcome(kind="scheduled_once")` 的修订内容
  - 怎么验证：
    - 运行导出脚本两次（含模拟不同日期）并用 `shasum -a 256` 校验产物逐字节一致
    - `rg "GetDynamicTools|CallDynamicTool|DiscoverTools" crates/botseat-core/assets/` 返回空
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1
  - 对应设计：`design.md` §2.1、§3.1

- [x] 1.2 在 `botseat-core` 实现静态契约注册表、`FrozenToolPlan`、托管技能正文加载与残留提示清理
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 用 `include_str!` 加载三份资产，定义权威工具分层矩阵、可重建的 `FrozenToolPlan`、`PromptFingerprint` 以及托管技能只读查找接口；清理 `crates/botseat-core/src/memory/learning.rs` 中残留的 `DiscoverTools` 引导，并将托管技能目录接入 `skills_catalog.rs`。
  - 做完你能看到什么：`botseat-core` 能以 100% 确定性顺序（`BTreeMap`）输出工具 Schema、平台提示词和可读取正文的托管技能目录。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.2、1.3
    - `design.md` §3.1、§3.2.1
  - 主要改哪里：
    - `crates/botseat-core/src/tool_contracts.rs`（新增）
    - `crates/botseat-core/src/lib.rs`
    - `crates/botseat-core/src/memory/learning.rs`
    - `crates/botseat-worker/src/spec005/skills_catalog.rs`
  - 这一步先不做什么：先不改服务端内部工具路由。
  - 怎么算完成：
    1. 单元测试验证多次序列化同一工具方案与提示词的 SHA 指纹 100% 稳定
    2. `skills_catalog` 列出托管技能索引，且能通过 `botseat-core` 读取 `routines` 等托管技能正文
    3. 仓库提示词渲染路径不再残留旧 `DiscoverTools` / `GetDynamicTools` / `CallDynamicTool`
  - 怎么验证：
    - `cargo test -p botseat-core tool_contracts`
    - `cargo test -p botseat-core memory`
    - `cargo test -p botseat-worker skills_catalog`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.2、1.3
  - 对应设计：`design.md` §3.1、§3.2.1、§6.2

### 阶段检查

- [x] 1.3 阶段 1 检查点
  - 状态：DONE
  - 这一步到底做什么：确认权威资产与 `botseat-core` 加载层已经稳定、严守单向依赖纪律且单测全绿。
  - 做完你能看到什么：后续全部改造直接消费同一套权威资产。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §1.3、§3.1
  - 主要改哪里：本阶段相关文件
  - 这一步先不做什么：不提前改主循环和服务端路由。
  - 怎么算完成：
    1. `cargo fmt --check` 与 `cargo test -p botseat-core` 通过
    2. `botseat-core` 未引入任何网络或数据库依赖
  - 怎么验证：
    - `cargo fmt --check && cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §1.3、§2.1、§3.1

---

## 阶段 2：核心工具服务端全量补齐、单次提醒调度桥接与右栏实时刷新

- [x] 2.1 补齐 `UpdateRoutine`（7 动作 + 兼容旧参 + 中文 slug + 调度/事件适配）、`UpdateSkill`/`ReadSkill`、`UpdateProfile`、`UpdateMemory` 与 `TodoWrite`
  - 状态：DONE
  - 这一步到底做什么：
    1. 将 `internal_tools.rs` 中的 `UpdateRoutine` 升级为完整 `create`/`get`/`list`/`update`/`pause`/`resume`/`delete`（复用 [routines.rs](../../crates/botseat-server/src/spec005/routines.rs) 校验逻辑），兼容旧 `{ routineId, name?, prompt? }` 为 `update`，修复中文名 ASCII slug 变空串问题并生成稳定唯一 slug，`resume` 时重算未来 `next_run_at`，同时适配 `event_poller.rs` 对触发器数组与 webhook 的真实执行；
    2. 补齐 `UpdateSkill`（`write`/`delete` + 按 `id` 覆写 + 同名防重）并新增 `ReadSkill`（支持无沙箱读取托管/共享/私有/插件技能正文）；
    3. 补齐 `UpdateProfile` 完整字段、`TodoWrite(merge)` 以及 `UpdateMemory` 原仓 `type=profile|journal|shared_profile|shared_journal` 与现行 `scope`/`tier` 的双向参数适配。
  - 做完你能看到什么：服务端 `POST /api/internal/tools/call` 完整支持定时任务增查列改停删、无沙箱读技能、技能改删与记忆/资料/待办全量操作。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.1、2.2、2.3
    - `design.md` §2.3.1、§3.3.3、§3.3.4、§3.3.5
  - 主要改哪里：
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-server/src/spec005/routines.rs`
    - `crates/botseat-db/src/repos/spec005_routines.rs`
    - `crates/botseat-db/src/repos/spec005_skills.rs`
    - `crates/botseat-worker/src/plugins/event_poller.rs`
  - 这一步先不做什么：先不改 Worker 主循环工具网关。
  - 怎么算完成：
    1. `UpdateRoutine` 7 动作、中文名“每日新闻早报”创建、旧 `routineId` 兼容、暂停跳过错过槽位、触发器数组与 webhook 触发及一次周期真实触发均通过 PG17 集成测试
    2. `ReadSkill` 可在无沙箱环境读出 `routines` 托管技能与用户技能正文；`UpdateSkill` 增改删与防重通过测试
    3. `UpdateMemory` 原仓与现行参数写法、`TodoWrite(merge)` 通过回归测试
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage4_routines_and_calendar`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage1_bot_memory_skills`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.2、2.3
  - 对应设计：`design.md` §2.3.1、§3.3.3、§3.3.4、§3.3.5

- [x] 2.2 补齐 `CreateOutcome(scheduled_once)` 到期调度桥接、`UpdateOutcome`/`QueryOutcomes` 与 `ReadTranscript`/`ReadAgentActivity`
  - 状态：DONE
  - 这一步到底做什么：
    1. 在服务端把 `CreateOutcome`、`UpdateOutcome`、`QueryOutcomes`（别名 `ListOutcomes`）接到 `POST /api/internal/tools/call`，并在创建/改期/取消 `kind="scheduled_once"` Outcome 时于同一事务同步维护 `outcome_work_items`（`scheduled_at`、目标 Bot、执行指令、幂等键与修订号），让现有 `outcome/scheduler.rs` 能到点真实执行并仅投递一次，改期/取消后旧时间不再触发；
    2. 补齐 `ReadTranscript`（支持 `in` 指定当前频道/同所有者 Bot 主对话/已派发子代理，`limit`/`before`/`next_before` 分页与脱敏）和 `ReadAgentActivity`（仅限同所有者其他 Bot 主对话）。
  - 做完你能看到什么：“明天下午 3 点提醒我”不仅能落库，还能到点真实执行投递且改期/取消安全生效；机器人也能完整回溯历史与观察同伴进展。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.4、2.5
    - `design.md` §2.3.4、§3.3.5
  - 主要改哪里：
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-server/src/outcome/routes.rs`
    - `crates/botseat-worker/src/outcome/scheduler.rs`（如需核对/补充 `scheduled_once` 投递字段）
  - 这一步先不做什么：先不接入插件管理工具（放到阶段 4）。
  - 怎么算完成：
    1. PG17 集成测试验证 `CreateOutcome(scheduled_once)` 创建 `outcome_work_items`、经 `run_outcome_periodic_tick` 到点触发且幂等仅投递一次，改期/取消后旧时间不再被调度
    2. `ReadTranscript`（多作用域 `in` + `before`/`next_before` 分页）与 `ReadAgentActivity` 通过 PG17 集成测试
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test outcome_integration`
    - `bash scripts/test-db.sh -p botseat-worker --test outcome_worker_integration`
    - `bash scripts/test-db.sh -p botseat-server --test chat_transcript_activity_a2a`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.4、2.5
  - 对应设计：`design.md` §2.3.4、§3.3.5

- [x] 2.3 接通桌面/托管 Web 右栏定时任务实时刷新事件
  - 状态：DONE
  - 这一步到底做什么：把服务端已发出的 `routine.created` / `routine.updated` / `routine.deleted` 实时事件接到前端 [BotInspector.tsx](../../apps/desktop/src/features/workspace/BotInspector.tsx) 的 `routinesRefreshSeq`，让用户在保持右栏打开、不切页的状态下，通过对话新建/修改/暂停/删除定时任务时列表即时刷新。
  - 做完你能看到什么：对话中刚创建或删改定时任务，右侧“定时任务”栏立刻更新，无需刷新页面或切换机器人。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.1
    - `design.md` §2.1、§2.2、§2.3.1
  - 主要改哪里：
    - `apps/desktop/src/features/workspace/BotInspector.tsx`
    - `apps/desktop/src/features/workspace/InspectorActivity.tsx`（如需响应事件参数）
  - 这一步先不做什么：不重做右栏 UI 样式或表单交互。
  - 怎么算完成：
    1. 收到当前 Bot/群组的 `routine.*` 实时事件时自动触发列表重拉
    2. 前端类型检查与构建通过
  - 怎么验证：
    - 在 `apps/desktop` 执行类型检查与测试/构建命令，并在阶段 5 实机保持右栏打开验证对话创建/暂停/删除即时刷新
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1
  - 对应设计：`design.md` §2.1、§2.2、§2.3.1

### 阶段检查

- [x] 2.4 阶段 2 检查点
  - 状态：DONE
  - 这一步到底做什么：确认服务端核心工具、单次提醒调度桥接与前端右栏实时刷新全部就绪并通过静态检查与 PG17 集成测试。
  - 做完你能看到什么：所有后端业务能力与前端刷新链路已闭环，可直接进入阶段 3 切换 Worker 静态网关与前缀冻结。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §2.3.1、§2.3.4、§3.3.3–§3.3.5
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不提前改 `loop_runner.rs`。
  - 怎么算完成：
    1. `cargo clippy -p botseat-server --all-targets -- -D warnings` 通过
    2. 阶段 2 所有定向 PG17 集成测试全绿且记录通过用例数
  - 怎么验证：
    - `cargo clippy -p botseat-server --all-targets -- -D warnings`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage4_routines_and_calendar --test spec005_stage1_bot_memory_skills --test outcome_integration --test chat_transcript_activity_a2a`
  - 对应需求：`requirements.md` 需求 2
  - 对应设计：`design.md` §2.3.1、§2.3.4、§3.3.3–§3.3.5

---

## 阶段 3：三级静态工具网关、Epoch 模型历史回放与四层前缀冻结

- [x] 3.1 用静态 `FindTools` + `CallTool` 网关替换 `DiscoverTools`，落地透明解包与纯只读并行
  - 状态：DONE
  - 这一步到底做什么：改造 `loop_runner.rs` 与 `internal_tool_bridge.rs`：
    1. 彻底移除轮中改写顶层 `tools` 的 `DiscoverTools`；顶层 `tools` 由 `FrozenToolPlan` 确定性生成 Tier 1 + `FindTools` + `CallTool`，沙箱短暂离线时不改顶层 `tools`；
    2. `FindTools` 返回完整 Schema 到尾部 `tool_result`，且**仅当当前出站消息列表仍含同哈希完整结果时**才返回去重短引用；
    3. `CallTool` 支持 Tier 2 `<preloaded_tool_schemas>`（含 `ReadSkill`）零跳直达、字符串化 `arguments` 宽松 JSON 修复，以及透明解包（角色白名单、日志工具名、语音标签、不可信围栏均按真实目标工具名执行，协议回包保留原始 `call_id` 兼容 Spec 004.1 取消与结算）；
    4. 保持既有顺序执行为默认，仅当整批解包后的全部目标工具均为确认只读工具时并发执行；
    5. 将 `loop_runner.rs` 空回复恢复提示从 `system` 角色改为尾部 `user` 角色 `<system_reminder>`，避免拼回顶部 `system` 击穿缓存；
    6. 编写阶段 3 静态内置与沙箱 Contract Parity 守卫测试（含 Spec 016/018/011 参数回放保护）。
  - 做完你能看到什么：无论多步 `FindTools -> CallTool`、沙箱短暂离线或空回复重试，顶层 `tools` 与顶部 `system` 全程 0 字节漂移。
  - 先依赖什么：1.3、2.4
  - 开始前先看：
    - `requirements.md` 需求 1、需求 3
    - `design.md` §2.3.2、§3.2.1、§3.3.1、§3.3.2、§6.1、§6.2、§6.5
  - 主要改哪里：
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
  - 这一步先不做什么：先不改插件顶层追加路径（阶段 4.2 统一收口），不接多服务商缓存协议头（阶段 4.1）。
  - 怎么算完成：
    1. 单元测试断言多步 `FindTools -> CallTool`、沙箱离线、空回复重试场景下 `tools_sha` 与 `system_sha` 100% 恒定
    2. 单元测试覆盖字符串化 `arguments` 修复、基于出站历史可见性的去重、透明解包（日志/语音/围栏/原始 `call_id`）、纯只读并发 vs 有状态顺序执行
    3. 阶段 3 静态内置/沙箱 Contract Parity 守卫测试与 Spec 016/018/011 参数回放测试全绿
  - 怎么验证：
    - `cargo test -p botseat-worker agent_loop`
    - `cargo test -p botseat-worker internal_tool_bridge`
  - 对应需求：`requirements.md` 需求 1、需求 3
  - 对应设计：`design.md` §2.3.2、§3.2.1、§3.3.1、§3.3.2、§6.1、§6.2、§6.5

- [x] 3.2 实现四层前缀冻结、Epoch 模型历史回放、生产压缩入口与永久删除穿透
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `botseat-core::prompt_sections` 实现 `PromptSnapshotState`（统一字段名 `botInstructions`/`userInfo`/`toolPlan`/`toolsSha`/`systemSha`/`prefixSha`）、`SectionReceipt`（覆盖 `automations`、`active_bots`、`memory_private`、`memory_shared`、`bot_instructions`、`group_board`、`group_goal`、`dynamic_catalog`）、有界 LCS `<instructions_update>`、`<automation_status>`（含删除最后一条例程时的明确清空提醒）与 `<timestamp>`；
    2. 改造 `prompt_context.rs`、`daemon_executor.rs` 与 `spec005_chat.rs`：接入生产路径 `maybe_compact_channel_context` 触发点、加固 `get_or_create_context_session` 并发幂等、实现 Epoch 模型历史回放（不再仅重建 20 条纯文本丢弃工具结果/历史提醒）、按 `(session_id, expected_epoch)` 条件回写且保留既有 `compactionSummary`/`archiveId`/`throughSequence`，并确保仅在当前出站历史仍含对应状态时才省略重复提醒；
    3. 在 `spec005_memory.rs` 的 `forget_memory_fact` 事务中同步作废受影响会话的 `prefixFreeze` 与记忆回执，确保永久删除事实绝不再进入后续请求。
  - 做完你能看到什么：同 Epoch 连续多轮（含首次发现工具、次轮续用、第三轮跨历史窗口）前缀 100% 稳定且不丢失上轮工具结果；永久忘记记忆立刻穿透生效。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.3、§3.2.2、§4.2、§6.1、§6.3、§6.4
  - 主要改哪里：
    - `crates/botseat-core/src/prompt_sections.rs`（新增）
    - `crates/botseat-worker/src/spec005/prompt_context.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/spec005/compaction.rs`
    - `crates/botseat-db/src/repos/spec005_chat.rs`
    - `crates/botseat-db/src/repos/spec005_memory.rs`
  - 这一步先不做什么：不新增破坏性表结构迁移。
  - 怎么算完成：
    1. 三轮 PG17 请求级前缀回归测试（首轮发现工具、次轮无变更续用、第三轮跨历史窗口）直接比较相邻出站请求的 `tools`、`system` 与历史前缀并全部通过
    2. 覆盖测试：生产压缩触发递增 Epoch、取消/旧轮迟到不覆盖新回执、删空例程发清空提醒、语音与普通对话切换不漂移、`forget_memory_fact` 后下轮出站请求不含已删事实原文
    3. 存量空 `prompt_snapshot` 与含旧 `compactionSummary` 记录无缝兼容
  - 怎么验证：
    - `cargo test -p botseat-core prompt_sections`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`
    - `bash scripts/test-db.sh -p botseat-db --all-targets`
  - 对应需求：`requirements.md` 需求 4、非功能需求 2 / 2.1
  - 对应设计：`design.md` §2.3.3、§3.2.2、§4.2、§6.1、§6.3、§6.4

### 阶段检查

- [x] 3.3 阶段 3 检查点
  - 状态：DONE
  - 这一步到底做什么：确认静态工具网关、Epoch 模型历史回放、四层前缀冻结与永久删除穿透全部贯通且测试全绿。
  - 做完你能看到什么：Worker 已实现零前缀漂移与高直达率的静态工具运行底座。
  - 先依赖什么：3.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 3、需求 4
    - `design.md` §6.1–§6.5
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：暂不进入实机验收，先完成阶段 4 的缓存断点与插件目录收口。
  - 怎么算完成：
    1. `cargo fmt --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 通过
    2. 阶段 3 所有单测与 PG17 集成测试通过
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings`
    - `cargo test -p botseat-worker --lib`
  - 对应需求：`requirements.md` 需求 3、需求 4
  - 对应设计：`design.md` §2.1、§6.1–§6.5

---

## 阶段 4：多服务商缓存断点与降级、观测基线及插件目录收口

- [x] 4.1 接入 Anthropic 4 断点 `cache_control`、OpenAI `prompt_cache_key`、代理降级与出站指纹观测
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-messaging::pure_rust_gateway` 与 `botseat-worker::model_provider` 中接入 `PromptCacheHints`：
    1. Anthropic 协议按 Layer 0、Layer 1、历史边界、当前轮尾部放置 ≤ 4 个 `cache_control: { "type": "ephemeral" }` 断点；
    2. OpenAI Responses / Chat Completions 透传稳定 `prompt_cache_key`，并在收到兼容代理拒绝扩展字段的 4xx 时于**本轮内**自动剥离字段重试一次；
    3. 基于**实际出站请求体**计算并输出 `tools_sha`、`system_sha`、`frozen_prefix_sha`、`compaction_epoch`，并按各协议解析输出 `cache_read_tokens`、`cache_write_tokens`、`uncached_input_tokens` 与 `usage_unknown`。
  - 做完你能看到什么：主流服务商吃满标准 Prompt Cache，兼容代理绝不因扩展字段报错，日志清晰展示细分缓存用量与前缀指纹。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 5、非功能需求 1、非功能需求 2 / 2.2
    - `design.md` §3.2.3、§5.3
  - 主要改哪里：
    - `crates/botseat-messaging/src/pure_rust_gateway.rs`
    - `crates/botseat-worker/src/model_provider.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
  - 这一步先不做什么：不对明确不支持缓存标记的第三方协议强行发送扩展字段。
  - 怎么算完成：
    1. 协议单测验证 Anthropic 断点 ≤ 4 且位置准确、OpenAI 携带稳定 `prompt_cache_key`、其他协议无字段泄漏
    2. 模拟兼容代理拒绝扩展字段，验证本轮自动降级重发并正常返回助手回复
    3. 单测验证各协议 `cache_read_tokens`/`cache_write_tokens`/`uncached_input_tokens`/`usage_unknown` 与实际出站 `system_sha` 准确计算
  - 怎么验证：
    - `cargo test -p botseat-messaging`
    - `cargo test -p botseat-worker model_provider`
  - 对应需求：`requirements.md` 需求 5、非功能需求 2 / 2.2、非功能需求 3 / 3.2
  - 对应设计：`design.md` §3.2.3、§5.3

- [x] 4.2 收口既有 `DbPluginToolBridge` 顶层追加路径至 Tier 3 目录，补齐连接状态映射与插件管理工具
  - 状态：DONE
  - 这一步到底做什么：
    1. 移除 `loop_runner.rs`（原 L1191）将 `bridge.visible_plugin_tools` 直接追加到顶层 `tools` 的路径，改为全部提供给 Tier 3 `<dynamic_tool_catalog>`、`FindTools` 与 `CallTool`，保留既有连接 ID 多账号消歧、权限过滤、审批门控与审计记录；
    2. 扩展 `DbPluginToolBridge` 暴露经授权连接的完整状态映射（`Ready -> ready`、`NeedsAuth -> needsAuth`、`Disconnected/Error/Revoked -> error` 及恢复提示）；
    3. 在 `internal_tools.rs` 补齐 `builtin` 命名空间下的 `SearchPlugins`、`GetPlugin`、`GetMcpServerStatus`、`InstallPlugin`、`UninstallPlugin`、`AuthenticateMcpServer`、`AddMcpServer`、`RestartMcpServers`，并补齐阶段 4 全量 Parity（含动态 MCP 目录校验）。
  - 做完你能看到什么：插件/MCP 工具不再撑爆或抖动顶层 `tools`，机器人在对话中可清晰看到各连接状态、按需发现并调用插件工具。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.1、§3.2.1、§3.3.5
  - 主要改哪里：
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不新增新的第三方插件连接器实现。
  - 怎么算完成：
    1. PG17 集成测试验证前台/子代理/例程顶层 `tools` 不再包含动态插件工具，但通过 `FindTools` 可见授权连接状态（含 `needsAuth`/`disconnected`/`revoked` 映射）并通过 `CallTool` 保留连接 ID、审批和审计成功执行
    2. 全量 Contract Parity（静态内置/沙箱 + 动态 MCP 目录）通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
    - `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 6、需求 1 / 验收 1.2
  - 对应设计：`design.md` §2.1、§3.2.1、§3.3.5、§6.2

### 阶段检查

- [x] 4.3 阶段 4 检查点
  - 状态：DONE
  - 这一步到底做什么：运行全仓格式化、Clippy、`cargo deny check` 与所有受影响 crate 的 PG17 完整集成测试，记录每个测试目标的实际通过用例数。
  - 做完你能看到什么：全部静态检查、安全依赖审计与自动化测试 100% 通过，进入实机业务验收阶段。
  - 先依赖什么：4.1、4.2
  - 开始前先看：
    - `requirements.md` 全文
    - `design.md` §7.1、§7.2
  - 主要改哪里：本阶段相关文件
  - 这一步先不做什么：不跳过任何警告或测试目标。
  - 怎么算完成：
    1. `cargo fmt --check` 通过
    2. `cargo clippy --workspace --all-targets -- -D warnings` 通过
    3. `cargo deny check` 通过
    4. 全部定向 PG17 测试目标通过且记录用例数
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
    - `bash scripts/test-db.sh -p botseat-db --all-targets`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage1_bot_memory_skills --test spec005_stage2_chat_and_cards --test spec005_stage4_routines_and_calendar --test outcome_integration --test chat_transcript_activity_a2a --test spec010_plugins_server_pg`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration --test outcome_worker_integration --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.1、§7.2

---

## 阶段 5：端到端实机业务验收与独立 Agent 复核闭环

- [x] 5.1 执行 10 条黄金对话实机业务验收与缓存前后基线对比，留存验收记录
  - 状态：DONE
  - 这一步到底做什么：按 `design.md` §7.3 的 10 条黄金对话用例在真实运行环境逐条验收并撰写 `docs/20261224-实机验收记录.md`（新建），重点验证：
    1. 保持右栏打开不切页，对话创建“每日新闻早报”定时任务即时可见，另测一条近期定时任务实际触发一次；
    2. 定时任务查询/修改/暂停/恢复/删除与清空提醒；
    3. 一次性提醒（`CreateOutcome(scheduled_once)`）到点实际执行投递一次，改期/取消后旧时间不触发；
    4. 无沙箱读取 `routines` 托管技能正文及技能增改删；
    5. 固定模型、工具集和 3 轮对话脚本对比改前基线 vs 改后（冷启动、预热后连续 3 轮、Epoch 切换），核对 `tools_sha`/`system_sha`/`frozen_prefix_sha` 恒定与预热样本缓存命中率 ≥ 85%；
    6. 永久忘记记忆后下轮出站请求完全不含已删事实；
    7. Tier 2 零跳、Tier 3 浏览器按需发现与跨轮续用、插件/MCP 发现与调用、同轮建例程并列出权威列表及历史回溯。
  - 做完你能看到什么：一份含真实日志、请求指纹、缓存前后基线数据和界面状态证据的完整实机验收记录。
  - 先依赖什么：4.3
  - 开始前先看：
    - `requirements.md` 成功定义、非功能需求 1
    - `design.md` §7.3「端到端业务实机验收」、§7.4「验证映射」
  - 主要改哪里：
    - `specs/004.2-机器人工具契约对齐与前缀缓存优化/docs/20261224-实机验收记录.md`（新增）
  - 这一步先不做什么：发现实机问题直接修复并重跑，不掩盖失败项。
  - 怎么算完成：
    1. 10 条黄金对话用例全部实机通过并留存证据
    2. 缓存基线对比达到非功能需求 1 的全部量化目标（含模型、协议、分母与采样条件完整记录）
  - 怎么验证：
    - 逐项核对 `docs/20261224-实机验收记录.md` 中的日志指纹、细分 token 统计与实机界面结果
  - 对应需求：`requirements.md` 全部需求与成功定义
  - 对应设计：`design.md` §7.3、§7.4

- [x] 5.2 委派独立 Agent 复核闭环（最多 2 轮）与最终检查点
  - 状态：DONE
  - 这一步到底做什么：严格遵守 `AGENTS.md` 开发原则，委派独立复核 Agent 对照 `requirements.md`、`design.md`、实际代码改动、测试结果与实机验收记录进行审查；完成全部整改（最多 2 轮）后将复核过程记录到 `docs/20261224-独立复核记录.md`（新增）并更新 `tasks.md` 全部状态。
  - 做完你能看到什么：独立复核通过，需求、设计、代码、测试、实机证据 100% 闭环对齐。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/20261224-实机验收记录.md`
  - 主要改哪里：
    - 复核整改涉及的代码与文档
    - `specs/004.2-机器人工具契约对齐与前缀缓存优化/docs/20261224-独立复核记录.md`（新增）
  - 这一步先不做什么：不再追加超出本 Spec 范围的新需求。
  - 怎么算完成：
    1. 独立复核 Agent 出具无阻塞项的通过结论
    2. `tasks.md` 全部任务状态回写完毕，且最终 `cargo fmt --check`、`cargo clippy`、`cargo deny check` 与测试集全部通过
  - 怎么验证：
    - 独立复核记录 + 最终构建与测试命令输出
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
