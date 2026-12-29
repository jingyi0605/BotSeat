# 需求文档 - 存储管理

状态：In Progress

## 简介

随着 BotSeat 长期运行，用户会在服务端 PostgreSQL、内容寻址附件库、插件媒体、语音模型、沙箱工作区、本地托管服务日志/备份以及桌面客户端缓存中持续累积大量数据。此前桌面端仅在「本地服务」中展示粗粒度的容器总磁盘占用，用户既无法看清整套组件各类型的空间占比，也缺乏统一入口对机器人对话与运行记录、附件和日志进行安全清理。

本功能面向个人空间与企业空间桌面端用户（同时兼容托管 Web 模式下展示和清理服务端存储），提供按类型汇总的整套组件存储视图及三类核心清理操作。

## 术语表

- **System**：BotSeat 服务端（`botseat-server`）、本地托管服务/CLI（`botseat-cli`）及桌面客户端（`apps/desktop` + `src-tauri`）组成的整套组件。
- **整套组件存储占用**：涵盖当前连接服务端（PostgreSQL 数据库各业务表、附件目录、插件媒体、语音模型、插件状态、OS 沙箱工作区）与桌面端本机组件（桌面缓存、草稿/离线暂存、本地服务日志、本地运行时/容器引擎/升级备份）的统一汇总空间。
- **机器人信息**：某个或全部机器人产生的对话历史（`channel_messages`、`channel_rounds`、`channel_deliveries`、`channel_notifications`、`channel_read_states`）、上下文与运行记录（`context_sessions`、`runs`、`run_items`、`run_side_effects`、`subagents`、`automation_results`、`voice_sessions`、`voice_turns`），以及可选的记忆数据（`memory_facts`、`memory_revisions`、`memory_snapshots`）。清理时保留机器人实体及人设配置。
- **孤立附件**：不再被任何存活消息、活跃资料库条目、目标交付物或用户头像引用的 `assets` 记录与磁盘文件，以及残留上传临时文件（`.tmp`）。
- **日志与运行记录**：服务端数据库历史事件与执行日志（`events`、已结束 `job_queue`、`outbox_deliveries`、过期 `idempotency_keys`、`plugin_invocations`、`plugin_activities`、`routine_executions`、`enterprise_collab_events`）以及本机安装目录与客户端产生的日志文件（`logs/*.log`、`update.log`、`update-events.jsonl` 等）。

## 范围说明

### In Scope

- 服务端提供存储占用汇总接口与三类清理接口（机器人信息、附件、日志），覆盖当前认证用户作用域数据与服务端组件目录占用。
- 桌面端 Tauri 宿主提供本机组件（客户端缓存/暂存、本地托管服务日志、运行时/引擎/备份等）存储占用统计与本地缓存/日志清理命令。
- 桌面端设置页面左侧导航栏在「服务器」之后新增「存储管理」一级 Tab，展示总占用、按类型占比分布条、各类型明细、按机器人明细以及交互式清理确认流程。
- 个人空间与企业空间均可查看与清理自身有权管理的数据；托管 Web 模式自动隐藏仅限桌面宿主可用的本地缓存/本机文件项，保留服务端存储统计与清理。

### Out of Scope

- 不支持在存储管理页直接删除机器人实体或销毁 PostgreSQL 实例（卸载服务仍在「服务器 -> 本地服务」中操作）。
- 不主动执行危险的全局 `docker system prune` 或删除正在使用的容器镜像与卷。
- 不在本 Spec 中实现移动端 Flutter 版本的存储管理页面。

## 需求

### 需求 1：按类型汇总并展示整套组件的存储占用

**用户故事：** 作为桌面端用户，我希望在设置页面的「存储管理」中直观看到整套组件按类型汇总的空间占用及占比，以便快速定位占用空间最大的组件。

#### 验收标准

