# 需求文档 - 机器人工具契约对齐与前缀缓存优化

状态：Draft

## 简介

当前 `botseat-rs` 虽然已在 `botseat-server`、`botseat-db` 与 `botseat-plugins` 中实现了大部分底层业务能力，但面向大模型的 **Agent 工具契约层、上下文回放层与提示词装配层** 仍采用手写简化版实现，导致实际对话体验存在明显功能断层，同时存在严重的 Prompt Cache 击穿与跨轮上下文丢失问题：

- **基础工具能力残缺且前后端链路未闭环**：对话要求“每天早上 8 点搜索新闻并推送给我”时，机器人仅看到接收 `routineId/name/prompt` 的 `UpdateRoutine`，既无法新建定时任务也无法列出已有例程，且桌面端右侧“定时任务”栏仅在本地表单保存时刷新；`UpdateSkill` 只能新建不能改删；`skills_catalog` 只渲染名称与描述，无沙箱时模型无法读取 `routines` 等托管技能正文；`CreateOutcome(kind="scheduled_once")` 仅写元数据而未桥接到 `outcome_work_items` 到期调度器；`ReadTranscript` / `ReadAgentActivity` / `QueryOutcomes` 与 `UpdateMemory` 原仓参数形态尚未对齐。
- **Prompt Cache 命中率低且跨轮工具上下文断裂**：当前 `DiscoverTools` 轮中改写顶层 `tools`、`DbPluginToolBridge` 直接往顶层 `tools` 追加插件工具、空回复恢复提示被 `pure_rust_gateway` 拼回 Anthropic 顶部 `system`、且 `daemon_executor.rs` 每轮实时重建 `system_prompt` 并仅从 `channel_messages` 重建最近 20 条纯文本历史（丢失上轮 `<timestamp>`、增量状态与 `FindTools`/工具调用回放），导致跨轮前缀反复击穿，或因盲目去重丢失模型可见上下文。
- **运行时上下文与规范缺失**：缺少 `<automation_status>`（已有定时任务定义、运行态及清空提醒）、`<timestamp>`（用户本地时间、IANA 时区与会话间隔提示）以及完整的平台行为规范与托管技能正文。

本 Spec 旨在建立 BotSeat 机器人工具契约单一真源，补齐从对话调用到真实执行及界面实时刷新的完整闭环，并落地兼顾 **调用效率、上下文占用与高 Prompt Cache 命中率** 的静态分层工具网关与四层前缀冻结架构。

## 术语表

- **System**：`botseat-rs` 后端服务端（`botseat-server`）、内嵌 Worker（`botseat-worker`）、模型网关（`botseat-messaging`）、核心契约层（`botseat-core`）及桌面/托管 Web 前端右栏刷新接线（`apps/desktop`）。
- **契约资产单一真源（Contract SSoT）**：直接维护在 `crates/botseat-core/assets/` 下的静态 JSON 资产（`tool_contracts.json`、`platform_prompt.json`、`managed_skills.json`），键序稳定且不含跨日漂移日期文案，由 `scripts/check-tool-contracts.mjs` 校验确定性并经 `include_str!` 嵌入 `botseat-core`。
- **三级工具分层（Tier 1 / Tier 2 / Tier 3）**：
  - **Tier 1（顶层直出层）**：直接置于顶层 `tools` 数组的高频核心工具 + `FindTools`、`CallTool` 两个静态桥接工具，按 Compaction Epoch 冻结为可重建的工具方案，轮内绝不增删或重排。
  - **Tier 2（预装即用层）**：中频且需零往返直达的工具（含 `ReadSkill`），其完整 Schema 预装在冻结首条 `user_info` 的 `<preloaded_tool_schemas>` 中，可直接通过 `CallTool` 调用。
  - **Tier 3（按需发现层）**：低频内置工具（18 项 `browser_*`、`Screenshot`/`Computer`、群组协作、工作区管理、插件管理、企业模板等）及全部 MCP 插件工具，在冻结目录中仅保留极简命名空间与工具名索引，按需由 `FindTools` 返回完整 Schema 到尾部 `tool_result` 后由 `CallTool` 调用。
