# 设计文档 - BotSeat Rust 轻量化重写总体规划

状态：Ready for Review

## 1. 概述

### 1.1 目标

- 将原 10+ 容器的复杂部署拓扑收敛为默认严格 **2 容器架构（`worker` + `computer`）**（`caddy` 公网自动 HTTPS 与 `voice-local` 个人离线语音作为显式按需可选部署），通过纯 Rust Cargo Workspace 实现单进程合一、零脚本运行时负担与个人/企业双模式自适应数据库托管；
- 由 [Spec 002 物理表字典](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 作为全仓唯一事实源，以 **83 张独立物理 PG17 表**无损承载原 119 个模型的全部业务语义与唯一约束，配合 `sqlx` 编译期校验、原生 `SKIP LOCKED` 队列与提交有序事件发号；
- 通过 **Tauri v2 + Rust 原生 AppKit `NSGlassEffectView`**（侧边栏/标题栏/框架/独立浮窗，页内胶囊/弹窗结合 CSS 或 `NSPanel` 并通过 macOS 26/27 打包真机验证）实现桌面液态玻璃体验，并共享同一套极简前端产出托管 Web 与移动 Web 端；
- 建立覆盖 M1–M6 的自动化语言无关黑盒对拍测试与混沌验证体系。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 9
- `requirements.md` 非功能需求 1（性能与资源占用）、非功能需求 2（可靠性与容错）、非功能需求 3（可维护性与验证纪律）

### 1.3 技术约束

- **后端与运行时**：Rust（Edition 2024，MSRV `1.86+`）、`tokio`、`axum`、`tower-http`、`tokio-tungstenite`、`reqwest`（`rustls-tls`）、`clap`、`tracing`
- **桌面端与前端**：Tauri v2 + Rust 原生 `NSGlassEffectView` 混合架构（侧边栏/标题栏/框架/独立浮窗由 Rust 侧调用真实 AppKit `NSGlassEffectView` 渲染，macOS 14/15 自动降级 `NSVisualEffectView`，Windows 适配 Mica/Acrylic，提供运行时玻璃关闭开关并通过 macOS 26/27 打包真机验证）+ 同源极简前端（React 19 + Vite + Tailwind CSS v4，以包体积/加载耗时/零重复模块为质量门禁，一次投入同步输出桌面端与 `worker` 托管 Web/移动 Web 端）
- **跨平台移动端（`Spec 014`）**：Flutter（Impeller 120fps + iOS 26 液态玻璃视觉体系）+ Rust Core 共享层（`flutter_rust_bridge` / `UniFFI`），一套代码覆盖 iOS 与 Android
- **数据存储与队列**：PostgreSQL 17 + `sqlx`（内置迁移 + 编译期 SQL 校验）+ PG 原生 `job_queue`（`FOR UPDATE SKIP LOCKED`）+ `LISTEN/NOTIFY` 事件唤醒
- **认证授权**：Argon2 密码哈希、HttpOnly Cookie / Bearer 会话令牌、内部控制面独立签名密钥、企业 Hub 代理鉴权
- **桌面分发与平台限制**：macOS 采用 Developer ID 签名 + Apple Notarization 公证 DMG 分发（不走 MAS 沙盒，允许本机控屏、引擎拉起与 `macOSPrivateApi: true` 透明 `WKWebView`）；Windows 采用 MSI/NSIS 安装包；Linux 采用 AppImage/deb
- **依赖许可与安全门禁**：全仓启用 `cargo-deny`（`deny.toml`），仅允许宽松开源许可依赖（MIT/Apache-2.0/BSD/ISC/Zlib 等）并拦截已知安全漏洞

## 2. 架构

### 2.1 系统结构（极简双容器运行时 + 分层 Cargo Workspace）

```mermaid
flowchart TD
    subgraph Clients["客户端层"]
        Desktop["apps/desktop\nTauri v2 桌面端\n(macOS 26 NSGlassEffectView 液态玻璃)"]
        Web["Hosted Web / Mobile Web\n(同源极简前端，由 worker 容器托管)"]
        Mobile["apps/mobile (Spec 014)\nFlutter + Rust Core 跨平台移动端\n(iOS & Android，iOS 26 液态玻璃风格)"]
    end

    Cli["crates/botseat-cli\n单静态二进制部署运维 CLI"]

    subgraph WorkerContainer["容器 1：worker（唯一业务容器，无特权）"]
        WorkerPid1["Rust PID 1 监管入口\n目录初始化 + 优雅停机编排"]
        Daemon["botseat-daemon 单进程 (--role=all)\n├── crates/botseat-server (axum HTTP/SSE/WS)\n├── crates/botseat-worker (Cron/队列/接力)\n├── crates/botseat-db (sqlx自动迁移)\n└── messaging & plugins"]
        EmbeddedPg[("可选内嵌 PostgreSQL 17\n个人模式启用 /data/postgres\n企业模式完全不启动")]
        Assets[(SHA-256 资产存储)]
    end

    subgraph ComputerContainer["容器 2：computer（唯一沙箱容器）"]
        BoxInit["Rust PID 1: botseat-box-init\n卷权限 + 私有cgroup v2内存封顶 + 网络规则"]
        Computer["crates/botseat-computer\n控制面8790 / Agent循环 / CDP / 控屏仲裁"]
    end

    ExtPg[("企业外部 PostgreSQL 17\n(仅企业模式连接)")]
    Hub["BotSeat Hub\n(独立企业平台仓)"]

    Desktop & Web & Mobile --> Daemon
    Cli --> Daemon
    Cli -.仅编排 2 个容器.-> WorkerContainer
    Cli -.仅编排 2 个容器.-> ComputerContainer
    WorkerPid1 --> EmbeddedPg
    WorkerPid1 --> Daemon
    Daemon --> EmbeddedPg
    Daemon -.企业模式.-> ExtPg
    Daemon --> Assets
    Daemon <--> Computer
    BoxInit --> Computer
    Daemon -.企业协作与模型网关.-> Hub
```

#### 双容器收敛边界说明

1. **为什么 `worker` 合并 `server + worker + migrate + 可选内嵌 PG17`**：
   - Rust `tokio` 多线程运行时天然支持在同一进程内同时承载 `axum`（HTTP/SSE/WS）与后台调度/接力协程，且进程内通过 `tokio::sync::broadcast` 直接唤醒 SSE 事件流，省去跨进程开销；
   - 代码层面保持 `crates/botseat-server` 与 `crates/botseat-worker` 清晰分包，由统一入口二进制通过 `--role=all|server|worker`（默认 `all`）装配，兼顾极简部署与未来弹性扩展；
   - **个人模式（`BOTSEAT_DB_MODE=embedded`，默认）**：Rust PID 1 拉起本地 PG17 并等待 `pg_isready` 后启动 `botseat-daemon`，收到 `SIGTERM` 时先等待主进程排空运行中作业并退出，再调用 `pg_ctl stop -m fast` 确保 PG 安全刷盘落盘；
   - **企业模式（`BOTSEAT_DB_MODE=external` 或显式传入外部 `DATABASE_URL`）**：PID 1 跳过内嵌 PG17 启动（0 进程、0 内存），直接连接企业外部数据库。
2. **为什么 `computer-memory-init` 收编为「CLI/Compose 封顶 + `computer` 子组自举」**：
   - 在开启 `nsdelegate` 的 Linux 宿主（含项目调试机）上，内核拒绝容器私有 cgroup 命名空间内直接写根 `/sys/fs/cgroup/memory.max`。因此改为由 `Spec 003` CLI 按 75% 宿主机内存上限写入 Compose `mem_limit`/`memswap_limit`（容器根上限），`computer` 内部 Rust PID 1（`botseat-box-init`）只校验根上限为有限值并创建/限制 `supervisor`、`desktops` 子组及卷权限，彻底消除 sidecar 死循环且保持 `worker` 绝对无特权与独立存活。
3. **显式按需可选部署**：公网自动 HTTPS（`caddy`）与个人离线语音（`voice-local`）仅在用户显式启用时附加运行，默认核心部署永远严格为 `worker` + `computer` 两个容器；Compose 明确配置 `stop_grace_period`（`worker: 60s`、`computer: 30s`），确保内嵌 PG17 优雅停机绝不被强杀。

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core` | 纯领域模型、协议 DTO、错误码、Outcome/Decision/Relay/ControlHandoff 纯状态机、空间守卫 | 领域命令与外部事件结构体 | 状态转移结果、标准化协议结构与领域错误 |
| `crates/botseat-db` | PG17 异步仓储、原生迁移、PG 作业队列、事件游标日志、Portable Archive 导入导出 | 领域实体与查询条件 | 持久化记录、单调事件流、`LISTEN/NOTIFY` 信号 |
| `crates/botseat-cli` | 安装引导、只读状态检查、深度自检、持久化升级回滚、引擎/资源/代理/服务商/账户管理 | CLI 参数与 stdin 凭据 JSON | 容器栈状态、JSON 进度事件与标准退出码（`0`/`2`） |
| `crates/botseat-server` | `/api/v0/*` REST、SSE/长轮询事件流、VNC/语音/宿主机 WS 代理、鉴权与企业 Hub 适配 | HTTP/WS 客户端请求、Hub 回调 | JSON 响应、增量事件流、双向二进制流 |
| `crates/botseat-worker` | 例行任务调度、多 Bot 接力编排、Outcome 自动推进、记忆整理、APNs/FCM 推送 | PG `job_queue` 与定时触发器 | 运行指令、状态投影、推送通知 |
| `crates/botseat-computer` | 容器控制面（8790）、Agent 工具循环、CDP 浏览器、文件/Office 读写、屏幕抓取与控制权仲裁 | Server/Worker 执行请求与控制权指令 | 流式推理/工具结果、屏幕帧、原子租约状态 |
| `crates/botseat-messaging` | OpenAI Chat/Responses、Anthropic、Gemini 协议适配、38 预设目录、Token 计量与语音路由 | 标准化推理请求与流控参数 | 统一 `InferenceStream` 事件与 Usage 统计 |
| `crates/botseat-plugins` | 插件清单校验、MCP（stdio/HTTP/SSE）、宿主专属工具隔离、草稿/凭据审批门禁与核心连接器 | 插件包/连接配置与工具调用请求 | 过滤后的 Agent 工具目录与受控工具执行结果 |
| `apps/desktop` | Tauri v2 原生宿主（液态玻璃/托盘/快捷键/悬浮 Dock/本机控屏/本地部署）+ 同源轻量 Web UI | 用户交互、实时事件流与系统事件 | 原生窗口视觉、本机动作回执与 REST/WS 请求 |

### 2.3 关键流程

#### 2.3.1 Outcome 规划、决策挂起与分级验收闭环

1. 用户通过 `/api/v0/outcomes/intake` 或 `/api/v0/outcomes` 提交目标，Worker 调度规划线程生成 `OutcomeContractRevision`（`draft` → `pending_approval`）。
2. 所有者调用 `/revisions/:n/approve` 冻结当前合同版本后，Worker 按依赖调度 `agent` 或 `human` 工作项。
3. 执行中若触发歧义或高风险边界，系统生成 `OutcomeDecision` 并将工作项置为 `waiting_decision`，推送 `outcome.decision.required` 至全局收件箱。
4. 所有者在 `/api/v0/decisions/:id/resolve` 裁决（或提交 `OutcomeHumanReceipt`）后，Worker 自动唤醒后续工作项。
5. 工作项完成后，按 5 级可信度收集 `OutcomeEvidence`，经预审或所有者在 `/acceptance` 最终验收（或触发 `/rework` 返工）。

#### 2.3.2 虚拟电脑 VNC 一次性票据与控制权互斥接管

1. 已登录客户端请求 VNC 观察票据，Server 签发短期单次有效 Ticket（绝不携带 Bearer Token 或 VNC 密码）。
2. 客户端携带 Ticket 升级 `GET /api/v0/bots/:botId/screen/vnc` WebSocket，代理层默认置为只读态并经纯 Rust RFB 边界解析器丢弃一切键鼠帧。
3. 用户点击“接管控制”时，Server 向 `botseat-computer` 申请最新 `generation` 控制租约；Computer 通过临时文件 + `fsync` + 原子 `rename` 落盘租约后授权代理层放行该会话键鼠输入。
4. 若发生其他控制者抢占、会话断连或进程 `SIGKILL` 重启，旧 `generation` 立即失效，绝不重放延迟排队按键。

#### 2.3.3 macOS 26 原生液态玻璃（Liquid Glass）混合渲染架构

```mermaid
flowchart TB
    NSWindow["NSWindow (transparent = true, full-size content view)"]
    Glass["原生 AppKit 层: NSGlassEffectView / NSGlassEffectContainerView\n(macOS 26+ 真实系统折射; macOS 14/15 自动降级 NSVisualEffectView)"]
    WebView["透明 WKWebView (html/body/#root background: transparent)\n承载聊天内容区、富媒体预览、决策卡片与 VNC 画布"]
    Chrome["原生框架与独立浮窗 (NSPanel): 侧边栏底板、标题栏、窗体框架、悬浮 BotDock、ScreenBot、控屏确认浮层（页内胶囊与弹窗用 CSS 毛玻璃）"]

    NSWindow --> Glass
    Glass --> Chrome
    Glass --> WebView
```

1. **窗口配置**：在 `tauri.conf.json` 启用 `transparent: true`、`titleBarStyle: "Overlay"` 与 `macOSPrivateApi: true`（DMG 公证分发完全支持）。
2. **原生层装配**：在 Rust `apps/desktop/src-tauri` 启动钩子中通过 `objc2-app-kit` 检测 macOS 版本：
   - **macOS 26+**：创建原生 `NSGlassEffectView` 仅作用于主窗体侧边栏、标题栏、窗体框架及独立浮窗 `NSPanel`（悬浮 `BotDock`、`ScreenBot`、控屏确认浮层），支持圆角、材质变体（`Regular` / `Clear`）与动态明暗自适应，并将透明 `WKWebView` 挂载其上；页内浮动胶囊与弹窗采用 CSS 毛玻璃（并保留运行时一键关闭原生玻璃的逃生开关，详见 `Spec 012`）；
   - **macOS 14/15**：自动平滑降级为 `NSVisualEffectView`（Sidebar / HudWindow 材质），无崩溃无白底闪烁；
   - **Windows 11**：启用原生 Mica / Acrylic 窗口材质；Linux 使用半透明合成器兼容样式。
3. **视觉分层纪律**：严格遵循 Apple HIG 与 `Spec 012` 分层边界——原生 `NSGlassEffectView` 仅用于侧边栏、标题栏、窗体框架与独立浮窗 `NSPanel`，页内胶囊工具栏与弹窗使用透明 `WKWebView` 内 CSS 毛玻璃，正文消息流、文档与表格内容区保持清晰通透背景，保证高对比度与零滚动闪烁。
4. **Web 托管端同源复用**：同一套前端代码在无 Tauri 宿主环境（浏览器访问 `botseat-server`）时自动切换为纯 CSS 通透毛玻璃样式并启用移动浏览器 `dvh` 与安全区适配。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7、8、9

- `DomainStateMachines`（`botseat-core`）：无 IO 的纯函数状态机集合（Outcome 合同/验收、Decision 卡片、ChannelRound 接力、ControlHandoff 租约、SpaceMode 策略）。
- `PgRepository & PgJobQueue`（`botseat-db`）：`sqlx` 强类型仓储、内置 SQL 迁移、基于 `SKIP LOCKED` 的持久作业表与 `LISTEN/NOTIFY` 事件广播器。
- `RfbGuardProxy`（`botseat-server`）：逐帧边界解析的纯 Rust RFB 协议拦截代理，处理分片/粘包并执行只读/代次校验。
- `AgentLoop & CdpBroker`（`botseat-computer`）：轻量原生 Agent 工具循环、上下文压缩、副作用幂等守卫、PTY Shell 与原生 WebSocket CDP 浏览器管理器。
- `ProviderGateway & PluginHost`（`botseat-messaging` + `botseat-plugins`）：四大 LLM 协议流式适配器、38 个声明式预设加载器、MCP 客户端与宿主专属工具隔离门禁。
- `MacGlassHost`（`apps/desktop/src-tauri`）：基于 `objc2-app-kit` 的 macOS 26 `NSGlassEffectView` 管理与降级模块，协同托盘、全局快捷键与本机控屏。

### 3.2 数据结构

覆盖需求：2、3、4、5、6、8

#### 3.2.1 `ProductEvent`（强有序事件信封）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `sequence` | `String`（十进制无符号整数） | 是 | 全局单调递增事件序号 | 正则 `^\d+$`，事务尾部咨询锁严格提交有序递增（对齐 `Spec 002`） |
| `topic` | `String` | 是 | 事件主题名（含 `snapshot.required` 等 24+ 主题） | 非空 snake/dot 命名 |
| `entity_id` | `Option<String>` | 否 | 关联业务实体 ID | UUID 或业务标识 |
| `payload` | `serde_json::Value` | 是 | 结构化事件载荷 | 合法 JSON 对象 |
| `created_at` | `DateTime<Utc>` | 是 | 事件产生时间 | RFC 3339 UTC |

#### 3.2.2 虚拟电脑屏幕控制权租约（引用单一权威定义）

虚拟电脑控制权租约结构与状态流转统一以 [Spec 007 §3.2 / §4.2](../007-虚拟电脑与控屏治理/design.md) 为单一权威定义，错误码统一为 `stale_control_generation`，本总纲不再重复维护第二套字段清单。

#### 3.2.3 `PortableArchiveManifest`（旧版迁移与便携备份清单）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `schema_version` | `u32` | 是 | 归档格式版本号 | 初始为 `1` |
| `exported_at` | `DateTime<Utc>` | 是 | 导出时间 | RFC 3339 UTC |
| `source_kind` | `Enum(botseat_v1 \| botseat_v2)` | 是 | 来源库类型 | 决定映射适配器 |
| `jsonl_files` | `Vec<{path, sha256, record_count}>` | 是 | 各实体 JSONL 文件逐文件校验摘要与条数 | 导入前逐文件验证 |
| `asset_digests` | `Vec<{sha256, byte_size}>` | 是 | 附件资产内容寻址摘要列表 | 导入时逐文件校验 SHA-256 |
| `workspace_digest` | `Option<String>` | 否 | `/workspace` 随迁归档校验摘要 | 分层无损恢复 |
| `companion_volumes` | `Vec<String>` | 否 | 随迁卷清单（`auth.json`/`models.json`/浏览器 Profile 等） | 明确分层恢复边界 |

### 3.3 接口契约

覆盖需求：2、3、4、5、6、7、8（完整端点清单详见补充文档 `docs/api.md`）

#### 3.3.1 增量事件流与断层恢复

- 类型：`HTTP SSE` / `HTTP Long-Poll`
- 路径或标识：`GET /api/v0/events?after=<sequence>` 与 `GET /api/v0/events/poll?after=<sequence>&waitMs=<0..25000>`
- 输入：有效认证会话、可选游标 `after`、等待窗口 `waitMs`
- 输出：单批至多 64 条 `ProductEvent`；游标断层时输出 `topic = "snapshot.required"`
- 校验：`after` 必须为非负整数，`waitMs` 裁剪在 `0..=25000`
- 错误：`401 unauthorized`、`400 invalid_request`

#### 3.3.2 决策卡片呈现与裁决

- 类型：`HTTP REST`
- 路径或标识：`GET /api/v0/outcome-inbox`、`POST /api/v0/decisions/:id/resolve`、`POST /api/v0/decisions/:id/withdraw`
- 输入：有效所有者会话、决策选项/表单回执 JSON
- 输出：更新后的决策卡片对象与被唤醒工作项摘要
- 校验：严格校验当前用户为对应 Outcome 所有者（交接获得 Bot 所有权不得绕过）
- 错误：`403 outcome_acceptance_forbidden`、`404 decision_not_found`、`409 decision_already_resolved`

#### 3.3.3 CLI 自动化部署与健康诊断

- 类型：`CLI`
- 路径或标识：`botseat bootstrap --json-progress`、`botseat status --json`、`botseat doctor`、`botseat update --json-progress`
- 输入：命令行参数、`--dir <path>`；敏感凭据与代理配置仅通过 `stdin` 传入
- 输出：标准输出 JSON 行进度事件或只读快照；标准退出码（就绪 `0`，失败/未就绪 `2`）
- 校验：凭据绝不出现在进程参数、环境变量转储或日志中；`--when-idle` 检测到活跃 Bot 时无副作用退出

## 4. 数据与状态模型

### 4.1 数据关系（统一引用单一物理表字典）

全仓全部 **83 张独立物理 PG17 表**的编号、字段、主键、约束、索引及 119 个源模型无损映射表统一仅维护于 [Spec 002 物理表字典](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md)（按 8 大数据域划分：身份与配置 6 表、Bot/待办/记忆/技能 8 表、频道与群聊 10 表、运行/租约/队列/事件/推送 12 表、交付目标/决策/资料/资产 15 表、例行/日程/检索 7 表、插件/外部消息/审批/密钥 13 表、语音/云电脑/宿主机/用量/企业 12 表），本总纲不再重复抄录表清单，杜绝多处维护漂移。

### 4.2 状态流转

#### Outcome 合同修订状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `draft` | 规划草稿 | 规划线程创建新版本 | 提交审批进入 `pending_approval` |
| `pending_approval` | 待所有者批准 | 草稿提交确认 | 所有者批准进入 `approved`，或继续修订回到 `draft` |
| `approved` | 已冻结执行版 | 所有者显式批准 | 新版本批准后置为 `superseded`，或目标完结/取消置为 `closed` |
| `superseded` / `closed` | 历史终态 | 被新版本取代或目标终结 | 终态不可回退 |

#### Decision 决策卡片状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `open` | 新建待呈现 | 工作项触发歧义/门禁 | 客户端拉取呈现进入 `presented`，或直接裁决/撤回 |
| `presented` | 已触达用户 | 收件箱或推送已展示 | 所有者 `resolve` 进入 `resolved`，`withdraw` 进入 `withdrawn`，超时进入 `expired` |
| `resolved` / `withdrawn` / `expired` | 决策终态 | 裁决完成、撤回或过期 | 终态不可重复裁决，自动通知工作项继续或终止 |

## 5. 错误处理

### 5.1 错误类型

- `AuthError`：未登录（`401`）、会话过期、空间越权或企业禁止模型操作（`403`）。
- `DomainConflictError`：状态机非法流转、控制权代次过期（`stale_control_generation`）、重复裁决或删除激活中的模型服务商（`409`）。
- `ValidationError`：非法 JSON、字段越界、不安全插件包路径或非法 UUID（`400`）。
- `DependencyUnavailableError`：数据库、Computer、企业 Hub 或外部模型服务暂不可用（`503`，带 `retryable = true`）。

### 5.2 错误响应格式

```json
{
  "error": {
    "code": "outcome_acceptance_forbidden",
    "message": "Only the Outcome owner may accept this Outcome",
    "retryable": false,
    "details": {
      "outcomeId": "01941234-5678-7abc-8def-0123456789ab"
    }
  }
}
```

### 5.3 处理策略

1. **输入验证错误**：在路由反序列化与领域校验层第一时间返回 `400`，不触碰数据库。
2. **业务规则错误**：由 `botseat-core` 统一判定并返回确定性错误码，记录结构化 `tracing` 警告。
3. **外部依赖错误**：模型 429/5xx 支持有界指数退避与降级；企业 Hub 断连时严格暂停任务，**严禁回退至个人服务器**。
4. **重试、降级或补偿**：高副作用外部动作通过 `run_side_effects` 幂等键防重放；CLI 升级失败自动恢复上一健康版本；macOS 老版本自动降级 `NSVisualEffectView`。

## 6. 正确性属性

### 6.1 属性 1：Bot 所有权独占与企业边界不泄漏

*对于任何* 个人或企业操作序列（含 Bot 创建、模板实例化、跨员工委派、离职交接与 Hub 断连），系统都应该满足：同一 Bot 任意时刻仅有单一所有者；交接后旧会话立即失效且不暴露 `personal_private` 记忆与原 Outcome 验收权；企业空间绝不调用或暴露个人自定义模型。

**验证需求：** 需求 2、需求 3

### 6.2 属性 2：屏幕控制权单代次互斥与崩溃原子性

*对于任何* 并发接管请求、RFB 字节流分片/粘包、授权期断连以及对 `botseat-computer` 施加的真实 `SIGKILL`，系统都应该满足：任意时刻至多一个控制者生效；只读 Viewer 零输入穿透；断连按键绝不事后重放；进程重启后租约状态原子一致。

**验证需求：** 需求 6、非功能需求 2

### 6.3 属性 3：宿主专属插件工具不可达与高风险审批不可绕过

*对于任何* 已安装插件清单与 Agent 工具发现/调用请求，系统都应该满足：声明为宿主专属的工具（轮询、投递、草稿外发、设备配对）绝不出现在 Bot 可见工具清单中且调用必拒；外部草稿外发与敏感凭据读取未经所有者有效审批绝不执行。

**验证需求：** 需求 7

### 6.4 属性 4：事件游标线性有序与断层必可恢复

*对于任何* 客户端重连、并发写入与历史日志裁剪场景，系统都应该满足：同一连接收到的 `sequence` 严格单调递增；游标过期或超前时必返回 `snapshot.required` 并能通过全量快照恢复一致视图。

**验证需求：** 需求 5

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：对 Outcome/Decision/ChannelRound/ControlHandoff 状态机与空间守卫编写单元测试与 `proptest` 随机属性测试（分支覆盖率目标 ≥ 90%）；
- `botseat-messaging` / `botseat-plugins`：Mock SSE 响应解析、38 预设加载、清单路径穿越与宿主工具过滤单测；
- `apps/desktop`：macOS 版本探测降级逻辑与前端核心状态机单测。

### 7.2 集成测试

- 一次性临时 PostgreSQL 17 容器测试（`scripts/test-db.sh`）：迁移幂等性、`job_queue` 并发抢占互斥、`bot_run_leases` 锁定、事件游标断层与 `Portable Archive` 导入导出一致性校验；
- 协议级屏幕接管混沌测试（`tests/blackbox/screen_control_chaos.rs`）：真实进程间 TCP/WebSocket 随机种子 RFB 分片、延迟断连、代次切换与真实 `SIGKILL` 原子恢复测试。

### 7.3 端到端与黑盒对拍测试

- 认证与会话吊销 E2E（覆盖原 `test:auth:e2e` 全部场景）；
- CLI 全链路 E2E（覆盖原 `test:cli:e2e`：`bootstrap`、`status`、`doctor`、`update` 升级与回滚、`provider`、`account`）；
- 容器健康与故障自愈混沌测试（覆盖原 `test:health:chaos`）；
- Linux 虚拟电脑网络隔离、浏览器代理与 cgroup 内存限制测试（覆盖原 `test-computer-network-linux`、`test-browser-network-linux`、`test-computer-memory-setup`、`test-screen-launcher`）；
- 企业双仓边界 E2E（员工禁配模型、只读 Token 用量、跨员工委派、离职交接）；
- 桌面端 macOS 26 真机液态玻璃视觉、托盘、悬浮 `BotDock`、VNC 接管与托管 Web 响应式验收。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.1、§2.2 | Workspace 编译、镜像体积/冷启动压测、`cargo deny check` |
| `requirements.md` 需求 2 | `design.md` §3.1、§5.1、§6.1 | 认证 E2E、企业双仓边界 E2E、权限属性测试 |
| `requirements.md` 需求 3 | `design.md` §2.2、§4.1、§6.1 | PG17 并发接力租约测试、记忆作用域与可见性集成测试 |
| `requirements.md` 需求 4 | `design.md` §2.3.1、§3.3.2、§4.2 | Outcome/Decision 状态机属性测试 + 全链路 HTTP 黑盒测试 |
| `requirements.md` 需求 5 | `design.md` §3.2.1、§3.3.1、§6.4 | Cron/Event 触发集成测试、SSE 断线重连与游标过期测试 |
| `requirements.md` 需求 6 | `design.md` §2.3.2、§3.2.2、§6.2 | RFB 分片 + 延迟断连 + 真实 `SIGKILL` 混沌测试、Linux 容器网络/内存测试 |
| `requirements.md` 需求 7 | `design.md` §2.2、§3.1、§6.3 | 4 大 LLM 协议 Mock 对拍、语音回环测试、插件宿主工具隔离安全测试 |
| `requirements.md` 需求 8 | `design.md` §3.2.3、§3.3.3、§4.1 | CLI E2E 全量套件、Portable Archive 旧库迁移无损校验 |
| `requirements.md` 需求 9 | `design.md` §2.3.3 | macOS 26/15 真机液态玻璃与降级验收、Windows/Linux 冒烟、托管 Web 响应式检查 |

## 8. 风险与待确认项

### 8.1 风险

- **macOS 26 `NSGlassEffectView` 与透明 `WKWebView` 合成细节**：窗口缩放、阴影圆角与多屏幕 DPI 切换时可能出现边缘裁切或重绘抖动，需在 M6 早期在真实 macOS 26 机器上搭出最小 Demo 锁定渲染方案。
- **原生 CDP 浏览器控制稳定性**：从 Node 浏览器封装切换到 Rust 原生 CDP 后，多标签页崩溃恢复、文件下载与 Cookie 持久化需补充专项压力测试。
- **旧版 119 表向新 83 表迁移映射**：需提前定义好旧版零散设置表与历史状态值的精确映射规则，并在真实备份库样本上反复验证导入导出一致性。

### 8.2 待确认项

- **原 OutcomeGo Hub 灰度共存验证窗口**：在 `Spec 011` 阶段需使用真实老版 OutcomeGo Hub 镜像对拍 `OUTCOMEGO_*` / `x-outcomego-*` 兼容层、新增 Bot 登记及跨代离职交接，详见 `docs/hub-compatibility-and-evolution.md`。
- **macOS 26/27 打包态玻璃渲染真机验证**：在 `Spec 012` 阶段 1 编码伊始，即使用签名打包产物在 macOS 26 与 macOS 27 真机验证窗口缩放/重载零崩溃与折射层级边界。
