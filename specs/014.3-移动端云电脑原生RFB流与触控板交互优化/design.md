# 设计文档 - 移动端云电脑原生 RFB 流与触控板交互优化

状态：Draft

## 1. 概述

### 1.1 目标

- 在 `crates/botseat-mobile-ffi` 中构建轻量、零额外重型依赖、完全符合 `botseat-core::rfb` 代理白名单的 **原生 RFB 3.8 over WebSocket** 客户端引擎。
- 在 Flutter 侧以 `ui.decodeImageFromPixels` + `RawImage` 渲染原生实时画面，并在无法建立 VNC 流时自动平滑回退到 `/screen/frame` PNG 轮询。
- 构建高内聚、可单元测试的 **视口缩放/平移/边缘跟随控制器**、**RustDesk / Vento 式触控板 + 直触双模式手势引擎**、**ToDesk 风格可视化虚拟鼠标按键浮层**、**磁吸贴边悬浮控制胶囊**与**粘滞修饰键快捷条**。
- 在默认保留顶部标题栏（`ShellPage`）的基础上，实现安全可靠的「全屏 / 横屏」沉浸切换与方向/系统栏自动回收。

### 1.2 覆盖需求

- `requirements.md` 需求 1：原生 Rust RFB 3.8 实时视频流与无感降级
- `requirements.md` 需求 2：视口缩放、平移、画布锁定与全屏横屏切换
- `requirements.md` 需求 3：RustDesk / Vento 式高精度触控板与直触双模式
- `requirements.md` 需求 4：ToDesk 风格可视化虚拟鼠标按键浮层
- `requirements.md` 需求 5：贴边悬浮控制胶囊、快捷按键栏与中英文混合输入
- `requirements.md` 需求 6：租约治理、企业策略与多形态兼容

### 1.3 技术约束

- **Rust FFI 层**：`crates/botseat-mobile-ffi`（Rust 2024，`flutter_rust_bridge = 2.13.0`，`tokio`，`tokio-tungstenite`，`bytes`，新增复用 workspace 已有 `flate2`）。严禁引入不满足 `deny.toml` 宽松开源许可的依赖。
- **服务端既有契约（不修改）**：
  - 票据签发：`POST /api/v0/bots/{bot_id}/screen/vnc-ticket`，返回 `{ path, protocols: ["botseat-vnc", "ticket.<43-char>"], password, expiresInMs }`。
  - WebSocket 升级：`GET /api/v0/bots/{bot_id}/screen/vnc`，携带 `Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`，不携带 `Origin`（与 `POST /vnc-ticket` 均无 `Origin` 一致，通过 `normalize_vnc_origin(None)` 校验）。
  - RFB 3.8 客户端消息白名单（`crates/botseat-core/src/rfb.rs`）：仅允许发送版本头 `RFB 003.008\n`、安全类型 `1`/`2`、16 字节 DES 响应、1 字节 `ClientInit` 及就绪态消息类型 `0`（`SetPixelFormat`）、`2`（`SetEncodings`）、`3`（`FramebufferUpdateRequest`）、`4`（`KeyEvent`）、`5`（`PointerEvent`）、`6`（`ClientCutText`）。严禁发送未在白名单内的扩展消息类型，单帧严禁超过 `1 MiB`。
  - 接管与兜底通道：`POST /screen/takeover`、`POST /screen/actions`、`POST /screen/clipboard`、`GET /screen/frame`。
