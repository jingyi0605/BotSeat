# 设计文档 - 客户端后台更新检查与左下角提示

状态：IN_REVIEW

关联文档：[requirements.md](requirements.md)、[tasks.md](tasks.md)

## 1. 概述

### 1.1 目标

为桌面端与 Android 端补齐后台自动检查更新与左下角提示，并以 OutcomeGo 为准统一整套更新体验的文案、样式与操作逻辑：

- 桌面端：主进程维护 `DesktopUpdateSnapshot` 并整体推送（对应 OutcomeGo `publishDesktopUpdate`）；账户按钮徽标（`sidebar.tsx`）、账户菜单卡片（`desktop-update-card.tsx`）、重启对话框（`desktop-update-dialog.tsx`）、设置页（`settings/updates.tsx`、`server-update.tsx`、`server-update-progress.tsx`、`release-notes-dialog.tsx`）、版本不一致提示（`version-mismatch-banner.tsx`）。
- Android：`AndroidUpdateManager.checkIfDue`（12 小时）、`ServerUpdates.kt` 的 `UpdateIndicatorState`、`DirectoryScreen.kt` 的圆点与提示气泡、`UpdatesScreen.kt`。

### 1.2 覆盖需求

- 需求 1 → §2.3.1、§3.2.1、§4.2
- 需求 2 → §2.3.2、§3.1
- 需求 3 → §2.3.4、§3.1
- 需求 4 → §3.3.2
- 需求 5 → §2.3.3、§3.1

### 1.3 技术约束

- 更新通道语义保持不变（`stable` 跳过预发布；`beta` 包含预发布）。
- 下载、校验、安装复用现有实现（桌面端 `tauri-plugin-updater` / GitHub Releases 回退应用内下载安装包；Android 原生 `AppUpdateBridge`）。
- 前端在非 Tauri、托管 Web 环境下不得发起桌面更新调用。
- 文案沿用 OutcomeGo 英文原文与其中文目录译文，放入 `zh-CN.ts`/`en-US.ts`，界面代码不得硬编码中文。

## 2. 架构

### 2.1 系统结构

- 桌面端：Rust `updater.rs` 把每次检查/下载/安装转换折叠进 `DesktopUpdateSnapshot`，只在快照变化时通过 `desktop-update:changed` 推送整个快照，`desktop_update_status` 也返回 `snapshot`。前端各视图通过 `useDesktopUpdateSnapshot` 订阅同一份主机状态。
- 移动端：`MobileAppUpdateService`（`ChangeNotifier`）挂在 `AppController.appUpdates`；`computeUpdateIndicator` 汇总应用与服务端状态得到 `UpdateIndicatorState`，驱动左下角圆点、提示气泡和设置行。

### 2.2 模块职责

| 模块 | 职责 |
| --- | --- |
| `apps/desktop/src-tauri/src/updater.rs` | 快照模型 `DesktopUpdateSnapshot`、`apply_update_event` 状态折叠、`friendly_failure_message`；`check_and_record`、后台调度、`InFlightGuard`；`emit_check_event` 丢弃旧通道结果；下载开始/无更新/失败与安装前后的快照维护；`desktop_update_release_notes` 支持按版本从 GitHub 读取 |
| `apps/desktop/src/features/updates/desktopUpdate.ts` | `useDesktopUpdateSnapshot`、`useAccountMenuUpdate`、`checkDesktopUpdate`、`requestDesktopUpdateRestart`、`localizeDesktopUpdateMessage`、`clientUpdateFailure` |
| `apps/desktop/src/features/updates/DesktopUpdateNotice.tsx` | `DesktopUpdateBadge`、`DesktopUpdateCard`、`DesktopUpdateDialog` |
| `apps/desktop/src/app/WorkspaceShell.tsx` | 受控账户菜单（打开即检查、下载完成自动关闭）、挂载徽标/卡片/重启对话框 |
| `apps/desktop/src/features/settings/UpdatesSection.tsx` | OutcomeGo 设置页：不兼容提示、通道、桌面应用行、已连接服务器状态机与进度面板；保留 CLI 同步提示与企业只读 |
| `apps/desktop/src/features/settings/ReleaseNotesDialog.tsx` | “更新内容”对话框与“查看更新内容”按钮 |
| `apps/desktop/src/app/VersionMismatchBanner.tsx` | “更新桌面端”改为 重启对话框 / 检查→下载；文案对齐 |
| `apps/mobile/lib/features/updates/app_update_service.dart` | 发布选择、版本归一化、12 小时检查、下载、安装、通道切换重置 |
| `apps/mobile/lib/features/updates/update_indicator.dart` | `UpdateIndicatorState`、`computeUpdateIndicator`（tipKey/tipLabel） |
| `apps/mobile/lib/features/directory/directory_screen.dart` | 账户入口圆点与可关闭提示气泡 |
| `apps/mobile/lib/features/settings/updates_sheet.dart` | 应用行与服务端卡片对齐 `UpdatesScreen.kt` |
| `apps/mobile/android/.../AppUpdateBridge.kt` | `getAppVersion` 返回 `versionName`/`versionCode` |

