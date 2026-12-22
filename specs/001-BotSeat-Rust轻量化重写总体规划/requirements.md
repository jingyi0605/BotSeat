# 需求文档 - BotSeat Rust 轻量化重写总体规划

状态：Draft

## 简介

现有 BotSeat 基于 TypeScript/Bun 服务端、多运行时脚本、Prisma 119 张历史演进表以及 Electron 桌面端构建，随着多 Bot 协同、可验证交付（Outcomes）、虚拟电脑控屏、实时语音与企业空间能力不断扩展，逐渐暴露出以下核心痛点：

- **资源占用高与冷启动慢**：Electron 桌面端空载内存常达 300–600 MB，安装包体积庞大；服务端与 Worker 依赖完整的 JS 运行时镜像，部署体量偏重；
- **运维分发链路复杂**：CLI 与容器辅助脚本混用 TypeScript、Python、Shell 与零散 C 源码，跨平台打包、断点续传与故障排障成本高；
- **历史表结构与模块膨胀**：数据库累计 119 张表、桌面端超过 1,000 个前端文件，维护和回归验证负担持续加重；
- **macOS 原生质感不足**：传统 Electron 框架难以充分发挥 macOS 26 原生液态玻璃（Liquid Glass）视觉与系统级轻量化优势。

本项目通过 **Rust 全栈轻量化重写**，面向个人自托管用户、企业空间员工与开发者社区，在不牺牲核心业务能力的前提下，实现单静态二进制 CLI、超轻量化服务端与容器栈、高可靠虚拟电脑运行时，以及支持 macOS 26 原生液态玻璃的轻量跨平台桌面与 Web 客户端。

## 术语表

- **System**：基于 Rust 轻量化重写后的全新 BotSeat 系统（包含 CLI、Server、Worker、Computer 运行时、Desktop 与托管 Web 端）。
- **个人空间（Personal Space）**：用户直连独立自托管 BotSeat Server 的工作模式，自主配置模型与算力。
- **企业空间（Enterprise Space）**：员工通过“连接到企业”入口接入 BotSeat Hub 的工作模式，由 Hub 统一提供模型、模板与跨员工协作策略。
- **Outcome（交付目标）**：带有合同修订版本、明确验收标准（Criteria）、分级交付依据（Evidence）与评审闭环的可验证工作单元。
- **Decision Card（决策卡片）**：任务执行遇到歧义、高风险边界或需人工取舍时，向所有者发出的结构化裁决交互卡。
- **Channel Round（群聊接力轮次）**：多 Bot 群聊中围绕单次输入或协同目标触发的有序投递与执行轮次。
- **Control Handoff（屏幕接管协议）**：在虚拟电脑或本机屏幕场景下，Bot 与人类操作者之间具备单调代次（`generation`）的互斥控制权流转机制。
- **Portable Archive**：基于规范化 JSONL 与 SHA-256 资产清单的便携式数据归档格式，用于从现有 BotSeat 实例无损迁移数据及日常跨机备份。

## 范围说明

### In Scope

- Rust Cargo Workspace 8 大核心 Crate 与容器初始化二进制 `botseat-box-init` 的架构设计与分阶段落地；
- 面向 PostgreSQL 17 的精简原生 Schema 设计、内置迁移机制及 Portable Archive 旧版数据迁移工具；
- 覆盖现有全部外部能力的 HTTP REST API、SSE/长轮询增量事件流、WebSocket 代理与单静态二进制 CLI；
- 多 Bot 接力引擎、Outcome 交付验收与决策卡片状态机、Cron/Interval/Event 例行任务调度；
- 虚拟电脑运行时（Agent 工具循环、原生 CDP 浏览器、屏幕抓取/键鼠接管、网络出口治理与内存隔离）；
- LLM 四大协议适配（含 38 个声明式服务商预设）、实时语音与插件权限门禁引擎；
- 基于 Tauri v2 的跨平台轻量桌面端（含 macOS 26 原生 `NSGlassEffectView` 液态玻璃）及同源托管 Web/移动 Web 端；
- 全新跨平台移动端客户端（iOS & Android，单立 `Spec 014`）：功能完整对标现有 Android 客户端，视觉以 iOS 26 液态玻璃风格为准；
- 语言无关黑盒测试套件与 M1–M6 分阶段验收门禁。

