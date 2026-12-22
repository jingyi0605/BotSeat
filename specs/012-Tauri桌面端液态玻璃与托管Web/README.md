# Spec 012：Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web

状态：Ready for Review（2026-12-22 架构增量同步）

> **2026-12-22 架构增量同步记录**
> 对齐 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) 与并行开发节奏，本 Spec 同步以下 4 项轻量更新：
> 1. **多沙箱编排与单 `worker` 模式适配（对齐 `Spec 003` / `Spec 007`）**：本地一键部署与「本地服务管理」从固定双容器升级为按 `--sandbox=none|docker|local-vm|e2b|daytona|boat|wuying` 自适应编排；`none` 或云沙箱模式下仅运行 `worker` 单容器，不再把缺失本地 `computer` 容器视为异常；
> 2. **生态与工具目录 UI 入口（对齐 `Spec 010`）**：插件中心与设置页补齐 **Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x（JSON/YAML）导入、智能 `LazyToolCatalog`（Bot 自动选择 + 用户手动 `Auto/Pin/Lazy` 覆写与折叠阈值）及读自动/写默认 `Ask` 审批策略** 界面入口；
> 3. **纯新代 BotSeat Hub 对齐（对齐 `Spec 011`）**：彻底移除任何老版 OutcomeGo Hub 过渡提示或双前缀假设，企业空间统一按新代 BotSeat Hub 协议对接；
> 4. **设计先行（阶段 0）与 Demo 模式边界**：编码前先锁定全平台设计语言、Design Tokens、字体与组件样式（见 [docs/design-system-and-tokens.md](docs/design-system-and-tokens.md)）；支持在统一 `HostBridge` / `ApiClient` 下挂载薄 `DemoAdapter` 用于离线视觉走查与并行 UI 开发，严禁渗透业务组件或替代真机业务验收。

## 概述

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 第五波中的 **`FP-083` ～ `FP-089`、`FP-100`**，定义全新轻量化跨平台桌面客户端（`apps/desktop`，延续现有应用标识 `dev.botseat.desktop`）以及由 `worker` 容器同源托管的桌面/移动 Web 端（`crates/botseat-server/src/web_static.rs`）的施工级技术规格。

本 Spec 的核心架构决策基线：

1. **Tauri v2 + Rust 原生 `NSGlassEffectView` 混合架构（`FP-083`）**：
   - 以 100% Rust 原生宿主（`apps/desktop/src-tauri`）替代重型桌面壳，达成 **`10–25 MB` 安装包体积、`< 500 ms` 冷启动、`80–150 MB` 空载内存** 的轻量化指标；
   - 在 **macOS 26（Tahoe）** 及以上版本，优先评估 Tauri 2.12 内置液态玻璃 PR 稳定性；原生 `NSGlassEffectView` / `NSGlassEffectContainerView` **仅用于主窗体侧边栏、标题栏、窗体框架以及独立浮窗（悬浮 `BotDock`、`ScreenBot` 浮窗、控屏确认窗）**，页内底部浮动胶囊与页内弹窗改用 CSS 毛玻璃（或独立 `NSPanel`）以避免下层原生玻璃无法折射上层 Web 内容或被不透明正文遮挡；并提供运行时玻璃关闭开关用于降级与故障兜底；
   - 在 **macOS 14/15** 上自动平滑降级为 `NSVisualEffectView`，在 **Windows 11** 适配原生 Mica / Acrylic 材质，在 **Linux** 自动降级为合成器兼容半透明样式；
   - macOS 分发采用 Developer ID 签名 + Apple Notarization 公证 DMG（不走沙盒上架），补全 `Info.plist` / `entitlements` 权限声明与局域网明文 HTTP 连接策略，确保 `macOSPrivateApi: true` 透明合成、全局键盘/拖拽监听与本地容器引擎托管全链路无障碍；阶段 1 须在 macOS 26 与 macOS 27 真机上以签名打包产物验收零崩溃。
