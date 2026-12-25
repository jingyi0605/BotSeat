# 设计文档 - 桌面端宿主机桥接接入与本机控屏原生闭环

状态：In Progress

## 1. 概述

### 1.1 目标

- 将已实现的 `crates/botseat-host-bridge` 引擎真正挂载进 Tauri v2 桌面端（`apps/desktop/src-tauri`），在用户登录实时服务器时自动运行宿主机注册、心跳、长轮询、Chrome Cookie 解密、浏览器网络出口与本机屏幕控制；
- 在 `botseat-core`、`botseat-server` 与 `botseat-worker` 补齐真实对话端到端宿主机工具链路（`ListMachines` 增强、`Shell(machineId)`/`AwaitShell`、`CopyToBox`/`CopyFromBox`、`RequestCookieOriginApproval` 审批闭环、`HostScreen` 个人空间闭环与手动桥接地址 `POST /api/v0/machines`）；
- 在 `apps/desktop/src-tauri/src/host_screen/` 落地 macOS 与 Windows 原生 `HostScreenPlatform`、防截屏控屏边框浮窗与高风险倒计时确认窗，承接并推进 `Spec 013` 任务 `4.3` 与 `5.4`。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-091` 稳定身份注册与纯出站长轮询）
- `requirements.md` 需求 2（`FP-098` 真实对话宿主机 Shell 与 256 MiB 双向文件互传）
- `requirements.md` 需求 3（`FP-095` 真实对话 Chrome Cookie 审批提取）
- `requirements.md` 需求 4（`FP-092` 桌面端浏览器网络共享与设置开关）
- `requirements.md` 需求 5（`FP-091` 手动桥接地址设置与直连路由）
- `requirements.md` 需求 6（`FP-090` macOS/Windows 原生控屏、防截屏浮层、倒计时确认窗与急停）
- `requirements.md` 需求 7（`FP-091`/`FP-098` 授权吊销即时中止）

### 1.3 技术约束

- **工作区边界**：`apps/desktop/src-tauri` 保持独立 `[workspace]` 与独立 `Cargo.lock`，通过相对路径依赖 `botseat-core = { path = "../../../crates/botseat-core" }` 与 `botseat-host-bridge = { path = "../../../crates/botseat-host-bridge" }`；`botseat-core` 零 IO / 零平台 API。
- **工具注入红线**：严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`；`CopyToBox`、`CopyFromBox`、`RequestCookieOriginApproval`、`HostScreen` 与 `AwaitShell` 均通过 `scripts/sync-tool-contracts.mjs` 写入 `crates/botseat-core/assets/tool_contracts.json`，全部归入 Tier 3（`CopyToBox`/`CopyFromBox`/`RequestCookieOriginApproval`/`HostScreen` 归 `builtin`，`AwaitShell` 与 `Shell` 保持归 `sandbox` 以维持 Spec 007.1 无沙箱目录契约），不改动 Tier 1 工具集合大小；`Shell` 仅扩展可选 `machineId`/`working_directory`/`block_until_ms` 字段并保持向后兼容。
- **数据库约束**：零新增表，严格复用 `Spec 002` 表 75 `host_machines`、表 76 `host_machine_grants`、表 70 `approval_requests(kind = 'host_action')` 与表 03 `system_settings(namespace = 'browser_network')`。
- **延后红线**：不实现 `FP-093`（iMessage）与 `FP-094`（Contacts）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    subgraph Desktop["Tauri v2 桌面端 (apps/desktop)"]
        UI["React 设置与认证状态\n(auth.ts / ServerSection / BrowserNetworkSection)"]
        OV["防截屏浮窗\n(host-screen-overlay / host-screen-confirm)"]
        MGR["DesktopHostBridgeManager\n(src-tauri/src/host_bridge)"]
        PLAT["HostScreenPlatform\n(macOS CG/AX + Windows GDI/SendInput/UIA)"]
        ENGINE["botseat-host-bridge\n(HostBridgeWorker / BrowserNetworkProviderEngine\n/ ChromeCookieCollector / ScreenController)"]
    end

    subgraph Backend["BotSeat 服务端与 Worker"]
        SRV["botseat-server\n(/api/v0/machines/*, /channel/*,\n/browser-network, /screen-stream,\n/internal/tools/call)"]
        WRK["botseat-worker\n(Tier 3 builtin 工具 + handle_tool_rich)"]
        BOX["botseat-computer (可选沙箱)"]
        PG["PostgreSQL 17\n(host_machines, host_machine_grants,\napproval_requests, system_settings)"]
    end

    UI <-->|Tauri IPC| MGR
    OV <-->|受限白名单 IPC| MGR
    MGR --> ENGINE
    ENGINE --> PLAT
    ENGINE -->|纯出站 HTTPS / WSS| SRV
    WRK -->|POST /api/internal/tools/call| SRV
    WRK <-->|沙箱文件读写| BOX
    SRV <--> PG
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-host-bridge/src/worker.rs` | 生产中继循环：分发 `/health`、`/v1/capabilities`、`/v1/shell`、`/v1/await-shell`、`/v1/file-transfer` 与 `/v1/screen/{voice-session,sync-frame,ax-list}`；断连/撤权时中止全部作业与控屏 | 中继批请求、取消令牌、`ScreenController` | HTTP 响应、流式传输、进程树终止 |
| `apps/desktop/src-tauri/src/host_bridge/` | 桌面端宿主机生命周期管理（稳定 `machineId`、登录自动注册/重连、心跳、浏览器网络共享、DPAPI/Keychain Cookie 解密、可选本地桥接 HTTP 监听、退出清理） | `auth.ts` 会话切换、设置页 IPC | 设备注册状态、网络共享状态、事件通知 |
| `apps/desktop/src-tauri/src/host_screen/` | macOS/Windows/Linux 原生 `HostScreenPlatform`、防截屏控屏边框浮窗（`host-screen-overlay`）与高风险倒计时确认窗（`host-screen-confirm`） | `ScreenController` 调用、OS 键鼠事件 | RGBA 帧、原生输入注入、隐私窗口列表、用户确认结果 |
| `crates/botseat-server/src/host_bridge/routes.rs` | 手动桥接地址注册（`POST /api/v0/machines` 及 `/api/v0/server-settings/machines`）、`bridgeUrl` 直连转发与 `bridgeUrl` 视图暴露 | 用户提交的 `bridgeUrl` 或中继请求 | `host_machines` 记录与转发响应 |
| `crates/botseat-server/src/spec005/internal_tools.rs` | 真实对话内部工具路由：`ListMachines` 完整观测、`Shell(machineId)`、`AwaitShell`、`CopyToBox`、`CopyFromBox`、`RequestCookieOriginApproval`（含 `approval_requests` 门禁）、`HostScreen`（仅个人空间） | Worker `POST /api/internal/tools/call` | 结构化工具结果、审批挂起状态或截图载荷 |
| `crates/botseat-worker/src/spec005/` | Tier 3 工具目录挂载、`Shell(machineId)` 路由分流、`HostScreen` 原尺寸多模态图片回传、`CopyToBox`/`CopyFromBox` 沙箱侧流式衔接 | LLM 工具调用 | 文本/多模态 `ToolExecutionOutput` |
| `apps/desktop/src/` | 认证自动配置宿主机桥接、`BrowserNetworkSection` 网络共享开关、`ServerSection` 手动桥接表单与本机控屏开关/权限引导、独立浮窗页面 | Tauri IPC / Server API | 用户可见状态与交互控制 |

### 2.3 关键流程

#### 2.3.1 登录启动与断连重连流程（需求 1、7）

1. 前端 `stores/auth.ts` 在 `activateAuthenticatedSession`（`mode === "live"`）时调用 `bridge.configureHostBridge({ serverUrl, spaceKind, token })`；在 `clearSessionInMemory` 或登出时调用 `bridge.stopHostBridge()`。
2. `DesktopHostBridgeManager` 使用 `resolve_or_persist_machine_identity` 读取或原子生成稳定 `machineId` 与 `hardwareFingerprint`（`0600` 权限存于 `<appData>/machine-id`）。
3. 后台任务进入重连循环：`enroll` -> `connect` -> 启动 `HostBridgeWorker`；同时在个人空间且屏幕控制开启时启动 `HostScreenFrameStream` 推送（`WSS /api/v0/machines/channel/screen-stream`）；同时拉取 `deploymentId` 并在 `NetworkConsentStore` 允许时启动 `BrowserNetworkProviderEngine` + 5 秒 `DesktopNetworkWatcher`。
4. 当授权吊销或服务端断开连接，`poll` 返回 401/403 或连接错误，`HostBridgeWorker::run` 退出并立即执行 `shell_jobs.abort_all(true)` 与 `screen_controller.on_disconnect()`（释放按键并隐藏控屏浮窗）。

#### 2.3.2 真实对话工具端到端流程（需求 2、3、6）

1. **宿主机 Shell（`Shell(machineId)` / `AwaitShell`）**：Worker 在 `handle_tool_rich` 中检测到 `Shell` 带有非空 `machineId` 时，转由 `InternalToolsHttpClient` 调用服务端 `POST /api/internal/tools/call`；服务端校验权限后通过中继（或 `bridge_url`）派发 `/v1/shell` 并按 `block_until_ms` 等待 `/v1/await-shell` 返回结果；若在运行中途吊销 `HostMachineGrant`，`cascade_revoke_machine` 立即断链并触发宿主机杀进程树。
2. **双向 256 MiB 文件互传（`CopyToBox` / `CopyFromBox`）**：
   - `CopyToBox`：服务端先创建传输槽并通知宿主机将 `computer_path`（`O_NOFOLLOW`、`<= 256 MiB`）流式上传至服务端私有暂存；若当前会话绑定了沙箱（`sandbox_handle`），Worker 或服务端再流式落盘至箱内 `box_path` 并校验 SHA-256。
   - `CopyFromBox`：将箱内文件（`<= 256 MiB`）流式上传至服务端暂存，再经中继通知宿主机流式下载至 `computer_path`（`.part` 原子重命名 + `O_NOFOLLOW` + SHA-256 校验）。
3. **Chrome Cookie 审批提取（`RequestCookieOriginApproval`）**：
   - `origins` 为空：直接经中继调用宿主机 `ChromeCookieCollector` 枚举可用 Profile 与域名。
   - `origins` 非空（1～32 项）：服务端校验是否已有匹配且已批准的 `approval_requests(kind = 'host_action')`（或传入 `approvalId`）；未批准时创建待审批单（绝不含 Cookie 值）并返回 `status = "approval_required"` 与 `approvalId`；批准后通过中继调用宿主机本地解密提取未过期 Cookie，结果仅做内存传递、不落服务端磁盘与日志。
4. **本机控屏（`HostScreen`）**：
   - 仅在个人空间（`!is_enterprise`）进入 Tier 3 `builtin` 工具目录，服务端再次强校验 `!state.config.is_enterprise()`（企业空间返回 `403 screen_space_unsupported`）。
   - 经目标机路由（显式 `machineId` → 偏好设备 → 唯一在线就绪桌面机，多台返回 `409 screen_machine_ambiguous`）派发到宿主机 `ScreenController`。
   - `ScreenController` 执行隐私涂黑、高风险倒计时确认窗、驱动/无障碍操作与 250 KB 预算 JPEG 编码；Worker 在 `handle_tool_rich` 中将返回图像按原始像素尺寸包装为多模态图片块交付给 LLM。

#### 2.3.3 手动桥接地址注册与直连路由（需求 5）

1. 用户在 `ServerSection.tsx` 的高级设置中输入 `http://host:port` 或 `https://host:port` 并点击保存。
2. 前端调用 `POST /api/v0/machines`（同时挂载 `/api/v0/server-settings/machines` 别名）提交 `{ bridgeUrl }`。
3. 服务端校验严格原点格式（禁止凭据、非根路径、query、fragment），向 `${bridgeUrl}/v1/machines`（带部署控制令牌，回退 `/health`）探测宿主机身份，检查无 `machine_identity_conflict` 后写入 `host_machines(transport = 'bridge', bridge_url = origin, enabled = true)`。
4. 服务端内部中继辅助函数 `forward_machine_request` 根据 `machine.transport` 自动分流：`"relay"` 走长轮询队列，`"bridge"` 走直连 HTTP（带超时与控制令牌）。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7

