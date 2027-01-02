# 设计文档 - Linux X11 本机控屏与 Windows UI Automation 补齐

状态：Done

## 1. 概述

### 1.1 目标

- 落地零额外系统 C 依赖的 Linux X11 原生 `HostScreenPlatform` 后端（复用 `x11rb 0.13`）。
- 补齐 Linux 非 X11（Wayland / 无头）向后兼容能力上报 `supported: false` 及前端设置页明确提示。
- 使用现有 `windows 0.61` 原生 COM 绑定落地 Windows `IUIAutomation` 后台无障碍，完整支持坐标与 `HostScreenAxTarget` 选择器。
- 修复 Windows 高分屏 `scale_factor` 与控屏浮窗物理/逻辑坐标错位问题，并补全 Windows `drive_key` 标点键与 `VkKeyScanW` 快捷键支持。

### 1.2 覆盖需求

- `requirements.md` 需求 1（Linux X11 原生本机控屏闭环）
- `requirements.md` 需求 2（Linux 非 X11 诚实降级上报与 UI 提示）
- `requirements.md` 需求 3（Windows 原生 UI Automation 后台无障碍闭环）
- `requirements.md` 需求 4（Windows HiDPI 浮窗坐标修复与全量标点快捷键支持）

### 1.3 技术约束

- 共享契约：`crates/botseat-core` 零网络/零 DB/零平台 API，保持 JSON 序列化向后兼容。
- 桌面宿主：`apps/desktop/src-tauri`（Tauri v2，Rust edition 2024）。
  - Linux 依赖：`x11rb = { version = "0.13", features = ["randr", "xtest", "xinput"] }`（与 `Cargo.lock` 中 `0.13.2` 完全一致，无需 `libxcb-dev`/`libx11-dev`）。
  - Windows 依赖：在既有 `windows = "0.61"` 上追加 `Win32_UI_Accessibility`、`Win32_System_Variant`、`Win32_UI_HiDpi`。
- 桌面前端：React + TypeScript（`apps/desktop/src`），保持 `window.rs` IPC 窗口隔离边界不变。

## 2. 架构

### 2.1 系统结构

```text
HostScreen (Server -> Outbound Relay -> HostBridgeWorker -> ScreenController)
                                                                │
                                                  DesktopHostScreenPlatform
                                                   ├── host_screen/macos.rs   (既有)
                                                   ├── host_screen/windows.rs (升级: UIA + HiDPI + OEM VK)
                                                   ├── host_screen/linux.rs   (新建: x11rb XRandR/GetImage/XTest/XInput2/EWMH)
                                                   └── host_screen/overlay.rs (升级: 物理/逻辑坐标按平台精确落位)
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core/src/host_bridge/machine_identity.rs` | `HostScreenCapability` 增加向后兼容 `supported: Option<bool>`（缺省视为 `true`）并更新 `effective_status()` | 能力 JSON / 结构体 | `"unavailable" \| "off" \| "needs_permission" \| "ready"` |
| `apps/desktop/src-tauri/src/host_screen/linux.rs` | X11 会话探测、XRandR 显示枚举、`GetImage` 抓屏、EWMH 窗口/应用管理、XTest 注入、XInput2 非注入监听 | `HostScreenPlatform` 调用 | `RawRgbaFrame`、`DisplayInfo`、`UserInputEvent` 等 |
| `apps/desktop/src-tauri/src/host_screen/windows.rs` | COM `IUIAutomation` 元素检索/模式调用/密码屏蔽、`GetDpiForMonitor` 缩放、OEM/`VkKeyScanW` 快捷键 | `HostScreenPlatform` 调用 | `TargetInspection`、`AxListItem`、`DisplayInfo` 等 |
| `apps/desktop/src-tauri/src/host_screen/{mod.rs,overlay.rs}` | 暴露 `is_screen_supported_sync()`，按目标显示器物理/逻辑坐标准确摆放控屏边框与顶部状态胶囊 | `ScreenSessionState` + `display_id` | 精准对齐的防截屏浮窗 |
| `apps/desktop/src-tauri/src/host_bridge/mod.rs` & 前端设置页 | 上报 `screenSupported` / `supported`，非支持会话禁用开关并展示说明 | 宿主状态与用户开关操作 | `DesktopHostBridgeStatusView` |

