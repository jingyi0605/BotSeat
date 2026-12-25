# 需求文档 - 桌面端宿主机桥接接入与本机控屏原生闭环

状态：In Progress

## 简介

`Spec 013` 已在 `botseat-core`、`botseat-host-bridge`、`botseat-server` 与 `botseat-computer` 完成了宿主机桥接共享引擎与服务端协议，但 Tauri v2 桌面端尚未运行 `HostBridgeWorker` 与 `BrowserNetworkProviderEngine`，也未接入 macOS/Windows 原生本机控屏，同时真实对话链路上的宿主机工具尚未全部打通。

本 Spec（`013.1`）旨在让 Tauri 桌面端自动运行完整的宿主机桥接运行时，使机器人在真实对话中可以端到端使用所有保留（`KEEP`）的宿主机能力（`FP-090`、`FP-091`、`FP-092`、`FP-095`、`FP-098`），并补齐桌面设置页中的网络共享开关、手动桥接地址连接与本机控屏开关/权限引导。

## 术语表

- **System**：由 Tauri v2 桌面端（`apps/desktop`）、共享宿主机引擎（`botseat-host-bridge`）、服务端（`botseat-server`）与执行器（`botseat-worker`）共同组成的 BotSeat 宿主机桥接系统。
- **HostBridgeWorker**：运行在桌面端后台的纯出站长轮询执行器，负责拉取并分发服务端中继请求（`/health`、`/v1/capabilities`、`/v1/shell`、`/v1/await-shell`、`/v1/file-transfer`、`/v1/screen/*`）。
- **HostScreenPlatform**：`botseat-host-bridge` 定义的跨平台屏幕控制抽象 Trait，由桌面端分别提供 macOS 与 Windows 原生实现。
- **HostMachineGrant**：持久化于 PostgreSQL `host_machine_grants` 表的宿主机细粒度授权记录（控制 `allow_host_shell`、`allow_file_transfer`、`allow_browser_egress` 与 `allowed_capabilities`）。
- **Manual Bridge Address**：用户通过设置页手动登记的 HTTP/HTTPS 宿主机桥接原点地址（`transport = "bridge"`，`bridge_url`）。

## 范围说明

### In Scope

- Tauri 桌面端接入 `botseat-core` 与 `botseat-host-bridge` 路径依赖并运行稳定 `machineId` 注册、心跳与纯出站长轮询（`FP-091`）
- 机器人在真实对话中调用 `ListMachines`、宿主机 `Shell`/`AwaitShell` 与 256 MiB 双向 `CopyToBox`/`CopyFromBox` 文件互传（`FP-098`）
- 机器人在真实对话中通过 `RequestCookieOriginApproval` 枚举与审批后本地解密提取 Chrome Cookie（`FP-095`）
- 桌面端运行 `BrowserNetworkProviderEngine` 并在设置页启用“共享此电脑的网络连接”开关（`FP-092`）
- 服务端与桌面设置页支持“手动连接电脑桥接地址”（校验、探测、保存与直连路由）（`FP-091`）
- macOS 与 Windows 原生本机屏幕控制：抓屏、键鼠注入、无障碍操作、防截屏控屏边框浮层、高风险倒计时确认窗、紧急停止（`Esc×2` / 接管 / 停止按钮）与实时语音控屏路由 `/v1/screen/*`（`FP-090`，关闭 Spec 013 任务 `4.3`）
- 吊销 `HostMachineGrant` 立即中止在途宿主机 Shell 进程树、文件传输、网络出口与屏幕会话（`FP-091` / `FP-098`）
- 更新 `Spec 013` 任务 `4.3`、`5.4` 与 `Spec 001` 功能对账总表 `FP-090`/`091`/`092`/`095`/`098`

### Out of Scope

- `FP-093`：macOS iMessage 白名单收发桥接（继续保持 `DEFER`）
- `FP-094`：macOS 通讯录本地读取桥接（继续保持 `DEFER`）
- 移动端（`Spec 014` Flutter）原生外壳接入

## 需求

### 需求 1：桌面端稳定 `machineId` 注册、心跳与纯出站长轮询（`FP-091`）

