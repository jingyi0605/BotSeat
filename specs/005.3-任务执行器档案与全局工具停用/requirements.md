# 需求文档 - 任务执行器档案与全局工具停用

状态：DONE

## 简介

在父级 Spec 005（`FP-035` 子代理分派）中，BotSeat 已支持 5 类标准子代理（`executor`、`knowledgeWork`、`computerUse`、`videoReview`、`watchVideo`），但尚未落地全局任务设置（`/api/server-settings/tasks`）、执行器推理档案、图形化子代理开关以及全局工具停用列表。这导致：

- 个人空间用户无法为不同复杂度的后台执行任务配置轻量/强力执行器模型档案与默认档案；
- 运维或用户无法按需全局停用高风险或不需要的工具（如 `SHELL`、`BROWSER_CLICK`、`OPENAI_COMPUTER_USE`）；
- 历史迁移表 `botseat_task_settings` 虽已在归档导出器中折叠至 `system_settings(namespace = 'tasks')`，但运行时无任何读写、路由与前端入口。

本规格补齐上述全链路能力（契约、PG17 持久化、服务端 API、Worker 运行时与前缀缓存稳定过滤、桌面端双语设置页）。

## 术语表

- **System**：BotSeat Rust 后端（`botseat-core`、`botseat-db`、`botseat-server`、`botseat-worker`）与桌面/托管 Web 前端（`apps/desktop`）。
- **TaskConfiguration**：存储在 `system_settings(namespace = 'tasks')` 中的全局任务配置对象，包含 `executorProfiles`、`defaultExecutorProfile`、`graphicalAvailable`、`disabledToolIdentifiers`。
- **ExecutorProfile**：具名子代理推理配置档案，包含 `name`、`description`、`providerId`、`modelId`、`reasoning`（以及可选的 `contextWindowLimit`、`compactionThresholdPercent`）。
- **Compaction Epoch**：会话上下文压缩纪元（`context_sessions.compaction_epoch`）。同一 Epoch 内顶层 `tools` 与 Layer 0/1 系统前缀必须保持 100% 字节级恒定。
- **Enterprise Space**：连接 BotSeat Hub 的企业工作空间，模型与凭据完全由 Hub 托管。

## 范围说明

### In Scope

- `TaskConfiguration` / `ExecutorProfile` 纯契约数据结构、严格校验与脱敏逻辑；
- `GET /api/server-settings/tasks` 与 `PATCH /api/server-settings/tasks`（兼容 `/api/v0/server-settings/tasks`），与 `OutcomeGo` 保持一致的 JSON 形态；
- PG17 `system_settings(namespace = 'tasks')` 持久化与 `subagents` 执行器档案/推理快照字段迁移；
- `Task` 子代理分派与 Worker 执行时解析所选/默认执行器档案（模型、服务商、推理等级）并校验 `graphicalAvailable`；
- 在目录构建期（每 Epoch 冻结一次）全局过滤 `disabledToolIdentifiers`，严禁暴露停用工具给机器人（涵盖 Tier 1 直出、Tier 2 预载、Tier 3 动态目录、`FindTools`、`CallTool` 及服务端内部工具路由）；
- 桌面端设置页「任务与执行器」区块（`zh-CN` / `en-US` 双语，企业空间隐藏全部模型与执行器档案配置）；
- 单元测试、临时 PG17 集成测试、前缀缓存稳定性回归测试、前端组件测试及实机 HTTP 业务验收记录。

### Out of Scope

- 不修改 `apps/mobile/**`、`crates/botseat-mobile-ffi/**` 与 `specs/014-*/**`；
- 不新增或修改 `crates/botseat-core/assets/tool_contracts.json` 既有工具名清单；
- 不在企业空间提供任何员工自定义模型或执行器档案选择入口。

## 需求

### 需求 1：TaskConfiguration 契约与严格校验

**用户故事：** 作为系统用户与 API 调用方，我希望任务配置具有确定、严格且与 `OutcomeGo` 兼容的数据校验规则，以便错误配置在保存前即被清晰拒绝。

#### 验收标准

1. WHEN 调用 `parse_task_configuration` 解析合法对象 THEN System SHALL 接受且仅接受 `executorProfiles`、`defaultExecutorProfile`、`graphicalAvailable`、`disabledToolIdentifiers` 四个字段，并返回规范化后的 `TaskConfiguration`（去除 `description` 首尾空白、`disabledToolIdentifiers` 去重）。
2. WHEN 输入不是 JSON 对象或包含未知顶层字段 THEN System SHALL 拒绝并返回明确校验错误（HTTP `400 invalid_task_settings`）。
3. WHEN `executorProfiles` 不是数组、长度超过 20、存在重复 `name`、`name` 不匹配 `^[a-z][a-z0-9_-]{0,63}$`、`description` 为空或超过 500 字符、`providerId`/`modelId` 为空或 `reasoning` 非法 THEN System SHALL 拒绝并返回 `400 invalid_task_settings`。
4. WHEN `defaultExecutorProfile` 非空且不匹配 `executorProfiles` 中任一档案 `name` THEN System SHALL 拒绝并返回 `400 invalid_task_settings`。
5. WHEN `disabledToolIdentifiers` 不是字符串数组、长度超过 100 或任一元素不匹配 `^[A-Z][A-Z0-9_]{0,63}$` THEN System SHALL 拒绝并返回 `400 invalid_task_settings`。