### Out of Scope

- BotSeat Hub 企业管理后台本身的实现（由独立 Hub 仓库维护，本仓库仅实现客户端与员工实例侧协作协议）；
- 首期延后的长尾插件与特定平台边缘桥接（见 `docs/feature-parity-matrix.md` 中标记为 `DEFER` 的条目）；
- Mac App Store 沙盒版上架（因具备本机屏幕控制、托管容器引擎拉起与宿主桥接需求，macOS 端统一采用 Developer ID 签名 + Apple 公证 DMG 分发）。

## 需求

### 需求 1：极简双容器部署架构与单静态二进制分发

**用户故事：** 作为自托管用户与系统维护者，我希望 BotSeat 的容器栈从十余个服务收敛为 `worker` 与 `computer` 两个容器，并以原生 Rust 二进制交付，以便显著降低内存占用、运维复杂度与跨平台部署失败率。

#### 验收标准

1. WHEN 构建 CLI 产物 THEN System SHALL 在 macOS、Linux 与 Windows 上产出无外部脚本运行时依赖的单静态/准静态二进制 `botseat`。
2. WHEN 以默认配置部署容器栈 THEN System SHALL 仅需运行 `worker`（合并 HTTP/SSE/WS Server、后台调度 Worker、自动迁移与个人模式可选内嵌 PostgreSQL 17）与 `computer` 两个容器，不再需要独立的 `server`、`postgres`、`migrate`、`computer-memory-init` 或 `*-init` 辅助容器。
3. WHEN `worker` 容器运行于企业模式（配置 `BOTSEAT_DB_MODE=external` 或外部 `DATABASE_URL`）THEN System SHALL 完全不启动内嵌 PostgreSQL 17 进程（0 进程、0 内存占用），直接连接企业外部数据库。
4. WHEN `computer` 容器启动初始化目录权限、私有 `cgroup v2` 内存上限与网络规则 THEN System SHALL 由容器内原生 Rust PID 1（`botseat-box-init`）一次性自举完成，不再依赖外部 sidecar 容器或零散 C/Python 辅助脚本。
5. WHEN 执行静态架构检查与依赖检查 THEN System SHALL 保证 `botseat-core` 零 IO 依赖、Workspace 无循环依赖，且全部依赖符合宽松开源许可与安全基线。

### 需求 2：空间隔离、用户鉴权与双仓企业协作边界

**用户故事：** 作为个人用户或企业员工，我希望个人空间与企业空间的身份、模型、记忆和任务严格隔离，以便安全使用个人助手并在企业环境中满足治理要求。

#### 验收标准

1. WHEN `auth_mode = required` 且客户端未携带有效会话凭证访问受保护 API THEN System SHALL 返回 `401` 并阻止访问任何业务数据。
2. WHEN 所有者更改用户名或密码 THEN System SHALL 立即吊销该账号在全部桌面端、Web 端与移动端的既有会话。
3. WHEN 客户端处于企业空间 THEN System SHALL 隐藏全部模型配置入口、禁止自定义/选择模型，并仅向员工展示本人在当前企业的只读 Token 用量汇总。
4. WHEN 企业空间与 BotSeat Hub 连接中断 THEN System SHALL 暂停受影响任务且绝不自动切换或回退至个人服务器或个人模型。
5. WHEN 企业 Bot 发生离职交接 THEN System SHALL 递增所有权纪元、隔离新旧所有者上下文，且绝不包含个人空间 Bot、前任私聊、`personal_private` 记忆、个人凭据或原 Outcome 验收权。

### 需求 3：Bot 角色独占、独立分层记忆与多 Bot 群聊接力

**用户故事：** 作为团队协作者，我希望拥有多个分工明确的 Bot，每个 Bot 具备独立记忆且可在群聊中有序接力完成复杂任务，以便形成稳定的数字员工协作流。