- `crates/botseat-host-bridge/src/worker.rs`：扩展 `HostBridgeWorker` 支持 `.with_screen_controller(...)` 与 `/v1/screen/{voice-session,sync-frame,ax-list}` 分发、动态屏幕能力更新和断连释放。
- `apps/desktop/src-tauri/src/host_bridge/{mod.rs,cookies.rs,local_bridge.rs}`：桌面端宿主机总控、Windows DPAPI Cookie 密钥提供器、可选本地桥接 HTTP 监听与受限 Tauri 命令。
- `apps/desktop/src-tauri/src/host_screen/{mod.rs,overlay.rs,confirm.rs,macos.rs,windows.rs,linux.rs}`：跨平台原生 `HostScreenPlatform`、防截屏控屏浮窗管理器与 Fail-Closed 倒计时确认窗。
- `apps/desktop/screen-control-overlay.html` & `apps/desktop/src/surfaces/host-screen-overlay/`：防截屏控屏边框与状态胶囊（支持中英文、停止/恢复按钮、`Esc × 2` 提示）。
- `apps/desktop/screen-control-confirm.html` & `apps/desktop/src/surfaces/host-screen-confirm/`：高风险操作倒计时确认对话框（支持 `payment`/`delete`/`credentials`/`send`、倒计时自动取消、`Esc` 取消）。

