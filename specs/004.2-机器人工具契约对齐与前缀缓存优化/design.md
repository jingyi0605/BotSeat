# 设计文档 - 机器人工具契约对齐与前缀缓存优化

状态：Draft

## 1. 概述

### 1.1 目标

- 以 `crates/botseat-core/assets/` 下的静态 JSON 资产作为单一真源，配合 `scripts/check-tool-contracts.mjs` 确定性校验与分层 Contract Parity 守卫，彻底消除工具契约缩水、托管技能不可读和旧工具名残留。
- 端到端打通 `UpdateRoutine`（7 动作全量 CRUD + 中文 slug + 暂停/恢复重算调度 + 触发器数组/webhook + 右栏实时刷新）、`UpdateSkill`/`ReadSkill`、`UpdateProfile`、`UpdateMemory` 双向参数适配、`TodoWrite(merge)`、`CreateOutcome(scheduled_once)` 到 `outcome_work_items` 到期执行、`ReadTranscript` 与 `ReadAgentActivity`。
- 以 **Tier 1/2/3 三级静态分层 + `FindTools`/`CallTool` 透明解包网关** 替换会改写顶层 `tools` 的 `DiscoverTools` 和顶层插件追加路径，结合 **Epoch 模型历史回放 + 四层前缀冻结 + 永久删除穿透 + 多服务商缓存断点与降级**，兼顾低上下文占用、高直达效率与高 Prompt Cache 命中率。

### 1.2 覆盖需求

- `requirements.md` 需求 1（最终生效契约资产单一真源与分层 Parity 守卫）
- `requirements.md` 需求 2（定时任务、核心状态工具、单次提醒与历史回溯端到端对齐）
- `requirements.md` 需求 3（三级静态工具分层、零前缀变更的 `FindTools`/`CallTool` 与透明解包）
- `requirements.md` 需求 4（四层前缀冻结、Epoch 模型历史回放、尾部增量与永久删除穿透）
- `requirements.md` 需求 5（多服务商 Prompt Cache 协议适配、安全降级与可量化观测）
- `requirements.md` 需求 6（插件与 MCP 工具目录收口及状态映射）

### 1.3 技术约束

- **Workspace 单向分层纪律**：`botseat-core` 不依赖网络、数据库或平台 API，仅承载静态资产、纯数据结构、Diff 算法、前缀指纹与工具分层规则；各 crate 通过 `botseat-core` 契约协作。
- **确定性序列化**：所有参与模型请求前缀构造的映射与列表必须使用 `BTreeMap` 或显式排序 `Vec`，禁止 `HashMap` 随机遍历。
- **复用既有存储与边界**：复用 PostgreSQL 17 现有 `context_sessions`、`routines`、`saved_skills`、`outcomes`、`outcome_work_items`、`run_items` 表，保持非破坏性兼容；严守 Spec 004.1 取消/结算语义、Spec 005 永久删除语义、Spec 011 企业双仓隔离与 Spec 016/018 既有富媒体/文件能力。

## 2. 架构

### 2.1 系统结构

整体采用**“最终生效资产导出 → 静态三级分层与可重建冻结方案 → Epoch 模型回放与四层前缀拼装 → 透明解包执行 → 多服务商缓存协议发射与前端事件刷新”**六段架构：

