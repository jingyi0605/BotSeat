# Spec 013.3 Linux X11 本机控屏与 Windows UI Automation 实机验收记录

- 日期：2027-01-02
- 规格目录：`specs/013.3-Linux-X11与Windows-UIA本机控屏`
- 开发分支：`feat/linux-x11-windows-uia`
- 验收环境：
  - **macOS 本机**：Apple Silicon macOS，`rustc 1.93.0`，`pnpm 10.x`
  - **Linux 远端调试机（`10.255.0.45`）**：Linux `x86_64`（一次性隔离容器 `rust:1.88-bookworm` + `rustc 1.93.0` + `Xvfb` X11 Server，测后已彻底清理临时目录与 Docker 卷）
  - **Windows 11 远端调试机（`10.255.0.85` / `JACKSON-HOME`）**：Windows 11 `x64`，`rustc 1.93.0`（MSVC），OpenSSH Session 0 + 交互桌面会话 Session 2（`JACKSONZ\jackson`，测后已自动清理临时任务与 `C:\Temp\botseat-uia-*`）

---

## 1. Linux X11 实机编译与 Xvfb 验证（`10.255.0.45`）

1. **Linux `x86_64` Clippy 校验**：
   - 命令：`cargo clippy --lib -- --no-deps`（`apps/desktop/src-tauri`）
   - 结果：`host_screen/linux.rs`、`host_screen/mod.rs`、`host_screen/overlay.rs`、`host_bridge/mod.rs` **零告警**（零新增系统 C 开发依赖，纯 Rust `x11rb 0.13.2` 启用 `randr`/`xtest`/`xinput`）。
2. **Wayland / 无头降级验证**：
   - 命令：`XDG_SESSION_TYPE=wayland cargo test --lib host_screen -- --nocapture`
   - 结果：**8 passed, 0 failed**
   - 关键输出：`[Linux-X11] DISPLAY/XTEST unavailable in current env; skipping live X11 test`；`wayland_session_detection_distinguishes_wayland_from_x11`、`zpixmap_decoder_converts_bgrx_and_rgbx_using_visual_masks`、`synthetic_input_filter_consumes_expected_events_and_passes_real_input`、`x11_keysym_mapping_covers_alphanumeric_punctuation_and_navigation` 全部通过。
3. **真实 Xvfb X11 会话实机验证（含一轮复核整改后的二次复测）**：
   - 命令：`xvfb-run -a -s "-screen 0 1280x800x24 +extension XTEST +extension RANDR" env XDG_SESSION_TYPE=x11 cargo test --lib host_screen::linux::tests -- --nocapture --test-threads=1`
   - 结果：**5 passed, 0 failed**（`0.32s`）
   - 真实观测日志：
     - `[Linux-X11-live] primary display: id=x11-screen 1280x800`（XRandR 显示枚举成功）
     - `[Linux-X11-live] frame=1280x800, windows=1, apps=1`（创建并映射真实 X11 测试窗 `BotSeatX11TestWindow` 后，X11 `GetImage` 分条抓屏与 RGBA 解码成功，`list_visible_windows`、`list_running_apps`、`inspect_target` 与 `focus_app` 均真实命中该窗口）
     - `drive_key(" ", &["ctrl"])`（`Ctrl+Space`）与 `drive_key("C", &["ctrl"])`（带修饰键单字母小写归一化，避免误触发 `Ctrl+Shift+C`）均实测通过
     - `[Linux-X11-live] XInput2 synthetic-filter false_positives=0`（XInput2 全局监听安装、XTest `drive_move`/`drive_click`/`drive_key`/`drive_type`/`release_all_inputs` 真实注入、合成事件过滤零误触发接管并干净卸载）
     - `[Linux-X11-live] XInput2 positive EscapeKey delivery=true`（绕过 `SYNTHETIC_FILTER` 直接通过 XTest 注入 `XK_ESCAPE`，正向断言 XInput2 监听线程真实收到并投递 `UserInputEvent::EscapeKey`）
     - `ax_press` 显式返回 `ax_unsupported`，未静默降级为 Drive。

---

## 2. Windows 11 原生编译与交互会话 UI Automation 实机验证（`10.255.0.85`）

1. **Windows MSVC Clippy 与编译**：
   - 命令：`cargo clippy --lib -- --no-deps` 与 `cargo test --lib --no-run`
   - 结果：`host_screen/windows.rs`、`host_screen/mod.rs`、`host_screen/overlay.rs`、`host_bridge/mod.rs` **零告警**（`WINDOWS CLIPPY WARNINGS IN host_screen/host_bridge: NONE`）。
