# 设计文档 - 桌面端缺失设置与功能入口补齐

状态：Done

关联文档：[`requirements.md`](./requirements.md) · [`tasks.md`](./tasks.md)

## 1. 概述

### 1.1 目标

- 移除设置页 6 个“未实现”徽标，并让对应控件真实可用（需求 1–6）。
- 将服务端已有但桌面端未展示的插件草稿/来源与位置共享接入界面（需求 7、8）。
- 移植原版的版本不兼容提示、虚拟化时间线与表情回应展示（需求 9–11）。
- 服务端缺失的支撑一并补齐：主机遥测、Google 日历连接器与叠加接口、`GetUserLocation` 工具。

### 1.2 覆盖需求

`requirements.md` 需求 1–12。

### 1.3 技术约束

- 前端：React 19 + TypeScript（`apps/desktop/src`），沿用 `components/ui` 与 `features/settings/SettingsUi.tsx`；文案进 `i18n/zh-CN.ts`、`i18n/en-US.ts`。
- 桌面宿主：Tauri v2（`apps/desktop/src-tauri`），新增命令统一经 `lib/host-bridge.ts` 的 `HostBridge` 暴露；托管 Web 下 `HostBridge` 方法返回不可用，界面隐藏桌面专属行。
- 服务端：Axum（`crates/botseat-server`），PG17；本 Spec **不新增数据库迁移**（显示设置、草稿、来源、位置均已有存储）。
- 工具：`GetUserLocation` 按《机器人提示词与工具注入架构及新增工具开发规范》8 步闭环接入，Tier 3 `builtin`。
- 依赖：服务端新增 `sysinfo`（MIT，需通过 `cargo deny`）。

### 1.4 原版对照

| 项 | 原版位置（OutcomeGo） | 本仓库落点 |
| --- | --- | --- |
| 主机仪表 | `apps/server/src/system-activity.ts`、`settings/server-activity.tsx` | `botseat-server/src/version.rs`（`host_telemetry`）、`ServerSection.tsx` |
| Box 显示 | `settings/machines.tsx`、`machine-service.ts#display` | `ServerSection.tsx`（服务端 `spec007/network_policy.rs` 已有） |
| 麦克风设置 | `main/index.ts` `Privacy_Microphone` | Tauri `open_system_settings` 命令 |
| BotDock 辅助功能 | `main/bot-dock.ts#refreshGlobalDrag`、`main/index.ts` | Tauri `botdock_accessibility_*` 命令、`botdock/global_drag.rs` |
| Fn 听写 | `native/screenbot-keys.swift`、`hooks/dictate-gesture.ts`、`settings/keyboard.tsx` | `screenbot/macos_tap.rs` 转发、`lib/dictate-gesture.ts`、`KeyboardSection.tsx` |
| 外部日历 | `routes/external-calendar.ts`、`services/external-calendar-service.ts`、`settings/calendar-settings.tsx`、`calendar-page.tsx` | `botseat-plugins/src/calendar/google_calendar.rs`、`spec005/calendar.rs`、`GoalsSection.tsx`、`GoalCalendar.tsx` |
| 插件开发/来源 | `plugins/package-studio.tsx`、`client-core` `addPluginSource` 等 | `features/plugins/PluginStudio.tsx`、`PluginSourcesPanel.tsx` |
| 位置共享 | `client-core/src/user-location.ts`、`contracts/src/user-location.ts`（`GET_USER_LOCATION_TOOL`） | `features/settings/LocationSharingRow.tsx`、`lib/user-location.ts`、`internal_tools.rs` |
| 版本提示 | `version-mismatch-banner.tsx`、`contracts/src/version-compatibility.ts` | `lib/version-compatibility.ts`、`app/VersionMismatchBanner.tsx` |
| 虚拟化时间线 | `virtualized-timeline.tsx`、`hooks/use-virtual-window.ts` | `features/chat/useVirtualWindow.ts`、`ChatView.tsx` |
| 表情回应 | `chat-pane.tsx`（reaction pills）、`emoji/*` | `features/chat/MessageReactions.tsx`、`ChatView.tsx`、事件流处理 |

> 说明：用户清单将 `settings/server-location.tsx` 列为位置共享原版，经核对该文件实为“服务器位置（本机/远程部署切换）”，与地理位置无关；原版位置共享只有 `client-core` 基础能力与 `GetUserLocation` 工具，**没有桌面界面**（其注释写明“no existing desktop/iOS adapter sets this flag”）。本 Spec 以原版契约为准并补上界面（§3.8）。