```text
[BotSeat 静态契约真源]
   └─ crates/botseat-core/assets/（直接维护，由 scripts/check-tool-contracts.mjs 校验确定性、键排序、无动态日期与无旧名称）
        ├─ tool_contracts.json（工具契约，含 Spec 016/018/011 增强，统一使用 FindTools/CallTool）
        ├─ platform_prompt.json（含 ## Routines / ## Skills / ## Enterprise Templates 完整组装段）
        └─ managed_skills.json（25 项托管技能正文）
        ▼ include_str! 嵌入 botseat-core
   ├─ platform_prompt.json
   └─ managed_skills.json
        ▼
[botseat-worker::spec005::daemon_executor + prompt_context]
   ├─ 1. 生产压缩检查：超阈值时调用 maybe_compact_channel_context 递增 compaction_epoch
   ├─ 2. 读取 context_sessions(compaction_epoch, prompt_snapshot)：
   │     ├─ 无 prefixFreeze 或 epoch 不一致：冻结 Layer 1 (botInstructions, userInfo, toolPlan)
   │     └─ 同 epoch：原样复用 prefixFreeze（含稳定 toolPlan，沙箱/搜索短暂波动不改 tools）
   ├─ 3. 回放当前 Epoch 的确定性模型历史（Layer 2：保留工具调用/结果与历史尾部提醒）
   └─ 4. 仅在 Layer 3（最新 user 消息尾部）注入 <timestamp> 与确需补发的 <automation_status>/<instructions_update>
        ▼
[botseat-worker::agent_loop::loop_runner]
   ├─ 顶层 tools = 冻结 Tier 1（不再执行 DiscoverTools 或顶层插件追加）
   ├─ FindTools  ──▶ 返回完整 Schema 到尾部 tool_result（仅当当前出站历史仍含完整结果时才去重）
   ├─ CallTool   ──▶ 先解包真实目标工具名 ──▶ 宽松 JSON 修复 ──▶ 复用既有白名单/审批/审计/围栏
   │                  ├─ 内部工具 ──▶ POST /api/internal/tools/call (botseat-server)
   │                  ├─ 沙箱/浏览器/桌面 ──▶ SandboxExecutionDriver (botseat-computer)
   │                  └─ 插件/MCP ──▶ DbPluginToolBridge (botseat-plugins，保留连接 ID 与权限门控)
   ├─ 批次执行：默认保持顺序执行；仅整批解包目标均为确认只读工具时并发
   └─ 空回复恢复提示：追加为尾部 user 角色 <system_reminder>（绝不追加 system 角色）
        ▼
[botseat-messaging::pure_rust_gateway + botseat-worker::model_provider]
   ├─ 对实际出站请求体计算 tools_sha / system_sha / frozen_prefix_sha
   ├─ Anthropic：≤ 4 个 cache_control: ephemeral 断点；OpenAI：prompt_cache_key（被拒当轮自动降级）
   └─ 上报 cache_read_tokens / cache_write_tokens / uncached_input_tokens / usage_unknown
        ▼
[apps/desktop 右栏事件刷新]
   └─ 订阅 routine.created / routine.updated / routine.deleted 推进 BotInspector.routinesRefreshSeq
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `scripts/check-tool-contracts.mjs` | 校验 `crates/botseat-core/assets/*.json`（直接维护的静态真源）的确定性序列化、键顺序排序、无动态日期文案及无 `FindTools` 旧工具名残留 | `crates/botseat-core/assets/*.json` | 校验报告与退出码 |
| `crates/botseat-core/src/tool_contracts.rs` | 加载静态资产、维护权威工具矩阵与 Tier 1/2/3 分层规则、提供可重建的 `FrozenToolPlan` 与出站 `PromptFingerprint` | 编译期 JSON 资产 | `ToolContractRegistry`、确定性渲染函数 |
| `crates/botseat-core/src/prompt_sections.rs` | 实现 `PromptSnapshotState`、Epoch 冻结快照、`SectionReceipt`、有界 LCS `<instructions_update>`、`<automation_status>`（含清空提醒）与 `<timestamp>` 格式化 | 上次快照、当前上下文可见性、实时段落 | 冻结文本、增量提醒、待条件回写回执 |
| `crates/botseat-worker/src/agent_loop/loop_runner.rs` | 静态 `FindTools`/`CallTool` 网关、基于出站历史可见性的去重、宽松 JSON 修复、透明解包（日志/语音标签/围栏/审批）、纯只读批次并发、尾部空回复恢复提示 | 冻结工具方案、模型回放历史、工具处理器 | 尾部工具结果与稳定请求序列 |
| `crates/botseat-worker/src/spec005/daemon_executor.rs` & `prompt_context.rs` | 生产压缩入口、Epoch 模型历史回放构建、四层上下文装配、`DbPluginToolBridge` Tier 3 目录接入、按 `(session_id, expected_epoch)` 条件回写 `prompt_snapshot` | DB 状态、会话快照、插件连接状态、当前时间 | 四层出站请求与持久化回执 |
| `crates/botseat-server/src/spec005/internal_tools.rs` & `routines.rs` & `outcome/routes.rs` | `UpdateRoutine` 全 7 动作、`UpdateSkill`/`ReadSkill`、`UpdateProfile`、`UpdateMemory` 双向参数适配、`TodoWrite(merge)`、`CreateOutcome(scheduled_once)` 桥接 `outcome_work_items`、`UpdateOutcome`/`QueryOutcomes`、`ReadTranscript`/`ReadAgentActivity`、插件管理工具路由 | `POST /api/internal/tools/call` | 统一结果 + DB 事务事件 |
| `crates/botseat-db/src/repos/spec005_memory.rs` & `spec005_chat.rs` & `spec005_routines.rs` & `spec005_skills.rs` | 永久忘记记忆作废 `prompt_snapshot` 冻结副本、条件 CAS 回写 `prompt_snapshot`、例程中文 slug 与暂停/恢复 `next_run_at` 重算、技能按 `id` 更新/删除 | 事务操作参数 | 一致持久化状态 |
| `crates/botseat-messaging/src/pure_rust_gateway.rs` & `crates/botseat-worker/src/model_provider.rs` | 多服务商缓存断点与 `prompt_cache_key` 发射、扩展字段被拒当轮自动降级、实际出站请求 `tools_sha`/`system_sha`/`frozen_prefix_sha` 与细分 usage 观测 | 标准化模型请求与 `PromptCacheHints` | 流式响应 + 缓存观测指标 |
| `apps/desktop/src/features/workspace/BotInspector.tsx` | 监听 `routine.*` 实时事件并递增 `routinesRefreshSeq`，驱动 `InspectorActivity` 无切页即时刷新 | Workspace 事件流 | 右栏定时任务列表即时更新 |

### 2.3 关键流程

#### 2.3.1 定时任务新建、同轮查询与实际触发流程

1. 用户发送“记住每天早上8点搜索新闻，并推送给我”。
2. Worker 装配四层请求：Layer 0 含冻结 Tier 1 `UpdateRoutine`（完整 7 动作）与 `## Routines` 平台规范；Layer 1 冻结含 `<skills_catalog>`（列出 `routines` 托管技能）与 `<preloaded_tool_schemas>`（含 `ReadSkill`）；Layer 3 随当前 `user` 消息追加 `<timestamp>`（用户本地时间与 IANA 时区）。
3. 模型可直接调用 `CallTool("builtin", "ReadSkill", { slug: "routines" })` 读取修订后的完整 `routines` 指南（或直接依据 `UpdateRoutine` Schema），随后调用 `UpdateRoutine(action="create", name="每日新闻早报", prompt="...", schedule="0 8 * * *")`。
4. 服务端校验 `schedule` 与用户时区，生成作用域内唯一非空 `slug`（中文名自动回退为稳定 slug 如 `routine-<short_uuid>`），事务内写入 `routines`、`routine_revisions` 与 `routine.created` 事件并唤醒订阅者；若同轮模型还调用 `UpdateRoutine(action="list")`，因顺序执行立即读到刚新建的例程。
5. 桌面端 `BotInspector` 收到 `routine.created` 推进 `routinesRefreshSeq`，打开中的右栏不切页立刻显示“每日新闻早报”；到点时 `spec005/routines.rs` 调度器按 `next_run_at` 真实触发执行。

#### 2.3.2 Tier 3 工具按需发现、去重与透明解包流程

1. 模型在冻结的 `<dynamic_tool_catalog>` 看到 `<namespace name="browser" tools="browser_navigate, ..." source="builtin" />` 或已授权 MCP `<namespace name="github" tools="..." status="ready" source="mcp" />`。
2. 模型调用 `FindTools({ namespace: "browser" })`：
   - 网关扫描**当前实际出站消息列表**，若已存在同一 `namespace` 且目录内容哈希未变的完整 `FindTools` `tool_result`，则返回紧凑复用提示；否则返回完整 JSON Schema 到尾部 `tool_result`。顶层 `tools` 数组全程 **0 字节变更**。
3. 模型调用 `CallTool({ namespace: "browser", toolName: "browser_navigate", arguments: { url: "..." } })`：
   - 网关先将 `arguments`（若是字符串化 JSON 则做一次宽松修复）与真实目标 `browser_navigate` 解包；
   - 校验角色白名单与权限门控，日志/语音标签/不可信输出包装全部按真实目标 `browser_navigate` 处理，但返回给模型的 `tool` 消息仍携带原始 `call_id`；
   - 同一批工具调用中，仅当**全部解包目标**均属于确认只读集合时才并发执行，否则按模型输出顺序逐个 `await`，确保兼容 Spec 004.1 的取消中断与结算语义。

#### 2.3.3 Epoch 模型历史回放、前缀冻结与永久删除穿透流程

1. 每轮开始前：若当前频道未压缩历史估算 token 达到阈值，在生产主循环调用 `maybe_compact_channel_context` 生成摘要并递增 `compaction_epoch`（同时保留既有 `compactionSummary`/`archiveId`/`throughSequence`）。
2. 加载 `context_sessions(bot_id, "channel", channel_id)`：
   - 统一 `context_sessions` 并发创建防重（在 `get_or_create_context_session` 使用 `ON CONFLICT` 幂等插入或唯一约束保护）；
   - 若 `prefixFreeze` 缺失或 `prefixFreeze.epoch != compaction_epoch`：渲染最新 `botInstructions`、`userInfo`（含 `<active_bots_data>`、`<skills_catalog>`、`<memory_data>`、`<dynamic_tool_catalog>` 与 Tier 2 `<preloaded_tool_schemas>`）及可重建 `toolPlan`，写入 `prompt_snapshot.prefixFreeze`。
   - 若 `prefixFreeze.epoch == compaction_epoch`：原样复用 `prefixFreeze`（包括从 `toolPlan` 重建完全一致的顶层 `tools` 数组），即使中途沙箱短暂离线或搜索配置变更也不改写顶层 `tools`（实际调用时由运行时返回清晰不可用错误）。
3. **Epoch 模型历史回放（Layer 2）**：
   - 不再仅靠 `channel_messages` 最近 20 条纯文本拼凑历史，而是在当前 `compaction_epoch` 内按确定性顺序回放 `prompt_snapshot` / `run_items` 与 `channel_messages` 组成的完整模型消息流（包含历史 user 消息连同其当时的 `<timestamp>` / 增量提醒、assistant 回复、tool_calls 与 tool_results），并设定明确的滑动截断边界（触及上限前优先触发 Compaction 换新 Epoch）。
   - **可见性耦合不变量**：判定是否省略 `<automation_status>`、`<instructions_update>` 或对 `FindTools` 去重时，不仅检查 `sectionReceipts`，还必须验证对应内容**确实仍在当前出站 Layer 2 消息列表中**；若不在则重新下发完整版本。
4. **尾部增量与条件回写（Layer 3）**：
   - 仅将 `<timestamp>` 与相对上次在上下文中可见状态有变化的 `<automation_status>`（全部删空时显式发送“当前没有任何定时任务”清空提醒）和 `<instructions_update>`（覆盖 Bot 指令、同伴列表、私有/共享记忆、群任务板/群目标、动态工具目录）附着于最新 `user` 消息尾部；
   - 仅当本轮正常完成（未被取消、且不是迟到旧轮）时，执行带 `WHERE id = $1 AND compaction_epoch = $2` 的条件 JSONB 合并更新，只更新 `prefixFreeze` 与 `sectionReceipts`，保留其他既有键。
5. **永久删除穿透作废**：
   - 当 `spec005_memory.rs` 执行 `forget_memory_fact` 永久删除记忆时，同一事务中清空受影响 Bot/用户关联 `context_sessions.prompt_snapshot` 里的 `prefixFreeze` 与 `sectionReceipts.memory`（或递增 `compaction_epoch`）；清空历史与 Spec 011 企业交接沿用新建/清空快照路径，确保被遗忘的事实下轮即从前缀彻底消失。

#### 2.3.4 一次性未来安排（`scheduled_once`）到点执行桥接流程

1. 机器人或用户调用 `CreateOutcome(kind="scheduled_once", title, description, scheduledAt, prepareAt?, prepareInstruction?, botId?)`（在对话中缺省 `botId` 时默认为当前调用 Bot）。
2. `botseat-server` 抽取共享创建服务函数，在写入 `outcomes`（状态 `scheduled`）的同一事务中，同步创建 `outcome_work_items` 记录：
   - 若提供了 `prepareAt`（且早于 `scheduledAt`），写入一条只读准备项（`scheduled_at = prepareAt`、指令为 `prepareInstruction`、`dedupe_key = "scheduled_once:{outcome_id}:rev{rev}:prepare"`）与一条主投递项（`scheduled_at = scheduledAt`、依赖准备项结果或超时仍准点投递、`dedupe_key = "scheduled_once:{outcome_id}:rev{rev}:deliver"`）；
   - 否则直接写入主投递 `outcome_work_items`（`executor_type = 'agent'`、`status = 'queued'`、`scheduled_at = scheduledAt`、执行 Bot 为目标 Bot、执行指令取 `description`、`dedupe_key = "scheduled_once:{outcome_id}:rev{rev}:deliver"`）。
3. `botseat-worker/src/outcome/scheduler.rs` 既有周期扫描按 `scheduled_at <= now()` 自动拾取并入队执行，经幂等键保证投递恰好一次。
4. 当 `UpdateOutcome` 改期或取消该 Outcome 时，同一事务递增调度版本号、将旧版本未执行的 `outcome_work_items` 标记为 `cancelled`，并在改期场景下按新版本写入新的 `scheduled_at` 调度项，确保旧时间绝不再执行。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6

- `crates/botseat-core/assets/{tool_contracts.json, platform_prompt.json, managed_skills.json}` & `scripts/check-tool-contracts.mjs`
- `crates/botseat-core/src/tool_contracts.rs` & `crates/botseat-core/src/prompt_sections.rs`
- `crates/botseat-core/src/memory/learning.rs`（清除残留 `DiscoverTools` 提示词）
- `crates/botseat-worker/src/agent_loop/loop_runner.rs`
- `crates/botseat-worker/src/spec005/{internal_tool_bridge.rs, prompt_context.rs, daemon_executor.rs, skills_catalog.rs, compaction.rs}`
- `crates/botseat-worker/src/plugins/{runtime_bridge.rs, event_poller.rs}`
- `crates/botseat-worker/src/model_provider.rs` & `crates/botseat-messaging/src/pure_rust_gateway.rs`
- `crates/botseat-server/src/spec005/{internal_tools.rs, routines.rs}` & `crates/botseat-server/src/outcome/routes.rs`
- `crates/botseat-db/src/repos/{spec005_chat.rs, spec005_memory.rs, spec005_routines.rs, spec005_skills.rs}`
- `apps/desktop/src/features/workspace/BotInspector.tsx`

### 3.2 数据结构

覆盖需求：1、3、4、5

#### 3.2.1 `ToolTier` 与权威工具分层清单

| 层级 | 命名空间与工具清单（前台单聊/群聊标准集） | 备注 |
| --- | --- | --- |
| **Tier 1（顶层直出，按 Epoch 冻结）** | `SendToUser`、`ReactToMessage`、`ReadChannelAttachment`、`RecallMemory`、`UpdateMemory`、`UpdateRoutine`、`UpdateSkill`、`WebSearch`（按冻结方案）、`WebFetch`、`Shell`/`ReadFile`/`WriteFile`/`ListDir`（按冻结方案）、`FindTools`、`CallTool` | 最多 15 个；由 `FrozenToolPlan` 确定性重建；轮内与同 Epoch 0 变更 |
| **Tier 2（`<preloaded_tool_schemas>` 零跳 `CallTool`）** | `builtin` 命名空间下的 `Task`、`StopSubagent`、`CreateOutcome`、`RequestUserForm`、`SendToAgent`、`TodoWrite`、`ReadSkill` | 完整 Schema 放于冻结首条 `user_info`；零发现往返直接 `CallTool("builtin", name, args)` |
| **Tier 3（`<dynamic_tool_catalog>` 极简索引 + `FindTools` 按需加载）** | • `builtin`：其余内置工具（`UpdateProfile`、`UpdateAvatar`、`RetireMemory`、`ListMemory`、`ListAgents`、`CreateAgent`、`UpdateAgent`、`ListSections`、`GetTokenUsage`、`CreateChannel`、`UpdateChannel`、`DisconnectChannel`、`CreateBotShareJson`、`CheckSubagent`、`MessageSubagent`、`UpdateOutcome`、`QueryOutcomes`、`TrackOutcome`、`CloseOutcome`、`CreateTodo`、`SuggestTodo`、`ReadTranscript`、`ReadAgentActivity`、`ListMachines`、`request_box_help`、`UpdateComputerNetworkPolicy`、`SearchPlugins`、`GetPlugin`、`GetMcpServerStatus`、`InstallPlugin`、`UninstallPlugin`、`AuthenticateMcpServer`、`AddMcpServer`、`RestartMcpServers`）<br>• `browser`：18 个 `browser_*` CDP 工具<br>• `desktop`：`Screenshot`、`Computer`<br>• `group_ops`（仅群聊）：群任务板与协调工具<br>• `enterprise`（仅企业模式）：企业模板与技能工具<br>• `<mcp_namespace>`（每个已授权连接器）：来自 `DbPluginToolBridge` 的外部工具 | 统一将插件管理工具归入 `builtin` 命名空间，与需求文档口径一致；仅在索引中列工具名，按需加载 Schema |

#### 3.2.2 `PromptSnapshotState`（存储于 `context_sessions.prompt_snapshot` JSONB）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `compactionSummary` | `Option<String>` | 否 | 既有摘要字段 | 严格保留既有键名与值，不覆盖 |
| `archiveId` / `throughSequence` | `Option<Value>` | 否 | 既有压缩位点字段 | 条件合并回写时原样保留 |
| `prefixFreeze` | `Option<PrefixFreezeSnapshot>` | 否 | 当前 Epoch 冻结快照：`{ epoch, botInstructions, userInfo, toolPlan, toolsSha, systemSha, prefixSha }` | 统一字段命名；`toolPlan` 保存可重建顶层 `tools` 的能力开关（如 `hasSandbox`, `hasWebSearch`, `isPrimary`, `channelKind`, `isEnterprise`），保证重建字节完全一致 |
| `sectionReceipts` | `BTreeMap<String, SectionReceipt>` | 否 | 各动态段（`automations`、`active_bots`、`memory_private`、`memory_shared`、`bot_instructions`、`group_board`、`group_goal`、`dynamic_catalog`）上次送达的文本哈希与 Epoch | 仅在满足 `expected_epoch` 且本轮未取消时回写 |
| `modelReplayLog` | `Option<Vec<ReplayTurnEntry>>` | 否 | 当前 Epoch 内的模型回放消息条目（含每轮尾部注入块、tool_calls、tool_results 及 `findToolsDelivered` 标记），带字节/条数上限 | Epoch 递增或永久删除作废时重置 |

#### 3.2.3 `PromptCacheHints` 与观测指标（传给 `botseat-messaging::pure_rust_gateway`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `cache_key` | `Option<String>` | 否 | OpenAI 兼容协议 `prompt_cache_key` | `bot:{bot_id}:ch:{channel_id}:ep:{epoch}` |
| `layer0_system_chars` | `usize` | 是 | Layer 0 与 Layer 1 的切分字节/字符边界 | 用于 Anthropic 拆分 `system` 数组块分别打断点 |
| `enable_breakpoints` | `bool` | 是 | 是否启用显式 `cache_control: ephemeral` 断点（上限 ≤ 4） | Anthropic 协议启用；其余协议省略 |
| `tools_sha` | `String` | 是 | **实际出站请求体**中 `tools` 的 SHA-256 前 16 位 | 每次请求实算并记录 |
| `system_sha` | `String` | 是 | **实际出站请求体**中 `system` 的 SHA-256 前 16 位 | 每次请求实算并记录 |
| `frozen_prefix_sha` | `String` | 是 | `tools + Layer 0 + Layer 1` 组合 SHA-256 前 16 位 | 每次请求实算并用于跨轮不变性断言 |
| `cache_usage` | `CacheUsageBreakdown` | 是 | `{ cache_read_tokens, cache_write_tokens, uncached_input_tokens, usage_unknown }` | 按 Anthropic / OpenAI / DeepSeek / Gemini 各自 usage 字段准确解析 |

### 3.3 接口契约

覆盖需求：2、3、5、6

#### 3.3.1 `FindTools`（静态顶层发现工具）

- 类型：LLM Tool（Worker 本地处理）
- 输入：`{ namespace?: string, toolName?: string, query?: string }`
- 输出：
  - `namespace + toolName`：完整 `{ namespace, tool, description, inputSchema }`；
  - 仅 `namespace`：若**当前出站请求历史中仍包含该命名空间同哈希的完整 `FindTools` 结果**，返回紧凑去重提示；否则返回完整工具 Schema 列表（未就绪 MCP 返回 `namespaceStatus` 与恢复指引）；
  - `query` 或空参：摘要检索结果（描述 ≤ 200 字符）。
- 校验：严禁修改顶层 `tools`；若目标属于 Tier 1 直出工具，提示直接调用。

#### 3.3.2 `CallTool`（静态顶层统一执行桥接工具）

- 类型：LLM Tool（Worker 透明解包路由）
- 输入：`{ namespace: string, toolName: string, arguments?: object }`（`arguments` 误传为 JSON 字符串时做一次宽松修复）
- 透明解包规则：
  - 解包得到真实 `(namespace, toolName, repaired_args)`；
  - 权限白名单、`DbPluginToolBridge` 连接归属与审批门控、不可信工具结果围栏（`browser_*` / `WebFetch` / `WebSearch` / 外部 MCP）、运行活动面板工具名与语音播报脱敏标签全部以真实 `toolName` 为准；
  - 协议回包 `tool_call_id` 保持原始模型 `call_id`，不破坏取消/结算逻辑。

#### 3.3.3 `UpdateRoutine`（`POST /api/internal/tools/call` 全量契约）

- 参数：
  - `action`（可选兼容）：`"create" | "get" | "list" | "update" | "pause" | "resume" | "delete"`；若未传 `action` 但传入了 `routineId`，自动兼容映射为 `action = "update"`。
  - `id` / `routineId`：`get`（单条）、`update`、`pause`、`resume`、`delete` 必填，支持 UUID 或当前 Bot 作用域内 `slug` 查找（若历史数据存在同名 slug 歧义，返回候选 UUID 列表要求按 UUID 指定）。
  - `name`、`prompt`、`schedule`、`trigger`（单个触发器对象或非空触发器数组）、`webhook`（`{ publicUrl?, key? }`）、`enabled`。
- 行为与细节：
  - `create`：支持中文名称生成稳定非空 `slug`（ASCII 归一化为空时生成 `routine-<short_uuid>`，同 Bot 冲突加短后缀），校验一次性固定日期并引导 `CreateOutcome(kind="scheduled_once")`，写入 `routines` + `routine.created` 事件并返回稳定 UUID。
  - `list`（或 `get` 无 `id`）：直接从数据库返回当前 Bot 全部例程的权威列表（含 `id`/`slug`/`name`/`schedule`/`enabled`/`nextRunAt`）。
  - `pause` / `resume`：`pause` 置 `enabled = false`；`resume` 置 `enabled = true` 并基于 `now()` 重新计算下一个未来的 `next_run_at`，避免恢复后立刻补跑暂停期间错过的触发。
  - 事件轮询与 webhook：`event_poller.rs` 同时匹配对象形态和数组形态的 `trigger_config`，webhook 入口校验 bearer key 后实际触发目标例程。

#### 3.3.4 `ReadSkill` 与 `UpdateSkill`

- `ReadSkill`（Tier 2 预装，零沙箱依赖）：
  - 输入：`{ slug?: string, id?: string }`（二选一）
  - 输出：按优先级检索托管只读技能（`managed_skills.json`）与数据库 `saved_skills`（Bot 私有 + 同所有者共享 + 已启插件只读技能），返回完整 `{ id, slug, name, scope, readOnly, description, body }`。
- `UpdateSkill`（Tier 1 直出）：
  - 输入：`{ action?: "write" | "delete", id?: string, slug?: string, name?: string, description?: string, body?: string, shared?: boolean }`（缺省 `action = "write"`）
  - 行为：`write` 传 `id`/`slug` 时更新已有可写技能，不传时新建并校验同作用域同名防重；拒绝修改/删除托管与插件只读技能；`delete` 删除指定用户技能。

#### 3.3.5 其余补齐内部工具契约

- `UpdateProfile`：支持 `name`、`description`、`title`、`avatar_shape`、`avatar_color`、`notify_on_updates`、`drafting_disabled` 及前台 DM 限定的 `identity`/`identity_append`。
- `UpdateMemory`：同时兼容原仓字段（`action: write|add|replace|forget`、`type: profile|journal|shared_profile|shared_journal`、`id`）与现行 Rust 字段（`scope: agent|user`、`tier: profile|note|log`、`logicalId`），明确映射 `shared_profile -> (user, profile)`、`shared_journal -> (user, log)`；执行 `forget` 时同步作废受影响会话的 `prefixFreeze` 与记忆回执。
- `TodoWrite`：新增 `merge?: boolean`（为 `true` 时按 `id` 增量合并更新，为 `false`/缺省时整体替换）。
- `CreateOutcome` / `UpdateOutcome` / `QueryOutcomes`（别名 `ListOutcomes`）：复用 `outcome/routes.rs` 核心逻辑，补齐 `scheduled_once` 到 `outcome_work_items` 的创建、改期、取消同步。
- `ReadTranscript`：支持 `in`（缺省当前频道；支持指定同所有者 Bot 主对话或当前 Bot 已派发子代理）、`limit`、`before`，返回按时间正序的脱敏可观测历史及 `next_before` 游标。
- `ReadAgentActivity`：返回同所有者下其他 Bot 主对话的近期活动摘要（不含当前 Bot 自身、不含群聊与私有推理）。
- 插件管理工具（归入 `builtin`）：`SearchPlugins`、`GetPlugin`、`GetMcpServerStatus`、`InstallPlugin`、`UninstallPlugin`、`AuthenticateMcpServer`、`AddMcpServer`、`RestartMcpServers`。

## 4. 数据与状态模型

### 4.1 数据关系

- `context_sessions`（1 条/Bot×通道）：持有 `compaction_epoch` 与 `prompt_snapshot`（承载 `prefixFreeze`、`sectionReceipts`、`modelReplayLog` 以及既有 `compactionSummary`/`archiveId`/`throughSequence`）。
- `routines` / `saved_skills` / `outcomes` / `outcome_work_items` / `plugin_connections`：真实业务真源。业务写操作不改写当前 Epoch 的 Layer 1，除永久忘记记忆、清空历史、企业交接必须作废冻结快照外，其余变化均通过 Layer 3 尾部增量通知模型。

### 4.2 状态流转（Epoch 冻结、回执与删除穿透生命周期）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Uninitialized` | 无 `prefixFreeze` 或存量旧记录 | 新建通道、旧库升级或永久删除穿透作废 | 首轮装配写入 `prefixFreeze(epoch)` |
| `FrozenSteady` | `prefixFreeze.epoch == compaction_epoch` 且上下文中已送达段与 DB 实时态一致 | 本轮正常完成并条件回写 `sectionReceipts` | 业务状态变化进入 `FrozenWithDelta`；压缩/清历史进入 `EpochBumped`；永久忘记进入 `InvalidatedByForget` |
| `FrozenWithDelta` | 前缀冻结不变，但实时状态与上下文可见状态有差 | 定时任务/记忆/同伴/群板/插件变化，或旧提醒已滑出回放窗口 | 本轮 Layer 3 发送完整/增量提醒，成功后按 `expected_epoch` 回写回到 `FrozenSteady` |
| `InvalidatedByForget` | 永久忘记记忆事务清空冻结记忆副本与记忆回执 | `forget_memory_fact` 事务提交 | 下轮自动重建不含已删除事实的新 `prefixFreeze` |
| `EpochBumped` | `compaction_epoch` 递增 | 生产路径触发 Compaction 或清空历史 | 新 Epoch 首轮重建全量快照并清空旧 `modelReplayLog` 与回执 |

## 5. 错误处理

### 5.1 错误类型

- `invalid_tool_args`：参数缺失、类型非法、宽松 JSON 修复失败或非法 cron/时间格式。
- `tool_not_found` / `namespace_not_found`：未知命名空间或工具名。
- `namespace_unavailable`：MCP 处于 `needsAuth`、`loading` 或 `error`（含 `disconnected`/`revoked`）。
- `tool_forbidden`：越权操作（删除 Bot、非主 Bot 建 Bot/查工作区用量、企业空间改模型、修改只读技能）。
- `slug_ambiguous`：历史数据存在重复例程 slug 时返回候选 UUID 列表。
- `provider_cache_rejected`：第三方兼容代理拒绝 `cache_control` 或 `prompt_cache_key` 扩展字段。

### 5.2 错误响应格式

```json
{
  "ok": false,
  "error_code": "invalid_tool_args",
  "message": "UpdateRoutine create requires 'name', 'prompt', and either 'schedule' or 'trigger'.",
  "hint": "Call ReadSkill({\"slug\":\"routines\"}) or FindTools to verify required parameters."
}
```

### 5.3 处理策略

1. **输入验证与参数修复**：`CallTool` 对字符串化 `arguments` 尝试一次宽松 JSON 修复；失败或参数校验不通过时返回具体缺失字段与自愈指引。
2. **业务规则错误**：`UpdateRoutine` 收到一次性固定日期时返回清晰指引改用 `CreateOutcome(kind="scheduled_once")`；运行态沙箱短暂离线但顶层工具冻结保留时，调用沙箱工具直接返回“沙箱暂不可用”而不改动顶层 `tools`。
3. **外部依赖与缓存降级**：MCP 不可用时清晰返回状态与 `AuthenticateMcpServer` 引导；若兼容代理因 `cache_control` 或 `prompt_cache_key` 返回 4xx 字段不支持错误，网关在**当前轮内**自动去除缓存扩展字段重试一次并记录告警，确保用户当轮仍正常收到回复。
4. **并发与取消安全**：条件回写 `prompt_snapshot` 校验 `compaction_epoch`；被取消或迟到旧轮丢弃回执写回，不污染新轮状态。

## 6. 正确性属性

### 6.1 属性 1：轮内与同 Epoch 出站前缀字节不变性

*对于任何* 同一 `compaction_epoch` 内的多步工具调用（含 `FindTools`、`CallTool`、沙箱短暂离线、空回复恢复重试）与跨轮连续对话（含普通新增记忆、新建定时任务，不含永久忘记/压缩），实际出站请求的 `tools_sha`、`system_sha`、`frozen_prefix_sha` 以及相邻请求的重叠历史前缀必须 100% 一致。

**验证需求：** 需求 3、需求 4、需求 5、非功能需求 1

### 6.2 属性 2：单一真源与逐动作路由一致性

*对于任何* 静态权威矩阵中状态为 `Implemented` 的工具，其 Schema 必须源自 `botseat-core/assets/tool_contracts.json`，并在服务端或沙箱中具备每个 `action` 枚举值的真实执行验证；动态 MCP 工具与运行时发现目录单独校验，不污染顶层 `tools`。

**验证需求：** 需求 1、需求 2、需求 6

### 6.3 属性 3：去重与省略的上下文可见性不变量

*对于任何* `FindTools` 去重短引用或 `<automation_status>` / `<instructions_update>` 的省略决策，必须以**当前实际出站请求消息列表中仍包含对应完整内容或最新状态**为必要条件；一旦旧内容因窗口截断或换 Epoch 不再位于出站消息中，系统必须重新下发完整内容。

**验证需求：** 需求 3、需求 4

### 6.4 属性 4：永久删除穿透不变量

*对于任何* 已通过 `forget_memory_fact` 永久删除的记忆事实，其原文不得再出现在后续任意一轮出站 LLM 请求的 `system`、`user_info`、`instructions_update` 或回放历史中。

**验证需求：** 需求 4（验收 4.4）

### 6.5 属性 5：只读并发与有状态顺序执行不变量

*对于任何* 同轮多工具调用批次，仅当全部解包后的真实目标工具均属于确认只读集合时才并发执行；只要包含任意写操作、页面变更或需审批工具，一律按模型输出顺序逐个 `await`，且协议回包严格匹配原始 `call_id`。

**验证需求：** 需求 3（验收 3.4）

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：最终生效资产加载、跨日无漂移确定性校验、`FrozenToolPlan` 重建、`PromptFingerprint`、有界 LCS Diff、`<automation_status>` 含清空提醒、`<timestamp>` 时区与间隔提示、清理 `learning.rs` 残留提示。
- `botseat-worker`：`FindTools`/`CallTool` 透明解包（日志/语音/围栏/原始 `call_id`）、宽松 JSON 修复、基于出站历史可见性的去重、纯只读并发与有状态顺序执行、空回复尾部恢复提示、多步 `FindTools -> CallTool` 与沙箱离线场景下 `tools_sha`/`system_sha` 恒定断言。
- `botseat-messaging`：Anthropic ≤ 4 断点生成（且空回复尾部消息不再拼回顶部 `system`）、OpenAI `prompt_cache_key` 注入、兼容代理拒绝扩展字段时的当轮自动降级重试、各协议 `cache_read_tokens`/`cache_write_tokens`/`uncached_input_tokens`/`usage_unknown` 解析。
- **分层 Contract Parity 守卫测试**：阶段 3 校验静态内置与沙箱契约（含 Spec 016/018/011 参数回放保护）；阶段 4 补充动态 MCP 目录与状态映射校验。

### 7.2 集成测试（一次性临时 PG17 容器：显式传参调用 `bash scripts/test-db.sh`）

- `UpdateRoutine` 全 7 动作（含中文名 slug、兼容旧 `routineId`、暂停/恢复重算 `next_run_at`、触发器数组与 webhook 触发、周期任务真实触发一次）。
- `UpdateSkill`（增/按 `id` 覆写/同名拒重/删）与 `ReadSkill`（无沙箱读取托管/共享/私有/插件技能正文）、`UpdateMemory` 原仓与现行字段双向兼容 + `forget_memory_fact` 穿透作废冻结快照验证。
- `CreateOutcome(scheduled_once)` 创建 `outcome_work_items`、经 `outcome/scheduler.rs` 到点真实触发且仅投递一次、改期/取消后旧时间不再触发；`ReadTranscript`（`in` 作用域与分页）与 `ReadAgentActivity`。
- 三轮跨轮请求级前缀回归测试（参照 `rakazo` `prompt-cache-prefix.postgres.test.ts`）：首轮发现工具、次轮无变更续用、第三轮跨历史窗口，直接断言相邻出站请求的 `tools`、`system` 与历史前缀；覆盖生产压缩触发、条件回写防迟到覆盖及删除最后一条例程的清空提醒。
- `DbPluginToolBridge` 收口至 Tier 3 后的连接状态映射（`Ready`/`NeedsAuth`/`Disconnected`/`Revoked`）、多账号消歧、审批门控与调用测试。

### 7.3 端到端业务实机验收（黄金对话用例与缓存基线）

在真实运行环境执行 10 条黄金对话用例与 1 组固定缓存基线实验，全部证据写入 `docs/20261224-实机验收记录.md`：

1. **新建每日定时任务 + 右栏实时可见 + 真实触发**（原话“记住每天早上8点搜索新闻，并推送给我”，保持右侧“定时任务”栏打开不切页确认即时出现；另建一条近期测试例程验证到点真实执行一次）。
2. **定时任务查询、修改、暂停、恢复与删除**（验证 `UpdateRoutine` 全闭环、暂停后跳过错过槽位、删空后 `<automation_status>` 清空提醒及右栏不切页同步）。
3. **一次性未来提醒真实执行与改期取消**（“几分钟后提醒我...”验证 `CreateOutcome(scheduled_once)` 到点投递一次，另测改期/取消后旧时间不触发）。
4. **技能读取、创建、覆写与删除**（无沙箱读取 `routines` 托管技能正文，创建/覆写/删除用户技能并验证防重）。
5. **跨轮前缀缓存基线实测**（固定模型、工具集与 3 轮对话脚本：记录改前基线 vs 改后冷启动、预热后连续 3 轮含新增记忆/定时任务、以及 Epoch 切换首轮；核对 `tools_sha`/`system_sha`/`frozen_prefix_sha` 100% 恒定与预热样本缓存命中率 ≥ 85%）。
6. **永久忘记记忆穿透验证**（新增一条记忆 → 要求永久忘记 → 检查下轮实际出站请求中完全不含该事实原文）。
7. **Tier 2 零跳直达**（派子代理或弹交互表单，验证零 `FindTools` 直接 `CallTool`）。
8. **Tier 3 浏览器按需发现与跨轮续用**（首轮 `FindTools("browser")` → `CallTool`，验证 `tools_sha` 0 变更；次轮继续使用不重复刷屏）。
9. **插件/MCP 对话发现、状态提示与调用**（验证顶层 `tools` 不含插件工具，经 `FindTools`/`CallTool` 完成授权插件调用与未认证引导）。
10. **同轮写读顺序与权威列表**（指令“新建一个定时任务并立刻把当前所有定时任务列给我”，验证 `UpdateRoutine(create)` + `UpdateRoutine(list)` 顺序执行且列表包含刚新建条目；另附历史回溯 `ReadTranscript`/`ReadAgentActivity` 验证）。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.1、§3.1、§6.2 | 跨日确定性导出脚本校验 + 分层 Contract Parity 守卫测试 + 用例 #4 |
| `requirements.md` 需求 2 | `design.md` §2.3.1、§2.3.4、§3.3.3–§3.3.5 | 定向 PG17 集成测试 + 用例 #1–#4、#10 |
| `requirements.md` 需求 3 | `design.md` §2.3.2、§3.2.1、§3.3.1–§3.3.2、§6.1、§6.5 | `loop_runner` 单测 + 用例 #7、#8、#10 |
| `requirements.md` 需求 4 | `design.md` §2.3.3、§3.2.2、§4.2、§6.1、§6.3、§6.4 | `prompt_sections` 单测 + 三轮 PG17 前缀回归 + 用例 #5、#6 |
| `requirements.md` 需求 5 | `design.md` §3.2.3、§5.3、§6.1 | `pure_rust_gateway` 协议/降级单测 + 用例 #5 改前后基线实测 |
| `requirements.md` 需求 6 | `design.md` §2.1、§3.2.1、§3.3.5 | `spec010_plugins_worker_pg` 集成测试 + 用例 #9 |

## 8. 风险与待确认项

### 8.1 风险

- **第三方 OpenAI 兼容代理不接受缓存扩展字段**：在 `pure_rust_gateway.rs` 中实现识别字段拒绝 4xx 后的本轮自动剥离重发，确保不影响可用性。
- **弱模型在 `CallTool` 中把 `arguments` 传为 JSON 字符串**：参照原仓 `apps/computer/src/dynamic-tool-argument-repair.js` 在 Rust 中实现宽松 JSON 修复，并配合精确报错提示自愈。
- **模型回放日志体积膨胀**：在 `modelReplayLog` 设置明确条数/字节上限，并接入生产路径 `maybe_compact_channel_context` 在逼近窗口前平滑切换 `compaction_epoch`。

### 8.2 待确认项

- **无产品决策阻塞**：所有架构边界、工具分层、缓存策略与企业隔离均已定型。实机验收阶段由执行者从已授权且返回缓存 usage 的模型中选取固定基线模型，并在 `docs/20261224-实机验收记录.md` 中完整记录模型名、协议与采样条件即可。
