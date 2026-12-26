# 需求文档 - Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web

状态：Ready for Review

关联文档：[Spec 概览](README.md)、[设计文档](design.md)、[任务清单](tasks.md)、[IPC 与界面施工契约](docs/ipc-and-ui-contracts.md)

## 简介

原有桌面客户端基于重型跨平台 Web 壳构建，空载常驻内存普遍达 300–600 MB、安装包体量偏大、前端源码累计逾千个文件，且在 macOS 26（Tahoe）上无法直接呈现系统原生的液态玻璃（Liquid Glass）视觉通透质感。同时，随着服务端收敛为极简双容器（`worker` + `computer`）与单静态 Rust CLI（`botseat`），桌面端与服务端托管 Web 端迫切需要同步完成轻量化架构升级。

本 Spec 面向个人自托管用户、企业空间员工、远程浏览器访问者（含移动端浏览器）与高频桌面效率用户，通过 **Tauri v2 + Rust 原生 AppKit `NSGlassEffectView` 混合架构** 与 **全新极简同源 React 19 + Vite + Tailwind CSS v4 前端**，在将安装包压缩至 `10–25 MB`、空载内存降至 `80–150 MB` 的同时，完整交付全部核心业务界面、富媒体预览、离线耐用发送、`ScreenBot`、悬浮 `BotDock`、一键本地部署与托盘运维，以及 `worker` 容器同源托管的免地址登录桌面/移动 Web 端。

## 术语表

- **System**：由 Tauri v2 桌面端 Rust 原生宿主（`apps/desktop/src-tauri`）、全新极简同源前端（`apps/desktop/src`）与 `worker` 静态托管模块（`crates/botseat-server/src/web_static.rs`）共同构成的桌面与托管 Web 客户端体系。
- **液态玻璃混合架构（Liquid Glass Hybrid Architecture）**：在 macOS 26+ 由 Rust 侧调用真实 AppKit `NSGlassEffectView` / `NSGlassEffectContainerView` 仅渲染**主窗体侧边栏、标题栏、窗体框架与独立浮窗（悬浮 `BotDock`、`ScreenBot` 浮窗、控屏确认窗）**，透明 `WKWebView` 叠加承载正文内容区；**页内底部浮动胶囊与页内弹窗**统一采用 CSS 毛玻璃（或独立 `NSPanel`），避免下层原生玻璃无法折射上层 Web 内容且被不透明正文遮挡；提供运行时玻璃关闭开关用于降级与故障兜底；在 macOS 14/15 自动降级为 `NSVisualEffectView`，Windows 11 适配 Mica/Acrylic。
- **同源极简前端**：基于 React 19 + Vite + Tailwind CSS v4 精简编写的单一 Web 前端代码库（以首屏耗时、包体积预算、零重复模块与依赖边界为质量门禁），一份构建产物同时嵌入 Tauri v2 桌面应用并经 `docker/worker.Dockerfile` 打包进 `worker` 容器供浏览器托管访问。
- **离线耐用发送队列（Durable Send Journal）**：由桌面端 Rust 宿主维护的按账号作用域隔离的双槽交替原子落盘日志（`.a.json`/`.b.json` + 附件 Staging 目录），确保断网、崩溃或重启后未发送消息与大附件不丢失且不重复投递。
- **ScreenBot**：通过全局快捷键秒级捕获指针所在屏幕、在不激活主窗体的独立透明浮窗中支持重拍、语音听写与直接派发给指定 Bot 的桌面快捷入口。
- **BotDock**：独立无账号凭据的常驻置顶悬浮胶囊小窗（含紧凑胶囊、文件拖拽邀请态、快捷发送面板三表面），支持未读/待裁决/待评审徽标提示与全局跨应用文件拖拽投放。
- **托管 Web 模式（Hosted Web Mode）**：前端在普通桌面或移动浏览器中经 `http:`/`https:` 访问由 `worker` 容器托管的页面（无 Tauri 原生宿主桥接），自动锁定 `API_BASE = window.location.origin` 并免填服务器地址直达登录的运行模式。
- **有效源（Effective Origin）**：服务端依据直连 URL 或经鉴权/受信任反代转发头计算出的浏览器真实访问源（`<scheme>://<host>[:<port>]`）。
- **个人空间 / 企业空间**：分别对应直连独立 BotSeat Server 与勾选“连接到企业”接入 BotSeat Hub 的工作空间；二者身份、模型、任务、凭据严格隔离。

## 范围说明

### In Scope