### 2.3 关键流程

#### 2.3.1 Linux X11 会话探测与合成输入防自触发

1. `is_screen_supported()` 检查环境变量：若 `XDG_SESSION_TYPE`（忽略大小写）等于 `"wayland"`，或 `XDG_SESSION_TYPE` 为空但 `WAYLAND_DISPLAY` 非空，直接返回 `false`；否则要求 `DISPLAY` 非空、`x11rb::connect(None)` 成功且 `xtest::get_version` 可用。
2. `SyntheticInputFilter` 维护有界合成事件预期队列（记录待回声的 `keycode`、`button` 与目标光标坐标 `(x, y)`，带 `300 ms` TTL）。
3. 每次 `drive_*` 调用前向队列登记预期合成事件，执行 `xtest::fake_input` 后调用 `conn.sync()` 确保 X Server 完成分发。
4. `install_input_monitor` 在独立线程持有专属 X11 连接并注册 XInput2 `RAW_KEY_PRESS | RAW_BUTTON_PRESS | RAW_MOTION`（`AllMasterDevices`），使用 `libc::poll` 同时监听 X11 fd 与 `pipe` 停止信号；收到事件先查 `SyntheticInputFilter`，未命中则转发为真实 `UserInputEvent`。

#### 2.3.2 Windows COM `IUIAutomation` 控件解析与操作

1. 每个阻塞工作线程入口创建 `ComGuard`：调用 `CoInitializeEx(None, COINIT_MULTITHREADED)`，仅在返回 `S_OK` 或 `S_FALSE` 时于 `Drop` 调用 `CoUninitialize()`；返回 `RPC_E_CHANGED_MODE` 时安全复用当前线程套间不报错。
2. 通过 `CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)` 获取 `IUIAutomation`。
3. 控件定位优先级：
   - 若提供 `global_pos`，调用 `ElementFromPoint(POINT { x, y })`；
   - 否则若提供 `HostScreenAxTarget`，先通过 `pid` / `app` 解析目标顶层 `HWND`（未指定时回退 `GetForegroundWindow()`），从 `ElementFromHandle(hwnd)` 使用 `ControlViewWalker` 进行有界广度优先遍历（最大深度 8、最多访问 600 节点），按 `idx`（交互控件序号）或 `role`/`title`/`identifier` 匹配元素。
4. 读取 `CurrentIsPassword()`：为 `true` 时立即强制 `secure = true`，清空 `title`/`description`/`identifier`，且永不调用 `ValuePattern::CurrentValue`。
5. 执行动作：
   - `ax_press`：`InvokePattern` -> `TogglePattern` -> `SelectionItemPattern` -> `ExpandCollapsePattern`；全部不支持则返回 `ax_unsupported`。
   - `ax_focus`：`element.SetFocus()`。
   - `ax_insert_text`：`ValuePattern::SetValue`（非替换且非密码框时先读 `CurrentValue` 拼接）；若不支持 `ValuePattern`，仅当 `CurrentNativeWindowHandle` 指向传统 Win32 `EDIT`/`RichEdit` 时回退 `WM_SETTEXT`/`EM_REPLACESEL`，否则返回 `ax_unsupported`。

#### 2.3.3 Windows HiDPI 浮窗落位

