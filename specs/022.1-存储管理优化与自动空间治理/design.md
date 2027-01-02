# 设计文档 - 存储管理优化与自动空间治理

状态：Implemented

## 1. 概述

### 1.1 目标

- 建立统一的节省空间自动清理策略模型 `StoragePolicySettings`，复用 `system_settings(namespace = 'storage_policy')`，由服务端配置接口与 `botseat-worker` 后台周期维护闭环驱动执行。
- 统一 OS 沙箱工作区目录分类逻辑，将 `workspace_root` 精确拆分为「OS 沙箱组件与运行环境（不可清理）」与「OS 沙箱工作区生成物（可清理）」，并支持按时间范围手动/自动清理生成物。
- 在桌面端存储管理页面完善 OS 沙箱拆分展示、生成物清理确认流，并在页面底部提供「节省空间与自动清理」设置区（含桌面端本地缓存与日志自动清理），严格遵守个人空间与企业空间权限边界。

### 1.2 覆盖需求

- `requirements.md` 需求 1（底部节省空间与自动清理设置）
- `requirements.md` 需求 2（后台与桌面端自动清理策略真实生效）
- `requirements.md` 需求 3（OS 沙箱组件与生成物拆分统计及生成物清理）

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core` 零 IO、`botseat-db` PG17、`botseat-worker`、`botseat-server`、`botseat-daemon`）。
- 前端与桌面宿主：React + TypeScript + Vite（`apps/desktop`）与 Tauri v2（`apps/desktop/src-tauri`）。
- 数据存储：零新增表，策略 JSONB 存入既有 `system_settings(namespace = 'storage_policy')`。
- 认证授权：全部 `/api/storage/*` 路由受 `AuthContext` 鉴权保护；企业空间对本 Spec 新增写接口（`PUT /api/storage/settings` 与 `POST /api/storage/cleanup/sandbox`）返回 `403`（保留 Spec 022 原有清理接口向后兼容）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TB
    UI["StorageSection.tsx\n• OS 沙箱组件(只读) & 生成物(可清理)\n• 底部: 节省空间与自动清理设置"]
    Tauri["src-tauri/src/storage.rs\n• attachment_cache 按天清理\n• logs 按天清理/截断"]
    Core["botseat-core\n• SettingsNamespace::StoragePolicy\n• StoragePolicySettings\n• OsSandboxTopEntryKind 分类规则"]
    Server["botseat-server/src/storage/\n• GET /api/storage/summary (拆分沙箱)\n• POST /api/storage/cleanup/sandbox\n• GET/PUT /api/storage/settings"]
    Library["botseat-server/src/library & spec005\n• 移入回收站写入 trash_purge_at\n• 删机器人写入 archive_purge_at"]
    Worker["botseat-worker/src/storage_policy.rs\n• 周期节流执行自动清理\n• 回收站/日志/附件/孤立块/沙箱生成物"]
    PG["PostgreSQL 17\n• system_settings('storage_policy')\n• library_entries / assets / 日志表"]
    FS["Server Disk\n• workspace_root (runtime vs artifacts)\n• asset_root / plugin_media_root"]

    UI -->|HTTP| Server
    UI -->|Tauri IPC| Tauri
    Server --> Core
    Server --> PG
    Server --> FS
    Library --> PG
    Worker --> Core
    Worker --> PG
    Worker --> FS
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core::storage_policy` | 定义 `StoragePolicySettings` 契约、默认值、校验与 OS 沙箱组件/生成物路径分类纯函数 | JSON / 目录名 | 校验后的配置 / 分类枚举 |
| `botseat-db::repos::library` | 支持写入 `trash_purge_at`、按策略重算既有回收站/归档过期时间、按时间永久清理过期条目 | 保留天数 / 当前时间 | 更新行数 / 清理报告 |
| `botseat-server::storage` | 汇总拆分后的沙箱统计、读写存储策略、执行沙箱生成物清理 | HTTP 请求 + `AuthContext` | 汇总 JSON / 策略 JSON / 清理结果 |
| `botseat-worker::storage_policy` | 周期读取 `StoragePolicySettings` 并执行各项自动清理 | `PgPool` + 磁盘路径 | `StorageAutoCleanupReport` |
| `apps/desktop` & `src-tauri` | 展示沙箱拆分与生成物清理、底部节省空间设置区、本机缓存与日志按天自动清理 | API + Tauri IPC | UI 状态与本地文件清理结果 |

### 2.3 关键流程

#### 2.3.1 OS 沙箱目录分类与生成物清理流程

1. 遍历 `workspace_root` 一级子项（跳过符号链接与 `workspace_excludes`）：
   - **若子项是机器人独立沙箱目录**（目录且内部包含 `.botseat-home`、`workspace` 或 `.botseat-tmp` 任一特征目录，或目录名为标准 UUID）：
     - `<bot>/workspace/` 与 `<bot>/.botseat-tmp/` 归类为 `Artifacts`（可清理）；
     - `<bot>/.botseat-home/` 及该机器人目录内其他非生成物子项归类为 `Runtime`（不可清理）。
   - **若子项是工作区根目录直属文件或共享/迁移目录**：
     - 匹配受保护组件目录清单（`.botseat-home`、`.botseat-runtime`、`runtime`、`engine`、`bin`、`lib`、`share`、`tools`、`agent-tools`、`.aiteamos`、`.outcomego`、`.venv`、`venv`、`node_modules`、`.pnpm-store`、`.npm`、`.cache`、`.cargo`、`.rustup`、`.local`、`.config` 以及 `*-venv`/`*_venv` 后缀目录）者归类为 `Runtime`（不可清理）；
     - 其余一级目录与文件归类为 `Artifacts`（可清理）。
2. 执行 `POST /api/storage/cleanup/sandbox` 或 Worker 沙箱自动清理时：
   - 仅在 `Artifacts` 范围内按可选 `older_than_days` 过滤文件修改时间并删除；
   - 对于机器人沙箱的 `workspace/` 与 `.botseat-tmp/`，仅清空内部文件与空子目录，保留 `workspace/` 和 `.botseat-tmp/` 自身空骨架目录；
   - 绝不删除 `Runtime` 目录内的任何文件。

#### 2.3.2 节省空间策略保存与生效流程

1. 前端在页面底部修改任意服务端节省空间选项，调用 `PUT /api/storage/settings`。
2. 服务端校验非企业空间并归一化参数（`0` 视同 `None`，范围 `1..=3650` 天）。
3. 原子写入 `system_settings(namespace = 'storage_policy')`，同时重算既有 `library_entries` 中处于回收站或归档状态记录的 `trash_purge_at` / `archive_purge_at`。
4. `botseat-worker` 在周期维护循环中（带 1 小时节流间隔，启动后首次延迟执行）读取最新 `storage_policy` 并执行全部已启用的自动清理步骤。
5. 桌面端将本地预览缓存/本地日志自动清理偏好保存在本地配置，并在启动及运行期间按低频周期调用 `desktop_storage_cleanup`（支持 `olderThanDays` / `retainDays`）自动执行。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3

- `crates/botseat-core/src/storage_policy.rs`
- `crates/botseat-server/src/storage/{mod,summary,cleanup,settings}.rs`
- `crates/botseat-worker/src/storage_policy.rs`
- `apps/desktop/src-tauri/src/storage.rs`
- `apps/desktop/src/features/settings/StorageSection.tsx` & `apps/desktop/src/lib/desktop-storage-auto-clean.ts`

### 3.2 数据结构

覆盖需求：1、2、3

#### 3.2.1 `StoragePolicySettings`

| 字段 | 类型 | 必填 | 默认值 | 说明 | 约束 |
| --- | --- | --- | --- | --- | --- |
| `trashRetentionDays` | `Option<u32>` | 否 | `Some(30)` | 资料库回收站自动清理天数，`null` 表示永不自动清理 | `1..=3650` 或 `null` |
| `archivedBotFilesRetentionDays` | `Option<u32>` | 否 | `Some(7)` | 已删除机器人归档文件自动清理天数 | `1..=3650` 或 `null` |
| `logRetentionDays` | `Option<u32>` | 否 | `Some(30)` | 服务端事件与运行日志自动保留天数 | `1..=3650` 或 `null` |
| `autoCleanOrphanAssets` | `bool` | 否 | `true` | 是否自动清理孤立附件与残留临时文件 | 布尔值 |
| `chatAttachmentRetentionDays` | `Option<u32>` | 否 | `None` | 历史聊天附件与插件媒体自动保留天数 | `1..=3650` 或 `null` |
| `sandboxArtifactRetentionDays` | `Option<u32>` | 否 | `None` | OS 沙箱工作区生成物自动保留天数 | `1..=3650` 或 `null` |

#### 3.2.2 `SandboxStorageSummary`（挂载于 `StorageSummaryView.sandboxSummary`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `runtimeBytes` | `u64` | 是 | OS 沙箱组件与运行环境占用字节数（不可清理） |
| `runtimeFileCount` | `u64` | 是 | OS 沙箱组件与运行环境文件数 |
| `artifactBytes` | `u64` | 是 | OS 沙箱工作区生成物占用字节数（可清理） |
| `artifactFileCount` | `u64` | 是 | OS 沙箱工作区生成物文件数 |

### 3.3 接口契约

覆盖需求：1、2、3

#### 3.3.1 `GET /api/storage/settings`

- 类型：HTTP GET（鉴权）
- 输出：
  ```json
  {
    "settings": {
      "trashRetentionDays": 30,
      "archivedBotFilesRetentionDays": 7,
      "logRetentionDays": 30,
      "autoCleanOrphanAssets": true,
      "chatAttachmentRetentionDays": null,
      "sandboxArtifactRetentionDays": null
    },
    "editable": true,
    "updatedAt": "2027-01-02T04:50:00Z"
  }
  ```

#### 3.3.2 `PUT /api/storage/settings`

- 类型：HTTP PUT（鉴权，企业空间返回 `403`）
- 输入：完整 `StoragePolicySettings` JSON
- 输出：与 `GET /api/storage/settings` 同构
- 校验：任意天数若为 `Some(d)` 且 `d > 3650` 返回 `400`；`Some(0)` 规范化为 `None`。

#### 3.3.3 `POST /api/storage/cleanup/sandbox`

- 类型：HTTP POST（鉴权，企业空间返回 `403`）
- 输入：`{ "olderThanDays": null | number }`
- 输出：`{ "ok": true, "olderThanDays": null | number, "deletedFiles": number, "freedBytes": number }`

#### 3.3.4 `GET /api/storage/summary`（向后兼容扩展）

- `categories` 中 `id = "sandbox_workspace"`：
  - `cleanable`: `true`
  - `bytes`: `runtimeBytes + artifactBytes`
  - `breakdown`:
    - `{ "key": "os_sandbox_runtime", "bytes": ..., "itemCount": ... }`
    - `{ "key": "os_sandbox_artifacts", "bytes": ..., "itemCount": ... }`
- 顶层新增 `sandboxSummary: SandboxStorageSummary`。

#### 3.3.5 Tauri `desktop_storage_cleanup`（向后兼容扩展）

- `DesktopStorageCleanupRequest` 现有 `retain_days: Option<u32>` 扩展支持 `scope = "attachment_cache"`：当提供 `retain_days = Some(d)` 时，仅删除修改时间早于 `d` 天的本地预览缓存文件；省略或 `0` 时清空全部预览缓存。

## 4. 数据与状态模型

### 4.1 数据关系

- `system_settings(namespace = 'storage_policy')` 存储单行 JSONB 策略记录；无记录时代码层使用 `StoragePolicySettings::default()`。
- `library_entries.trash_purge_at` 由 `trashed_at + trashRetentionDays` 决定；`library_entries.archive_purge_at` 由 `archived_at + archivedBotFilesRetentionDays` 决定。

## 5. 错误处理

- 参数非法（天数超出 `1..=3650`）返回 `400 invalid_storage_policy`。
- 企业空间写操作（`PUT /api/storage/settings`、`POST /api/storage/cleanup/sandbox`）返回 `403 enterprise_storage_readonly`。
- 磁盘 I/O 单文件缺失/权限异常：记录日志并继续清理其余条目，不中断整体任务。
- 前端保存策略失败时：恢复先前值并在设置区展示可读错误提示，不静默吞错。

## 6. 正确性属性

### 6.1 属性 1：OS 沙箱统计互斥与清理安全不变量

*对于任何* `workspace_root` 目录树，任意非符号链接常规文件必须被且仅被归入 `os_sandbox_runtime` 或 `os_sandbox_artifacts` 之一；执行 `cleanup/sandbox` 后，`os_sandbox_runtime` 目录内文件数量与内容保持 100% 不变。

**验证需求：** 需求 3

### 6.2 属性 2：回收站与日志自动清理保护不变量

*对于任何* 自动清理执行，活跃任务/队列、未验收目标事件、事件流最高序号水位、已置顶资料、目标交付物与头像资产永远不会被删除。

**验证需求：** 需求 2

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`StoragePolicySettings` 默认值/规范化/边界校验、OS 沙箱目录分类单测。
- `apps/desktop/src-tauri`：`attachment_cache` 按天清理与全部清理单测。
- `apps/desktop`：`StorageSection` 渲染沙箱拆分、生成物清理交互、底部节省空间设置保存与企业空间只读测试。

### 7.2 集成测试（PG17）

- `crates/botseat-server/tests/spec022_storage_pg17.rs`：
  - `GET/PUT /api/storage/settings` 读写、校验、既有回收站/归档条目 `purge_at` 联动重算、企业空间 `403` 拦截；
  - `GET /api/storage/summary` 拆分 `os_sandbox_runtime` vs `os_sandbox_artifacts` 与 `POST /api/storage/cleanup/sandbox`（按天数与全部清理、验证组件文件零损伤）；
  - `run_storage_auto_cleanup_once` 端到端验证回收站、日志、孤立附件、聊天附件与沙箱生成物自动清理。

### 7.3 端到端实机验证

- 通过 `sync-preview.sh` 同步到 `local/preview`，复用常驻 `8985`/`5175` 验证真实页面展示、OS 沙箱拆分数值、底部设置项保存持久化以及清理接口行为。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §3.2、§3.3.1、§3.3.2 | PG17 集成测试 + Vitest + 实机页面验收 |
| `requirements.md` 需求 2 | `design.md` §2.3.2、§4.1 | PG17 集成测试（`run_storage_auto_cleanup_once`）+ Tauri 单测 |
| `requirements.md` 需求 3 | `design.md` §2.3.1、§3.3.3、§3.3.4、§6.1 | 核心单测 + PG17 集成测试 + Vitest + 实机页面验收 |

## 8. 风险与待确认项

### 8.1 风险

- 用户历史迁移目录中若存在自定义工具目录名未命中内置组件名，被识别为工作区生成物：前端清理确认弹窗需清晰告知保留范围与时间范围选项（支持按 7 天前/30 天前保守清理）。
- 多 worktree 并行开发同步到 `local/preview` 时需关注 `StorageSection.tsx`、`i18n` 与 `crates/botseat-server/src/storage/` 无冲突。