- `FP-083`：Tauri v2 Rust 原生宿主架构（延续应用标识 `dev.botseat.desktop`）、macOS 26+ 原生 `NSGlassEffectView` 液态玻璃多窗口合成（**仅用于侧边栏、标题栏、窗体框架与独立浮窗**；页内底部浮动胶囊与页内弹窗用 CSS 毛玻璃或独立 `NSPanel`）、运行时玻璃关闭开关、macOS 14/15 `NSVisualEffectView` 与 Windows Mica/Acrylic 自动降级、macOS `Info.plist`/`entitlements` 权限与局域网明文 HTTP 策略、旧版 Electron 本地数据一次性可重入迁移、Developer ID 签名 + Apple 公证 DMG / Windows NSIS / Linux AppImage 打包流水线（含 macOS 26 & 27 签名产物真机零崩溃验收）；
- `FP-084`：全新极简 React 19 + Vite + Tailwind CSS v4 前端核心全量界面（个人/企业双入口登录、聊天与多 Bot 群聊、Outcome 规划/看板/决策收件箱/5 级交付依据、例行任务与日程、资料空间、插件与全量设置页、VNC 接管视图、实时语音与级联流式控屏面板、自适应 `audio/webm`→`audio/mp4` 录音格式探测、全局/应用内快捷键配置、桌面原生通知与中英文全量 i18n）；
- `FP-085`：全格式富媒体与附件预览（流式 Markdown、KaTeX、Mermaid、Shiki、PDF、Excel/CSV、DOCX、图片、音频/视频、VNC/实时语音面板）与 Rust 双槽原子耐用发送队列；
- `FP-086`：`ScreenBot` 全局快捷键（macOS 双修饰键和弦 + `Fn` 听写键、Windows/Linux 组合快捷键）、透明点击穿透浮窗、异步 PNG/JPEG 编码、自适应格式语音听写转写与耐用发送闭环；
- `FP-087`：悬浮 `BotDock` 液态玻璃常驻小窗、定时隐藏、点击快捷发送面板与全局跨应用文件拖拽投放（含 macOS File Promise 与魔数 MIME 校验）；
- `FP-088`：桌面端一键本地部署（驱动单静态 Rust `botseat` CLI 按 `--sandbox=none|docker|local-vm|e2b|daytona|boat|wuying` 自适应编排：`docker` 为 `worker` + `computer` 双容器，`none`/云沙箱为 `worker` 单容器，并支持按需 `caddy` 与个人模式 `voice-local` 容器运维白名单）、Windows 盘符选择、系统托盘服务管理与关窗常驻、本地容器/日志/自启/性能资源/本地代理可视化管理、系统代理自动探测同步、CLI/引擎资产专用 HTTP Range 断点续传与 SHA-256/签名校验下载器（`VerifiedDownloader`）、插件 OAuth 本地回环回调与 `botseat://` 深度链接、基于 `tauri-plugin-updater` 的桌面端多轨自动更新；
- `FP-089`：`worker` 容器（`docker/worker.Dockerfile`）静态托管 Web 端（`BOTSEAT_WEB_ROOT`）、路径安全与分层缓存头、同源/反代 `effectiveOrigin` 校验、免地址登录与 `localStorage` 令牌持久化、非安全 HTTP 上下文兼容，以及移动浏览器 `100dvh` 视口、`env(safe-area-inset-*)` 安全区与响应式抽屉适配；
- `FP-100`：桌面端 Tailscale 私有 HTTPS 管理 IPC（对接 `Spec 003` CLI，严禁开启 Funnel）、链接图标抓取（`link-favicons`，带 SSRF 防护与缓存）与“用其他应用打开”附件（`open-asset`，带安全扩展名校验）。

### Out of Scope

- 本机屏幕控制（Rust 跨平台抓屏、像素差分、键鼠注入、控屏确认/隐私遮挡浮层逻辑与宿主机 Chrome Cookie 桥接），归属独立 `Spec 013`（本 Spec 仅为控屏确认/提示浮层预留原生液态玻璃窗体挂载能力与设置项接口位）；
- 独立原生移动 App（iOS / Android，基于 Flutter + Rust Core），归属独立 `Spec 014`（本 Spec 仅负责移动端浏览器托管 Web 的响应式与安全区体验）；
- BotSeat Hub 企业管理后台本身的实现（独立仓库维护，本仓库与本 Spec 不得包含任何 Hub 私有源码）；
- Mac App Store 沙盒版上架（因需本机控屏、托管容器引擎拉起与透明原生合成，统一采用 Developer ID 签名 + Apple 公证 DMG 分发）；
- Linux 桌面端系统托盘常驻与托管引擎（Linux 保持关闭最后窗口即退出，并使用外部 Docker 引擎）。

## 需求

### 需求 1：Tauri v2 轻量原生宿主、液态玻璃分层与存量升级兼容（`FP-083`）

**用户故事：** 作为跨平台桌面用户（尤其是 macOS 26/27 与存量桌面端升级用户），我希望新桌面端启动迅捷、内存极低，在 macOS 26+ 上安全稳定地呈现原生液态玻璃视觉，可随时关闭原生玻璃兜底降级，且覆盖安装升级时权限声明完整、本地草稿与待发数据绝不静默丢失。

#### 验收标准

1. WHEN 应用在 macOS 26（Tahoe）及以上版本启动 THEN System SHALL 先评估 Tauri 2.12 内置液态玻璃 PR 稳定性再决定是否自建封装，并通过 Rust 侧 `objc2-app-kit` **仅在主窗体侧边栏、标题栏、窗体框架以及独立浮窗（悬浮 `BotDock`、`ScreenBot` 浮窗、控屏确认窗）**上挂载真实系统原生 `NSGlassEffectView` / `NSGlassEffectContainerView`（支持圆角、`Regular`/`Clear` 变体与明暗自适应）；**页内底部浮动胶囊与页内弹窗** SHALL 统一改用 CSS 毛玻璃（`backdrop-filter` + 语义化半透明表面）或独立 `NSPanel`，彻底规避下层原生玻璃无法折射上层 Web 内容且被不透明正文遮挡的分层陷阱。
2. WHEN 主窗体或浮窗加载前端页面或执行几何同步 THEN System SHALL 配置透明窗口与覆盖式标题栏（`transparent: true`、`titleBarStyle: "Overlay"`、`macOSPrivateApi: true`），透明 `WKWebView` 仅在正文消息流、文档预览与画布区呈现清晰高对比度内容；坐标同步 SHALL 同时校准 WebView 缩放比、窗口内容区偏移与 AppKit 翻转坐标系；在 **macOS 26 与 macOS 27 真机签名打包产物**上执行窗口缩放、自定义协议重载、多屏 DPI 跨屏迁移与 `ScreenBot` 点击穿透期间 SHALL 零崩溃、无白底闪烁、无边缘裁切错位与中文 IME 候选框漂移。
3. WHEN 用户在设置项或启动开关/环境变量中开启“关闭原生液态玻璃”，或应用运行在 macOS 14/15、Windows 或 Linux THEN System SHALL：
   - 运行时玻璃关闭开关生效时立即卸载/禁用 `NSGlassEffectView` 并平滑切换为安全回退样式（用于降级或系统版本故障兜底）；
   - macOS 14/15 按主版本号自动平滑降级为 `NSVisualEffectView`（侧边栏 `Sidebar`、浮窗 `HudWindow`/`Popover`），不因缺失 macOS 26 符号而崩溃；
   - Windows 11 启用原生 Mica / Acrylic（高对比度或透明关闭时回退纯色），Linux 合成器支持时启用半透明否则回退不透明底板。