- **Compaction Epoch（压缩纪元）**：`context_sessions.compaction_epoch` 标识的一次上下文压缩周期。同一 Epoch 内，Layer 0 与 Layer 1 前缀严格冻结不变（除永久删除记忆、清空历史、所有权交接或压缩触发等必须作废场景）；新 Epoch 时整体刷新。
- **Epoch 模型回放历史（Model Replay History）**：与当前 `compaction_epoch` 对应的确定性出站消息序列，保留本 Epoch 内的用户消息（含当时尾部 `<timestamp>` 与增量块）、模型回复及工具调用/结果，作为 Prompt Cache 前缀复用与“是否可去重/省略”的唯一依据。
- **尾部增量提醒（Tail Delta Reminder）**：不修改既有前缀，而是随当前轮 `user` 消息追加的 `<timestamp>`、`<automation_status>`、`<instructions_update>` 等动态状态块。
- **Prompt Cache 前缀指纹**：对实际出站 LLM 请求计算的确定性 SHA-256 指纹（`tools_sha`、`system_sha`、`frozen_prefix_sha`），以及按协议细分的缓存读/写/未命中指标。

## 范围说明

### In Scope

1. 在 `crates/botseat-core/assets/` 直接维护**最终生效**的工具契约（键序稳定、无动态日期漂移、统一模型可见工具名为 `FindTools`/`CallTool`、保留 Spec 016/018/011 增强能力）、平台系统提示词（含 `## Routines`、`## Skills`、`## Enterprise Templates` 等组装段）与 25 项托管技能正文，并建立 `scripts/check-tool-contracts.mjs` 校验与分层 Contract Parity 守卫测试。
2. 补齐核心业务工具的完整动作与端到端执行链路：
   - `UpdateRoutine`（`create`/`get`/`list`/`update`/`pause`/`resume`/`delete`，兼容旧 `routineId` 更新、中文名稳定 slug、暂停/恢复重算 `next_run_at`、trigger 数组与 webhook 真实执行，以及桌面端右栏实时刷新）；
   - `UpdateSkill`（`write`/`delete` + 按 `id` 覆写防重）与 `ReadSkill`（无沙箱也可按 `slug`/`id` 读取托管/共享/私有/插件技能正文）；
   - `UpdateProfile`、`UpdateMemory`（兼容原仓 `type=profile|journal|shared_profile|shared_journal` 与现行 `scope`/`tier`）、`TodoWrite`（支持 `merge`）；
   - `CreateOutcome`（含 `scheduled_once` 桥接到 `outcome_work_items` 到期调度、改期/取消清理旧调度并真实触发执行）、`UpdateOutcome`、`QueryOutcomes`（别名 `ListOutcomes`）；
   - `ReadTranscript`（支持 `in` 作用域、`limit`/`before`/`next_before` 分页）与 `ReadAgentActivity`。
3. 以静态 `FindTools` + `CallTool` 网关取代会改写顶层 `tools` 的 `DiscoverTools` 与顶层插件追加路径；保持既有顺序执行语义、仅对确认纯只读批次并行，并确保日志、语音标签、不可信内容包装与审批门控全部解包到真实目标工具名（同时保持协议 `call_id` 与 Spec 004.1 取消/结算兼容）。
4. 落地四层前缀冻结架构、Epoch 模型回放历史、生产环境压缩触发点、以及永久忘记记忆/清空/企业交接对冻结副本的强制穿透作废。
5. 在 `botseat-messaging`（`pure_rust_gateway.rs`）与 `botseat-worker`（`model_provider.rs`）中落地多服务商 Prompt Cache 协议适配（Anthropic ≤ 4 断点 `cache_control`、OpenAI `prompt_cache_key`、兼容代理拒绝扩展字段时的当轮安全降级）、出站 `system_sha`/`tools_sha`/`frozen_prefix_sha` 指纹与分样本缓存命中率基线测量。
6. 改造既有 `DbPluginToolBridge` 对话接线，将所有授权连接器状态（`ready`/`needs_auth`/`disconnected`/`revoked`/`error`）与工具索引统一收口到 Tier 3 `FindTools` + `CallTool`，并在 `builtin` 命名空间补齐插件管理工具路由。
7. 完成覆盖全链路的黄金对话实机业务验收（含周期任务与单次提醒实际触发执行、右栏实时可见、三轮跨窗口缓存回归）及独立 Agent 复核闭环。