2. **全新极简同源前端（`FP-084`、`FP-085`）**：
   - 采用全新 **React 19 + Vite + Tailwind CSS v4** 精简重构前端源码，取消僵化文件数指标，改以**首屏加载耗时、包体积预算、零重复模块与清晰依赖边界**验收；一次构建同时打包进 Tauri v2 桌面端并输出给 `worker` 容器（`docker/worker.Dockerfile`）静态托管；
   - 完整覆盖个人/企业双入口登录（严格执行企业空间隐藏全部模型配置、禁止自定义/选择模型、仅展示本人只读 Token 用量、Hub 断连暂停不回退个人服）、单聊与多 Bot 群聊接力、Outcome 合同/看板/决策收件箱/5 级交付依据验收、例行任务与日程、资料空间、插件与设置、VNC 一次性票据接管视图、实时语音与级联流式控屏面板、中英文全量 i18n；
   - 内置全格式富媒体预览（流式 Markdown、KaTeX、Mermaid、Shiki、PDF、Excel/CSV、DOCX、图片、音视频、VNC/语音面板）与 Rust 原生双槽原子落盘离线耐用发送队列（`DurableSendJournalStore`）。
3. **保留桌面级高频效率入口（`FP-086`、`FP-087`，均为 `KEEP`）**：
   - **`ScreenBot`（`FP-086`）**：全局快捷键（macOS 默认双 Command 和弦 + `Fn` 听写键；Windows/Linux 默认 `Ctrl+Shift+2`）秒级捕获指针所在屏幕，弹出不夺焦透明浮窗支持重拍保草稿、语音听写转写与直发指定 Bot；
   - **悬浮 `BotDock`（`FP-087`）**：独立无账号的常驻液态玻璃胶囊小窗（macOS `NSPanel` / Windows `toolbar`），展示未读/待裁决/待评审徽标、支持定时隐藏、点击展开快捷发送面板，并集成全局跨应用文件拖拽感知（含 macOS File Promise 安全接收）直投对话或目标。
4. **一键本地部署、托盘运维、桌面辅助能力与存量平滑升级（`FP-088`、`FP-100`）**：
   - 通过单静态 Rust `botseat` CLI（对齐 [Spec 003](../003-单静态二进制CLI与双容器编排/README.md)）驱动按 `--sandbox` 模式自适应编排的服务栈（`docker` 默认 `worker` + `computer` 双容器，`none` 或云沙箱 `e2b`/`daytona`/`boat`/`wuying` 为 `worker` 单容器，`local-vm` 为 macOS 26+ 原生 `container`；按需附加 `caddy` 与个人模式 `voice-local`），支持欢迎页一键部署、沙箱模式选择、Windows 盘符选择、系统托盘实时状态与关窗常驻、本地容器/日志/自启/性能资源/代理服务器可视化管理、系统代理自动同步、OAuth 本地回环回调（`127.0.0.1`）与 `botseat://` 深度链接；
   - 明确更新与下载单一职责分工：`VerifiedDownloader`（HTTP Range 断点续传 + SHA-256 + Ed25519/Sigstore 验签）专门负责独立 `botseat` CLI 载体与托管引擎资产，桌面端应用自身自更新统一交由 `tauri-plugin-updater` 闭环执行，不重复实现两套应用更新机制；
   - 完整补齐 **`FP-100`**：桌面端 Tailscale 私有 HTTPS 管理 IPC、链接图标安全抓取（`link-favicons`）与“用其他应用打开”附件（`open-asset`）；同时提供旧版 Electron 本地数据（`durable-send-files`、`durable-send-journal`、`bot-dock-settings.json` 与旧登录态）一次性可重入迁移任务，确保覆盖升级不静默丢草稿与待发消息。
5. **同源托管 Web 端与移动浏览器适配（`FP-089`）**：
   - `worker` 容器通过 `BOTSEAT_WEB_ROOT` 在鉴权前安全托管静态前端，配合可信反代 `effectiveOrigin` 校验实现免填服务器地址直连登录、跨标签页登出同步与非安全 HTTP 上下文兼容，同时面向 iOS Safari / Android Chrome 完成 `100dvh` 视口、`env(safe-area-inset-*)` 安全区、虚拟键盘防遮挡与抽屉响应式交互适配。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 8 项核心功能需求（严格逐项对应 `FP-083` ～ `FP-089`、`FP-100`）、3 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — 混合架构与多窗口液态玻璃合成设计、Rust 宿主与前端模块职责、数据结构、Tauri IPC 与托管 Web 契约、状态机、安全不变量与验证映射