4. WHEN 打包正式发布产物与声明系统权限 THEN System SHALL：
   - 延续现有应用标识 **`dev.botseat.desktop`**，输出 Developer ID 签名且通过 Apple Notarization 公证的 macOS DMG/ZIP、Windows NSIS 安装包与 Linux AppImage，且安装包体积与运行内存满足非功能需求 1 预算；
   - 在 macOS `Info.plist` 与 `entitlements` 中完整声明 `NSMicrophoneUsageDescription`、`NSLocalNetworkUsageDescription`、音频输入权限（`com.apple.security.device.audio-input`）以及 `NSAppTransportSecurity` 局域网明文 HTTP 连接策略（`NSAllowsLocalNetworking: true` 等，保障局域网自托管明文 HTTP 服务器直连不拦截）。
5. WHEN 存量旧版 Electron 桌面端用户覆盖升级后首次启动 THEN System SHALL 执行一次性、幂等可重入的本地数据迁移任务：探测并迁移旧版 `durable-send-files`、`durable-send-journal`、`bot-dock-settings.json` 与旧登录态/服务器地址记录，写入迁移完成标记且校验前保留源目录只读备份，确保本地草稿与待发记录不静默丢失（旧版会话令牌按安全策略允许引导重登，保留服务器地址与待发队列）。
6. WHEN 渲染进程尝试调用宿主能力 THEN System SHALL 强制最小权限 Tauri Capability 与显式窗口归属校验（主窗体、`ScreenBot` 浮窗、`BotDock` 三表面按独立窗口标识严格隔离命令权限），禁止未授权窗口读取会话凭据或触发本地部署写操作。

### 需求 2：极简前端核心业务全量界面与中英文 i18n（`FP-084`）

**用户故事：** 作为个人或企业空间的日常用户，我希望全新轻量化前端完整涵盖原有全部核心业务流程与中英文界面，且严格遵守企业空间的模型与数据隔离规则。

#### 验收标准

1. WHEN 用户进入登录与空间接入界面 THEN System SHALL 支持个人空间连接独立 BotSeat Server（欢迎页支持“连接已有服务器”与“在这台电脑部署”）以及勾选“连接到企业”接入 BotSeat Hub；企业空间与 Hub 断连时 SHALL 展示明确暂停状态并阻止交互，绝不自动回退或切换至个人服务器或个人模型；切回个人空间时 SHALL 清理企业会话态与内存缓存，不带走企业任务、凭据或用量记录。
2. WHEN 用户处于企业空间 THEN System SHALL 在侧边栏、设置页、对话顶部与快捷面板中彻底隐藏全部模型服务商、模型选择、思考档位与自定义模型配置入口（禁止添加或切换自定义模型），并在「设置 → 用量」中仅展示本人在当前企业的只读 Token 用量汇总与明细；所有模型、语音与生图均自动走 Hub 网关。
3. WHEN 用户使用对话与多 Bot 群聊工作区 THEN System SHALL 完整支持：
   - 侧边栏排序、未读计数、活动状态面板（总览 / 单 Bot / 任务详情与 `/needs-me` 徽标）及全局全文检索（`/api/v0/search`）；
   - 私聊与多 Bot 群聊（`@提及` 选择、多 Bot 接力进度、分支即时停止 `/stop`、已读回执、回复引用预览、统筹群目标 `GroupGoal` 与群任务看板 `GroupTask`、子代理运行态追踪）；
   - 全部对话交互卡片：提问卡片（回答/忽略）、用户表单卡片（含预填）、敏感凭据安全输入卡（密文直交不留历史明文）、富媒体与地图地点卡片、人工登录接管卡（`computer-handoff`）及外部发送草稿审阅卡（确认发送/修改/取消）。
4. WHEN 用户使用交付目标（Outcome）、例行任务、资料空间与插件设置 THEN System SHALL 完整支持：
   - Outcome 意图接单、规划线程、合同修订版本对比与批准、独立排期/截止日修改、工作项进度与任务全景看板、全局与单目标决策收件箱（`resolve`/`withdraw`）、现实人工动作卡（启停与提交回执）、5 级交付依据展示、预审采纳、最终验收、打回返工与自动验收规则；
   - 例行任务（`cron`/`interval`/`event`）管理、执行历史与试跑，以及日程视图与 iCalendar/CalDAV 订阅配置；
   - 资料空间（跨频道/Outcome 附件聚合、检索、置顶、下载与回收站恢复）；
   - 插件中心（市场源、压缩包/URL 导入、自定义 MCP-JSON、**Pipedream Connect + Composio 双轨托管连接器目录、OpenAPI 3.x（JSON/YAML）零代码导入**、连接状态、扫码配对与企业私有插件只读/禁用态联动）与全部分组设置页（通用、快捷键、本机电脑、模型[仅个人]、**工具目录与审批策略（智能 `LazyToolCatalog` 折叠阈值、按工具 `Auto`/`Pin`/`Lazy` 覆写及写操作 `Ask`/`Allow`/`Block` 策略）**、语音备忘录、服务器[含沙箱模式配置]、网页服务商、通知、更新、企业只读用量[仅企业]）。
5. WHEN 用户观看或接管虚拟电脑屏幕、录制语音备忘录或发起实时语音对话 THEN System SHALL 在应用内提供基于一次性 Ticket 的 VNC 画布（默认只读观察、一键申请/释放 `generation` 控制权、分辨率切换、状态横幅）、单聊/群聊实时语音全双工 Opus 控制面板（波形/音量反馈、随时打断 `barge-in`、实时字幕与级联流式控屏状态提示），且录音组件 SHALL 在启动/录音前通过 `MediaRecorder.isTypeSupported` 动态探测格式——优先 `audio/webm`，在 macOS 14/15 旧 WebKit 不支持时自动回退 `audio/mp4`（`Spec 008` 转写接口已支持）并透传真实 `mimeType`。
6. WHEN 用户在桌面端自定义应用快捷键或接收新消息通知 THEN System SHALL 支持在「设置 → 快捷键」中修改并持久化搜索、侧边栏、设置、听写、切换上/下 Bot 与 `ScreenBot` 快捷键（保存前拦截系统保留键、Windows `Ctrl+Alt`/AltGr 冲突与键位互冲突）；桌面主窗体失焦时 SHALL 对未静音 Bot 推送每会话 5 秒节流的静默原生通知，点击通知直接聚焦窗体并定位至对应消息/线程上下文。
7. WHEN 用户在 `zh-CN` 与 `en-US` 之间切换界面语言 THEN System SHALL 实时刷新前端页面、Rust 原生菜单、系统托盘、`BotDock` 右键菜单与错误提示，全部词条零缺失、无硬编码单语言残留。