### 需求 2：任务设置 HTTP API、模型核验与 PG17 持久化

**用户故事：** 作为空间管理员或个人用户，我希望通过 `/api/server-settings/tasks` 读取和更新任务配置，并确保存储前验证每个执行器档案对应的模型可用。

#### 验收标准

1. WHEN `GET /api/server-settings/tasks`（或 `/api/v0/server-settings/tasks`）被调用且尚未保存配置 THEN System SHALL 返回默认值 `{"executorProfiles":[]}`。
2. WHEN 个人空间调用 `PATCH /api/server-settings/tasks` 包含一个或多个 `executorProfiles` THEN System SHALL 逐项校验每个档案的 `providerId` 已连接且启用、`modelId` 在该服务商目录中有效（目录非空时）、`reasoning` 与上下文参数合法；任一项失败时不得修改已保存配置。
3. WHEN 全部校验通过 THEN System SHALL 原子持久化至 `system_settings(namespace = 'tasks')`（保留历史归档折叠键如 `activity_digests` 不丢失），并返回保存后的 JSON 对象。
4. WHEN `disabledToolIdentifiers` 或 `graphicalAvailable` 发生变更 THEN System SHALL 递增受影响 `context_sessions.compaction_epoch` 并剥离旧 `prefixFreeze`，以便下一轮进入新 Epoch 时立即应用新工具目录而不破坏同 Epoch 前缀缓存。

### 需求 3：企业空间模型治理与严格隔离

**用户故事：** 作为企业管理者，我希望企业空间内员工无法配置或查看任何执行器模型档案，同时仍可按需管理非模型任务策略，以遵守 BotSeat 与 Hub 双仓模型治理边界。

#### 验收标准

1. WHEN 企业空间调用 `GET /api/server-settings/tasks` THEN System SHALL 脱敏返回 `executorProfiles: []` 且不包含 `defaultExecutorProfile`，同时保留 `graphicalAvailable` 与 `disabledToolIdentifiers`。
2. WHEN 企业空间调用 `PATCH /api/server-settings/tasks` 试图写入非空 `executorProfiles`、`defaultExecutorProfile` 或仅携带 `executorProfiles` 而无非模型字段 THEN System SHALL 拒绝并返回 HTTP `403 enterprise_model_managed_by_hub`。
3. WHEN 企业空间调用 `PATCH /api/server-settings/tasks` 仅修改 `graphicalAvailable` 或 `disabledToolIdentifiers`（`executorProfiles: []` 且不含 `defaultExecutorProfile`）THEN System SHALL 允许保存并返回脱敏视图。
4. WHEN 企业空间内机器人调用 `Task` 并传入 `model` 或 `executorProfile` THEN System SHALL 拒绝并返回 `403 enterprise_model_managed_by_hub`，且运行时绝不应用个人执行器档案。

### 需求 4：运行时执行器档案路由与图形化开关生效

**用户故事：** 作为个人空间用户，我希望主机器人可以在提示词中看到可用的执行器档案，并在分派 `executor` / `knowledgeWork` 子代理时自动或按需使用对应档案的服务商、模型与推理等级。

#### 验收标准

1. WHEN 个人空间配置了非空 `executorProfiles` THEN System SHALL 在 Layer 1 冻结提示词中以确定性格式描述可用执行器档案（名称、描述、默认标记），并在 `dynamic_sections_map` 注册对应段落键以支持 Layer 3 增量同步。
2. WHEN 个人空间主机器人调用 `Task` 分派 `executor` 或 `knowledgeWork` 子代理且显式指定档案名（通过 `model`、`executorProfile` 或 `executor_profile`）THEN System SHALL 解析该档案的 `(providerId, modelId, reasoning)` 并持久化至 `subagents` 快照字段，Worker 执行该子代理时使用该档案对应的服务商、模型与推理等级。
3. WHEN 个人空间主机器人调用 `Task` 分派 `executor` 或 `knowledgeWork` 子代理且未指定档案/模型，但已配置 `defaultExecutorProfile` THEN System SHALL 自动选用默认执行器档案。
4. WHEN 调用 `Task` 显式传入不存在的 `executorProfile` / `executor_profile` THEN System SHALL 返回 `400 invalid_executor_profile`。
5. WHEN `graphicalAvailable == false` 且调用 `Task` 分派 `computerUse` 子代理 THEN System SHALL 返回 `409 graphical_worker_unavailable`，且 Layer 1 与工具目录不暴露 `browser` / `desktop` 能力。

