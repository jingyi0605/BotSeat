# 设计文档 - 存储管理

状态：In Progress

## 1. 概述

### 1.1 目标

- 提供面向整套 BotSeat 组件（服务端数据库、服务端文件目录、本地托管服务/容器引擎/备份、桌面客户端本地缓存与日志）的统一存储占用视图，按类型清晰汇总且杜绝重复计数。
- 提供安全、事务化的三类定向清理能力：**机器人信息**、**附件与媒体**、**日志与运行记录**（以及桌面端附加缓存清理）。
- 在桌面端设置页面左侧导航栏「服务器」之后新增独立的「存储管理」一级标签页，复用现有 Settings 设计体系与组件原语。

### 1.2 覆盖需求

- `requirements.md` 需求 1：按类型汇总并展示整套组件的存储占用
- `requirements.md` 需求 2：支持清理机器人信息
- `requirements.md` 需求 3：支持清理附件与媒体
- `requirements.md` 需求 4：支持清理日志与运行记录
- `requirements.md` 需求 5：设置页交互体验、权限边界与数据安全

### 1.3 技术约束

- 后端：Rust + Axum + SQLx（PostgreSQL 17），遵守 `botseat-core` 单向依赖边界；不修改既有表结构（无需新增 SQL 迁移）。
- 桌面端宿主：Tauri v2 Rust 命令，复用 `LocalDeployManager::resolved_install_dir()`、`app_cache_dir()`、`app_data_dir()`、`app_log_dir()`。
- 前端：React + TypeScript + Tailwind + 现有 `SettingsUi` / `components/ui` 原语 + `zh-CN`/`en-US` 双语 i18n。
- 认证授权：服务端接口全部经由现有 `auth_middleware` 校验，基于 `AuthContext` 限定机器人等用户归属数据。

## 2. 架构

### 2.1 系统结构

```
Desktop SettingsView ("storage" Tab -> StorageSection.tsx)
 ├── Server API (WorkspaceApi -> /api/storage/*)
 │    ├── GET  /api/storage/summary
 │    ├── POST /api/storage/cleanup/bots
 │    ├── POST /api/storage/cleanup/attachments
 │    └── POST /api/storage/cleanup/logs
 └── Desktop Host Bridge (hostBridge -> Tauri commands, desktop only)
      ├── desktop_storage_summary(serverUrl)
      └── desktop_storage_cleanup({ scope, olderThanDays })
```