**用户故事：** 作为 BotSeat 桌面端用户，我希望登录任意个人或企业空间后，本机自动以稳定 `machineId` 注册并维持出站长轮询，以便设备列表始终准确展示在线状态且不会因重启或重装产生重复记录。

#### 验收标准

1. WHEN 用户在 Tauri 桌面端完成实时服务器登录或恢复有效会话 THEN System SHALL 读取/持久化硬件指纹派生的稳定 `machineId`（`0600` 权限原子写盘），调用 `POST /api/v0/machines/enroll` 与 `POST /api/v0/machines/channel/connect`，并启动 `HostBridgeWorker` 长轮询循环。
2. WHEN 桌面端本机屏幕控制开关或系统权限发生变化 THEN System SHALL 立即调用 `POST /api/v0/machines/channel/heartbeat` 上报最新能力状态，无需等待下一次 20 秒轮询周期。
3. WHEN 用户登出、切换服务器/空间或退出桌面应用 THEN System SHALL 停止 `HostBridgeWorker`、中止在途作业与传输、释放本机屏幕输入并调用 `POST /api/v0/machines/channel/disconnect`。
4. WHEN 网络短暂抖动或服务端重启导致长轮询断开 THEN System SHALL 自动按退避间隔重连，且绝不自动重放未确认的变更类请求。

### 需求 2：真实对话端到端宿主机 Shell 与 256 MiB 双向文件互传（`FP-098`）

**用户故事：** 作为与机器人对话的用户，我希望机器人能列出我的在线电脑、按需在本机执行 Shell 命令并双向互传最大 256 MiB 文件，以便直接处理本机文件与任务。

#### 验收标准

1. WHEN 机器人在对话中调用 `ListMachines` THEN System SHALL 返回当前所有者的宿主机列表，包含准确的 `online`、`screen`、`transport`、`bridgeUrl`、`allowHostShell`、`allowFileTransfer`、`allowBrowserEgress` 字段，且绝不泄露凭据哈希或硬件指纹哈希。
2. WHEN 机器人在对话中调用带 `machineId` 的 `Shell` 或 `AwaitShell` THEN System SHALL 校验授权并将命令通过中继（或手动桥接）派发至宿主机独立进程组执行，返回退出码与有界 stdout/stderr。
3. WHEN 机器人在对话中调用 `CopyToBox` 或 `CopyFromBox` THEN System SHALL 通过流式落盘暂存与 `O_NOFOLLOW` 校验完成双向逐字节传输（校验 SHA-256），并对超过 `256 MiB` 的文件拒绝返回 `413 file_transfer_too_large`。
4. WHEN 宿主机工具被加入机器人工具体系 THEN System SHALL 遵守三级静态工具规范（全部新增工具归入 Tier 3 `builtin` 命名空间，同 Epoch 顶层 `tools` 零漂移，服务端路由 Parity 零 404）。

### 需求 3：真实对话 Chrome Cookie 审批提取（`FP-095`）

**用户故事：** 作为桌面端用户，我希望机器人在需要复用本机 Chrome 登录态时先列出可用站点、经我审批后再由本机解密提取，且 Cookie 明文永不落服务端磁盘或日志。

#### 验收标准

1. WHEN 机器人调用 `RequestCookieOriginApproval` 且未传或传入空 `origins` THEN System SHALL 通过宿主机 `ChromeCookieCollector` 枚举本机 Chrome Profile 与站点列表并返回 `{ origin, profileId, profileDisplayName }`，无需阻塞审批。
2. WHEN 机器人调用 `RequestCookieOriginApproval` 并传入 1～32 个 `origins` 且尚未获批 THEN System SHALL 在 `approval_requests(kind = 'host_action')` 创建待审批记录并返回 `pending_approval` 状态与 `approvalId`，在用户审批前绝不执行 Cookie 提取。
3. WHEN 用户通过审批接口批准该 `approvalId` 且机器人再次请求或完成审批回执 THEN System SHALL 在宿主机本地解密（macOS Keychain / Windows DPAPI / Linux Secret Service）提取未过期 Cookie 并清零内存密钥（`zeroize`），严禁将 Cookie 明文写入服务端数据库、磁盘或日志。