1. `windows.rs::list_displays()` 通过 `GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)` 计算真实 `scale_factor`（回退 `1.0`）。
2. `DisplayRect` 增加逻辑/物理区分（或扩展 `OverlayDisplayRect { x, y, width, height, physical: bool }`）：
   - macOS：`CGDisplayBounds` 返回逻辑点，`physical = false`，沿用 `LogicalPosition`/`LogicalSize`；
   - Windows 与 Linux X11：系统显示器几何为物理像素，`physical = true`，边框使用 `PhysicalPosition`/`PhysicalSize` 严丝合缝覆盖整块目标显示器，状态胶囊宽/高按 `scale_factor` 换算后居中于目标显示器顶部。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `HostScreenCapability`（`botseat-core`）：新增 `supported: Option<bool>`（serde 缺省视为 `true`）。
- `apps/desktop/src-tauri/src/host_screen/linux.rs`：纯 Rust X11 平台实现。
- `apps/desktop/src-tauri/src/host_screen/windows.rs`：COM UIA + HiDPI + OEM/`VkKeyScanW` 平台实现。
- `apps/desktop/src-tauri/src/host_screen/{mod.rs,overlay.rs}`：支持态查询与物理/逻辑双模式浮窗布局。

### 3.2 数据结构

覆盖需求：2、4

#### 3.2.1 `HostScreenCapability`（向后兼容扩展）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `supported` | `Option<bool>` | 否（缺省视为 `true`） | 当前宿主平台与会话是否支持本机控屏 | `Some(false)` 时 `effective_status()` 恒为 `"unavailable"` |
| `enabled` | `bool` | 否（默认 `false`） | 用户开关状态 | `supported == false` 时强制 `false` |
| `permissions` | `HostScreenPermissions` | 否 | 权限快照 | 既有结构 |
| `routes_ready` | `Option<bool>` | 否 | `/v1/screen/*` 就绪标记 | 既有结构 |

#### 3.2.2 `DesktopHostBridgeStatusView`（前端状态扩展）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `screenSupported` | `bool` | 是 | 当前桌面会话是否支持本机控屏 | Linux Wayland / 无 X11 为 `false`，其余为 `true` |

### 3.3 接口契约

覆盖需求：1、2、3、4

#### 3.3.1 `HostScreenPlatform`（既有 Trait，零签名破坏）

- 类型：Rust async Trait（`crates/botseat-host-bridge/src/screen/platform.rs`）
- 契约保持完全不变，Linux 与 Windows 均无缝接入 `DesktopHostScreenPlatform`。

#### 3.3.2 `host_screen_set_enabled` Tauri Command

- 路径：`host_screen_set_enabled(enabled: bool)`
- 校验：当 `enabled == true` 且 `!DesktopHostScreenPlatform::is_screen_supported_sync()` 时返回 `DesktopError::invalid_input(...)`，并维持 `screen_enabled = false`。

## 4. 数据与状态模型

### 4.1 状态流转（`HostScreenCapability::effective_status`）

| 条件 | 输出状态 | 机器人侧行为 |
| --- | --- | --- |
| `supported == false` | `"unavailable"` | 不暴露 `HostScreen` 工具，不误报权限缺失 |
| `supported == true && !enabled` | `"off"` | 不暴露 `HostScreen` 工具 |
| `supported == true && enabled && !permissions.screen_recording` | `"needs_permission"` | 引导用户授权（macOS TCC） |
| `supported == true && enabled && permissions.screen_recording` | `"ready"` | 正常执行 `HostScreen` |

## 5. 错误处理

### 5.1 错误类型

- `screen_unsupported`：Linux 非 X11（Wayland/无头）或缺少 `XTEST` 扩展。
- `ax_unsupported`：Linux X11 控件级后台无障碍（`ax_press`/`ax_focus`/`ax_insert_text`）或 Windows UIA 目标控件不支持对应 Pattern。
- `ax_target_not_found`：Windows UIA 在指定坐标或 `HostScreenAxTarget` 下未找到匹配元素。
- `input_monitor_unavailable`：XInput2 扩展不可用或监听线程启动失败，拒绝进入 Drive 模式。

### 5.2 处理策略