### 2.3 关键流程

#### 2.3.1 桌面端后台检查与快照

1. `setup` 中调用 `spawn_background_update_checks(app)`：等待 15 秒后循环，若快照不处于检查中/下载中/已下载/安装中且 `auto_check_due` 为真则检查，之后休眠 30 分钟再评估（墙钟判断，休眠唤醒后也能到期）。
2. `run_update_check` 产生 `checking → available | up-to-date | error` 转换；仅当检查所属通道仍是当前通道时写入快照（`emit_check_event`）。
3. GitHub 返回 404 视为 `up-to-date`，消息 “No published desktop release is available yet.”。
4. 下载命令先推 `downloading`（进度未知），按字节计算整数百分比；完成推 `ready-to-install` → `downloaded`；无更新推 `up-to-date`；失败推 `error(download-failed)`。
5. 安装命令先推 `installing`；Tauri 签名包安装后重启，GitHub 回退包交给系统安装器（Windows 退出，macOS/Linux 不退出），命令返回后恢复安装前快照。

#### 2.3.2 桌面端徽标、账户菜单与重启对话框

1. `useAccountMenuUpdate` 挂载时读取快照并订阅事件；`available/downloading/downloaded/installing` 时显示徽标与卡片。
2. 打开账户菜单：刷新快照，`idle` 或 `error` 时立即检查（失败后提供重试）。
3. 卡片按钮：`available` → `desktop_update_download`；`downloaded` → 关闭菜单并派发 `botseat:request-update-restart`。
4. 快照首次变为 `downloaded` 时关闭菜单；`DesktopUpdateDialog` 对每个版本自动打开一次，“重启以更新”调用 `desktop_update_install`。

#### 2.3.3 桌面端设置页

1. 客户端：说明与按钮完全由快照决定（见需求 5.3）；“更新桌面端”在非 `available` 时先检查再下载，已下载时请求重启对话框。
2. 服务器：`refreshServer` 读取版本/更新/通道（空闲 60 秒、更新中 1.5 秒、重连 5 秒轮询），`serverTarget` 为需要服务器跟随的桌面端版本；需要更新时每 2 秒刷新忙碌 Bot；状态机与文案对齐 OutcomeGo `ServerUpdateSettings`。

#### 2.3.4 移动端后台检查与提示

1. `startAppUpdateChecks()` 读取真实版本并写回设置，启动与回到前台时 `checkIfDue()`（12 小时）。
2. `computeUpdateIndicator` 汇总应用更新、服务端更新中、客户端/服务端需更新，生成 `tipKey/tipLabel`；圆点与气泡读取它，关闭的 tipKey 不再显示。

## 3. 组件和接口

### 3.1 核心组件

- Rust：`DesktopUpdateSnapshot`、`apply_update_event`、`friendly_failure_message`、`check_and_record`、`auto_check_due`、`spawn_background_update_checks`、`emit_check_event`、`install_update`。
- 前端：`useDesktopUpdateSnapshot`、`useAccountMenuUpdate`、`DesktopUpdateBadge`、`DesktopUpdateCard`、`DesktopUpdateDialog`、`ReleaseNotesDialog`、`UpdatesSection`。
- Flutter：`MobileAppUpdateService`、`computeUpdateIndicator`、目录页圆点与气泡、`showAppUpdatesSheet`。

### 3.2 数据结构

#### 3.2.1 `DesktopUpdateSnapshot`

```text
currentVersion: string
latestVersion: string | null
status: idle | checking | up-to-date | available | downloading | downloaded | installing | error
progress: number | null        // 0–100 整数
message: string | null         // 英文状态文本，前端按已知文案本地化
failureKind: service-unavailable | feed-http-status | feed-malformed | signature-invalid | download-failed | apply-unsupported | unknown | null
track: stable | beta
```

#### 3.2.2 `DesktopReleaseNotesView`

```text
version: string
notes: string | null   // Markdown，null 表示该版本没有说明
notesTruncated?: boolean
url: string            // 发布页
```

### 3.3 接口契约

#### 3.3.1 桌面端命令与事件