### 3.2 数据结构

覆盖需求：1、4、5、6

#### 3.2.1 `DesktopHostBridgeStatus`（Tauri IPC 返回）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `machineId` | `string` | 是 | 稳定 RFC 4122 v5 UUID | 永不泄露硬件原始 ID |
| `label` | `string` | 是 | 展示名称（默认主机名） | 1～200 字符 |
| `configured` | `boolean` | 是 | 是否已绑定实时服务器会话 | — |
| `connected` | `boolean` | 是 | 中继通道当前是否在线 | — |
| `spaceKind` | `"personal" \| "enterprise" \| null` | 否 | 当前空间类型 | 企业空间关闭控屏 |
| `error` | `string \| null` | 否 | 最近一次脱敏错误提示 | 零凭据 |
| `screenEnabled` | `boolean` | 是 | 本机控屏开关状态 | 持久化于 `desktop-prefs.json` |
| `screenPermissions` | `{ screenRecording, accessibility }` | 是 | 当前系统权限快照 | macOS 实时探测 |
| `browserNetwork` | `BrowserNetworkSharingStatusView` | 是 | 本机网络共享状态 | 含 `supported`/`connected`/`sharingAllowed`/`providing`/`activeStreams` |

#### 3.2.2 `RegisterManualBridgeRequest`（HTTP）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `bridgeUrl` | `string` | 是 | 宿主机桥接原点地址 | 仅允许 `http://` 或 `https://`，无 userinfo/path/query/hash |
| `label` | `string \| null` | 否 | 可选显示名称 | 若探测返回 label 则优先采用探测结果 |

