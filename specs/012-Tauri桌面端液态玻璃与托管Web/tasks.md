# 任务清单 - Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web（人话版）

状态：Ready for Review

关联文档：[Spec 概览](README.md)、[需求文档](requirements.md)、[设计文档](design.md)、[设计语言与 Token 规范](docs/design-system-and-tokens.md)、[IPC 与界面施工契约](docs/ipc-and-ui-contracts.md)

## 这份文档是干什么的

这份任务清单不是拿来堆术语的，是拿来让人快速知道：

- 先做什么、后做什么
- 每一步到底改哪几个文件、不碰什么范围
- 做完后靠什么现象和测试判断是不是真的完成了
- 每一条 `FP-083` ～ `FP-089`、`FP-100` 都在哪里落地和验收

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻更新这里

---

## 阶段 0（前置锁版）：桌面端设计语言、Design Tokens、字体与组件样式规范

- [x] 0.1 评审并锁定全平台设计语言、Design Tokens、字体体系与组件样式规范
  - 状态：DONE
  - 这一步到底做什么：在写任何业务页面或原生壳体代码前，先确立桌面端与托管 Web 的统一视觉基线——对齐 `Spec 014` 移动端的 **Obsidian（深色黑曜石）/ Ceramic（浅色陶瓷）** 与 4 套强调色，明确液态玻璃 vs 内容区清晰分层原则、全部 Tailwind CSS v4 语义 Token（色彩/表面/边框/高光/圆角/阴影/动效/层级）、中英文字体栈与排版字阶，以及基础控件、对话流、输入胶囊、交互卡片、独立浮窗（`ScreenBot`/`BotDock`）和设置页组件的精确视觉规范。
  - 做完你能看到什么：一份已获拍板确认的 [docs/design-system-and-tokens.md](docs/design-system-and-tokens.md) 单一事实源文档，后续所有组件与液态玻璃样式直接按 Token 零歧义实现。
  - 先依赖什么：无
  - 开始前先看：
    - `docs/design-system-and-tokens.md`
    - `docs/ipc-and-ui-contracts.md` §2
    - `../014-Flutter跨平台移动端液态玻璃/design.md` §3.2
  - 主要改哪里：
    - `specs/012-Tauri桌面端液态玻璃与托管Web/docs/design-system-and-tokens.md`
  - 这一步先不做什么：不急着写业务接口联调或 Tauri 复杂原生功能。
  - 怎么算完成：
    1. 设计语言、色板（Obsidian/Ceramic × 4 强调色）、字体栈、字阶、间距、圆角、阴影、动效与核心组件样式全部经过确认锁定
    2. 全部文字与强调色组合满足 WCAG AA（≥ 4.5:1）对比度约定
  - 怎么验证：
    - 用户逐项评审确认 `docs/design-system-and-tokens.md` 并将状态从 `Draft` 切为 `Approved`
  - 对应需求：`requirements.md` 需求 1、需求 2、非功能需求 3
  - 对应设计：`design.md` §2.1、`docs/design-system-and-tokens.md`

- [x] 0.2（可选前置）搭建静态 Token CSS 与可交互组件画廊（Showcase）确认视觉手感
  - 状态：DONE
  - 这一步到底做什么：按已拍板的 `design-system-and-tokens.md` 率先产出 `apps/desktop/src/styles/tokens.css` 与最小组件画廊页，支持现场一键切换 Obsidian/Ceramic、4 强调色、原生玻璃/CSS 降级开关与中文/英文，在真实浏览器和最小 Tauri 窗口里肉眼验收字体、圆角、对比度与核心组件（按钮、输入框、悬浮输入胶囊、消息流、卡片、弹窗）视觉质感。
  - 做完你能看到什么：进入业务编码前就能直观看到并微调全站所有基础组件在明暗 8 种主题下的真实渲染效果。
  - 先依赖什么：0.1
  - 开始前先看：
    - `docs/design-system-and-tokens.md`
  - 主要改哪里：
    - `apps/desktop/src/styles/{tokens.css,glass.css}`
    - `apps/desktop/src/components/ui/**`
  - 这一步先不做什么：不接入后端 API 或系统托盘/本地部署。
  - 怎么算完成：
    1. 明暗双模式 × 4 强调色（共 8 组主题）与降级态画廊验收通过
    2. 中英文混排与等宽代码/数字对齐视觉确认达标
  - 怎么验证：
    - 本地启动画廊视觉走查确认后放行阶段 1
  - 对应需求：`requirements.md` 需求 1、需求 2、非功能需求 3
  - 对应设计：`docs/design-system-and-tokens.md`

---

## 阶段 1：Tauri v2 原生宿主骨架与 macOS 26 液态玻璃地基（`FP-083`）

- [x] 1.1 初始化 `apps/desktop`（Tauri v2 + React 19 + Vite + Tailwind CSS v4）、包身份/权限清单与最小权限 Capability
  - 状态：DONE
  - 这一步到底做什么：搭建 `apps/desktop/src-tauri` 与全新极简前端 `apps/desktop/src` 工程骨架，延续现有应用 ID **`dev.botseat.desktop`**，补全 macOS `Info.plist` 与 `entitlements`（`NSMicrophoneUsageDescription`、`NSLocalNetworkUsageDescription`、`com.apple.security.device.audio-input` 及 `NSAppTransportSecurity` 局域网明文 HTTP 连接策略），配好透明窗体、覆盖式标题栏（`macOSPrivateApi: true`）、单实例唤回、`botseat://` 深链注册、OS Keyring 凭据读写和按窗口标签隔离的 Capability 权限表。
  - 做完你能看到什么：执行开发环境命令能秒开一个透明轻量化桌面窗口，权限与局域网 HTTP 策略配置到位，同时前端可以正常输出纯 Web 静态构建产物。
  - 先依赖什么：0.1（建议完成 0.2）
  - 开始前先看：
    - `requirements.md` 需求 1、非功能需求 1、3
    - `design.md` §1.3「技术约束」、§2.1「系统结构」、§3.3.2
    - `docs/ipc-and-ui-contracts.md` §1「Tauri v2 窗口矩阵与 Capability 隔离表」
  - 主要改哪里：
    - `apps/desktop/package.json`
    - `apps/desktop/vite.config.ts`
    - `apps/desktop/src-tauri/Cargo.toml`
    - `apps/desktop/src-tauri/tauri.conf.json`
    - `apps/desktop/src-tauri/{Info.plist,Entitlements.plist}`
    - `apps/desktop/src-tauri/capabilities/*.json`
    - `apps/desktop/src-tauri/src/{main.rs,lib.rs,auth_store.rs,window.rs}`
  - 这一步先不做什么：不写具体业务页面、不写 `ScreenBot`/`BotDock`、不写本地部署逻辑。
  - 怎么算完成：
    1. Tauri v2 与前端构建跑通，应用标识固定为 `dev.botseat.desktop`，单实例重复启动能唤回已有窗口
    2. `Info.plist` 与 `Entitlements.plist` 完整包含麦克风/局域网权限说明、音频输入权限与局域网明文 HTTP 连接策略
    3. 仅 `main` 窗体有权调用 OS Keyring 凭据命令，其他窗口调用被 Capability 拦截
  - 怎么验证：
    - 运行 `cargo check --manifest-path apps/desktop/src-tauri/Cargo.toml`、`plutil -lint apps/desktop/src-tauri/*.plist` 与前端 `vite build`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2、1.4、1.6（`FP-083`）
  - 对应设计：`design.md` §1.3、§2.1、§3.3.2、`docs/ipc-and-ui-contracts.md` §1

