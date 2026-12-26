# 设计文档 - Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web

状态：Ready for Review

关联文档：[Spec 概览](README.md)、[需求文档](requirements.md)、[任务清单](tasks.md)、[设计语言与 Token 规范](docs/design-system-and-tokens.md)、[IPC 与界面施工契约](docs/ipc-and-ui-contracts.md)

## 1. 概述

### 1.1 目标

- 构建基于 **Tauri v2（100% Rust 原生宿主，延续应用标识 `dev.botseat.desktop`）+ macOS 26+ 原生 `NSGlassEffectView` 液态玻璃混合架构** 的跨平台桌面端（`apps/desktop`），在实现 `10–25 MB` 安装包、`< 500 ms` 冷启动与 `80–150 MB` 空载内存的同时，严格界定原生玻璃与 CSS 毛玻璃分层、提供运行时关闭开关与旧版 Electron 数据可重入迁移，并完整交付 `ScreenBot`、`BotDock`、离线耐用发送、系统托盘、一键本地部署与 `FP-100` 桌面辅助能力。
- 用全新精简的 **React 19 + Vite + Tailwind CSS v4** 前端（以首屏耗时、包体积预算、零重复模块与清晰依赖边界验收，取消僵化文件数指标）统一承接桌面端与 `worker` 容器（`docker/worker.Dockerfile`）托管的桌面/移动 Web 端，避免维护两套 UI 代码，并彻底执行企业空间隐藏模型设置、只读 Token 用量与断连不回退守卫。
- 在 `crates/botseat-server` 中实现安全前置的静态 Web 托管模块（`web_static.rs`）与可信反代 `effectiveOrigin` 校验，让用户在任意桌面或移动浏览器中免填服务器地址直连登录并适配 `100dvh` 与异形屏安全区。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-083`）：Tauri v2 轻量宿主与 macOS 26 原生液态玻璃混合架构
- `requirements.md` 需求 2（`FP-084`）：极简前端核心业务完整界面与中英文全量 i18n
- `requirements.md` 需求 3（`FP-085`）：全格式富媒体预览与双槽原子离线耐用发送队列
- `requirements.md` 需求 4（`FP-086`）：`ScreenBot` 全局快捷键截屏问答与听写浮窗
- `requirements.md` 需求 5（`FP-087`）：悬浮 `BotDock` 常驻小窗与全局文件拖拽投放
- `requirements.md` 需求 6（`FP-088`）：一键本地部署、托盘管理、断点续传与摘要/签名校验下载、系统代理、OAuth 回调与自更新
- `requirements.md` 需求 7（`FP-089`）：服务端托管 Web 端、免地址登录与移动浏览器 `dvh`/安全区适配
- `requirements.md` 需求 8（`FP-100`）：桌面端 Tailscale 管理 IPC、链接图标抓取（`link-favicons`）与“用其他应用打开”（`open-asset`）
- `requirements.md` 非功能需求 1 ～ 3（性能体积预算、可靠性与安全边界、可维护性与架构依赖边界）

### 1.3 技术约束

- **桌面端原生宿主与包身份**：Rust（Edition 2024，MSRV `1.86+`）、`tauri` v2（延续应用 ID `dev.botseat.desktop`；启动阶段优先评估 Tauri 2.12 内置液态玻璃 PR 稳定性；`macos-private-api`、`tray-icon`、`protocol-asset`）、`tauri-plugin-global-shortcut`、`tauri-plugin-notification`、`tauri-plugin-deep-link`、`tauri-plugin-single-instance`、`tauri-plugin-autostart`、`tauri-plugin-updater`（桌面应用自身自更新的唯一执行机制）、`objc2` / `objc2-app-kit` / `objc2-foundation` / `objc2-core-graphics`、`windows` crate、`reqwest`（`rustls-tls`）、`sha2`、`ed25519-dalek`、`keyring`。
- **macOS `Info.plist` 与 `entitlements` 必选清单**：
  - `CFBundleIdentifier`：固定延续 `dev.botseat.desktop`；
  - `Info.plist` 权限与网络策略：`NSMicrophoneUsageDescription`（实时语音与 `ScreenBot` 听写）、`NSLocalNetworkUsageDescription`（局域网自托管服务端发现与连接）、`NSAppTransportSecurity`（配置 `NSAllowsLocalNetworking: true` 及局域网/自托管明文 HTTP 连接允许策略，确保 `http://127.0.0.1` 与局域网私网 IP 实例直连不被 ATS 拦截）；
  - `entitlements`（Developer ID 硬化运行时，非沙盒）：`com.apple.security.device.audio-input = true`（麦克风音频输入）、`com.apple.security.network.client = true`、`com.apple.security.network.server = true`（OAuth 本地回环回调），必要时仅按最小范围配置硬化运行时项。
- **极简同源前端**：React 19、TypeScript 5、Vite 8（`base: "./"`，代码分包与按需懒加载）、Tailwind CSS v4（`@tailwindcss/vite`）、`@radix-ui` 轻量无障碍原语、`lucide-react`；富媒体引擎按需分包：`streamdown` + `@streamdown/{cjk,math,mermaid}`、`katex`、`mermaid`、`shiki`、`pdfjs-dist`、纯 JS/WASM 表格解析与 `mammoth`、`@novnc/novnc`、WebAudio + `libopus-wasm`（实时语音）、`maplibre-gl`。取消硬性文件数量红线，改以首屏加载耗时、首屏 JS（gzip）`< 250 KB`、`/app/web` `< 15 MB`、零重复模块与清晰依赖边界（CI 静态依赖环检测）作为验收标准。
- **录音格式自适应策略**：所有基于 `MediaRecorder` 的录音入口（语音备忘录与 `ScreenBot` 听写）启动前通过 `MediaRecorder.isTypeSupported` 探测：优先 `audio/webm;codecs=opus` / `audio/webm`，在 macOS 14/15 旧 WebKit 不支持时自动回退 `audio/mp4`（与 `Spec 008` 转写端点完全兼容），并随上传透传实际 `mimeType`。
- **服务端静态托管**：Rust `crates/botseat-server/src/web_static.rs`（基于 `axum` + `tokio::fs` + `mime_guess`），在 `docker/worker.Dockerfile` 中增设 `web-build` 独立阶段（仅安装 Node/Bun 构建前端静态产物，零桌面二进制依赖）并拷贝至 `/app/web`，默认设置 `BOTSEAT_WEB_ROOT=/app/web`。
- **本地部署与更新器职责分工**：复用 `Spec 003` 单静态二进制 `botseat`（`botseat.exe`），按 `--sandbox=none|docker|local-vm|e2b|daytona|boat|wuying` 自适应编排（`docker` 为 `worker` + `computer` 双容器，`none`/云沙箱为 `worker` 单容器，按需 `caddy` 及个人模式 `voice-local`）。**`VerifiedDownloader`** 专职负责独立静态 `botseat` CLI 载体与托管引擎资产的 HTTP Range 断点续传 + SHA-256 + Ed25519/Sigstore 校验换版；桌面端应用自身自更新统一交由 **`tauri-plugin-updater`** 单一通道闭环执行，不重复造两套应用更新器。
- **认证、企业双仓与 Demo 模式边界**：个人空间支持 Cookie/Bearer 令牌（桌面端：正式签名 Release 包以单条目聚合存 OS Keyring `dev.botseat.desktop` / `auth-sessions-v1`，开发态及未签名/ad-hoc 签名 macOS 产物存应用内部 `0600` 文件 `<appData>/auth-sessions.json`；托管 Web 端存 `localStorage`）；企业空间严格遵守双仓规范，纯按新代 BotSeat Hub 单前缀协议对接（不维护老版 OutcomeGo Hub 过渡分支），全端隐藏模型设置并强制断连暂停。并行开发与离线视觉评审期间允许通过 `apps/desktop/src/lib/demo-adapter.ts` 提供独立可切换的 `DemoAdapter` 夹具层（位于 `ApiClient`/`HostBridge` 之后、默认关闭），严禁在业务页面内写 `if (demo)` 分支。
- **分发方式**：macOS 走 Developer ID 签名 + Apple Notarization 公证 DMG/ZIP；Windows 走 NSIS 安装包；Linux 走 AppImage/deb。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph DesktopApp["apps/desktop（Tauri v2 跨平台桌面端）"]
        subgraph RustHost["Rust 原生宿主 (src-tauri)"]
            Glass["glass_host\nmacOS 26 NSGlassEffectView\nmacOS 14/15 NSVisualEffectView\nWindows Mica/Acrylic"]
            WinMgr["window_manager\n主窗体 / ScreenBot / BotDock\n控屏浮层预留挂载"]
            Shortcuts["shortcuts & input_hook\n双Command和弦 / Fn监听 / 全局键"]
            DragMon["global_drag\n跨应用文件拖拽 & File Promise"]
            Journal["durable_send\n双槽原子日志 .a/.b + Staging"]
            Deploy["local_deploy & tray\n单静态 botseat CLI 编排\n托盘 / 关窗常驻 / 系统代理"]
            Downloader["verified_downloader\n仅负责 CLI 载体与托管引擎资产\nHTTP Range + SHA-256 + 验签"]
            OAuthUpd["plugin_oauth & tauri-plugin-updater\n127.0.0.1 回环 / botseat:// / 应用自更新"]
            DesktopAux["desktop_aux (FP-100) & migration\nTailscale IPC / link-favicons / open-asset\n旧版 Electron 本地数据可重入迁移"]
        end

        subgraph WebViews["多窗口隔离 WebView（同源极简 React 19 前端）"]
            MainWV["main WebView（唯一持会话态）\n核心业务 / 富媒体 / VNC / 实时语音"]
            ScreenWV["screenbot WebView（无账号凭据）"]
            DockWV["botdock 3 表面（无账号凭据）\ndock / invitation / composer"]
        end
    end

    subgraph WorkerContainer["worker 容器（Spec 004）"]
        Static["web_static.rs\nBOTSEAT_WEB_ROOT=/app/web\n路径防穿越 + 分层缓存"]
        Origin["auth_request.rs\neffectiveOrigin 反代校验"]
        Api["/api/v0/* REST + SSE + WS"]
    end

    Browser["桌面浏览器 / 移动浏览器\n(iOS Safari / Android Chrome)\n免地址登录 + 100dvh 安全区"]
    Cli["单静态二进制 botseat CLI\n(Spec 003 双容器编排)"]

    RustHost --> WebViews
    Deploy --> Cli
    Downloader -.下载校验.-> Cli
    MainWV <--> Api
    Browser <--> Static
    Browser <--> Origin --> Api
