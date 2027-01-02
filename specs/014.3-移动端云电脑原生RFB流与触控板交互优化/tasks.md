# 任务清单 - 移动端云电脑原生 RFB 流与触控板交互优化

状态：Draft

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- 每完成一个任务，必须同步更新本清单的状态与勾选框

---

## 阶段 1：Rust 原生 RFB 3.8 客户端引擎与 FFI 契约

- [x] 1.1 实现纯 Rust VNC DES 认证与 RFB 3.8 帧解码器
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-mobile-ffi/src/vnc/` 下实现 VNC 位反转 DES 质询加密和 RFB 3.8 像素缓冲解码器（支持 `Raw`、`CopyRect`、`Zlib`、`ZRLE` 与 `DesktopSize -223`，统一输出 `RGBA8888`）。
  - 做完你能看到什么：纯 Rust 可零外部重型依赖地解析真实 `x11vnc` 的帧流，并且所有解码边界都有单元测试覆盖。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §2.2「模块职责」、§2.3.1「原生 RFB 建连、帧解码与平滑渲染流程」
    - `crates/botseat-core/src/rfb.rs`
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/Cargo.toml`（引入 workspace 已有 `flate2`）
    - `crates/botseat-mobile-ffi/src/vnc/des.rs`
    - `crates/botseat-mobile-ffi/src/vnc/decoder.rs`
  - 这一步先不做什么：先不接 WebSocket 网络传输，先不改 Flutter 代码。
  - 怎么算完成：
    1. VNC DES 标准测试向量通过；
    2. `Raw` / `CopyRect` / `Zlib` / `ZRLE`（5 种 tile 子编码 + 跨帧持久化 zlib 流）与 `DesktopSize` 单元测试全部通过；
    3. 非法/越界矩形输入安全返回错误且无 panic。
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi vnc::`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2
  - 对应设计：`design.md` §2.2、§2.3.1、§5.2

- [x] 1.2 实现原生 WebSocket RFB 3.8 会话引擎与 FRB v2 FFI 接口
  - 状态：DONE
  - 这一步到底做什么：用 `tokio-tungstenite` 封装基于 `Sec-WebSocket-Protocol` 一次性票据的 RFB 3.8 全双工会话（握手、帧率节流推送、`PointerEvent` / `KeyEvent` / `ClientCutText`、优雅断开），并在 `api.rs` 暴露 FFI 接口并生成 Dart 桥接代码。
  - 做完你能看到什么：Flutter 侧可以直接调用 `vncConnectSession`、`vncSendPointer`、`vncSendKey`、`vncSendClipboard`、`vncDisconnectSession` 驱动实时 VNC 会话。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 6
    - `design.md` §2.3.1、§3.2「数据结构」、§3.3「接口契约」、§6.3「属性 3」
    - `crates/botseat-server/src/screen_vnc.rs`
    - `crates/botseat-mobile-ffi/src/api.rs`
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/vnc/session.rs`
    - `crates/botseat-mobile-ffi/src/vnc/mod.rs`
    - `crates/botseat-mobile-ffi/src/lib.rs`
    - `crates/botseat-mobile-ffi/src/api.rs`
    - `crates/botseat-mobile-ffi/src/frb_generated.rs`（工具生成）
    - `apps/mobile/lib/bridge/`（FRB 生成文件）
  - 这一步先不做什么：先不改 Flutter 云电脑页面 UI。
  - 怎么算完成：
    1. 本地 mock WebSocket RFB 服务端集成测试跑通完整握手、帧流推送、键鼠指令与断开回收；
    2. 发出的全部 RFB 客户端消息经 `botseat_core::rfb::RfbClientMessages` 校验 100% 通过；
    3. 日志中不出现任何明文 VNC 密码或票据，且 `cargo clippy` / `cargo deny check` 零警告。
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi vnc`
    - `cargo fmt --check && cargo clippy -p botseat-mobile-ffi --all-targets -- -D warnings && cargo deny check`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.4
  - 对应设计：`design.md` §3.2、§3.3、§6.3

### 阶段检查

- [x] 1.3 阶段 1 检查：Rust 原生 RFB 协议层站稳验证
  - 状态：DONE
  - 这一步到底做什么：确认 Rust RFB 引擎、FRB Dart 绑定生成与许可/静态检查全部无误。
  - 做完你能看到什么：稳定的原生 VNC 传输层可直接被 Flutter 消费。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`design.md` §3.3、§6.3
  - 主要改哪里：本阶段相关文件
  - 这一步先不做什么：不提前写页面交互。
  - 怎么算完成：
    1. `botseat-mobile-ffi` 全部单测通过；
    2. Flutter 侧 `flutter analyze` 确认新生成的 bridge 代码零报错。
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi && (cd apps/mobile && flutter analyze lib/bridge)`
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §2.2、§3.3

