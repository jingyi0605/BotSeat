# 需求文档 - Linux X11 本机控屏与 Windows UI Automation 补齐

状态：Done

## 简介

`Spec 013` 与 `Spec 013.1` 已打通 macOS 与 Windows 基础本机控屏及跨平台通用宿主机桥接，但桌面端三端在本机屏幕控制上仍存在以下明确缺口：

- **Linux 桌面端本机控屏未实现且状态误导**：`apps/desktop/src-tauri/src/host_screen/linux.rs` 当前为全量 stub，Linux X11 桌面无法截屏、注入键鼠或监听急停；同时在 Linux Wayland / 无头环境下仍会误报 `screen = needs_permission` 并在设置页显示可用开关，造成用户与机器人困惑。
- **Windows Background 无障碍未接入 UI Automation**：`apps/desktop/src-tauri/src/host_screen/windows.rs` 当前仅依赖传统 Win32 `WindowFromPoint` / `BM_CLICK` / `WM_SETTEXT` / `EnumChildWindows`，完全忽略 `HostScreenAxTarget` 选择器与目标应用参数，对 Chrome/Edge、Electron、WPF、WinUI/UWP、Qt 等现代应用基本失效，也无法可靠识别现代控件的密码框属性。
- **Windows 高分屏浮窗偏移与快捷键缺失**：`windows.rs` 硬编码 `scale_factor = 1.0`，导致高 DPI 显示器下 `overlay.rs` 控屏边框与状态胶囊尺寸及位置错位；`map_windows_vk` 缺失 `- = [ ] ; ' , . / \` 等标点键，带修饰键的快捷键（如 `Ctrl+-`、`Ctrl+/`）会丢失修饰键。

本 Spec 面向使用 Linux（X11 会话）与 Windows 桌面端的个人空间用户，补齐 Linux X11 原生本机控屏闭环、Linux 非 X11 诚实降级上报与 UI 提示，以及 Windows 原生 COM `IUIAutomation` 无障碍操控、HiDPI 缩放与全量标点快捷键支持。

## 术语表

- **System**：BotSeat 桌面端 Tauri v2 宿主（`apps/desktop/src-tauri`）、前端设置界面（`apps/desktop/src`）及共享协议库（`botseat-core` / `botseat-host-bridge`）。
- **Linux X11 控屏后端**：基于纯 Rust `x11rb` 协议栈（XRandR、XTest、XInput2、EWMH）实现的 `HostScreenPlatform` Linux 原生适配器，不引入额外系统 C 开发库依赖。
- **Windows UI Automation (UIA)**：Windows 原生 COM 无障碍接口 `IUIAutomation`（`CUIAutomation`），支持跨 Win32、WPF、WinUI/UWP、Chromium/Electron 等框架枚举控件树、检测密码框并执行后台控件操作。
- **HostScreenCapability.supported**：宿主机向服务端上报的本机屏幕控制平台支持标志（向后兼容旧版客户端，缺省视为 `true`）；为 `false` 时服务端权威状态固定为 `unavailable`。

## 范围说明

### In Scope

- Linux X11 原生 `HostScreenPlatform` 实现（XRandR 多屏枚举、X11 `GetImage` 真实 RGBA 抓屏、EWMH 窗口枚举用于隐私遮挡、EWMH 应用列表与 `focus_app`、XTest 键鼠/拖拽/滚动/Unicode 输入注入、XInput2 全局非注入急停与用户接管监听、合成输入过滤防止自触发接管）。
- Linux 非 X11（Wayland / 无头无 `DISPLAY` / 缺少 `XTEST`）诚实探测与降级：协议层增加向后兼容的 `supported` 标志，服务端统一判为 `unavailable`，桌面设置页清晰提示并禁用开关。
- Windows 原生 COM `IUIAutomation` 无障碍实现：`inspect_target`、`ax_press`、`ax_focus`、`ax_insert_text`、`list_ax_items` 完整支持坐标定位与 `HostScreenAxTarget` 选择器，严格屏蔽密码框（`IsPassword`）敏感信息，不支持的模式显式返回 `ax_unsupported` 绝不静默降级为 Drive。
- Windows HiDPI 真实 `scale_factor`（`GetDpiForMonitor`）与控屏浮窗（边框/胶囊）高分屏坐标换算修复。
- Windows `drive_key` 补齐标点键与 `VkKeyScanW` 回退映射，确保带 `Ctrl/Alt/Shift/Win` 修饰键的快捷键准确触发。
- 在远端 Linux 调试机（`10.255.0.45`）与 Windows 11 调试机（`10.255.0.85`）完成真实编译与实机/Xvfb 验证，并通过独立 Agent 复核闭环。

### Out of Scope

- Linux 原生 Wayland（`xdg-desktop-portal` ScreenCast / RemoteDesktop）抓屏与注入实现（归入后续迭代）。
- Linux AT-SPI2 D-Bus 控件级后台无障碍（`ax_press` / `ax_focus` / `ax_insert_text` 在 Linux X11 上按规范继续显式返回 `ax_unsupported`，不静默降级为 Drive）。
- macOS 本机控屏改造（保持既有行为零回归）。
- `HostScreenFrameStream` 周期采帧与系统休眠事件接线（非本次用户指定范围，保持独立演进）。

## 需求

### 需求 1：Linux X11 原生本机控屏闭环

**用户故事：** 作为使用 Linux X11 桌面的个人空间用户，我希望机器人能够像在 macOS 和 Windows 上一样查看我的屏幕、操作键鼠、按隐私规则遮挡敏感窗口，并支持 `Esc×2` 急停与人工接管。

#### 验收标准

1. WHEN 桌面端运行在可用 X11 会话（非 Wayland 会话、`DISPLAY` 可连接且 X Server 支持 `XTEST`） THEN System SHALL 判定本机控屏为支持状态（`supported = true`），通过 XRandR 枚举所有活动显示器及其真实坐标、尺寸与主屏标记（在极简 Xvfb 无 RandR 输出时自动回退至根窗口尺寸）。
2. WHEN 机器人触发 `HostScreen` 截屏或动作后采样 THEN System SHALL 通过 X11 `GetImage` 抓取目标显示器区域并按根 Visual RGB 掩码准确转换为标准 RGBA 帧；同时通过 EWMH（`_NET_CLIENT_LIST_STACKING` / `_NET_WM_NAME` / `WM_CLASS` / `_NET_WM_PID`）枚举可见窗口供编码前隐私涂黑遮挡。
3. WHEN 机器人执行 Drive 动作（`move`、`click`、`drag`、`scroll`、`key`、`type`） THEN System SHALL 通过 XTest 准确注入鼠标移动、左/中/右键多击、拖拽、四向滚轮、带修饰键的快捷键及 ASCII/Unicode 文本输入，并在 `release_all_inputs` 中释放已按下的鼠标键与修饰键。
4. WHEN 机器人进入 Drive 模式前 THEN System SHALL 通过独立 X11 连接安装 XInput2 全局输入监听（`RAW_KEY_PRESS` / `RAW_BUTTON_PRESS` / `RAW_MOTION`），精确过滤自身 XTest 合成事件不误触发接管，同时对真实用户的 `Esc×2`（`< 1s`）、按键、点击或超阈值鼠标移动实时上报 `UserInputEvent`；`uninstall_input_monitor` SHALL 干净退出监听线程不泄漏资源。
5. WHEN 机器人调用 `focus_app`、`list_running_apps` 或 `inspect_target` THEN System SHALL 通过 EWMH 激活目标窗口、枚举运行中 GUI 应用并在坐标处返回顶层可见窗口元数据供高风险守卫判断；WHEN 调用 `ax_press` / `ax_focus` / `ax_insert_text` THEN System SHALL 明确返回 `ax_unsupported` 且绝不静默降级为 Drive。

### 需求 2：Linux 非 X11（Wayland / 无头环境）诚实降级上报与 UI 提示

**用户故事：** 作为在 Linux Wayland 或无图形会话下运行 BotSeat 的用户，我希望设置页与机器人能够诚实告知当前会话暂不支持本机控屏，而不是让我打开开关后陷入“缺少系统权限”的死胡同。

#### 验收标准

1. WHEN 桌面端运行在 Wayland 会话（`XDG_SESSION_TYPE=wayland`，或未设 `XDG_SESSION_TYPE` 但存在 `WAYLAND_DISPLAY`）或无法连接 X11 / 缺少 `XTEST` 扩展 THEN System SHALL 判定 `screen_supported = false`，并在上报给服务端的 `HostScreenCapability` 中携带 `supported: false`、`enabled: false`。
2. WHEN 服务端解析 `HostScreenCapability` THEN System SHALL 在 `supported == false` 时将 `effective_status()` 固定为 `"unavailable"`，避免向机器人错误暴露 `HostScreen` 工具；对于未携带 `supported` 字段的旧版本客户端 JSON，SHALL 默认反序列化为 `supported = true` 以保持 100% 向后兼容。
3. WHEN 桌面前端设置页检测到 `hostStatus.screenSupported === false` THEN System SHALL 禁用本机屏幕控制开关并展示清晰的中英文说明（提示当前会话暂不支持，Linux 需切换至 X11 会话），且用户调用 `host_screen_set_enabled(true)` 时宿主层同样返回可读错误拒绝启用。

### 需求 3：Windows 原生 UI Automation (`IUIAutomation`) 后台无障碍闭环

**用户故事：** 作为 Windows 10/11 个人空间用户，我希望机器人在 Background 无障碍模式下能够真实识别并操作 Chrome/Edge、Electron、WPF、WinUI、传统 Win32 等现代桌面应用控件，且绝不泄露密码框内容。

#### 验收标准

1. WHEN 机器人调用 `inspect_target`、`ax_press`、`ax_focus`、`ax_insert_text` 或 `/v1/screen/ax-list` THEN System SHALL 通过 Windows COM `IUIAutomation`（`CUIAutomation`）解析目标控件，同时支持坐标定位（`ElementFromPoint`）与 `HostScreenAxTarget` 选择器定位（`app` / `pid` / `role` / `title` / `identifier` / `idx`）。
2. WHEN 执行 `ax_press` THEN System SHALL 依次尝试 UIA `InvokePattern`、`TogglePattern`、`SelectionItemPattern`、`ExpandCollapsePattern`；WHEN 执行 `ax_focus` THEN System SHALL 调用 UIA `SetFocus()`；WHEN 执行 `ax_insert_text` THEN System SHALL 优先使用 UIA `ValuePattern::SetValue`（非替换模式先读取非密码框当前值拼接；无 ValuePattern 时仅对传统 Win32 `EDIT`/`RichEdit` 回退 `WM_SETTEXT`/`EM_REPLACESEL`）；若目标控件不支持对应模式，SHALL 返回 `ax_unsupported` 且绝不静默降级为 Drive。
3. WHEN `inspect_target` 或 `list_ax_items` 遇到密码框（UIA `CurrentIsPassword == true` 或 Win32 `ES_PASSWORD`） THEN System SHALL 标记 `secure: true`、剥离 `title`/`description`/`identifier`，并绝不读取其 `ValuePattern` 内容；`list_ax_items` SHALL 支持按指定 `app`/`pid`（缺省取当前前台窗口）遍历交互式控件（上限 40 项，有界遍历不卡死）。

### 需求 4：Windows HiDPI 浮窗坐标修复与全量标点快捷键支持

**用户故事：** 作为使用 125%～200% 缩放屏幕的 Windows 用户，我希望控屏边框和顶部状态胶囊精准贴合目标显示器边缘，且 `Ctrl+-`、`Ctrl+/`、`Ctrl+[` 等常用组合键都能正常触发。

#### 验收标准

1. WHEN Windows 宿主机枚举显示器 THEN System SHALL 通过 `GetDpiForMonitor` 读取每块显示器的真实 DPI 缩放系数 `scale_factor`（`dpi / 96.0`，夹取在 `1.0..=4.0`），并在定位控屏边框与状态胶囊浮窗时正确处理物理像素与逻辑坐标换算，确保 100%～200%+ 缩放和多屏环境下边框完全贴合显示器、胶囊居中于屏幕顶部。
2. WHEN 机器人在 Windows 上调用 `drive_key(key, modifiers)` 传入标点字符（如 `-`、`=`、`[`、`]`、`;`、`'`、`,`、`.`、`/`、`` ` ``、`\` 等）或其它单字符并附带修饰键 THEN System SHALL 通过 OEM 虚拟键映射或 `VkKeyScanW` 解析虚拟键码并在按住全部 `modifiers` 的状态下注入 `SendInput` 键盘事件，严禁静默丢失修饰键退化为普通 `drive_type`。

## 非功能需求

### 非功能需求 1：构建兼容与依赖纪律

1. WHEN 在 macOS、Windows、Linux 三端编译 `apps/desktop/src-tauri` 与 workspace THEN System SHALL 不新增任何违反 `deny.toml` 许可或引入重复版本的依赖，且 Linux 构建无需安装新的系统 C 开发头包（复用已有 `x11rb 0.13`）。
2. WHEN 执行静态门禁 THEN System SHALL 零警告通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`apps/desktop/src-tauri` clippy 与前端 `tsc --noEmit` / `vitest`。

### 非功能需求 2：可靠性与安全边界

1. WHEN COM 初始化遇到当前线程已使用其他套间模式（`RPC_E_CHANGED_MODE`）或 X11 连接断开 THEN System SHALL 优雅兼容或返回结构化 `CoreError`，绝不触发 panic 或未配对的 `CoUninitialize`。
2. WHEN Linux X11 输入监听线程收到卸载指令 THEN System SHALL 在 `<= 200 ms` 内唤醒并退出线程，释放 X11 连接与文件描述符。

## 成功定义

- Linux X11 后端在远端 Linux 调试机（`10.255.0.45`）的真实 Xvfb/X11 环境下通过编译、clippy 与真实抓屏/显示枚举/窗口枚举/XTest 注入/XInput2 非注入监听测试；
- Windows UI Automation、HiDPI `scale_factor` 与标点快捷键在远端 Windows 11 调试机（`10.255.0.85`）完成真实 MSVC 编译与实机验证；
- Linux 非 X11 降级状态在 `botseat-core`、Tauri 后端与前端单元测试中 100% 通过；
- 完成独立 Agent 复核闭环（0 P0 / 0 P1），并回写 Spec 文档状态。