## 2. 架构

### 2.1 系统结构

```
桌面端设置/插件/聊天界面 ──HTTP──> botseat-server ──> PG17
        │                               │
        │ Tauri invoke                  ├─> Google Calendar API（OAuth 令牌自动刷新）
        ▼                               └─> 主机 /proc、statvfs（sysinfo）
  Tauri 宿主（AX 权限、系统设置、CGEventTap Fn 转发、CoreLocation/WebView 定位）
机器人 ──CallTool(builtin.GetUserLocation)──> worker ──> server /internal/tools/call
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `version.rs::host_telemetry` | 500 ms CPU 差分采样，1 s 共享缓存 | 无 | `cpu/memory/diskPercent` |
| `botseat-plugins::calendar::GoogleCalendarClient` | Google Calendar v3 只读 REST | 访问令牌、可选 API 基址 | 日历列表、事件列表 |
| `spec005/calendar.rs` 外部叠加接口 | 校验连接/范围，映射为 `TimeItem` | `connectionId` 等 | `calendars` / `items` / `unavailable` |
| `internal_tools.rs` `GetUserLocation` | 读取所有者最新位置 | bot 上下文 | `UserLocationView` |
| Tauri 宿主命令 | 系统设置跳转、AX 权限、Fn 转发、定位 | 前端调用 | 状态/事件 |
| 桌面端各设置组件 | 展示与交互 | API/HostBridge | UI |

## 3. 详细设计

### 3.1 外部 Google 日历叠加（需求 6）

- **连接器**：在 `connectors/catalog.rs` 新增内置插件 `google-calendar`（OAuth，与 `google-drive` 同构：`GOOGLE_CLIENT_ID`/`GOOGLE_CLIENT_SECRET` 字段，授权端点 `accounts.google.com`，令牌端点 `oauth2.googleapis.com/token`，作用域 `calendar.calendarlist.readonly` + `calendar.events.readonly`），`tools = []`，不向机器人暴露工具（原版叠加明确不进入机器人上下文）。
- **客户端**：`botseat-plugins/src/calendar/google_calendar.rs`：`list_calendars()` → `GET /calendar/v3/users/me/calendarList?maxResults=100`；`list_events(calendar_id, from, to)` → `GET /calendar/v3/calendars/{id}/events?timeMin&timeMax&singleEvents=true&orderBy=startTime&maxResults=250`。支持连接配置 `GOOGLE_CALENDAR_API_BASE` 覆盖（与 Drive 的 `GOOGLE_DRIVE_API_BASE` 一致，用于自托管代理与端到端验证）。
- **服务端**：`get_external_calendars` / `get_external_schedule_events` 改为真实实现：读取连接（必须 `plugin_key = google-calendar` 且对当前用户可见、状态 `ready`），`ensure_fresh_oauth_access_token` 取令牌，调用客户端；业务失败以 `200 + unavailable{code,message}` 返回（与原版一致），范围非法返回 `400 invalid_range`（递增且 ≤ 93 天，带时区偏移）。
- **桌面端**：`GoalsSection.tsx` 的叠加行改为账号/日历下拉 + “仅显示忙碌”复选框，选择存 `localStorage["botseat.goal-calendar"]` 并派发 `botseat:external-calendar-changed`；`OutcomesView`/`GoalCalendar` 读取选择、按当前视图范围拉取外部事件并以只读样式（虚线、日历图标）叠加；不可用时显示提示条。

### 3.2 主机资源遥测（需求 1）

- `get_system_activity` 合并 `host_telemetry::sample()`：`sysinfo::System::refresh_cpu_usage` 两次间隔 500 ms 得到全局 CPU；Linux 内存按 `MemTotal - MemAvailable`（避免把页缓存算作占用），其他平台 `used/total`；磁盘取包含 `config.asset_root` 的挂载点（最长前缀匹配）`(total - available)/total`。
- 并发：`tokio::sync::Mutex<Option<(Instant, Snapshot)>>` + 1 s 有效期，持锁期间的请求复用同一次采样。
- 前端：`ServerSection.tsx` 新增 `ResourceGauge`（SVG 半圆，与原版一致），5 s 轮询（`document.visibilityState` 隐藏时暂停，请求 4.5 s 超时）。

### 3.3 Box 显示（需求 2）

服务端 `GET/PUT /api/server-settings/computer-display` 与 `botseat-computer` 的 `DisplaySettingsCache` 已就绪；前端把占位行替换为数字输入（`min/max` 约束）+ 保存，加载失败/保存失败显示错误，成功显示“已保存”。

### 3.4 系统设置跳转与 BotDock 辅助功能（需求 3、4）

- Tauri 命令 `open_system_settings(pane)`：白名单 `microphone | accessibility | input-monitoring`，macOS 用 `open x-apple.systempreferences:...`，Windows 用 `ms-settings:privacy-microphone`（辅助功能在 Windows 无需授权，返回 `not_required`）。
- Tauri 命令 `botdock_accessibility_status()` → `{ required, trusted }`；`botdock_accessibility_request()` → `AXIsProcessTrustedWithOptions(prompt=true)` + 打开辅助功能面板。
- 主窗口获得焦点时前端重新查询状态；状态从未授权变为已授权时调用 `botdock_refresh_global_drag` 启动全局拖拽检测（与原版 `refreshGlobalDrag(trusted)` 一致）。

### 3.5 独立 Fn 听写（需求 5）

- 存储：听写绑定值允许字面量 `Fn`（仅 macOS），由 `shortcuts.rs` 校验通过；`Fn` 不注册到全局快捷键插件。
- 宿主：`screenbot/macos_tap.rs` 的 `FnPressed/FnReleased` 事件在 ScreenBot 窗口之外，若听写绑定为 `Fn` 且主窗口为前台焦点窗口，再向主窗口发送 `dictation:fn { pressed }`。
- 前端：`lib/dictate-gesture.ts` 移植原版状态机（按住录音、<300 ms 轻点等待 350 ms 双击进入免手持、再次按下结束、过短录音静默取消）；`WorkspaceShell` 订阅 `dictation:fn`，通过 `ChatView` 已有的语音便笺入口开始/结束录制。
- 设置：`KeyboardSection.tsx` 听写行在 macOS 增加“使用 Fn 键”按钮；Fn 行展示当前状态并提示“若系统将🌐键设为听写/表情，请在系统设置 → 键盘中改为‘不执行任何操作’”。

### 3.6 插件开发与插件来源（需求 7）

- `PluginsView` 管理菜单新增“开发插件”“插件来源”两页（企业空间按治理开关隐藏）。
- `PluginStudio.tsx`：模板（skills / remote-mcp / packaged-mcp / hybrid，前端生成最小 `plugin.json`）、导入 ZIP/JSON（`/plugin-drafts/archive` 二进制 base64 或 `import` 文件表）、加载文件夹（逐文件读入 → `import`，忽略 `node_modules`/`.git`/`.DS_Store`）、URL 拉取、草稿列表、JSON 编辑校验保存、安装测试、导出（Tauri：`save_download` 写入“下载”目录并提示路径；Web：Blob 下载）、删除二次确认。
- `PluginSourcesPanel.tsx`：列出 `/plugin-management` 的 `sources`，新增/编辑（名称 + URL）、启停（`PUT enabled`）、刷新（`POST /refresh`，展示 `lastSyncedAt` 与目录条目）、删除；目录条目兼容 `[...]` 或 `{ plugins: [...] }`，条目字段 `key/name/version/description/manifest/packageUrl|url`，含 `manifest` 时 `POST /plugins/install {manifest, sourceId}`，否则以包 URL 导入草稿。

### 3.7 版本不兼容提示（需求 9）

- `lib/version-compatibility.ts` 移植原版语义化版本解析与 `botSeatCompatibility(client, server, protocol, policy)`。
- `app/VersionMismatchBanner.tsx`：仅 Tauri 个人空间挂载；读取 `getSystemVersion()` 与桌面版本（`@tauri-apps/api/app#getVersion`），`client-update-required` / `server-update-required` 时显示常驻警告条，操作：更新桌面端（`desktopUpdateCheck`→`desktopUpdateInstall`）、更新服务端（`requestServerUpdate`，若 `agentAvailable`）、否则复制 `botseat update --version <client>`；“详情”跳转设置更新页。