### 3.3 接口契约

覆盖需求：1～7

#### 3.3.1 Tauri 桌面端宿主机命令（`apps/desktop/src-tauri`）

- `host_bridge_configure(serverUrl, spaceKind, token, label?)`（仅 `main` 窗口）：启动或重配置宿主机桥接与网络共享。
- `host_bridge_stop()`（仅 `main` 窗口）：停止中继、中止在途作业与网络隧道、释放控屏。
- `host_bridge_status()`（仅 `main` 窗口）：读取 `DesktopHostBridgeStatus`。
- `browser_network_sharing_status()` / `browser_network_set_sharing(enabled)`（仅 `main` 窗口）：读写本地 `NetworkConsentStore` 并立即启停 `BrowserNetworkProviderEngine`。
- `host_screen_get_status()` / `host_screen_set_enabled(enabled)` / `host_screen_request_permission(permission)`（仅 `main` 窗口）：管理本机控屏开关、macOS TCC 权限并立即上报心跳。
- `host_screen_overlay_ready()` / `host_screen_stop()` / `host_screen_resume()`（仅 `main` 与 `host-screen-overlay` 窗口）：控屏浮窗就绪与用户停止/恢复操作。
- `host_screen_confirm_ready()` / `host_screen_confirm_respond(callId, confirmed)`（仅 `host-screen-confirm` 窗口）：回传高风险倒计时确认决定。

#### 3.3.2 服务端新增/增强接口（`crates/botseat-server`）

