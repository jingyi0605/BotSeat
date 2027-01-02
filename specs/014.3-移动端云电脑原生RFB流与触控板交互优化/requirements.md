# 需求文档 - 移动端云电脑原生 RFB 流与触控板交互优化

状态：Draft

## 简介

当前移动端云电脑查看器（`apps/mobile/lib/features/bot_details/bot_computer_viewer_screen.dart`）仅通过每 `1.6s` 轮询一次 `/screen/frame` PNG 截图来刷新画面，交互也停留在“点击固定小画布发送 HTTP `click` + 底部文本框发字 + 仅含 `Enter/Esc` 和剪贴板的按钮栏”。这在真实移动场景下存在明显痛点：

- **延迟高、不跟手**：`1.6s` 轮询无法支撑虚拟鼠标移动、悬停、窗口拖拽和页面滚动的实时视觉反馈。
- **小屏点不准**：手机竖屏下 `1280×800` 或更高分辨率的桌面被压缩在固定卡片内，无法双指放大查看细节，也无法横屏全屏操作，手指点击时极易误触或遮挡目标按钮。
- **缺少桌面级鼠标与键盘操作**：无法便捷触发鼠标右键、滚轮滚动、长按框选/拖拽，也缺少 `Ctrl` / `Alt` / `Shift` / `Tab` / 方向键 / 常用组合键（如 `Ctrl+C`、`Ctrl+V`、`Ctrl+A`、`Ctrl+Z`）。
- **多指手势学习成本高**：部分用户不习惯双指轻点右键或双指拖拽滚轮，需要直观可视化的虚拟鼠标按键浮层辅助。

本 Spec 面向所有使用 BotSeat 移动端（iPhone、iPad、Android 手机/平板）观察或接管机器人云电脑的用户，通过打通 **Rust 原生 RFB 3.8 实时流** 与 **RustDesk/Vento 式触控板 + ToDesk 风格可视化虚拟鼠标浮层 + 缩放全屏 + 快捷按键栏**，让移动端真正具备可用的远程桌面操控能力。

## 术语表

- **System**：BotSeat 移动端应用（Flutter UI 层 `apps/mobile` + Rust FFI 层 `crates/botseat-mobile-ffi`）。
- **RFB 3.8 实时流**：通过服务端既有 `GET /api/v0/bots/{id}/screen/vnc` WebSocket 代理与上游 `x11vnc` 建立的标准 RFB 3.8 会话，使用一次性 `Sec-WebSocket-Protocol` 票据完成鉴权。
- **触控板模式（Trackpad Mode）**：参考 RustDesk 与 Vento 的相对指针操控模式——屏幕作为相对触控板，单指滑动带动高对比度虚拟鼠标指针平滑移动，并支持自适应加速与轻量偏移防遮挡。
- **直触模式（Direct Touch Mode）**：绝对坐标触控模式——手指点击桌面某位置即直接在该远端坐标执行点击/长按右键/拖拽。
- **可视化虚拟鼠标浮层（Virtual Mouse Pad）**：参考 ToDesk 的可拖动半透明浮层控件，提供显式的「左键」「右键」「拖拽锁（按住左键）」「滚轮滑条（上下/左右滚动）」实体感按钮，支持单指直接操控当前指针位置。
- **粘滞修饰键（Sticky Modifiers）**：快捷按键栏中的 `Ctrl`、`Alt`、`Shift`、`Cmd/Win` 开关；轻点一次进入高亮保持状态，随下一次普通按键或鼠标点击自动组合发送并自动释放（双击可锁定连发，再点取消）。
- **画布锁定（Lock Canvas）**：放大并定位到桌面局部后锁定当前缩放比例与视口偏移，防止操作过程中双指手势误触发画布缩放或移位。
- **边缘跟随平移（Pan-and-Scan）**：当画布处于放大状态且使用触控板模式移动指针接近当前可视区域边缘时，视口自动平滑平移以跟随指针进入新区域。

## 范围说明

### In Scope