1. WHEN 用户打开桌面端设置页面并切换到「存储管理」标签页 THEN System SHALL 在左侧导航栏「服务器」之后展示「存储管理」入口，并加载汇总视图。
2. WHEN 存储汇总加载完成 THEN System SHALL 展示整套组件的总占用字节数、可视化类型占比分布条，以及按类型分组的占用明细，至少覆盖以下类型：
   - **机器人信息**（含对话消息/运行记录、机器人记忆，以及按机器人维度的明细列表）
   - **附件与媒体**（含服务端附件库、孤立附件与临时文件、外部插件媒体、桌面本地附件预览缓存）
   - **日志与运行记录**（含服务端运行/事件日志、本地托管服务及客户端日志文件）
   - **数据库与资料**（PostgreSQL 中除机器人信息与日志表外的目标、资料库、配置与索引开销，且不得与机器人信息/日志表重复累加）
   - **语音模型与插件**（语音离线模型/运行时目录与插件状态目录，父子目录不得重复计数）
   - **沙箱、运行时与缓存**（OS 沙箱工作区、本地托管服务运行时/引擎/升级备份、桌面图标与草稿缓存）
3. WHEN 当前桌面端连接到本地托管服务时 THEN System SHALL 合并展示服务端与本机托管组件占用，且不得将本地 PostgreSQL 数据目录与服务端数据库占用重复相加。
4. WHEN 当前运行于托管 Web 模式或连接到远程服务端时 THEN System SHALL 正常展示服务端汇总占用，并对不可用的本机宿主指标优雅降级而不报错。
5. WHEN 用户点击「刷新」按钮 THEN System SHALL 重新统计服务端与本机最新占用并更新页面数值。

### 需求 2：支持清理机器人信息

**用户故事：** 作为用户，我希望能够按单个机器人或全部机器人清理其对话历史与运行记录，并可自主选择是否同时清理机器人记忆，以便在保留机器人人设与配置的前提下释放空间。

#### 验收标准

1. WHEN 用户查看机器人信息明细列表 THEN System SHALL 展示每个当前用户所属机器人的名称、消息条数、运行记录数、记忆条数、关联附件大小与估算总占用。
2. WHEN 用户选择清理单个机器人或全部机器人并确认 THEN System SHALL 取消该范围内仍在运行的任务，清空对应私聊频道消息/轮次/通知/已读游标，重置上下文会话（`context_sessions`），并删除该机器人已结束的历史 `runs`（级联 `run_items`/`run_side_effects`/`automation_results`）、`subagents` 与 `voice_sessions`，同时完整保留机器人本体、人设与技能配置。
3. WHEN 用户勾选「同时清理机器人记忆」并确认 THEN System SHALL 同步清空所选机器人的 `memory_facts`、`memory_snapshots` 与 `memory_revisions`；若未勾选，则完整保留记忆数据。
4. WHEN 清理完成 THEN System SHALL 返回实际清理的消息数、运行记录数、记忆条数及释放估算，并自动刷新存储占用汇总视图。

### 需求 3：支持清理附件与媒体

**用户故事：** 作为用户，我希望能够按需清理孤立/未引用附件、桌面本地附件预览缓存以及历史聊天附件与插件媒体，以便快速回收大体积文件占用且不误删重要交付物或置顶资料。

#### 验收标准

1. WHEN 用户选择「清理孤立附件与本地缓存」并确认 THEN System SHALL 删除服务端无任何活跃引用的 `assets` 记录与对应磁盘文件、服务端 `assets/.tmp` 残留临时文件、磁盘孤立文件，以及桌面端 `open-asset` 附件预览缓存。
2. WHEN 用户选择「清理聊天附件与插件媒体」并指定时间范围（全部 / 30 天前 / 90 天前）并确认 THEN System SHALL：
   - 清理指定时间范围内消息元数据中的附件引用（保留消息文本并标记附件已清理）；
   - 同步清理对应的未置顶聊天自动入库 `library_entries` 记录，但严格保护已置顶资料（`pinned = true`）、目标交付物引用（`outcome_outputs`）以及用户头像引用（`users.avatar_sha256`）；
   - 清理外部消息插件媒体目录（`plugin_media_root`）中匹配时间范围的媒体文件；
   - 立即回收由此产生的孤立 `assets` 磁盘文件并返回实际释放字节数与删除文件数。
