# 任务清单 - 机器人与群聊右栏设置及记忆管理（人话版）

状态：Done

## 这份文档是干什么的

这份任务清单把 `Spec 005.1` 拆成 6 个清晰阶段，每一步都写清楚改哪些文件、做到什么程度算完成、怎么验证，方便逐步施工并在完成后逐项回写状态。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不再做

说明：只有 `状态：DONE` 的任务才允许勾选成 `[x]`。

## 阶段总览

1. 阶段 1：后端契约补齐与 Worker 整理护栏对齐
2. 阶段 2：前端 API 客户端、类型、记忆状态机与双语词典
3. 阶段 3：多模式右栏（机器人设置 + 群聊设置 + 例程编辑）
4. 阶段 4：记忆管理系统弹窗与身份修订历史联动
5. 阶段 5：自动化测试、实机业务验收与独立 Agent 复核闭环
6. 阶段 6：聊天内共享机器人角色模板卡片（前后端闭环与实机验收）

---

## 阶段 1：后端契约补齐与 Worker 整理护栏对齐

- [x] 1.1 补齐 `client-bootstrap` 与 Bot 详情/更新接口字段
  - 状态：DONE
  - 这一步到底做什么：让 `GET /api/client-bootstrap`、`GET /api/bots/:id` 返回设置页所需的全部展示字段，并让 `PATCH /api/bots/:id` 支持绑定云电脑、生图开关、通知开关与 `identityRecognition` 别名，企业空间严格剥离和拦截模型字段。
  - 做完你能看到什么：前端拉一次引导数据和 Bot 详情就能拿到完整配置，保存任意机器人设置项都能持久化并推送 `bot.updated`。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 3
    - `design.md` §3.2.1、§3.3.1
  - 主要改哪里：
    - `crates/botseat-server/src/bootstrap.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-db/src/repos/spec005_bots.rs`
  - 这一步先不做什么：不新增数据库表或迁移文件，不改动企业 Hub 私有协议。
  - 怎么算完成：
    1. `bootstrap.rs` 返回 `voice`、`targetComputerId`、`hasAvatar`、`imageGenerationEnabled`、个人空间 `model`/`effectiveModel`/`inferenceFallback`（企业空间剥离模型与音色）。
    2. `UpdateBotParams` 与 `PatchBotRequest` 支持 `targetComputerId`/`assignedComputerId`（支持清空为 `null`）、`imageGenerationEnabled`（合并写入 `preferences`）、`notificationsEnabled`（映射 `notify_level`）、`identityRecognition`。
    3. `restore_identity_revision` 返回 `{ revision, bot }`，且 `set_identity` 写入的 `identity-changed` 系统事件附带 `previousRevisionId`（仍不含身份全文）。
  - 怎么验证：
    - `cargo test -p botseat-server` 与临时 PG17 集成测试覆盖个人/企业空间场景。
  - 对应需求：`requirements.md` 需求 1、需求 3、需求 4
  - 对应设计：`design.md` §3.2.1、§3.3.1、§3.3.2