- 在 `crates/botseat-mobile-ffi` 内实现原生 **RFB 3.8 over WebSocket** 客户端引擎（握手、VNC Auth DES 质询、帧解码、帧率节流推送、`PointerEvent` / `KeyEvent` / `ClientCutText` 输入转发与自动重连退避）。
- 通过 `flutter_rust_bridge` v2 向 Flutter 暴露原生 VNC 会话生命周期、实时帧流与键鼠输入 FFI 接口。
- 升级 `BotComputerViewerScreen` 画面渲染为实时 `RawImage`（`RGBA8888`），并保留连接异常或无 VNC 通道时自动回退至 `/screen/frame` PNG 轮询的降级链路。
- 实现视口缩放（`1.0x–4.0x` 双指捏合、双击/一键复位、画布锁定、放大后双指平移与边缘跟随平移）。
- 保留正常页面顶部标题栏（`ShellPage`），并新增「全屏 / 横屏」一键切换按钮（支持沉浸式横屏全屏操作，退出全屏或离开页面时自动恢复方向与系统栏）。
- 实现「触控板模式（默认）」与「直触模式」双模式切换，打磨自适应速度、防遮挡光标与多指手势。
- 实现 ToDesk 风格可拖动、可一键显隐的「可视化虚拟鼠标按键浮层」（左键、右键、拖拽锁、滚轮滑动区）。
- 实现可贴边磁吸半透明悬浮控制胶囊与扩展快捷按键栏（粘滞修饰键、高频功能键、一键常用组合键、软键盘中英文混合输入兜底、双向剪贴板同步与触觉反馈）。
- 完整保留 Spec 007 / 014 的只读默认、接管租约、抢占回落、页面销毁释放与企业策略控制语义。
- 兼容 `BotDetailsScreen` 卡片内的 `BotCloudComputerPreview` 缩略预览及既有测试套件（不破坏非实时预览页）。

### Out of Scope

- 不修改后端 `botseat-server` / `botseat-computer` 的 VNC 代理协议、认证流程或 `x11vnc` 启动参数（如排查发现服务端 bug 除外）。
- 不改造桌面端 `apps/desktop` 的 `VncTakeoverView.tsx`。
- 不实现远程桌面音频串流（WebRTC 音频）或多显示器切换（当前云电脑均为单 `Xvfb` 显示器）。
- 不替换 `BotCloudComputerPreview` 缩略图卡片的轻量 PNG 轮询（避免在机器人详情页无谓占满每 Bot 最多 3 个并发 VNC 槽位）。
- 不在移动端实现自定义按键宏录制器或游戏手柄虚拟摇杆覆盖层。

## 需求

### 需求 1：原生 Rust RFB 3.8 实时视频流与无感降级

**用户故事：** 作为移动端用户，我希望打开云电脑页面后能看到实时流畅的桌面画面而不是每 1.6 秒跳动一次的静态截图，并且在网络抖动或暂不支持 VNC 时自动恢复或平滑降级，以便随时可靠地观察与接管机器人桌面。

#### 验收标准

1. WHEN 用户在实时服务器模式下打开 `BotComputerViewerScreen` 且企业策略允许查看（`allowComputerView && allowComputerVnc`） THEN System SHALL 自动申请一次性 VNC 票据（`POST /api/v0/bots/{id}/screen/vnc-ticket`），通过 `botseat-mobile-ffi` 原生 WebSocket（`Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`，URL 查询参数不含任何凭据或密码）完成 RFB 3.8 握手并开始实时渲染远程桌面画面。
2. WHEN 远程桌面发生画面变化或分辨率变更（`DesktopSize -223`） THEN System SHALL 解码 `ZRLE` / `Zlib` / `CopyRect` / `Raw` 帧矩形到 `RGBA8888` 缓冲并以节流帧率推送至 Flutter 实时刷新，自动适配新分辨率。
3. WHEN 用户在「只读观看」与「接管控制」之间切换 THEN System SHALL 按最新 `controlId + generation` 重新签发并平滑切换 VNC 会话（接管态绑定控制租约，归还后切回只读票据），切换期间保留最后一帧画面不闪烁黑屏。
4. WHEN VNC 连接发生短暂网络断开 THEN System SHALL 自动按指数退避（`500ms → 5s`）重新申请新一次性票据并重连，同时在状态指示器展示「连接中 / 重连中」状态；当进入后台或离开页面时 SHALL 立即断开 VNC 连接释放服务端 viewer 槽位。
5. WHEN 服务端返回明确不可用错误（如 `401`/`403`/`404`/`503` 或 `computer_not_configured`/`computer_not_assigned`）或 VNC 握手连续失败 THEN System SHALL 停止无意义高频重试并自动回退至 `/screen/frame` 轮询或展示明确不可用状态（非实时演示模式继续渲染占位画布）。