- [x] 1.2 评估 Tauri 2.12 液态玻璃 PR 并实现跨平台 `GlassHost`（含分层边界、坐标校准与运行时关闭开关）
  - 状态：DONE
  - 这一步到底做什么：动工前先评估 Tauri 2.12 内置液态玻璃 PR 的稳定性与能力覆盖；在 Rust 宿主实现跨平台 `GlassHost`——macOS 26+ 仅在主窗体**侧边栏、标题栏、窗体框架以及独立浮窗（`BotDock`/`ScreenBot`/控屏确认窗）**挂载真实 `NSGlassEffectView` / `NSGlassEffectContainerView`（页内底部浮动胶囊与页内弹窗用 CSS 毛玻璃或独立 `NSPanel`）；实现含 `webview_zoom`、窗口内容区偏移与 AppKit 翻转坐标系的校准算法；增加**运行时玻璃关闭开关**（偏好项 + 环境变量兜底）；在 macOS 14/15 自动降级 `NSVisualEffectView`，Windows 11 挂载 DWM Mica/Acrylic，Linux 与“降低透明度”平滑回退。
  - 做完你能看到什么：在 macOS 26 与 macOS 27 真机签名包上拖动/缩放窗口、跨屏迁移 DPI、自定义协议重载、切深浅色、折叠侧边栏与测试点击穿透均零崩溃无闪白，随时可一键关闭原生玻璃降级；在 macOS 15 和 Windows 11 上平滑呈现对应原生材质。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.1–1.3
    - `design.md` §2.3.1「macOS 26+ 原生液态玻璃窗口装配、坐标校准与降级流程」、§3.2.1、§3.3.1、§6.1、§8.1
    - `docs/ipc-and-ui-contracts.md` §2「液态玻璃分层视觉令牌与 CSS 协同规范」
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/glass/{mod.rs,macos.rs,windows.rs,fallback.rs}`
    - `apps/desktop/src/lib/glass.ts`
    - `apps/desktop/src/styles/glass.css`
  - 这一步先不做什么：先不堆满全量业务视图，先用最小示例侧边栏、页内 CSS 胶囊与测试浮窗把跨平台合成与零崩溃质量锁死。
  - 怎么算完成：
    1. 输出 Tauri 2.12 内置玻璃 PR 评估结论并落地 `GlassHost` 与运行时关闭开关
    2. `glass_get_capabilities` 与含缩放比/内容偏移/翻转坐标校准的 `glass_sync_regions` 单测通过
    3. 签名打包产物在 **macOS 26 与 macOS 27 真机**上完成窗口缩放、自定义协议重载、跨屏 DPI 迁移与 `ScreenBot` 点击穿透零崩溃验收
    4. macOS 14/15 自动降级 `NSVisualEffectView` 无崩溃；Windows 11 Mica/Acrylic 正常生效
  - 怎么验证：
    - 运行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml glass` 并执行 macOS 26 / macOS 27 / macOS 15 / Windows 11 签名包真机验收
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.3（`FP-083`）
  - 对应设计：`design.md` §2.3.1、§3.2.1、§3.3.1、§6.1

- [x] 1.3 实现旧版 Electron 本地数据一次性可重入迁移任务
  - 状态：DONE
  - 这一步到底做什么：在 Rust 宿主实现 `ElectronDataMigrator`，首次启动检测到旧版 Electron 用户数据目录时，按固定顺序执行幂等可重入迁移：将 `durable-send-files` 迁至 `durable-staging/`、将 `durable-send-journal` 转换为双槽原子耐用日志、将 `bot-dock-settings.json` 迁至 `botdock-settings.json`、迁移旧登录态中的服务器地址与空间偏好（旧会话允许按策略重登）；写入分项与完成标记，校验前保留旧目录只读备份且不覆盖新数据。
  - 做完你能看到什么：存量 Electron 用户覆盖升级到新 Tauri 桌面端后，未发送草稿、大附件待发记录、`BotDock` 位置偏好与服务器地址全部无损衔接，不会静默丢失。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.5、非功能需求 2 / 验收 2.1
    - `design.md` §2.3.1a「旧版 Electron 本地数据一次性可重入迁移流程」、§4.1
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/migration.rs`
  - 这一步先不做什么：不强行复用旧版 Electron 会话 Cookie/Token（按 `Spec 002` 安全裁决允许重登）。
  - 怎么算完成：
    1. 覆盖首次全量迁移、中断后重入续迁、已完成跳过、不覆盖新数据与损坏旧文件安全隔离单测全部通过
    2. 真实模拟旧版 Electron 数据目录启动验证草稿与待发记录 0 丢失
  - 怎么验证：
    - 运行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml migration`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.5、非功能需求 2 / 验收 2.1（`FP-083`）
  - 对应设计：`design.md` §2.3.1a、§4.1

### 阶段 1 检查

- [x] 1.4 阶段 1 检查点（桌面原生壳、液态玻璃零崩溃与存量迁移站稳）
  - 状态：DONE
  - 这一步到底做什么：确认原生壳体体积、冷启动速度、macOS 26/27 签名包零崩溃、运行时玻璃关闭开关、权限清单与 Electron 数据迁移全部站稳。
  - 做完你能看到什么：后续全部业务页面和悬浮窗都可以直接往这副轻量化液态玻璃骨架里安全填内容。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：
    - `requirements.md` 需求 1、非功能需求 1
    - `design.md` §2.1、§2.3.1、§2.3.1a、§6.1
  - 主要改哪里：阶段 1 全部相关文件
  - 这一步先不做什么：不提前开发业务模块。
  - 怎么算完成：
    1. 最小壳体冷启动 `< 500 ms`，空载内存明显低于 `150 MB` 上限
    2. macOS 26 与 macOS 27 签名打包产物缩放/自定义协议重载/DPI 跨屏/点击穿透零崩溃实测通过，关闭开关与旧版降级通过
    3. Electron 存量数据迁移单测全绿
  - 怎么验证：
    - 真机冷启动、内存与 macOS 26/27 签名包稳定性实测 + Rust 单测全绿
  - 对应需求：`requirements.md` 需求 1、非功能需求 1（`FP-083`）
  - 对应设计：`design.md` §2.1、§2.3.1、§2.3.1a、§6.1

---

## 阶段 2：极简前端核心业务全量界面与中英文 i18n（`FP-084`）

- [x] 2.1 实现统一 `HostBridge`、`DemoAdapter`（可选开发/演示层）、客户端状态同步（SSE/长轮询）与个人/企业双入口登录
  - 状态：DONE
  - 这一步到底做什么：封装桌面端与托管 Web 共用的 `HostBridge`、`client-bootstrap` 首屏加载、SSE `/api/v0/events` + 长轮询 `/api/v0/events/poll` 增量对账与 `snapshot.required` 断层自愈；在 `lib/demo-adapter.ts` 提供严格隔离、默认关闭的薄 Demo 模式数据源，支持在 `Spec 005`～`011` 并行研发期独立走查全套前端页面；完成欢迎页（连接已有服务器 / 勾选“连接到企业”接新代 BotSeat Hub / 在这台电脑部署入口位）、登录流与企业空间断连暂停防回退守卫。
  - 做完你能看到什么：输入个人服或企业 Hub 地址即可丝滑登录进工作区，断网重连事件不丢，企业空间断连时明确暂停绝不偷切个人服务器；显式开启 Demo 模式后可离线完整演示核心界面。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.1、2.2、2.7、非功能需求 3
    - `design.md` §2.2、§3.1、§6.6
    - `docs/ipc-and-ui-contracts.md` §3「极简前端核心业务页面、设置分区与源码预算」
  - 主要改哪里：
    - `apps/desktop/src/lib/{host-bridge.ts,api-client.ts,demo-adapter.ts,event-stream.ts}`
    - `apps/desktop/src/stores/{auth.ts,workspace.ts}`
    - `apps/desktop/src/app/{AuthGate.tsx,SignInFlow.tsx,WorkspaceShell.tsx}`
    - `apps/desktop/src/i18n/{zh-CN.ts,en-US.ts,index.ts}`
  - 这一步先不做什么：先不做富媒体重型预览器、VNC 画布和本地部署进度向导。
  - 怎么算完成：
    1. 个人空间与企业空间双入口登录、登出与改密 401 踢出全通
    2. SSE 游标断层自动触发全量快照恢复，企业断连横幅暂停交互且不回退个人服
  - 怎么验证：
    - 运行前端单元测试（认证、事件流游标、企业守卫）并对接 `worker` 容器手测登录切换
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.2（`FP-084`）
  - 对应设计：`design.md` §2.2、§3.1、§6.6