```

#### macOS 26 原生液态玻璃多窗口分层合成结构

```mermaid
flowchart TB
    NSWin["NSWindow / NSPanel (transparent = true, titleBarStyle = Overlay)"]
    Container["NSGlassEffectContainerView（同窗体原生玻璃融合容器）"]
    SidebarGlass["NSGlassEffectView (style = Regular)\n仅挂载于：侧边栏底板 / 标题栏 / 窗体框架"]
    DockGlass["独立浮窗 NSGlassEffectView (style = Clear/Regular)\n悬浮 BotDock / ScreenBot / 控屏确认窗"]
    OverlayWK["透明 WKWebView (html/body/#root transparent)\n正文高对比度内容区 + 页内底部浮动胶囊/页内弹窗（CSS 毛玻璃或独立 NSPanel）"]

    NSWin --> Container
    Container --> SidebarGlass
    Container --> DockGlass
    NSWin --> OverlayWK
```

核心设计原则：

1. **玻璃与内容严格分层（规避下层原生玻璃分层陷阱）**：原生 `NSGlassEffectView` **仅用于主窗体侧边栏、标题栏、窗体框架以及独立浮窗（悬浮 `BotDock`、`ScreenBot` 浮窗、控屏确认窗）**。**页内底部浮动胶囊与页内弹窗**严禁复用主窗体底层 `NSGlassEffectView`（因为位于 `WKWebView` 下层的原生玻璃无法折射位于其上层的 Web 内容，且会被不透明正文层遮挡），统一改为 Web 层 CSS 毛玻璃（`backdrop-filter: blur(...)` + 半透明语义色）或按需拆为独立 `NSPanel`；消息正文流、代码/Markdown/PDF/Excel 预览区与 VNC 画布使用清晰通透的高对比度内容层，绝不让文字直接叠加在杂乱的实时桌面折射背景上。同时内置运行时玻璃关闭开关，遇系统新版本兼容性风险可一键降级兜底。
2. **多窗口凭据最小化隔离**：`main` 窗体是唯一持有登录会话与调用 `botseat-server` 业务 API 的窗口；`screenbot` 浮窗、`botdock`（`dock`/`invitation`/`composer`）三表面使用独立 WebView 存储分区且无法访问 OS Keyring 或发送认证请求，全部投递与听写转写均通过 Rust 宿主做身份/载荷校验与附件 Staging 后转发给 `main` 窗体执行。
3. **单一前端、双态运行**：`apps/desktop/src` 通过统一 `HostBridge` 抽象和 `isHostedWebMode()` 入口识别 Tauri 桌面态与浏览器托管 Web 态，业务组件零重复实现。

### 2.2 模块职责

| 模块 | 所在路径 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- | --- |
| 原生液态玻璃引擎 | `apps/desktop/src-tauri/src/glass/` | 评估并集成 Tauri 2.12 原生玻璃或 `objc2-app-kit`：macOS 26+ 仅在侧边栏/标题栏/框架与独立浮窗挂载 `NSGlassEffectView` 并支持运行时关闭开关；macOS 14/15 降级 `NSVisualEffectView`；Windows 挂载 Mica/Acrylic | `GlassSurfaceSpec`、窗口句柄、缩放比与内容偏移、关闭开关 | 原生窗口材质层与动态布局更新 |
| 存量数据迁移器 | `apps/desktop/src-tauri/src/migration.rs` | 旧版 Electron 数据一次性可重入迁移（`durable-send-files`、`durable-send-journal`、`bot-dock-settings.json` 与旧登录态/服务器地址） | 旧版 Electron 用户数据目录 | 迁移后的 Tauri 数据文件、只读备份与幂等迁移标记 |
| 窗口与托盘监管 | `apps/desktop/src-tauri/src/window.rs`, `tray.rs` | 管理单实例唤回、主窗体关窗常驻、Windows `WM_QUERYENDSESSION` 关机放行、托盘菜单 1.5s 超时同步与首次关窗提示 | 系统生命周期事件、本地栈状态、语言设置 | 窗口显隐、托盘菜单动作与深链导航 |
| ScreenBot 宿主 | `apps/desktop/src-tauri/src/screenbot/` | 双修饰键和弦 / `Fn` 监听、全局快捷键冲突校验、指针屏幕抓取、后台 PNG/JPEG 编码、透明点击穿透 `NSPanel` 生命周期与 2 分钟闲置回收 | 快捷键信号、主窗体 Roster、浮窗草稿/录音 | `ScreenBotShot`、Staging 引用投递与转写回执 |
| BotDock 宿主 | `apps/desktop/src-tauri/src/botdock/` | 三表面非激活浮窗管理、多屏锚点伸缩、光标轮询拖拽、定时隐藏持久计时、全局文件拖拽与 File Promise 安全读取、魔数 MIME 校验 | 主窗体 `BotDockState`、全局拖拽事件、拖放文件 | 胶囊/邀请态/快捷面板联动与 Staging 投递 |
| 耐用发送存储 | `apps/desktop/src-tauri/src/durable_send.rs` | 按 `accountScope` 哈希分片维护 `.a.json`/`.b.json` 双槽原子日志与独立附件 Staging 文件生命周期 | 待发送条目、附件字节流、确认/取消事件 | 崩溃可恢复发送队列与 Staging 文件引用 |
| 本地部署与运维 | `apps/desktop/src-tauri/src/local_deploy/` | 驱动单静态 `botseat` CLI 执行 `bootstrap`、双容器状态/日志/重启、资源/自启/代理配置、Windows 盘符探测、系统代理读取与确定性 `aho-corasick` 口令脱敏 | 前端部署/运维请求、CLI stdout NDJSON | 实时进度事件、结构化运维快照与脱敏诊断包 |
| 断点续传校验下载器 | `apps/desktop/src-tauri/src/downloader.rs` | 专职负责独立 `botseat` CLI 载体与托管引擎资产的 `.part` HTTP Range 断点续传、`If-Range`、SHA-256 与 Ed25519/Sigstore 验签及原子换版 | 下载清单 URL、目标路径、期望摘要与公钥 | 已验证落盘的 CLI 或引擎资产 |
| OAuth 与自动更新 | `apps/desktop/src-tauri/src/plugin_oauth.rs`, `updater.rs` | `127.0.0.1:<port>/callback` 一次性回环服务器、`botseat://` 深链路由；统一通过 `tauri-plugin-updater` 承接桌面端应用 `stable`/`beta` 更新探测、验签安装与错误分类 | OAuth 启动请求、深链 URL、更新轨道 | 插件认证结果、深链导航事件、`DesktopUpdateSnapshot` |
| 桌面辅助能力（`FP-100`） | `apps/desktop/src-tauri/src/{tailscale.rs,link_favicons.rs,open_asset.rs}` | Tailscale CLI 管理 IPC、带 SSRF 防护与缓存的链接图标抓取（`link-favicons`）与受控外部应用打开附件（`open-asset`） | 前端 IPC 请求、URL 或附件标识 | Tailscale 状态、安全图片图标数据或系统外部打开结果 |
| 极简同源前端 | `apps/desktop/src/` | React 19 + Vite + Tailwind CSS v4 业务界面、状态同步（SSE/长轮询）、企业空间守卫、自适应录音格式探测、全格式懒加载富媒体预览、VNC/实时语音与移动 `dvh` 响应式 | HTTP/SSE/WS 数据、Tauri IPC 或 Web API | 完整用户交互界面与静态 Web 产物 |
| 服务端静态托管 | `crates/botseat-server/src/web_static.rs`, `auth_request.rs` | 在 `axum` 鉴权前安全托管 `BOTSEAT_WEB_ROOT`、防穿越/屏蔽内部文件、分层缓存、计算可信反代 `effectiveOrigin` | HTTP 请求与代理转发头 | 静态文件响应、`404` 或可信 Origin 上下文 |

### 2.3 关键流程

#### 2.3.1 macOS 26+ 原生液态玻璃窗口装配、坐标校准与降级流程