- `desktop_update_status` 返回原有字段 + `snapshot`。
- `desktop-update:changed` 负载为 `DesktopUpdateSnapshot`。
- `desktop_update_release_notes(version)`：命中缓存直接返回，否则读取 GitHub `releases/tags/v{version}`，404 返回 `notes: null`。
- `desktop_update_set_track` 通道变化时推 `cleared`（→ `idle`）并后台重查。

#### 3.3.2 `com.botseat.mobile/app_update` → `getAppVersion`

返回 `{ versionName: String, versionCode: Long }`。Dart 侧用 `normalizeInstalledVersion` 提取 SemVer。

## 4. 数据与状态模型

### 4.1 数据关系

桌面端 `last_check` 只记录成功检查（用于调度）；快照记录当前可见状态。移动端服务记录最近一次成功检查与下载状态。

### 4.2 状态流转

```text
idle --checking--> checking --available--> available --download--> downloading --ready-to-install--> downloaded --install--> installing
checking --up-to-date--> up-to-date
checking/downloading --error--> error
downloading/downloaded/installing --checking--> 保持不变（检查不降级）
downloaded --available(同版本)--> downloaded
任意 --cleared(切换通道)--> idle
```

## 5. 错误处理

### 5.1 错误类型

- 检查失败：快照为 `error`，徽标隐藏；设置页显示“分类摘要 + 详情”（与 OutcomeGo `clientUpdateFailure` 一致）。
- 下载失败：快照 `error(download-failed)`；账户菜单显示“无法下载更新。请从更新设置中重试。”。
- 安装失败：重启对话框显示“无法重启以完成更新。”，快照恢复到安装前。

### 5.2 错误响应格式

`friendly_failure_message` 输出与 OutcomeGo `classifyDesktopUpdateError` 相同的英文文本；前端 `localizeDesktopUpdateMessage` 翻译已知文本，其余原样显示。OutcomeGo 目录未翻译的 8 条主机状态文本（如 HTTP 错误、无法访问、重试提示、“重启”徽标）由 BotSeat 补充中文，属于有意差异。

### 5.3 处理策略

后台检查不弹窗，下一轮自动重试；成功检查记录不被失败覆盖。

## 6. 正确性属性

### 6.1 属性 1：单一状态来源

徽标、卡片、对话框与设置页都只渲染主机快照，任一入口触发的下载都会同步反映到所有视图。

### 6.2 属性 2：不与用户操作交错

下载或安装进行中（`InFlightGuard` 计数 > 0）以及已有下载好的安装包时，后台检查不运行；旧通道检查结果不会写入新通道快照。

## 7. 测试策略

### 7.1 单元测试

- Rust：`auto_check_due`、失败检查保留记录、`apply_update_event` 全流程与错误/清空。
- 前端：`localizeDesktopUpdateMessage`、`clientUpdateFailure`。
- Flutter：发布选择、版本归一化、12 小时调度、通道重置、指示器文案。

### 7.2 集成测试

- Vitest `client-update-badge.test.tsx`：徽标/卡片文案、下载进度、重启对话框与安装、打开菜单检查、错误隐藏、设置页桌面行。
- Vitest `phase-5.test.tsx`：设置页服务器状态机、确认更新、通道切换、更新内容对话框与语言段落。
- Flutter 组件测试：圆点、气泡关闭记忆、设置行摘要与徽标、更新面板下载文案。

### 7.3 端到端测试

- 以独立标识运行桌面端开发版，指向本地伪造发布源（`BOTSEAT_UPDATE_MANIFEST_URL`），验证启动后自动出现徽标、账户菜单下载完成后弹出重启对话框。

### 7.4 验证映射

| 需求 | 验证 |
| --- | --- |
| 需求 1 | Rust 单测 + 端到端（启动后自动检查） |
| 需求 2 | Vitest + 端到端（徽标、卡片、重启对话框） |
| 需求 3 | Flutter 单测与组件测试 |
| 需求 4 | Flutter 单测（版本归一化、已是最新不显示） |
| 需求 5 | Vitest（设置页、更新内容、版本不一致） |

## 8. 风险与待确认项

### 8.1 风险

- 目前所有 GitHub 发布均为预发布，默认 `stable` 通道不会出现提示；用户已确认维持通道语义不变。
- macOS 上 GitHub 回退构建的“重启以更新”实际是打开 DMG 安装包，应用不会自动重启，命令返回后快照恢复为“可以重启”。
- 当前没有可用的 Android 设备，Android 端实机验收需在设备上补做。

### 8.2 待确认项

- 无。