### 需求 3：全格式富媒体预览与离线耐用发送队列（`FP-085`）

**用户故事：** 作为需要频繁与 Bot 交换文档、代码、表格和媒体的用户，我希望在应用内直接流畅预览所有常见格式附件，且在网络抖动或应用意外退出时，我发出的消息和大文件绝不丢失也不重复发送。

#### 验收标准

1. WHEN 对话或资料库包含富文本或附件 THEN System SHALL 支持以下全格式内嵌渲染与独立预览窗格（附带针对当前文件的快捷追问输入框与一键下载）：
   - **流式 Markdown**：支持 CJK 排版优化、任务列表、表格与流式增量渲染不抖动；
   - **数学公式与图表**：`KaTeX` 行内/块级公式渲染、`Mermaid` 流程图/时序图/类图渲染与缩放；
   - **代码高亮**：`Shiki` 多语言语法高亮、明暗主题同步与一键复制；
   - **文档与表格**：`PDF` 分页缩放预览、`Excel`（`.xlsx`/`.xls`）与 `CSV`/`TSV` 多 Sheet 网格浏览（表头冻结、单元格复制、大表分片保护）、`DOCX` 结构化正文渲染、纯文本/JSON/Diff 对比查看；
   - **多媒体与实时画布**：图片缩放旋转预览、音频波形/播放条、视频播放（单消息最多 20 个附件，文件/图片上限 25 MiB，视频上限 200 MiB），以及平滑衔接 VNC 画面与实时语音面板。
2. WHEN 用户在桌面端发送包含文本或附件的消息（含主窗体、`ScreenBot` 与 `BotDock` 来源）THEN System SHALL 先将二进制附件写入 Rust 宿主维护的独立 Staging 目录（附件字节不重复跨 WebView 传递），并将带唯一 `nonce` 的待发送条目写入按 `accountScope` 哈希隔离的 **双槽原子耐用发送日志（`DurableSendJournalStore`）**。
3. WHEN 写入耐用发送日志 THEN System SHALL 交替写入 `<scopeHash>.a.json` 与 `<scopeHash>.b.json`（先写 `.next` 临时文件 `0600` 权限 → `fsync` → 原子 `rename` → 目录 `sync`，附带单调递增 `generation` 与大小上限校验），确保任意时刻断电或崩溃至少保留一份完整有效的最新日志。
4. WHEN 网络断开、服务端暂不可达或桌面端重启恢复 THEN System SHALL 自动从双槽日志中读取最大有效 `generation` 恢复待发送队列，按原顺序与相同 `nonce` 自动指数退避补发（服务端幂等去重绝不重复落库），并在发送成功后自动清理对应 Staging 文件；用户可随时手动重试或取消失败条目。
5. WHEN 运行于浏览器托管 Web 模式 THEN System SHALL 自动切换为内存/IndexedDB 轻量回退队列，不调用桌面文件系统接口且保持一致的发送状态反馈。

### 需求 4：`ScreenBot` 全局快捷键截屏问答与听写浮窗（`FP-086`，`KEEP`）

**用户故事：** 作为高频使用桌面端向 Bot 提问的用户，我希望在任意应用中按下全局快捷键即可立即截取当前屏幕、随手语音或打字补充问题并直接发给指定 Bot，全程不打断当前工作流。

#### 验收标准

1. WHEN 用户首次启用或配置 `ScreenBot` 快捷键 THEN System SHALL 在 macOS 默认绑定双 `Command` 键和弦（支持切换为双 `Option`/`Shift`/`Control` 或普通组合快捷键，并可选监听独立 `Fn` 键用于按住听写），在 Windows/Linux 默认绑定 `Ctrl+Shift+2`；macOS 和弦与 `Fn` 键由 Rust 原生键盘监听模块以被动 EventTap（已授权输入监控）或修饰键轮询模式稳定运行。
2. WHEN 用户在任意前景应用中触发 `ScreenBot` 快捷键 THEN System SHALL：
   - 对 300 ms 内的重复连按防抖合并，并在浮窗入场动效期（1,650 ms）内忽略误触；
   - 校验已登录有效 `accountScope` 与非空 Bot 列表（未登录时聚焦主窗体提示登录）；
   - 在 macOS 未获屏幕录制权限时弹出引导对话框并可直达系统设置 `Privacy_ScreenCapture`；
   - 捕获光标当前所在显示器的原生帧，弹出覆盖该显示器、透明且默认点击穿透的非激活浮窗（macOS `NSPanel` 全空间/全屏可见，Windows `toolbar` 置顶），仅在交互组件区域开启鼠标接收，且在输入框获得键盘焦点时不强行激活主窗体。
3. WHEN 浮窗已展示且用户再次触发快捷键 THEN System SHALL 临时隐藏浮窗（80 ms 消隐）重新截取底层画面，保留当前已输入的草稿文本，同时中止上一张未发送截图的后台 PNG 编码任务。
4. WHEN 用户在浮窗内选择目标 Bot、输入说明文字（上限 100,000 字符）或使用语音听写（录音上限 25 MiB，按 `MediaRecorder.isTypeSupported` 优先选用 `audio/webm`、在 macOS 14/15 旧 WebKit 自动回退 `audio/mp4` 并透传真实 `mimeType`，经主窗体认证会话调用 `/api/v0/transcriptions` 转写，单次并发互斥）并点击发送 THEN System SHALL 后台异步编码无损 PNG（若超过 24 MiB 自动降级为 JPEG 质量 92%），通过 Staging 引用与 `nonce = "screenbot-<shotId>"` 交由主窗体走耐用发送队列投递，严禁将认证 Token 暴露给浮窗上下文。
5. WHEN 发生账号切换、登出、主窗体刷新/关闭或浮窗关闭 THEN System SHALL 递增 `accountEpoch`、立即重置浮窗状态、中止在途 PNG 编码与待决发送请求、停止进行中的听写录音并清理未接管的 Staging 文件；浮窗隐藏闲置超过 2 分钟后 SHALL 自动销毁释放内存。