1. **启动前置评估与能力探测**：在阶段 1 率先评估 Tauri 2.12 内置液态玻璃 PR 稳定性；窗体创建后（`main` 及独立浮窗 `botdock-*`、`screenbot`、`Spec 013` 控屏确认窗），Rust 宿主调用 `glass::detect_platform_capability()` 读取操作系统版本、辅助功能“降低透明度（Reduce Transparency）”以及**运行时玻璃关闭开关**（`desktop-prefs.json` 中的 `disableNativeGlass` 或环境变量 `BOTSEAT_DISABLE_NATIVE_GLASS=1`）：
   - **开关关闭、降低透明度开启，或处于 macOS 14/15**：跳过 `NSGlassEffectView`；若为 macOS 14/15 且未禁用透明，挂载 `NSVisualEffectView`（侧边栏 `NSVisualEffectMaterialSidebar`，独立浮窗 `NSVisualEffectMaterialHudWindow`，`NSVisualEffectBlendingModeBehindWindow`）；若开关关闭或降低透明度开启，直接回退纯色/CSS 安全表面；
   - **macOS 26+ 且允许原生玻璃**：选择 `GlassBackend::AppKitLiquidGlass`，在主线程 `MainThreadMarker` 下通过 `objc2-app-kit` 构造 `NSGlassEffectContainerView` 并插入 `NSWindow.contentView` 底层，**仅挂载侧边栏、标题栏、窗体框架及独立浮窗的 `NSGlassEffectView`**，透明 `WKWebView`（`drawsBackground = false`）置于其上；页内底部浮动胶囊与页内弹窗统一由 Web 层 CSS 毛玻璃渲染（或独立 `NSPanel`），不复用底层原生玻璃；
   - **Windows 11 (Build >= 22621)**：通过 Win32 `DwmSetWindowAttribute` 启用 `DWMSBT_MAINWINDOW`（Mica）或 `DWMSBT_TRANSIENTWINDOW`（Acrylic，浮窗）；老版本 Windows 与 Linux 自动回退主题 CSS 背景。
2. **坐标同步与三元校准公式**：前端在首屏及布局变更（如侧边栏折叠/展开、宽度拖动、WebView 缩放变化）时，通过 `glass_sync_regions` 上报 CSS 逻辑像素矩形列表（仅限 `sidebar`/`titlebar`/`window_frame`）。Rust 宿主读取当前 `WKWebView` 的缩放系数 `webview_zoom`（`pageZoom`）及 WebView 在窗口 `contentView` 内的原点偏移 `(content_offset_x, content_offset_y)`，按 AppKit 左下角逻辑点坐标系执行完整校准：
   - `x_appkit = content_offset_x + x_css * webview_zoom`
   - `w_appkit = width_css * webview_zoom`
   - `h_appkit = height_css * webview_zoom`
   - `y_appkit = content_height - (content_offset_y + (y_css + height_css) * webview_zoom)`（若 `contentView.isFlipped() == true` 则直接取 `content_offset_y + y_css * webview_zoom`）
   所有值在写入 `NSGlassEffectView.frame` 前执行有限性检查与窗口内容边界钳制，复用既有子视图平滑更新 `frame` 与 `cornerRadius` 并同步 `NSAppearance`（浅色/深色），避免重绘白闪与 macOS 26/27 跨屏 DPI 切换崩溃。
3. 托管 Web 模式下该 IPC 自动为空操作，前端 CSS 自动切换到半透明通透毛玻璃降级样式（`backdrop-filter: blur(...)`）。

#### 2.3.1a 旧版 Electron 本地数据一次性可重入迁移流程

1. 桌面端启动完成基础目录初始化后，检测 `<appData>/migration-electron-v1.json` 标记；若已标记 `status = "completed"` 则毫秒级跳过。
2. 若检测到旧版 Electron 桌面端数据目录中存在以下资产，按固定顺序执行幂等可重入迁移（每项迁移前记录源 SHA-256，迁移完成写入分项检查点，中途中断重启从断点续迁，绝不覆盖新目录中已产生的新条目）：
   - `durable-send-files` → 拷贝至新 `<appData>/durable-staging/` 并验证字节大小与摘要一致；
   - `durable-send-journal` → 解析旧版耐用发送日志，映射转换为双槽原子格式写入 `<appData>/durable-send/<scopeHash>.a.json`（保留原 `nonce` 与待发附件引用，确保覆盖升级后草稿与待发消息不静默丢失）；
   - `bot-dock-settings.json` → 迁移为 `<appData>/botdock-settings.json`（保留 `enabled`、`position`、`hiddenUntil`）；
   - 旧登录态/服务器地址记录 → 迁移已保存的服务器地址与空间偏好至新配置（旧版会话令牌按 `Spec 002` 裁决允许失效并引导用户重新登录，绝不遗失服务器配置与待发队列）。
3. 全部项目校验通过后写入 `migration-electron-v1.json`（`status = "completed"`），保留旧源目录为只读备份不立即删除，保障异常可回溯。

#### 2.3.2 `ScreenBot` 截屏、听写与安全投递流程

1. 全局快捷键（macOS 双修饰键和弦由 Rust `CGEventTap` 被动监听，无输入监控权限时自动降级为低频修饰键状态轮询；Windows/Linux 走 `tauri-plugin-global-shortcut`）触发 `ScreenBotController::take()`。
2. 守卫校验：距上次触发 `< 300 ms` 合并丢弃；若浮窗正在入场动画期（`< 1,650 ms`）忽略；若无已登录 `accountScope` 或 Bot 名单为空则聚焦主窗体提示；macOS 校验录屏权限，未授权则弹窗引导跳转系统设置。
3. 若浮窗已可见（用户二次触发重拍），将浮窗透明度置 `0` 并等待 `80 ms` 消隐，中止旧截图未完成的 PNG 编码，保留现有草稿文本。
4. 并行预热浮窗（冷启动加载 `/screenbot.html`）与抓取光标所在显示器原始 BGRA 位图；快速编码 90% 质量预览 JPEG 通过 IPC 推送 `screenbot:shot`（含逻辑宽高、WorkArea 坐标、最新 Roster 与草稿）。
5. 浮窗首帧就绪回传 `screenbot:ready(shotId)` 后，宿主解除隐藏并以非激活 `NSPanel` 展示（默认点击穿透，仅鼠标位于交互控件区时由前端调用 `screenbot:interactive(true)` 放行事件），同时后台线程池启动无损 PNG 编码（若输出 `> 24 MiB` 自动降级 JPEG 92%）。
6. 若用户按住 `Fn` 键或点击麦克风听写，浮窗在启动录音前调用 `MediaRecorder.isTypeSupported` 探测格式（优先 `audio/webm;codecs=opus` / `audio/webm`，在 macOS 14/15 旧 WebKit 自动回退 `audio/mp4`），录得音频（`<= 25 MiB`）并携带真实 `mimeType` 调用 `screenbot:transcribe`，宿主校验 `shotId` 属于当前会话且单并发互斥后转发给 `main` 窗体调用 `/api/v0/transcriptions`（`Spec 008` 已兼容 `audio/webm` 与 `audio/mp4`）返回转写文本。
7. 用户点击发送时，宿主等待后台编码完成、将图片字节直接写入耐用发送 Staging 目录（零二次跨 WebView 拷贝），携带 `nonce = "screenbot-<shotId>"` 通知 `main` 窗体写入 `DurableSendJournalStore` 并投递；`main` 窗体回执失败（非超时）时立即清理 Staging 文件。浮窗关闭后若 2 分钟未再用，自动销毁 WebView 回收内存。

#### 2.3.3 悬浮 `BotDock` 三表面协同与全局拖拽 File Promise 流程

1. 开启 `BotDock` 且 `main` 窗体推送非空 `BotDockState` 后，Rust 宿主创建 `dock` 紧凑胶囊（`NSPanel` / `toolbar`，不可夺焦、跨全空间/全屏可见）并预热隐藏态 `invitation`（拖拽邀请态）与 `composer`（快捷发送面板，仅此表面 `focusable = true`），三个表面在 macOS 26 均挂载原生 `NSGlassEffectView`。
2. 紧凑胶囊依据 `BotDockState` 渲染未读红标、待决策/待办黄标、待评审蓝标与运行中脉冲，宽度变化时依据屏幕左/右半区锚点向内延展，并钳制在当前显示器 `workArea` 内；显示器拔除或缩放变化时自动重算归位。
3. Rust 原生 `GlobalDragMonitor`（macOS 基于辅助功能/贴边透明原生 `NSDraggingDestination` 目标窗体，Windows 基于指针与 Shell 拖拽图像检测）探测到跨应用拖起文件（或主窗体触发拖起提示）时，立即显示居中对齐的液态玻璃 `invitation` 邀请窗体并隐藏紧凑胶囊；拖离延迟 `80 ms` 后平滑还原。
4. 用户在任意 `BotDock` 表面松手拖放文件时：
   - 普通文件按路径读取，macOS File Promise 经原生 `NSFilePromiseReceiver` 异步兑现到权限 `0700` 临时目录；
   - 宿主以 `O_RDONLY | O_NOFOLLOW` 读取每个文件，校验文件名不含路径分隔符或 `..`，校验单批 `<= 10` 个且总大小 `<= 200 MiB`，通过文件头魔数嗅探真实图片类型（`png`/`jpeg`/`gif`/`webp`）；
   - 自动弹出位于胶囊上方或下方的 `composer` 面板并挂载文件；发送时写入 Staging 目录，仅传递元数据引用与 `nonce` 给 `main` 窗体走耐用队列发送（支持普通聊天模式与 Outcome 目标接单模式切换）。

#### 2.3.4 双槽原子耐用发送队列（`DurableSendJournalStore`）流程

1. `main` 窗体提交新消息（来自主聊天框、`ScreenBot` 或 `BotDock`）时，先将附件字节写入 `<appData>/durable-staging/<stagingId>.bin`（`0600` 权限，若已由浮窗 Staging 则直接复用引用）。
2. 调用宿主 `durable_send_write(accountScope, journal)`：宿主按 `accountScope` 串行排队，将 `generation = prev + 1` 与序列化载荷写入 `<scopeHash>.{a|b}.json.next`（`generation % 2` 轮换槽位）→ `0600` 权限 → `file.sync_all()` → 原子 `rename` 覆盖目标槽位 → 父目录 `sync_all()`。
3. 发送调度器依次上传 Staging 附件至 `/api/v0/assets`（SHA-256 去重）并携带幂等 `nonce` 提交 `/api/v0/channels/:id/messages`（或 `/api/v0/outcomes/intake`）；网络断开或收到 `5xx`/超时时按有界指数退避保留条目并继续监听网络恢复事件。
4. 应用重启恢复时，宿主并发读取 `.a.json`、`.a.json.next`、`.b.json`、`.b.json.next`，过滤损坏或超限文件，选取 `generation` 最大的合法快照返回前端自动续发；已确认送达的条目从日志移除并删除对应 Staging 文件。