#### 验收标准

1. WHEN 创建或管理 Bot THEN System SHALL 强制每个 Bot 同一时刻仅归属一位所有者（不可多人共享同一 Bot），角色模板可共享但实例独占。
2. WHEN 写入或检索记忆 THEN System SHALL 严格区分作用域（`agent` / `user`）、层级（`profile` / `log` / `note`）与可见性（`personal_private` / `business_approved`），并支持周期整理租约防并发冲突。
3. WHEN 用户在多 Bot 群聊发送消息或推进协同目标 THEN System SHALL 创建有序的 `ChannelRound` 与 `ChannelDelivery` 队列，并通过 `bot_run_leases` 保证同一 Bot 同一时刻不发生并发写乱上下文。
4. WHEN 用户触发停止当前轮次或分支对话 THEN System SHALL 及时中断运行中任务并发布 `channel.round.stopped` 事件。

### 需求 4：可验证交付（Outcome）、交付依据分级与决策卡片闭环

**用户故事：** 作为任务发起人，我希望 Bot 的重要交付先对齐合同与验收标准、遇到歧义时发决策卡片向我确认、最终附上可信交付依据供我验收或打回返工，以便可靠掌控交付质量。

#### 验收标准

1. WHEN 创建标准 Outcome 并进入规划 THEN System SHALL 支持生成版本号递增的合同修订（`draft` → `pending_approval` → `approved` → `superseded`/`closed`），且调整排期或截止日期不破坏已批准合同版本。
2. WHEN 工作项执行遇到歧义或需人工决策 THEN System SHALL 创建 `OutcomeDecision`、挂起对应工作项至 `waiting_decision`、推送 `outcome.decision.required` 事件并在所有者 `resolve` 或 `withdraw` 后自动恢复后续流程。
3. WHEN 需人类完成线下或人工步骤 THEN System SHALL 呈现结构化 `OutcomeHumanActionCard`，并在人类提交 `OutcomeHumanReceipt` 后流转验收。
4. WHEN 评审验收标准 THEN System SHALL 按 5 级可信度（`deterministic_check` > `human_confirmed` > `external_record` > `agent_report` > `ai_prereview`）记录交付依据，并支持预审采纳、最终验收、打回返工与自动验收规则。

### 需求 5：例行任务调度、外部 Webhook 与强有序实时事件流

**用户故事：** 作为自动化使用者，我希望通过定时或外部事件自动触发 Bot 例行工作，并在所有客户端实时同步状态且断网后不丢事件。

#### 验收标准

1. WHEN 配置例行任务 THEN System SHALL 支持 `cron`（感知用户时区）、`interval` 与 `event`（插件事件/Webhook）三种触发方式，并记录每次修订与执行历史，支持随时 `pause`、`resume` 与 `test`。
2. WHEN 客户端订阅增量事件 THEN System SHALL 提供 SSE（`/api/v0/events`）与长轮询兜底（`/api/v0/events/poll`），每条事件携带单调递增的 `sequence` 游标。
3. WHEN 客户端传入的 `after` 游标已过期或超前 THEN System SHALL 返回 `snapshot.required` 事件指示客户端执行全量快照对齐并重置游标。
4. WHEN 服务启用原生 PG 队列消费作业 THEN System SHALL 基于 `FOR UPDATE SKIP LOCKED` 保证高并发下作业不重复消费，且进程收到终止信号时执行优雅停机。

### 需求 6：虚拟电脑运行时、屏幕流接管与浏览器网络治理

**用户故事：** 作为自动化任务执行者与监督者，我希望 Bot 能在受控的容器化虚拟电脑中操作浏览器、文件与终端，且我能随时安全观看画面并在需要时无缝接管键鼠控制。

#### 验收标准