### 需求 5：悬浮 `BotDock` 常驻小窗与全局文件拖拽投放（`FP-087`，`KEEP`）

**用户故事：** 作为多任务并行的桌面用户，我希望在屏幕一角常驻一个通透美观的液态玻璃悬浮 `BotDock` 胶囊，随时感知哪些 Bot 有新消息或待我裁决的目标，并能直接把 Finder/资源管理器中的文件拖到胶囊上秒发给 Bot。

#### 验收标准

1. WHEN 用户开启悬浮 `BotDock` 且主窗体已登录 THEN System SHALL 在屏幕工作区默认右下角（或记忆位置，拔除副屏时自动回退主屏工作区）显示独立无账号凭据的置顶非激活悬浮胶囊（macOS 26 挂载原生 `NSGlassEffectView` 液态玻璃，`NSPanel` 跨所有桌面空间与全屏应用可见；Windows 使用 `toolbar` 窗体），点击胶囊不夺取当前前景应用焦点。
2. WHEN 主窗体推送最新 `BotDockState` THEN 胶囊 SHALL 按活跃优先级展示带徽标的 Bot 头像（未读消息红标、待决策/待办黄标、待评审蓝标与全局运行脉冲），尺寸变化时按靠近屏幕左侧或右侧的锚点反向延展防止出界；点击带未读消息的 Bot 打开对应对话，点击仅待办目标的 Bot 打开 Outcome 视图；无未读时点击胶囊本体展开快捷发送面板（支持 `@选 Bot` 与普通聊天/目标模式切换）。
3. WHEN 用户在胶囊上拖拽移动位置 THEN System SHALL 通过宿主光标轮询（8 ms 间隔、30 秒超时保护）平滑更新窗口边界并防抖持久化位置（不依赖系统标题栏拖拽区，避免 Windows 右键误触系统菜单）；右键胶囊 SHALL 弹出中英文菜单，提供“打开 BotSeat”、临时隐藏（`5 分钟` / `30 分钟` / `60 分钟` / `今天隐藏` 至本地次日零点，跨重启持久生效并按 30 秒周期检查到期自动恢复）与“关闭机器人浮窗”。
4. WHEN 用户在系统任意应用（Finder、桌面、资源管理器、浏览器或主窗体）开始拖起文件且 `BotDock` 处于开启状态 THEN System SHALL 通过 Rust 原生全局拖拽探测器（macOS 经辅助功能监听拖拽与 File Promise；Windows 监听指针与 Shell 拖拽图像）自动将胶囊平滑切换为液态玻璃“文件投放邀请态”。
5. WHEN 用户将文件拖放（或粘贴）到 `BotDock` 胶囊、邀请态或快捷发送面板 THEN System SHALL：
   - 支持直接路径文件与 macOS 延迟兑现的 File Promise（独立临时目录读取，严格 `O_NOFOLLOW` 防符号链接穿越与路径名校验）；
   - 按文件魔数真实嗅探图片 MIME（`png`/`jpeg`/`gif`/`webp`，绝不轻信伪造扩展名），强制上限单次 10 附件、单文件与总计不超过 200 MiB；
   - 自动打开快捷发送面板挂载附件，用户发送时将字节写入宿主 Staging 目录并仅向主窗体传递引用与 `nonce` 走耐用发送队列投递；若遭拒绝则立即清理 Staging 文件。

### 需求 6：一键本地部署、托盘服务管理、断点续传下载与桌面生态集成（`FP-088`）

**用户故事：** 作为个人自托管桌面用户，我希望不打开终端就能完成本机双容器服务端部署、通过任务栏托盘与设置面板直观运维本地容器/自启/性能/代理，并确保下载与更新支持断点续传和严格签名校验。

#### 验收标准

1. WHEN 用户在欢迎页或「设置 → 服务器」选择“在这台电脑部署” THEN System SHALL 通过宿主 `LocalDeployManager` 调用单静态 Rust `botseat` CLI 执行 `bootstrap --json-progress`（支持选择 `--sandbox=none|docker|local-vm|e2b|daytona|boat|wuying`）：
   - 预检并展示宿主机内存、CPU 核心、可用磁盘、API 端口（默认 `8787`）可用性以及外部 Docker 引擎、托管引擎（macOS Lima / Windows WSL2）与 macOS 26+ 原生 `container` CLI 状态；当用户选择 `none` 或云沙箱（无影 / E2B / Daytona / Boat）时仅编排 `worker` 单容器，Windows 用户无需安装 WSL/Hyper-V 即可零阻塞部署；Windows 上本地存储支持选择 NTFS/ReFS 固定盘符并将路径指针写入 `installation-location.json`；
   - 仅通过非 TTY `stdin` 传递所有者用户名与密码 JSON（写入后立即擦除明文引用，并通过确定性 `aho-corasick` 多模式敏感串脱敏器〔含 URL/JSON 转义变体〕与正则键值掩码确保密码与 `*_TOKEN`/`*_SECRET`/`DATABASE_URL` 绝不出现在进度事件、日志与诊断包中）；
   - 2 秒内回传首条 NDJSON 进度事件，实时展示 `detect` → `engine` → `release` → `configure` → `pull` → `start` → `health` → `owner` 阶段与进度，支持安全取消（先发取消标记/信号允许 CLI 清理回滚，超时强杀进程树）、失败幂等重试与跨 Windows WSL 重启续跑（续跑不落盘密码）；
   - 仅允许对回环地址匹配的本机受管安装执行写操作（`canManageLocalInstallation`），且全部变更类操作经串行互斥锁保护，并发冲突返回 `BUSY`。
