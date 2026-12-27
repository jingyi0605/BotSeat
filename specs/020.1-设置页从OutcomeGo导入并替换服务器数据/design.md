# 设计文档 - 设置页从 OutcomeGo 导入并替换服务器数据

状态：IN_REVIEW

需求见 [requirements.md](requirements.md)，任务见 [tasks.md](tasks.md)。

## 1. 概述

### 1.1 目标

- 在设置页复用 Spec 020 迁移向导，把 OutcomeGo 数据导入已初始化的当前服务器
- 以“所有者票据 + 事务内清空 + 原导入流程”实现替换，失败可回滚
- 不新增导入实现，只扩展授权方式与清空步骤

### 1.2 覆盖需求

- `requirements.md` 需求 1 ~ 需求 5、非功能需求 1 ~ 2

### 1.3 技术约束

- 后端：Rust / Axum（`botseat-server`）、`botseat-cli`
- 前端：React + Tauri（`apps/desktop`）
- 数据存储：PostgreSQL 17，Portable Archive
- 认证授权：已登录所有者会话签发进程内一次性票据（与初始化码共用 `SetupCodes` 单槽）

## 2. 架构

### 2.1 系统结构

```
设置 → 服务器 → [导入] → Modal(OutcomeGoMigrateWizard, targetUrl=当前服务器, prepareReplace)
   │ 1. api.prepareOutcomeGoReplace({copyWorkspace})  → POST /api/system/outcomego-import/prepare
   │ 2. bridge.localMigrateStart({targetUrl, uploadTicket, sourceKind, ...})
   ▼
Tauri local_migrate_start → botseat migrate push（stdin: targetUrl + uploadTicket + migration）
   │ 3. 导出 OutcomeGo 源（本机 / SSH），打包
   ▼
POST /api/auth/setup/import (Bearer 票据) → finish_import(replace=true)
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `ServerSection.tsx` | 入口行、弹窗、401 暂缓、完成后登出 | 当前服务器地址、API | 打开向导 |
| `OutcomeGoMigrateWizard.tsx` | 替换模式提示、确认词、先取票据再启动迁移 | `prepareReplace` | 迁移结果 |
| `stores/auth.ts` | `holdUnauthorized` 暂缓 401 自动登出 | 布尔 | — |
| `local_deploy/mod.rs` | `MigrationTarget::Connected.upload_ticket` 透传并作为密钥脱敏 | 前端请求 | CLI stdin |
| `commands/migrate.rs` | `upload_ticket` 跳过 prepare；局域网 HTTP 判定 | stdin JSON | 推送结果 |
| `auth/setup.rs` | `prepare_replace`、导入分支、`StashedFiles` | 会话 / 票据 / 归档 | 摘要 JSON |

### 2.3 关键流程

#### 2.3.1 替换导入（服务端）

1. `import` 先用 `SetupCodes::holds(Replace, ticket)` 判断票据类型：替换票据只校验个人空间；其他票据仍走 `require_empty`（保持 `owner_already_exists`）。
2. 校验来源、消费票据、落盘与解包、校验工作区摘要（与初始化导入一致）。
3. `finish_import(replace=true)`：事务内 `LOCK users`、`SET LOCAL lock_timeout = '30s'`（超时映射为 409 `server_busy`）后 `TRUNCATE <TOPOLOGICAL_TABLE_ORDER 全部表> RESTART IDENTITY CASCADE`，再执行 `PortableArchive::import_in_transaction`。
4. 文件阶段：`StashedFiles` 把资产根目录中的两位十六进制分片目录、工作区与 agent-data 的全部条目重命名到各自目录内的 `.outcomego-replaced-<uuid>`；随后 `RestoredFiles` 恢复归档文件。
5. 提交事务后：`RestoredFiles::commit`，后台删除暂存目录，`live_sessions.revoke_all()`，`connector_supervisor.stop_and_wipe_all()`（与全新服务器一致，不保留旧连接器的自启动配置与状态）。
6. 任一步失败：变量逆序析构，先删除已恢复文件，再把暂存文件移回。

#### 2.3.2 前端完成与登出

0. `prepareReplace` 先调用 `getBusyBots` 并逐个 `stopBot`（复用更新流程的忙碌机器人停止），再申请替换票据。
1. 弹窗打开期间调用 `holdUnauthorized(true)`，关闭时恢复。
2. 迁移中 `hideClose` 且忽略关闭请求。
3. 完成卡片“使用原账号登录”→ 关闭弹窗、恢复 401 处理、调用 `onSignOut`，回到当前服务器登录页。

## 3. 组件和接口

### 3.1 `POST /api/system/outcomego-import/prepare`

- 鉴权：已登录会话（中间件），`auth.is_owner`，个人空间且 `AuthMode::Required`
- 请求：`{ "copyWorkspace": boolean }`；`copyWorkspace=true` 时探测工作区可写
- 响应：`{ "ticket": "<32 位十六进制>" }`，有效期 3600 秒，单次使用
- 错误：`owner_required`（403）、`setup_unavailable`（403）、`workspace_read_only`（409）

### 3.2 `POST /api/auth/setup/import`（扩展）

- 接受 `Upload` 或 `Replace` 票据；响应结构不变：`{ username, migrationSummary }`

### 3.3 CLI `migrate push` stdin（扩展）

```json
{ "targetUrl": "http://10.255.0.45:18787", "uploadTicket": "<ticket>", "migration": { ... } }
```

- `setup_url` 允许：HTTPS；HTTP + `localhost` / 回环 / RFC1918 / 169.254/16 / 100.64/10 / `fc00::/7` / `fe80::/10`

### 3.4 前端接口

- `WorkspaceApi.prepareOutcomeGoReplace?({ copyWorkspace })`
- `LocalMigrateStartRequest` 连接目标增加 `uploadTicket?: string`
- `OutcomeGoMigrateWizardProps.prepareReplace?: (copyWorkspace) => Promise<string>`
- `AuthContextValue.holdUnauthorized(hold: boolean)`

## 4. 数据与文件

### 4.1 清空范围

- 数据库：`TOPOLOGICAL_TABLE_ORDER` 覆盖全部 84 张业务表，迁移脚本未向这些表预置数据，清空后等同全新库。
- 资产根目录：仅暂存两位十六进制分片目录；`.botseat_auth_secret`、`.update-state`、`outputs`、缓存等保持不变。
- 工作区根目录、`agent-data`：全部条目暂存后替换。

## 5. 风险与取舍

- 申请票据前自动停止运行中的机器人；导出期间新启动的任务若持锁，由 `lock_timeout` 兜底返回 `server_busy`，不额外增加门禁。
- 被清空的还包括本机相关表（`host_machines`、`push_devices`、`system_settings` 等），由归档内容覆盖，与初始化导入后的状态一致；桌面端重新登录后重新注册宿主机。
- 进程在提交前被强制终止时，旧文件会留在 `.outcomego-replaced-*` 中，需人工移回；默认目录布局下工作区、资产、agent-data 互为兄弟目录，不存在嵌套。
- 未自动备份旧数据；替换为用户显式确认的不可撤销操作。

## 6. 验证

- 单元：`stash_restores_previous_files_unless_discarded`、`migration_destination_preserves_base_path_and_rejects_insecure_remote_targets`、`migration_target_preserves_the_selected_destination`
- PG17 集成：`owner_replaces_initialized_server_with_outcomego_import`
- 真实链路：`live_outcomego_push`（构建 CLI + Docker 源 + HTTP 监听，含替换推送）
- 前端：`OutcomeGoMigrateWizard.test.tsx`、`settings-server-section.test.tsx`