- [x] 1.2 补齐记忆 `reason`、快照 `expiresAt`、整理 `timeZone` 与 Worker 整理护栏
  - 状态：DONE
  - 这一步到底做什么：让新增/修改记忆把可选原因写入快照变更、快照列表给整理前快照附带到期时间、整理接口返回所有者时区并广播 `memory.curation.changed` 事件，并把 Worker 整理回合切换为 `MemoryCurationGuardState` 强护栏。
  - 做完你能看到什么：前端能完整展示变更原因与 7 天倒计时，每日整理绝不误动所有者手写记忆，达上限自动记为 `partial`。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 7、需求 8
    - `design.md` §2.3.3、§3.3.3、§6.3
  - 主要改哪里：
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-db/src/repos/spec005_memory.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/spec005/curation.rs`
  - 这一步先不做什么：不改变现有 `memory_snapshots` 表结构，不破坏既有 Rust 测试的 `action`/`previousFact` 契约。
  - 怎么算完成：
    1. `AddMemoryRequest` / `PatchMemoryRequest` 支持可选 `reason`（≤200 字符）并写入快照 `changes`。
    2. `list_memory_snapshots` 为 `pre_curation` 快照附带 `expiresAt`，`list_bot_memories` 返回 `total` 与 `limit`。
    3. `get/patch/run` 整理接口返回 `timeZone` 与最新 `curation`，并写入 `memory.curation.changed` 事件。
    4. `daemon_executor.rs` 的 `execute_curation_turn` 接入 `MemoryCurationGuardState` 并拒绝退役/覆盖 `origin = 'owner'` 的事实。
  - 怎么验证：
    - 临时 PG17 集成测试（`bash scripts/test-db.sh`）验证 reason、expiresAt、curation 事件与护栏截断。
  - 对应需求：`requirements.md` 需求 1、需求 7、需求 8
  - 对应设计：`design.md` §2.3.3、§3.3.3、§6.3

- [x] 1.3 补齐群聊设置后端契约（删除群头像、`bootstrap` 群字段、仅改验收标准与事件广播）
  - 状态：DONE
  - 这一步到底做什么：补全群聊右栏设置依赖的最后几个后端缺口，确保群头像移除、统筹群配置和群目标更新都能实时回显。
  - 做完你能看到什么：群聊 `bootstrap` 带齐头像和统筹群字段，可以一键移除群头像，只改群验收标准不会丢失更新。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 5
    - `design.md` §3.2.2、§3.3.4
  - 主要改哪里：
    - `crates/botseat-server/src/bootstrap.rs`
    - `crates/botseat-server/src/spec005/channels.rs`
    - `crates/botseat-server/src/spec005/mod.rs`
  - 这一步先不做什么：不改动群接力引擎本身逻辑。
  - 怎么算完成：
    1. 新增 `DELETE /api/channels/{id}/avatar` 路由与处理器，清除 `avatar_path` 并通知更新。
    2. `bootstrap.rs` 的 `channels[]` 补齐 `hasAvatar`、`avatarUrl`、`coordinatorBotId`、`wakePolicy`。
    3. `patch_channel_coordination` 支持只传 `goalCriteria` 时沿用已有群目标标题更新验收标准。
    4. 群头像/资料/成员/统筹更新后发出 `channel.updated` 事件让前端自动同步。
  - 怎么验证：
    - 临时 PG17 集成测试验证群头像上传/删除、仅改 `goalCriteria` 与 `bootstrap` 返回字段。
  - 对应需求：`requirements.md` 需求 1、需求 5
  - 对应设计：`design.md` §3.2.2、§3.3.4

### 阶段检查

- [x] 1.4 阶段 1 检查点：后端契约与测试全绿
  - 状态：DONE
  - 这一步到底做什么：确认全部 Rust 后端变更通过格式、lint 与临时 PG17 集成测试，没有破坏任何既有测试。
  - 做完你能看到什么：后端接口与护栏全部就绪，可以无阻塞进入前端开发。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §3.3、§7.2
  - 主要改哪里：本阶段全部 Rust 文件与测试
  - 这一步先不做什么：不开始写前端页面。
  - 怎么算完成：
    1. `cargo fmt --check` 通过
    2. `cargo clippy --workspace --all-targets -- -D warnings` 通过
    3. `bash scripts/test-db.sh` 相关集成测试全部通过
  - 怎么验证：
    - 运行上述三条命令并记录实际输出。
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §3.2、§3.3、§6.3

---

## 阶段 2：前端 API 客户端、类型、记忆状态机与双语词典

- [x] 2.1 扩展前端类型、API 客户端、Demo 适配器与事件流对接
  - 状态：DONE
  - 这一步到底做什么：在 `types.ts`、`api-client.ts`、`demo-adapter.ts` 补齐 Bot 详情/更新/头像上传清除、身份修订/恢复、记忆 CRUD/快照/整理、群聊资料/头像/成员/统筹/免打扰、例程 CRUD 等全部客户端方法，并在 `workspace.ts` 接入 `memory.changed`、`memory.curation.changed`、`channel.updated` 事件分发。
  - 做完你能看到什么：前端所有数据接口、事件流和演示模式全部类型安全就绪。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 7
    - `design.md` §3.2、§3.3
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/demo-adapter.ts`
    - `apps/desktop/src/stores/workspace.ts`
  - 这一步先不做什么：暂不渲染具体业务组件。
  - 怎么算完成：
    1. `WorkspaceApi` 覆盖全部新增接口且兼容 `demo-adapter.ts`。
    2. `workspace.ts` 收到 `memory.changed` / `memory.curation.changed` 时通知 `memory-events.ts`，收到 `bot.updated` / `channel.updated` 时刷新快照。
    3. `npm run typecheck` 通过。
  - 怎么验证：
    - `cd apps/desktop && npm run typecheck`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 7
  - 对应设计：`design.md` §2.2、§3.2、§3.3