3. WHEN 附件清理完成后 THEN System SHALL 重新统计并更新总占用与「附件与媒体」分类占用。

### 需求 4：支持清理日志与运行记录

**用户故事：** 作为用户，我希望能够一键清理服务端历史运行日志和本地托管服务的日志文件，以防日志无限增长占满磁盘。

#### 验收标准

1. WHEN 用户选择清理日志并指定保留策略（保留最近 7 天 / 保留最近 30 天 / 清理全部）并确认 THEN System SHALL：
   - 清理服务端数据库中超出保留范围的历史运行与事件日志（`events`、已终结的 `job_queue`、已投递/失败的 `outbox_deliveries`、已过期的 `idempotency_keys`、`plugin_invocations`、`plugin_activities`、`routine_executions`、`enterprise_collab_events`），不得删除处于 `queued`/`running`/`pending`/`delivering` 状态的活跃任务记录；
   - 在桌面端存在本地服务日志时，对正在被进程持有的活跃日志文件（如 `daemon.log`、`postgres.log`、`update.log`）采用安全截断（truncate）清空，对历史归档日志（如 `bootstrap-*.log`、`update-events.jsonl` 等）执行删除或按保留天数清理。
2. WHEN 日志清理完成后 THEN System SHALL 返回清理的数据库记录数、清理/截断的本地日志文件数及释放字节数，并刷新页面占用显示。

### 需求 5：设置页交互体验、权限边界与数据安全

**用户故事：** 作为用户，我希望清理操作有清晰的确认提示、影响范围说明和结果反馈，防止误操作且能即时感知清理效果。

#### 验收标准

1. WHEN 用户触发任意清理操作 THEN System SHALL 弹出明确说明影响范围（保留内容 vs 删除内容）的确认对话框，未确认前不得执行任何删除。
2. WHEN 在企业空间打开存储管理 THEN System SHALL 仅允许用户查看和清理归属于本人的机器人信息及受允许范围的附件/日志，服务端接口强制校验 `AuthContext`。
3. WHEN 桌面端执行其他缓存清理（如网页图标缓存 `link-favicons`）或任一组件清理失败 THEN System SHALL 向用户展示清晰可读的中文/英文状态或错误提示，不得静默吞错。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 打开「存储管理」或点击刷新 THEN 服务端存储统计与本地目录扫描应采用异步非阻塞 I/O，在常规数据量下于 2 秒内返回汇总结果。
2. WHEN 执行目录遍历时 THEN 必须显式跳过符号链接（symlink），避免循环遍历或越界扫描。

### 非功能需求 2：可靠性

1. WHEN 某一个次级磁盘目录不存在或无权限访问 THEN System SHALL 将该子项统计为 `0` 字节或标记不可用，不得导致整个存储汇总接口失败。
2. WHEN 删除 `assets` 磁盘文件失败或部分文件已不存在 THEN System SHALL 幂等容错，确保数据库事务与文件系统状态保持一致。

### 非功能需求 3：可维护性

1. 服务端存储汇总与清理逻辑集中在 `crates/botseat-server/src/storage/` 模块中，桌面端本地存储统计与清理集中在 `apps/desktop/src-tauri/src/storage.rs` 模块中，前端 UI 集中在 `apps/desktop/src/features/settings/StorageSection.tsx`。
2. 所有文案同时提供 `zh-CN` 与 `en-US` 双语键值，代码遵循 Workspace Rust 与 TypeScript/React 工程规范。
