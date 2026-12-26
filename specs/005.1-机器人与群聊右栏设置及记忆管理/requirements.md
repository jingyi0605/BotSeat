# 需求文档 - 机器人与群聊右栏设置及记忆管理

状态：Done

## 简介

在 [Spec 005](../005-Bot身份记忆群聊与日程/README.md) 中，`botseat-rs` 已在 PostgreSQL 17 数据库层和后端服务层建立了机器人身份修订、分层记忆、变更快照、每日整理、例行任务以及群聊统筹的基础表结构与大部分 HTTP/工具路由。但桌面端当前的右栏 [BotInspector.tsx](../../apps/desktop/src/features/workspace/BotInspector.tsx) 仅停留在只读「详情汇总」阶段（仅包含虚拟电脑预览、活动日志/只读例程列表和资料 Tab），缺少：

- 机器人右栏设置页（头像造型与图片管理、资料编辑、身份认知维护与修订对比恢复、音色、通知、模型覆写、云电脑绑定、生图开关、例程管理、模板导出与删除）；
- 群聊右栏完整管理（成员增删与跳转私聊、群头像编辑、群名称与简介、统筹群模式/管理员/唤醒策略/群目标与验收标准、免打扰、群例程编辑）；
- 桌面端记忆管理系统（查看、检索、新增、编辑、单条永久删除、清空、每日整理配置与立即运行、30 个常规快照 + 7 天「整理前」快照对比与一键恢复）；
- 后端部分与前端交互强绑定的契约字段（如 `client-bootstrap` 补齐设置所需字段、`PATCH /api/bots/:id` 支持 `targetComputerId` 与 `imageGenerationEnabled`、记忆变更 `reason`、整理配置 `timeZone`、群头像删除接口与 `execute_curation_turn` 护栏对齐）。

本 Spec 面向 BotSeat 个人空间与企业空间桌面端/托管 Web 端所有者，目标是在保持 `botseat-rs` 液态玻璃视觉体系与双仓合规边界的前提下，1:1 复刻并超越 `OutcomeGo` 的机器人/群聊右栏设置与记忆管理体验。

## 术语表

- **System**：BotSeat Rust 服务端、Worker 运行时与桌面端/托管 Web 前端整体。
- **右栏（Inspector）**：工作区右侧详情面板，宽屏（≥1024px）为 360px 停靠面板，窄屏（<1024px）为滑出抽屉，支持 `summary`、`settings`、`routine` 三种视图模式。
- **身份认知（Identity Recognition）**：`bots.instructions` 字段，定义机器人长期角色与工作方式，所有修改经 `setIdentity` 留存最近 50 条修订并在私聊时间线生成 `identity-changed` 系统事件。
- **分层记忆（Memory Fact）**：归属于指定 Bot（`scope = 'agent'`）的长期事实，分为 `profile`（档案）与 `log`（日志）两类，带有来源 `origin`（`owner`/`tool`/`extract`/`template`/`curation`）。
- **记忆快照（Memory Snapshot）**：每次记忆变更在同事务中生成的快照记录，包括最多 30 个常规滚动快照（`rolling`）与每日整理首次变更前独立保存、保留 7 天的整理前专用快照（`pre_curation`）。
- **统筹群（Coordinated Group）**：由一名管理员 Bot 统筹拆解群目标、委派子任务并按验收标准验收的群聊模式（`group_mode = 'coordinated'`），区别于轮流发言的接力群（`relay`）。

## 范围说明

### In Scope

1. 后端契约与 Worker 护栏补齐（不新增未授权物理表，严格复用 Spec 002 的 83 张 PG17 物理表）。
2. 右栏三模式导航架构（`summary` / `settings` / `routine`）及响应式宽窄屏交互。
3. 机器人右栏设置全项功能与 `robot-v1` + 自定义图片头像选择器。
4. 群聊右栏详情成员管理与群聊右栏设置全项功能（含统筹群与群目标）。
5. 例程编辑子页（机器人与群聊通用，支持新建、编辑、暂停/恢复、立即测试、执行历史与删除）。
6. 记忆管理系统弹窗（汇总与设置顶栏双入口、未读蓝点、记忆 CRUD、每日整理、快照对比与恢复）。
7. 身份认知修订历史弹窗与聊天时间线 `identity-changed` 事件点击联动。
8. 企业空间双仓边界强制执行（隐藏并拒绝自定义模型配置、隐藏音色覆写、企业云电脑只读状态与镜像更新、模板清洗）。