1. 绝不将 Background 无障碍失败静默降级为 Drive 键鼠注入。
2. 密码框严格 Fail-Closed：任何 `CurrentIsPassword == true` 或 `ES_PASSWORD` 均不读取其文本值。
3. COM 初始化与 X11 I/O 失败均转换为结构化 `CoreError`，不 panic。

## 6. 正确性属性

### 6.1 属性 1：向后兼容性

*对于任何* 未包含 `supported` 字段的旧版 `HostScreenCapability` JSON，反序列化结果必然满足 `supported == true`，既有 `ready`/`needs_permission`/`off` 判定完全不变。

**验证需求：** 需求 2

### 6.2 属性 2：密码框零泄露

*对于任何* Windows UIA `CurrentIsPassword == true` 或 Win32 `ES_PASSWORD` 元素，`inspect_target` 与 `list_ax_items` 返回结构必然满足 `secure == true && title.is_none() && identifier.is_none()`。

**验证需求：** 需求 3

### 6.3 属性 3：XTest 合成输入零误接管

*对于任何* 由 `linux::drive_*` 发出的 XTest 指针/按键事件，XInput2 监听线程在合成过滤生效期间不得将其误报为 `UserInputEvent`，而同期外部真实按键（含 `Esc×2`）仍可被实时捕获。

**验证需求：** 需求 1

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`HostScreenCapability` 反序列化默认值与 `supported = false -> "unavailable"` 断言。
- `apps/desktop/src-tauri`：
  - Linux：X11 Visual RGB 掩码解码、合成事件过滤器匹配与过期、Keysym 映射、session 探测（Wayland vs X11）单元测试；以及在真实 Xvfb 下的实机集成测试。
  - Windows：OEM 标点键映射与 `VkKeyScanW` 辅助测试、物理/逻辑坐标换算测试、真实 UIA `list_ax_items`/`inspect_target`/`ax_press`/`ax_insert_text`/HiDPI/标点键实机测试。
- `apps/desktop`（Vitest）：`CloudComputersSection` 在 `screenSupported: false` 下禁用开关并展示不可用提示的测试。

### 7.2 实机集成验证

- 远端 Linux 调试机（`10.255.0.45`）：在隔离目录（`~/botseat-e2e-x11`）编译 `apps/desktop/src-tauri` 并启动一次性 `Xvfb` 执行真实 X11 抓屏、RandR 显示枚举、EWMH 窗口枚举与 `focus_app`、XTest 移动/点击/输入与 XInput2 过滤验证。
- 远端 Windows 11 调试机（`10.255.0.85`）：在隔离临时目录编译 `apps/desktop/src-tauri`，验证 `IUIAutomation` COM 初始化、真实控件枚举与按 `HostScreenAxTarget` 定位/操作、`GetDpiForMonitor` 缩放读取与标点快捷键注入。

### 7.3 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2.3.1、§3.1 | Linux 单测 + 远端 `10.255.0.45` Xvfb 实测 |
| 需求 2 | §3.2、§4.1 | `botseat-core` 单测 + `apps/desktop` Vitest |
| 需求 3 | §2.3.2、§6.2 | 远端 `10.255.0.85` Windows 11 UIA 实测 |
| 需求 4 | §2.3.3、§3.1 | `overlay.rs` 单测 + 远端 `10.255.0.85` HiDPI/快捷键实测 |

## 8. 风险与待确认项

### 8.1 风险

- Linux 无头容器/远端机可能未预装 `Xvfb` 或 Tauri Linux GTK/WebKit 系统开发库：若 `10.255.0.45` 宿主机缺少系统依赖，可使用独立临时 Docker 容器安装必要构建依赖进行编译与 Xvfb 实测，严禁污染宿主机或无关项目目录。
- Windows OpenSSH Session 0 无交互式桌面：若无法直接在 Session 0 创建交互式 UIA 窗口，可通过计划任务或交互式会话验证（或如实记录 Session 0 与交互会话的验证边界）。