- [x] 2.2 实现记忆事件总线、防竞态视图控制器、Diff 算法、模板导出与双语词典
  - 状态：DONE
  - 这一步到底做什么：编写纯 TS 工具模块（`memory-events.ts`、`memory-view.ts`、`memory-diff.ts`、`bot-template.ts`）并在 `zh-CN.ts` / `en-US.ts` 补齐全部新增中英文文案。
  - 做完你能看到什么：记忆未读蓝点、代际防竞态、快照按 `(logicalId, tier)` 差异比对、身份行级 LCS Diff 与模板 JSON 导出均有独立纯函数和单元测试保护。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 3、需求 4、需求 7、需求 8、非功能需求 1、非功能需求 2
    - `design.md` §2.3.1、§2.3.2、§6.1
  - 主要改哪里：
    - `apps/desktop/src/lib/memory-events.ts`
    - `apps/desktop/src/lib/memory-view.ts`
    - `apps/desktop/src/lib/memory-diff.ts`
    - `apps/desktop/src/lib/bot-template.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
  - 这一步先不做什么：不引入额外第三方 diff 依赖包。
  - 怎么算完成：
    1. 四个工具模块实现完毕并附带单元测试。
    2. `zh-CN.ts` 与 `en-US.ts` 键集合完全一致，无遗漏翻译。
  - 怎么验证：
    - `cd apps/desktop && npm run typecheck && npx vitest run`
  - 对应需求：`requirements.md` 需求 4、需求 7、需求 8、非功能需求 1、非功能需求 2
  - 对应设计：`design.md` §2.3、§6.1

---

## 阶段 3：多模式右栏（机器人设置 + 群聊设置 + 例程编辑）

- [x] 3.1 重构右栏 `BotInspector` 为三模式架构并接入 `WorkspaceShell`
  - 状态：DONE
  - 这一步到底做什么：把 `BotInspector` 升级为 `summary` / `settings` / `routine` 三模式容器，升级顶栏布局（含方案 B：机器人 `summary` 与 `settings` 模式顶栏均放带蓝点的记忆入口图标），补齐液态玻璃样式规则，并与 `WorkspaceShell` 联动删除机器人/跳转私聊/刷新快照。
  - 做完你能看到什么：右栏能在汇总、设置和例程编辑之间丝滑切换，宽屏停靠与窄屏抽屉保持原有单一挂载与过渡动画。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 2、非功能需求 1
    - `design.md` §2.1、§4.1、§4.2
  - 主要改哪里：
    - `apps/desktop/src/features/workspace/BotInspector.tsx`
    - `apps/desktop/src/features/workspace/InspectorActivity.tsx`
    - `apps/desktop/src/app/WorkspaceShell.tsx`
    - `apps/desktop/src/styles/components.css`
  - 这一步先不做什么：记忆弹窗内部功能在阶段 4 实现（本步先接按钮占位或骨架）。
  - 怎么算完成：
    1. 机器人与群聊右栏均支持 `summary ↔ settings ↔ routine` 切换与返回原模式。
    2. 机器人 `summary` 和 `settings` 顶栏均展示记忆入口按钮。
    3. 切换会话自动回到 `summary` 模式。
  - 怎么验证：
    - `npm run typecheck` + 现有 `group-inspector.test.tsx` / `activity-log.test.tsx` 回归通过。
  - 对应需求：`requirements.md` 需求 2、非功能需求 1
  - 对应设计：`design.md` §2.1、§4.1、§4.2

- [x] 3.2 实现机器人右栏设置页与 `robot-v1` + 图片头像选择器
  - 状态：DONE
  - 这一步到底做什么：实现 `BotSettingsPanel`、`BotAvatarPicker`（方案 A：`robot-v1` 造型/五官/外壳与 16 套配色 + 自定义图片上传/清除）、`BotModelOverrideSelect`、`BotComputerSetting` 与生图开关/音色/通知/嵌入式例程/分享模板/删除机器人。
  - 做完你能看到什么：机器人的所有设置都能在右栏直观配置并实时生效；企业空间彻底隐藏模型覆写与音色选择，云电脑展示只读状态与可用更新。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 3、非功能需求 1、非功能需求 3
    - `design.md` §2.1、§3.2.1、§4.1、§6.4
  - 主要改哪里：
    - `apps/desktop/src/features/workspace/BotSettingsPanel.tsx`
    - `apps/desktop/src/features/workspace/BotAvatarPicker.tsx`
    - `apps/desktop/src/features/workspace/BotModelOverrideSelect.tsx`
    - `apps/desktop/src/features/workspace/BotComputerSetting.tsx`
  - 这一步先不做什么：身份历史弹窗在阶段 4.2 实现（本步预留历史图标回调）。
  - 怎么算完成：
    1. `BotAvatarPicker` 支持选择 `robot-v1` 形态/外壳/五官与 16 色板、重置默认，以及上传/清除自定义图片头像。
    2. 名称/标签/描述 400ms 防抖与失焦保存，身份认知显式保存与并发冲突提示。
    3. 个人空间模型覆写（含服务商/模型/推理强度/当前生效模型）、音色选择、云电脑绑定、生图开关均可用；企业空间严格隐藏模型与音色。
    4. 分享模板导出合规 JSON，删除机器人复用二次确认弹窗且保护主机器人。
  - 怎么验证：
    - 编写 Vitest 组件测试覆盖个人空间与企业空间分支，验证 `npm run typecheck` 与单测通过。
  - 对应需求：`requirements.md` 需求 3、非功能需求 1、非功能需求 3
  - 对应设计：`design.md` §2.1、§3.2.1、§4.1、§6.4

- [x] 3.3 完整复刻群聊右栏详情成员管理与群聊设置页
  - 状态：DONE
  - 这一步到底做什么：实现 `GroupMembersSection`（群成员列表/人数上限/统筹徽章/点击跳私聊/添加成员下拉/移除成员二次确认）、`GroupSettingsPanel`（名称简介防抖保存、统筹群模式/管理员/唤醒策略/群目标与验收标准、免打扰开关）和 `GroupAvatarEditor`（上传/拖拽/粘贴/文字生成/移除群头像）。
  - 做完你能看到什么：群聊右栏具备与 `OutcomeGo` 完整对等且融入液态玻璃风格的成员管理、群头像编辑与统筹群设置能力。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.1、§3.2.2、§3.3.4
  - 主要改哪里：
    - `apps/desktop/src/features/workspace/GroupMembersSection.tsx`
    - `apps/desktop/src/features/workspace/GroupSettingsPanel.tsx`
    - `apps/desktop/src/features/workspace/GroupAvatarEditor.tsx`
    - `apps/desktop/src/features/workspace/BotInspector.tsx`
  - 这一步先不做什么：不修改群消息接力后端算法。
  - 怎么算完成：
    1. 群成员添加/移除（至少保留 1 人）与点击跳转机器人私聊均正常。
    2. 群头像支持上传、粘贴、拖拽、文字生成和移除。
    3. 统筹群模式切换、成员超限禁用接力群提示、管理员选择、唤醒策略、群目标标题与验收标准预填与保存、免打扰开关均端到端可用。
  - 怎么验证：
    - 补充群聊右栏设置与成员管理 Vitest 测试并回归 `group-inspector.test.tsx`。
  - 对应需求：`requirements.md` 需求 5
  - 对应设计：`design.md` §2.1、§3.2.2、§3.3.4

- [x] 3.4 实现右栏例程编辑子页（`InspectorRoutineEditor`）
  - 状态：DONE
  - 这一步到底做什么：在右栏 `routine` 模式实现机器人与群聊通用的例程新建、编辑、暂停/恢复、立即测试运行、执行历史查看与二次确认删除。
  - 做完你能看到什么：从活动页或设置页点任意例程或 `+` 按钮即可在右栏原地完成全生命周期管理。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.1、§4.2
  - 主要改哪里：
    - `apps/desktop/src/features/workspace/InspectorRoutineEditor.tsx`
    - `apps/desktop/src/features/workspace/BotInspector.tsx`
    - `apps/desktop/src/features/workspace/InspectorActivity.tsx`
  - 这一步先不做什么：不重构顶部全局 `RoutinesView` 页面。
  - 怎么算完成：
    1. 支持 `cron`、`interval`、`event` 调度配置的新建与更新。
    2. 支持暂停/恢复、立即测试运行、执行记录列表与二次确认删除。
  - 怎么验证：
    - 编写 Vitest 组件测试覆盖新建、更新、启停与删除路径。
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.1、§4.2

### 阶段检查

- [x] 3.5 阶段 3 检查点：右栏三模式与设置全项回归
  - 状态：DONE
  - 这一步到底做什么：全面跑通前端类型检查与阶段 3 全部单测，确认机器人与群聊右栏 UI 在浅/深/玻璃主题下无样式错位。
  - 做完你能看到什么：右栏三模式全部稳固可用，可专注进入记忆管理系统开发。
  - 先依赖什么：3.2、3.3、3.4
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 5、需求 6
    - `design.md` §4.1、§4.2
  - 主要改哪里：阶段 3 相关组件与样式
  - 这一步先不做什么：不额外扩需求。
  - 怎么算完成：
    1. `npm run typecheck` 通过
    2. 阶段 3 及全部既有前端测试通过
  - 怎么验证：
    - `cd apps/desktop && npm run typecheck && npm run test`
  - 对应需求：`requirements.md` 需求 2、3、5、6
  - 对应设计：`design.md` §2.1、§4.1、§4.2

---

## 阶段 4：记忆管理系统弹窗与身份修订历史联动

- [x] 4.1 实现记忆管理弹窗（双入口蓝点、记忆 CRUD、每日整理卡片、快照历史对比与恢复）
  - 状态：DONE
  - 这一步到底做什么：完整实现 `BotMemoryButton`、`BotMemoryModal`、`MemoryCurationCard` 和 `MemorySnapshotHistory`，接入 `createMemoryView` 与 `memory-events.ts`。
  - 做完你能看到什么：用户可从右栏 `summary` 或 `settings` 顶栏一键打开液态玻璃记忆弹窗，查看搜索新增编辑永久删除记忆、配置并触发每日整理、查看 30 个常规快照与 7 天整理前快照的差异对比并一键恢复。
  - 先依赖什么：3.5
  - 开始前先看：
    - `requirements.md` 需求 2、需求 7、需求 8、非功能需求 1、非功能需求 2
    - `design.md` §2.1、§2.3.2、§3.2.3、§3.3.3、§4.1
  - 主要改哪里：
    - `apps/desktop/src/features/memory/BotMemoryButton.tsx`
    - `apps/desktop/src/features/memory/BotMemoryModal.tsx`
    - `apps/desktop/src/features/memory/MemoryCurationCard.tsx`
    - `apps/desktop/src/features/memory/MemorySnapshotHistory.tsx`
    - `apps/desktop/src/features/workspace/BotInspector.tsx`
  - 这一步先不做什么：不新增共享用户记忆管理页。
  - 怎么算完成：
    1. `BotMemoryButton` 实时响应 `memory.changed` 显示未读蓝点，打开即清零。
    2. 记忆 Tab 支持搜索、新增/编辑（500 字计数、类型、原因、重复提示、409 冲突保护）、详情子视图、单条删除与清空二次确认（含抹除快照说明）、会话期新增 `New` 标签。
    3. 每日整理卡片支持开关、改时间、立即整理、409 处理与全状态文案展示。
    4. 变更记录 Tab 支持常规快照与琥珀色「整理前」7 天快照、脱敏占位、按 `(logicalId, tier)` 三分组 Diff 与一键恢复。
  - 怎么验证：
    - 编写完整前端组件测试覆盖记忆 CRUD、冲突、整理卡片、快照对比恢复与未读蓝点。
  - 对应需求：`requirements.md` 需求 2、需求 7、需求 8
  - 对应设计：`design.md` §2.3.2、§3.2.3、§3.3.3

- [x] 4.2 实现身份认知修订历史弹窗与聊天时间线 `identity-changed` 点击联动
  - 状态：DONE
  - 这一步到底做什么：实现 `IdentityHistoryDialog` 并接入 `BotSettingsPanel` 的历史按钮和 `ChatView.tsx` 的 `identity-changed` 系统消息条目。
  - 做完你能看到什么：无论是设置页点历史图标，还是聊天记录里点机器人自我更新身份的事件条，都能直接弹出左右分栏的行级 Diff 对比窗口，支持一键恢复此版本或恢复到修改前。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.1、§3.3.2
  - 主要改哪里：
    - `apps/desktop/src/features/memory/IdentityHistoryDialog.tsx`
    - `apps/desktop/src/features/workspace/BotSettingsPanel.tsx`
    - `apps/desktop/src/features/chat/ChatView.tsx`
  - 这一步先不做什么：不修改其他聊天卡片类型渲染逻辑。
  - 怎么算完成：
    1. `IdentityHistoryDialog` 左右分栏展示最近 50 条修订与行级增删高亮 Diff。
    2. 从设置页打开支持「恢复此版本」并同步更新设置页基准；从聊天 `identity-changed` 事件打开对比前序版本并支持「恢复到修改前」。
    3. 聊天时间线渲染 `identity-changed` 系统条时不暴露身份认知全文。
  - 怎么验证：
    - 编写 Vitest 测试覆盖设置页入口与聊天事件入口两种打开方式及恢复流程。
  - 对应需求：`requirements.md` 需求 4
  - 对应设计：`design.md` §2.3.1、§3.3.2

---

## 阶段 5：自动化测试、实机业务验收与独立 Agent 复核闭环

- [x] 5.1 全量自动化构建与测试验证
  - 状态：DONE
  - 这一步到底做什么：运行前后端全量格式检查、静态检查、单元/集成测试与生产构建，修复所有告警和失败项。
  - 做完你能看到什么：Rust workspace 与 desktop 前端零错误、零 warning 全绿。
  - 先依赖什么：4.2
  - 开始前先看：
    - `requirements.md` 非功能需求 4
    - `design.md` §7.1、§7.2
  - 主要改哪里：因检查暴露问题的相关文件
  - 这一步先不做什么：不跳过任何 clippy/typecheck 告警。
  - 怎么算完成：
    1. `cargo fmt --check` 通过
    2. `cargo clippy --workspace --all-targets -- -D warnings` 通过
    3. `bash scripts/test-db.sh` 相关集成测试通过
    4. `cd apps/desktop && npm run typecheck && npm run test && npm run build` 通过
  - 怎么验证：
    - 保留全部命令真实输出作为验收依据。
  - 对应需求：`requirements.md` 全部需求与非功能需求 4
  - 对应设计：`design.md` §7.1、§7.2

- [x] 5.2 真实运行环境端到端业务验收
  - 状态：DONE
  - 这一步到底做什么：在真实本地/调试运行环境中完整走通机器人右栏设置、群聊右栏设置、记忆管理系统与身份历史联动全部核心业务链路，记录验收证据到 `docs/`。
  - 做完你能看到什么：所有功能在真实 PG17 + 服务端 + 前端界面上可点、可保存、可刷新、可恢复，端到端无断链。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md` 全部需求与成功定义
    - `design.md` §7.3、§7.4
  - 主要改哪里：
    - `specs/005.1-机器人与群聊右栏设置及记忆管理/docs/`（验收记录）
  - 这一步先不做什么：不拿单元测试代替实机业务验收。
  - 怎么算完成：
    1. 机器人设置全项（头像/资料/身份冲突与恢复/模型/云电脑/生图/通知/模板导出）真实链路通过。
    2. 群聊设置全项（成员增删/群头像/群资料/统筹群与群目标/免打扰/群例程）真实链路通过。
    3. 记忆系统全项（双入口蓝点/CRUD/永久删除抹除快照/每日整理/快照对比恢复）真实链路通过。
  - 怎么验证：
    - 真实环境操作回放 + 接口与界面状态核对，验收记录落盘到 `docs/`。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.3、§7.4