### Out of Scope

- Flutter 移动端（`Spec 014`）的界面改造（仅确保新增后端字段向后兼容）。
- 共享用户记忆（`scope = 'user'`）的管理界面与快照恢复。
- 记忆主题槽、到期字段或写入期 LLM 裁决。
- 新增数据库迁移或物理表（全部落于既有 `bots`、`channels`、`memory_*`、`bot_identity_revisions` 表）。

## 需求

### 需求 1：后端契约补齐与 Worker 整理护栏对齐

**用户故事：** 作为桌面端前端与机器人所有者，我希望服务端接口返回设置页与记忆管理所需的完整字段并严格执行每日整理护栏，以便界面读写一致、不出现字段缺失或越权修改。

#### 验收标准

1. WHEN 客户端调用 `GET /api/client-bootstrap` 或 `GET /api/bots/:id` THEN System SHALL 在机器人对象中返回 `voice`、`targetComputerId`、`hasAvatar`、`imageGenerationEnabled`、`notifyLevel`、`instructions`（`GET /api/bots/:id` 必返；`bootstrap` 可返完整或配合刷新），个人空间返回 `model`/`effectiveModel`/`inferenceFallback`，企业空间经 `WorkspaceModelGuard::sanitize_bot_view_for_space` 彻底剥离模型字段。
2. WHEN 客户端调用 `PATCH /api/bots/:id` 更新 `targetComputerId`（`null` 表示跟随默认）、`imageGenerationEnabled`、`notificationsEnabled`、`identityRecognition`/`instructions`、`model`、`voice`、`icon`、`color`、`name`、`title`、`description` THEN System SHALL 正确持久化并推送 `bot.updated` 事件；在企业空间提交 `model` 或 `inferenceConfig` 时拒绝并返回 `403 enterprise_model_managed_by_hub`。
3. WHEN 客户端调用 `POST /api/bots/:id/memories` 或 `PATCH /api/bots/:id/memories/:mid` 传入可选 `reason`（≤200 字符）THEN System SHALL 将 `reason` 写入对应快照的 `changes` 条目；查询 `GET /api/bots/:id/memory-snapshots` 时，为 `pre_curation` 快照附带 `expiresAt`（`createdAt + 7天`）。
4. WHEN 客户端调用 `GET/PATCH /api/bots/:id/memory-curation` 或 `POST /api/bots/:id/memory-curation/run` THEN System SHALL 返回包含所有者生效 `timeZone` 的最新 `curation` 状态，并在配置修改、开始执行、完成/跳过/失败时写入 `memory.curation.changed` 事件。
5. WHEN Worker 执行 `execute_curation_turn` 每日记忆整理时 THEN System SHALL 使用 `botseat_core::memory::MemoryCurationGuardState` 强制执行退役上限（`min(max(3, floor(active * 0.2)), 30)`）、写入上限（`10`）、禁止 `forget`/`replace`、禁止退役或覆盖 `origin = 'owner'` 事实，且达到上限时标记为 `partial`。
6. WHEN 客户端调用 `GET /api/client-bootstrap`、`PATCH /api/channels/:id/profile`、`PUT/DELETE /api/channels/:id/avatar`、`PATCH /api/channels/:id/coordination`、`PUT /api/channels/:id/members`、`PATCH /api/channels/:id/notification-mute` THEN System SHALL 在群聊视图中返回 `hasAvatar`、`avatarUrl`、`coordinatorBotId`、`wakePolicy`、`notificationsMuted`，支持删除群头像，支持仅修改 `goalCriteria` 而不传 `goalTitle` 时保留既有标题更新验收标准，并广播渠道更新事件。

### 需求 2：右栏多模式导航与记忆双入口

**用户故事：** 作为用户，我希望在右栏流畅切换「详情汇总」「设置」和「例程编辑」，并能在不额外跳转的情况下快速进入机器人的记忆管理。

#### 验收标准