- **Flutter UI 层**：`apps/mobile`（Flutter >= 3.27，iOS 26 Liquid Glass 设计体系，复用 `BotSeatTheme`、`GlassPressable`、`ShellPage`、`playHaptic`、`SystemChrome`）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph Flutter["Flutter 移动端 (apps/mobile)"]
        UI["BotComputerViewerScreen\n(顶部标题栏 / 全屏横屏切换)"]
        Canvas["VncViewportCanvas\n(RawImage + 虚拟光标 + 矩阵缩放/平移)"]
        Gesture["VncGestureEngine\n(触控板模式 / 直触模式 / 双指缩放平移)"]
        MousePad["VirtualMousePadOverlay\n(ToDesk 风格 L/R/Drag/Scroll 浮层)"]
        Dock["FloatingControlCapsule & ShortcutKeyBar\n(贴边悬浮胶囊 / 粘滞修饰键 / 剪贴板)"]
        Ctrl["VncSessionController\n(连接状态机 / 重连退避 / PNG 降级)"]
    end

    subgraph RustFFI["Rust Core FFI (crates/botseat-mobile-ffi)"]
        API["api.rs\n(vnc_connect / vnc_send_pointer /\nvnc_send_key / vnc_disconnect)"]
        Engine["vnc/session.rs\n(Tokio WS + 重连隔离 + 帧率节流)"]
        Rfb["vnc/rfb_client.rs\n(RFB 3.8 握手 / DES / ZRLE/Zlib/CopyRect/Raw 解码)"]
    end

    subgraph Server["BotSeat Server (既有，无协议改动)"]
        Ticket["POST /screen/vnc-ticket"]
        Proxy["GET /screen/vnc\n(ScreenVncProxy + RfbClientMessages)"]
        Rest["POST /screen/takeover & actions & clipboard\nGET /screen/frame"]
    end

    UI --> Canvas
    UI --> MousePad
    UI --> Dock
    Gesture --> Canvas
    Gesture --> Ctrl
    MousePad --> Ctrl
    Dock --> Ctrl
    Ctrl --> API
    Ctrl --> Rest
    API --> Engine
    Engine --> Rfb
    Engine <-->|WS Binary RFB 3.8| Proxy
    Ctrl -->|签发一次性票据| Ticket
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-mobile-ffi/src/vnc/des.rs` | 纯 Rust 实现标准 VNC Auth 位反转 56-bit DES 加密（16 字节质询响应，约 120 行，零外部旧 crate 依赖） | `password: &str`, `challenge: [u8; 16]` | `[u8; 16]` 响应密文 |
| `crates/botseat-mobile-ffi/src/vnc/decoder.rs` | RFB 3.8 帧缓冲维护与编码解码器（`Raw(0)`、`CopyRect(1)`、`Zlib(6)`、`ZRLE(16)`、`DesktopSize(-223)`），输出标准 `RGBA8888` 像素缓冲 | RFB `FramebufferUpdate` 字节流 | 更新后的完整 RGBA 缓冲 + 脏矩形元信息 |
| `crates/botseat-mobile-ffi/src/vnc/session.rs` | 管理单会话 WebSocket 连接、RFB 握手、持续 `FramebufferUpdateRequest` 循环、帧率节流（≤30fps 合并）、输入队列（`PointerEvent` / `KeyEvent` / `ClientCutText`）及安全退出 | 会话配置（URL、protocols、password）、控制指令 | `StreamSink<VncStreamEvent>`（状态事件、RGBA 帧、远端剪贴板） |
| `crates/botseat-mobile-ffi/src/vnc/mod.rs` | 全局会话表（`session_id -> VncSessionHandle`），支持安全替换/断开、与 `MobileCoreRuntime` 协同组装 WSS URL 与 TLS 配置 | FFI 调用参数 | `session_id` / `Result<(), MobileError>` |
| `apps/mobile/lib/features/computer/vnc_viewport_controller.dart` | 纯 Dart 视口变换数学控制器：管理 `scale (1.0–4.0)`、`panOffset`、`locked`、坐标互转（屏幕点 ↔ 远端像素）与 Pan-and-Scan 边缘跟随算法 | 视口尺寸、远端尺寸、缩放/平移/指针输入 | `Matrix4` 变换矩阵、映射坐标 |
| `apps/mobile/lib/features/computer/vnc_gesture_engine.dart` | RustDesk/Vento 风格手势与指针控制器：管理触控板自适应速度曲线、轻量防遮挡偏移、双击按住拖拽、双指右键/滚轮、直触模式长按右键、指针事件 16ms 节流合并 | 原始多指 `PointerEvent`、当前模式与锁状态 | 本地光标坐标、节流后的 RFB 鼠标动作 |
| `apps/mobile/lib/features/computer/virtual_mouse_pad.dart` | ToDesk 风格可视化虚拟鼠标按键浮层组件：可拖动位置约束、左键（单/双/长按）、右键、拖拽锁开关、滚轮滑动区 | 指针状态回调、安全区尺寸 | 鼠标按键/滚轮/拖拽锁指令 |
| `apps/mobile/lib/features/computer/vnc_overlay_controls.dart` | 磁吸贴边悬浮控制胶囊 + 键盘上方快捷按键栏（粘滞修饰键 `Ctrl/Alt/Shift/Super`、功能键、一键宏、中英文混合输入条与剪贴板按钮） | 会话状态、接管状态、修饰键状态 | RFB `KeyEvent` / `/screen/actions` / 视图切换命令 |
| `apps/mobile/lib/features/computer/vnc_session_controller.dart` | Flutter 端会话编排器：签发一次性票据、调用 Rust FFI 建连、维护 `ui.Image` 生命周期（及时 `dispose` 旧帧防显存泄漏）、指数退避重连、接管切换重连、异常自动降级至 PNG 轮询 | `botId`、`LiveBackendService`、接管态 | `ChangeNotifier`（最新 `ui.Image`、连接状态、分辨率、错误信息） |
| `apps/mobile/lib/features/bot_details/bot_computer_viewer_screen.dart` | 主页面入口：默认保留 `ShellPage` 顶部标题栏 + 状态栏 + 画布，支持一键切换沉浸式全屏横屏，并装配上述全部组件与企业策略门控 | `botId`、`AppController` | 完整云电脑观察与接管 UI |

### 2.3 关键流程

#### 2.3.1 原生 RFB 建连、帧解码与平滑渲染流程

1. `BotComputerViewerScreen` 初始化后校验企业策略（`allowComputerView && allowComputerVnc`），通过 `VncSessionController` 调用 `POST /api/v0/bots/{id}/screen/vnc-ticket`（只读态不传 `controlId`，接管态传 `controlId + generation`）。
2. 将服务端返回的 `path`、`protocols`、`password` 及当前空间 `baseUrl` 传入 Rust FFI `vnc_start_session(req, sink)`（不记任何明文密码/票据到日志）。
3. Rust 端用 `tokio-tungstenite` 发起 WebSocket 握手，显式设置 `Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`（复用 workspace `rustls` TLS 配置，支持 HTTPS `wss://` 与本地 `ws://`）。
4. 连接成功后执行 RFB 3.8 握手：
   - 校验服务端 `RFB 003.008\n` 并回发 `RFB 003.008\n`；
   - 读取安全类型列表：优先选择 `2`（VNC Authentication），无密码时选择 `1`（None）；若为 `2`，读取 16 字节质询并以 VNC 位反转 DES 加密回复 16 字节，校验 `SecurityResult == 0`；
   - 发送 `ClientInit(shared = 1)`，读取 `ServerInit(width, height, pixel_format, name)` 并立即向 Flutter 发送 `VncStreamEvent::Connected { width, height }`；
   - 发送 `SetPixelFormat` 固定协商 **32bpp, depth 24, little-endian, true-color, R-shift 0 / G-shift 8 / B-shift 16**（即直接输出 Flutter 原生 `RGBA8888`，省去 CPU 像素重排）；
   - 发送 `SetEncodings` 按优先级声明：`[ZRLE(16), Zlib(6), CopyRect(1), Raw(0), DesktopSize(-223)]`。