- [x] 5.3 独立 Agent 复核闭环与最终检查点
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 对 `Spec 005.1` 全部实现、测试与实机验收证据进行审查（最多 2 轮复核与整改），全部通过后回写文档状态。
  - 做完你能看到什么：经独立复核确认无遗漏需求、无双仓越界、无已知阻断缺陷，Spec 正式收口。
  - 先依赖什么：5.2
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/`
  - 主要改哪里：复核发现需整改的文件及 Spec 文档状态
  - 这一步先不做什么：严禁未经过独立 Agent 复核就自行宣布完成。
  - 怎么算完成：
    1. 独立复核 Agent 输出明确通过结论（或完成整改后复检通过）。
    2. `tasks.md` 所有任务状态回写为 `DONE` 并勾选 `[x]`，`README.md`/`requirements.md`/`design.md` 状态同步更新。
  - 怎么验证：
    - 独立复核报告与最终全量检查命令输出。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 阶段 6：聊天内共享机器人角色模板卡片

- [x] 6.1 补齐服务端 `bot-template` 状态流转、幂等导入与企业空间合规逻辑
  - 状态：DONE
  - 这一步到底做什么：升级 `crates/botseat-server/src/spec005/bots.rs` 中的 `get_message_bot_template_recipe` 与 `install_bot_template_from_message`，使其完整支持 `import`/`publish`/`unpublish`、兼容 `botTemplateRecipe` 与 `template.recipe`、`IdempotencyRepo` 幂等 `clientId`、同 Bot 旧发布自动下线、单所有者独立建号与 `create_and_register_enterprise_bot` 企业登记，以及企业空间 25 字段剥离与零公开链接。
  - 做完你能看到什么：服务端 `POST /api/channel-messages/{mid}/bot-template` 与 `GET /api/channel-messages/{mid}/bot-template/recipe` 完整对齐 `OutcomeGo` 语义且 100% 兼容既有接口与测试。
  - 先依赖什么：阶段 5 完成
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §9.1、§9.2
  - 主要改哪里：
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-server/tests/spec005_bot_template_card.rs`（新建 PG17 集成测试）
  - 这一步先不做什么：不新增数据库迁移，不改动其他 Agent 负责的 `internal_tools.rs` 或 `enterprise/**`。
  - 怎么算完成：
    1. 支持 `action: "import" | "publish" | "unpublish"` 及缺省 `action` 兼容导入。
    2. 重复 `clientId` 幂等返回同一 `botId`，绝不重复创建机器人；导入机器人 `owner_user_id` 恒为当前调用者且企业空间强制清空模型配置。
    3. `publish` 自动下线同 Bot 旧版 `published` 卡片并写入 `channel.message.updated`；`unpublish` 清空 `shareUrl` 并阻断后续导入。
    4. 临时 PG17 集成测试 `spec005_bot_template_card` 与既有 `spec005_stage1_bot_memory_skills` 全绿。
  - 怎么验证：
    - `HEAVY_OWNER=S3 /tmp/botseat-agent-tools/heavy.sh bash scripts/test-db.sh --test spec005_bot_template_card --test spec005_stage1_bot_memory_skills`
  - 对应需求：`requirements.md` 需求 9
  - 对应设计：`design.md` §9.1、§9.2