- `POST /api/v0/machines`（及别名 `POST /api/v0/server-settings/machines`）：注册手动桥接地址；错误码 `machine_url_required`、`machine_url_invalid`、`machine_unavailable`、`machine_identity_conflict`。
- `POST /api/internal/tools/call` 新增/增强工具分支：
  - `ListMachines`：返回完整在线/控屏/授权标志观测结果；
  - `Shell`（带 `machineId`）与 `AwaitShell`：派发宿主机 Shell 作业并等待/查询/取消；
  - `CopyToBox` 与 `CopyFromBox`：校验 256 MiB 上限与授权并完成双向文件互传；
  - `RequestCookieOriginApproval`：支持枚举与基于 `approval_requests(kind = 'host_action')` 的审批门禁提取；
  - `HostScreen`：个人空间专用本机控屏路由（企业空间返回 `403 screen_space_unsupported`）。

## 4. 数据与状态模型

### 4.1 数据关系

完全复用 `Spec 002` 物理表，不新增数据库表：
- `host_machines`：`transport` 取值 `"relay"` 或 `"bridge"`；手动桥接记录写入 `bridge_url`。
- `host_machine_grants`：按 `(machine_id, owner_user_id, scope_type, scope_id)` 控制 `allow_host_shell`、`allow_file_transfer`、`allow_browser_egress` 与 `allowed_capabilities`。
- `approval_requests(kind = 'host_action')`：承接 Chrome Cookie 提取等宿主机高风险动作的远程审批。
- 桌面端本地持久化文件（均 `0600` 权限）：`<appData>/machine-id`、`<appData>/browser-network-consent.json`、`<appData>/host-action-receipts.json`、`<appData>/desktop-prefs.json`（新增 `hostScreenEnabled: bool`）。

### 4.2 状态流转