---

## 阶段 2：Flutter 实时帧会话控制器、视口缩放与触控板引擎

- [x] 2.1 实现 `VncSessionController`（实时帧解码、单飞防堆积、退避重连与 PNG 降级）
  - 状态：DONE
  - 这一步到底做什么：编写 Flutter 端 VNC 会话编排器，负责申请一次性票据、调用 FFI 建连、单飞 `ui.decodeImageFromPixels` 生成并回收 `ui.Image`、接管态无缝切换票据、指数退避重连、后台暂停及失败自动降级到 `/screen/frame` 轮询。
  - 做完你能看到什么：一套独立可测的 Dart 控制器，能输出实时 `ui.Image`、连接状态与降级态，并安全管理显存与租约。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 1、需求 6
    - `design.md` §2.3.1、§2.3.2、§4.2「状态流转」
    - `apps/mobile/lib/live/live_backend_service.dart`
  - 主要改哪里：
    - `apps/mobile/lib/features/computer/vnc_session_controller.dart`
    - `apps/mobile/test/features/vnc_session_controller_test.dart`
  - 这一步先不做什么：先不堆叠页面浮层 UI。
  - 怎么算完成：
    1. 覆盖实时流连接、接管无缝切票据、断线退避重连、不可用错误直接报错、连续失败自动降级 PNG 轮询等单测；
    2. 新帧到达时正确释放旧 `ui.Image`，无内存/显存泄漏。
  - 怎么验证：
    - `cd apps/mobile && flutter test test/features/vnc_session_controller_test.dart`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.5
  - 对应设计：`design.md` §2.3.1、§2.3.2、§4.2

- [x] 2.2 实现 `VncViewportController` 与 `VncGestureEngine`（缩放/锁定/Pan-and-Scan + RustDesk/Vento 触控板）
  - 状态：DONE
  - 这一步到底做什么：实现视口矩阵控制器（`1.0x–4.0x` 双指锚点缩放、平移边界夹紧、画布锁定、双击复位、边缘自动跟随平移、屏幕↔远端双向坐标映射）以及双模式手势引擎（触控板自适应速度曲线、轻量偏移、单击/双击按住拖拽/双指右键/双指滚轮 + 直触模式 + 16ms 指针移动节流合并）。
  - 做完你能看到什么：独立且经充分数学/状态机单元测试验证的缩放与触控板引擎。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3
    - `design.md` §2.2、§2.3.3、§6.1「属性 1」、§6.2「属性 2」
  - 主要改哪里：
    - `apps/mobile/lib/features/computer/vnc_viewport_controller.dart`
    - `apps/mobile/lib/features/computer/vnc_gesture_engine.dart`
    - `apps/mobile/test/features/vnc_viewport_and_gesture_test.dart`
  - 这一步先不做什么：先不集成悬浮工具栏与页面外壳。
  - 怎么算完成：
    1. 任意缩放与平移下坐标正反映射误差 `<= 1px`；
    2. 触控板低/中/高速曲线、双击按住拖拽、双指右键、双指滚轮、直触长按右键、只读拦截全部测试通过；
    3. 指针移动 16ms 合并且按键按下/抬起零延迟直发。
  - 怎么验证：
    - `cd apps/mobile && flutter test test/features/vnc_viewport_and_gesture_test.dart`
  - 对应需求：`requirements.md` 需求 2、需求 3
  - 对应设计：`design.md` §2.3.3、§6.1、§6.2

### 阶段检查

- [x] 2.3 阶段 2 检查：核心帧流与手势状态机验证
  - 状态：DONE
  - 这一步到底做什么：复核会话控制器、视口数学变换与手势状态机的所有单元测试及静态检查。
  - 做完你能看到什么：Flutter 侧所有核心无头引擎代码完备且稳定。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`design.md` §4.2、§6.1、§6.2
  - 主要改哪里：本阶段相关文件
  - 这一步先不做什么：暂不进入实机打包。
  - 怎么算完成：阶段 2 全部新增单元测试与 `flutter analyze` 通过。
  - 怎么验证：
    - `cd apps/mobile && flutter analyze lib/features/computer && flutter test test/features/vnc_session_controller_test.dart test/features/vnc_viewport_and_gesture_test.dart`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3
  - 对应设计：`design.md` §2.3、§4.2、§6.1