- [x] 6.2 扩展前端类型、API 客户端、Demo 适配器与双语词典
  - 状态：DONE
  - 这一步到底做什么：在 `types.ts`、`api-client.ts`、`demo-adapter.ts` 补齐 `bot_template` 卡片类型、元数据映射、`mutateSharedTemplate` / `getSharedTemplateRecipe` 方法，并在 `zh-CN.ts` 与 `en-US.ts` 补齐全部中英文文案。
  - 做完你能看到什么：桌面端拉取聊天历史时自动将有效 `bot-template` 机器人消息映射为强类型 `ChatInteractiveCard`，且在线/演示模式均具备完整接口。
  - 先依赖什么：6.1
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §9.1、§9.3
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/demo-adapter.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
  - 这一步先不做什么：暂不渲染最终卡片 UI。
  - 怎么算完成：
    1. `mapMetadataToInteractiveCard` 正确映射 `botTemplateRecipe` 与 `template.recipe`，忽略用户消息与无 recipe 的占位元数据。
    2. `WorkspaceApi`、`HttpWorkspaceApi` 与 `DemoWorkspaceApi` 实现 `mutateSharedTemplate` 和 `getSharedTemplateRecipe`。
    3. `zh-CN.ts` 与 `en-US.ts` 键集合完全对齐。
  - 怎么验证：
    - `npx tsc --noEmit` 通过。
  - 对应需求：`requirements.md` 需求 9
  - 对应设计：`design.md` §9.1、§9.3