5. 进入全双工循环：
   - 首先发送一次全量 `FramebufferUpdateRequest(incremental=0)`，此后每完成一次更新立即请求 `FramebufferUpdateRequest(incremental=1)`；
   - 解码每个矩形写入 Rust 侧共享 `Vec<u8>`（`width * height * 4`，Alpha 通道统一置 `255`）；
   - **帧率节流与合并**：记录上次推送时间，若距离上次向 Flutter 推送帧不足 `33ms`（`~30fps`）则继续合并后续脏矩形，到期或无更多可读数据时推送一帧完整 `RGBA8888`（或当分辨率变更时附带新 `width/height`）；
   - Flutter 收到字节后通过 `ui.decodeImageFromPixels(..., PixelFormat.rgba8888)` 生成 `ui.Image`，替换展示后立即 `oldImage.dispose()` 释放显存。

#### 2.3.2 接管切换与无黑屏会话升级

1. 用户点击「接管控制」调用 `POST /screen/takeover(active: true)` 获得 `(controlId, generation)`。
2. `VncSessionController` 保留当前最后一帧 `ui.Image` 在屏幕上继续显示，在后台断开旧的只读 VNC 会话并用 `(controlId, generation)` 申请新的可写票据建立新会话。
3. 新会话首帧到达后无缝替换画布；此时触控板模式自动生效，虚拟光标初始化于当前可视区域中心。
4. 点击「归还控制」或发生 `409` 抢占时：先立刻向 Rust 发送释放全部按下键鼠指令（防卡键），清空本地拖拽锁与粘滞修饰键，释放租约后切回只读 VNC 会话。

#### 2.3.3 触控板手势、ToDesk 虚拟鼠标与防冲突协调