- 任务清单：[tasks.md](tasks.md) — 按 6 个交付阶段编排的人话版施工清单，逐项追踪 `FP-083` ～ `FP-089`、`FP-100` 与验收门禁
- 补充文档：
  - [docs/design-system-and-tokens.md](docs/design-system-and-tokens.md) — **桌面端与托管 Web 设计语言、Design Tokens、字体体系与组件样式规范（阶段 0 锁版基线）**
  - [docs/ipc-and-ui-contracts.md](docs/ipc-and-ui-contracts.md) — **Tauri IPC 通道、液态玻璃分层令牌、核心视图清单、断点续传下载协议与托管 Web 施工契约详表**
  - [docs/README.md](docs/README.md) — 补充文档目录说明

## FP 覆盖速查表（`FP-083` ～ `FP-089`、`FP-100`）

| 对账编号 | 能力摘要 | 处置策略 | 对应需求 | 对应设计章节 | 对应任务阶段 |
| --- | --- | --- | --- | --- | --- |
| `FP-083` | Tauri v2 轻量原生宿主与 macOS 26 原生 `NSGlassEffectView` 液态玻璃（含旧 macOS/Windows/Linux 降级、运行时关闭开关、macOS 26/27 零崩溃验收、权限清单、Electron 数据迁移与公证 DMG） | `SIMPLIFY` | `requirements.md` 需求 1 | `design.md` §2.1、§2.3.1、§3.2.1、§3.3.1、§4.1 | 阶段 1、阶段 6 |
| `FP-084` | 极简前端核心业务完整界面（双入口登录、聊天/群聊、Outcome/决策收件箱、例行任务、资料库、插件与设置、VNC、实时语音、自适应录音格式、快捷键与通知、中英文 i18n） | `SIMPLIFY` | `requirements.md` 需求 2 | `design.md` §2.2、§3.1、§3.3.2、`docs/ipc-and-ui-contracts.md` §2–§3 | 阶段 2 |
| `FP-085` | 全格式富媒体与附件预览（Markdown/KaTeX/Mermaid/Shiki/PDF/Excel/DOCX/图片/音视频/VNC/语音）及双槽原子离线耐用发送队列 | `KEEP` | `requirements.md` 需求 3 | `design.md` §2.3.4、§3.2.4、§3.3.3、§4.2、§6.3 | 阶段 3 |
| `FP-086` | `ScreenBot` 全局快捷键截屏问答与听写浮窗（含 `audio/webm`→`audio/mp4` 探测回退） | `KEEP` | `requirements.md` 需求 4 | `design.md` §2.3.2、§3.2.2、§3.3.4、§4.2、§6.2 | 阶段 4 |
| `FP-087` | 悬浮 `BotDock` 常驻小窗与全局文件拖拽投放（适配 macOS 26 原生液态玻璃） | `KEEP` | `requirements.md` 需求 5 | `design.md` §2.3.3、§3.2.3、§3.3.5、§4.2、§6.2 | 阶段 4 |
| `FP-088` | 桌面端一键本地部署、托盘服务管理（含个人 `voice-local` 白名单）、CLI/引擎断点续传校验下载、系统代理同步、OAuth 回调与深度链接、`tauri-plugin-updater` 桌面端自动更新 | `KEEP` | `requirements.md` 需求 6 | `design.md` §2.3.5、§3.2.5、§3.2.6、§3.3.6、§5、§6.4、§6.5 | 阶段 5 |
| `FP-089` | 服务端托管 Web 端（`docker/worker.Dockerfile`）、免地址登录、可信反代 Origin 校验与移动浏览器 `dvh`/安全区适配 | `KEEP` | `requirements.md` 需求 7 | `design.md` §2.3.6、§3.2.7、§3.3.7、§4.2、§6.6、`docs/ipc-and-ui-contracts.md` §6 | 阶段 6 |
| `FP-100` | 桌面端 Tailscale 管理 IPC、链接图标抓取（`link-favicons`）与“用其他应用打开”（`open-asset`） | `KEEP` | `requirements.md` 需求 8 | `design.md` §2.2、§3.3.8、`docs/ipc-and-ui-contracts.md` §4 | 阶段 5 |