### 需求 4：桌面端浏览器网络出口提供与设置页开关（`FP-092`）

**用户故事：** 作为桌面端用户，我希望在设置页一键开启或关闭“共享此电脑的网络连接”，让云电脑浏览器通过本机网络出口访问目标站点。

#### 验收标准

1. WHEN 桌面端成功建立宿主机中继连接 THEN System SHALL 拉取 `GET /api/v0/machines/channel/browser-network-identity` 获取 `deploymentId` 并查询本地 `NetworkConsentStore(serverUrl, deploymentId)` 授权状态。
2. WHEN 用户在桌面端设置页切换“共享此电脑的网络连接”开关 THEN System SHALL 持久化授权并在开启时启动 `BrowserNetworkProviderEngine`（`WSS /api/v0/machines/channel/browser-network`，Public-Only 策略、5 秒网卡指纹变化重建与休眠暂停），在关闭时立即断开隧道并终止在途连接。
3. WHEN 处于托管 Web 端（非 Tauri 桌面端）THEN System SHALL 不展示或保持隐藏本机网络共享开关；在 Tauri 桌面端则移除原有的未实现禁用占位状态。

### 需求 5：手动连接电脑桥接地址（`FP-091`）

**用户故事：** 作为需要直连局域网或自定义宿主机桥接的用户，我希望在桌面设置页高级区域输入桥接地址并保存，使该宿主机直接登记到设备列表并可被服务端路由访问。

#### 验收标准

1. WHEN 用户在设置页“手动连接电脑桥接地址”输入合法的 `http://` 或 `https://` 原点地址并提交 THEN System SHALL 调用 `POST /api/v0/machines`（兼容 `POST /api/v0/server-settings/machines`），由服务端校验 URL（拒绝含凭据、路径、查询串或锚点）、探测目标桥接 `/v1/machines`（或 `/health`）并写入 `host_machines(transport = 'bridge', bridge_url = origin)`。
2. WHEN 探测到的 `machineId` 与现有 `relay` 或其他 `bridgeUrl` 冲突 THEN System SHALL 返回 `409 machine_identity_conflict` 并在界面清晰提示错误。
3. WHEN 桌面端通过环境变量或配置启用本地回环/局域网桥接监听 THEN System SHALL 暴露兼容 `/health`、`/v1/machines`、`/v1/capabilities`、`/v1/shell`、`/v1/await-shell`、`/v1/file-transfer`、`/v1/screen/*` 的恒定时间鉴权 HTTP 端点。

### 需求 6：macOS 与 Windows 本机屏幕控制原生闭环（`FP-090`，承接 Spec 013 任务 `4.3`）

**用户故事：** 作为个人空间桌面端用户，我希望在授权开启本机控屏后，机器人能安全查看并操作我的 macOS 或 Windows 桌面，同时我能看到防截屏的控屏边框提示、在高风险操作前看到倒计时确认窗口，并能随时一键或连按两次 `Esc` 紧急停止。

#### 验收标准

1. WHEN 个人空间用户在桌面设置页开启本机屏幕控制并授予系统权限（macOS 屏幕录制与辅助功能；Windows 无需 TCC）THEN System SHALL 通过心跳上报 `screen = ready`，并允许 `HostScreen`（Tier 3）及 `/v1/screen/{voice-session,sync-frame,ax-list}` 路由到桌面端 `ScreenController`；企业空间下 `HostScreen` 恒定关闭并返回 `403 screen_space_unsupported`。
2. WHEN 机器人执行 `HostScreen` 截图、Drive 键鼠注入或 Background 无障碍操作 THEN System SHALL 在 macOS（CoreGraphics / ScreenCaptureKit、CGEvent 带专属注入标记、AXUIElement、CGWindowList 隐私遮挡）与 Windows（Win32 GDI、SendInput 带专属注入标记、UI Automation、EnumWindows 隐私遮挡）上原生执行，并保证截图按原尺寸回传给多模态模型且密码框内容绝不读取。
3. WHEN 屏幕控制会话进入 `active` 或 `stopped` 状态 THEN System SHALL 展示置顶、不抢焦点、跨桌面/全屏可见且**防截屏**（macOS `NSWindowSharingNone` + 液态玻璃风格；Windows `WDA_EXCLUDEFROMCAPTURE`）的控屏边框与状态浮窗（含停止/恢复按钮与 `Esc × 2` 提示），且浮窗绝不出现在回传给模型的截图中。
4. WHEN `ScreenController` 检测到 4 类高风险动作（`payment`/`delete`/`credentials`/`send`）THEN System SHALL 弹出置顶防截屏倒计时确认窗口，仅当用户显式点击确认才放行；点击取消、按 `Esc`、关闭窗口、连接断开或倒计时结束一律 Fail-Closed 拒绝。
5. WHEN 用户连按两次真实 `Esc`（`< 1s`）、移动鼠标超过 `24pt`、按键/点击或点击浮窗“停止”按钮 THEN System SHALL 在 `< 200ms` 内中止当前动作、调用 `release_all_inputs()` 释放所有按住的按键与鼠标键并切换为暂停/停止状态。