- [x] 6.3 实现桌面端 `SharedTemplateCard`、`TemplateDetailsModal` 并接入 `ChatCards` 与 `ChatView`
  - 状态：DONE
  - 这一步到底做什么：基于组件画廊液态玻璃原语实现聊天内共享角色模板卡片与只读层级详情弹窗，接入 `ChatCardRenderer` 和 `ChatView`，支持发布/取消发布、幂等导入、进度/完成态、刷新侧栏并跳转新机器人、下载模板 JSON 与企业空间合规提示。
  - 做完你能看到什么：用户在聊天时间线可直接看到美观的共享角色模板卡片，点开查看角色指令/记忆/技能/例程/插件，点击导入创建自己的新机器人并一键跳转对话。
  - 先依赖什么：6.2
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §9.3
    - `apps/desktop/src/app/showcase/ComponentsTab.tsx`、`TokensTab.tsx`
  - 主要改哪里：
    - `apps/desktop/src/features/chat/SharedTemplateCard.tsx`（新建）
    - `apps/desktop/src/features/chat/TemplateDetailsModal.tsx`（新建）
    - `apps/desktop/src/features/chat/ChatCards.tsx`
    - `apps/desktop/src/features/chat/ChatView.tsx`
    - `apps/desktop/src/test/shared-template-card.test.tsx`（新建）
  - 这一步先不做什么：不修改 `apps/mobile/**`，不修改 `WorkspaceShell.tsx` 等其他模块。
  - 怎么算完成：
    1. 卡片完整展示名称、状态徽章、头像、指令摘要、能力计数及主操作/详情/溢出菜单。
    2. 详情弹窗支持概览/上下文/例程/集成/正文层级钻取与返回。
    3. 导入使用稳定 `importId`，完成后刷新工作区并支持一键跳转新机器人；企业空间隐藏公开链接语义并提示企业模板中心边界。
    4. Vitest 单元测试全部通过，`tsc --noEmit` 与 `vite build` 通过。
  - 怎么验证：
    - `npx vitest run src/test/shared-template-card.test.tsx src/test/presentation-and-cards.test.tsx`、`npx tsc --noEmit`、`npx vite build`。
  - 对应需求：`requirements.md` 需求 9
  - 对应设计：`design.md` §9.3