2. WHEN 桌面端下载独立 `botseat` CLI 载体或托管引擎资产（Lima / WSL2 资产）THEN System SHALL 使用 Rust 原生 **断点续传与校验下载器（`VerifiedDownloader`）**：
   - 写入带 `.part` 后缀的临时文件，重启或网络闪断重试时自动携带 `Range: bytes=<已下字节>-` 与 `If-Range`（基于 `ETag`/`Last-Modified`）续传；服务端返回 `200` 或元数据变更时自动从零重置；
   - 下载完成后强制校验固定 **SHA-256 摘要** 与发布 **Ed25519 / Sigstore 签名**，校验通过后方可执行原子 `rename` 替换目标文件；任何摘要不匹配、签名无效或校验文件返回 `404`/`410` SHALL 立即拒用并删除损坏临时文件，绝不静默跳过；
   - 明确与桌面端应用自更新的单一职责边界：`VerifiedDownloader` 仅负责独立 CLI 载体与托管引擎资产，桌面端应用自身更新统一由 `tauri-plugin-updater` 负责清单解析、签名校验、下载安装与重启，绝不平行维护两套应用自更新机制。
3. WHEN 桌面端在 macOS 或 Windows 运行 THEN System SHALL 展示自适应主题的系统托盘图标（macOS 单色模板图，Windows `.ico`）并启用关窗常驻：
   - 首次关闭主窗体弹出一次性后台运行提示；点击托盘图标、再次启动单实例或点击“打开 BotSeat”唤回主窗体；
   - 托盘右键菜单在 `<= 1.5s` 超时上限内同步最新状态（防过期滞留），本地模式包含：打开 BotSeat、只读状态摘要、服务管理…（深链直达 `botseat://app/v1/settings?id=local-services`）、启动/停止本地服务、重启本地服务、开机自动启动本地服务（复选框，托管引擎可切换，外部引擎置灰说明）、打开日志目录、退出（依据“退出应用时停止服务”开关提示是否保持本地服务运行）；远程模式仅展示打开与退出；
   - 系统关机、重启、注销（含 Windows `WM_QUERYENDSESSION`/`session-end`）与自更新重启 SHALL 置位退出标志，绝不因关窗隐藏逻辑拦截或延迟会话结束。
4. WHEN 用户在「设置 → 服务器 → 本地服务管理」中运维本机服务栈 THEN System SHALL 通过 CLI 结构化 `--json` 子命令提供：
   - 依据当前 `sandboxProvider` 展示运行中的服务列表（`docker` 模式为核心双容器 `worker` + `computer`；`none` 或云沙箱模式仅 `worker` 单容器，不将缺失本地 `computer` 判为异常；按需附加 `caddy` 与个人模式 `voice-local`，企业模式禁用 `voice-local`），查看健康状态、运行时长、CPU/内存实时指标（面板不可见时自动暂停轮询）、单容器重启及最近 `100`/`200`/`500` 行脱敏日志查看、筛选与复制；
   - 独立“开机自动启动本地服务”（Windows 用户级免 UAC 计划任务 / macOS LaunchAgent）与“登录时启动 BotSeat 桌面端（含最小化到托盘）”；
   - 容器级（`computer` 内存/CPU、`desktop` 内存、`worker` 并发，含轻量/均衡/高性能档位与当前值回显）及托管引擎级（macOS Lima VM 内存/CPU；Windows WSL2 当前值读取与备份后增量修改 `.wslconfig`）资源配置，失败自动回滚；
   - 本地服务与托管引擎代理配置（直连 / 跟随系统代理 / 手动 HTTP·HTTPS·SOCKS5 + `NO_PROXY`），支持自动探测操作系统代理（macOS `scutil --proxy` / Windows 注册表 `Internet Settings`），回环代理自动映射为容器可达宿主机网关并强制保留内网保护 `NO_PROXY`（含 `worker`、`computer` 与私有网段），提供一键连通性测试且严禁明文回显代理密码。
5. WHEN 用户执行插件 OAuth 授权、外部深链跳转或桌面端自更新 THEN System SHALL：
   - 支持按连接配置并解析 `oauthCallbackMode`（`auto` / `desktop` / `server` / `manual`）与 `oauthLoopbackPort`（`0` 自动或 `1024..=65535`）；在 `oauthCallbackMode = desktop` 时于 `127.0.0.1:<port>/callback` 启动带超时（5 分钟）、最大并发（8）、严格响应头（`no-store`/`frame-ancestors 'none'`）、重复参数拦截与恒定时间 `state` 比对的一次性本地回环服务器（并支持 `botseat://app/v1/oauth/callback` 深度链接回调），仅将授权码与 `state`/`redirectUri`（或提供商错误）转交当前选中服务端 `POST /api/v0/plugin-connections/:id/authenticate/callback` 完成 PKCE `S256` 换码与凭据加密落库（桌面端绝不自存第三方 Token）；
   - 统一通过 `tauri-plugin-updater` 支持 `stable` / `beta` 双轨道检查更新、展示 Markdown Release Notes（限长 64,000 字符）、分类报告网络/HTTP/清单/签名/不支持等失败类型，且验签通过后安全安装重启；桌面自更新后若 CLI 载体版本不一致由 `VerifiedDownloader` 自动校验换版，不破坏服务端更新代理。

### 需求 7：服务端托管 Web 端、免地址登录与移动浏览器 `dvh` 安全区适配（`FP-089`）

**用户故事：** 作为使用临时电脑、受限办公机或手机浏览器访问自托管 BotSeat 的用户，我希望直接在浏览器打开服务器地址就能免填地址直接登录并使用完整核心功能，在手机浏览器上也能获得不被地址栏和虚拟键盘遮挡的流畅交互。

#### 验收标准