1. WHEN 客户端请求观看虚拟电脑屏幕 THEN System SHALL 签发短期一次性票据用于 VNC WebSocket 握手，绝不在 URL Query 中暴露所有者会话 Token 或底层 VNC 密码。
2. WHEN Viewer 默认连入虚拟电脑画面 THEN System SHALL 强制处于只读观察态并丢弃所有键鼠 RFB 输入，直至显式申请并获得最新 `generation` 的控制权。
3. WHEN 控制权在授权延迟期间发生断连、转移，或运行时进程遭遇 `SIGKILL` 崩溃重启 THEN System SHALL 保证任意时刻至多一个控制者、已断连按键绝不事后重放、旧 Viewer 立即失效且重启后租约状态原子一致。
4. WHEN Bot 操作浏览器、Office 文档或外网访问 THEN System SHALL 通过原生 CDP 控制浏览器、通过纯 Rust 表格库处理 Excel、按宿主机网络出口策略与内存 cgroup 上限受控执行。

### 需求 7：LLM 多服务商适配、实时语音与插件权限门禁

**用户故事：** 作为多模型与生态集成用户，我希望自由切换国内外模型服务商与本地模型、进行低延迟实时语音交互，并安全接入 MCP 与微信/飞书/钉钉/邮件/Notion/NAS 等外部工具。

#### 验收标准

1. WHEN 配置个人空间模型服务商 THEN System SHALL 原生支持 OpenAI Chat、OpenAI Responses、Anthropic Messages 与 Google Gemini 四类协议，内置 38 个声明式预设并支持流式推理、思考链与多轮工具调用。
2. WHEN 启动实时语音会话 THEN System SHALL 支持通过 WebSocket 传输 Opus 音频流、VAD 端点检测、打断（barge-in）、多语音引擎/本地 `voice-local` 接入与实时字幕回传。
3. WHEN 加载或调用插件工具 THEN System SHALL 校验清单与路径安全、严格隔离宿主专属工具（`events.pollTool`、`drafts.tool`、`notifications.deliverTool`、`messaging.*`、`deviceLink.*` 严禁暴露给 Bot），并对外部草稿发送与 Bitwarden 凭据读取强制执行显式审批门禁。

### 需求 8：全栈 CLI 运维与 PostgreSQL 17 精简数据迁移

**用户故事：** 作为现有 BotSeat 用户与运维者，我希望用同一个轻量化 `botseat` CLI 完成安装、诊断、断点续传升级与回滚，并能将老版本数据完整迁移至新 Rust 版本。

#### 验收标准

1. WHEN 运行 `botseat` CLI 子命令 THEN System SHALL 完整兼容 `install`、`setup`、`bootstrap`（仅 stdin 读取凭据 JSON 并输出 `--json-progress`）、`status`/`health`（纯只读，就绪退出 `0`/异常退出 `2`）、`doctor`、`update`（持久化作业、断线附着、校验失败自动回滚、`--when-idle` 保护）、`provider`、`model`、`account`、`engine`、`resources`、`proxy`、`autostart`、`tailscale`、`notifications`、`uninstall` 的外部行为契约。
2. WHEN 启动全新 Rust 服务端 THEN System SHALL 自动执行内置原生 PostgreSQL 17 SQL 迁移，并采用收敛后的规范化表结构运行。
3. WHEN 从现有旧版 BotSeat 实例迁移数据 THEN System SHALL 提供 `Portable Archive` 导出与导入工具，无损迁移用户配置、Bot 角色与记忆、频道历史、Outcome/决策/资料库、例行任务、技能与 SHA-256 附件资产，并校验完整性。

### 需求 9：跨平台轻量桌面端（含 macOS 26 原生液态玻璃）与托管 Web 端

**用户故事：** 作为桌面与移动浏览器用户，我希望新客户端启动飞快、内存极省、在 macOS 26 上呈现美观通透的原生液态玻璃视觉，并能通过同一套前端在浏览器中直接访问。

#### 验收标准