#### 2.3.5 一键本地部署与断点续传校验下载流程

1. 用户在欢迎页选择“在这台电脑部署”：前端调用 `local_deploy_engines()` 并行探测外部 Docker 引擎、托管引擎（macOS Lima / Windows WSL2）与宿主机资源（内存、CPU、可用磁盘、默认端口 `8787`、Windows NTFS/ReFS 固定盘符）。
2. 若本机尚无与桌面端版本匹配的独立静态 `botseat` CLI 二进制，宿主先调用 `VerifiedDownloader::download()`：
   - 请求官方发布清单与 `SHA256SUMS` + 签名文件（`.sig`/Sigstore bundle）；
   - 将目标二进制下载至 `<cache>/<asset>.part`；若 `.part` 已存在且记录了 `ETag`/`Last-Modified`，自动附加 `Range: bytes=<offset>-` 与 `If-Range` 实现断点续传；
   - 下载完毕计算流式 SHA-256 并以内置发布公钥执行 Ed25519 / Sigstore 签名验签；任一校验失败立即删除 `.part` 并抛出 `ASSET_VERIFICATION_FAILED`；校验通过后原子 `rename` 到标准载体路径（macOS `~/.local/bin/botseat`，Windows `%LOCALAPPDATA%\BotSeat\bin\botseat.exe`）并设可执行权限。
3. 宿主获取串行变更锁，启动 `botseat bootstrap --json-progress --dir <dir> --sandbox <provider> --engine <kind> --api-port <port>`（`none` 或云沙箱模式下跳过本地 `computer` 编排，仅拉起 `worker` 单容器），通过非 TTY `stdin` 一次性写入 `{ schemaVersion: 1, owner: { username, password } }`；以确定性 `aho-corasick` 多模式脱敏器（预先构建当前口令及其 URL/JSON 转义变体自动机，会话结束立即 `zeroize` 擦除）包裹 stdout/stderr 逐行解析 NDJSON 进度事件并推送给前端。
4. Windows 启用 WSL2 需重启时，`botseat` 写入无密码的 `deploy-state.json`（`awaiting: "reboot"`）；用户重启后再次打开桌面端，自动恢复向导并提示重输密码续跑。
5. 部署成功后自动以新所有者账号登录 `http://127.0.0.1:<port>`，立即触发托盘菜单状态同步，并引导进入模型配置与创建首个 Bot 流程。

#### 2.3.6 托管 Web 请求分发与同源免地址登录流程

1. `crates/botseat-server` 收到 HTTP 请求后按以下精确顺序分发：
   - 公开日历流（`/calendar/feed/*`）、CalDAV（`/.well-known/caldav`、`/caldav/*`）与 CORS `OPTIONS`；
   - **静态 Web 托管层（`web_static.rs`）**：仅处理 `GET`/`HEAD` 且路径**非**保留前缀（`/api`、`/api/*`、`/health`、`/caldav`、`/caldav/*`、`/calendar/feed/*`、`/.well-known/*`）；解码并拒绝空字节/反斜杠/`..`/符号链接出界/屏蔽列表文件；命中返回 `200` + 分层 `Cache-Control` + `X-Content-Type-Options: nosniff`，未命中直接返回纯文本 `404`（不触达数据库会话查询）；
   - 公开认证/健康接口（`/health`、`/api/auth/config`、`/api/auth/login`、`/api/auth/sign-out` 等）→ 全局鉴权中间件 → 业务 `/api/v0/*` 与 WebSocket 路由。
2. 浏览器访问页面启动前端，入口先行执行 `installRandomUuidPolyfill()`；`isHostedWebMode()` 判定为 `true` 后锁定 `API_BASE = window.location.origin`。
3. 前端请求 `GET /api/auth/config` 获取 `mode`、`serverKind` 与 `space`（个人或企业）：
   - `mode = disabled` 直接进入工作区；
   - `mode = required` 尝试读取 `localStorage["botseat:web-auth-token"]` 校验会话，未登录则直接呈现用户名/密码登录页（展示当前主机名与空间标识，跳过服务器地址与本地部署页）。
4. 登录提交同源 `POST /api/auth/login`；服务端由 `auth_request.rs` 计算 `effectiveOrigin`（仅当具备合法 `x-botseat-proxy` 或 `BOTSEAT_ACCESS_MODE=proxy|tailscale` 且来源为私网地址时采信 `X-Forwarded-Proto` + `X-Forwarded-Host`，否则忽略并清除伪造头仅用请求自身 URL Origin），校验 `Origin` 一致放行并签发会话，第三方跨站返回 `403 invalid_origin`。
5. 前端持久化 Token 并通过 `window.addEventListener("storage", ...)` 在同源多标签页间同步登出状态。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7

- **`GlassHost`（`apps/desktop/src-tauri/src/glass/mod.rs`）**：统一跨平台窗口材质抽象，macOS 26+ 实现真实 `NSGlassEffectView` 区域同步与圆角/明暗自适应，macOS 14/15 降级 `NSVisualEffectView`，Windows 11 挂载 Mica/Acrylic。
- **`ScreenBotController`（`apps/desktop/src-tauri/src/screenbot/mod.rs`）**：管理全局快捷键控制器、录屏权限探测、指针屏幕抓取、后台 PNG/JPEG 编码池、非激活 `NSPanel` 浮窗、语音听写转发与 `accountEpoch` 隔离。
- **`BotDockController`（`apps/desktop/src-tauri/src/botdock/mod.rs`）**：管理 `dock`/`invitation`/`composer` 三表面生命周期、多屏工作区几何运算、光标轮询拖拽、定时隐藏恢复、全局拖拽监听器（含 File Promise）与 Staging 投递。
- **`DurableSendJournalStore`（`apps/desktop/src-tauri/src/durable_send.rs`）**：双槽 `.a.json`/`.b.json` 原子日志与 `durable-staging` 二进制附件管理。
- **`LocalDeployManager` + `VerifiedDownloader`（`apps/desktop/src-tauri/src/local_deploy/`、`downloader.rs`）**：串行变更互斥锁、单静态 `botseat` CLI 调用封装（含 `worker`/`computer`/`caddy`/个人 `voice-local` 白名单与 Tailscale 管理）、CLI/引擎资产专用 HTTP Range 断点续传 + SHA-256/Ed25519 验签下载器、系统代理探测（`scutil` / Win32 注册表）、Windows 盘符与位置指针管理。
- **`TrayController`（`apps/desktop/src-tauri/src/tray.rs`）**：macOS/Windows 托盘图标、1.5s 超时防滞留右键菜单构建、关窗常驻与 Windows `WM_QUERYENDSESSION` 会话结束放行。
- **`DesktopPluginOAuth` + `DesktopUpdater`（`apps/desktop/src-tauri/src/plugin_oauth.rs`、`updater.rs`）**：`127.0.0.1` 回环 OAuth 接收器、`botseat://` 深链解析；封装 `tauri-plugin-updater` 作为桌面端应用自身双轨自更新的唯一执行通道与错误分类器。
- **`DesktopAuxServices` & `ElectronDataMigrator`（`apps/desktop/src-tauri/src/{tailscale.rs,link_favicons.rs,open_asset.rs,migration.rs}`）**：实现 `FP-100`（Tailscale 管理 IPC、防 SSRF 的 `link-favicons` 抓取与缓存、安全校验的 `open-asset` 外部应用打开）及旧版 Electron 本地数据一次性可重入迁移。
- **`HostBridge` & `WorkspaceShell`（`apps/desktop/src/lib/host-bridge.ts`, `apps/desktop/src/app/`）**：屏蔽桌面与 Web 差异的前端统一桥接层、企业空间守卫、零重复模块与清晰依赖边界的精简业务组件树、懒加载富媒体预览器与移动端 `dvh`/安全区壳层。
- **`WebStaticService`（`crates/botseat-server/src/web_static.rs`）**：`axum` 静态托管服务、路径规范化安全守卫与缓存控制头策略。

### 3.2 数据结构

覆盖需求：1、3、4、5、6、7

#### 3.2.1 `GlassRegionSpec`（液态玻璃原生区域同步结构）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `String` | 是 | 原生玻璃区域标识（仅限主窗体 `sidebar`、`titlebar`、`window_frame` 及独立浮窗根容器；页内底部胶囊与页内弹窗使用 CSS 毛玻璃不入此表） | 长度 `<= 64`，仅 `[a-z0-9_-]` |
| `x`, `y`, `width`, `height` | `f64` | 是 | 相对 WebView 左上角的 CSS 逻辑像素矩形 | 有限非负数，钳制在窗体边界内 |
| `corner_radius` | `f64` | 是 | 玻璃层圆角半径（逻辑像素） | `0.0 ..= 64.0` |
| `variant` | `Enum(regular \| clear)` | 是 | `NSGlassEffectView` 材质变体 | macOS 14/15 映射至 Sidebar / HudWindow |
| `visible` | `bool` | 是 | 是否挂载显示 | `false` 时隐藏原生子视图 |