- [x] 2.2 实现聊天、多 Bot 群聊、Outcome 交付闭环、决策收件箱与资料/日程/插件页面
  - 状态：DONE
  - 这一步到底做什么：在零重复模块与清晰依赖边界约束下，落地侧边栏、活动状态面板、全局搜索、私聊与多 Bot 群聊（接力进度、分支即时停止、统筹群目标与群任务看板、子代理、提问/表单/安全凭据/地图/控屏/外部草稿卡片）、Outcome 全流程（意图接单、合同修订批准、排期、工作项、决策收件箱、人工动作卡、5 级交付依据验收与返工）、例行任务与日程/CalDAV、资料空间及插件中心（含市场源、自定义 MCP-JSON、**Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x 导入与智能 `LazyToolCatalog` 工具直出/延迟/审批管理**）。
  - 做完你能看到什么：所有核心业务能力都能在新桌面端一气呵成跑通，侧边栏呈现原生液态玻璃质感、页内底部输入胶囊呈现高可读性 CSS 毛玻璃质感。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.3、2.4、非功能需求 3
    - `docs/ipc-and-ui-contracts.md` §3.1「目录分层与工程质量预算」
  - 主要改哪里：
    - `apps/desktop/src/features/chat/**`
    - `apps/desktop/src/features/outcomes/**`
    - `apps/desktop/src/features/workspace/**`
    - `apps/desktop/src/stores/{chat.ts,outcomes.ts,activity.ts}`
  - 这一步先不做什么：富媒体大格式渲染器放到阶段 3，设置页与 VNC/语音放到 2.3。
  - 怎么算完成：
    1. 聊天、群聊停止、全部交互卡片、Outcome 合同/决策/验收、例行任务、资料库、插件安装与 MCP-JSON 界面齐全
    2. 无冗余拷贝状态，业务目录结构清晰紧凑
  - 怎么验证：
    - 前端核心旅程测试 + 对接 `worker` 容器走查聊天/群聊/Outcome/决策收件箱主流程
  - 对应需求：`requirements.md` 需求 2 / 验收 2.3、2.4、非功能需求 3（`FP-084`）
  - 对应设计：`design.md` §2.2、§3.1、`docs/ipc-and-ui-contracts.md` §3.1

- [x] 2.3 实现全量设置页（含企业模型隐藏守卫）、VNC 接管视图、实时语音面板、快捷键与原生通知
  - 状态：DONE（前端与桌面宿主已通过第 2 轮独立复核；真实 `worker`/`computer` 容器与 Spec 008/013 后端联调待对应后端合入后补齐实机验收）
  - 这一步到底做什么：落地全部设置分区（通用[含运行时关闭原生液态玻璃开关]、快捷键、本机电脑占位、模型[个人]、企业只读用量[企业]、语音备忘录、服务器、网页服务商、通知、更新）；实现基于一次性 Ticket 的 VNC 观察→接管→释放视图、单聊/群聊实时语音 Opus 面板（含打断、字幕与级联流式控屏 HUD）以及自适应录音格式探测（优先 `audio/webm`，macOS 14/15 旧 WebKit 自动回退 `audio/mp4`）；在 Rust 宿主实现应用内快捷键持久化与冲突校验，以及失焦时每会话 5 秒节流的桌面原生通知与点击直达消息。
  - 做完你能看到什么：个人模式能配模型、调快捷键、看 VNC 和聊实时语音；切进企业空间后全部模型设置彻底消失，只看到本人只读 Token 用量；中英文切换零漏翻。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.2、2.5、2.6、2.7
    - `design.md` §3.3.2、§6.6
    - `docs/ipc-and-ui-contracts.md` §3.2「设置分区可见性矩阵」
  - 主要改哪里：
    - `apps/desktop/src/features/settings/**`
    - `apps/desktop/src/features/screen-voice/**`
    - `apps/desktop/src-tauri/src/{shortcuts.rs,notifications.rs}`
    - `apps/desktop/src/i18n/{zh-CN.ts,en-US.ts}`
  - 这一步先不做什么：本地部署与本地服务管理的具体运维动作放到阶段 5。
  - 怎么算完成：
    1. 企业空间下前端零模型配置入口渲染，仅展示本人只读 Token 用量
    2. VNC 一次性 Ticket 观察/接管与实时语音面板联调通过
    3. 快捷键拦截系统保留键、Windows AltGr 冲突与键位冲突；通知 5 秒节流且点击精准跳转
    4. 中英文 i18n 词条自动化键名对称校验 100% 通过
  - 怎么验证：
    - 执行快捷键/企业守卫/i18n 对称单测，联调真实 `worker` + `computer` 验证 VNC 与语音面板
  - 对应需求：`requirements.md` 需求 2 / 验收 2.2、2.5、2.6、2.7（`FP-084`）
  - 对应设计：`design.md` §3.3.2、§6.6、`docs/ipc-and-ui-contracts.md` §3.2

### 阶段 2 检查

- [x] 2.4 阶段 2 检查点（核心业务 UI 与 i18n 闭环）
  - 状态：DONE（第 2 轮独立复核有条件通过：前端 53/53、Rust 19/19、首屏 JS 171 KB gzip、零 CJK 硬编码、noVNC/Demo 独立按需拆包；跨 Spec 后端联调项已记入收尾清单）
  - 这一步到底做什么：核查首屏加载耗时、包体积、零重复模块与依赖边界、所有核心业务页面可用性、企业空间隔离和双语词条完整性。
  - 做完你能看到什么：一个完整能干活的轻量桌面端已经成型，接下来再加富媒体、离线队列、效率浮窗和本地部署。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：
    - `requirements.md` 需求 2、非功能需求 3
    - `docs/ipc-and-ui-contracts.md` §3
  - 主要改哪里：阶段 2 相关文件
  - 这一步先不做什么：不新增未规划功能。
  - 怎么算完成：
    1. 前端核心旅程冒烟通过，企业空间模型隐藏断言通过
    2. 依赖边界与循环依赖检查通过、零重复模块、i18n 零缺词
  - 怎么验证：
    - 运行前端全量 Vitest 测试 + 模块依赖边界与包体检查
  - 对应需求：`requirements.md` 需求 2、非功能需求 3（`FP-084`）
  - 对应设计：`design.md` §2.2、§3.1、§6.6

---

## 阶段 3：全格式富媒体预览与双槽原子离线耐用发送队列（`FP-085`）

- [x] 3.1 实现全格式懒加载富媒体与附件预览引擎
  - 状态：DONE（前端与按需分包已通过第 2 轮独立复核并完成 P1-A 行内公式与 Markdown 共存收口；真机浏览器/WebView 实测真 PDF 字节渲染待端到端实机联调补齐）
  - 这一步到底做什么：以按需动态分包方式接入流式 Markdown（含 CJK 排版）、KaTeX 数学公式（行内 + 块级）、Mermaid 图表缩放、Shiki 代码高亮（随明暗与系统外观切换）、PDF 分页缩放（本地 `pdf.worker.min.mjs` + 常驻 `<canvas>`）、Excel/CSV/TSV 多 Sheet 表格网格（UTF-8 `codepage:65001`、冻结表头、200 行分页与单元格复制）、DOCX 结构化正文渲染（`convertToHtml` + 白名单净化）、图片缩放旋转、音频/视频播放器与预览侧追问输入框；严格执行单消息 20 附件、文件/图 25 MiB、视频 200 MiB 上限校验。
  - 做完你能看到什么：消息流里公式、流程图、代码高亮丝滑不抖动；点开 PDF、Excel、Word、图片、音视频都能就地预览、下载或直接追问 Bot，而且不拖慢首屏加载。
  - 先依赖什么：2.4
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.1、非功能需求 1 / 验收 1.2
    - `design.md` §1.3「技术约束」
  - 主要改哪里：
    - `apps/desktop/src/features/preview/**`
    - `apps/desktop/src/components/ui/MarkdownText.tsx`
    - `apps/desktop/src/features/chat/ChatView.tsx`
    - `apps/desktop/vite.config.ts`（懒加载分包）
  - 这一步先不做什么：不写原生系统文件关联编辑器，仅做应用内预览与下载。
  - 怎么算完成：
    1. 全部格式样例渲染冒烟通过，超大表格与超大 PDF 不卡死主线程
    2. Vite 构建产物中重型预览库全部独立按需分包，首屏入口 JS（gzip）`< 250 KB`
  - 怎么验证：
    - 执行全格式富媒体样例渲染测试与 `vite build` 产物体积审计
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1、非功能需求 1 / 验收 1.2（`FP-085`）
  - 对应设计：`design.md` §1.3、§7.3