### 需求 2：视口缩放、平移、画布锁定与全屏横屏切换

**用户故事：** 作为手机端用户，我希望能够自由双指放大看清桌面上的小字与按钮、锁定当前缩放区域防止误触，并能随时从带标题栏的页面一键切换到横屏全屏沉浸操控，以便在小屏设备上高效阅读和操作桌面软件。

#### 验收标准

1. WHEN 用户在云电脑画布上执行双指捏合手势 THEN System SHALL 以双指中心为锚点在 `1.0x` 至 `4.0x` 之间平滑缩放远程桌面画布，并实时保持远端坐标映射准确（无论任意缩放倍率与偏移，点击/指针位置均准确落点到对应远端像素）。
2. WHEN 画布缩放倍率大于 `1.0x` 且未开启画布锁定 THEN System SHALL 支持双指拖动画布平移，并在触控板模式下当虚拟光标移近可视区边缘（边缘阈值区）时平滑触发边缘跟随平移（Pan-and-Scan）。
3. WHEN 用户点击「画布锁定（Lock Canvas）」开关 THEN System SHALL 冻结当前缩放比例与视口偏移，忽略后续缩放/视口平移手势，同时不影响指针移动、点击与滚轮操作；点击「复位缩放」或执行快捷复位操作时 SHALL 平滑还原至适配屏幕（`1.0x` 居中）。
4. WHEN 用户打开云电脑页面 THEN System SHALL 默认保留 `ShellPage` 顶部标题栏与常规竖屏视图，并在标题栏右侧（及控制区）提供显式的「全屏 / 横屏」切换按钮。
5. WHEN 用户点击「全屏 / 横屏」按钮 THEN System SHALL 切换至沉浸式全屏横屏视图（隐藏顶部标题栏与系统状态栏/导航栏，画布占满可用视口，保留贴边悬浮胶囊与退出全屏入口）；WHEN 用户点击退出全屏、按系统返回键或离开页面 THEN System SHALL 立即恢复系统栏、标题栏与默认屏幕方向。

### 需求 3：RustDesk / Vento 式高精度触控板与直触双模式

**用户故事：** 作为正在接管云电脑的用户，我希望默认拥有像笔记本触控板一样顺手、精准且不挡视线的高精度指针体验，同时在点击大按钮时也能随时切回直触模式，以便精准完成表单填写、窗口关闭、文本选择等桌面操作。

#### 验收标准

1. WHEN 用户处于接管控制状态 THEN System SHALL 默认启用「触控板模式」，在画布上渲染高对比度本地虚拟光标（且远端同步指针位置），并允许在工具栏一键切换「触控板模式 / 直触模式」。
2. WHEN 用户在「触控板模式」下操作画布 THEN System SHALL 支持以下完整手势并通过 RFB `PointerEvent` 实时下发：
   - 单指滑动：按 Vento 风格自适应加速度曲线移动虚拟光标（慢速微调高精度、快速滑动跨屏高效），光标相对手指保留防遮挡安全偏移且不越出远端桌面边界；
   - 单指轻点：在当前虚拟光标位置触发鼠标左键单击（附带轻量触觉反馈）；
   - 单指双击后第二下按住拖动：进入左键按下拖拽状态（支持框选文字、拖动窗口或滚动条），抬起时释放左键；
   - 双指轻点：在当前虚拟光标位置触发鼠标右键单击；
   - 双指上下/左右滑动：发送垂直/水平鼠标滚轮事件（RFB button mask bit3/4/5/6），且不误触左键点击。
3. WHEN 用户切换至「直触模式」 THEN System SHALL 将单指轻点映射为落点坐标的直接左键单击、长按（如 `≥ 450ms`）映射为落点坐标的右键单击、单指按下拖动映射为左键按住拖拽，并同步更新虚拟光标位置。
4. WHEN 用户处于只读观看模式 THEN System SHALL 仍允许自由缩放、平移和全屏横屏观察画面，但 SHALL 严格禁止发送任何远端 `PointerEvent` / `KeyEvent` / `/screen/actions` 输入，且不展示接管专属虚拟鼠标按钮。

### 需求 4：ToDesk 风格可视化虚拟鼠标按键浮层