1. WHEN `worker` 容器启动且配置了有效 `BOTSEAT_WEB_ROOT`（容器镜像默认 `/app/web`，指向同源前端 Vite 构建产物）THEN `crates/botseat-server` SHALL 在 API 鉴权中间件之前挂载静态文件处理器：
   - 仅处理 `GET` 与 `HEAD`（`HEAD` 返回空响应体与一致头），严格跳过保留路径（`/api`、`/api/*`、`/health`、`/caldav`、`/caldav/*`、`/calendar/feed/*`、`/.well-known/*`）；
   - 将 `/` 映射为 `index.html`，屏蔽非对外构建清单与桌面专用浮窗页面（`manifest.json`、`screenbot.html`、`botdock.html`、`screen-control-overlay.html`、`screen-control-confirm.html`）；
   - 拒绝空字节、反斜杠、解码异常、`..` 路径穿越及 `canonicalize` 越出 `BOTSEAT_WEB_ROOT` 边界的符号链接，统一返回纯文本 `404` 且不触发鉴权查询；
   - 统一附带 `X-Content-Type-Options: nosniff`，对 `/assets/*` 返回 `Cache-Control: public, max-age=31536000, immutable`，对 `.html` 返回 `Cache-Control: no-cache`，其他静态文件返回 `public, max-age=3600`；`BOTSEAT_WEB_ROOT` 未设置或不可读时打印告警并无损回退为纯 API 模式。
2. WHEN 浏览器通过本机、局域网 IP、Caddy 反代（携带合法 `x-botseat-proxy`）或 `BOTSEAT_ACCESS_MODE=proxy|tailscale` 可信内网反代同源访问登录或登出接口 THEN `crates/botseat-server` SHALL 基于可信规则计算 `effectiveOrigin` 放行同源请求，清除并忽略非可信客户端伪造的 `X-Forwarded-Proto`、`X-Forwarded-Host` 与内部头，对第三方跨站 `Origin` 坚决返回 `403 invalid_origin`。
3. WHEN 前端在普通浏览器中经 `http:` 或 `https:` 打开（无 Tauri 原生宿主桥接）THEN System SHALL 通过统一函数 `isHostedWebMode()` 判定为托管 Web 模式：
   - 锁定 `API_BASE = window.location.origin`（无视历史服务器地址缓存）；
   - 当 `auth_mode = required` 且未登录时跳过欢迎页、服务器地址页与本地部署向导，直接呈现用户名/密码登录表单（自动按 `GET /api/auth/config` 识别并标注当前是个人空间还是企业空间），隐藏“修改/切换服务器”入口；`auth_mode = disabled` 时自动进入工作区；
   - 将 Bearer 会话令牌同步持久化至 `localStorage`（隐私模式或配额异常时静默降级内存态），刷新保持登录态，主动登出或收到 `401` 时同步清空内存与 `localStorage` 并通过 `storage` 事件联动同源其他标签页退出。
4. WHEN 用户在非安全 HTTP 上下文（如 `http://192.168.x.x:8787`）或托管 Web 模式中使用功能 THEN System SHALL 自动启用基于 `crypto.getRandomValues` 的 `crypto.randomUUID` polyfill，屏蔽桌面端版本不兼容误报与纯桌面设置项（快捷键、本机电脑、BotDock、本地服务管理、桌面自更新），并对依赖安全上下文的麦克风/实时语音能力展示清晰 HTTPS/`localhost` 引导而非白屏崩溃。
5. WHEN 用户在移动浏览器（iOS Safari、Android Chrome、微信/企微内置浏览器）打开托管 Web 端 THEN System SHALL：
   - 使用 `100dvh` 动态视口高度与 `viewport-fit=cover` + `interactive-widget=resizes-content`，配合 `visualViewport` 监听确保输入栏紧贴虚拟键盘上方、不被浏览器地址栏或软键盘遮挡；
   - 在顶部导航栏、侧边抽屉与底部输入栏正确应用 `env(safe-area-inset-top/right/bottom/left)` 适配灵动岛与底部手势条；
   - 在窄屏断点（`< 768px`）自动切换为单栏内容区 + 滑动/点击抽屉式侧边栏、全屏模态预览与 `>= 44×44px` 触控热区，支持完整的对话、决策审批、资料预览与 VNC 触控观察。

### 需求 8：桌面端 Tailscale 管理、链接图标抓取与外部应用打开附件（`FP-100`，`KEEP`）

**用户故事：** 作为桌面端自托管与日常办公用户，我希望在桌面端设置里直接开关和查看本机 Tailscale 私有 HTTPS 远程访问，在对话中流畅展示网页链接图标，并能一键用系统其他专业应用打开下载好的文档与素材附件。

#### 验收标准

1. WHEN 用户在「设置 → 服务器 → 远程访问」管理本机 Tailscale 私有 HTTPS THEN System SHALL 通过宿主 IPC（`local_server_tailscale_{status,enable,disable}`，受回环本机安装校验与串行互斥锁保护）调用单静态 `botseat` CLI 的 `tailscale {status,enable,disable} --json`，准确展示节点状态、路由归属（`botseat`/`external`/`none`）与 HTTPS 公开就绪度；严禁启用 Tailscale Funnel，失败时展示脱敏错误并自动回滚。
2. WHEN 对话消息、资料条目或网页卡片需要展示外部 URL 站点图标 THEN System SHALL 提供宿主 IPC `link_favicon_fetch`（`link-favicons`），由 Rust 宿主侧执行安全的链接图标抓取：仅允许 `http://` 与 `https://` 公开目标（强制拦截私网/回环/链路本地/云 metadata 地址防 SSRF）、限制重定向次数（`<= 3`）、单图标体积上限（`<= 256 KiB`）与请求超时（`<= 5 s`），仅接受合法图片 MIME（`png`/`jpeg`/`gif`/`webp`/`ico`/`svg` 经安全清洗）并在本地磁盘按域名哈希做 TTL 缓存。
3. WHEN 用户在附件预览窗格或消息附件菜单点击“用其他应用打开” THEN System SHALL 提供宿主 IPC `open_asset`（`open-asset`），仅限 `main` 窗体调用：校验附件标识并落盘至受控临时打开目录（强制净化文件名防路径穿越）、拦截高风险可执行文件扩展名（如 `.app`/`.command`/`.sh`/`.exe`/`.bat`/`.cmd`/`.msi`/`.ps1`/`.scr` 等）以防误执行，校验通过后调用操作系统原生打开器（macOS `NSWorkspace` / Windows `ShellExecute` / Linux `xdg-open`，可选弹出“打开方式”或揭示于访达/资源管理器）。

