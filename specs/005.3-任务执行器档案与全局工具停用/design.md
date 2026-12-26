# 设计文档 - 任务执行器档案与全局工具停用

状态：DONE

## 1. 概述

### 1.1 目标

- 在 `botseat-core` 建立与 `OutcomeGo` 契约完全对齐的 `TaskConfiguration` / `ExecutorProfile` 纯领域模型、校验、脱敏及工具停用匹配规则；
- 复用 `03 system_settings(namespace = 'tasks')` 持久化配置，并通过迁移 `0009_subagent_executor_profile.sql` 在 `subagents` 上固化分派时刻解析的执行器档案快照；
- 在 `botseat-server` 提供 `GET/PATCH /api/server-settings/tasks`（含 `/api/v0/` 自动重写），完整实施模型目录校验、企业空间 403 门控与变更后 Epoch 刷新；
- 在 `botseat-worker` 将 `graphicalAvailable` 与 `disabledToolIdentifiers` 冻结进 `FrozenToolPlan`（保护 Spec 004.2 KV Cache 前缀稳定），并在子代理执行时应用档案对应的 `providerId` / `modelId` / `reasoning`；
- 在 `apps/desktop` 新增「任务与执行器」设置面板（双语 `zh-CN`/`en-US`，企业空间隐藏模型选择）。

### 1.2 覆盖需求