1. **输入层分层原则**：
   - 画布主体由自定义 `Listener` + 多指追踪器处理，避免 Flutter 内置 `GestureDetector` 多手势竞争延迟；
   - ToDesk 虚拟鼠标浮层、贴边悬浮胶囊、快捷键栏作为 `Stack` 上层独立 Widget，命中它们区域内的触控事件由控件自身消费，**不穿透**到底层画布。
2. **多指识别状态机（触控板模式）**：
   - **1 指**：
     - 移动距离 `< 6dp` 且抬起时间 `< 260ms`：判定为轻点；若短时间内无第二下则为左键单击；若 `260ms` 内再次按下并拖动，进入「双击按住拖拽」态（下发左键按下，随移动持续发带左键掩码的 `PointerEvent`，抬起释放左键）。
     - 移动距离 `>= 6dp`：进入相对光标移动态，按 Vento 风格自适应速度曲线计算 `dx, dy`：
       - 低速（`< 4dp/frame`）：增益 `0.75x`（像素级微调）；
       - 中速（`4–18dp/frame`）：平滑线性过渡至 `1.45x`；
       - 高速（`> 18dp/frame`）：最高 `2.4x`（快速跨屏），支持后续灵敏度微调参数。
     - 当 `scale > 1.0` 且未锁定画布，且新虚拟光标靠近可视区边界 `<= 28dp` 时，按超界矢量平滑推动 `panOffset` 实现 **Pan-and-Scan 边缘跟随**。
   - **2 指**：
     - 双指距离变化比例超过阈值（`|scaleDelta - 1| > 0.04`）且未锁定画布：进入「双指缩放 + 视口平移」态；
     - 双指几乎无位移且 `< 260ms` 同时抬起：判定为「双指轻点 = 右键单击」；
     - 双指同向滑动（距离变化小，重心移动 `>= 10dp`）：进入「双指滚轮」态（按步长触发 RFB wheel up/down/left/right；若画布已放大且用户开启「双指优先平移画布」或处于缩放态，则优先平移视口，滚轮也可通过 ToDesk 浮层滚轮条随时稳定触发）。
3. **ToDesk 风格虚拟鼠标浮层交互**：
   - 与画布共享同一份 `cursorX / cursorY` 和 `buttonMask` 状态源：
     - 按下 **L（左键）**：立即发送 `buttonMask |= 0x01`，抬起发送 `buttonMask &= ~0x01`；
     - 点击 **R（右键）**：发送 `buttonMask |= 0x04` 后立即 `buttonMask &= ~0x04`；
     - 切换 **拖拽锁（Drag）**：开启时置 `dragLocked = true` 并发送 `buttonMask |= 0x01`，用户在画布单指滑动即持续携带 `0x01` 移动光标完成框选/拖窗；再次点击 Drag 或点击 L 时自动解锁并发送 `buttonMask &= ~0x01`；
     - 滑动 **Scroll Strip**：每累积滑动 `18dp` 发送一次瞬时滚轮点击（上 `0x08` / 下 `0x10`），附带轻微刻度触觉反馈。
4. **指针发送节流**：
   - 纯移动事件（`buttonMask` 未变化）在 Dart 侧做 `16ms`（~60Hz）合并，仅发送最新坐标；
   - 按键变化（按下/抬起/滚轮）**零延迟立即发送**，保证点击与拖拽响应干脆。

#### 2.3.4 全屏横屏与顶部标题栏生命周期

1. 页面默认以 `ShellPage` 展示，保留顶部标题栏（`$botName · 云电脑`），标题栏右侧放置「全屏 / 横屏」图标按钮（`ValueKey('computer-viewer-fullscreen-btn')`）。
2. 点击「全屏 / 横屏」后：
   - 调用 `SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky)`；
   - 手机形态（窄屏）同步调用 `SystemChrome.setPreferredOrientations([DeviceOrientation.landscapeLeft, DeviceOrientation.landscapeRight])`；iPad/宽屏直接进入全屏而不强锁方向；
   - 视图切换为全屏黑色沉浸画布 + 贴边悬浮胶囊（内置「退出全屏」入口）+ 可选虚拟鼠标浮层 + 按需弹出的底部快捷键条。
3. 退出全屏或页面 `dispose()` 时，务必调用 `SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge)` 并恢复 `SystemChrome.setPreferredOrientations([])`（交还系统默认旋转策略），确保不影响应用内其他页面。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6