### Out of Scope

- 不重做桌面端/移动端 UI 布局或定时任务表单（仅把后端 `routine.*` 实时事件接到既有右栏 `BotInspector` 刷新状态，保证对话新建/改/删定时任务时不切页即时可见）。
- 不在本 Spec 中实现 macOS 专属 iMessage 7 项工具及 Google Drive 独立云盘直传工具（保留在工具矩阵中标记为 `NotApplicable`）。
- 不引入 `rakazo` 的 JS `code_mode` 沙箱执行器。
- 不对数据库做破坏性表结构迁移（复用现有 `context_sessions`、`routines`、`saved_skills`、`outcomes`、`outcome_work_items` 表；若需新增轻量非破坏性辅助索引或字段仅按标准迁移演进）。

## 需求

### 需求 1：最终生效契约资产单一真源与分层 Parity 守卫

**用户故事：** 作为平台维护者，我希望机器人工具 Schema、最终拼装后的平台系统提示词与托管技能正文全部来自可复现的单一真源，并由自动化 Parity 守卫保护，以便消除人工抄写遗漏、跨日漂移及工具名残影。

- 对应设计：`design.md` §2.1、§3.1、§6.2
- 对应任务：`tasks.md` 任务 1.1、1.2、1.3、3.1、4.2

#### 验收标准

1. WHEN 执行契约校验脚本 `scripts/check-tool-contracts.mjs` THEN System SHALL 校验 `crates/botseat-core/assets/` 下的静态真源资产满足：权威工具 Schema 键序稳定且序列化确定、无 `WebSearch` 动态当天日期、模型可见工具引用统一为 `FindTools`/`CallTool`（无旧工具名残留）、显式保留 Spec 016 `SendToUser(presentation/question/secret)`、Spec 018 `SendToUser(file/desktop_job)` 与 `ReadChannelAttachment`、Spec 011 主 Bot `GetTokenUsage` 与企业模板边界，平台系统提示词包含 `## Routines` / `## Skills` / `## Enterprise Templates` 等完整组装段落，以及 25 项托管技能正文完整可用。
2. WHEN 运行 `botseat-core` 与 `botseat-worker` 的分层 Contract Parity 守卫测试 THEN System SHALL 校验：
   - 所有标记为 `Implemented` 的静态内置与沙箱工具均源自静态契约资产，且与服务端 `/api/internal/tools/call` 或沙箱驱动存在一一对应路由及逐动作执行验证（禁止仅检查工具名存在）；
   - 动态 MCP 工具与运行时发现目录单独做结构与路由校验，不与静态内置资产混淆；
   - 包括 `crates/botseat-core/src/memory/learning.rs` 在内的全部提示词渲染输出中不再残留旧名称 `DiscoverTools`、`GetDynamicTools` 或 `CallDynamicTool`。
3. WHEN 机器人处于无沙箱或有沙箱环境且需要遵循托管/用户/插件技能 THEN System SHALL 在 `<skills_catalog>` 展示技能索引，并通过 `ReadSkill(slug|id)` 允许机器人直接读取完整技能正文（含 `routines`、`skill-authoring`、`scheduling` 等只读托管技能），无需依赖沙箱磁盘文件。

### 需求 2：定时任务、核心状态工具、单次提醒与历史回溯端到端对齐

**用户故事：** 作为机器人用户，我希望在对话中用自然语言直接完成定时任务增查改停删、技能增改删、一次性未来提醒、记忆与待办维护以及跨对话历史回溯，并且定时任务与单次提醒都能在界面即时可见且到点真实执行。