#### 3.2.2 `ScreenBotShot` & `ScreenBotShortcutStatus`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `Uuid` | 是 | 本次截屏唯一 ID（同时作为 `nonce = "screenbot-<id>"`） | UUID v4 |
| `account_scope` | `String` | 是 | 主窗体认证作用域哈希 | 变更即触发 `accountEpoch + 1` 撤销 |
| `preview_jpeg` | `Vec<u8>` | 是 | 用于浮窗渲染的 90% 质量预览图 | 后台同步编码无损 PNG（`<= 24 MiB` 超限降级 JPEG 92%） |
| `width`, `height`, `offset_x`, `offset_y` | `i32` | 是 | 逻辑显示尺寸与系统偏移量 | 正整数尺寸 |
| `work_area` | `{ x, y, width, height }` | 是 | 目标显示器有效工作区 | 避让菜单栏与任务栏 |
| `shortcut` | `Enum(chord{modifier} \| accelerator{accelerator})` | 是 | 当前快捷键定义 | macOS 默认 `chord(command)`；Win/Linux 默认 `Ctrl+Shift+2` |
| `mode` | `Option<Enum(tap \| poll \| shortcut)>` | 否 | 当前监听模式 | 辅助诊断权限状态 |
| `fn_watching` | `bool` | 是 | 是否正在监听 macOS `Fn` 听写键 | 仅 macOS 可为 `true` |

#### 3.2.3 `BotDockState` & `BotDockSettings`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `bots` | `Vec<BotDockBot>` | 是 | 有未读或待办的 Bot 列表（最近活跃优先） | 上限 `50` 项，每项 `messages + goals > 0` |
| `roster` | `Vec<BotDockRosterBot>` | 是 | 快捷发送可选全部 Bot（主 Bot 居首） | 上限 `100` 项 |
| `outcomes` | `Option<{ action: u32, review: u32 }>` | 否 | 全局待决策/动作（黄标）与待评审（蓝标）计数 | `action + review > 0` 时存在 |
| `enabled` | `bool` | 是 | 用户偏好是否启用悬浮 `BotDock` | 默认 `false` |
| `position` | `Option<{ x, y, width }>` | 否 | 上次拖拽停靠位置与宽度 | 用于跨尺寸缩放保锚点与多屏恢复 |
| `hidden_until` | `Option<i64>` | 否 | 定时隐藏到期 Unix 毫秒时间戳 | `5m`/`30m`/`1h`/`today`，跨重启有效 |

#### 3.2.4 `DurableSendJournalSlot`（双槽落盘信封）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `generation` | `u64` | 是 | 单调递增写槽代次 | `generation % 2` 决定写 `.a.json` 或 `.b.json` |
| `scope` | `String` | 是 | 账号作用域标识 | 读写强校验与文件名哈希匹配 |
| `journal` | `serde_json::Value` | 是 | 队列条目集合（含 `nonce`、`channelId`、`content`、`stagedAttachments[]`、`status`、`retryCount`） | 单文件字节数 `<= DURABLE_SEND_JOURNAL_MAX_BYTES`（4 MiB） |

#### 3.2.5 `ResumableDownloadSpec` & `DownloadVerificationMeta`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `url` | `String` | 是 | HTTPS 资产下载地址 | 仅允许 `https://`（本地测试允许 `http://127.0.0.1`） |
| `expected_sha256` | `String` | 是 | 期望的 64 位小写十六进制 SHA-256 摘要 | 来源已验签的 `SHA256SUMS` |
| `signature_url` | `Option<String>` | 否 | Ed25519 签名或 Sigstore bundle 地址 | 发布包必填，缺失或 404/410 拒装 |
| `etag` / `last_modified` | `Option<String>` | 否 | 存于 `.part.meta.json` 的断点校验头 | 续传时通过 `If-Range` 发送 |
| `downloaded_bytes` / `total_bytes` | `u64` / `Option<u64>` | 是 | 当前已落盘字节与总字节 | `downloaded_bytes <= total_bytes` |

#### 3.2.6 `LocalDeployProgressEvent` & `DesktopUpdateSnapshot`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `schema_version` | `u32` | 是 | 进度事件协议版本 | 固定为 `1`，不认识版本触发 `CLI_VERSION_MISMATCH` |
| `deploy_id` | `Uuid` | 是 | 本次部署唯一追踪 ID | 用于精确取消 |
| `type` | `Enum(stage \| pull-retry \| log \| action-required \| error \| result)` | 是 | 事件类型 | 对齐 `Spec 003` CLI NDJSON 契约 |
| `update.status` | `Enum(idle \| checking \| up-to-date \| available \| downloading \| downloaded \| installing \| error)` | 是 | 桌面自更新状态 | 支持 `track: stable \| beta` |
| `update.failure_kind` | `Option<Enum(service-unavailable \| feed-http-status \| feed-malformed \| signature-invalid \| download-failed \| apply-unsupported \| unknown)>` | 否 | 结构化更新失败分类 | 供前端展示精确双语提示 |

#### 3.2.7 `WebStaticConfig`（`crates/botseat-server`）

| 环境变量 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `BOTSEAT_WEB_ROOT` | `PathBuf` | 否 | 源码运行空；`worker` 镜像 `/app/web` | 前端 Vite 产物根目录，须含 `index.html` |
| `BOTSEAT_ACCESS_MODE` | `String` | 否 | `local` | 为 `proxy` 或 `tailscale` 时信任私网反代转发头 |
| `BOTSEAT_PROXY_SECRET` | `String` | 否 | 空 | 长度 `>= 32` 时验证 `x-botseat-proxy` 内部反代签名 |
| `BOTSEAT_PUBLIC_URL` | `Option<Url>` | 否 | 空 | 显式外部公开地址，纳入可信 `Origin` 列表 |

### 3.3 接口契约

覆盖需求：1、2、3、4、5、6、7（完整命令参数、事件载荷与 CSS 契约详表见 [docs/ipc-and-ui-contracts.md](docs/ipc-and-ui-contracts.md)）

#### 3.3.1 原生液态玻璃与窗口命令（`FP-083`）

- 类型：Tauri Commands
- 标识：`glass_get_capabilities`、`glass_sync_regions(regions: Vec<GlassRegionSpec>)`、`glass_set_theme(theme: "light" | "dark" | "system")`、`glass_set_enabled(enabled: bool)`（运行时玻璃关闭/开启开关）
- 校验：仅接受已注册窗口标签与允许的原生玻璃区域标识；结合 `webview_zoom`、窗口内容区偏移与 AppKit 翻转坐标执行校准并忽略非法浮点（`NaN`/`Infinity`）或超界矩形；关闭开关生效或处于 Windows/Linux 与 macOS 14/15 时自动降级并返回当前 `backend` 类型。

#### 3.3.2 通用宿主能力、快捷键与安全凭据命令（`FP-084`）

- 类型：Tauri Commands & Events
- 标识：`auth_store_read`、`auth_store_write`、`auth_store_clear`（仅限 `main` 窗体调用；正式签名 Release 包读写单条目 OS Keyring，开发态及未签名/ad-hoc macOS 构建读写 `<appData>/auth-sessions.json` `0600` 文件）；`shortcuts_get`、`shortcuts_set(action, binding)`、`shortcuts_set_recording(bool)`；`notification_show(payload)`（带 5 秒每会话节流）与 `botseat://notification-click` 事件。
- 校验：快捷键保存前统一校验系统保留键（macOS `⌘A/C/V/X/Z/Q/W/Tab/Space/Shift+3/4/5` 等，Windows/Linux `Ctrl+A/C/V/X/Z/Alt+F4/Alt+Tab` 与 Windows `Ctrl+Alt` AltGr 冲突）及与 `ScreenBot` 快捷键互冲突。

#### 3.3.3 耐用发送与附件 Staging 命令（`FP-085`）

- 类型：Tauri Commands
- 标识：`durable_send_read(scope)`、`durable_send_write(scope, journal)`、`durable_send_stage_file(staging_id, bytes | file_path)`、`durable_send_read_staged(staging_id)`、`durable_send_discard_staged(staging_id)`
- 校验：仅 `main` 窗体可读写日志与提取 Staging 文件；`staging_id` 严格匹配 UUID 格式防路径穿越；单日志上限 `4 MiB`，单附件上限 `200 MiB`。

#### 3.3.4 `ScreenBot` 专属命令与事件（`FP-086`）

- 类型：Tauri Commands & Events
- 标识：主窗体上报 `screenbot_publish_roster`、`screenbot_reply_delivery`；浮窗专属 `screenbot_ready(shot_id)`、`screenbot_set_interactive(bool)`、`screenbot_focus`、`screenbot_update_draft`、`screenbot_closed(shot_id)`、`screenbot_open_chat(bot_id)`、`screenbot_transcribe(request)`、`screenbot_send(request)`；配置端 `screenbot_shortcut_status`、`screenbot_shortcut_set`、`screenbot_request_input_monitoring`。
- 校验：浮窗命令严格校验调用窗口为 `screenbot` 且 `shot_id` 与当前活跃截屏、`account_scope` 完全匹配；单次发送与单次转写均强制并发互斥。

#### 3.3.5 `BotDock` 专属命令与事件（`FP-087`）

- 类型：Tauri Commands & Events
- 标识：主窗体上报 `botdock_publish_state`、`botdock_drag_hint(bool)`、`botdock_reply_delivery`、`botdock_set_enabled(bool)`、`botdock_notify_arrival`；胶囊/邀请/快捷面板专属 `botdock_get_state`、`botdock_resize(width, height, layout)`、`botdock_file_hover(bool)`、`botdock_open(bot_id?)`、`botdock_open_goals`、`botdock_focus_app`、`botdock_drop`、`botdock_dropped_files`、`botdock_composer_close`、`botdock_send(message)`、`botdock_drag_start`/`end`、`botdock_context_menu`。
- 校验：窗口归属严格区分为 `botdock-capsule`、`botdock-invitation`、`botdock-composer`；`botdock_send` 仅允许投递给当前 `roster` 中存在的 `botId` 且强制魔数图片 MIME 校验。

