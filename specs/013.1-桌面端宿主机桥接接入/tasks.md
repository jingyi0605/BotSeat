# 任务清单 - 桌面端宿主机桥接接入与本机控屏原生闭环（人话版）

状态：Done

## 这份文档是干什么的

这份任务清单承接 [Spec 013](../013-本机屏幕控制与宿主机桥接/tasks.md) 中挂起/进行中的任务 **`4.3`** 与 **`5.4`**，按顺序把 `crates/botseat-host-bridge` 真正接入 Tauri v2 桌面端（`apps/desktop`），并打通机器人真实对话里的全部宿主机能力（`FP-090`/`091`/`092`/`095`/`098`；`FP-093`/`094` 继续 `DEFER`）。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部条件卡住（必须写清卡点，绝不伪造通过）
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：`botseat-host-bridge` 共享引擎补齐（`/v1/screen/*` 与动态能力心跳）

- [x] 1.1 扩展 `HostBridgeWorker` 接入 `ScreenController`（`/v1/screen/{voice-session,sync-frame,ax-list}`）与动态能力心跳、断连释放
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-host-bridge/src/worker.rs` 中为 `HostBridgeWorker` 增加 `.with_screen_controller(Arc<ScreenController>)`、动态更新 `screen_capability` 与触发即时心跳的能力，补齐 `/v1/screen/voice-session`、`/v1/screen/sync-frame`、`/v1/screen/ax-list` 分发，并在 worker 退出/断连/撤权时调用 `screen_controller.on_disconnect()`。
  - 先依赖什么：`Spec 013` 阶段 1～5 共享引擎已就绪
  - 开始前先看：`requirements.md` 需求 1、6、7；`design.md` §2.2、§3.1
  - 主要改哪里：`crates/botseat-host-bridge/src/worker.rs`、`crates/botseat-host-bridge/src/screen/controller.rs`、`crates/botseat-host-bridge/tests/screen_controller.rs`
  - 怎么算完成：`/v1/screen/*` 经 `HostBridgeWorker` 端到端分发测试通过，断连时 `shell_jobs.abort_all` 与 `screen_controller.on_disconnect` 均触发。
  - 怎么验证：`cargo test -p botseat-host-bridge`
  - 对应需求：`requirements.md` 需求 1、6、7
  - 对应设计：`design.md` §2.2、§3.1

---

## 阶段 2：真实对话宿主机工具链路与手动桥接后端闭环（`botseat-core` / `botseat-server` / `botseat-worker`）

- [x] 2.1 更新工具契约与三级静态注册表（严格遵守提示词与工具注入规范）
  - 状态：DONE
  - 这一步到底做什么：更新 `scripts/sync-tool-contracts.mjs` 并重新生成 `crates/botseat-core/assets/tool_contracts.json`（为 `Shell` 增加可选 `machineId`/`working_directory`/`block_until_ms`，补齐 `HostScreen` 契约并保持 `CopyToBox`/`CopyFromBox`/`RequestCookieOriginApproval`/`AwaitShell` 确定性输出）；在 `crates/botseat-core/src/tool_contracts.rs` 的 `IMPLEMENTED_BUILTIN_TOOLS` 注册这些工具（全部归 Tier 3，不改动 Tier 1 顶层工具数量）；确保 `botseat-core` 零平台 API。
  - 先依赖什么：无
  - 开始前先看：`docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`、`requirements.md` 需求 2、3、6
  - 主要改哪里：`scripts/sync-tool-contracts.mjs`、`crates/botseat-core/assets/tool_contracts.json`、`crates/botseat-core/src/tool_contracts.rs`
  - 怎么算完成：跨时区连跑两次同步脚本 SHA-256 一致；`cargo test -p botseat-core` 全绿；`cargo tree -p botseat-core --edges normal --depth 1` 无平台/网络/DB 依赖。
  - 怎么验证：`TZ=UTC node scripts/sync-tool-contracts.mjs && TZ=Asia/Shanghai node scripts/sync-tool-contracts.mjs && cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 2、3、6、非功能需求 1
  - 对应设计：`design.md` §1.3、§6.1

- [x] 2.2 在 `botseat-server` 实现手动桥接地址注册/直连转发与真实对话宿主机工具执行
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `crates/botseat-server/src/host_bridge/routes.rs` 增加 `POST /api/v0/machines`（及 `/api/v0/server-settings/machines` 别名）接收 `{ bridgeUrl }`，严格校验 HTTP/HTTPS 原点、探测目标桥接、防 `machine_identity_conflict` 并写入 `host_machines(transport='bridge', bridge_url=origin)`，并在 `HostMachinePublicView` 暴露 `bridgeUrl` 与在转发层支持 `bridge` 直连转发；
    2. 在 `crates/botseat-server/src/spec005/internal_tools.rs` 增强 `ListMachines`（完整在线/控屏/授权位），并真实实现 `Shell`（带 `machineId`）、`AwaitShell`、`CopyToBox`、`CopyFromBox`、`RequestCookieOriginApproval`（枚举 + `approval_requests(kind='host_action')` 审批门禁 + 本地提取零落盘）、`HostScreen`（仅个人空间，企业空间返回 `403 screen_space_unsupported`）。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 2、3、5、6、7；`design.md` §2.3.2、§2.3.3、§3.3.2
  - 主要改哪里：`crates/botseat-server/src/host_bridge/routes.rs`、`crates/botseat-server/src/spec005/internal_tools.rs`
  - 怎么算完成：服务端路由 Parity 测试零 404；手动桥接注册与直连转发、各宿主机工具在临时 PG17 上全部通过。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling --test spec013_host_bridge_e2e`
  - 对应需求：`requirements.md` 需求 2、3、5、6、7
  - 对应设计：`design.md` §2.3.2、§2.3.3、§3.3.2

- [x] 2.3 在 `botseat-worker` 挂载 Tier 3 宿主机工具并打通 `Shell(machineId)`、`CopyToBox`/`CopyFromBox` 与 `HostScreen` 多模态回图
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-worker/src/spec005/internal_tool_bridge.rs` 将 `CopyToBox`、`CopyFromBox`、`RequestCookieOriginApproval` 以及个人空间下的 `HostScreen` 挂载进 Tier 3 `builtin` 命名空间（`AwaitShell` 与 `Shell` 保持归属 `sandbox` 命名空间以严格满足 Spec 007.1 前缀与无沙箱目录契约）；在 `daemon_executor.rs::handle_tool_rich` 中对带 `machineId` 的 `Shell`/`AwaitShell` 走服务端宿主机作业，对 `CopyToBox`/`CopyFromBox` 通过 256 MiB 二进制流端点衔接沙箱文件读写，对 `HostScreen` 返回的嵌套 `result` 截图按原尺寸包装为多模态图片块。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`requirements.md` 需求 2、3、6；`design.md` §2.2、§2.3.2
  - 主要改哪里：`crates/botseat-worker/src/spec005/internal_tool_bridge.rs`、`crates/botseat-worker/src/spec005/daemon_executor.rs`
  - 怎么算完成：跨轮前缀缓存稳定性测试 `spec004_2_prefix_and_parity` 全绿，企业空间不暴露 `HostScreen`。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 2、3、6
  - 对应设计：`design.md` §2.2、§2.3.2、§6.1

---

## 阶段 3：Tauri v2 桌面端宿主机桥接运行时与 macOS/Windows 原生本机控屏（承接 Spec 013 任务 `4.3`）

- [x] 3.1 为 `apps/desktop/src-tauri` 添加 `botseat-core` / `botseat-host-bridge` 路径依赖并实现 `DesktopHostBridgeManager`
  - 状态：DONE
  - 这一步到底做什么：更新 `apps/desktop/src-tauri/Cargo.toml`（与独立 `Cargo.lock`）引入路径依赖，落地 `apps/desktop/src-tauri/src/host_bridge/{mod.rs,cookies.rs,local_bridge.rs}`：自动解析持久化硬件指纹 `machineId`、登录注册与重连长轮询、心跳、Chrome Cookie 本地解密（含 Windows DPAPI 密钥提供器）、`BrowserNetworkProviderEngine` + `NetworkConsentStore` + 5 秒网卡变化监听、可选本地 HTTP 桥接服务、应用退出清理以及 `main` 窗口受限 Tauri 命令。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1、3、4、5、7；`design.md` §2.3.1、§3.1、§3.3.1
  - 主要改哪里：`apps/desktop/src-tauri/Cargo.toml`、`apps/desktop/src-tauri/Cargo.lock`、`apps/desktop/src-tauri/src/host_bridge/*`、`apps/desktop/src-tauri/src/lib.rs`、`apps/desktop/src-tauri/src/prefs.rs`
  - 怎么算完成：`apps/desktop/src-tauri` 编译、clippy 与单元测试全绿；注册/轮询/网络共享/退出清理逻辑完整。
  - 怎么验证：`cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib && cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1、3、4、5、7
  - 对应设计：`design.md` §2.3.1、§3.1、§3.3.1

- [x] 3.2 实现 macOS 与 Windows 原生 `HostScreenPlatform`、防截屏控屏边框浮窗与高风险倒计时确认窗（关闭 Spec 013 任务 `4.3` 代码实现）
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop/src-tauri/src/host_screen/` 落地：
    1. `macos.rs`：macOS 屏幕录制/辅助功能 TCC 检测与引导、显示列表、原生截屏、`CGWindowList` 隐私窗口枚举、`CGEvent` 带专属标记键鼠注入与 `release_all_inputs`、被动 `CGEventTap` 全局非注入输入监听（`Esc×2` / 24pt 接管 / 键鼠中断）、`AXUIElement` 无障碍读写与密码框脱敏；
    2. `windows.rs`：Windows 显示枚举、Win32 GDI 截屏、`EnumWindows` 隐私窗口枚举、`SendInput` 带 `dwExtraInfo` 标记注入与 `release_all_inputs`、`WH_KEYBOARD_LL`/`WH_MOUSE_LL` 非注入监听、UI Automation / 窗口聚焦与密码框检测；
    3. `linux.rs`：编译回退实现；
    4. `overlay.rs` 与 `confirm.rs`：Tauri 防截屏浮窗（macOS `NSWindowSharingNone` + `NSPanel`；Windows `WDA_EXCLUDEFROMCAPTURE`）与 Fail-Closed 倒计时确认窗（注册窗口白名单 `"host-screen-overlay"` 与 `"host-screen-confirm"`）。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md` 需求 6；`design.md` §3.1、§6.3
  - 主要改哪里：`apps/desktop/src-tauri/src/host_screen/*`、`apps/desktop/src-tauri/src/window.rs`、`apps/desktop/src-tauri/src/lib.rs`
  - 怎么算完成：macOS 编译、clippy、单测全绿；窗口权限白名单隔离测试通过；Windows 平台实现完整清晰。
  - 怎么验证：`cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib && cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 6（`FP-090`）
  - 对应设计：`design.md` §3.1、§6.3

---

## 阶段 4：桌面端前端接入（认证联动、设置页开关/手动桥接/本机控屏、防截屏浮窗与确认窗 UI）

- [x] 4.1 搭建防截屏控屏边框浮窗与倒计时确认窗前端页面并接入 Vite 多入口
  - 状态：DONE
  - 这一步到底做什么：新建 `apps/desktop/screen-control-overlay.html` + `apps/desktop/src/surfaces/host-screen-overlay/` 与 `apps/desktop/screen-control-confirm.html` + `apps/desktop/src/surfaces/host-screen-confirm/`，并在 `apps/desktop/vite.config.ts` 增加多页入口；实现中英文文案、防截屏边框与状态胶囊（停止/恢复/`Esc×2`）及 4 类高风险倒计时确认窗（倒计时自动取消 + `Esc` 取消）。
  - 先依赖什么：3.2
  - 开始前先看：`requirements.md` 需求 6；`design.md` §3.1
  - 主要改哪里：`apps/desktop/screen-control-overlay.html`、`apps/desktop/screen-control-confirm.html`、`apps/desktop/src/surfaces/host-screen-overlay/*`、`apps/desktop/src/surfaces/host-screen-confirm/*`、`apps/desktop/vite.config.ts`
  - 怎么算完成：前端 `tsc --noEmit` 与 `pnpm build` 通过，两页面成功打包到 `dist/`。
  - 怎么验证：`cd apps/desktop && npx tsc --noEmit && pnpm build`
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §3.1

- [x] 4.2 联动认证会话与桌面设置页（网络共享开关、手动桥接地址与本机控屏管理）
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `apps/desktop/src/lib/host-bridge.ts` 与 `apps/desktop/src/stores/auth.ts` 接入 `configureHostBridge` / `stopHostBridge` / `getHostBridgeStatus` / `getBrowserNetworkSharingStatus` / `setBrowserNetworkSharing` / `getHostScreenStatus` / `setHostScreenEnabled` / `requestHostScreenPermission`，登录实时服务器自动启动桥接、登出/切服自动停止；
    2. 在 `apps/desktop/src/features/settings/BrowserNetworkSection.tsx` 启用真实的“共享此电脑的网络连接”开关（移除 `bn-share-disabled` 占位）；
    3. 在 `apps/desktop/src/features/settings/ServerSection.tsx` 与 `api-client.ts` 启用真实的“手动连接电脑桥接地址”（移除 `unimplemented` 占位），展示本机连接状态并在个人桌面空间提供本机屏幕控制开关与 macOS 权限引导按钮。
  - 先依赖什么：2.2、3.2、4.1
  - 开始前先看：`requirements.md` 需求 1、4、5、6；`design.md` §2.3.1、§2.3.3、§3.3.1
  - 主要改哪里：`apps/desktop/src/lib/host-bridge.ts`、`apps/desktop/src/lib/api-client.ts`、`apps/desktop/src/lib/demo-adapter.ts`、`apps/desktop/src/stores/auth.ts`、`apps/desktop/src/features/settings/BrowserNetworkSection.tsx`、`apps/desktop/src/features/settings/ServerSection.tsx`
  - 怎么算完成：`tsc --noEmit`、前端单测与构建全绿，两处原未实现占位均替换为真实交互。
  - 怎么验证：`cd apps/desktop && npx tsc --noEmit && pnpm test -- --run && pnpm build`
  - 对应需求：`requirements.md` 需求 1、4、5、6
  - 对应设计：`design.md` §2.3.1、§2.3.3、§3.3.1

---

## 阶段 5：全量自动化、真实对话端到端验收、独立 Agent 复核与状态回写（承接 Spec 013 任务 `5.4`）

- [x] 5.1 编写并运行真实对话宿主机全能力 PG17 端到端集成测试（`spec013_1_desktop_host_bridge_e2e`）
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-server/tests/` 新增端到端测试，在真实临时 PG17 上串联 `HostBridgeWorker` + `ScreenController` + `ChromeCookieCollector` + `BrowserNetworkProviderEngine` + 本地手动桥接服务 + `botseat-server` 内部工具接口，覆盖稳定 `machineId` 注册/心跳/长轮询、`ListMachines`、宿主机 `Shell`/`AwaitShell`、256 MiB 双向 `CopyToBox`/`CopyFromBox`、Chrome Cookie 枚举与审批提取、浏览器网络共享、手动桥接地址探测与直连、`HostScreen`（个人放行 + 企业 403）、`HostMachineGrant` 吊销即时杀死真实 OS 子进程树。
  - 先依赖什么：阶段 1～4 全部完成
  - 主要改哪里：`crates/botseat-server/tests/spec013_1_desktop_host_bridge_e2e.rs`
  - 怎么算完成：全部 PG17 集成测试与既有 `spec013_host_bridge_e2e`、`spec004_2_*`、`spec007_integration` 绿灯。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec013_1_desktop_host_bridge_e2e --test spec013_host_bridge_e2e --test spec004_2_tools_and_scheduling`
  - 对应需求：`requirements.md` 需求 1～7
  - 对应设计：`design.md` §7.2

- [x] 5.2 本机 macOS 真实端到端业务验收并形成验收记录（Windows 真机验证如实标注）
  - 状态：DONE
  - 验收记录：`specs/013.1-桌面端宿主机桥接接入/docs/20261225-实机端到端验收记录.md`
  - 这一步到底做什么：在本机 macOS 启动本地 `botseat-server`（配一次性临时 PG17）与真实 Tauri 桌面端，从真实聊天与设置页验证全部宿主机能力（注册、心跳、长轮询、宿主机 Shell、256 MiB 互传、Chrome Cookie 审批提取、共享本机网络开关、手动桥接地址、macOS 原生抓屏/隐私窗口/防截屏浮窗/倒计时确认窗/急停、吊销授权即时杀进程树），并输出验收记录 `docs/20261225-实机端到端验收记录.md`；将缺少 Windows 真机的验证项单独诚实标为 `BLOCKED`。
  - 先依赖什么：5.1
  - 主要改哪里：`specs/013.1-桌面端宿主机桥接接入/docs/20261225-实机端到端验收记录.md`
  - 怎么算完成：macOS 全链路实机证据完整记录，所有未实测项（如 Windows 真机）清晰标注。
  - 对应需求：`requirements.md` 需求 1～7、非功能需求 2
  - 对应设计：`design.md` §7.3

- [x] 5.3 Windows 真机本机控屏与 DPAPI 实机验收
  - 状态：DONE
  - 验收结果：已在远程 Windows 11 真机（`10.255.0.85` / `JACKSON-HOME`，`rustc 1.94.0`）交互式 RDP 会话（Session 2 `rdp-tcp#0`）下完成全量实机验证：`botseat-desktop.exe` 原生编译、4 项 `windows 0.61` 编译修复、真实 Win32 GDI `BitBlt` 截屏（`1710×1072`，1,765,826 非黑像素）、`SendInput` 光标精准移动与 `WH_KEYBOARD_LL`/`WH_MOUSE_LL` 注入过滤零误报、`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`（`0x00000011`）、交互式 `current_user` DPAPI 32 字节往返、本机真实 Chrome `Local State` DPAPI 解密、Chrome 10 个 Origin 枚举及 `MachineGuid` + 手动桥接 `cmd.exe` Shell（详见 `docs/20261225-实机端到端验收记录.md` §2.2）。
  - 先依赖什么：3.1、3.2、真实 Windows 设备
  - 对应需求：`requirements.md` 需求 3、6、非功能需求 2.2
  - 对应设计：`design.md` §7.3、§8.2

- [x] 5.4 独立 Agent 复核闭环（最多 2 轮）、工程门禁全检与回写 Spec 013 / 对账总表
  - 状态：DONE（Round 1 `858cfc1a-e1d7-4526-975f-fbab54b92525` 发现 4 P0 / 5 P1 / 3 P2 并已全量整改；Round 2 `dd475a6c-a939-41fc-9035-6dcfb79aae40` 逐项核盘裁决 **Go**〔0 P0 / 0 P1〕）
  - 这一步到底做什么：执行全套 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings`、`cargo deny check`、PG17 集成测试与前端校验；委派独立 Agent 进行复核（最多 2 轮并整改所有发现的问题）；同步更新 `specs/013-本机屏幕控制与宿主机桥接/tasks.md`（任务 `4.3`/`5.4`）、`specs/013.1-桌面端宿主机桥接接入/tasks.md` 与 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`（`FP-090`/`091`/`092`/`095`/`098`）。
  - 先依赖什么：5.1、5.2
  - 主要改哪里：`specs/013-本机屏幕控制与宿主机桥接/tasks.md`、`specs/013.1-桌面端宿主机桥接接入/tasks.md`、`specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 怎么算完成：独立 Agent 复核通过（0 P0 / 0 P1），所有门禁命令绿灯，文档状态全部准确回写。
  - 对应需求：`requirements.md` 全部需求与成功定义
  - 对应设计：`design.md` 全文
