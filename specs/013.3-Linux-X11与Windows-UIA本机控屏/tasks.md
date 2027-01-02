# 任务清单 - Linux X11 本机控屏与 Windows UI Automation 补齐（人话版）

状态：Done

## 这份文档是干什么的

这份任务清单把“Linux X11 本机控屏、Linux 非 X11 降级提示、Windows UI Automation、Windows HiDPI 与标点快捷键修复”拆成可逐步落地与验证的步骤，确保每一项都有代码证据和真实环境验证。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住（必须写清卡点）
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：Linux X11 原生本机控屏与非 X11 降级闭环

- [x] 1.1 扩展 `HostScreenCapability.supported` 协议并补齐非 X11 诚实上报与前端提示
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 给 `HostScreenCapability` 增加默认 `true` 的 `supported` 字段，让 `supported == false` 时 `effective_status()` 固定返回 `"unavailable"`；在 Tauri `host_bridge` 与前端 `CloudComputersSection.tsx` 透传 `screenSupported`，当为 `false` 时禁用开关并展示中英文提示。
  - 做完你能看到什么：旧版客户端 100% 兼容，Linux Wayland / 无头环境下不再误报 `needs_permission` 或误暴露 `HostScreen` 工具。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 2、`design.md` §3.2、§4.1
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/machine_identity.rs`
    - `apps/desktop/src-tauri/src/host_screen/mod.rs`
    - `apps/desktop/src-tauri/src/host_bridge/mod.rs`
    - `apps/desktop/src/lib/host-bridge.ts`
    - `apps/desktop/src/features/settings/CloudComputersSection.tsx`
    - `apps/desktop/src/i18n/{zh-CN,en-US}.ts`
  - 怎么算完成：新增单测通过，`tsc --noEmit` 与 Vitest 全绿。
  - 怎么验证：`cargo test -p botseat-core` 与 `pnpm --dir apps/desktop test -- --run`
  - 对应需求：`requirements.md` 需求 2
  - 对应设计：`design.md` §3.2、§4.1

- [x] 1.2 实现 Linux X11 原生 `HostScreenPlatform` 后端（`x11rb`）
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop/src-tauri/Cargo.toml` 为 Linux 添加 `x11rb = "0.13"`（启用 `randr`、`xtest`、`xinput`），完整重写 `apps/desktop/src-tauri/src/host_screen/linux.rs`，实现 X11/Wayland 会话探测、XRandR 显示枚举、`GetImage` RGBA 抓屏、EWMH 可见窗口/运行应用/`focus_app`/`inspect_target`、XTest 键鼠/拖拽/滚动/ASCII+Unicode 输入注入、合成事件过滤与 XInput2 全局非注入监听（支持 `Esc×2` 与 24pt 接管）。
  - 做完你能看到什么：Linux X11 桌面端不再是 stub，具备完整的本机屏幕抓取、隐私遮挡、Drive 操控与安全急停能力。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1、`design.md` §2.3.1、§6.3
  - 主要改哪里：
    - `apps/desktop/src-tauri/Cargo.toml`
    - `apps/desktop/src-tauri/src/host_screen/linux.rs`
  - 怎么算完成：Linux 平台编译、clippy 及 X11 单元/集成测试全部通过。
  - 怎么验证：在远端 Linux 调试机执行 `cargo clippy` 与 `cargo test`（含 Xvfb 实测）。
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §2.3.1、§6.3

---

## 阶段 2：Windows UI Automation、HiDPI 浮窗缩放与标点快捷键补齐