## 非功能需求

### 非功能需求 1：性能与体积预算

1. WHEN 构建正式桌面安装包 THEN macOS DMG、Windows NSIS 与 Linux AppImage 体积 SHALL 控制在 `10–25 MB` 区间；桌面端冷启动至首屏可交互 SHALL `< 500 ms`；单窗体空载常驻内存 SHALL 控制在 `80–150 MB`（较原重型桌面壳降低 60% 以上）。
2. WHEN 执行前端静态构建并经 `docker/worker.Dockerfile` 打包入 `worker` 容器 THEN `worker` 容器内 `/app/web` 静态产物总增量体积 SHALL `< 15 MB`（含按需懒加载的 KaTeX/Mermaid/Shiki/PDF/Excel 分包），主入口首屏 JS（gzip）`< 250 KB`，托管 Web 局域网首屏可交互耗时（TTI）`< 1.0 s`，且前端构建零引入任何桌面二进制下载。
3. WHEN 触发 `ScreenBot` 快捷键或右键点击系统托盘 THEN `ScreenBot` 截屏至浮窗首帧展现 SHALL `< 250 ms`（暖窗态），托盘菜单弹出响应 SHALL `<= 1.5s`，窗口隐藏或切离本地服务管理面板时后台轮询 CPU 占用趋近于 0。

### 非功能需求 2：可靠性与安全边界

1. WHEN 发生任意应用崩溃、强制结束或断电 THEN 双槽耐用发送日志 SHALL 保留至少一个完整的最新生成版本，旧版 Electron 数据迁移 SHALL 幂等可重入且保留校验前只读备份，断点续传下载器 SHALL 不留下半截目标可执行文件或损坏配置。
2. WHEN 处理任意多窗口消息、IPC 参数、文件路径、外部链接图标或下载包 THEN Rust 宿主 SHALL 严守最小权限隔离：浮窗与 `BotDock` 永不接触认证令牌；`link-favicons` 拦截私网 SSRF；`open-asset` 拦截可执行类型与路径穿越；所有 CLI/引擎下载资产强制校验 SHA-256 与签名，应用自更新由 `tauri-plugin-updater` 统一验签；所有日志与诊断文本经脱敏管道过滤凭据与敏感环境变量。
3. WHEN 企业空间处于活跃状态 THEN 前端与宿主 SHALL 协同服务端强制执行双仓隔离规范：隐藏全部模型配置入口，禁用个人 `voice-local` 本地运维项，拦截任何尝试切换或回退至个人服务器的行为。

### 非功能需求 3：可维护性与架构简洁度

1. WHEN 组织全新极简前端工程 `apps/desktop/src` THEN 工程 SHALL 以**首屏加载耗时、包体积预算、零重复模块与清晰依赖边界**为硬性质量门禁（不设僵化文件数量指标）：禁止跨特性域出现循环依赖、禁止同一业务逻辑存在桌面/Web 两份重复实现，且所有宿主能力访问必须收口在统一 `HostBridge` + `isHostedWebMode()` 边界之后。
2. WHEN 扩展本地运维能力或桌面平台视觉效果 THEN System SHALL 保持“Rust CLI 负责容器与配置落盘 → Tauri 宿主负责平台原生能力/安全校验/IPC → 轻量前端负责展示交互”的单向清晰分层；设计令牌与组件样式严格遵循 [docs/design-system-and-tokens.md](docs/design-system-and-tokens.md) 单一事实源。
3. WHEN 在后端并行开发或离线演示阶段启用前端 Demo 模式 THEN Demo 数据源 SHALL 严格封装在 `apps/desktop/src/lib/` 的独立 `DemoAdapter` 中并通过显式开关激活（默认关闭，绝不渗入业务组件分支），且任何以 Demo 模式完成的 UI 模块在最终验收前仍须切换至真实后端完成端到端业务闭环验收。

## 成功定义

- macOS 26 与 macOS 27 真机上，签名打包产物验证主窗体侧边栏/标题栏/窗体框架及独立浮窗（`BotDock`/`ScreenBot`/控屏确认窗）真实呈现原生 `NSGlassEffectView`，页内底部胶囊与弹窗采用 CSS 毛玻璃无分层遮挡，运行时玻璃关闭开关可一键降级，缩放、自定义协议重载、DPI 跨屏迁移与 `ScreenBot` 点击穿透零崩溃；macOS 14/15 自动降级 `NSVisualEffectView` 且录音自动回退 `audio/mp4`，Windows 11 Mica/Acrylic 与 Linux 降级验证通过；
- 应用延续 `dev.botseat.desktop` 标识、`Info.plist`/`entitlements` 权限与局域网明文 HTTP 策略完备，旧版 Electron 本地数据迁移幂等可重入无草稿丢失；安装包体积处于 `10–25 MB`、冷启动 `< 500 ms`、空载内存 `80–150 MB`、主入口首屏 JS（gzip）`< 250 KB`、零重复模块与零循环依赖；
- 全量核心业务页面、企业空间只读用量与模型隐藏守卫、全格式富媒体预览、双槽耐用发送队列、`ScreenBot`、`BotDock`（含全局拖拽 File Promise）、一键本地部署（含 `voice-local` 个人运维白名单与 `VerifiedDownloader` CLI/引擎校验下载）、托盘运维、OAuth 回调、`tauri-plugin-updater` 自更新以及 `FP-100`（Tailscale IPC、`link-favicons`、`open-asset`）全部通过自动化与真机验收；
- `worker` 容器（`docker/worker.Dockerfile`）托管 Web 端在桌面 Chrome/Safari/Firefox 与 iOS Safari / Android Chrome 上通过免地址登录、反代 Origin 校验、局域网非安全 HTTP 兼容与 `100dvh`/安全区响应式验收。