- [x] 6.4 真实环境端到端业务验收（临时 PG17 + 真实 Server + 托管 Web UI）
  - 状态：DONE
  - 这一步到底做什么：启动临时 PG17 容器与真实 `botseat-server` 守护进程，端到端演练 `CreateBotShareJson` → 卡片展示 → 详情查看 → 发布/取消发布 → 幂等导入创建独立新机器人 → 下载模板 JSON → 企业空间清洗验证，并将真实证据记录到 `docs/` 中文验收文档。
  - 做完你能看到什么：真实运行环境 HTTP 与前端渲染全链路走通，验收记录完整归档。
  - 先依赖什么：6.3
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §9
  - 主要改哪里：
    - `specs/005.1-机器人与群聊右栏设置及记忆管理/docs/20261226-共享角色模板卡片验收记录.md`（新建）
  - 这一步先不做什么：不连接开发调试库 `.env`，验收后务必关闭所有临时进程与容器。
  - 怎么算完成：
    1. 临时 PG17 + 真实 server 端到端链路全部通过，无报错。
    2. 验收文档记录真实命令、响应与界面验证结果。
  - 怎么验证：
    - 实机请求输出与验收文档核对。
  - 对应需求：`requirements.md` 需求 9
  - 对应设计：`design.md` §9