- `crates/botseat-mobile-ffi/src/vnc/des.rs`：纯 Rust VNC DES 质询加密。
- `crates/botseat-mobile-ffi/src/vnc/decoder.rs`：RFB 3.8 `RGBA8888` 帧解码器（`Raw` / `CopyRect` / `Zlib` / `ZRLE` / `DesktopSize`）。
- `crates/botseat-mobile-ffi/src/vnc/session.rs` & `mod.rs`：Tokio 异步 VNC 会话管理器与 `StreamSink` 事件发射器。
- `apps/mobile/lib/features/computer/vnc_viewport_controller.dart`：视口缩放、平移、锁定、坐标变换与 Pan-and-Scan 控制器。
- `apps/mobile/lib/features/computer/vnc_gesture_engine.dart`：双模式多指手势识别与 Vento 速度曲线控制器。
- `apps/mobile/lib/features/computer/virtual_mouse_pad.dart`：ToDesk 风格可拖动可视化虚拟鼠标按键浮层。
- `apps/mobile/lib/features/computer/vnc_overlay_controls.dart`：磁吸贴边悬浮控制胶囊、快捷按键条、粘滞修饰键与中英文混合输入条。
- `apps/mobile/lib/features/computer/vnc_session_controller.dart`：Flutter 会话与帧图像生命周期管理、自动重连与 PNG 轮询降级。
- `apps/mobile/lib/features/bot_details/bot_computer_viewer_screen.dart`：主页面重构与全屏横屏切换集成。

### 3.2 数据结构

覆盖需求：1、3、5

#### 3.2.1 Rust FFI 请求结构 `VncConnectRequest`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `ws_url` | `String` | 是 | 完整 `ws://` 或 `wss://` 路径（不含凭据） | 必须为合法 URL |
| `protocols` | `Vec<String>` | 是 | `Sec-WebSocket-Protocol` 子协议列表（`botseat-vnc`, `ticket.<token>`） | 非空 |
| `password` | `String` | 否 | 一次性 VNC 密码（仅内存内做 DES 质询，严禁日志打印） | 允许空串（兼容 SecurityType 1） |
| `max_fps` | `u8` | 否 | 帧推送上限，默认 `30` | `5..=60` |

#### 3.2.2 Rust FFI 流事件枚举 `VncStreamEvent`

| 变体 | 字段 | 说明 |
| --- | --- | --- |
| `Connected` | `width: u16`, `height: u16`, `desktop_name: String` | RFB 3.8 握手完成，返回初始桌面尺寸 |
| `Frame` | `width: u16`, `height: u16`, `rgba_bytes: Vec<u8>` | 节流合并后的最新完整 `RGBA8888` 帧（长度恒等于 `width * height * 4`） |
| `DesktopResized` | `width: u16`, `height: u16` | 收到 `DesktopSize(-223)` 伪编码，通知 Flutter 刷新宽高比与光标边界 |
| `ServerClipboard` | `text: String` | 收到 `ServerCutText(3)` 远端剪贴板文本 |
| `Disconnected` | `code: Option<u16>`, `reason: String`, `recoverable: bool` | 会话断开通知，供 Flutter 决定指数退避重连或直接降级 |

#### 3.2.3 Flutter 交互配置与状态 `VncInteractionMode` / `StickyModifiersState`

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `mode` | `enum { trackpad, directTouch }` | 默认接管后为 `trackpad` |
| `virtualMousePadVisible` | `bool` | ToDesk 风格虚拟鼠标浮层显隐开关 |
| `dragLocked` | `bool` | 拖拽锁是否处于按下态 |
| `canvasLocked` | `bool` | 视口缩放/平移锁定开关 |
| `fullscreenLandscape` | `bool` | 是否处于沉浸式全屏横屏 |
| `modifiers` | `Map<VncModifierKey, ModifierLatchState>` | `off / armed (单次粘滞) / locked (双击锁定)` |

### 3.3 接口契约

覆盖需求：1、3、4、5

#### 3.3.1 `vnc_connect_session`

- 类型：FRB v2 异步流函数（`crates/botseat-mobile-ffi/src/api.rs`）
- 签名：`pub async fn vnc_connect_session(session_id: String, req: VncConnectRequest, sink: StreamSink<VncStreamEvent>) -> Result<(), MobileError>`
- 输入：客户端生成的唯一 `session_id`、连接参数与事件流接收端。
- 输出：建立连接并在任务内持续向 `sink` 推送 `VncStreamEvent`，直至断开或被 `vnc_disconnect_session` 取消。
- 校验：校验 `ws_url` 协议必须为 `ws`/`wss`；若存在同 `session_id` 旧连接先取消再建新连接。
- 错误：握手失败/网络异常通过 `VncStreamEvent::Disconnected` 或 `MobileError` 上报，且不泄漏 `password` 与 `ticket`。