前端 `StorageSection` 并行请求 `api.getStorageSummary()` 与（桌面模式下）`bridge.getDesktopStorageSummary(serverUrl)`，在前端将服务端各类型与本机组件各类型按统一分类合并，渲染：
1. 顶栏总占用摘要 + 彩色分段占比条（按 6 大分类）+ 刷新按钮；
2. 可清理核心三大板块卡片（**机器人信息**、**附件与媒体**、**日志与运行记录**），每块显示详细构成、占用大小及对应清理按钮；
3. 只读汇总板块（**整套组件其他占用**：数据库基础与资料、语音模型与插件、沙箱/本地运行时/容器引擎/升级备份，以及桌面端通用缓存清理）。

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-server/src/storage/` | 统计 PostgreSQL 分表与服务端磁盘占用；执行机器人信息、附件、日志清理 | `AppState`、`AuthContext`、清理请求 JSON | `StorageSummaryView`、`*CleanupReport` |
| `apps/desktop/src-tauri/src/storage.rs` | 统计桌面本地缓存、草稿暂存、客户端日志及本地托管安装目录（日志/运行时/引擎/备份）；执行本地缓存与日志安全清理 | `AppHandle`、`LocalDeployManager`、`serverUrl`、清理参数 | `DesktopStorageSummaryView`、`DesktopStorageCleanupReport` |
| `apps/desktop/src/lib/api-client.ts` & `host-bridge.ts` | 封装服务端 `/api/storage/*` HTTP 调用与 Tauri invoke 桥接 | 请求参数 | 强类型 TS 视图模型 |
| `apps/desktop/src/features/settings/StorageSection.tsx` | 汇总合并展示、占比条、机器人明细列表、清理范围选项与二次确认弹窗 | `api`、`bridge`、`locale`、`serverUrl` | 交互式存储管理界面 |

### 2.3 去重统计规则（避免整套组件重复计数）

1. **PostgreSQL 表空间分摊**：
   - 使用 `pg_total_relation_size(c.oid)` 获取当前 `public` schema 下每张表的真实物理占用（含 TOAST 与索引）：
     - `bot_data` 表集合：`channel_messages`, `channel_rounds`, `channel_deliveries`, `channel_notifications`, `channel_read_states`, `context_sessions`, `runs`, `run_items`, `run_side_effects`, `subagents`, `automation_results`, `bot_run_leases`, `memory_facts`, `memory_revisions`, `memory_snapshots`, `memory_curations`, `voice_sessions`, `voice_turns`。
     - `logs` 表集合：`events`, `job_queue`, `outbox_deliveries`, `idempotency_keys`, `plugin_invocations`, `plugin_activities`, `routine_executions`, `enterprise_collab_events`。
     - `database_other` = `max(0, pg_database_size(current_database()) - bot_data_db_bytes - logs_db_bytes)`。
   - 因此 `bot_data_db + logs_db + database_other == pg_database_size(current_database())`，严格零重复。
2. **服务端磁盘目录去重**：
   - 遍历 `asset_root`、`plugin_media_root`、`voice_models_dir`、`voice_runtime_dir`、`plugin_state_root`、`workspace_root` 时，规范化路径并检测父子包含关系（如 `voice_runtime_dir` 默认位于 `voice_models_dir/_runtime`），子目录绝不重复计入父目录之外的总和。
3. **本机托管安装目录与本地服务端去重**：
   - Tauri `desktop_storage_summary` 扫描 `<install_dir>` 时，明确区分：
     - `local_logs`：`<install_dir>/logs`、`<install_dir>/update.log`、`<install_dir>/update-events.jsonl`
     - `local_backups`：`<install_dir>/backups`
     - `local_runtime`：`<install_dir>/runtime`（二进制/内嵌 PG 程序/web/pi-bridge）
     - `local_engine`：`<install_dir>/engine`（Lima/WSL 镜像与虚拟机磁盘）
     - **跳过** `<install_dir>/data/postgres` 与 `<install_dir>/data/assets` 等已由本地服务端 API 精确分类统计的目录（当 `serverUrl` 为本地回环且服务端汇总可用时），避免把本地 PG 和附件双倍计算！

## 3. 组件和接口

### 3.1 服务端 HTTP API

覆盖需求：需求 1、2、3、4、5

路由注册于 `crates/botseat-server/src/router.rs`（自动支持 `/api/*` 与 `/api/v0/*`）：

- `GET /api/storage/summary`
- `POST /api/storage/cleanup/bots`
- `POST /api/storage/cleanup/attachments`
- `POST /api/storage/cleanup/logs`

### 3.2 服务端数据结构

#### 3.2.1 `GET /api/storage/summary` 响应

```json
{
  "generatedAt": "2026-12-29T07:00:00Z",
  "totalBytes": 123456789,
  "categories": [
    {
      "id": "bot_data",
      "bytes": 12000000,
      "itemCount": 1420,
      "cleanable": true,
      "breakdown": [
        { "key": "messages_and_runs", "bytes": 10500000, "itemCount": 1350 },
        { "key": "memories", "bytes": 1500000, "itemCount": 70 }
      ]
    },
    {
      "id": "attachments",
      "bytes": 45000000,
      "itemCount": 86,
      "cleanable": true,
      "breakdown": [
        { "key": "referenced_assets", "bytes": 38000000, "itemCount": 70 },
        { "key": "orphan_assets", "bytes": 4000000, "itemCount": 8 },
        { "key": "temp_uploads", "bytes": 1000000, "itemCount": 2 },
        { "key": "plugin_media", "bytes": 2000000, "itemCount": 6 }
      ]
    },
    {
      "id": "logs",
      "bytes": 8000000,
      "itemCount": 9500,
      "cleanable": true,
      "breakdown": [
        { "key": "event_and_job_logs", "bytes": 5500000, "itemCount": 7200 },
        { "key": "plugin_and_routine_logs", "bytes": 2500000, "itemCount": 2300 }
      ]
    },
    {
      "id": "database_other",
      "bytes": 18456789,
      "itemCount": 0,
      "cleanable": false,
      "breakdown": [
        { "key": "outcomes_and_library", "bytes": 6000000, "itemCount": 120 },
        { "key": "core_and_indexes", "bytes": 12456789, "itemCount": 0 }
      ]
    },
    {
      "id": "models_and_plugins",
      "bytes": 30000000,
      "itemCount": 14,
      "cleanable": false,
      "breakdown": [
        { "key": "voice_models", "bytes": 25000000, "itemCount": 6 },
        { "key": "plugin_state", "bytes": 5000000, "itemCount": 8 }
      ]
    },
    {
      "id": "sandbox_workspace",
      "bytes": 10000000,
      "itemCount": 240,
      "cleanable": false,
      "breakdown": [
        { "key": "os_sandbox", "bytes": 10000000, "itemCount": 240 }
      ]
    }
  ],
  "bots": [
    {
      "botId": "uuid",
      "name": "研究助手",
      "messageCount": 420,
      "runCount": 115,
      "memoryCount": 32,
      "attachmentCount": 12,
      "attachmentBytes": 6400000,
      "estimatedBytes": 3100000
    }
  ],
  "attachmentsSummary": {
    "totalAssetCount": 78,
    "totalAssetBytes": 42000000,
    "orphanAssetCount": 8,
    "orphanAssetBytes": 4000000,
    "chatAttachmentCount": 52,
    "chatAttachmentBytes": 28000000,
    "pluginMediaCount": 6,
    "pluginMediaBytes": 2000000,
    "tempUploadBytes": 1000000
  },
  "logsSummary": {
    "eventCount": 6800,
    "finishedJobCount": 400,
    "pluginLogCount": 1800,
    "routineExecutionCount": 500,
    "totalBytes": 8000000
  }
}
```

#### 3.2.2 `POST /api/storage/cleanup/bots`

请求体：
```json
{
  "botIds": ["uuid"],
  "allBots": false,
  "includeMemories": false
}
```
处理逻辑：
1. 若 `allBots = true`，查询当前用户（`owner_id = auth.user_id`）全部未删除的机器人；否则校验 `botIds` 全部归属当前用户。
2. 对每个目标机器人：
   - 若存在主私聊频道（`find_primary_dm_channel`），复用 `Spec005ChatRepo::clear_channel_history(channel_id, Some(bot_id))` 取消活跃 runs、删除频道轮次/消息/通知/已读状态、重置 `context_sessions`、发送 `channel_cleared` 事件，并执行 best-effort 远端/子代理停止与 preview 撤回。
   - 在事务内删除该机器人已终结的 `subagents`（`parent_bot_id = $1` 且 `status NOT IN ('queued','running')`）、历史已完成/失败/取消 `runs`（级联清理 `run_items`、`run_side_effects`、`automation_results`）、已结束 `voice_sessions`（级联 `voice_turns`）。
   - 若 `includeMemories = true`，复用 `Spec005MemoryRepo::clear_all_bot_memories(bot_id, &auth.user_id)`，并清理该机器人的 `memory_snapshots` 与 `memory_revisions`。
3. 唤醒事件总线并返回：
```json
{
  "ok": true,
  "cleanedBotCount": 1,
  "deletedMessages": 420,
  "deletedRuns": 115,
  "cancelledRuns": 0,
  "deletedMemories": 0,
  "resetContextSessions": 1
}
```

#### 3.2.3 `POST /api/storage/cleanup/attachments`

请求体：
```json
{
  "scope": "orphans_only",
  "olderThanDays": null
}
```
其中 `scope` 支持 `"orphans_only"` | `"chat_attachments"`：
1. 当 `scope == "chat_attachments"`：
   - 计算时间截止点 `cutoff = olderThanDays.map(|d| Utc::now() - Duration::days(d as i64))`。
   - 筛选当前用户可访问的 `channel_messages` 中 `metadata ? 'attachments'` 且满足 `created_at < cutoff`（或全部）的消息：
     - 提取这些消息中的附件 `sha256` 集合；
     - 在事务内将匹配消息的 `metadata` 更新为移除 `attachments` 键并写入 `attachmentsClearedAt` 时间戳（保留原文本内容）；
     - 删除与这批聊天附件对应的、未置顶（`pinned = false`）且非手动上传独立笔记的 `library_entries`（限定 `asset_sha256 = ANY($1)` 且 `kind = 'file'` 且归属当前用户/机器人/群聊，若 `olderThanDays` 生效则同时满足 `created_at < cutoff`）；
   - 清理 `plugin_media_root` 下匹配 `olderThanDays`（或全部）的媒体文件。
2. 两种 `scope` 均执行统一的孤立附件回收：
   - 删除 `library_entries` 中已软删除进回收站（`trashed_at IS NOT NULL`）的记录（仅在清理附件时对回收站进行彻底释放，或保留逻辑清晰：先回收无任何活跃引用的 `assets`）。为安全保守：仅统计和删除**完全无引用**的 `assets`：
     - 不在 `library_entries(asset_sha256)` 中
     - 不在 `outcome_outputs(asset_sha256)` 中
     - 不在 `users(avatar_sha256)` 中
     - 不在任何存活 `channel_messages.metadata->'attachments'` 中
   - 删除满足条件的 `assets` 行并删除对应磁盘文件 `assets.blob_path(sha256)`，累加 `freedBytes`。
   - 清理 `BOTSEAT_ASSET_DIR/.tmp` 下超过 10 分钟（或全部 `.tmp`）的残留临时文件，以及 `BOTSEAT_ASSET_DIR/<2-hex>/<64-hex>` 中在 `assets` 表已无记录的孤立磁盘文件（严格校验文件名是 64 位十六进制且非软链，绝不碰 `auth-secret` 等系统文件）。
3. 返回：
```json
{
  "ok": true,
  "scope": "chat_attachments",
  "clearedMessageCount": 18,
  "deletedLibraryEntries": 12,
  "deletedAssets": 15,
  "deletedTempFiles": 2,
  "deletedPluginMediaFiles": 6,
  "freedBytes": 31457280
}
```

#### 3.2.4 `POST /api/storage/cleanup/logs`

请求体：
```json
{
  "retainDays": 7
}
```
其中 `retainDays: Option<u32>`（`None` 或 `0` 表示清理全部历史日志；`7` / `30` 表示保留最近 N 天）：
1. 在事务内清理各日志/历史状态表：
   - `events`（`created_at < cutoff`；全清时保留最新一条事件以防 SSE 游标重置异常，或按需清空旧记录）
   - `job_queue`（仅 `status IN ('completed', 'dead_letter', 'cancelled')` 且满足时间条件）
   - `outbox_deliveries`（仅 `status IN ('delivered', 'failed')` 且满足时间条件）
   - `idempotency_keys`（`expires_at < now()` 或满足时间条件）
   - `plugin_invocations`（满足时间条件）
   - `plugin_activities`（满足时间条件）
   - `routine_executions`（仅 `status NOT IN ('queued', 'running')` 且满足时间条件）
   - `enterprise_collab_events`（满足时间条件）
2. 统计清理前的估算表占用或删除行数并返回：
```json
{
  "ok": true,
  "retainDays": 7,
  "deletedEvents": 4200,
  "deletedJobs": 310,
  "deletedOutboxDeliveries": 85,
  "deletedIdempotencyKeys": 12,
  "deletedPluginLogs": 920,
  "deletedRoutineExecutions": 140,
  "deletedCollabEvents": 0,
  "totalDeletedRows": 5667
}
```

### 3.3 桌面端 Tauri 本地存储命令

覆盖需求：需求 1、3、4、5

在 `apps/desktop/src-tauri/src/storage.rs` 中新增两个 Tauri 命令并注册到 `lib.rs`：

1. `desktop_storage_summary(server_url: Option<String>) -> DesktopStorageSummaryView`
   - 扫描桌面客户端自身目录（`symlink_metadata` 跳过符号链接）：
     - `attachmentPreviewCache`：`app_cache_dir/open-asset`
     - `faviconCache`：`app_cache_dir/link-favicons`
     - `otherClientCache`：`app_cache_dir` 其余文件（如更新包下载缓存）
     - `draftAndStaging`：`app_data_dir/chat-draft-attachments` + `app_data_dir/durable-staging`
     - `clientLogs`：`app_log_dir`（若存在）
   - 扫描本地托管安装目录（`LocalDeployManager::resolved_install_dir()`，仅当本地已安装或目录存在）：
     - `localServiceLogs`：`<install_dir>/logs` + `update.log` + `update-events.jsonl`
     - `localBackups`：`<install_dir>/backups`
     - `localRuntime`：`<install_dir>/runtime`
     - `localEngine`：`<install_dir>/engine`
     - （可选：`localInstallDir` 路径字符串用于提示）
2. `desktop_storage_cleanup(req: DesktopStorageCleanupRequest) -> DesktopStorageCleanupReport`
   - `scope` 支持：
     - `"attachment_cache"`：清理 `app_cache_dir/open-asset`
     - `"logs"`：安全清理本地日志——对活跃文件（`daemon.log`、`postgres.log`、`update.log`）调用 `set_len(0)` 安全截断，避免破坏运行中进程的打开文件句柄；对 `bootstrap-*.log`、`update-events.jsonl` 及 `app_log_dir` 下的旧文件按 `retainDays`（`0`/全清则全删或截断）清理。
     - `"client_cache"`：清理 `link-favicons` 与 `app_cache_dir` 其他可重建缓存（不触碰登录凭据、偏好设置、快捷键与未发送草稿）。

### 3.4 桌面端设置页 UI 设计

覆盖需求：需求 1、2、3、4、5

1. **导航入口**（`apps/desktop/src/features/settings/settingsNavigation.ts` & `SettingsView.tsx`）：
   - `SettingsTabId` 新增 `"storage"`；
   - `ALL_NAV_ITEMS` 在 `server` 之后新增 `{ id: "storage", labelKey: "settingsTabStorage", icon: HardDrive }`；
   - `getVisibleSettingsTabs` 在 `"server"` 之后插入 `"storage"`（个人空间、企业空间、桌面端与托管 Web 均可见）；
   - `resolveDeepLinkTab` 支持 `"storage"`。
2. **页面布局**（`apps/desktop/src/features/settings/StorageSection.tsx`）：
   - **顶部总览卡片**：
     - 显示整套组件总占用（如 `248.6 MB`）+ 右侧「刷新」按钮；
     - 彩色分段占比条（Segmented Bar）+ 图例（机器人信息、附件与媒体、日志与运行记录、数据库与资料、语音模型与插件、沙箱与本地运行时），鼠标悬浮/下方展示每类精确大小与占比。
   - **板块 1：机器人信息**
     - 汇总头部（总大小、消息数、运行记录数、记忆数）+「清理全部机器人」按钮；
     - 按机器人列表：每个机器人显示名称、消息/运行/记忆/附件计数与占用，以及单独的「清理」按钮；
     - 清理确认弹窗：明确告知将清空对话历史与运行记录并保留机器人人设配置，提供复选框「同时清理机器人记忆（共 X 条）」。
   - **板块 2：附件与媒体**
     - 显示服务端附件库（引用中 / 孤立未引用 / 临时文件）、插件媒体与桌面端本地预览缓存的明细大小；
     - 操作按钮：「清理孤立附件与本地缓存」、「清理聊天附件与媒体」（弹窗支持选择时间范围：全部 / 30 天前 / 90 天前，并明确说明已置顶资料、目标交付物与头像受保护）。
   - **板块 3：日志与运行记录**
     - 显示服务端事件/任务/插件/日程日志与本地托管服务日志文件的条数和大小；
     - 操作按钮：「清理日志」（弹窗支持选择保留策略：保留最近 7 天 / 保留最近 30 天 / 清理全部）。
   - **板块 4：其他组件占用汇总**
     - 只读展示数据库与资料、语音模型与插件、OS 沙箱工作区、本地运行时/容器引擎、升级备份等各组件占用；
     - 桌面端额外提供「清理桌面端通用缓存」（网页图标/更新缓存）快捷行。

## 4. 错误处理与边界条件

- 服务端或本地任一来源加载失败时，另一来源数据仍正常展示，并弹出柔和警告横幅提示局部失败原因。
- 磁盘扫描遇符号链接一律跳过；文件删除遇 `NotFound` 静默忽略并继续处理其余项。
- 清理期间按钮禁用并显示加载状态，防止重复点击；完成后自动刷新汇总并通过 `Banner` 展示实际释放空间与清理计数。