### 需求 7：`HostMachineGrant` 吊销即时中止运行中作业（`FP-091` / `FP-098`）

**用户故事：** 作为工作区所有者或企业管理员，我希望一旦吊销某条 `HostMachineGrant`（或禁用/删除宿主机），正在本机执行的 Shell 作业、文件传输、网络隧道与控屏会话在秒级内立即终止，不留僵尸进程。

#### 验收标准

1. WHEN 服务端执行 `DELETE /api/v0/host-machine-grants/{id}`、禁用设备、删除设备或撤销会话 THEN System SHALL 触发 `cascade_revoke_machine`，立即断开中继连接、撤销网络出口与屏幕流并标记在途作业为已吊销。
2. WHEN 桌面端 `HostBridgeWorker` 收到鉴权失败、断开或取消信号 THEN System SHALL 立即调用 `HostShellJobManager::abort_all(true)` 终止全部运行中 Shell 子进程树（Unix 进程组 `kill(-pgid, SIGKILL)` / Windows 进程树终止）、取消在途文件传输并调用 `ScreenController::on_disconnect()` 释放输入并隐藏浮层。

## 非功能需求

### 非功能需求 1：安全与架构边界

1. WHEN 修改依赖图 THEN System SHALL 保持 `botseat-core` 零网络、零数据库、零平台原生 API，且不破坏 workspace 单向依赖与 `cargo deny check`。
2. WHEN 浮层窗口（`host-screen-overlay`、`host-screen-confirm`）向主进程发起 IPC THEN System SHALL 通过 `window.rs` 白名单严格隔离，浮层窗口严禁访问 `auth_store`、偏好写操作或宿主机配置命令。
3. WHEN 输出任何日志或审计事件 THEN System SHALL 绝不打印认证令牌、机器凭据、Cookie 明文、截图 base64 或用户输入文本。

### 非功能需求 2：质量与诚实验收

1. WHEN 完成代码改动 THEN System SHALL 通过 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`apps/desktop/src-tauri` 独立 clippy/测试、前端 `tsc --noEmit` 与临时 PG17 集成测试（经 `scripts/test-db.sh`）。
2. WHEN 缺乏特定真机设备（例如 Windows 真机）时 THEN System SHALL 如实标注未真机验证范围并将对应真机验证任务标记为 `BLOCKED`，严禁伪造通过结论。

## 成功定义

- Tauri 桌面端启动并登录后在 macOS 本机真实注册宿主机、维持心跳与长轮询；
- 真实对话链路通过全部宿主机能力验收（`ListMachines`、宿主机 `Shell`、256 MiB 双向互传、Chrome Cookie 审批提取、浏览器网络共享、手动桥接、macOS 本机控屏/防截屏浮层/确认窗/急停、`HostMachineGrant` 吊销杀进程树）；
- 完成独立 Agent 复核（最多 2 轮）并收敛全部阻断问题；
- 同步更新 `Spec 013` 任务 `4.3`/`5.4` 与 `Spec 001` 功能对账总表 `FP-090`/`091`/`092`/`095`/`098`。