- 对应设计：`design.md` §2.3.1、§2.3.4、§3.3.3、§3.3.4、§3.3.5
- 对应任务：`tasks.md` 任务 2.1、2.2、2.3、2.4、5.1

#### 验收标准

1. WHEN 用户在对话中请求建立周期性或事件触发任务（例如“记住每天早上8点搜索新闻，并推送给我”） THEN System SHALL 支持通过 `UpdateRoutine(action="create", name, prompt, schedule|trigger, webhook?, enabled?)` 创建真实持久化记录，支持中文名称自动生成作用域内唯一稳定 `slug` 并返回 UUID；同时向桌面/托管 Web 已打开的右栏推送 `routine.*` 刷新事件，实现不切页即时可见，并在到达下次调度时刻时真实触发执行。
2. WHEN 机器人查看、列出、修改、暂停、恢复或删除定时任务 THEN System SHALL 支持 `UpdateRoutine` 的 `create`/`get`/`list`/`update`/`pause`/`resume`/`delete` 全部动作（并兼容历史 `{ routineId, name?, prompt? }` 调用默认解释为 `update`）：
   - `list`（或无 `id` 的 `get`）返回当前 Bot 名下权威例程列表，支撑同轮新建后立刻列出全部例程；
   - `pause`/`resume` 不仅翻转 `enabled`，且在 `resume` 时重新计算未来的 `next_run_at`（跳过暂停期间错过的时间槽）；
   - 事件触发器适配单个对象与触发器数组，且 webhook 触发器可实际鉴权触发执行；
   - 传入一次性固定日期时明确拒绝并指引使用 `CreateOutcome(kind="scheduled_once")`。
3. WHEN 机器人管理技能、自身资料、记忆或待办清单 THEN System SHALL 支持：
   - `UpdateSkill` 的 `write`（按 `id`/`slug` 更新已有技能，新建同名拒绝）与 `delete`；
   - `UpdateProfile` 的完整字段（`name`/`description`/`title`/`avatar_shape`/`avatar_color`/`notify_on_updates`/`drafting_disabled` 及 DM 限定的 `identity`/`identity_append`）；
   - `UpdateMemory` 完整兼容原仓参数（`action: write|add|replace|forget`、`type: profile|journal|shared_profile|shared_journal`、`id`/`logicalId`）与现行 `scope`/`tier` 参数，读写语义一致；
   - `TodoWrite` 支持 `merge: true` 增量合并更新。
4. WHEN 用户安排一次性未来提醒或任务（例如“明天下午 3 点提醒我开会”） THEN System SHALL 支持对话机器人调用 `CreateOutcome(kind="scheduled_once", scheduledAt, prepareAt?, prepareInstruction?, ...)`、`UpdateOutcome` 与 `QueryOutcomes`（支持 `ListOutcomes` 别名）：
   - 创建 `scheduled_once` Outcome 时同步创建对应的 `outcome_work_items` 调度项（含执行 Bot、执行指令、幂等键与版本修订号），使现有 `outcome/scheduler.rs` 能在 `scheduledAt` 到点真实触发执行并向用户投递恰好一次；
   - 改期或取消该 Outcome 时同步更新或作废旧 `outcome_work_items` 调度项，保证旧时间不再触发。
5. WHEN 机器人需要回溯历史对话或查看同所有者同伴工作进展 THEN System SHALL 支持 `ReadTranscript`（支持 `in` 指定当前会话、同所有者其他 Bot 主对话或已派发子代理，支持 `limit`/`before`/`next_before` 分页且脱敏排除私有思考与敏感载荷）和 `ReadAgentActivity`（仅限同所有者其他 Bot 的主对话近期活动）。

### 需求 3：三级静态工具分层、零前缀变更的 `FindTools`/`CallTool` 与透明解包

**用户故事：** 作为高频使用机器人的用户，我希望常见操作零往返直达，调用浏览器或大量插件时不撑爆上下文也不击穿缓存，且日志、取消和审批行为保持准确一致。

- 对应设计：`design.md` §2.3.2、§3.2.1、§3.3.1、§3.3.2、§6.1、§6.4
- 对应任务：`tasks.md` 任务 3.1、3.3、4.2