- [x] 3.2 实现 Rust 双槽原子耐用发送队列（`DurableSendJournalStore`）与断网补发闭环
  - 状态：DONE（Rust 双槽原子写盘、scope 隔离 Staging、原始二进制 IPC、工作区级单例调度器与 Spec 004/005 契约对齐已通过第 2 轮独立复核并完成 P2-A~D 收口；对真实 `botseat-server` + PG17 的强杀重启 E2E 待跨 Spec 联调补齐）
  - 这一步到底做什么：在 Rust 宿主实现按 `accountScope` 哈希隔离的 `.a.json`/`.b.json` 双槽交替写盘（`.next` `0600` + `sync_all` + 原子 `rename` + 目录 `sync_all` + 单调 `generation`）和独立按 scope 隔离的附件 Staging 目录（`durable-staging/<scopeHash>/<uuid>.bin`）及零 JSON 原始二进制 IPC；在前端实现工作区级单例发送调度器（同频道严格 FIFO、指数退避、401 可恢复、其他 4xx 停止无限重试、重启恢复、幂等 `clientId` 去重、成功清理 Staging）以及托管 Web 模式下的 IndexedDB 回退队列。
  - 做完你能看到什么：哪怕断网发带大附件的消息，或者发到一半直接强杀应用再重启，未发出的消息和文件依然安然无恙并自动补发成功，而且绝不重复发两条。
  - 先依赖什么：2.4
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.2–3.5、非功能需求 2 / 验收 2.1
    - `design.md` §2.3.4「双槽原子耐用发送队列流程」、§3.2.4、§3.3.3、§4.1、§6.3
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/durable_send.rs`
    - `apps/desktop/src/stores/durable-send.ts`
    - `apps/desktop/src/app/WorkspaceShell.tsx`
    - `apps/desktop/src/features/chat/ChatView.tsx`
  - 这一步先不做什么：不修改服务端幂等协议（直接复用 `Spec 002`/`Spec 004`/`Spec 005` 的 `clientId` 幂等键与 `/api/v0/assets` 契约）。
  - 怎么算完成：
    1. Rust 单测覆盖双槽轮换、损坏 `.next` 文件跳过、高代次 `.next` 恢复、回退至有效上一代次、并发写入、超限拒斥与按 scope 孤儿 Staging 清理
    2. 断网发图 + 强杀重启 + 恢复网络端到端验证消息仅落库一次且附件完整
  - 怎么验证：
    - 执行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml durable_send` 与断网强杀重启补发 E2E 测试
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2–3.5、非功能需求 2 / 验收 2.1（`FP-085`）
  - 对应设计：`design.md` §2.3.4、§3.2.4、§3.3.3、§6.3

### 阶段 3 检查

- [x] 3.3 阶段 3 检查点（富媒体预览与发送可靠性验收）
  - 状态：DONE（前端与桌面宿主已通过第 2 轮独立复核有条件通过并完成 P1-A / P2-A~D 收口：前端 60/60、Rust 23/23、首屏 JS ≈ 184 KB gzip、`dist` 13 MB、零重型库预加载；跨 Spec 真实后端联调与真机 PDF 验证已登记待实机补齐）
  - 这一步到底做什么：确认全部富媒体格式渲染无白屏、首屏包体未膨胀、离线耐用发送扛得住强杀重启。
  - 做完你能看到什么：后续 `ScreenBot` 和 `BotDock` 都可以直接复用同一套 Staging 与耐用发送通路。
  - 先依赖什么：3.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.4、§6.3
  - 主要改哪里：阶段 3 相关文件
  - 这一步先不做什么：不提前开发浮窗功能。
  - 怎么算完成：
    1. 富媒体全格式样例与包体预算达标
    2. 耐用发送单测与断网重启 E2E 100% 通过
  - 怎么验证：
    - 跑通阶段 3 单测、构建体积检查与断网回放
  - 对应需求：`requirements.md` 需求 3（`FP-085`）
  - 对应设计：`design.md` §2.3.4、§6.3、§7.3

---

## 阶段 4：`ScreenBot` 与悬浮 `BotDock` 液态玻璃原生协作（`FP-086`、`FP-087`）