#### 3.3.6 本地部署、托盘运维、系统代理、OAuth 与自更新命令（`FP-088`）

- 类型：Tauri Commands & Events
- 标识：
  - 部署与诊断：`local_deploy_engines`、`local_deploy_start`、`local_deploy_cancel(deploy_id)`、`local_deploy_progress` 事件、`local_server_status`、`local_server_diagnostics`、`local_server_enable_wsl`；
  - 双容器运维：`local_server_start`、`local_server_stop`、`local_server_restart(service?)`（服务白名单：`worker`、`computer`、`caddy`，及个人空间按需启用的 `voice-local`；企业空间禁用 `voice-local`）、`local_server_uninstall(purge_data)`、`local_server_containers(include_stats)`、`local_server_logs(service, tail: 10..1000)`；
  - 自启/资源/代理：`local_server_autostart_get`/`set`、`desktop_autostart_get`/`set(enabled, minimized_to_tray)`、`background_prefs_get`/`set(stop_service_on_quit)`、`local_server_resources_get`/`set`、`local_server_proxy_get`/`set`/`test`、`system_proxy_detect`；
  - OAuth 与更新：
    - Tauri 宿主命令：`plugin_oauth_start(scope, connection_id, force?, expected_state?, loopback_port?, use_deep_link?)`、`plugin_oauth_cancel(flow_id)`、`plugin-oauth:result` 事件（含 `redirectUri` / `iss`），并与 `deep_link.rs` 联动在收到 `botseat://app/v1/oauth/callback` 时按恒定时间 `state` 直接闭环活跃流程（避免重复换码）；
    - 服务端桌面回调契约（`crates/botseat-server/src/plugins/{mod.rs,oauth_and_device.rs,connections.rs}`）：`GET/PUT /api/v0/plugin-connections/:id/configuration` 读写 `oauthCallbackMode`（`auto`/`desktop`/`server`/`manual`）、`resolvedOAuthCallbackMode` 与 `oauthLoopbackPort`（`0` 或 `1024..=65535`）；`POST /api/v0/plugin-connections/:id/authenticate` 支持 `oauthCallbackMode=desktop` 与 `force`，严格校验桌面回调地址仅限 `http://127.0.0.1:<1024..=65535>/callback` 或 `botseat://app/v1/oauth/callback`（缺失返回 `409 plugin_oauth_desktop_required`，非法返回 `400 plugin_oauth_redirect_invalid`），生成 PKCE `S256` 挑战与单次消费 `state`；`POST /api/v0/plugin-connections/:id/authenticate/callback` 校验会话、`oauthCallbackMode`、`redirectUri` 与恒定时间单次 `state`，支持换码入库（连接转为 `ready`）及提供商 `error=access_denied` 清理取消；`POST /api/v0/plugin-connections/:id/authenticate/cancel` 支持按 `{ state, redirectUri }` 精确撤销；
    - 自更新命令：`desktop_update_status`、`desktop_update_check(track)`、`desktop_update_download`、`desktop_update_install`、`desktop_update_release_notes(version)`（统一委托 `tauri-plugin-updater` 执行应用自更新；独立 CLI 与引擎资产下载交由 `VerifiedDownloader`）。
- 校验：所有本地运维写操作强制验证 `canManageLocalInstallation(serverUrl, installation)`（仅限回环地址匹配本机端口）与 `LocalDeployManager` 串行互斥锁（并发返回 `BUSY`）；敏感口令仅走 CLI `stdin` 并经 `aho-corasick` 多模式脱敏器过滤。

#### 3.3.7 服务端静态托管与 Origin 校验契约（`FP-089`）

- 类型：HTTP Middleware / Router（`crates/botseat-server/src/web_static.rs` & `auth_request.rs`）
- 规则：
  - 保留路径集合：精确路径 `/api`、`/health`、`/caldav`、`/calendar/feed`、`/.well-known` 及对应前缀 `/api/`、`/caldav/`、`/calendar/feed/`、`/.well-known/` 绝不进入静态托管；
  - 屏蔽文件集合（大小写无关）：`manifest.json`、`screenbot.html`、`botdock.html`、`screen-control-overlay.html`、`screen-control-confirm.html` 一律返回 `404`；
  - 缓存头：`/assets/*` → `public, max-age=31536000, immutable`；`*.html` → `no-cache`；其余文件 → `public, max-age=3600`；全部静态响应携带 `X-Content-Type-Options: nosniff`；
  - Origin 解析：`resolve_request_origin()` 仅在 `x-botseat-proxy` 恒定时间验签通过，或 `BOTSEAT_ACCESS_MODE` 为 `proxy`/`tailscale` 且直连对端为私网 IP 时采信 `X-Forwarded-Proto` + `X-Forwarded-Host`；永远清除客户端伪造的内部头 `x-botseat-server-origin`。

#### 3.3.8 桌面辅助能力命令（`FP-100`）

- 类型：Tauri Commands（仅限 `main` 窗体）
- 标识：
  - Tailscale 管理：`local_server_tailscale_status`、`local_server_tailscale_enable(https_port?)`、`local_server_tailscale_disable`（透传 `Spec 003` CLI `--json`，受回环安装校验与串行锁保护，严禁开启 Funnel）；
  - 链接图标抓取：`link_favicon_fetch(url)`（仅允许公网 `http`/`https`、DNS/IP 私网 SSRF 拦截、`<= 3` 跳重定向、`<= 256 KiB`、`<= 5 s` 超时、安全图片 MIME 与本地 TTL 缓存）；
  - 外部应用打开附件：`open_asset(asset_id, file_name, mode: "default" | "open_with" | "reveal")`（净化文件名写入受控临时打开目录、拒绝可执行扩展名、调系统原生打开器）。

## 4. 数据与状态模型

### 4.1 本地持久化文件与目录布局（桌面端）

| 文件 / 目录 | 位置 | 权限 | 说明 |
| --- | --- | --- | --- |
| 会话凭据 | 正式签名 Release：单条目 OS Keyring（`dev.botseat.desktop` / `auth-sessions-v1`）；开发态/未签名 macOS：`<appData>/auth-sessions.json` | 系统加密 / `0600` | 仅 `main` 窗体可访问；多服务器会话聚合于单条目，避免多服反复弹窗 |
| 耐用发送双槽日志 | `<appData>/durable-send/<scopeHash>.{a,b}.json` | `0600` | 双槽交替原子落盘，每槽上限 4 MiB |
| 耐用发送附件暂存 | `<appData>/durable-staging/<uuid>.bin` | `0600` | 上传完成或拒绝即删，启动时清理孤儿文件 |
| `BotDock` 配置 | `<appData>/botdock-settings.json` | `0600` | `enabled`、`position`、`hiddenUntil`，原子 `rename` |
| 快捷键配置 | `<appData>/shortcuts.json` & `screenbot-shortcut.json` | `0600` | 仅保存偏离默认值的绑定项，便于新默认值平滑触达 |
| 桌面偏好 | `<appData>/desktop-prefs.json` | `0600` | `locale`、`theme`、`disableNativeGlass`、`stopServiceOnQuit`、`trayCloseNotified`、`updateTrack` |
| Electron 迁移标记 | `<appData>/migration-electron-v1.json` | `0600` | 记录 `durable-send-files`、`durable-send-journal`、`bot-dock-settings.json` 与旧登录态分项迁移状态（幂等可重入） |
| 链接图标缓存 | `<appCache>/link-favicons/<hostHash>.{bin,meta.json}` | `0600` | `link-favicons` 抓取结果与 TTL 缓存（单图标 `<= 256 KiB`） |
| 断点续传缓存 | `<appCache>/downloads/<asset>.part` & `.part.meta.json` | `0600` | 仅用于独立 CLI 载体与托管引擎资产的未完成下载与 `ETag`/`Last-Modified`，验签通过后移出 |
| 本地安装指针（Windows） | `%LOCALAPPDATA%\BotSeat\installation-location.json` | `0600` | 仅记录自定义盘符目录（`<Drive>:\BotSeat`），`schemaVersion = 1` |
| 独立 CLI 载体 | macOS `~/.local/bin/botseat` / Windows `%LOCALAPPDATA%\BotSeat\bin\botseat.exe` | `0755` | 独立于桌面应用安装包路径，防止桌面自更新文件占用 |

### 4.2 状态流转

#### 4.2.1 `ScreenBot` 截屏浮窗状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Idle` | 浮窗未展示或已销毁 | 初始态、关闭后释放或 2 分钟闲置超时 | 触发快捷键且通过权限与登录校验 → `Capturing` |
| `Capturing` | 捕获显示器并预热浮窗 | 触发快捷键（含重拍消隐 80 ms） | 截图失败/取消 → `Idle`；成功发送 `screenbot:shot` → `AwaitingReveal` |
| `AwaitingReveal` | 等待浮窗首帧解码就绪 | 预览图已发往浮窗 | 收到匹配 `shotId` 的 `screenbot:ready` → `Visible`；切账号/超时 → `Idle` |
| `Visible` | 浮窗展示并后台编码 PNG | 收到就绪信号 | 重拍 → `Capturing`；发送中 → `Sending`；Esc/`⌘W`/打开对话/切账号 → `Idle` |
| `Sending` | 等待编码、Staging 与主窗体入队 | 用户点击发送（同截屏互斥） | 成功回执清空草稿 → `Idle`；失败保留截屏与草稿 → `Visible`；切账号 → `Idle` |