### 需求 5：全局工具停用生效与 Prompt Cache 前缀稳定

**用户故事：** 作为系统管理员，我希望在 `disabledToolIdentifiers` 中停用的工具彻底不向机器人暴露，且绝不破坏 Spec 004.2 的 KV 前缀缓存稳定性。

#### 验收标准

1. WHEN 工具标识符出现在 `disabledToolIdentifiers`（支持大写直映如 `SHELL`/`BROWSER_CLICK`、蛇形映射如 `WEB_SEARCH`/`READ_FILE`、以及 `Computer` -> `OPENAI_COMPUTER_USE` 映射，且停用 `SHELL` 时联动停用 `AwaitShell`）THEN System SHALL 在 Epoch 目录构建阶段将该工具从 Tier 1 顶层 `tools`、Tier 2 `<preloaded_tool_schemas>`、Tier 3 `<dynamic_tool_catalog>`、`FindTools` 结果与 `CallTool` 路由中全部移除。
2. WHEN 同一 Compaction Epoch 内连续多轮对话未变更任务设置 THEN System SHALL 保证 `tools_sha`、`system_sha`、`frozen_prefix_sha` 100% 字节级一致，绝不在轮中或同 Epoch 改写顶层 `tools`。
3. WHEN 停用工具在子代理、例程（Routine）或记忆巩固（Curation）回合中被构建目录 THEN System SHALL 同样过滤掉所有停用工具，且服务端 `POST /api/internal/tools/call` 对已停用内部工具返回明确拒绝错误。

### 需求 6：桌面端任务设置界面与双语国际化

**用户故事：** 作为桌面端与托管 Web 用户，我希望在设置中直观管理执行器档案、图形化工作器开关与全局停用工具，且在企业空间中看不到任何模型配置入口。

#### 验收标准

1. WHEN 用户在个人空间打开设置页「任务与执行器」面板 THEN System SHALL 展示执行器档案列表（支持新增/编辑/删除、服务商/模型/推理等级选择与默认档案切换）、图形化子代理开关及全局停用工具管理，并可保存生效。
2. WHEN 用户在企业空间打开设置页「任务与执行器」面板 THEN System SHALL 完全隐藏执行器档案列表与全部模型/服务商/推理等级控件（DOM 中不存在），仅展示企业托管提示与非模型开关（图形化子代理与全局停用工具）。
3. WHEN 用户在中文（`zh-CN`）与英文（`en-US`）之间切换界面语言 THEN System SHALL 完整展示对应语言的标签、说明、校验提示与操作文案，无裸键或缺失翻译。

## 非功能需求

### 非功能需求 1：性能与缓存稳定性

1. WHEN 同一 Compaction Epoch 内连续执行多轮对话 THEN System SHALL 保持 `FrozenToolPlan` 确定性序列化（`BTreeSet` 排序），零 `HashMap` 顺序漂移。
2. WHEN 读取任务设置 THEN System SHALL 单次主键查询 `system_settings(namespace = 'tasks')` 完成，无全表扫描。

### 非功能需求 2：可靠性与兼容性

1. WHEN 数据库中存在旧版迁移写入的 `system_settings(namespace = 'tasks')` 附加字段（如 `activity_digests`）THEN System SHALL 兼容读取且在写入新配置时保留这些无关历史键。
2. WHEN 反序列化旧版 `context_sessions.prompt_snapshot.prefixFreeze`（不含新字段）THEN System SHALL 通过 `#[serde(default)]` 无缝兼容，默认 `graphicalAvailable = true`、`disabledToolIdentifiers = []`。

### 非功能需求 3：可维护性

1. WHEN 扩展新的可停用工具或子代理类型 THEN System SHALL 复用 `botseat-core` 中单一真源的 `TaskConfiguration`、`is_task_tool_enabled` 与 `WorkspaceModelGuard`，严禁在 Server/Worker 中复制校验规则。

## 成功定义

- 全部 6 项功能需求通过自动化单元测试、临时 PG17 集成测试与前端 Vitest 测试；
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cd apps/desktop && npm run typecheck && npm test` 全绿；
- 真实启动后端（连接临时 PG17 容器）完成个人/企业 API、子代理档案分派与停用工具端到端验收，并留存 `docs/20261226-验收记录.md`；
- 通过独立复核 Agent 闭环检查且 `tasks.md` 全部任务回写 `DONE`。