**用户故事：** 作为不习惯多指组合手势或需要单手稳定点击的用户，我希望屏幕上能呼出一个像 ToDesk 那样直观的可视化虚拟鼠标按键浮层（包含左键、右键、拖拽锁和滚轮条），以便零学习成本地精准控制当前指针。

#### 验收标准

1. WHEN 用户处于接管控制状态 THEN System SHALL 在悬浮工具栏提供「虚拟鼠标按键浮层」开关（触控板模式下可快捷开启/收起，支持记住本次会话开关状态）。
2. WHEN 「可视化虚拟鼠标按键浮层」展开显示 THEN System SHALL 呈现半透明液态玻璃风格的可拖动紧凑面板，包含以下明确分区并具备清晰视觉反馈与触觉反馈：
   - **左键按钮（L）**：轻点发送当前指针位置左键单击，双击发送左键双击，长按可保持左键按下直至抬起；
   - **右键按钮（R）**：轻点发送当前指针位置右键单击；
   - **拖拽锁开关（Drag）**：点亮后保持左键按下状态，此时用户在画布任意处单指滑动即可轻松完成框选或窗口拖拽，再次点击或点击左键自动释放左键；
   - **滚轮滑动区（Scroll Strip）**：上下滑动持续发送平滑滚轮上/下事件（并可辅以轻点步进），避免与双指缩放冲突。
3. WHEN 用户拖动虚拟鼠标浮层的拖动手柄 THEN System SHALL 允许将浮层自由移动到屏幕任意不遮挡目标的位置，且始终约束在安全区（SafeArea）边界内，不丢失到屏幕外。
4. WHEN 接管控制权释放、被抢占或页面退出 THEN System SHALL 自动释放未松开的拖拽锁/左键按下状态并隐藏虚拟鼠标按键浮层，防止远端鼠标卡死在按下态。

### 需求 5：贴边悬浮控制胶囊、快捷按键栏与中英文混合输入

**用户故事：** 作为移动端用户，我希望在全屏或非全屏下都能随手呼出不挡画面的控制工具栏、桌面特殊快捷键与剪贴板同步，并能顺利向 Linux 桌面输入中英文文字，以便完整替代物理键鼠应急办公。

#### 验收标准

1. WHEN 用户进入云电脑页面（尤其是全屏横屏态） THEN System SHALL 提供一个可自由拖动、松手自动磁吸贴边的半透明悬浮控制胶囊（无操作数秒后降低不透明度减少遮挡），展开后提供高频控制入口：接管/归还控制、触控板/直触切换、虚拟鼠标浮层开关、缩放倍率指示与复位、画布锁定、全屏/横屏切换、唤起键盘/快捷键条、双向剪贴板同步。
2. WHEN 用户在接管状态下打开键盘或快捷键栏 THEN System SHALL 展示横向可滚动的桌面快捷键条，覆盖：
   - **粘滞修饰键**：`Ctrl`、`Alt`、`Shift`、`Win/Super`（单击激活供下一键组合并自动释放，双击锁定连发，再点取消）；
   - **高频功能键**：`Esc`、`Tab`、`Enter`、`Backspace`、`Del`、`↑`、`↓`、`←`、`→`、`Home`、`End`、`PgUp`、`PgDn`；
   - **一键常用组合键**：`Ctrl+C`、`Ctrl+V`、`Ctrl+A`、`Ctrl+Z`、`Alt+Tab`；
   - **双向剪贴板按钮**：「从云电脑复制」与「粘贴到云电脑」（复用既有 `/screen/clipboard`）。
3. WHEN 用户输入 ASCII 字符或点击快捷功能键/组合键 THEN System SHALL 直接通过 RFB `KeyEvent` 发送对应 X11 keysym（低延迟响应，粘滞修饰键自动按顺序下发 `keyDown -> key -> keyUp`）；WHEN 用户通过移动输入法提交中文或包含多字符 IME 文本 THEN System SHALL 自动通过既有 `/screen/actions`（`action: "type"`）或剪贴板粘贴通道可靠送达云电脑，避免 X11 keysym 丢字或乱码。
4. WHEN 用户在接管状态下关闭快捷键栏或退出页面 THEN System SHALL 自动为所有仍处于按下状态的粘滞修饰键补发 `KeyEvent(down=false)`，避免远端桌面出现修饰键卡死。