#### 4.2.2 `BotDock` 三表面与隐藏定时状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Off` / `Snoozed` | 浮窗关闭或处于定时隐藏 | 未登录、用户关闭或选择 `5m`/`30m`/`1h`/`today` | 开启且 `now >= hiddenUntil` 且已登录 → `Compact` |
| `Compact` | 紧凑液态玻璃胶囊常驻 | 已开启且 `state` 非空 | 探测到文件拖拽 → `Invitation`；无未读点击胶囊或拖放文件 → `Composer` |
| `Invitation` | 居中放大的液态玻璃文件投放邀请态 | 全局拖拽、主窗体拖拽或胶囊悬停文件 | 拖放松手 → `Composer`；拖离 80 ms 无新悬停 → `Compact` |
| `Composer` | 可聚焦快捷发送面板展开 | 点击无未读胶囊或发生文件拖放 | 发送完成、失焦、按 Esc 或打开主窗体 → `Compact` |

#### 4.2.3 断点续传与验签下载状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Idle` | 未开始 | 初始化 | 调用 `download(spec)` → `Probing` |
| `Probing` | 检查本地 `.part` 与 `.part.meta.json` | 启动下载 | 存在合法断点带 `If-Range` 请求 → `Resuming`；否则全新请求 → `Downloading` |
| `Resuming` / `Downloading` | 流式写入 `.part` 并上报进度 | 收到 `206 Partial Content` 或 `200 OK` | 网络中断保留 `.part` → `Paused`（可重试）；写满字节 → `Verifying` |
| `Verifying` | 计算全文件 SHA-256 并验证发布签名 | 全部字节写盘完成 | 摘要与签名均通过 → `Committing`；校验失败删除 `.part` → `Failed(signature-invalid)` |
| `Committing` | `fsync` 并原子 `rename` 到最终路径 | 验签通过 | 替换成功 → `Completed` |

#### 4.2.4 托管 Web 认证状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Checking` | 探测 `/api/auth/config` 与本地 Token 会话 | 页面加载或登录提交 | `mode=disabled` 或会话有效 → `Authenticated`；否则 → `SignedOut` |
| `SignedOut` | 免地址直显用户名/密码表单（含空间标识） | 无有效会话、主动登出、收到 401 或同源标签页 `storage` 清空事件 | 登录成功写入 `localStorage` → `Checking` → `Authenticated` |
| `Authenticated` | 完整工作区激活 | 会话有效 | 主动登出或 401 → 同步清空内存与 `localStorage` → `SignedOut` |

## 5. 错误处理

### 5.1 错误类型与稳定错误码

- **本地部署与运维错误码**（对齐 `Spec 003`）：`INVALID_INPUT`、`BUSY`、`CLI_VERSION_MISMATCH`、`ASSET_DOWNLOAD_FAILED`、`ASSET_VERIFICATION_FAILED`、`ENGINE_UNAVAILABLE`、`ENGINE_INCOMPATIBLE`、`ENGINE_START_FAILED`、`PORT_IN_USE`、`INSUFFICIENT_DISK`、`LOW_MEMORY`、`STACK_START_FAILED`、`WINDOWS_UNSUPPORTED`、`CANCELLED`、`UNKNOWN`。
- **桌面更新失败分类**：`service-unavailable`、`feed-http-status`、`feed-malformed`、`signature-invalid`、`download-failed`、`apply-unsupported`、`unknown`。
- **OAuth 与浮窗错误**：`oauth_concurrency_limit`、`oauth_port_unavailable`、`oauth_state_mismatch`、`oauth_timeout`、`screen_permission_denied`、`input_monitoring_denied`、`shot_expired`、`dictation_busy`。
- **托管 Web 错误**：`WEB_ROOT_UNAVAILABLE`（降级纯 API）、`STATIC_NOT_FOUND`（`404`）、`invalid_origin`（`403`）、`WEB_STORAGE_UNAVAILABLE`（降级内存态）、`INSECURE_CONTEXT_MEDIA_UNAVAILABLE`（展示 HTTPS 引导）。

### 5.2 脱敏与错误载荷格式

所有宿主日志、部署进度事件、容器日志回显与“复制诊断信息”导出均强制经过两级脱敏流水线：
1. **确定性多模式口令脱敏（`aho-corasick`）**：在部署会话内基于已知敏感串（口令原文及其 URL/JSON 转义变体）构建单次线性扫描的 `aho-corasick` 多模式自动机，将日志流中的命中片段直接替换为 `[REDACTED]`，会话结束后立即 `zeroize` 擦除敏感模式缓存（简洁高效，无需逐字节滑动计算哈希）。
2. **正则与结构化脱敏**：过滤 `DATABASE_URL=...`、`*_PASSWORD=...`、`*_TOKEN=...`、`*_SECRET=...`、`*_KEY=...`、`Authorization: Bearer ...` 与代理 URL 中嵌入的 `user:pass@` 口令。

```json
{
  "error": {
    "code": "ASSET_VERIFICATION_FAILED",
    "message": "Downloaded asset failed SHA-256 or signature verification and was discarded",
    "retryable": false,
    "details": {
      "asset": "botseat-darwin-arm64",
      "stage": "release"
    }
  }
}
```

### 5.3 处理策略

1. **视觉与平台能力降级**：macOS 26 液态玻璃符号缺失、低版本系统、降低透明度开启或 Windows 非 11 环境自动平滑回退，绝不阻塞启动或触发白屏。
2. **输入与窗口归属拦截**：所有 Tauri Command 入口先验证调用窗口标签与参数边界（长度、字符集、UUID、服务白名单），违规立即返回 `INVALID_INPUT`。
3. **写操作失败自动回滚**：CLI 资源/代理变更失败自动回滚 `.env`/Lima/Docker proxy drop-in 配置；下载验签失败立即删除 `.part` 不触动旧版本。
4. **企业空间防回退兜底**：企业 Hub 不可达时在界面顶部展示醒目断连横幅并暂停发送，绝不提供“切到个人模型继续”或自动回退个人服的降级路径。

## 6. 正确性属性

### 6.1 属性 1：液态玻璃跨版本零崩溃、分层隔离与正文可读性

*对于任何* 受支持桌面操作系统（macOS 14/15/26/27+、Windows 10/11、Linux）及浅色/深色/降低透明度/运行时玻璃关闭开关组合，系统都应该满足：原生 `NSGlassEffectView` 仅作用于侧边栏、标题栏、窗体框架与独立浮窗；签名产物在缩放、自定义协议重载、DPI 跨屏迁移与 `ScreenBot` 点击穿透期间零崩溃；正文内容区与背景之间保持 WCAG AA 级对比度且无重绘白闪。

**验证需求：** 需求 1（`FP-083`）

### 6.2 属性 2：多窗口凭据零泄露与作用域原子作废

*对于任何* `ScreenBot` 与 `BotDock`（含三表面）操作序列及账号登出/切服事件，系统都应该满足：浮窗与 `BotDock` 永不持有或可读到任何认证 Token/Cookie；一旦 `accountScope` 变更，`accountEpoch` 递增并立即作废全部历史截屏、听写与在途发送请求，绝不向错误账号投递。

**验证需求：** 需求 1、需求 4（`FP-086`）、需求 5（`FP-087`）

### 6.3 属性 3：耐用发送双槽崩溃原子性与幂等投递

*对于任何* 写日志过程中发生的强制中断或网络闪断，系统都应该满足：`<scopeHash>.a.json` 与 `<scopeHash>.b.json` 中至少存在一份完整可解析的最高有效 `generation` 快照；重启补发始终复用同一 `nonce` 且绝不丢失已落盘附件。

**验证需求：** 需求 3（`FP-085`）

### 6.4 属性 4：CLI/引擎断点续传零放行与 `tauri-plugin-updater` 单一更新边界

*对于任何* 经由 `VerifiedDownloader` 下载的 CLI 载体或托管引擎资产，系统都应该满足：在完整文件同时通过固定 SHA-256 摘要校验与发布签名验证之前，目标路径永不被替换；任何损坏、篡改或 `404`/`410` 校验材料均导致任务拒绝并清理临时文件。桌面应用自身自更新统一走 `tauri-plugin-updater` 验签安装，不出现双套更新机制冲突。

**验证需求：** 需求 6（`FP-088`）

### 6.5 属性 5：本地运维回环边界与串行互斥

*对于任何* 本地服务写操作（部署、启停、重启、卸载、资源/代理/自启修改），系统都应该满足：仅当目标地址匹配本机回环受管安装时放行；同一时刻至多一个变更操作运行，并发请求返回 `BUSY`，敏感口令绝不进入 argv、事件或诊断文本。

**验证需求：** 需求 6（`FP-088`）

### 6.6 属性 6：托管 Web 路径/Origin 隔离与企业模型零暴露

*对于任何* 进入 `worker` 容器的 HTTP 请求及前端渲染态，系统都应该满足：保留前缀绝不落入静态托管，静态文件路径经 `canonicalize` 后必位于 `BOTSEAT_WEB_ROOT` 内且不包含内部/浮窗 HTML；伪造反代头被清除，跨站登录必返回 `403`；企业空间下前端模型配置入口渲染数为 0。

**验证需求：** 需求 2（`FP-084`）、需求 7（`FP-089`）

## 7. 测试策略

### 7.1 单元测试