#### 3.3.2 `vnc_send_pointer`

- 类型：FRB v2 同步/轻量异步函数
- 签名：`pub fn vnc_send_pointer(session_id: String, x: u16, y: u16, button_mask: u8) -> Result<(), MobileError>`
- 输入：远端桌面坐标 `(x, y)` 与标准 RFB 按钮掩码（bit0 左键、bit1 中键、bit2 右键、bit3 滚轮上、bit4 滚轮下、bit5 滚轮左、bit6 滚轮右）。
- 行为：写入有界非阻塞通道，由会话写任务编码为 6 字节 RFB `PointerEvent (type=5)` 发送。

#### 3.3.3 `vnc_send_key`

- 类型：FRB v2 同步/轻量异步函数
- 签名：`pub fn vnc_send_key(session_id: String, keysym: u32, down: bool) -> Result<(), MobileError>`
- 行为：编码为 8 字节 RFB `KeyEvent (type=4)` 写入会话写任务。

#### 3.3.4 `vnc_send_clipboard` & `vnc_disconnect_session`

- `pub fn vnc_send_clipboard(session_id: String, text: String) -> Result<(), MobileError>`：编码为 RFB `ClientCutText (type=6)`（长度限制 `<= 512 KiB` 以远低于服务端 1 MiB 上限）。
- `pub fn vnc_disconnect_session(session_id: String) -> Result<(), MobileError>`：触发会话 `CancellationToken`，优雅关闭 WebSocket 并回收内存缓冲。

## 4. 数据与状态模型

### 4.1 数据关系

- 一个 `BotComputerViewerScreen` 对应唯一一个 `VncSessionController`、一个 `VncViewportController` 和一个 `VncGestureEngine`。
- 远端桌面坐标系为 `[0, remoteWidth - 1] × [0, remoteHeight - 1]`，为全局唯一坐标事实源；本地 `VncViewportController` 仅维护 `(scale, panOffset)` 负责屏幕坐标 ↔ 远端坐标的双向映射。
- `BotCloudComputerPreview`（机器人详情页内嵌小卡片）保持独立的轻量 PNG 轮询，不与 `VncSessionController` 共享 WebSocket，避免消耗并发 viewer 槽位。

### 4.2 状态流转

| 会话状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `idle` | 初始态或演示模式 | 页面初始化 / 非 live 模式 | 触发连接 |
| `connecting` | 申请票据并执行 WS + RFB 握手 | 页面进入前台 / 重试触发 | 收到 `Connected` -> `streaming`；不可恢复错误 -> `fallbackPolling` 或 `unavailable` |
| `streaming` | 实时 RFB 帧流运行中 | 握手完成并收到首帧 | 网络断开 -> `reconnecting`；切后台/销毁 -> `paused`/`disposed`；接管切换 -> 无黑屏重建 |
| `reconnecting` | 短暂断线指数退避重连（`500ms..5s`） | `streaming` 异常断开且 `recoverable == true` | 重连成功 -> `streaming`；连续失败 3 次 -> `fallbackPolling` |
| `fallbackPolling` | 降级为 `/screen/frame` PNG 轮询 + HTTP actions | VNC 不可达或连续握手失败 | 用户手动点刷新重连 / 离开页面 |
| `unavailable` | 云电脑未配置/未分配/策略禁止 | `401/403/404/503` 或企业策略拒绝 | 用户手动重试或退出 |

## 5. 错误处理

### 5.1 错误类型

- `VncProtocolError`：服务端版本不兼容、安全类型不支持、DES 鉴权失败、非法矩形坐标或 zlib 解压失败。
- `VncTransportError`：WebSocket 建连超时（10s）、TLS 握手失败、对端关闭（WS `1003` / `1008` / `1011` / `1013`）。
- `LeaseConflictError`：接管租约被抢占（HTTP `409` / stale generation）或服务端静默丢弃输入。
- `EnterprisePolicyBlocked`：企业有效策略禁止查看或禁止接管。

### 5.2 处理策略