2. **交互式桌面会话（Session 2 `JACKSONZ\jackson`）实机 UI Automation 验收（含一轮复核整改后的二次复测）**：
   - 命令：通过一次性 `InteractiveToken` 任务在 `JACKSONZ\jackson` 会话运行 `botseat_desktop_lib-*.exe host_screen::windows::tests --nocapture --test-threads=1`
   - 结果：**3 passed, 0 failed**（`EXIT_CODE=0`，`0.91s`）
   - 真实观测日志：
     - `test host_screen::windows::tests::windows_oem_punctuation_and_vk_resolution_cover_shortcuts ... ok`（`- = [ ] ; ' , . / \` 等 11 个标点键与 `normalize_role_token` 校验通过）
     - `[Windows-live] COM IUIAutomation initialized PASS`（`UiaSession` 严格保证 `IUIAutomation` 先于 `CoUninitialize` 析构）
     - `[Windows-live] visible windows on primary display: 14`，`running apps: 13`
     - `[Windows-live] inspect_target(100,100): Some(TargetInspection { role: Some("Window"), title: Some("10.255.0.78 - 远程桌面连接"), app_name: Some("mstsc.exe"), secure: false })`
     - `[Windows-live] UIA list_ax_items count=8`（真实枚举创建窗口中的 UIA 控件树，自动识别 `BotSeatUiaSubmit`、`BotSeatLeftTextBtn` 按钮并将 `ES_PASSWORD` 密码框标记为 `secure: true`、`title: None`）
     - `[Windows-live] BS_LEFTTEXT non-password + combined idx=5 inspect PASS`（验证非 `Edit`/`RichEdit` 控件携带 `0x0020`（`BS_LEFTTEXT`）时不再被误判为密码框，且 `idx` 与 `role`/`title` 组合定位生效）
     - `[Windows-live] Real UI Automation list/inspect/redact/press/insert PASS`（实机通过 `HostScreenAxTarget { role: "AXButton", title: "BotSeatUiaSubmit" }` 定位并调用 `IUIAutomationInvokePattern::Invoke()`，通过 `IUIAutomationValuePattern::SetValue()` 向 `EDIT` 控件写入 `"HelloUIA"` 并回读验证一致）
   - 说明：由于本次验收期间远端 RDP 处于断开状态，主屏显示 ID 为 `WinDisc`，故 `BitBlt` 像素抓屏与 `WDA_EXCLUDEFROMCAPTURE` 实机断言沿用 `Spec 013.1` 验收记录，本次新增的 COM `IUIAutomation` 全链路、标点键映射与 `GetDpiForMonitor` / 物理坐标浮窗计算均已实测通过。

---

## 3. 本机 macOS 回归、前端与工程门禁

| 门禁项 | 命令 | 结果 |
| --- | --- | --- |
| `botseat-core` 协议兼容与 `supported: false -> unavailable` 单测 | `cargo test -p botseat-core host_bridge::machine_identity` | **3/3 PASS** |
| `botseat-host-bridge` 单元测试 | `cargo test -p botseat-host-bridge --lib` | **23/23 PASS** |
| 服务端与核心 Crate Clippy | `cargo clippy -p botseat-core -p botseat-host-bridge -p botseat-server --all-targets -- -D warnings` | **PASS（0 警告）** |
| Tauri 桌面端 macOS Clippy 与 `overlay` 单测（整改后复测） | `cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings && cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib host_screen::overlay` | **PASS（0 警告，2/2 PASS，含物理 HiDPI `pill_size` 与逻辑坐标浮窗定位断言；首轮亮屏期间全量 `host_screen` 5/5 PASS）** |
| 前端 TypeScript 类型检查与生产构建 | `pnpm --dir apps/desktop run build` | **PASS** |
| 前端 Vitest（含 `screenSupported: false` 禁用开关与提示测试） | `CI=1 pnpm --dir apps/desktop exec vitest run --pool=forks --poolOptions.forks.singleFork src/test/spec013-1-host-bridge.test.tsx src/test/document-job.test.tsx` | **19/19 PASS** |
| Rust 格式化与依赖合规 | `cargo fmt --all -- --check`、`cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check` & `cargo deny check licenses bans advisories` | **PASS** |

---

## 4. 独立 Agent 复核闭环记录

### 第一轮复核（No-Go：0 P0 / 4 P1 / 若干 P2）及全部整改落地

- **P1-1（`windows.rs` `ES_PASSWORD` 位冲突误脱敏）**：限定 `hwnd_is_password` 仅在 `is_win32_edit_class`（`Edit`/`RichEdit`）上检查 `ES_PASSWORD`（`0x0020`），并在 Windows 11 实机测试新增 `BS_LEFTTEXT` 按钮回归断言通过。
- **P1-2（`windows.rs` `find_app_window` 仅按 `pid` 命中不可见/1px 辅助窗）**：过滤 `width <= 1 || height <= 1` 辅助窗，且同时提供 `pid` 与 `app` 时优先匹配两者。
- **P1-3（`linux.rs` `drive_key` 丢弃空格键及大写字母修饰键）**：在 `.trim()` 之前显式处理 `" "` 空格键；带修饰键的单 ASCII 字母归一化为小写，防止 `drive_key("C", &["ctrl"])` 误注入 `Shift`；并在 Linux Xvfb 实测 `Ctrl+Space` 与 `Ctrl+C`。
- **P1-4（Linux 映射窗口/XInput2 正向投递证据与 `tasks.md` 状态同步）**：补充真实 X11 映射测试窗 `BotSeatX11TestWindow`、XInput2 正向 `EscapeKey` 投递断言并完成实机复测，同时同步 `tasks.md` 状态。
- **已一并修复的 P2**：`UiaSession` 析构顺序、`HostScreenAxTarget.idx` 与选择器组合定位、`OverlayDisplayBounds::pill_size` HiDPI 胶囊物理尺寸、Linux `InputMonitorHandle` `Drop` + `FD_CLOEXEC`、`build_keymap` 两遍扫描优先 col 0、`type_unicode_char` 错误检查与 25ms settle、Latin-1 扩展键与 `\r\n` 去重，以及 `design.md` 文档同步。

### 第二轮复核（Go：0 P0 / 0 P1）

- 复核 Agent 逐行核验了 `windows.rs`、`linux.rs`、`overlay.rs`、`design.md`、`tasks.md` 及第二轮双端实机复测日志，确认全部 4 个 P1 与实质性 P2 均已彻底修复，给出最终 **Go** 结论。