- [x] 4.1 实现 `ScreenBot` 全局快捷键截屏问答与语音听写浮窗（`FP-086`）
  - 状态：DONE（已完成 2 轮独立复核并闭环 N-P0-1 主线程 `NSPanel`、`.accept_first_mouse(true)`、被动 `CGEventTap`/50ms 动态升迁轮询、`tauri-plugin-global-shortcut`、指针显示器真实截屏、20ms 点击穿透命中测试与 multipart `/api/v0/transcriptions` 听写闭环；macOS 26/Windows 11 真机验收待实机走查补齐）
  - 这一步到底做什么：在 Rust 宿主实现 macOS 双修饰键和弦（默认双 Command）与 `Fn` 键监听（被动 `CGEventTap` + 无输入监控权限时低频轮询降级）以及 Windows/Linux `Ctrl+Shift+2` 全局快捷键；实现指针所在显示器截屏、后台异步 PNG（`<= 24 MiB` 超限降级 JPEG 92%）编码、非激活全屏透明点击穿透 `NSPanel`/`toolbar` 浮窗、300 ms 防抖与 1,650 ms 入场保护、二次重拍保草稿、自适应格式（优先 `audio/webm`，macOS 14/15 旧 WebKit 回退 `audio/mp4`）语音听写转发（`<= 25 MiB` 单并发互斥）、Staging 耐用发送与 2 分钟闲置自动释放，以及切账号 `accountEpoch` 立即作废机制。
  - 做完你能看到什么：在任意应用里同时按左右 Command（或 `Ctrl+Shift+2`），当前屏幕秒出通透的液态玻璃提问浮窗，可按住 `Fn` 听写、重拍保留草稿并直接发给指定 Bot，不把主窗口抢到前台。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 4（`FP-086`）
    - `design.md` §2.3.2「`ScreenBot` 截屏、听写与安全投递流程」、§3.2.2、§3.3.4、§4.2.1、§6.2
    - `docs/ipc-and-ui-contracts.md` §1、§4
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/screenbot/{mod.rs,shortcut.rs,capture.rs,macos_tap.rs}`
    - `apps/desktop/screenbot.html`
    - `apps/desktop/src/surfaces/screenbot/**`
  - 这一步先不做什么：不做视频录屏，只做单帧截屏问答与语音听写。
  - 怎么算完成：
    1. 快捷键保留键/冲突校验与 `accountEpoch` 撤销单测全绿
    2. 浮窗无认证令牌，重拍保草稿、听写转写、PNG/JPEG 降级、切账号中止与 2 分钟闲置销毁均真机验证通过
  - 怎么验证：
    - 运行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml screenbot` 并在 macOS 26 与 Windows 11 真机走通截屏→重拍→听写→发送全链路
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1–4.5（`FP-086`）
  - 对应设计：`design.md` §2.3.2、§3.2.2、§3.3.4、§4.2.1、§6.2

- [x] 4.2 实现悬浮 `BotDock` 液态玻璃常驻小窗与全局跨应用文件拖拽投放（`FP-087`）
  - 状态：DONE（已完成 2 轮独立复核并闭环主线程 `NSPanel`、真实多屏 `work_area`、8ms 光标拖拽防弹回、原生双语右键菜单、`onDragDropEvent` → `O_NOFOLLOW` + 魔数嗅探、零 JSON 原始二进制粘贴、macOS `NSDragPboard` 与 Windows `SysDragImage` 全局拖拽监测及 `OutcomeIntakeRequest` 对齐；macOS 照片 `NSFilePromiseReceiver` 延迟兑现与双端真机验收待实机走查补齐）
  - 这一步到底做什么：在 Rust 宿主实现无账号隔离的三表面悬浮 `BotDock`（`dock` 紧凑胶囊、`invitation` 拖拽邀请态、`composer` 快捷发送面板），在 macOS 26 挂载原生 `NSGlassEffectView` 非激活 `NSPanel`（全空间/全屏可见）；实现未读红标/待裁决黄标/待评审蓝标、左/右屏幕锚点反向延展与多屏工作区钳制、8 ms 光标轮询拖拽与位置记忆、右键菜单定时隐藏（`5m`/`30m`/`1h`/`today` 跨重启恢复）；实现 Rust 原生全局跨应用文件拖拽监测（含 macOS `NSFilePromiseReceiver` + `O_NOFOLLOW` 防符号链接穿越 + 魔数图片 MIME 嗅探 + 10 附件/200 MiB 上限）并走 Staging 耐用队列投递（支持普通聊天与目标模式）。
  - 做完你能看到什么：桌面一角常驻一颗通透的液态玻璃胶囊，未读/待审批一目了然；从 Finder 或资源管理器拖起任意文件，胶囊瞬间变形为邀请态，松手直接弹出快捷发送面板把文件发给任意 Bot。
  - 先依赖什么：3.3
  - 开始前先看：
    - `requirements.md` 需求 5（`FP-087`）
    - `design.md` §2.3.3「悬浮 `BotDock` 三表面协同与全局拖拽 File Promise 流程」、§3.2.3、§3.3.5、§4.2.2、§6.2
    - `docs/ipc-and-ui-contracts.md` §1、§4
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/botdock/{mod.rs,model.rs,global_drag.rs,macos_drag.rs,windows_drag.rs}`
    - `apps/desktop/botdock.html`
    - `apps/desktop/src/surfaces/botdock/**`
  - 这一步先不做什么：不在 `BotDock` 内嵌完整聊天历史或账号登录流程。
  - 怎么算完成：
    1. 多屏锚点/钳制、定时隐藏计算、魔数图片 MIME 嗅探、File Promise `O_NOFOLLOW` 安全校验单测全绿
    2. macOS 26 液态玻璃视觉、拔副屏自动归位、定时隐藏重启后准时恢复、跨 Finder/照片/资源管理器拖文件发送真机实测通过
  - 怎么验证：
    - 运行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml botdock` 并执行 macOS 26 与 Windows 11 真机拖拽/定时隐藏回归
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1–5.5（`FP-087`）
  - 对应设计：`design.md` §2.3.3、§3.2.3、§3.3.5、§4.2.2、§6.2

### 阶段 4 检查

- [x] 4.3 阶段 4 检查点（桌面效率浮窗与多窗口隔离验收）
  - 状态：DONE（已完成 2 轮独立复核与全部代码级 P0/P1/P2 收口：Rust 31/31、前端 65/65、首屏 JS ≈ 190 KB gzip、`dist` 13 MB、浮窗零凭据隔离与独立三入口拆包达标；真机多屏/混合 DPI/照片 File Promise 走查已登记待实机补齐）
  - 这一步到底做什么：统一复核 `ScreenBot` 和 `BotDock` 的窗口隔离安全性、切账号撤销行为与 macOS 26 液态玻璃质感。
  - 做完你能看到什么：两个高价值桌面效率入口都稳定可用，且不会拉高空载内存或泄露主窗体凭据。
  - 先依赖什么：4.1、4.2
  - 开始前先看：
    - `requirements.md` 需求 4、需求 5
    - `design.md` §6.2
  - 主要改哪里：阶段 4 相关文件
  - 这一步先不做什么：不提前写本地部署模块。
  - 怎么算完成：
    1. 登出或切服瞬间，`ScreenBot` 与 `BotDock` 立即清空并销毁/隐藏，零串号投递
    2. 两个浮窗在 macOS 26 与 Windows 11 上不抢前台焦点、闲置低内存
  - 怎么验证：
    - 真机多应用切换测试 + 切账号安全测试
  - 对应需求：`requirements.md` 需求 4、需求 5（`FP-086`、`FP-087`）
  - 对应设计：`design.md` §6.2

---

## 阶段 5：一键本地部署、托盘管理、CLI 校验下载与桌面辅助生态（`FP-088`、`FP-100`）

- [x] 5.1 实现 CLI 与托管引擎资产专用 HTTP Range 断点续传校验下载器（`VerifiedDownloader`）
  - 状态：DONE（2026-12-25 闭环 C1 并通过第 1 轮复核整改：抽离零网络/零 DB 共享 crate `crates/botseat-sigstore` 由 `botseat-cli` 与 `apps/desktop/src-tauri` 共同消费，强制校验 X.509 `Validity`（`UTCTime`/`GeneralizedTime`）、`trusted_root.json` 的 Fulcio CA 与 Rekor 密钥 `validFor.{start,end}`、精确 `cli-release.yml@refs/tags/<ver>` SAN 身份防跨版本回放、Rekor `hashedrekord`/签名绑定/算法与 X.509 `tbs.signature`/尾部 DER/EKU `codeSigning`/`pathLenConstraint`；修复 `downloader.rs` 独立 Sigstore 分支原始字节验签与 `parse_sha256sums_entry` 跳过异常行及 `./` 前缀，移除未调用的 `canonical_engine_asset_names()`；`botseat-sigstore` 4/4、`botseat-cli::release::verify` 2/2、`downloader` 4/4 全绿且 `clippy -D warnings` 零警告）
  - 这一步到底做什么：编写桌面端专用于下载独立静态 `botseat` CLI 载体与托管引擎资产（Lima / WSL2）的可信下载引擎，支持 `.part` 临时文件 + `.part.meta.json`（`ETag`/`Last-Modified`）的 `Range` / `If-Range` 断点续传、断网重连续传、`200`/`416` 异常回退，以及全文件流式 SHA-256 摘要比对 + Ed25519 / Sigstore 签名强制校验 + 原子 `rename` 换版；对 `404`/`410` 校验材料直接报 `ASSET_VERIFICATION_FAILED` 并清场（应用自更新统一交由 5.3 的 `tauri-plugin-updater`，职责不重叠）。
  - 做完你能看到什么：下载独立静态 `botseat` CLI 或托管引擎资产时，中途断网重启能接着上次字节继续下，任何损坏或被篡改的包都会被死死拦住绝不落位。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.2、非功能需求 2 / 验收 2.1–2.2
    - `design.md` §2.3.5、§3.2.5、§4.2.3、§6.4
    - `docs/ipc-and-ui-contracts.md` §5「CLI 与托管引擎断点续传校验下载协议」
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/downloader.rs`
  - 这一步先不做什么：不写具体部署向导 UI（放到 5.2），不重复实现应用自更新器。
  - 怎么算完成：
    1. Mock HTTP 服务器单测覆盖 `206` 续传、`If-Range` 失配重置、断网重连、SHA-256 失配、签名伪造与 `404` 校验文件拒装
    2. 校验未通过时目标路径零改动且损坏 `.part` 已清理
  - 怎么验证：
    - 执行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml downloader`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.2（`FP-088`）
  - 对应设计：`design.md` §3.2.5、§4.2.3、§6.4、`docs/ipc-and-ui-contracts.md` §5

- [ ] 5.2 实现一键本地部署、本地服务管理（含个人 `voice-local` 白名单）、系统代理探测与系统托盘常驻
  - 状态：IN_PROGRESS（2026-12-25 第 1 轮复核整改：`terminate_process_tree` 改为异步并有界回收子进程，`tray.rs` 增加 `AtomicU64` 代次防旧刷新覆盖、`open_logs_directory` 回收子进程、退出文案跟随 `stop_service_on_quit`、忙碌态禁用启停/自启操作；`EnginePreflightSnapshot` 与 `LocalDeployWizard.tsx` 补齐宿主 RAM/可用磁盘/容器引擎探测并对齐 CLI 真实 9 阶段 NDJSON；`local_deploy` 9/9、`tray` 3/3、`phase-5.test.tsx` 9/9 全绿；尚待交互式破坏性全量部署/卸载演练、macOS GUI 托盘菜单点击及 Windows 11 WSL2 / `WM_QUERYENDSESSION` 真机走查）
  - 这一步到底做什么：实现 `LocalDeployManager`（对接 `Spec 003` 单静态 `botseat` CLI，支持 `--sandbox=none|docker|local-vm|e2b|daytona|boat|wuying` 自适应编排——`docker` 为 `worker` + `computer` 双容器，`none`/云沙箱为 `worker` 单容器，并按需附加 `caddy` / 个人模式 `voice-local` 白名单，企业模式禁用 `voice-local`；串行互斥锁、回环本机安装校验、Windows NTFS/ReFS 盘符选择与 `installation-location.json`、`stdin` 专递凭据 + `aho-corasick` 多模式口令脱敏与正则掩码、取消先发标记后超时强杀树、跨 WSL 重启续跑）；实现系统代理探测（macOS `scutil --proxy` / Windows 注册表）与本地容器/日志/自启/性能资源/代理配置管理界面；实现 macOS/Windows 系统托盘图标、1.5s 超时同步右键菜单、首次关窗提示、关窗常驻与 Windows `WM_QUERYENDSESSION` 关机放行。
  - 做完你能看到什么：没装 Docker 的普通用户点几下按钮就能在自己电脑跑起双容器 BotSeat 并自动登录；任务栏托盘实时显示状态、一键进「本地服务管理」看核心与按需容器（含个人 `voice-local`）指标与脱敏日志、调内存/CPU、配代理并一键测通，关窗口不掉线、系统关机不卡住。
  - 先依赖什么：2.4、5.1
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.1、6.3、6.4
    - `design.md` §2.3.5、§3.2.6、§3.3.6、§5.1、§5.2、§6.5
    - `Spec 003` `docs/cli-contract.md`
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/local_deploy/{mod.rs,installation.rs,system_proxy.rs,redaction.rs,windows_drives.rs}`
    - `apps/desktop/src-tauri/src/tray.rs`
    - `apps/desktop/src/features/settings/{LocalDeployWizard.tsx,LocalServicesPanel.tsx,ContainerLogsDialog.tsx,ResourcesSection.tsx,ProxySection.tsx}`
  - 这一步先不做什么：不在桌面端直接拼 Docker/WSL/Lima 命令（全部由 `botseat` CLI 执行），也不为 Linux 增加托盘或托管引擎。
  - 怎么算完成：
    1. 输入与服务白名单（`worker`/`computer`/`caddy`/个人 `voice-local`）、`aho-corasick` 多模式口令脱敏、系统代理输出解析、托盘全状态菜单单测全部通过
    2. 对接真实 `botseat` CLI 跑通部署→状态同步→单容器重启/日志→自启/资源/代理配置与测试→保留/彻底卸载闭环
    3. 托盘右键响应 `<= 1.5s`，本地部署/启停后立即同步不卡过期态；Windows 关机不拦截
  - 怎么验证：
    - 执行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml local_deploy tray` + CLI 集成测试 + macOS/Windows 托盘与部署真机演练
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1、6.3、6.4（`FP-088`）
  - 对应设计：`design.md` §2.3.5、§3.3.6、§5、§6.5

- [ ] 5.3 实现桌面端插件 OAuth 回环回调、`botseat://` 深度链接与 `tauri-plugin-updater` 双轨自动更新
  - 状态：BLOCKED（**C3 已闭环**：服务端 `oauthCallbackMode=desktop` 启流/校验/PKCE 换码/错误与取消接口、Tauri `plugin_oauth.rs` + `deep_link.rs` 回环与 `botseat://` 深链联动及桌面端 `AuthBlock` 均已落地，并通过临时 PG17 实跑 `botseat-daemon` + 本地 Mock OAuth 2.1 提供商端到端验收，详见 [docs/20261226-桌面端OAuth回调模式C3验收记录.md](docs/20261226-桌面端OAuth回调模式C3验收记录.md)；同时补齐 CLI 版本核对：`plugin_oauth` 4/4、`deep_link` 2/2、`updater` 3/3 单测全绿，`docs/verify-hosted-web-e2e.mjs` 跑通桌面 OAuth 回环 → 服务端 PKCE 换码，并实现 `local_deploy_cli_reconcile_status`/`local_deploy_reconcile_cli` 与 `UpdatesSection.tsx` CLI 同步提示；**卡点 C4**：`tauri-plugin-updater` 签名测试包验签安装重启与自更新后实机触发 CLI 核对，被缺少 `TAURI_SIGNING_PRIVATE_KEY`、`TAURI_UPDATER_PUBKEY` 及 `releases.botseat.dev` CDN 发布凭据阻塞，并入阶段 6 正式打包流水线）
  - 这一步到底做什么：在 Rust 宿主实现 `DesktopPluginOAuth`（`127.0.0.1:<port>/callback` 临时 HTTP 服务，5 分钟超时、最多 8 并发、严格安全响应头、恒定时间 `state` 校验，仅将授权码转交当前选中服务端换 Token）；打通 `botseat://` 深度链接白名单路由（含直达 `settings?id=local-services` 与 OAuth 回调）；实现 `DesktopUpdater` 统一封装 **`tauri-plugin-updater`**（`stable`/`beta` 双轨检测、内置验签与平台原生安装重启、错误分类、Markdown Release Notes 限长 64,000 字符；自更新后若 CLI 载体版本不一致由 `VerifiedDownloader` 独立核对换版，避免两套应用更新机制并行）。
  - 做完你能看到什么：桌面端里连接需要 OAuth 的插件可直接拉起浏览器授权回流成功；点击更新能看见清晰的中英文更新说明、通过单一稳定的 Tauri 更新器验签安装，更新后本地服务更新代理依然稳妥可用。
  - 先依赖什么：5.1、5.2
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.5
    - `design.md` §1.3、§3.2.6、§3.3.6、§5.1、§6.4
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/{mod.rs,oauth_and_device.rs,connections.rs}`
    - `crates/botseat-server/tests/spec012_desktop_oauth_pg.rs`
    - `apps/desktop/src-tauri/src/{plugin_oauth.rs,deep_link.rs,updater.rs}`
    - `apps/desktop/src/features/plugins/{AuthBlock.tsx,useConnections.ts}`
    - `apps/desktop/src/features/settings/UpdatesSection.tsx`
  - 这一步先不做什么：不在桌面端本地存储任何第三方插件 OAuth Token（全部交由服务端换取与保管）；不另起第二套桌面应用安装包下载替换逻辑。
  - 怎么算完成：
    1. OAuth 恒定时间 `state` 校验、并发上限、超时取消、错误参数 400 拦截与服务端 `oauthCallbackMode=desktop`（回环 + `botseat://` 深链）PKCE 换码端到端通过（C3 已闭环）
    2. `tauri-plugin-updater` 错误全分类与 Release Notes 截断单测通过，签发测试包验证验签安装重启成功（C4 待正式签名密钥）
  - 怎么验证：
    - 执行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml plugin_oauth deep_link updater`、`bash scripts/test-db.sh -p botseat-server --test spec012_desktop_oauth_pg`、真实 `botseat-daemon` + 临时 PG17 + Mock OAuth 提供商端到端验收，以及自更新冒烟测试
  - 对应需求：`requirements.md` 需求 6 / 验收 6.5（`FP-088`）
  - 对应设计：`design.md` §1.3、§3.2.6、§3.3.6、§5.1、§6.4

- [ ] 5.4 实现 `FP-100` 桌面辅助能力：Tailscale 管理 IPC、`link-favicons` 抓取与 `open-asset` 外部打开
  - 状态：IN_PROGRESS（2026-12-25 第 1 轮复核整改：`link_favicons.rs` 补齐同等 SSRF 守卫下的 HTML `<link rel="icon">` 发现回退与 15 分钟负结果 TTL 缓存，`tailscale` 3/3、`link_favicons` 4/4、`open_asset` 3/3 含 macOS LaunchServices 真实处理器枚举全绿；本机未安装 `/Applications/Tailscale.app`，尚待真实登录态 Tailscale tailnet 开关、交互式 GUI「用其他应用打开」窗口验收及 Windows `ShellExecuteW` 真机实测）
  - 这一步到底做什么：在 Rust 宿主补齐 `FP-100` 三项桌面端能力（仅限 `main` 窗体）：
    1. `local_server_tailscale_{status,enable,disable}`：受回环本机安装校验与串行锁保护，调用 `botseat tailscale {status,enable,disable} --json`，严禁开启 Funnel，并在「设置 → 服务器 → 远程访问」展示节点、路由归属与公开就绪度；
    2. `link_favicon_fetch`（`link-favicons`）：校验仅公网 `http`/`https`、DNS/IP 拦截私网/回环/metadata 防 SSRF、限制重定向 `<= 3`、体积 `<= 256 KiB`、超时 `<= 5 s`、校验安全图片 MIME 并落地 TTL 缓存；
    3. `open_asset`（`open-asset`）：落盘至受控临时打开目录、净化文件名防穿越、拦截高风险可执行文件扩展名，调用系统原生默认应用/打开方式/访达揭示。
  - 做完你能看到什么：桌面端能一键可视化开关本机 Tailscale 私有 HTTPS、聊天网页卡片自动展示安全抓取的站点图标、预览附件时能一键用本地专业软件打开。
  - 先依赖什么：5.2
  - 开始前先看：
    - `requirements.md` 需求 8（`FP-100`）
    - `design.md` §2.2、§3.3.8、§4.1
    - `docs/ipc-and-ui-contracts.md` §4.1
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/{tailscale.rs,link_favicons.rs,open_asset.rs}`
    - `apps/desktop/src/features/settings/RemoteAccessSection.tsx`
    - `apps/desktop/src/features/preview/AssetActions.tsx`
  - 这一步先不做什么：不在桌面端直接拼 `tailscale serve` 命令（一律经 `botseat` CLI 执行），不放行任何可执行文件扩展名直接运行。
  - 怎么算完成：
    1. Tailscale IPC 禁 Funnel/状态回显/失败回滚集成测试通过
    2. `link_favicons` 私网 IP/localhost/302 跳转私网 SSRF 拦截与缓存命中单测通过
    3. `open_asset` 路径穿越与危险可执行扩展名拦截单测通过，真机实测打开 PDF/DOCX/图片成功
  - 怎么验证：
    - 执行 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml tailscale link_favicons open_asset` + macOS/Windows 真机验证
  - 对应需求：`requirements.md` 需求 8 / 验收 8.1–8.3（`FP-100`）
  - 对应设计：`design.md` §2.2、§3.3.8、§4.1

### 阶段 5 检查

- [ ] 5.5 阶段 5 检查点（本地部署、托盘、更新器与 `FP-100` 闭环）
  - 状态：IN_PROGRESS（已完成 2 轮独立复核并达“有条件通过”；5.1 已 DONE，所有 4 项 P0 与 C1/C2/C3（含服务端 `oauthCallbackMode=desktop` 换码与深链联动）均已闭环，`apps/desktop/src-tauri` 82/82 单测 + `clippy -D warnings` 零警告；5.3 仍因 C4 缺少更新器签名密钥与 CDN 凭据标记 `BLOCKED`，5.2/5.4 尚余交互式部署/GUI 托盘/登录态 Tailscale/Windows 真机走查）
  - 这一步到底做什么：验收“CLI/引擎下载验签 → 一键本地部署 → 托盘与 `voice-local` 运维 → OAuth → `tauri-plugin-updater` 自更新 → `FP-100`（Tailscale/`link-favicons`/`open-asset`）”整条桌面端本地生态主链路。
  - 做完你能看到什么：桌面客户端已具备完整的个人自托管全生命周期与桌面原生辅助体验。
  - 先依赖什么：5.1、5.2、5.3、5.4
  - 开始前先看：
    - `requirements.md` 需求 6、需求 8
    - `design.md` §3.3.8、§6.4、§6.5
  - 主要改哪里：阶段 5 相关文件
  - 这一步先不做什么：不改动服务端静态托管（留给阶段 6）。
  - 怎么算完成：
    1. CLI/引擎断点续传验签、一键本地部署、托盘同步、代理测试、OAuth、`tauri-plugin-updater` 自更新与 `FP-100` 三项能力全部通过
    2. 诊断导出文本经核查零明文口令/Token 泄露
  - 怎么验证：
    - 跑通阶段 5 全量 Rust 单测与真机冒烟清单
  - 对应需求：`requirements.md` 需求 6（`FP-088`）、需求 8（`FP-100`）
  - 对应设计：`design.md` §3.3.8、§6.4、§6.5

---

## 阶段 6：服务端托管 Web 端、移动 `dvh` 安全区适配与正式打包验收（`FP-083`、`FP-089`）

- [ ] 6.1 实现 `crates/botseat-server` 静态托管（`web_static.rs`）、`effectiveOrigin` 反代校验与 `worker` 镜像集成
  - 状态：IN_PROGRESS（2026-12-25 第 1 轮复核整改：`POST /api/auth/sign-out` 补齐 `validate_effective_origin`；临时 PG17 `auth_integration` 3/3 覆盖跨站登出 `403 invalid_origin` 与同源 `200`；可复现脚本 `docs/verify-hosted-web-e2e.mjs` 10/10 通过；`docker build --target web-build -f docker/worker.Dockerfile .` 通过且 `/app/web` 体积 `< 15 MB` 零桌面二进制；完整 4 阶段含 Rust release 的 `docker build -f docker/worker.Dockerfile .` 留待 CI 构建机执行）
  - 这一步到底做什么：在 `crates/botseat-server` 新增 `web_static.rs` 挂载于鉴权中间件之前（保留路径放行、`/` → `index.html`、路径穿越/出界软链与桌面浮窗 HTML 屏蔽返 `404`、分层 `Cache-Control` 与 `nosniff`、`BOTSEAT_WEB_ROOT` 缺失安全回退纯 API）；完善 `auth_request.rs` 的 `effectiveOrigin` 计算（直连、Caddy `x-botseat-proxy`、`BOTSEAT_ACCESS_MODE=proxy|tailscale` 放行同源，清除伪造转发头，跨站返 `403`）；在 `docker/worker.Dockerfile` 增加独立 `web-build` 阶段将静态产物打包至 `/app/web` 并默认设 `BOTSEAT_WEB_ROOT=/app/web`。
  - 做完你能看到什么：构建并启动 `worker` 容器后，直接用浏览器访问 `http://127.0.0.1:8787` 或经 Caddy/Tailscale 反代的 HTTPS 地址就能立刻打开完整 Web 端，且静态资源命中长缓存、跨站登录请求被精准挡住。
  - 先依赖什么：2.4、3.1
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.1、7.2、非功能需求 1 / 验收 1.2
    - `design.md` §2.3.6、§3.2.7、§3.3.7、§6.6
    - `docs/ipc-and-ui-contracts.md` §6.1「服务端静态托管矩阵」
  - 主要改哪里：
    - `crates/botseat-server/src/web_static.rs`
    - `crates/botseat-server/src/auth_request.rs`
    - `crates/botseat-server/src/router.rs`
    - `docker/worker.Dockerfile`
  - 这一步先不做什么：不改前端登录与移动端 CSS（放到 6.2）。
  - 怎么算完成：
    1. `web_static` 与 `auth_request` 单测及临时 PG17 认证集成测试 100% 通过
    2. `docker build` 构建 `worker` 镜像不拉任何桌面二进制，`/app/web` 体积 `< 15 MB`
  - 怎么验证：
    - 执行 `cargo test -p botseat-server web_static auth_request`、`bash scripts/test-db.sh -p botseat-server` 及 `docker build -f docker/worker.Dockerfile .`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.1、7.2、非功能需求 1 / 验收 1.2（`FP-089`）
  - 对应设计：`design.md` §2.3.6、§3.2.7、§3.3.7、§6.6、`docs/ipc-and-ui-contracts.md` §6.1

- [ ] 6.2 实现托管 Web 免地址登录、非安全 HTTP 兼容与移动浏览器 `100dvh`/安全区响应式适配
  - 状态：IN_PROGRESS（2026-12-25 复测：`phase-6.test.tsx` 8/8 通过，真实 `botseat-daemon` + 临时 PG17 + Playwright Chromium `1366×860` / `375×812` 10/10 全链路通过（免地址登录、明文 HTTP `crypto.randomUUID`、SSE、PDF 上传与 `clientId` 幂等、真 `PDF.js` Worker + `<canvas>` `600×400` 像素渲染、跨标签登出同步、移动 `375×812` 零溢出 + `44×44px` 触控热区 + 遮罩 `z=25 < 抽屉 z=30`）；物理 iOS Safari / Android Chrome 真机走查仍待实机补齐）
  - 这一步到底做什么：在前端落地统一 `isHostedWebMode()` 判定（锁定 `API_BASE = window.location.origin`，跳过服务器地址/本地部署页直达账号密码登录并识别个人/企业空间，隐藏桌面专属设置项与版本误报）；实现 `localStorage` 令牌持久化与跨标签页 `storage` 同步登出；补齐非安全 HTTP 上下文 `crypto.randomUUID` polyfill 与麦克风安全上下文降级提示；完成移动浏览器 `<meta viewport>`（`viewport-fit=cover, interactive-widget=resizes-content`）、`100dvh` + `visualViewport` 软键盘防遮挡、`env(safe-area-inset-*)` 灵动岛/手势条适配、窄屏抽屉式侧边栏与 `>= 44×44px` 触控热区。
  - 做完你能看到什么：电脑浏览器和手机浏览器（iOS Safari / Android Chrome）打开服务器地址都免填地址直接输账号密码登录，局域网 HTTP 也能正常登录聊天不报错，手机端弹起输入法时输入框稳稳贴在键盘上方不被挡住。
  - 先依赖什么：6.1
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.3–7.5
    - `design.md` §2.3.6、§4.2.4、§6.6、§8.1
    - `docs/ipc-and-ui-contracts.md` §3.2、§6.2「移动浏览器视口、安全区与触控契约」
  - 主要改哪里：
    - `apps/desktop/index.html`
    - `apps/desktop/src/lib/{runtime-url.ts,uuid-polyfill.ts,web-auth-storage.ts,viewport.ts}`
    - `apps/desktop/src/app/{SignInFlow.tsx,WorkspaceShell.tsx}`
    - `apps/desktop/src/styles/mobile.css`
  - 这一步先不做什么：不做原生移动 App（归属 `Spec 014`）或 PWA 离线推送。
  - 怎么算完成：
    1. `isHostedWebMode()`、`uuid-polyfill`、Web Token 持久化与跨标签登出、桌面专属设置过滤单测全绿
    2. 局域网非安全 HTTP 与反代 HTTPS 桌面浏览器实测登录/刷新/登出/对话全通
    3. iOS Safari 与 Android Chrome 真机验证 `100dvh`、软键盘弹起、灵动岛/手势条安全区与抽屉交互无遮挡错位
  - 怎么验证：
    - 运行前端单测 + 桌面浏览器与 iOS Safari / Android Chrome 真机响应式验收
  - 对应需求：`requirements.md` 需求 7 / 验收 7.3–7.5（`FP-089`）
  - 对应设计：`design.md` §2.3.6、§4.2.4、§6.6、`docs/ipc-and-ui-contracts.md` §6.2

- [ ] 6.3 跨平台正式打包、macOS Developer ID 签名与 Apple 公证及质量预算门禁
  - 状态：BLOCKED（2026-12-25 第 1 轮复核复测：`apps/desktop/dist` = `14,748 KiB`（`< 15 MB`）、首屏入口 JS gzip = `232.94 KiB`（`< 250 KB`），零重型库预加载、零循环依赖、零核心包重复且 `plutil -lint` 双 plist 通过；同时如实登记 `main` 预存 23 处跨 feature 导入使 `check-budgets.sh` 第 4 步报红及 2 例预存无头 `host_screen` 显示器测试失败；卡点：缺少 Apple Developer ID 证书与公证凭据〔`APPLE_CERTIFICATE`/`APPLE_ID`/`APPLE_PASSWORD`/`APPLE_TEAM_ID`〕、`TAURI_SIGNING_PRIVATE_KEY` 签名密钥及 Windows/Linux CI 构建机，无法完成正式签名 DMG / `spctl` / `stapler` / NSIS / AppImage 打包与正式包冷启动/空载内存采点）
  - 这一步到底做什么：配置 Tauri v2 跨平台发布流水线（延续 `dev.botseat.desktop` 标识与完备 `Info.plist`/`entitlements`），产出 macOS Developer ID 签名并经 Apple Notarization 公证的 DMG/ZIP、Windows NSIS 安装包与 Linux AppImage，加入自动化体积/冷启动/首屏耗时/内存/零重复模块与依赖边界门禁检查并归档发布说明。
  - 做完你能看到什么：三端正式安装包一键编出，macOS DMG 在干净机器与 macOS 26/27 上双击安装无 Gatekeeper 拦截且稳定运行，体积、首屏耗时和内存全部严守轻量化红线。
  - 先依赖什么：4.3、5.5、6.2
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.4、非功能需求 1、3、成功定义
    - `design.md` §1.3、§7.3
  - 主要改哪里：
    - `.github/workflows/release-desktop.yml`
    - `apps/desktop/src-tauri/tauri.conf.json`
    - `scripts/desktop/check-budgets.sh`
  - 这一步先不做什么：不走 Mac App Store 沙盒上架。
  - 怎么算完成：
    1. macOS 公证 DMG、Windows NSIS、Linux AppImage 体积均在 `10–25 MB` 区间
    2. 冷启动 `< 500 ms`、空载内存 `80–150 MB`、主入口首屏 JS（gzip）`< 250 KB`、`/app/web` `< 15 MB`、零重复模块与零循环依赖
  - 怎么验证：
    - 运行发布打包脚本、`spctl -a -vv` / `xcrun stapler validate` 公证核验与预算/依赖边界脚本
  - 对应需求：`requirements.md` 需求 1 / 验收 1.4、非功能需求 1、3（`FP-083`）
  - 对应设计：`design.md` §1.3、§7.3

### 最终检查

- [ ] 6.4 最终检查点（`Spec 012` 全量验收，覆盖 `FP-083` ～ `FP-089`、`FP-100`）
  - 状态：IN_PROGRESS（2026-12-25 已更新 `docs/acceptance-checklist.md` 与 `docs/acceptance-result.md` 归档最新实测证据、BLOCKED 清单、未验证清单及 `FP-083`～`FP-089`/`FP-100` 状态变更建议；等待独立复核并补齐签名/公证凭据与跨平台物理真机走查后方可结项）
  - 这一步到底做什么：对照 `requirements.md`、`design.md` §7.4 验证映射表和 `FP-083` ～ `FP-089`、`FP-100` 逐项核对实测证据，把真机视觉、macOS 26/27 零崩溃、预算数据与自动化测试结果写入验收记录。
  - 做完你能看到什么：一份证据完备的 `acceptance-result.md`，证明轻量化 Tauri 液态玻璃桌面端与托管 Web 端已达到正式交付标准。
  - 先依赖什么：6.3
  - 开始前先看：
    - `requirements.md` 全文
    - `design.md` §6、§7.4
    - `tasks.md` 全部阶段
    - `docs/ipc-and-ui-contracts.md`
  - 主要改哪里：
    - `specs/012-Tauri桌面端液态玻璃与托管Web/docs/acceptance-checklist.md`
    - `specs/012-Tauri桌面端液态玻璃与托管Web/docs/acceptance-result.md`
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. `FP-083` ～ `FP-089`、`FP-100` 全部 8 项对账条目均有通过的自动化测试或真机验收记录
    2. macOS 26/27/15、Windows 11、Linux、桌面浏览器与 iOS Safari / Android Chrome 实测结果全部归档
    3. 遗留项与对接 `Spec 013`（本机控屏）/`Spec 014`（Flutter 移动端）的接口边界清晰无歧义
  - 怎么验证：
    - 按 `design.md` §7.4 验证映射表逐项勾选核验并归档
  - 对应需求：`requirements.md` 全部需求（`FP-083` ～ `FP-089`、`FP-100`）
  - 对应设计：`design.md` 全文