- [x] 6.5 独立只读 Agent 复核闭环、全量门禁与文档收口
  - 状态：DONE
  - 这一步到底做什么：委派独立只读复核 Agent 审查阶段 6 全部代码、测试与验收记录（最多 2 轮复核与整改），通过全量门禁后将阶段 6 任务状态回写为 `DONE` 并勾选 `[x]`。
  - 做完你能看到什么：独立复核通过、工程门禁全绿、Spec 状态完整收口。
  - 先依赖什么：6.4
  - 开始前先看：
    - `requirements.md` 需求 9
    - `design.md` §9
    - `tasks.md` 阶段 6
  - 主要改哪里：复核发现需修复的文件及 `tasks.md` 状态
  - 这一步先不做什么：不自行跳过独立复核，不提交或推送代码。
  - 怎么算完成：
    1. 独立复核 Agent 输出通过结论（或完成整改后复检通过）。
    2. 仅格式化己方文件后的 `cargo fmt --check`、全量 `cargo clippy --workspace --all-targets -- -D warnings`（若有非己方文件报错则明确记录）、PG17 集成测试与桌面端检查全部通过。
    3. 阶段 6 全部任务回写 `状态：DONE` 并勾选 `[x]`。
  - 怎么验证：
    - 门禁命令实际输出与复核报告。
  - 对应需求：`requirements.md` 需求 9
  - 对应设计：`design.md` §9