- **Rust 宿主单测（`cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`）**：
  - `glass`：OS 版本分级判定、运行时关闭开关及含 WebView 缩放/内容区偏移的 AppKit 坐标翻转算法单测；
  - `migration`：旧版 Electron 数据（`durable-send-files`、`durable-send-journal`、`bot-dock-settings.json`、旧登录态）首次迁移、中断重入、防覆盖新数据单测；
  - `durable_send`：双槽交替写入、半截 `.next` 损坏文件恢复、并发写串行与超限拒斥单测；
  - `downloader`：Mock HTTP Server 测试 `206` Range 断点续传、`If-Range` 失配重置、SHA-256 错误与签名篡改拒装单测；
  - `screenbot` / `botdock`：快捷键保留键与 Windows AltGr 冲突规则、多屏锚点/钳制几何运算、魔数图片 MIME 嗅探、File Promise `O_NOFOLLOW` 防路径穿越与 `accountEpoch` 撤销单测；
  - `local_deploy` / `system_proxy` / `tray` / `plugin_oauth` / `updater` / `tailscale` / `link_favicons` / `open_asset`：输入与服务白名单（含个人 `voice-local`）、`aho-corasick` 口令与正则脱敏、`scutil`/Windows 注册表代理输出解析、托盘菜单各状态构建、OAuth 恒定时间 `state` 校验、`tauri-plugin-updater` 更新错误分类、Tailscale 禁 Funnel、`link-favicons` 私网 SSRF 拦截与 `open-asset` 危险扩展名拦截单测。
- **服务端静态托管与 Origin 单测（`cargo test -p botseat-server`）**：
  - `web_static`：`/` → `index.html`、`HEAD` 空响应体、分层 `Cache-Control`、`nosniff`、保留前缀跳过、路径穿越/`%2e%2e`/出界软链与屏蔽文件返回 `404`；
  - `auth_request`：直连/Caddy/Tailscale `effectiveOrigin` 解析与伪造转发头清除。
- **前端单测（`apps/desktop` Vitest）**：
  - `isHostedWebMode()` 与 `API_BASE` 锁定、`uuid-polyfill` RFC 4122 v4 格式、Web Token `localStorage` 持久化与多标签页登出同步、企业空间隐藏模型设置断言、中英文 i18n 词条全量键值对称性校验（缺失即失败）。

### 7.2 集成测试

- **桌面宿主 ↔ 单静态 `botseat` CLI 集成测试**：使用真实编译的 `botseat` 模拟或本地双容器环境，端到端验证 `bootstrap --json-progress`、中途取消回滚、容器列表/日志/重启、代理测试与资源修改回滚。
- **托管 Web 端容器构建与认证集成测试**：构建 `docker/worker.Dockerfile` 验证 `web-build` 不含任何桌面二进制且 `/app/web` 体积 `< 15 MB`；结合临时 PG17 容器验证直连、反代 HTTPS 与跨站 `403` 登录登出全闭环。

### 7.3 端到端与真机验收

- **macOS 26 / macOS 27 / macOS 15 / Windows 11 / Linux 真机视觉与预算验证**：实测安装包体积（`10–25 MB`）、冷启动（`< 500 ms`）、空载内存（`80–150 MB`）；在 **macOS 26 与 macOS 27 真机上以签名打包产物**验证侧边栏/标题栏/窗体框架与独立浮窗（`BotDock`/`ScreenBot`/控屏确认窗）的原生 `NSGlassEffectView`、页内底部胶囊与弹窗 CSS 毛玻璃、运行时关闭开关、窗口缩放、自定义协议重载、跨屏 DPI 迁移与 `ScreenBot` 点击穿透零崩溃，以及 macOS 14/15 `NSVisualEffectView` 降级与 `audio/mp4` 录音回退、Windows 11 Mica 降级、Electron 存量数据覆盖升级迁移。
- **桌面核心效率与业务 E2E**：双 Command 呼出 `ScreenBot` 截屏 + 重拍保草稿 + 听写发送；跨 Finder/资源管理器拖文件到液态玻璃 `BotDock` 触发邀请态并发送；断网排队 + 杀进程重启自动补发不重复；VNC 一次性 Ticket 观察→接管→释放；全格式富媒体（Markdown/KaTeX/Mermaid/Shiki/PDF/Excel/DOCX/音视频）渲染冒烟；系统托盘 1.5s 响应、关窗常驻与 Windows 关机不拦截验证。
- **桌面/移动浏览器响应式 E2E**：Chrome、Safari、Firefox 及 iOS Safari / Android Chrome（含横竖屏、软键盘弹起 `100dvh`、灵动岛/手势条安全区）验证免地址登录、局域网非安全 HTTP 兼容与核心对话/决策审批/预览流畅可用。

### 7.4 验证映射

| 需求 | 对账编号 | 设计章节 | 验证方式 |
| --- | --- | --- | --- |
| `requirements.md` 需求 1 | `FP-083` | `design.md` §2.1、§2.3.1、§2.3.1a、§3.2.1、§3.3.1、§6.1 | `glass`/`migration` 单测 + macOS 26/27 签名包零崩溃与 macOS 15/Win11 降级 + 权限清单与预算实测 |
| `requirements.md` 需求 2 | `FP-084` | `design.md` §2.2、§3.1、§3.3.2、§6.6、`docs/ipc-and-ui-contracts.md` §2–§3 | 前端单测（企业守卫、i18n 键对称、快捷键冲突、录音格式探测）+ 核心旅程 E2E 冒烟 |
| `requirements.md` 需求 3 | `FP-085` | `design.md` §2.3.4、§3.2.4、§3.3.3、§6.3 | `durable_send` 崩溃恢复单测 + 全格式富媒体样例渲染冒烟 + 断网重启补发 E2E |
| `requirements.md` 需求 4 | `FP-086` | `design.md` §2.3.2、§3.2.2、§3.3.4、§4.2.1、§6.2 | `screenbot` 快捷键/状态机/录音回退单测 + macOS 26/27/15 与 Windows 真机截屏/重拍/听写/切账号实测 |
| `requirements.md` 需求 5 | `FP-087` | `design.md` §2.3.3、§3.2.3、§3.3.5、§4.2.2、§6.2 | `botdock` 几何/MIME/File Promise 单测 + 跨应用拖拽投放与定时隐藏真机实测 |
| `requirements.md` 需求 6 | `FP-088` | `design.md` §2.3.5、§3.2.5、§3.2.6、§3.3.6、§4.2.3、§5、§6.4、§6.5 | `downloader`/`local_deploy`（含个人 `voice-local`）/`tray`/`plugin_oauth`/`updater` 单测 + CLI 联动集成测试 + 托盘/代理/自更新真机实测 |
| `requirements.md` 需求 7 | `FP-089` | `design.md` §2.3.6、§3.2.7、§3.3.7、§4.2.4、§6.6、`docs/ipc-and-ui-contracts.md` §6 | `web_static`/`auth_request` 单测 + `docker/worker.Dockerfile` 镜像构建校验 + 桌面/移动浏览器（iOS Safari/Android Chrome）真机验收 |
| `requirements.md` 需求 8 | `FP-100` | `design.md` §2.2、§3.3.8、`docs/ipc-and-ui-contracts.md` §4 | `tailscale`/`link_favicons`（SSRF 拦截）/`open_asset`（危险扩展名拦截）单测 + 桌面真机实测 |

## 8. 风险与待确认项

### 8.1 风险

- **macOS 26/27 `NSGlassEffectView` 与透明 `WKWebView` 合成与稳定性风险**：私有透明 API 或跨版本系统变化可能导致缩放、自定义协议重载、跨屏 DPI 迁移或点击穿透异常。缓解策略：严格限定原生 `NSGlassEffectView` 仅用于侧边栏、标题栏、窗体框架与独立浮窗（页内胶囊与弹窗走 CSS 毛玻璃或独立 `NSPanel`）；阶段 1 率先评估 Tauri 2.12 内置玻璃 PR，内置运行时玻璃关闭开关，并在 macOS 26 与 macOS 27 真机以签名打包产物完成零崩溃验收。
- **macOS File Promise 跨进程接收与沙盒外权限**：拖拽来自“照片”或“邮件”等应用的延迟兑现文件时，需要原生 `NSDraggingDestination` 正确承接 `NSFilePromiseReceiver` 回调。缓解策略：在阶段 4 独立验证 macOS Finder、照片、浏览器图片拖入 `BotDock` 的真机闭环，并保持 `O_NOFOLLOW` 与 200 MiB 总量守卫。
- **前端包体膨胀与重复耦合风险**：覆盖全部业务页面、全格式富媒体预览与移动端响应式时容易引入重复状态或拖慢首屏加载。缓解策略：在 CI 中设置首屏加载耗时、首屏 JS（gzip `< 250 KB`）、`/app/web` `< 15 MB`、零重复模块与无循环依赖静态门禁，富媒体大库全部采用动态 `import()` 懒加载分包。
- **移动浏览器 WebKit 视口与软键盘差异**：iOS Safari 与微信内置浏览器对 `100dvh` 与 `visualViewport` 行为存在细微差异。缓解策略：采用 `100dvh` 基准叠加 `visualViewport.resize` 动态修正 CSS 变量 `--app-vh`，并在真实 iOS Safari 与 Android Chrome 上完成竖屏/横屏/键盘弹起验收。

### 8.2 待确认项

- **发布签名公钥轮换策略**：`VerifiedDownloader` 内置的 Ed25519 公钥（及可选 Sigstore Fulcio/Rekor 校验身份）需在 M6 正式发布流水线中与 `Spec 003` CLI 发布密钥统一对齐，支持双公钥过渡以防密钥轮换中断旧客户端更新。
- **控屏确认浮层与 `Spec 013` 接口最终核对**：本 Spec 在 `GlassHost` 中为控屏确认浮层与控屏边框提示浮层预留了透明/液态玻璃 `NSPanel` 挂载接口，具体键鼠拦截与隐私遮挡业务逻辑将在 `Spec 013` 联调阶段最终对齐。