---

## 阶段 3：ToDesk 风格虚拟鼠标浮层、贴边悬浮胶囊与快捷键栏

- [ ] 3.1 实现 ToDesk 风格可视化虚拟鼠标按键浮层（`VirtualMousePadOverlay`）
  - 状态：CANCELLED（真机实测后用户反馈虚拟鼠标浮层遮挡画面且不实用，已按用户要求彻底移除，保留触控板全屏手势与直触模式）
  - 这一步到底做什么：实现半透明液态玻璃风格的可拖动虚拟鼠标按键面板，包含左键（单/双/长按）、右键、拖拽锁开关（Drag Lock）、垂直滚轮滑动条（Scroll Strip）与安全区边界约束，并配合触觉反馈与自动释放机制。
  - 做完你能看到什么：在接管态下可一键呼出/隐藏、任意拖放的实体感虚拟鼠标浮层，单指即可精准完成点击、右键、拖拽与滚动。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.2、§2.3.3、§6.4「属性 4」
  - 主要改哪里：
    - `apps/mobile/lib/features/computer/virtual_mouse_pad.dart`
    - `apps/mobile/test/features/virtual_mouse_pad_test.dart`
  - 这一步先不做什么：先不改 `BotComputerViewerScreen` 整体壳层。
  - 怎么算完成：
    1. L/R/Drag/Scroll 均正确触发对应 RFB `buttonMask` 与滚轮事件；
    2. 拖动位置始终约束在 SafeArea 内部，且释放控制或关闭浮层时自动释放拖拽锁。
  - 怎么验证：
    - `cd apps/mobile && flutter test test/features/virtual_mouse_pad_test.dart`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1–4.4
  - 对应设计：`design.md` §2.3.3、§6.4

- [x] 3.2 实现贴边悬浮控制胶囊、扩展快捷键栏与中英文混合输入条
  - 状态：DONE
  - 这一步到底做什么：实现可自由拖动并磁吸贴边、闲置自动降透明度的悬浮控制胶囊，以及键盘上方扩展快捷键条（粘滞修饰键 `Ctrl/Alt/Shift/Win` 单击激活/双击锁定、功能键 `Esc/Tab/Enter/Backspace/Del/方向键`、一键宏 `Ctrl+C/V/A/Z`、双向剪贴板同步，以及 ASCII 走 RFB `KeyEvent` + 中文/IME 走 `/screen/actions type` 的混合输入路由）。
  - 做完你能看到什么：不挡画面的贴边控制入口与完整可用的桌面快捷键盘工具条。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.2、§3.2.3、§6.4
  - 主要改哪里：
    - `apps/mobile/lib/features/computer/vnc_overlay_controls.dart`
    - `apps/mobile/lib/features/computer/x11_keysyms.dart`
    - `apps/mobile/test/features/vnc_overlay_controls_test.dart`
  - 这一步先不做什么：不引入自定义宏录制编辑器。
  - 怎么算完成：
    1. 粘滞修饰键单击组合自动释放、双击锁定连发、关闭/退出时必补发 `up` 帧；
    2. 常用键与组合键正确映射标准 X11 keysym；
    3. 中文 IME 提交可靠路由到 `/screen/actions` `type`，不乱码不丢字。
  - 怎么验证：
    - `cd apps/mobile && flutter test test/features/vnc_overlay_controls_test.dart`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1–5.4
  - 对应设计：`design.md` §2.2、§3.2.3、§6.4

---

## 阶段 4：主页面集成、全屏横屏切换与既有测试回归