- `requirements.md` 需求 1：契约与严格校验
- `requirements.md` 需求 2：HTTP API、模型核验与 PG17 持久化
- `requirements.md` 需求 3：企业空间模型治理与严格隔离
- `requirements.md` 需求 4：运行时执行器档案路由与图形化开关生效
- `requirements.md` 需求 5：全局工具停用生效与 Prompt Cache 前缀稳定
- `requirements.md` 需求 6：桌面端任务设置界面与双语国际化

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core` 零 IO / 零网络、`botseat-db` SQLx PG17、`botseat-server` Axum、`botseat-worker` 原生 Agent Loop）
- 前端：React 19 + TypeScript + Tailwind + Vitest（`apps/desktop`）
- 数据存储：PostgreSQL 17（`system_settings` 与新增 `0009_subagent_executor_profile.sql` 迁移）
- 规范红线：遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md` 与 `docs/development/20261215-BotSeat与Hub双仓协作规范.md`

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    UI["Desktop Settings\nTasksSection.tsx"] -->|"GET/PATCH /api/v0/server-settings/tasks"| SRV["botseat-server\ntask_settings.rs"]
    SRV -->|"WorkspaceModelGuard\nparse_task_configuration"| CORE["botseat-core\ntask_config.rs"]
    SRV -->|"verify provider/model"| P_REPO["InferenceProviderRepo"]
    SRV -->|"read/write tasks"| T_REPO["TaskSettingsRepo\nsystem_settings('tasks')"]
    SRV -->|"bump epoch on tool/graphical change"| CS["context_sessions"]
    SRV_TOOL["botseat-server\ninternal_tools.rs (Task & guards)"] --> T_REPO
    SRV_TOOL -->|"persist resolved profile snapshot"| SUB["subagents table"]
    WRK["botseat-worker\ndaemon_executor.rs"] --> T_REPO
    WRK -->|"freeze per epoch"| FTP["FrozenToolPlan\n(disabled_tool_identifiers, graphical_available)"]
    WRK -->|"filter catalog at build time"| LOOP["NativeAgentLoop\nDynamicToolCatalog"]
    WRK -->|"provider/model/reasoning override"| MP["RoutedModelTurnProvider"]
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/subagent/task_config.rs` | `TaskConfiguration`/`ExecutorProfile` 类型、严格/宽松解析、工具停用匹配、执行器档案解析与提示词渲染 | 原始 JSON / 工具名 / 子代理类型 | 强类型配置、布尔判定、解析后推理参数、Layer 1 提示词块 |
| `crates/botseat-core/src/model_governance/guard.rs` | `assert_task_settings_writable`、`sanitize_task_configuration_view` | `SpaceType`、请求体或配置 | `403 enterprise_model_managed_by_hub` 或脱敏视图 |
| `crates/botseat-core/src/tool_contracts.rs` | `FrozenToolPlan` 新增 `graphical_available` 与 `disabled_tool_identifiers` | Epoch 构建上下文 | 确定性可反序列化冻结计划 |
| `crates/botseat-db/src/repos/task_settings.rs` | `TaskSettingsRepo`（读写 `system_settings('tasks')`、保留历史键、必要时推进 Epoch） | `TaskConfiguration` | 持久化配置 + 是否触发工具集变更 |
| `crates/botseat-db/migrations/0009_subagent_executor_profile.sql` | `subagents` 表新增 `executor_profile`、`inference_provider`、`inference_reasoning` 可空列 | SQL 迁移 | 向后兼容的表结构 |
| `crates/botseat-server/src/model_gateway/task_settings.rs` | `GET/PATCH /api/server-settings/tasks` 路由处理与服务商/模型校验 | HTTP 请求、`AppState` | HTTP 200/400/403 JSON 响应 |
| `crates/botseat-server/src/spec005/internal_tools.rs` | 内部工具停用守卫、`Task` 档案解析、企业 403 守卫、`graphicalAvailable == false` 409 拒绝 | `POST /api/internal/tools/call` | 工具结果或错误 |
| `crates/botseat-worker/src/spec005/{internal_tool_bridge,daemon_executor,prompt_context,relay,executor}.rs` & `agent_loop/loop_runner.rs` & `model_provider.rs` | Epoch 冻结工具过滤、档案提示词注入、子代理多服务商/模型/推理等级路由 | `TaskConfiguration`、`SubagentTurnRequest` | 过滤后的静态目录与定向推理请求 |
| `apps/desktop/src/features/settings/TasksSection.tsx` | 桌面/托管 Web 设置面板（个人/企业分支 + 双语） | `WorkspaceApi`、`isEnterprise`、`locale` | 任务配置管理界面 |

### 2.3 关键流程

#### 2.3.1 保存任务设置（`PATCH /api/server-settings/tasks`）

1. 先调用 `WorkspaceModelGuard::assert_task_settings_writable(space_type, &body)`；企业空间若包含非空 `executorProfiles`、`defaultExecutorProfile` 或纯 `executorProfiles` 写请求，直接返回 `403 enterprise_model_managed_by_hub`。
2. 调用 `parse_task_configuration(&body)` 执行全量结构与正则校验，失败返回 `400 invalid_task_settings`。
3. 个人空间遍历 `executorProfiles`，逐一查询 `InferenceProviderRepo` 验证 `providerId` 已连接且启用、`modelId` 存在于目录（当目录非空时）、`reasoning` 与上下文参数合法；任一失败即中止且不落库。
4. 企业空间调用 `sanitize_task_configuration_view` 强制清空 `executorProfiles` 与 `defaultExecutorProfile`。
5. `TaskSettingsRepo::save_task_configuration` 在单事务内读取旧值并合并写回 `system_settings(namespace = 'tasks')`（保留 `activity_digests` 等非任务配置历史键）。若 `disabled_tool_identifiers` 或 `graphical_available` 相比旧值发生变化，同事务推进 `context_sessions.compaction_epoch = compaction_epoch + 1` 并移除 `prompt_snapshot->'prefixFreeze'`。
6. 写入 `settings.tasks.updated` 事件并触发 `state.wakeup.notify()`，返回最终脱敏 JSON。

#### 2.3.2 前台对话与子代理/例程工具停用过滤（Epoch 级冻结）

1. 前台回合开始时读取 `TaskConfiguration`（经企业脱敏）。
2. 若当前 `compaction_epoch` 已有有效 `PrefixFreezeSnapshot`，直接复用其 `FrozenToolPlan`（包含冻结时的 `graphical_available` 与 `disabled_tool_identifiers`），确保同 Epoch 跨轮 `tools_sha`/`system_sha`/`frozen_prefix_sha` 100% 字节一致。
3. 若为新 Epoch，将 `task_cfg.graphical_available.unwrap_or(true)` 与 `disabled_tool_identifiers` 冻结进 `FrozenToolPlan`，并将 `supports_browser`/`supports_screen` 与 `graphical_available` 做逻辑与。
4. `build_internal_tool_plan_with_frozen`、`render_dynamic_tool_catalog_with_caps` 与 `NativeAgentLoop`（通过 `AgentTurnConfig.disabled_tools`）统一调用 `is_task_tool_enabled` 剔除停用工具；`CallTool` 执行前再次校验，拒绝任何停用目标工具。
5. 子代理、例程与做梦/巩固回合在回合目录构建期同样加载 `disabled_tool_identifiers` 并过滤全部静态、内部与插件工具。

#### 2.3.3 执行器子代理分派与模型路由

1. 主机器人调用 `Task` 时，服务端读取 `TaskConfiguration`：
   - 若 `subagent_type == computerUse` 且 `graphical_available == Some(false)`，返回 `409 graphical_worker_unavailable`。
   - 若企业空间携带 `model` / `executorProfile` / `executor_profile`，返回 `403 enterprise_model_managed_by_hub`。
   - 个人空间对 `executor` / `knowledgeWork` 子代理：优先检查 `executorProfile`/`executor_profile`（不存在则 `400 invalid_executor_profile`），其次检查 `model` 是否命中某个已配置档案名，若均未提供则回退到 `defaultExecutorProfile`。
2. 命中档案时，将 `(executor_profile, inference_provider, model = model_id, inference_reasoning)` 持久化到 `subagents` 表；未命中档案但传入自由 `model` 时保持原有 `model` 透传兼容。
3. Worker `relay.rs` 将快照传入 `SubagentTurnRequest`，`daemon_executor.rs::execute_subagent_turn` 组装 `TurnModelContext`（新增 `provider_override` 与 `reasoning_override`），`RoutedModelTurnProvider::open_personal_stream` 据此加载对应服务商凭据、模型与推理等级发起流式推理；企业空间始终忽略一切覆盖，走 Hub 托管。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6

- `TaskConfiguration` / `ExecutorProfile`（`botseat-core`）
- `TaskSettingsRepo`（`botseat-db`）
- `task_settings` 路由处理器（`botseat-server`）
- `FrozenToolPlan` + `AgentTurnConfig.disabled_tools` + `TurnModelContext` 多服务商覆盖（`botseat-worker`）
- `TasksSection` 桌面设置组件（`apps/desktop`）

### 3.2 数据结构

覆盖需求：1、2、4

#### 3.2.1 `ExecutorProfile`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `name` | `String` | 是 | 档案唯一标识 | `^[a-z][a-z0-9_-]{0,63}$`，列表内唯一 |
| `description` | `String` | 是 | 给主机器人阅读的档案适用说明 | trim 后非空，原长度 `<= 500` |
| `providerId` | `String` | 是 | 推理服务商 ID | trim 后转小写，匹配 `^[a-z0-9][a-z0-9._-]{0,127}$`，个人空间须已连接且启用 |
| `modelId` | `String` | 是 | 模型 ID | trim 后非空，禁止 `\r` / `\n` / `\0`，目录非空时须存在于该服务商目录 |
| `reasoning` | `ReasoningLevel` | 是 | 推理强度 | 必填，`off \| minimal \| low \| medium \| high \| xhigh \| max`（缺失时严格校验返回 `400 invalid_task_settings`，仅兼容库内旧记录回退 `medium`） |
| `contextWindowLimit` | `Option<i64>` | 否 | 上下文窗口覆盖 | `>= 16000` 且不超过模型上限 |
| `compactionThresholdPercent` | `Option<i32>` | 否 | 压缩阈值百分比 | `50..=95` |

#### 3.2.2 `TaskConfiguration`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `executorProfiles` | `Vec<ExecutorProfile>` | 是 | 执行器档案列表 | 最多 20 项 |
| `defaultExecutorProfile` | `Option<String>` | 否 | 默认执行器档案名 | 存在时必须等于某个 `executorProfiles[].name` |
| `graphicalAvailable` | `Option<bool>` | 否 | 图形化/浏览器子代理可用性 | 默认视为 `true` |
| `disabledToolIdentifiers` | `Option<Vec<String>>` | 否 | 全局停用工具标识符列表 | 最多 100 项，元素匹配 `^[A-Z][A-Z0-9_]{0,63}$`，去重 |

#### 3.2.3 `subagents` 新增列（`0009_subagent_executor_profile.sql`）

| 列名 | SQL 类型 | 可空 | 说明 |
| --- | --- | --- | --- |
| `executor_profile` | `TEXT` | 是 | 分派时命中的执行器档案名 |
| `inference_provider` | `TEXT` | 是 | 分派时解析出的服务商 ID |
| `inference_reasoning` | `TEXT` | 是 | 分派时解析出的推理等级 |

### 3.3 接口契约

覆盖需求：1、2、3、4、5

#### 3.3.1 `GET /api/server-settings/tasks`（别名 `/api/v0/server-settings/tasks`）

- 类型：HTTP GET
- 输入：无
- 输出：HTTP 200，`TaskConfiguration` JSON（缺省为 `{"executorProfiles":[]}`；企业空间强制 `executorProfiles: []` 且省略 `defaultExecutorProfile`）
- 错误：数据库异常返回 500

#### 3.3.2 `PATCH /api/server-settings/tasks`（别名 `/api/v0/server-settings/tasks`）

- 类型：HTTP PATCH
- 输入：`TaskConfiguration` JSON
- 输出：HTTP 200，保存并脱敏后的 `TaskConfiguration` JSON
- 校验：严格按 §3.2 校验 + 个人空间服务商/模型目录校验
- 错误：
  - `403 enterprise_model_managed_by_hub`（企业空间写模型/档案字段）
  - `400 invalid_task_settings`（结构、正则、长度、重复名、悬空默认档案）
  - `400 provider_not_connected` / `model_not_in_catalog` / `invalid_reasoning_level`（个人空间模型核验失败）

#### 3.3.3 工具停用匹配契约（`is_task_tool_enabled` / `is_task_tool_enabled_in_namespace`）

- 输入：`disabled_ids: &BTreeSet<String>`, `namespace: &str`, `tool_name: &str`
- 规则：
  1. 若 `disabled_ids` 为空，直接返回 `true`；
  2. `"Computer"` 同时匹配 `"OPENAI_COMPUTER_USE"` 与 `"COMPUTER"`；
  3. `"AwaitShell"` 在 `"SHELL"` 被停用时亦视为停用；
  4. 任意工具名生成直接大写形式（非字母数字转 `_`，如 `browser_click` -> `BROWSER_CLICK`、`WebSearch` -> `WEBSEARCH`）与驼峰转全大写蛇形形式（如 `WebSearch` -> `WEB_SEARCH`、`ReadFile` -> `READ_FILE`），以及带命名空间前缀的裸工具名，任一命中 `disabled_ids` 即返回 `false`；
  5. 当在命名空间上下文（`<dynamic_tool_catalog>`、`available_categories`、`FindTools`、`CallTool`）检查不含 `:` 的裸工具名时，同时校验 `{namespace}:{tool_name}`（如 `GITHUB_CREATE_ISSUE` 禁用 `github` 命名空间下的裸名 `create_issue`）。

## 4. 数据与状态模型

### 4.1 数据关系

- `system_settings(namespace = 'tasks')` 为全局单例配置行；
- `context_sessions.prompt_snapshot.prefixFreeze.toolPlan` 保存每个会话在当前 Epoch 冻结的 `graphicalAvailable` 与 `disabledToolIdentifiers`；
- `subagents` 记录每次 `Task` 分派时刻解析出的 `executor_profile` / `inference_provider` / `model` / `inference_reasoning` 快照，不受后续设置变更回溯篡改。

### 4.2 状态流转

| 场景 | 触发条件 | Epoch 变化 | 运行时行为 |
| --- | --- | --- | --- |
| 同 Epoch 常规对话 | 任务设置未改 | 不变 | 复用 `FrozenToolPlan`，`tools_sha` / `system_sha` 零漂移 |
| 修改 `executorProfiles` / `defaultExecutorProfile` | `PATCH /api/server-settings/tasks` | 不强制递增 Epoch | Layer 3 `<instructions_update>` 增量同步档案列表，新分派子代理立即使用新档案 |
| 修改 `disabledToolIdentifiers` 或 `graphicalAvailable` | `PATCH /api/server-settings/tasks` | 递增 `compaction_epoch` 并清除 `prefixFreeze` | 下一轮开启新 Epoch 重建冻结目录，停用工具立即消失且后续轮次重新保持前缀稳定 |

## 5. 错误处理

### 5.1 错误类型

- `invalid_task_settings`（HTTP 400）：请求体结构、字段名、数组上限、正则或引用校验失败；
- `provider_not_connected` / `model_not_in_catalog` / `invalid_reasoning_level`（HTTP 400）：执行器档案引用的服务商/模型/推理等级不可用；
- `enterprise_model_managed_by_hub`（HTTP 403）：企业空间尝试写入执行器档案或子代理模型覆盖；
- `invalid_executor_profile`（HTTP 400）：`Task` 显式指定不存在的 `executorProfile`；
- `graphical_worker_unavailable`（HTTP 409）：`graphicalAvailable == false` 时尝试分派 `computerUse` 子代理；
- `tool_disabled`（HTTP 403 / Tool error）：尝试直接或经 `CallTool` 调用已被全局停用的工具。

### 5.2 错误响应格式

遵循 `botseat-server` 既有 `ApiError` 统一 JSON 信封：

```json
{
  "error": {
    "code": "invalid_task_settings",
    "message": "The default executor profile must name one of the configured profiles"
  }
}
```

### 5.3 处理策略

1. 输入校验与模型验证全在写库前执行，任一失败保证原子不落库；
2. 读取 `system_settings('tasks')` 时对历史无关键宽容，避免阻断正常对话启动；
3. 工具停用在目录构造期与执行期双重生效，即便模型幻觉调用停用工具也能优雅返回错误结果而非崩溃。

## 6. 正确性属性

### 6.1 属性 1：验证失败原子性

*对于任何* `PATCH /api/server-settings/tasks` 请求，只要任一 `executorProfile` 格式或服务商/模型校验失败，数据库中的既有 `system_settings('tasks')` 值与版本均不得发生任何变更。

**验证需求：** 需求 1、需求 2

### 6.2 属性 2：同 Epoch 前缀缓存字节恒定性

*对于任何*同一 `compaction_epoch` 内未修改停用工具配置的连续多轮对话，`tools_sha`、`system_sha`、`frozen_prefix_sha` 必须 100% 字节一致。

**验证需求：** 需求 5

### 6.3 属性 3：企业空间零模型泄露与零模型写入

*对于任何* `SpaceType::Enterprise` 空间请求，`GET /api/server-settings/tasks` 返回的 `executorProfiles` 恒为空且无 `defaultExecutorProfile`；任何写 `executorProfiles` / `defaultExecutorProfile` 或 `Task(model/executorProfile)` 恒返回 `403 enterprise_model_managed_by_hub`；桌面端 DOM 不渲染任何执行器模型选择器。

**验证需求：** 需求 3、需求 6

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`parse_task_configuration` 边界用例、企业守卫与脱敏、`is_task_tool_enabled` 映射（含 `Computer`->`OPENAI_COMPUTER_USE` 与 `SHELL`->`AwaitShell`）、档案解析与提示词渲染、`FrozenToolPlan` 向后兼容反序列化。

### 7.2 集成测试（临时 PG17 容器）

- `botseat-server`：个人空间 GET/PATCH 全链路、验证失败不脏写、服务商/模型核验、企业空间 403/脱敏与允许非模型字段写入、`Task` 档案解析/默认档案/无效档案 400/`graphicalAvailable=false` 409、停用内部工具拒绝；
- `botseat-worker`：停用工具在 Tier 1/2/3 与 `FindTools`/`CallTool` 中完全不可见、子代理按档案路由到不同服务商/模型/推理等级、同 Epoch 跨轮前缀哈希 100% 稳定与设置变更后新 Epoch 立即生效。

### 7.3 前端组件测试

- `apps/desktop`（Vitest）：个人空间增删改执行器档案/默认档案/图形开关/停用工具并保存；企业空间隐藏全部执行器模型控件但可保存非模型项；`zh-CN` / `en-US` 双语文案检查。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §3.2、§5.1 | `cargo test -p botseat-core task_config` |
| 需求 2 | §2.3.1、§3.3.1–3.3.2 | `bash scripts/test-db.sh -p botseat-server --test spec005_3_task_settings` |
| 需求 3 | §2.3.1、§6.3 | `bash scripts/test-db.sh -p botseat-server --test spec005_3_task_settings` |
| 需求 4 | §2.3.3、§3.2.3 | `bash scripts/test-db.sh -p botseat-server --test spec005_3_task_settings` + `botseat-worker` 测试 |
| 需求 5 | §2.3.2、§3.3.3、§6.2 | `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity` + `spec005_3` 测试 |
| 需求 6 | §2.2、§6.3 | `cd apps/desktop && npm run typecheck && npm test` |

## 8. 风险与待确认项

### 8.1 风险

- **风险 1**：旧版 `system_settings(namespace = 'tasks')` 可能带有归档迁移留下的 `activity_digests` 键。**缓解**：读取时只提取已知配置键，写入时以 JSONB 合并方式保留无关历史键。
- **风险 2**：若停用工具直接修改已有 Epoch 的顶层 `tools`，会击穿 Prompt Cache。**缓解**：通过 `FrozenToolPlan` 按 Epoch 冻结，仅在用户保存新的停用工具或图形化开关时推进 `compaction_epoch` 并清空 `prefixFreeze`。

### 8.2 待确认项

- 无阻塞待确认项；与参考实现及项目规范完全对齐。