### 3.8 位置共享（需求 8）

- 前端 `lib/user-location.ts`：`getLocationState / setSharing / putLocation / clearLocation`，定位来源优先 Tauri `host_location_fix`（macOS CoreLocation），其次 `navigator.geolocation`（托管 Web、Windows WebView2）。
- 设置：`GeneralSection.tsx` 隐私分组新增位置共享行；`ChatView` 发送前若共享开启且上次上报超过 10 分钟，后台上报一次（不阻塞发送）。
- 工具：`GetUserLocation` 契约取自原版 `GET_USER_LOCATION_TOOL`，写入 `sync-tool-contracts.mjs` 扩展区并重新生成 `tool_contracts.json`；`IMPLEMENTED_BUILTIN_TOOLS` 登记、不进 Tier 1/2、加入 `READ_ONLY_SAFE_TOOLS`（纯读）；子代理拒绝（`parent_only_tools_for`）；服务端分支读取 `system_settings.user_location[owner]`，位置功能关闭时返回 `available:false`（而非 404，避免“空路由”）。

### 3.9 虚拟化时间线（需求 10）

- `useVirtualWindow`：输入条目 key 列表、滚动容器、估算高度；`ResizeObserver` 测量真实高度并缓存（按会话 key），计算可视区间 + 上下 8 条超扫描，返回 `{ start, end, padTop, padBottom, measureRef }`。
- `ChatView`：条目数 > 120 时启用；贴底状态下始终包含末尾条目；测量导致视口上方高度变化时按差值修正 `scrollTop` 保持锚点；跳转到指定消息时先扩展窗口到目标再滚动。