1. **安全不变量**：任何 `VncProtocolError` 或非法矩形尺寸（如 `x + w > fb_width`）均在 Rust 端通过边界检查安全报错并断开重连，绝不越界写缓冲或 panic。
2. **输入通道自愈**：当 `VncSessionController` 处于 `fallbackPolling` 降级模式时，左键单击、文本输入与部分快捷键自动回退走既有 `/screen/actions` HTTP 接口，保证最基础的控制能力依然可用。
3. **防卡键与方向恢复**：无论正常退出、被抢占、切后台还是异常断连，统一执行 `releaseAllPressedInputs()`（释放拖拽锁与全部粘滞修饰键）与 `restoreOrientationAndSystemUi()`。
4. **日志脱敏**：Rust tracing 日志仅记录 `session_id`、桌面宽高、编码类型与错误码，绝不输出 `password` 或 `ticket.<token>`。

## 6. 正确性属性

### 6.1 属性 1：任意缩放与平移下的坐标双射精度

*对于任何* 合法视口尺寸 `(vw, vh)`、远端分辨率 `(rw, rh)`、缩放倍率 `s ∈ [1.0, 4.0]` 及合法平移偏移 `(px, py)`，将远端像素 `(rx, ry)` 投影到屏幕坐标 `(sx, sy)` 再逆映射回远端坐标 `(rx', ry')`，必满足 `|rx' - rx| <= 1` 且 `|ry' - ry| <= 1`。

**验证需求：** 需求 2、需求 3

### 6.2 属性 2：只读模式零远端输入不变量

*对于任何* 未持有有效接管租约的只读会话，无论用户执行缩放、平移、单击、长按或旋转操作，Flutter 端均不调用 `vnc_send_pointer` / `vnc_send_key` / `sendBotScreenAction`，且不会渲染虚拟鼠标按键浮层。

**验证需求：** 需求 3、需求 6

### 6.3 属性 3：RFB 客户端消息严格白名单合规

*对于任何* `botseat-mobile-ffi` 发出的 RFB 字节序列，经过 `botseat_core::rfb::RfbClientMessages::push` 逐块解析时，均必须返回 `Ok(...)`（零未知消息类型、零越界帧长），确保绝不会触发服务端代理 `1003` Fail-Closed 断连。

**验证需求：** 需求 1

### 6.4 属性 4：按键与拖拽状态必释放不变量

*对于任何* 开启了拖拽锁或粘滞修饰键的会话，在触发「归还控制」「租约被抢占」「离开页面」任一事件后，本地所有按下态必归零，且在会话仍可写时必先下发对应的 `buttonMask = 0` 与修饰键 `down = false` 帧。

**验证需求：** 需求 4、需求 5、需求 6

## 7. 测试策略

### 7.1 单元测试

- **Rust 单元测试（`crates/botseat-mobile-ffi`）**：
  - VNC DES 质询加密标准向量测试（验证 RFB 位反转密钥逻辑）。
  - RFB 帧解码器测试：`Raw`、`CopyRect`、`Zlib`、`ZRLE`（含 Raw/Solid/Packed Palette/Plain RLE/Palette RLE 子编码）及 `DesktopSize(-223)` 动态改尺寸测试，及越界矩形安全拒绝测试。
  - **双向契约互测**：用 `botseat_core::rfb::RfbClientMessages` 解析 `botseat-mobile-ffi` 发出的所有握手与键鼠消息，验证 100% 通过服务端白名单。
  - 本地 mock WebSocket RFB 服务端集成测试：验证完整握手、增量帧流、指针/按键回环、断连清理与取消令牌回收。
- **Flutter 单元测试（`apps/mobile/test`）**：
  - `VncViewportController`：缩放锚点、平移边界夹紧、双击复位、画布锁定、Pan-and-Scan 边缘跟随与坐标双向映射精度测试。
  - `VncGestureEngine`：触控板速度曲线、单指单击、双击按住拖拽、双指右键、双指滚轮、直触模式与指针 16ms 节流合并测试。
  - `StickyModifiers` 状态机与 `VirtualMousePad` 交互测试（L/R/Drag 锁联动与释放）。

### 7.2 Widget 与集成测试

- `BotComputerViewerScreen` Widget 测试：
  - 验证默认保留顶部标题栏及全屏/横屏切换按钮存在与状态切换；
  - 验证只读态严格拦截输入、接管态展示触控板光标、贴边悬浮胶囊、ToDesk 风格虚拟鼠标浮层与快捷键条；
  - 验证 VNC 不可用时自动降级到 `/screen/frame` 轮询，以及企业策略禁看/禁控边界。