### 需求 6：租约治理、企业策略与多形态兼容

**用户故事：** 作为安全合规的使用者与维护者，我希望移动端实时 VNC 与新交互严格遵守既有的只读默认、独占接管、抢占回落、企业策略与平板/手机双形态兼容，不产生任何回归问题。

#### 验收标准

1. WHEN 企业有效策略禁止查看（`!allowComputerView || !allowComputerVnc`） THEN System SHALL 禁止建立 VNC 连接与帧轮询并展示策略提示；WHEN 禁止接管（`!allowComputerControl || !allowComputerTakeover`）或处于 `enterpriseFailClosed` THEN System SHALL 保持只读观看、禁用接管按钮与全部输入控件。
2. WHEN 当前接管租约被其他端抢占或收到 `409` / 租约失效 THEN System SHALL 立即回落至只读观看态、清空所有本地按下态（拖拽锁与粘滞修饰键）并提示用户，绝不重放排队中的输入。
3. WHEN `BotComputerViewerScreen` 被嵌入 iPad 宽屏（Spec 014.2）或运行在手机竖屏/横屏下 THEN System SHALL 自适应可用视口尺寸与安全区，不出现布局溢出；同时 `BotCloudComputerPreview` 缩略预览和既有单元测试继续保持兼容通过。

## 非功能需求

### 非功能需求 1：性能与流畅度

1. WHEN 云电脑桌面有常规窗口切换或鼠标移动 THEN System SHALL 通过原生 RFB 流在 `≤ 150ms` 内呈现画面更新，Rust 端帧推送默认节流在 `≤ 30fps`（可随解码耗时自适应跳帧合并），避免 Flutter UI 线程掉帧或内存抖动。
2. WHEN 用户持续滑动触控板移动光标 THEN System SHALL 在本地保持 `60fps+` 虚拟光标跟手绘制，同时对下发至网络的 `PointerEvent` 做轻量合并（如 `16ms` 节流，按下/抬起/滚轮事件立即直发不丢包），避免拥塞服务端 `mayInput` 鉴权管道。
3. WHEN 在移动设备上长时间观看云电脑 THEN System SHALL 复用单块固定大小 `RGBA8888` 帧缓冲，不产生逐帧内存泄漏；实时玻璃模糊面遵循 `Spec 014` 预算约束（浮层不超过预算上限）。

### 非功能需求 2：可靠性与容错

1. WHEN RFB 协议流收到服务端异常帧、超时或 WebSocket 断开 THEN System SHALL 干净关闭对应 Tokio 任务、回收缓冲与 `StreamSink` 并触发指数退避重连，绝不造成 Rust panic 或僵尸连接。
2. WHEN App 切入后台（`AppLifecycleState.paused / inactive`）或路由离开 THEN System SHALL 立即释放 VNC WebSocket 连接与接管租约（仅页面销毁时释放租约，切后台暂停拉流并在回到前台时按状态恢复），防止耗电与占满服务端 3 并发 viewer 限额。

### 非功能需求 3：可维护性与依赖纪律

1. WHEN 扩展 RFB 编码或手势映射 THEN System SHALL 将 Rust RFB 协议解析、Flutter 视口数学变换、手势状态机、虚拟鼠标浮层与快捷键栏拆分为高内聚独立模块，核心坐标映射/加速曲线/RFB 解码器均具备纯单元测试覆盖。
2. WHEN 构建 Rust workspace THEN System SHALL 通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 与 `botseat-mobile-ffi` 测试，且日志与错误信息严禁打印 VNC 票据明文或密码。

## 成功定义

- 移动端打开云电脑后，实机端到端通过原生 Rust RFB WebSocket 实时显示云电脑桌面，画面流畅跟手（不再依赖 `1.6s` 静态截图跳帧）。
- 在真实手机/平板上完成全链路验证：保留标题栏打开 -> 接管控制 -> 双指缩放/锁定/平移 -> 触控板移动/左键/右键/滚轮/拖拽 -> 呼出 ToDesk 风格虚拟鼠标浮层操作 -> 切换横屏全屏操作与退出恢复 -> 粘滞组合键与中英文输入 -> 剪贴板同步 -> 归还控制。
- Rust 单元测试、Flutter Widget/单元测试与 `cargo clippy` / `cargo deny` / `flutter analyze` 全部通过，且完成独立 Agent 复核闭环。