| 桌面宿主机状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Stopped` | 未配置服务器或已登出 | 初始状态 / `stopHostBridge` / 退出 | 收到 `configureHostBridge` |
| `Connecting` | 正在注册或重连退避 | `configureHostBridge` / 通道断开 | `enroll` + `connect` 成功，或被停止 |
| `Connected` | 长轮询在线，可响应能力与作业 | `connect` 成功 | 轮询报错、401/403 吊销、登出或停止 |

## 5. 错误处理

### 5.1 错误类型

- `machine_url_invalid` / `machine_unavailable` / `machine_identity_conflict`（手动桥接）
- `env_host_machine_unauthorized` / `machine_disabled` / `machine_disconnected`（授权与通道）
- `file_transfer_too_large`（`413`，超过 `256 MiB`）
- `screen_space_unsupported`（`403`，企业空间）/ `screen_off` / `screen_permission_missing` / `confirmation_cancelled` / `confirmation_timeout` / `user_stopped` / `user_took_over`

### 5.2 处理策略

1. 任何高风险控屏确认窗异常、关闭、超时或取消均严格 Fail-Closed 拒绝，绝不放行。
2. 任何长轮询断连或授权吊销均立即中止在途宿主机 Shell 进程树与文件传输，绝不自动重放写操作。
3. 浏览器网络共享在网卡变更或休眠恢复时自动销毁旧流并重建隧道，防私网穿透。

## 6. 正确性属性

### 6.1 属性 1：前缀缓存零漂移与 Parity 零空路由

*对于任何*同 Compaction Epoch 对话轮次，新增的宿主机工具全部归入 Tier 3（`builtin`），顶层 `tools` 序列与 `tools_sha` 保持字节恒定，且 `IMPLEMENTED_BUILTIN_TOOLS` 中每一项在服务端均有真实可执行路由。

**验证需求：** 需求 2、需求 3、需求 6

### 6.2 属性 2：吊销即时收敛

*对于任何*正在执行的宿主机 Shell 进程树、在途文件传输或活跃控屏会话，当其对应 `HostMachineGrant` 被吊销或宿主机被禁用时，服务端立即断链、宿主机立即终止全部子进程树并调用 `release_all_inputs()`，不残留孤儿进程或按住的修饰键。

**验证需求：** 需求 6、需求 7

### 6.3 属性 3：防截屏与隐私零泄露

*对于任何*控屏状态浮窗与确认窗，窗口均启用平台防截屏属性（macOS `NSWindowSharingNone` / Windows `WDA_EXCLUDEFROMCAPTURE`）；密码框永不读取值；Chrome Cookie 明文与密钥永不写入服务端磁盘或日志。

**验证需求：** 需求 3、需求 6、非功能需求 1

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：工具契约确定性、`Shell(machineId)`、`HostScreen` 与 Tier 3 分层测试
- `botseat-host-bridge`：`HostBridgeWorker` `/v1/screen/*` 分发、断连杀进程树、Chrome Cookie 解密、Browser Network 隧道测试
- `apps/desktop/src-tauri`：窗口隔离白名单（含 `host-screen-overlay`/`host-screen-confirm`）、`DesktopHostBridgeManager` 状态机、macOS 权限/显示列表/窗口枚举/注入标记测试
- `apps/desktop` 前端：`BrowserNetworkSection` 共享开关与 `ServerSection` 手动桥接 Vitest 单测 + `tsc --noEmit`

### 7.2 集成测试（一次性临时 PG17 容器，经 `scripts/test-db.sh`）

- `spec004_2_tools_and_scheduling`（服务端路由 Parity）与 `spec004_2_prefix_and_parity`（跨轮前缀缓存稳定性）
- `spec013_host_bridge_e2e` 与新增 `spec013_1_desktop_host_bridge_e2e`：
  - 真实 `HostBridgeWorker` + `ScreenController` + `ChromeCookieCollector` + `BrowserNetworkProviderEngine` 对接真实 `botseat-server` 与临时 PG17：
  - 真实机器人对话调用 `ListMachines`、`Shell(machineId)`/`AwaitShell`、`CopyToBox`/`CopyFromBox`（含 256 MiB 边界）、`RequestCookieOriginApproval`（枚举 → 待审批 → 批准提取）、`HostScreen`（个人放行 + 企业 403）、手动桥接注册与直连转发、`HostMachineGrant` 吊销即时杀真实子进程树。

### 7.3 实机端到端验收

- 在本机 macOS 实跑 Tauri 桌面端或真实桌面宿主二进制连接真实本地 `botseat-server` + 临时 PG17，验证：
  - 自动注册稳定 `machineId`、心跳与长轮询；
  - 真实对话触发宿主机 Shell、文件互传、Chrome Cookie 审批提取、网络共享开关、手动桥接；
  - macOS 原生屏幕捕获、隐私窗口枚举、防截屏浮窗/倒计时确认窗与紧急停止；
- Windows 原生实现完成代码级与静态检查，但如缺少 Windows 真机则如实将 Windows 真机验收项标注为 `BLOCKED`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.1、§3.3.1 | `src-tauri` 测试 + PG17 E2E + macOS 实机验收 |
| `requirements.md` 需求 2 | `design.md` §2.3.2、§3.3.2 | `spec004_2_*` Parity/Prefix + PG17 真实对话 E2E |
| `requirements.md` 需求 3 | `design.md` §2.3.2、§3.3.2 | `chrome_cookies` 单测 + PG17 审批提取 E2E |
| `requirements.md` 需求 4 | `design.md` §2.3.1、§3.3.1 | `BrowserNetworkSection` 单测 + PG17 隧道 E2E |
| `requirements.md` 需求 5 | `design.md` §2.3.3、§3.3.2 | `ServerSection` 单测 + PG17 手动桥接探测/转发 E2E |
| `requirements.md` 需求 6 | `design.md` §3.1、§6.3 | macOS 实机抓屏/浮窗/确认窗/急停验收；Windows 真机项标 `BLOCKED` |
| `requirements.md` 需求 7 | `design.md` §2.3.1、§6.2 | PG17 吊销杀真实 OS 进程树 E2E |

## 8. 风险与待确认项

### 8.1 风险

- macOS 27（Build 26B131）上 `CGDisplayCreateImage` 已废弃，原生抓屏需采用稳定的 macOS 屏幕捕获方式（优先 `screencapture -x -D` / `ScreenCaptureKit`）并严格校验 `CGPreflightScreenCaptureAccess`；
- Windows 平台原生存根代码无法在 macOS 主机上做实机动态测试，需保证 `#[cfg(target_os = "windows")]` 代码语法与 Win32 API 签名精确无误，并如实汇报未在 Windows 真机验证。

### 8.2 待确认项

- 如需在真实 Windows 机器上实测 DXGI/GDI 抓屏、`SendInput`、`WDA_EXCLUDEFROMCAPTURE` 与 DPAPI，需用户提供或协助在 Windows 真机运行验收。