1. WHEN 用户打开机器人私聊或群聊右栏 THEN System SHALL 默认展示 `summary` 模式；右上角提供「设置」图标按钮与「关闭」按钮；若当前目标为机器人，则在 `summary` 与 `settings` 模式顶栏右侧均展示大脑图标「记忆」入口（方案 B）。
2. WHEN 当前机器人收到 `memory.changed` 实时事件且记忆弹窗未打开 THEN System SHALL 在该机器人对应的记忆入口图标上显示未读提示蓝点；用户打开记忆弹窗后立即清除该机器人的未读蓝点。
3. WHEN 用户在 `settings` 或 `routine` 模式点击左上角「返回」按钮 THEN System SHALL 从 `settings` 返回 `summary`，从 `routine` 返回进入前的模式（`summary` 或 `settings`）；切换当前选中的机器人或群聊时自动重置回 `summary` 模式并清理未提交的临时 UI 状态。
4. WHEN 视口宽度 ≥1024px 与 <1024px 之间切换 THEN System SHALL 保持原有宽屏 360px 停靠（`.bs-inspector-shell`）与窄屏滑出抽屉（`.bs-inspector-drawer`）单一挂载行为，绝不同时渲染双份 VNC 连接。

### 需求 3：机器人右栏设置页与 `robot-v1` 头像选择器

**用户故事：** 作为机器人所有者，我希望在右栏设置页一站式管理机器人的头像、资料、身份认知、语音、通知、模型、云电脑、生图能力、例程、模板导出和删除操作。

#### 验收标准

1. WHEN 用户点击机器人设置页顶部居中头像 THEN System SHALL 打开头像选择浮层（方案 A），支持：
   - 调整 `robot-v1` 造型（形态、外壳、眼睛、表情/腮红）与 16 套调色盘配色，并支持「重置默认」；
   - 上传自定义图片头像（≤5 MiB，自动预览并调用 `PUT /api/bots/:id/avatar`）以及「清除自定义图片」恢复 `robot-v1` 造型（调用 `DELETE /api/bots/:id/avatar`）。
2. WHEN 用户编辑「名称」「标签」「描述」THEN System SHALL 以 400ms 防抖自动保存并在 `onBlur` / 卸载时立即落盘；若名称被清空则失焦后自动回滚原名称，保存失败时保留草稿并展示内联错误提示。
3. WHEN 用户编辑「身份认知」（上限 20,000 字符）THEN System SHALL 不自动防抖覆盖，而是展示显式「保存」按钮；若编辑期间 `bot.instructions` 被机器人更新导致基准漂移，则立即展示冲突提示并提供「放弃草稿」与「覆盖保存」两种操作。
4. WHEN 处于个人空间 THEN System SHALL 展示「对话音色」（跟随服务端生效 TTS 路由展示对应音色下拉或输入）、「模型覆写」（支持「使用全局模型」或独立选择 `服务商 → 模型 → 推理强度`，展示当前生效模型与回退警告）、「云电脑绑定」（跟随默认或指定云电脑，离线时展示不静默回退的琥珀色提示）与「生图能力开关」（未配生图模型时展示引导提示）。
5. WHEN 处于企业空间 THEN System SHALL 严格隐藏「模型覆写」与「对话音色」分组；「云电脑」区域降级为只读状态卡片（展示当前绑定云电脑名称/镜像版本，若有可用更新则提供确认升级入口）；「分享为模板」导出 JSON 时自动剥离模型和敏感凭据。
6. WHEN 用户点击底部「分享为模板」或「删除机器人」THEN System SHALL 分别拉取该机器人例程并下载清洗后的模板 JSON 文件，或拉起既有二次确认删除弹窗（主机器人禁用删除并说明原因）。

### 需求 4：身份认知修订历史与聊天时间线联动

**用户故事：** 作为机器人所有者，我希望每次机器人或我自己修改身份认知都能追溯历史版本、逐行对比差异并一键恢复，且能在聊天记录里直接点开查看。

#### 验收标准