- [x] 2.1 实现 Windows 原生 COM `IUIAutomation` 后台无障碍与密码框严格脱敏
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop/src-tauri/Cargo.toml` 为 Windows 启用 `Win32_UI_Accessibility`、`Win32_System_Variant`、`Win32_UI_HiDpi`；在 `apps/desktop/src-tauri/src/host_screen/windows.rs` 落地 COM `IUIAutomation`（`CUIAutomation`），完整升级 `inspect_target`、`ax_press`、`ax_focus`、`ax_insert_text`、`list_ax_items`，支持坐标与 `HostScreenAxTarget` 选择器，严格屏蔽 `CurrentIsPassword` 密码框，不支持的模式返回 `ax_unsupported`。
  - 做完你能看到什么：Windows 后台无障碍可真实枚举并操作现代应用（Chromium/Electron/WPF/WinUI/Win32）控件，不再局限于传统 HWND 消息。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 3、`design.md` §2.3.2、§6.2
  - 主要改哪里：
    - `apps/desktop/src-tauri/Cargo.toml`
    - `apps/desktop/src-tauri/src/host_screen/windows.rs`
  - 怎么算完成：Windows MSVC 编译零警告，UIA 实机测试验证控件枚举、按目标查找/操作及密码框脱敏通过。
  - 怎么验证：在远端 Windows 11 调试机编译并运行 `host_screen::windows::tests`。
  - 对应需求：`requirements.md` 需求 3
  - 对应设计：`design.md` §2.3.2、§6.2

- [x] 2.2 修复 Windows HiDPI `scale_factor`、控屏浮窗物理/逻辑坐标定位与标点快捷键映射
  - 状态：DONE
  - 这一步到底做什么：在 `windows.rs` 使用 `GetDpiForMonitor` 读取真实显示器缩放系数，改造 `host_screen/mod.rs` 与 `overlay.rs` 按物理/逻辑坐标精准落位控屏边框与状态胶囊；同时补齐 `map_windows_vk` 的 OEM 标点键并增加 `VkKeyScanW` 回退，保证带修饰键的快捷键不丢修饰键。
  - 做完你能看到什么：Windows 高分屏下控屏边框紧贴显示器边缘、状态胶囊居中不偏移，`Ctrl+-`/`Ctrl+/` 等标点组合键准确生效。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 4、`design.md` §2.3.3
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/host_screen/windows.rs`
    - `apps/desktop/src-tauri/src/host_screen/mod.rs`
    - `apps/desktop/src-tauri/src/host_screen/overlay.rs`
  - 怎么算完成：本地与 Windows 编译、clippy 与单测全绿。
  - 怎么验证：`cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib` + Windows 实机测试。
  - 对应需求：`requirements.md` 需求 4
  - 对应设计：`design.md` §2.3.3

---

## 阶段 3：本地门禁、双端远端实机验证与独立 Agent 复核闭环

- [x] 3.1 执行本地全量代码检查、单元测试与前端测试
  - 状态：DONE
  - 这一步到底做什么：在工作树执行 `cargo fmt --all -- --check`、`cargo clippy`、`cargo test -p botseat-core`、`apps/desktop/src-tauri` 测试以及前端 `typecheck` 和 `vitest`。
  - 先依赖什么：1.1、1.2、2.1、2.2
  - 怎么算完成：零错误、零警告。
  - 怎么验证：实际命令输出全绿。
  - 对应需求：`requirements.md` 非功能需求 1

- [x] 3.2 在远端 Linux（`10.255.0.45`）与 Windows 11（`10.255.0.85`）调试机完成真实编译与实机业务测试验收，并落盘验收记录
  - 状态：DONE
  - 这一步到底做什么：同步最新代码至两台远端调试机的隔离验证目录，分别执行 Linux X11（Xvfb 实机抓屏/显示/窗口/XTest/XInput2）与 Windows 11（COM UIA/HiDPI/标点快捷键）编译与实机测试，并记录真实输出至 `docs/20270102-Linux-X11与Windows-UIA实机验收记录.md`。
  - 先依赖什么：3.1
  - 怎么算完成：双端真实编译与关键能力测试均有实测证据。
  - 对应需求：`requirements.md` 全部需求与成功定义

- [x] 3.3 执行 `sync-preview.sh` 合流验证、独立 Agent 复核（最多 2 轮）并回写任务与文档状态
  - 状态：DONE
  - 这一步到底做什么：同步改动到主目录 `local/preview`，委派独立 Agent 对全部代码与 Spec 逐项复核并完成整改，最终更新 `tasks.md`/`requirements.md`/`design.md` 状态。
  - 先依赖什么：3.2
  - 怎么算完成：独立 Agent 复核通过（0 P0 / 0 P1），所有门禁与实测证据闭环。
  - 对应需求：`requirements.md` 全部需求