#### 验收标准

1. WHEN 机器人开启同一 `compaction_epoch` 内的对话 THEN System SHALL 将顶层 `tools` 数组冻结为可重建的 Tier 1 静态工具方案（`SendToUser`、`ReactToMessage`、`ReadChannelAttachment`、`RecallMemory`、`UpdateMemory`、`UpdateRoutine`、`UpdateSkill`、`WebSearch`、`WebFetch`、沙箱基础工具 `Shell`/`ReadFile`/`WriteFile`/`ListDir`、`FindTools`、`CallTool`），轮内绝不因发现工具、插件加载或沙箱短暂离线而改写顶层 `tools`（运行态不可用时在工具执行返回清晰错误，不破坏缓存前缀）。
2. WHEN 机器人调用 Tier 2 工具（`Task`、`StopSubagent`、`CreateOutcome`、`RequestUserForm`、`SendToAgent`、`TodoWrite`、`ReadSkill`） THEN System SHALL 在冻结的首条 `user_info` 中通过 `<preloaded_tool_schemas>` 提供完整 Schema，支持零发现往返直接调用 `CallTool("builtin", toolName, arguments)`。
3. WHEN 机器人通过 `FindTools` 查询 Tier 3 工具（`builtin` 其余内置工具、`browser` 18 项、`desktop` 2 项、`group_ops`、`enterprise` 以及各 MCP 命名空间） THEN System SHALL 将完整 Schema 返回到消息流尾部 `tool_result`；仅当**当前出站请求的消息历史中仍存在该未变命名空间的完整 `FindTools` 结果**时，才允许返回去重短引用，防止历史截断后模型既无 Schema 又被去重拒绝。
4. WHEN `CallTool` 执行任意目标工具 THEN System SHALL 先解包真实 `namespace`/`toolName`（并对字符串化 `arguments` 执行一次宽松 JSON 修复），随后复用既有角色权限白名单、插件审批门控、运行日志工具名记录、语音播报标签脱敏与不可信工具结果围栏（同时在协议 `tool` 回包中使用原始 `call_id` 保持 Spec 004.1 取消与结算一致）；同一响应多工具调用默认保持既有顺序执行，仅当整批解包后的全部目标工具均为确认只读工具时并发执行。

### 需求 4：四层前缀冻结、Epoch 模型历史回放、尾部增量与永久删除穿透

**用户故事：** 作为连续多轮与机器人协作的用户，我希望机器人每轮都能看到上一轮的工具结果、最新时间与状态变化，同时前缀逐字节稳定以吃到高缓存命中率，并且我要求永久忘记的记忆绝不会残留于缓存快照中。

- 对应设计：`design.md` §2.3.3、§3.2.2、§4.1、§4.2、§6.1、§6.3
- 对应任务：`tasks.md` 任务 3.2、3.3、5.1

#### 验收标准

1. WHEN 同一 `compaction_epoch` 内发生连续多轮对话 THEN System SHALL：
   - 在 Layer 0（顶层 `tools` + 平台系统提示词）与 Layer 1（冻结于 `context_sessions.prompt_snapshot.prefixFreeze` 的 `botInstructions`、`userInfo` 与 `toolPlan`）保持逐字节不变；
   - 在 Layer 2 维护确定性的 Epoch 模型回放历史（保留本 Epoch 内的对话消息、工具调用与工具结果、历史尾部提醒及明确截断边界，不再每轮丢弃工具消息仅重建 20 条纯文本），确保相邻请求的前缀消息逐字节重合；
   - 在 Layer 3（当前 `user` 消息尾部，绝不放入 `system`）注入 `<timestamp>`（用户本地时间、IANA 时区、UTC 瞬间与超 1 小时对话间隔说明）；空回复重试时的恢复提示同样以 `user` 角色 `<system_reminder>` 置于尾部，禁止再注入顶部 `system` 消息。