1. WHEN 用户点击身份认知标题栏的「变更历史」图标 THEN System SHALL 打开 `IdentityHistoryDialog`，左侧列出最近 50 条修订（来源、时间、字数），右侧展示所选修订与当前版本的行级增删 Diff（绿色 `+` / 红色 `−`），点击「恢复此版本」调用 `POST /api/bots/:id/identity/revisions/:rid/restore` 并刷新设置页草稿基准。
2. WHEN 聊天时间线中存在 `metadata.event === "identity-changed"` 的系统事件消息 THEN System SHALL 将其渲染为可点击的身份变更提示条（不展示身份全文）；点击后直接打开 `IdentityHistoryDialog` 并定位到对应 `revisionId`，对比该修订与其前序版本，并提供「恢复到修改前」按钮（若 `previousRevisionId` 为空则恢复为空字符串）。

### 需求 5：群聊右栏详情与设置页完整复刻

**用户故事：** 作为群聊所有者，我希望在群聊右栏方便地管理群成员、调整群头像和名称简介、配置统筹群模式与群目标、设置免打扰以及管理群例程。

#### 验收标准

1. WHEN 用户在群聊右栏处于 `summary` 模式 THEN System SHALL 展示成员区（显示当前人数/上限，统筹群展示「统筹」徽章，每个成员行点击可跳转该机器人私聊，管理员展示「管理员」徽章，悬浮可移除成员但至少保留 1 人并带二次确认，底部提供「添加成员」下拉菜单，超出模式上限或无可选活跃 Bot 时禁用）以及群例程摘要区与活动/资料区。
2. WHEN 用户切换到群聊 `settings` 模式 THEN System SHALL 展示：
   - **群头像编辑器**：支持拖拽/选择/粘贴图片上传（裁剪为 512×512 PNG 并调用 `PUT /api/channels/:id/avatar`）、按描述文字生成渐变首字头像预览并保存、以及有自定义头像时「移除头像」（调用 `DELETE /api/channels/:id/avatar`）；
   - **群名称与简介**：400ms 防抖 + `onBlur` 立即保存（调用 `PATCH /api/channels/:id/profile`）；
   - **统筹群协作配置**：接力群（`relay`）/统筹群（`coordinated`）模式切换（当成员超过接力群上限时禁用切回接力群并提示先移除成员）、统筹群下的管理员 Bot 下拉选择、唤醒策略（`chief_first` / `all_turns`）、群目标标题（≤200 字，带当前目标状态徽章）与验收标准（≤4,000 字），点击「保存协作配置」调用 `PATCH /api/channels/:id/coordination`；
   - **免打扰开关**：实时调用 `PATCH /api/channels/:id/notification-mute` 并同步侧栏状态。

### 需求 6：右栏例程编辑子页（机器人与群聊通用）

**用户故事：** 作为用户，我希望在右栏查看例程列表时直接点击进入编辑或新建例程，而无需跳出当前对话上下文。

#### 验收标准

1. WHEN 用户在 `summary` 模式（活动页例程区）或机器人 `settings` 模式（自动化区）点击已有例程或「新建例程」按钮 THEN System SHALL 切换右栏到 `routine` 模式并记住返回目标模式。
2. WHEN 用户在 `routine` 模式操作 THEN System SHALL 支持新建或更新例程（名称、提示词、调度类型 `cron`/`interval`/`event` 及参数）、暂停/恢复、立即测试运行、查看最近执行记录与二次确认删除（删除后返回上一模式并刷新列表）。

### 需求 7：记忆管理系统（CRUD、每日整理与实时同步）

**用户故事：** 作为机器人所有者，我希望能够查看、搜索、新增、编辑和永久删除机器人的记忆，并掌控每日自动整理计划。

#### 验收标准

1. WHEN 用户打开机器人记忆弹窗并处于「记忆」标签页 THEN System SHALL 展示：
   - **每日记忆整理卡片**：开关、`HH:MM` 每日运行时间输入框、「立即整理」按钮（正在运行时禁用并显示「整理中…」，遇到 `409` 时提示已在运行）及最近运行状态（已完成 / 达单次上限可继续 / 无变更跳过 / 失败 / 已取消 / 每日定时计划）；
   - **搜索与工具栏**：实时关键词搜索过滤、新增（`+`）按钮与手动刷新按钮；
   - **记忆列表**：展示内容单行截断与元信息（`档案`/`日志` · `YYYY-MM-DD` · 来源），打开弹窗期间通过实时事件新增的条目展示蓝色 `New` 标签，悬浮显示快捷删除按钮；
   - **底部栏**：展示总数（及新增计数）与「清空记忆」按钮。