### 3.10 表情回应（需求 11）

- 数据：`metadata.reactions: Record<emoji, actorKey[]>`，`actorKey` 为用户 ID 或 `bot:<id>`；本人 = `actorKey === workspace.userId`。
- 组件 `MessageReactions.tsx`：胶囊（表情 + 计数，本人高亮，新出现时轻微弹入动画）+ 悬停快捷表情（👍 ❤️ 😂 🎉 👀 🙏）+ “更多”面板（分类常用表情网格）。
- 实时：事件流处理 `channel.message.reaction` / `channel.message.user_reaction`，按 `messageId` 重新拉取该消息（或依据返回体）更新缓存中的 `metadata.reactions`。

## 4. 数据与接口

- 无新增表；新增/变更接口：`GET /api/system/activity`（新增字段）、`GET /api/schedule/external*`（真实实现）、内部工具 `GetUserLocation`。
- 所有前端新增调用均走 `WorkspaceApi`（`lib/api-client.ts`）。

## 5. 测试策略

- 服务端：`version.rs` 遥测单测（百分比计算、`MemAvailable` 解析）；外部日历 PG17 集成测试（假 Google API 服务器 + OAuth 连接种子数据）；`GetUserLocation` PG17 用例 + `spec004_2` Parity/前缀稳定性回归。
- 前端：vitest 覆盖仪表、Box 显示、Fn 手势状态机、版本兼容判定、虚拟窗口计算、表情回应、插件开发/来源面板、位置共享行。
- 门禁：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、`pnpm typecheck`、`pnpm test`、`bash scripts/test-db.sh`。

## 6. 验收

真实 macOS 桌面端（Tauri 开发构建连接本机服务端）与托管 Web（同一服务端静态托管）中英文逐项操作，记录于 `docs/20261225-实机端到端验收记录.md`，未能在真实环境验证的项（例如需要真实 Google OAuth 客户端的线上 Google 账号）单列为“未验证”。

## 7. 风险

- Fn 键：macOS 系统可能把🌐键用于听写/表情；需在设置中提示用户改为“不执行任何操作”。CGEventTap 需要“输入监控”权限，未授权时回退为轮询（`CGEventSourceFlagsState`）。
- WKWebView 定位：macOS WebView 的 `navigator.geolocation` 需宿主授权，故桌面端优先走 CoreLocation 原生命令。
- 虚拟化：流式输出与贴底交互最易回归，需实机长对话验证。

## 8. 兼容性

- `/api/system/activity` 仅新增字段；旧客户端忽略。
- `/api/schedule/external*` 由空结果变为真实结果，返回结构兼容原版。

## 9. 明确不做的项及原因

| 项 | 原因 |
| --- | --- |
| 企业镜像自升级行 | 不在本次用户清单；依赖 Hub 侧镜像发布能力，归属双仓协作后续 Spec |
| macOS 信息（iMessage）三行 | `FP-093` 在 `Spec 013/013.1` 明确 `DEFER` |
| 网络共享 / 手动桥接地址 | 用户要求保持由 `Spec 013.1` 负责 |
| Google 日历写入类机器人工具 | 原版叠加功能声明外部事件不进入机器人上下文；写入能力属于独立插件能力扩展 |