2. WHEN 定时任务（含删除最后一条例程时的明确清空提示）、Bot 指令、同伴列表、私有/共享记忆、群任务板/群目标或动态工具目录相对“当前模型上下文中已送达的最新状态”发生真实变化 THEN System SHALL 在 Layer 3 追加紧凑 `<automation_status>` 或行级 Diff `<instructions_update>`，并在本轮正常完成后按 `(session_id, expected_epoch)` 条件回写 `sectionReceipts`（取消或迟到旧轮不得覆盖新回执，且必须完整保留 `compactionSummary`/`archiveId`/`throughSequence` 等既有字段）；若当前出站请求中上一次提醒已被截断或不存在，则重新发送完整状态而非盲目省略。
3. WHEN 对话长度达到上下文压缩阈值 THEN System SHALL 在生产主对话路径自动触发 `maybe_compact_channel_context` 递增 `compaction_epoch` 并于新 Epoch 首轮重建冻结快照。
4. WHEN 发生永久忘记记忆（`forget_memory_fact`）、清空对话历史或企业机器人所有权交接 THEN System SHALL 同步作废受影响的冻结记忆副本与记忆回执（强制下轮重建无该事实的前缀），确保已永久删除的事实绝不会在后续任何 LLM 请求中继续发送。

### 需求 5：多服务商 Prompt Cache 协议适配、安全降级与可量化观测

**用户故事：** 作为部署和承担模型 API 成本的管理员，我希望主流服务商能自动启用标准 Prompt Cache 协议，非标准代理不报错，且有一套固定口径的前后基线指标验证优化成效。

- 对应设计：`design.md` §3.2.3、§5.3、§6.1、§7.3
- 对应任务：`tasks.md` 任务 4.1、4.3、5.1

#### 验收标准

1. WHEN 通过 Anthropic 兼容协议发送推理请求 THEN System SHALL 按 Layer 0、Layer 1、历史边界与当前轮尾部放置 ≤ 4 个 `cache_control: { "type": "ephemeral" }` 断点，且不影响其他协议。
2. WHEN 通过 OpenAI Responses / Chat Completions 兼容协议发送推理请求 THEN System SHALL 透传稳定 `prompt_cache_key`（按 `bot_id + channel_id + compaction_epoch` 生成）；若第三方兼容代理返回拒绝缓存扩展字段的 4xx 错误，System SHALL 在**本轮内**自动剥离扩展字段重发一次并记录降级告警，保证用户本轮仍正常拿到回复。
3. WHEN 任意 LLM 请求发出与返回 THEN System SHALL 基于**实际出站请求体**计算并记录 `tools_sha`、`system_sha`、`frozen_prefix_sha`、`compaction_epoch`，并按服务商响应区分记录 `cache_read_tokens`、`cache_write_tokens`、`uncached_input_tokens` 与 `usage_unknown` 状态。

### 需求 6：插件与 MCP 工具目录收口及状态映射

**用户故事：** 作为使用外部插件和 MCP 连接器的用户，我希望所有插件工具都通过统一的动态目录发现与调用，不污染首轮顶层 `tools`，并能清晰感知未登录/断开/吊销等状态。

- 对应设计：`design.md` §2.1、§3.2.1、§3.3.4
- 对应任务：`tasks.md` 任务 4.2、4.3、5.1

#### 验收标准

1. WHEN 前台、子代理或例程轮次装配工具时 THEN System SHALL 移除 `loop_runner.rs` 现行将 `DbPluginToolBridge` 工具直接追加到顶层 `tools` 的路径，改为全部收口到 Tier 3 动态命名空间目录供 `FindTools` 与 `CallTool` 使用，保留既有连接 ID 多账号消歧、权限过滤、审批门控与调用审计。
2. WHEN 连接器处于不同数据库状态 THEN System SHALL 将 `PluginConnectionStatus` 准确映射到动态目录状态：`Ready -> ready`、`NeedsAuth -> needsAuth`、`Disconnected / Error -> error`、`Revoked -> error(不可用/已吊销)`，仅暴露当前 Bot 获授权的连接，并在不可用时向模型返回清晰的恢复指引（如引导 `AuthenticateMcpServer`）。
3. WHEN 机器人在对话中需要检索或管理插件/MCP 连接 THEN System SHALL 在 `builtin` 命名空间下暴露 `SearchPlugins`、`GetPlugin`、`GetMcpServerStatus`、`InstallPlugin`、`UninstallPlugin`、`AuthenticateMcpServer`、`AddMcpServer`、`RestartMcpServers`，复用 `botseat-server::plugins` 既有生命周期服务。