1. WHEN 在 macOS 26（Tahoe）运行桌面客户端 THEN System SHALL 通过原生 AppKit `NSGlassEffectView` 在侧边栏、标题栏、窗体框架与独立浮窗（悬浮 `BotDock`、`ScreenBot`、控屏确认 `NSPanel`）呈现真实系统级液态玻璃折射与明暗自适应效果（页内浮动胶囊与弹窗采用透明 `WKWebView` 内 CSS 毛玻璃以避免层级穿透陷阱），并保持正文内容区通透易读。
2. WHEN 在 macOS 14/15 或 Windows/Linux 运行桌面客户端 THEN System SHALL 在旧版 macOS 自动平滑降级至 `NSVisualEffectView`、在 Windows 启用 Mica/Acrylic，确保跨平台视觉优雅且中文 IME 输入体验原生稳定。
3. WHEN 构建前端界面 THEN System SHALL 使同一套极简前端产物同时打包进 Tauri v2 桌面端并由 `botseat-server` 托管为桌面/移动 Web 端（适配 `dvh` 与移动端安全区，免填地址直连托管服务）。
4. WHEN 桌面端执行本机能力 THEN System SHALL 由 Rust 原生宿主实现系统托盘、全局快捷键、悬浮 `BotDock`、本机屏幕抓取与控屏确认、本地栈一键托管部署与更新以及 OAuth 深度链接回调。

## 非功能需求

### 非功能需求 1：性能与资源占用

1. WHEN `worker` 容器运行合并后的 Rust 主进程 THEN System SHALL 将 Rust 业务主进程空载常驻内存控制在 `< 40 MB`，含可选内嵌 PostgreSQL 17 的 `worker` 单镜像体积控制在 `110–140 MB`（较原 4 镜像合计 ~600 MB+ 降低 75% 以上）。
2. WHEN 运行 `botseat --help` 或 `botseat status --json` THEN System SHALL 在 `< 20 ms` 内完成二进制冷启动，单静态二进制体积控制在 `< 25 MB`。
3. WHEN 启动 Tauri v2 桌面客户端 THEN System SHALL 将安装包体积控制在 `10–25 MB` 区间、冷启动 `< 500 ms`、空载内存控制在 `80–150 MB`（较原 Electron 降低 60% 以上）。

### 非功能需求 2：可靠性与容错

1. WHEN 数据库、内部调度或 `computer` 任一依赖异常宕机或断连 THEN System SHALL 在 `/api/v0/health` 准确降级为 `degraded` 并在依赖恢复后自动自愈至 `ready`；且重启 `computer` 容器不得影响 `worker` 容器或内嵌数据库运行。
2. WHEN `worker` 容器收到 `SIGTERM` 停止或重启信号 THEN System SHALL 由 Rust PID 1 严格按顺序先排空并停止业务进程、再执行 `pg_ctl stop -m fast` 等待内嵌 PG17 安全刷盘退出，杜绝数据库脏停损坏。
3. WHEN 升级、高副作用工具调用或屏幕接管遭遇网络中断或 `SIGKILL` THEN System SHALL 通过幂等记录、原子写盘与回滚事务保障系统状态一致、不产生重复副作用或死锁。

### 非功能需求 3：可维护性与验证纪律

1. WHEN 新增领域能力或协议端点 THEN System SHALL 严格遵循 `botseat-core` 契约优先原则与 Spec 追踪文档规范，禁止跨服务直接读写对方内部存储。
2. WHEN 执行 CI 回归与发布验收 THEN System SHALL 要求全部单元测试、临时 PG17 集成测试、`cargo clippy`、`cargo deny` 与语言无关黑盒/混沌对拍测试 100% 通过。

## 成功定义

- M1–M6 全部 6 个里程碑均通过对应退出门禁，全量语言无关黑盒测试集（含认证、CLI E2E、健康混沌、屏幕接管 RFB/SIGKILL 混沌、企业双仓边界、LLM/插件安全边界）100% 通过；
- 默认容器栈精简为严格的 `worker` + `computer` 两个容器（企业模式内嵌 PG17 零启动），`worker` 镜像 `110–140 MB`（业务主进程空载内存 `< 40 MB`）、CLI 单二进制 `< 25 MB`、桌面端安装包 `10–25 MB` 且 macOS 26 原生液态玻璃在真机验收通过；
- 完成至少一次从现有 BotSeat 测试库到全新 Rust 版本的 `Portable Archive` 全量无损迁移实测。