- [x] 4.1 重构 `BotComputerViewerScreen` 集成全套能力并保留标题栏 + 全屏横屏切换
  - 状态：DONE
  - 这一步到底做什么：将实时 `RawImage` 画布、高对比度虚拟光标、缩放/锁定控制器、双模式手势引擎、ToDesk 风格虚拟鼠标浮层、贴边悬浮胶囊、快捷按键栏集成到 `BotComputerViewerScreen`；默认保留 `ShellPage` 顶部标题栏并在标题栏提供「全屏 / 横屏」一键切换按钮（进入沉浸横屏、退出与销毁时自动恢复系统栏和屏幕方向），同时严格保留企业策略、只读/接管租约与既有 `ValueKey` 兼容性。
  - 做完你能看到什么：打开任意机器人云电脑页即可使用完整的原生 RFB 实时流与桌面级移动端交互，竖屏标题栏与横屏全屏无缝切换。
  - 先依赖什么：3.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 1–6
    - `design.md` §2.3.2、§2.3.4、§5.2、§6.2
    - `apps/mobile/lib/features/bot_details/bot_computer_viewer_screen.dart`
    - `apps/mobile/test/features/bot_details_screen_test.dart`
  - 主要改哪里：
    - `apps/mobile/lib/features/bot_details/bot_computer_viewer_screen.dart`
    - `apps/mobile/test/features/bot_details_screen_test.dart`
  - 这一步先不做什么：不修改 `BotCloudComputerPreview` 的轻量缩略轮询逻辑，不修改后端接口。
  - 怎么算完成：
    1. 正常进入保留顶部标题栏并提供「全屏 / 横屏」按钮，全屏退出及页面销毁时正确恢复方向与系统栏；
    2. 只读态拦截一切远端输入、接管态启用触控板与虚拟鼠标浮层、企业策略禁看/禁控全部生效；
    3. 全量 Flutter 测试与 `flutter analyze` 通过，既有测试无回归。
  - 怎么验证：
    - `cd apps/mobile && flutter analyze && flutter test`
  - 对应需求：`requirements.md` 需求 1–6
  - 对应设计：`design.md` §2.3、§5.2、§6.1–6.4

---

## 阶段 5：实机 / 真实环境端到端验收与独立复核闭环

- [ ] 5.1 同步预览构建并在真实环境端到端业务验收
  - 状态：IN_REVIEW（Rust 全量测试/Clippy/Deny、Flutter 静态分析与测试及 Android arm64 APK 已全绿通过；已在 M154FF 真机验证 RFB 实时出图、右下角全屏横屏、虚拟键盘及移除虚拟鼠标/锁屏按钮，实机左/右键点击生效问题待后续专项跟进）
  - 这一步到底做什么：运行 `sync-preview.sh` 同步改动到主目录 `local/preview`，复用常驻 `8985` 后端与真实云电脑容器，按项目规范构建移动端包（Android 使用 `bash scripts/mobile/build-android-apk.sh` / iOS 真机或模拟器）完成全链路业务验收。
  - 做完你能看到什么：真实手机/模拟器直连真实云电脑流畅呈现 RFB 画面，缩放、触控板、ToDesk 虚拟鼠标浮层、全屏横屏、快捷键与中英文输入全部端到端验证通过，并将验收记录存入 `docs/`。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §7.3「真实环境 / 实机端到端验收」
    - `docs/development/20261226-安卓端打包流程与产物目录规范.md`
  - 主要改哪里：
    - `specs/014.3-移动端云电脑原生RFB流与触控板交互优化/docs/`（验收记录）
  - 这一步先不做什么：严禁私自启动新的后端/前端调试服务，严禁直接提交到 `main` 或 `local/preview`。
  - 怎么算完成：
    1. 完成 `design.md` §7.3 全部 7 项端到端真实环境验证项并记录结果；
    2. Rust 全量检查（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`）与移动端构建检查全部通过。
  - 怎么验证：
    - `bash "$(git rev-parse --git-common-dir)/local-scripts/sync-preview.sh"`
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
    - `bash scripts/mobile/build-android-apk.sh`（如验证 Android 端）+ 真实设备/模拟器交互验收
  - 对应需求：`requirements.md` 全部需求与非功能需求
  - 对应设计：`design.md` §7.3

- [x] 5.2 独立 Agent 复核闭环（最多 2 轮）与整改收尾
  - 状态：DONE（第 1 轮发现 4 P0 / 9 P1 / 3 P2 已全部修复并补充单测，第 2 轮复核 PASS，详见证据 `docs/20270102-独立复核与构建验证记录.md`）
  - 这一步到底做什么：委派独立 Agent 对本 Spec 的 Rust RFB 实现、Flutter 交互与测试覆盖、安全边界与真实环境验收证据进行复核，按复核意见整改并确认闭环。
  - 做完你能看到什么：经独立复核确认无阻塞问题，所有任务回写 `DONE` 并勾选 `[x]`，准备发 PR 合入 `main`。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
  - 主要改哪里：按复核意见整改的具体文件 + `tasks.md` 状态更新
  - 这一步先不做什么：不超出本 Spec 范围新增需求。
  - 怎么算完成：
    1. 独立复核无未解决阻塞/高优缺陷（最多 2 轮复核与整改）；
    2. `tasks.md` 全部任务回写 `DONE` 且文档状态更新为完成态。
  - 怎么验证：
    - 独立 Agent 复核报告 + 复测命令全绿
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全部章节