## 非功能需求

### 非功能需求 1：上下文体积与缓存性能基线

1. WHEN 前台单聊首轮请求发出（固定标准单聊工具集，无额外 MCP 膨胀） THEN System SHALL 将顶层 Tier 1 `tools` + Tier 2 `<preloaded_tool_schemas>` + Tier 3 索引总占用控制在约 **5,500 tokens 以内**（相较全量 80+ 工具完整 Schema 声明约 20,000+ tokens 缩减 ≥ 70%）。
2. WHEN 在同一 `compaction_epoch` 内发生多步工具调用（含 `FindTools` 加载 Tier 3 浏览器/MCP 后调用 `CallTool`）或连续多轮对话（含普通新增记忆、新建定时任务、沙箱短暂离线、空回复重试） THEN System SHALL 保证实际出站请求的 `tools_sha`、`system_sha`、`frozen_prefix_sha` 100% 恒定（0 次非预期前缀漂移）。
3. WHEN 在支持 Prompt Cache 用量上报的模型上执行固定基线脚本（对比冷启动首轮、预热后同 Epoch 连续 3 轮、以及 Epoch 切换首轮） THEN System SHALL 在**预热后同 Epoch 续聊样本**中达到 `cache_read_tokens / (cache_read_tokens + cache_write_tokens + uncached_input_tokens) ≥ 85%`（明确排除冷启动首轮、`usage_unknown` 协议及 Epoch 切换首轮）。

### 非功能需求 2：兼容性与可靠性

1. WHEN 读取存量 `context_sessions` 记录（`prompt_snapshot` 为 `{}` 或仅含 `compactionSummary`/`archiveId`/`throughSequence`） THEN System SHALL 零迁移无缝兼容，完整保留既有字段并自动初始化 `prefixFreeze`。
2. WHEN 遇到不支持显式缓存扩展字段的兼容代理 THEN System SHALL 本轮自动降级重试，不造成请求失败。
3. WHEN `CallTool` 收到字符串化的 JSON `arguments` THEN System SHALL 执行一次宽松修复；仍非法时返回精确错误与 `FindTools` 自愈提示。

### 非功能需求 3：可维护性

1. WHEN 后续调整 `crates/botseat-core/assets/` 中的工具契约 THEN System SHALL 仅需直接编辑静态 JSON、运行 `scripts/check-tool-contracts.mjs` 校验并运行分层 Parity 测试即可定位全部需要补齐或适配的路由与参数。
2. WHEN 排查前缀漂移或缓存未命中 THEN System SHALL 可直接从单次请求日志的 `tools_sha`、`system_sha`、`frozen_prefix_sha`、`compaction_epoch` 与细分 cache token 计数定位变更点。

## 成功定义

- 截图中的真实场景“记住每天早上8点搜索新闻，并推送给我”在实机环境下 1 轮成功新建定时任务，打开中的右侧“定时任务”栏不切页即时可见，并验证定时任务真实触发执行以及改/停/恢复/删闭环。
- “明天下午 3 点提醒我开会”创建 `scheduled_once` Outcome 并经 `outcome/scheduler.rs` 到点实际执行投递一次，改期/取消后旧时间不再触发。
- 跨三轮（含首次发现工具、次轮无变更续用、第三轮跨历史窗口）与多步 `FindTools -> CallTool` 回归测试直接断言相邻出站请求的 `tools`、`system` 与历史前缀稳定，实机基线脚本测得预热后同 Epoch 缓存命中率 ≥ 85%（并留存改前/改后对比记录）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、全部定向 PG17 集成测试与 10 条黄金对话实机用例通过，并完成独立 Agent 复核闭环。