- 回归运行现有 `bot_details_screen_test.dart` 与 `spec014_remaining_features_test.dart`。

### 7.3 真实环境 / 实机端到端验收

- 复用主目录常驻的后端服务（`8985`）与真实云电脑容器，通过 `sync-preview.sh` 同步代码并按安卓/iOS 构建规范出包或跑模拟器/真机，端到端实测：
  1. 原生 RFB 实时流流畅渲染（验证打开浏览器/拖动窗口的实时帧响应）；
  2. 标题栏 -> 一键全屏横屏 -> 退出全屏自动恢复竖屏与系统栏；
  3. 双指缩放至 `3x`、锁定画布、Pan-and-Scan 边缘跟随与一键复位；
  4. 触控板模式单指滑动/点击/双击拖拽/双指右键/双指滚轮 + 切直触模式对比；
  5. 呼出 ToDesk 风格虚拟鼠标浮层，拖动浮层位置并用 L/R/Drag/Scroll 完成点击、右键菜单、文本框选与页面滚动；
  6. 粘滞修饰键（`Ctrl+A` / `Ctrl+C` / `Ctrl+V`）、功能键（`Esc` / `Tab` / 方向键）、中文输入与剪贴板双向同步；
  7. 归还控制权后确认只读态拦截输入且无卡键、离开页面后确认服务端 viewer 槽位归零。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.1、§3.2、§3.3、§4.2 | Rust RFB 单元/mock WS 测试 + 实机真云电脑帧流验收 |
| `requirements.md` 需求 2 | `design.md` §2.2、§2.3.4、§6.1 | `VncViewportController` 单元测试 + 全屏横屏 Widget & 实机验收 |
| `requirements.md` 需求 3 | `design.md` §2.3.3、§6.1、§6.2 | `VncGestureEngine` 单元测试 + 实机触控板/直触操控验收 |
| `requirements.md` 需求 4 | `design.md` §2.3.3、§3.1、§6.4 | `VirtualMousePad` Widget 测试 + 实机浮层操作验收 |
| `requirements.md` 需求 5 | `design.md` §3.1、§3.2.3、§6.4 | 快捷键栏/粘滞键单元测试 + 实机中英文与组合键验收 |
| `requirements.md` 需求 6 | `design.md` §2.3.2、§5.2、§6.2 | 企业策略/抢占回落 Widget 测试 + 既有测试全量回归 |

## 8. 风险与待确认项

### 8.1 风险

- **ZRLE 子编码边界情况**：`x11vnc` 在不同画面复杂度下会混用 ZRLE 的 5 种 tile 子编码（Raw、Solid、Packed Palette、Plain RLE、Palette RLE）及持续复用同一条 zlib 流（直到连接关闭）。需严格对照 RFC 6143 §7.7.6 编写完备的单元测试并用真实 `x11vnc` 容器实测验证；同时优先请求 `[ZRLE, Zlib, CopyRect, Raw]`，如遇特定子编码异常可快速定位。
- **高分辨率帧全量跨越 FFI 的带宽开销**：`1280×800×4 ≈ 4 MiB`，在 30fps 下直接高频拷贝可能增加内存压力。优化策略：① Rust 端仅在真正收到新脏矩形且距上一帧 `>= 33ms`（动态可调至 `20–24fps`）时推送；② 画面静止时零推送；③ Flutter 端确保单飞解码（上一帧 `decodeImageFromPixels` 未完成时跳过积压中间帧只解码最新帧），杜绝内存堆积。
- **Android / iOS 横竖屏切换时的安全区与软键盘弹起**：横屏全屏下弹起系统输入法会占用大半屏幕。应对方案：全屏下点击键盘输入时，采用贴在键盘顶部的紧凑单行输入条 + 快捷键条，不挤压底层画布比例（画布可随虚拟光标位置轻微上移确保输入框可见）。
- **FRB 代码生成一致性**：修改 `crates/botseat-mobile-ffi/src/api.rs` 后必须同步生成 `frb_generated.rs` 与 `apps/mobile/lib/bridge/` 下的 Dart 绑定并验证 Android/iOS 编译链接无误。

### 8.2 待确认项

- 无阻塞性待确认项；若你在审阅 Spec 后对虚拟鼠标浮层的默认按键排布（如是否额外需要中键按钮、左右手习惯默认停靠侧）或触控板默认灵敏度档位有偏好，可直接补充后进入开发阶段。