2. WHEN 用户点击某条记忆 THEN System SHALL 进入单条详情子视图（顶部 `← 所有记忆` 返回），完整显示折行正文、元信息、「编辑记忆」按钮和「删除记忆」按钮；若该记忆在查看期间被外部删除或替换，则展示清晰的状态提示。
3. WHEN 用户新增或编辑记忆 THEN System SHALL 弹出编辑对话框，包含内容输入（1～500 字符实时计数）、类型选择（`profile` 档案 / `log` 日志）、可选变更原因（≤200 字符）；新增重复文本时提示「该记忆已存在」；编辑期间若该条目被并发修改（前端比对或后端返回 `409`）则阻止覆盖并提示刷新后重试。
4. WHEN 用户删除单条记忆或清空全部记忆 THEN System SHALL 弹出二次确认对话框，明确告知「将同步从全部历史快照中永久抹除且不可撤销」；确认后调用对应 `DELETE` 接口并刷新列表与快照。

### 需求 8：记忆变更记录、快照对比与一键恢复

**用户故事：** 作为机器人所有者，我希望查看机器人记忆的每次变更历史，对比任意快照与当前记忆的差异，并在记忆改坏时一键恢复到历史状态或整理前快照。

#### 验收标准

1. WHEN 用户切换到记忆弹窗的「变更记录」标签页 THEN System SHALL 展示快照时间线，区分常规快照（最多 30 个，展示时间、来源及新增/替换/退役/删除计数）与整理前专用快照（带琥珀色「整理前」徽章、事实条数与 7 天剩余倒计时，到期后自动过滤隐藏）。
2. WHEN 用户点击某条快照记录 THEN System SHALL 展开变更详情：逐条显示操作类型、事实正文（永久删除项显示「已永久删除」脱敏占位）、替换前原文与本地化原因说明；点击「查看快照对比」按 `(logicalId, tier)` 精确分为「快照后已移除」「快照后新增」「未变化」三组展示。
3. WHEN 用户点击「恢复此快照」并二次确认 THEN System SHALL 调用 `POST /api/bots/:id/memory-snapshots/:sid/restore`，明确说明当前独有记忆会被软退役而非永久删除，恢复成功后刷新记忆列表与变更记录。

### 需求 9：聊天内共享机器人角色模板卡片（阶段 6）

**用户故事：** 作为 BotSeat 用户，当机器人在聊天中通过 `CreateBotShareJson` 工具分享角色模板时，我希望在桌面端聊天时间线直接看到结构化的角色模板卡片、查阅完整配置详情、按需发布或取消发布，并一键幂等导入创建一个仅归属我自己的新机器人。

#### 验收标准

1. WHEN 机器人发送 `metadata.type === "bot-template"` 且携带有效角色模板（兼容 `metadata.botTemplateRecipe` 与 `metadata.template.recipe` 两种结构）的消息 THEN System SHALL 在桌面端聊天时间线将其渲染为液态玻璃风格的共享角色模板卡片，展示模板名称、状态徽章（`已发布` / `草稿` / `已取消发布`）、机器人头像预览、角色说明摘要及包含的记忆/技能/例程/插件概览；非机器人消息或缺失有效模板数据的消息不得误渲染为模板卡片。
2. WHEN 用户点击卡片的头像预览或「查看详情」按钮 THEN System SHALL 打开只读模板详情弹窗，支持在「概览」「上下文（角色指令/记忆/技能）」「例程」「集成（插件）」与条目正文之间层级浏览与返回，且查看模板绝不修改原机器人数据。
3. WHEN 客户端调用 `POST /api/channel-messages/:mid/bot-template` 执行 `publish`、`unpublish` 或 `import`（缺省 `action` 兼容旧版直接导入）THEN System SHALL：
   - 对 `publish`：仅当卡片处于 `draft` 状态时在事务与咨询锁保护下切换为 `published`，自动将同一发送机器人的旧版 `published` 模板卡片置为 `unpublished` 并写入 `channel.message.updated` 事件（若已处于 `published`/`unpublished` 则幂等返回当前消息）；
   - 对 `unpublish`：当卡片处于 `published`（含旧版未显式写 `cardState` 的默认发布态）时切换为 `unpublished`、清空 `shareUrl` 并写入 `channel.message.updated` 事件；
   - 对 `import`：仅允许在 `published` 状态下导入（`draft`/`unpublished` 返回 `409 template_unavailable`）；当传入 `clientId`（或别名 `importId`，长度 8～120 字符）时通过 `idempotency_keys` 严格幂等，重复提交返回同一已创建机器人而不重复建号；
   - 导入永远创建归属当前导入用户的**独立新机器人**（遵循「每个机器人仅有一位所有者，角色模板可共享，机器人不可共享」红线），写入清洗后的模板记忆（`profile`/`log`）与私有技能，并通过 `create_and_register_enterprise_bot` 完成企业空间登记。
4. WHEN 处于企业空间 THEN System SHALL 在 `GET /api/channel-messages/:mid/bot-template/recipe` 与 `POST /api/channel-messages/:mid/bot-template` 均递归剥离全部 25 个模型/凭据/主机敏感字段，导入的新机器人 `inference_config` 必须为空，严禁生成对外公开 `shareUrl`；前端卡片在企业空间明确展示「仅团队/企业内」可见性，并提示企业级统一分发与审核由企业模板中心（Hub）管理。
5. WHEN 用户在桌面端卡片点击「使用模板」完成导入 THEN System SHALL 展示导入中状态与完成态，自动刷新工作区侧栏快照，并提供「打开机器人」按钮直接跳转进入新机器人的私聊对话；更多菜单支持下载清洗后的模板 JSON（调用 `GET /api/channel-messages/:mid/bot-template/recipe`）以及在已发布态执行「取消发布」；全部新增文案完整支持 `zh-CN` 与 `en-US` 双语切换。

## 非功能需求

### 非功能需求 1：液态玻璃视觉一致性与无障碍

1. WHEN 页面处于浅色模式、深色模式、原生液态玻璃、关闭玻璃以及 5 种强调色任一组合下 THEN System SHALL 全部使用 `tokens.css` / `components.css` 语义令牌，禁止引入 `OutcomeGo` 的硬编码浅/深灰边框色值，并确保文本对比度与焦点环（`var(--shadow-focus)`）符合设计规范。
2. WHEN 所有新增交互文案渲染时 THEN System SHALL 完整支持 `zh-CN` 与 `en-US` 双语切换。

### 非功能需求 2：并发一致性与抗竞态

1. WHEN 记忆面板在读写并存或事件流高频推送期间刷新 THEN System SHALL 通过代际号状态机（`createMemoryView`）丢弃早于最新写操作的过期读响应，并以 50ms 防抖合并实时刷新事件。
2. WHEN 身份认知或单条记忆发生并发修改 THEN System SHALL 通过基准内容/哈希校验阻止静默覆盖。

### 非功能需求 3：双仓隔离与安全边界

1. WHEN 处于企业空间 THEN System SHALL 在前端隐藏所有自定义模型与音色设置，并在服务端对模型写操作强制返回 `403 enterprise_model_managed_by_hub`；身份变更时间线事件与系统日志不得泄露身份认知全文；单条记忆永久删除必须在同事务中从全部快照抹除原文。

### 非功能需求 4：性能与工程纪律

1. WHEN 切换右栏模式或打开记忆弹窗 THEN System SHALL 通过懒加载与按需拉取保持主聊天视图无卡顿，且在 `prefers-reduced-motion: reduce` 下关闭位移动效。
2. WHEN 代码合入前验证 THEN System SHALL 100% 通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、临时 PG17 集成测试、`npm run typecheck`、`npm run test` 与 `npm run build`。

## 成功定义

- 需求 R1～R9 全部验收标准在自动化测试与真实运行环境中逐项通过。
- 机器人右栏三模式（`summary` / `settings` / `routine`）、群聊右栏三模式（成员/设置/统筹群/群例程）、记忆管理系统（CRUD/整理/快照对比恢复）、身份历史弹窗与聊天时间线联动全部端到端可用。
- 独立复核 Agent 完成代码与业务验收复核（最多 2 轮闭环）并确认无阻塞问题。
