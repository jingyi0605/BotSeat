# 需求文档 - 虚拟电脑与控屏治理

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 变更摘要**：`NativeAgentLoop`（需求 3 / `FP-048`）迁回 `worker`（`botseat-daemon`）经 `SandboxDriver` Trait 驱动沙箱；新增 BYO Sandbox 首批支持矩阵（`none` / `docker` / macOS 26 `local-vm` / `wuying` / `e2b` / `daytona` / `boat`）与 `AgentHomeStore` 可迁移工作区持久边界；`AcpRuntimeAdapter` 改走 `worker` `/api/internal/acp-model-proxy/*`；移除旧 Hub `pi` 兼容映射（详见 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)）。

## 简介

BotSeat 的核心差异化体验之一，是为每个 Bot 提供一台带图形桌面、浏览器、终端与持久文件空间的受控虚拟电脑，同时允许用户随时流畅观看屏幕并在需要登录、验证码或人工介入时安全接管键鼠。现有实现依赖 Bun/Node 进程、Playwright/Node 浏览器封装、多份零散的 C/Python/Shell 引导脚本，以及独立的 `computer-memory-init` 与 4 个 `*-init` 辅助容器，存在以下痛点：

- **容器编排臃肿与冷启动脆弱**：需要额外维护 `computer-memory-init` sidecar 及跨容器就绪标记，单重建 `computer` 时若遗漏 helper 易陷入启动死循环；
- **运行时内存与依赖负担重**：Node/Playwright 与多脚本进程常驻导致单机内存紧张，压缩了多 Bot 并发桌面槽位；
- **控屏与网络治理需极致可靠**：VNC 观察/接管涉及跨进程键鼠互斥、RFB 粘包分片、授权延迟断连与进程 `SIGKILL` 恢复；容器网络出口与局域网防火墙需兼顾默认易用、严格隔离与机器人审批安全；
- **面向多云电脑与多 Agent 演进**：系统需同时支持个人模式零配置单机/多机管理，以及企业空间多隔离等级云电脑路由、Fail-Closed 防降级、换机排空保全与受控 ACP 运行时接入。

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md) 中的 **`FP-046` ～ `FP-059`**，面向自托管个人用户、企业员工与系统开发者，以纯 Rust PID 1（`botseat-box-init`）+ `crates/botseat-computer` + `crates/botseat-server` 控屏代理与多机路由层完成全量轻量化重写。

## 术语表

- **System**：基于 Rust 轻量化重写后的 BotSeat 虚拟电脑运行时与治理子系统（含 `botseat-box-init`、`crates/botseat-computer`、`crates/botseat-server` 控屏/路由模块及 `crates/botseat-worker` 调度协作模块）。
- **`botseat-box-init`**：运行于 `computer` 容器 PID 1 的纯 Rust 自举与监管二进制，启动时校验由 `Spec 003` CLI 通过 Compose `mem_limit`/`memswap_limit` 设定的有限容器根内存上限，然后完成卷权限初始化、已委派 `supervisor`/`desktops` 子组限额、分阶段网络命名空间安装与回滚验证、后台软件重放与子进程监管。
- **控制面 `8790`**：`botseat-computer` 暴露的内部 HTTP 控制接口（默认监听 `0.0.0.0:8790`），通过 `Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>` 与单调递增的 `X-BotSeat-Control-Epoch` 鉴权。
- **Control Lease（控制权租约）**：绑定单个 `botId` 的持久化互斥控制权记录 `{ id: controlId, generation }`，任意时刻仅允许唯一控制者（人类 Viewer 或 Bot Agent）发送键鼠与剪贴板输入。
- **RFB 逐帧守卫（`RfbClientMessages`）**：位于 Server VNC WebSocket 代理层的纯 Rust RFB 3.8 字节流定界解析器，独立于 WebSocket 帧边界切分客户端消息，对只读或失效代次丢弃全部输入帧，对未知扩展执行 Fail-Closed 断链。
- **CDP（Chrome DevTools Protocol）**：直接通过本地 WebSocket 操控 Chromium 实例的标准协议，用于页面自动化、多标签页控制及跨 Bot 实时登录态同步。
- **BrowserProfileAuthority**：跨重启与多 Bot 共享的便携式 Chromium 配置文件权威快照机制，仅在浏览器优雅退出后原子发布。
- **ComputerNetworkPolicy**：持久化于 `system_settings` 的虚拟电脑私有网络访问策略，支持 `lan`（私有网段直连）与 `allowlist`（私有网段按最多 128 条 TCP CIDR/端口区间放行）双模式。
- **ExecutionEnvironmentRouter**：位于 Server/Worker 的多云电脑逻辑路由器，依据 `computers` 表、隔离等级 `isolationRank`、生命周期态与 `host_machine_grants` 决定任务目标，执行 Fail-Closed 禁降级门禁。
- **ACP（Agent Client Protocol）**：标准化外部 Agent 子进程接入协议，通过可插拔适配器与默认原生 Agent 循环共存，在企业空间受 `Hub 003` 白名单、模型来源与硬预算约束。

## 范围说明

### In Scope

- `FP-046`：单一 `computer` 容器 Rust PID 1 `botseat-box-init` 自举（对接 `Spec 003` CLI 写入的 Compose `mem_limit`/`memswap_limit` 75% 根上限与 `stop_grace_period: 30s`、`botseat_agent_data` 双挂 `worker` 与 `computer`；PID 1 只校验根上限为有限值并创建/限制已委派 `supervisor`/`desktops` 子组、卷权限、分阶段网络安装与回滚、信号转发与僵尸回收），彻底消除 `computer-memory-init` 与 4 个 `*-init` 容器；
- `FP-047`：Computer 控制面 `8790` 全量端点与 `X-BotSeat-Control-Epoch` / `active -> draining -> wiped` 生命周期门禁；
- `FP-048`：原生 Rust Agent 工具循环（**2026-12-22 迁回 `worker` 主进程运行**，通过 `SandboxDriver` Trait 调用本地或云端沙箱工具；动态工具目录、参数修复、输出与上下文预算截断、不可信结果围栏包装、中断工具结算、结束轮次保持）；
- `FP-056-BYO`（2026-12-22 扩展 `FP-056`）：BYO Sandbox 解耦驱动层与可迁移工作区 `AgentHomeStore`，首批覆盖 `none`（零沙箱）、`docker`（本地 `botseat-computer`）、`local-vm`（macOS 26+ Apple Silicon 原生 `container`）及云沙箱（阿里云无影 `wuying`、`e2b`、`daytona`、`boat`），含计费沙箱空闲自动休眠（`SANDBOX_IDLE_MS`）与被动看屏上限（`COMPUTER_MAX_ACTIVE_MS`）保护；
- `FP-049`：后台长运行 PTY Shell 与静默完成唤醒、按 Bot/Run 停止，以及纯 Rust 文件读写与 Office Excel 表格处理（`calamine` / `rust_xlsxwriter`）；
- `FP-050`：原生 WebSocket CDP 浏览器自动化（18 项工具）、多 Bot 实时登录态同步（`BrowserBroker`）与优雅关机权威 Profile 持久化（`BrowserProfileAuthority`）；
- `FP-051`：VNC 一次性票据 WebSocket 代理、纯 Rust RFB 3.8 逐帧只读拦截、`generation` 单调代次原子控制权接管、`computer-handoff` 人工接管卡及协议级 `SIGKILL` 混沌验证；
- `FP-052`：虚拟电脑显示参数（分辨率/DPI）、容器免重启时区同步（`box-clock`）、X11 剪贴板读写与 PNG 截图/MJPEG 实时帧流；
- `FP-053`：虚拟电脑私有网络防火墙策略（`lan`/`allowlist`、`models.json` 私有模型自动例外、`nftables` + 策略路由 + `rpf` 校验与顶层 Bot 双重卡片审批门禁）；
- `FP-054`：宿主机浏览器网络出口隧道（`botseat0` TUN + `SO_MARK` 代理套接字、排序故障转移、30s 稳定回切、DoH 重定向、出口 IP 与 Cloudflare 质量探测）；
- `FP-055`：内容寻址文件暂存与同步（`box-store-sync`、`agent-store`、`transcript-mirror`）及磁盘压力迟滞监控告警（`disk-pressure`）；
- `FP-056`：多云电脑管理、4 种 Bot 执行环境模式、隔离等级 Fail-Closed 禁降级、换机排空与离职交接保全、个人多机 CRUD/分机绑定、受控本机限定授权及定制镜像基线校验规范；
- `FP-057`：多 Agent 运行时抽象与 ACP 接入（`/v1/runtime/acp/health`、企业白名单与模型来源强校验、子进程环境清洗、工具代理与 `run_side_effects` 副作用登记、诚实计量与 `paused_budget`/`paused_needs_verification`）；
- `FP-058`：慢工具语音旁白触发（`VoiceNarrator`）与流式回复断句语音推送（`SendToUserSpeech`）；
- `FP-059`：容器内用户/Bot 自装软件（`apt`/`pip`/`uv`/`npm -g`）跨重建精简记录与后台自动重放。

### Out of Scope

- LLM 四大协议底层流式推理适配与 38 服务商预设目录（由 `Spec 008` 承接，本 Spec 仅定义 `8790` 推理代理与企业模型路由门禁）；
- 全双工实时语音 WebSocket 服务端会话与 `voice-local` 语音模型容器实现（由 `Spec 009` 承接，本 Spec 仅定义 `computer` 侧旁白触发与断句推流辅助）；
- 宿主机本机屏幕抓取/键鼠注入与 Chrome Cookie 桥接客户端实现（由 `Spec 013` 承接，本 Spec 仅定义 Server 侧 `host_machines`/`host_machine_grants` 路由与范围门禁）；
- BotSeat Hub 企业侧云电脑物理池编排与底层虚机/容器创建（由独立 Hub 仓库维护，本 Spec 仅实现员工实例侧同步与控制协议）。

## 需求

### 需求 1：单一 `computer` 容器 Rust PID 1 自举与内存隔离（`FP-046`）

**用户故事：** 作为自托管用户与运维者，我希望由 `Spec 003` CLI 在 Compose 中设置 75% 宿主机内存上限与优雅停机宽限，并由 `computer` 容器内置纯 Rust PID 1 `botseat-box-init` 校验根上限后完成子组隔离、卷权限与网络初始化，以便彻底移除 `computer-memory-init` 与 `*-init` 辅助容器并兼容开启 `nsdelegate` 的 Linux 宿主。

#### 验收标准

1. WHEN `computer` 容器启动且配置启用内存限制 THEN 容器根内存上限（`min(用户配置, floor(宿主机总内存 × 75% / 1 MiB) × 1 MiB)`，≥ 64 MiB）与禁 swap（`memswap_limit == mem_limit`）SHALL 由 `Spec 003` CLI 预先计算并写入 Compose `mem_limit`/`memswap_limit`；`botseat-box-init` PID 1 启动时**严禁直接写入容器根 `/sys/fs/cgroup/memory.max` 或 `memory.swap.max`**（兼容 Linux `nsdelegate` 内核权限约束），仅校验 `/sys/fs/cgroup` 为本容器私有 `cgroup v2` 树（`CGROUP2_SUPER_MAGIC` 且含 PID 1）且根 `/sys/fs/cgroup/memory.max` 为有限数值（非 `"max"` 且 ≥ 64 MiB），校验失败立即 Fail-Closed 退出并给出明确诊断。
2. WHEN 根上限校验通过后准备按桌面槽位限额 THEN `botseat-box-init` SHALL 创建并限制已委派的 `/sys/fs/cgroup/supervisor` 与 `/sys/fs/cgroup/desktops` 子组（将 PID 1 与监控进程迁入 `supervisor/cgroup.procs`，在根与 `desktops` 启用 `+memory` 子树控制）；拉起单 Bot 桌面/浏览器进程时，**父进程须预先创建 `/sys/fs/cgroup/desktops/<botId>`、写入其 `memory.max` 并打开 `cgroup.procs` 文件描述符，子进程 `pre_exec` 仅允许执行最小 async-signal-safe 操作（如 `write(fd, "0\n")`）**，严禁在 `pre_exec` 中做堆分配、锁操作或高级文件 API 调用；M1 编码启动前须在开启 `nsdelegate` 的 Linux 宿主上完成最小实测验证。
3. WHEN `computer` 容器初始化持久化卷与运行身份 THEN System SHALL 统一将 `botseat_agent_data` 双挂至 `worker` 与 `computer`，并在 Compose 中为 `computer` 配置 `stop_grace_period: 30s`；由 `botseat-box-init` 直接创建并规范权限：`/home/box`（`0700`）、`/home/box/sand-data`（`0700`，并安全维护 `/home/box/agent-data` 符号链接，拒绝覆盖非空目录或普通文件）、`/workspace` 与 `/workspace/slides`（`0755`）、`/usr/local/var/lib/botseat/apt/{archives,lists}/partial`、`agent` 凭据目录（`0700`，密钥文件 `0600`）以及 `/etc/sudoers.d/botseat-runner`（`0440`），同时保留可用能力边界集供非 root 用户 `box`（默认 `1000:1000`）使用。**诚实性声明**：当容器内 Bot 用户具备 `NOPASSWD: ALL` 权限时，容器内网络拦截与文件权限属于**防误用与工程隔离，而非对抗恶意 root 的安全边界**，不为制造虚假安全感而在容器内叠设无意义拦截层。
4. WHEN `computer` 容器重启、重建或收到 `SIGTERM`/`SIGINT` THEN System SHALL 独立自举就绪（零依赖 `computer-memory-init` 或其他 `*-init` 容器，不出现 `memory-init helper did not become ready` 循环），并在 30s 优雅停机宽限内向 `botseat-computer` 转发终止信号、等待优雅收尾并回收全部孤儿/僵尸进程。
5. WHEN 宿主机环境缺失 `cgroup v2`、Compose 未配置有限 `mem_limit`（根 `memory.max == "max"`）或已委派子组创建失败 THEN System SHALL 执行 Fail-Closed 退出并输出明确诊断信息，拒绝无界启动。

### 需求 2：Computer 控制面 `8790` 全端点与控制代际门禁（`FP-047`）

**用户故事：** 作为 Server/Worker 编排服务，我希望通过统一、强鉴权、支持单调代际号防乱序的 `8790` HTTP 控制面操控虚拟电脑的生命周期、工作区、回合执行与状态擦除，以便可靠支撑单机与多机调度。

#### 验收标准

1. WHEN 调用免鉴权探针 `GET /health/live` 或 `GET /health` THEN System SHALL 返回存活状态与工作区就绪诊断（就绪返回 `200`，降级返回 `503`），并包含 `lifecycleMode` 与 `controlTokenEpoch`；WHEN 调用 `GET /health/authenticated` 或任何 `/v1/*` 端点且 `Authorization: Bearer` 与配置令牌不匹配（使用常量时间比对）THEN System SHALL 返回 `401`。
2. WHEN 请求携带 `X-BotSeat-Control-Epoch`（或请求体 `controlTokenEpoch`）THEN System SHALL 校验其为正整数且不小于当前持久化的 `currentControlEpoch`（存储于 `~/.botseat/control-epoch.json`）；合法且更大时原子推进代际，滞后返回 `409 env_control_token_epoch_stale`，非法格式返回 `400 invalid_control_token_epoch`；未携带代际的个人空间请求保持零摩擦兼容。
3. WHEN 调用 `POST /v1/runtime/drain` THEN System SHALL 原子切入 `draining` 态，拒收新的回合、屏幕/VNC 租约与浏览器启动（返回 `409 env_frozen_by_lifecycle`），取消匹配 `botIds`（或全部）的在途运行、停止后台 Shell 并释放屏幕会话，且支持重复幂等调用。
4. WHEN 调用 `POST /v1/runtime/wipe-user-state` THEN System SHALL 支持 `wipe_all`（停拍并清空 `box-store`、`agent-store`、`transcript-mirror`、全部共享/隔离浏览器 Profile、NSS 证书、运行时状态与 `/workspace`）与 `bots_only`/`wipe_bot`（仅精准清除指定 `botIds` 的隔离目录与状态，绝不误触未列出的保留/已转交 Bot）；任何步骤失败必须返回 `500 { error: "env_wipe_failed", failedSteps }` 且绝不吞错上报成功。
5. WHEN 调用 `GET /v1/system/telemetry`、`GET /v1/task-capabilities`、`PUT /v1/workspaces/:botId`、`PUT /v1/directories`、`GET/PUT/DELETE /v1/agent-stores[/:botId]`、`POST /v1/agent-stores/reconcile`、`GET/PUT/DELETE /v1/transcripts/:botId`、`POST /v1/user-forms/:botId/:formId/{prepare,submit,dismiss,prefill}`、`GET/DELETE /v1/context-sessions/:id`、`POST /v1/mcp/connections/*`、`POST /v1/infer`、`POST /v1/infer/stream`（保留 `/v1/inference/*` 兼容别名）、`/v1/dingtalk`（钉钉本地桥接兼容）、`POST /v1/bitwarden/check`、`POST /v1/web-providers/check` THEN System SHALL 严格校验路径防目录穿越（解析 `realpath` 限定在工作区或 `directoryScope` 内）、遵循 2s 遥测短缓存（优先读取 `cgroup v2` 内存上限）并返回兼容的 JSON/NDJSON 契约。

### 需求 3：原生 Rust Agent 工具循环（`worker` 侧）与 BYO Sandbox 解耦执行（`FP-048` + `FP-056` 扩展，2026-12-22 修订）

**用户故事：** 作为 Bot 执行引擎与不同算力环境的部署者，我希望原生 Rust `NativeAgentLoop` 运行在 `worker` 侧并通过统一的 `SandboxDriver` Trait 解耦底层沙箱，以便实现模型凭据零进入沙箱、`none` 零容器轻启动，以及无痛切换本地 Docker、macOS 26 `local-vm` 或云沙箱（无影 / E2B / Daytona / Boat）。

#### 验收标准

1. WHEN `worker` 发起回合执行 THEN System SHALL 在 `worker`（`botseat-daemon`）内运行 `NativeAgentLoop`（调用 `Spec 008` 的 `LlmGateway` 获取模型流，按需通过 `SandboxDriver` Trait 调用目标沙箱的命令/文件/浏览器/屏幕原语），实时写入 `run_items` 与事件流，并确保所有 LLM API Key、OAuth Refresh Token 与 Web Search 密钥**绝不注入沙箱环境变量或磁盘**；仅当目标沙箱类型为 `none` 时自动隐藏沙箱类工具，纯对话、MCP/OpenAPI/Composio/Pipedream、生图、网页与 Outcome 规划保持 100% 可用。
2. WHEN 工具目录装配与模型发起调用 THEN System SHALL 支持静态核心工具与按命名空间发现的动态工具（含 `Spec 010` `LazyToolCatalog`），执行 JSON 参数归一化/修复，并根据 `contextWindowLimit` 与压缩阈值裁剪模型单轮输出预算 `maxTokens`，避免输出上限侵占上下文压缩缓冲区。
3. WHEN 外部工具（含 `WebFetch`、`WebSearch`、`browser_*` 及连接器工具）返回结果进入模型上下文 THEN System SHALL 在模型边界以 `<untrusted_tool_output source="...">...</untrusted_tool_output>` 围栏封装原始输出、转义内容中试图伪造关闭标签的字样，并对网页文本中的非标准换行符（`\r`、`\v`、`\f`、U+2028、U+2029 等）做安全转义；仅宿主生成的 `systemReminders` 可置于围栏外。
4. WHEN 工具调用被用户打断或回合中途停止 THEN System SHALL 通过 `settleInterruptedToolCalls` 将未返回结果或泛化中断错误的工具调用归一化为结构化中断回执（区分 `Shell` 可能仍在后台运行与普通工具已被中断），保留进度供续接而不向模型喂入残缺的 tool call 历史。
5. WHEN 模型的收尾回复伴随同批次其他并行工具调用失败且未进入等待用户输入态 THEN System SHALL 触发结束轮次保持机制（单回合最多保持 `END_TURN_HOLD_LIMIT = 2` 次），在全部并行工具结束后追加宿主提醒要求模型确认或处理失败项后再收尾。
6. WHEN 配置并路由至 BYO Sandbox Provider（`none` / `docker` / `local-vm` / `wuying` / `e2b` / `daytona` / `boat`）THEN System SHALL 复用 `computers` 表（`capabilities JSONB` 存 `provider_kind`、`provider_ref`、`workspace_revision`、`idle_timeout_ms`、`max_active_ms`，`control_token_enc` 存加密云厂商凭据），由 `AgentHomeStore` 在回合结束、主动停止与空闲休眠前持久化工作区（排除 `node_modules`/`.venv`/`.cache`/浏览器临时缓存）并在重建或更换云机时无损恢复；对按时计费的云沙箱强制执行 `SANDBOX_IDLE_MS` 空闲自动休眠与 `COMPUTER_MAX_ACTIVE_MS` 被动看屏上限防账单失控；Windows 用户免 WSL/Hyper-V 场景直接走 `none` + BYO 云沙箱 + `Spec 013` 受控本机桥接（不引入残缺的 Windows `AppContainer` 虚拟桌面）。

### 需求 4：后台长运行 PTY Shell 与纯 Rust 文件/Office 表格处理（`FP-049`）

**用户故事：** 作为执行编译、抓取或数据分析任务的 Bot，我希望在受控 PTY 中运行长耗时命令并在后台完成后异步唤醒继续工作，同时原生高速读写工作区文件与 Excel 表格。

#### 验收标准

1. WHEN Bot 调用 `Shell` 执行超时未结束的命令 THEN System SHALL 将该 PTY 进程转入后台托管列表并向当前回合返回 `status = "running"` 及唯一 `shellId`，同时记录至当前回合待交付后台命令集。
2. WHEN Bot 在同一回合调用 `AwaitShell` 等到命令结束（`completed`/`failed`）THEN System SHALL 将输出直接返回给本回合，并抑制后续重复的静默完成唤醒；WHEN 回合在命令仍运行时结束且随后后台命令退出 THEN System SHALL 通过静默唤醒事件通知 Worker 触发后续回合交付结果。
3. WHEN 调用 `POST /v1/bots/:botId/background-shells/stop` 或 `POST /v1/bots/:botId/background-shells/stop-runs` THEN System SHALL 向指定 Bot 全部（或指定 `runIds` 关联的）后台 Shell 进程组发送终止信号并返回实际停止数量；容器优雅停机时同步记录仍在运行的进程清单。
4. WHEN Bot 读写 Excel 表格文件（`.xlsx`/`.xls`/`.ods`）THEN System SHALL 直接使用纯 Rust 表格库（`calamine` 读取多工作表与单元格类型、`rust_xlsxwriter` 创建与写入格式化工作簿）完成高速低内存处理，无需启动重量级外部电子表格进程。

### 需求 5：原生 WebSocket CDP 浏览器自动化与 Profile 权威持久化（`FP-050`）

**用户故事：** 作为需要浏览网页、填写表单或跨重启保持网站登录态的 Bot，我希望使用原生 Rust WebSocket CDP 驱动操控 Chromium 并安全同步登录态，以便消除 Node/Playwright 内存负担并保证登录不丢失。

#### 验收标准

1. WHEN Bot 首次请求浏览器能力且当前隔离模式允许桌面 THEN System SHALL 在对应 Bot 的屏幕槽位按需拉起 Chromium（监听本地调试端口 `9300 + slot`，启用 `--disable-quic` 与防 WebRTC 非代理 UDP 泄漏参数），通过原生 WebSocket 连接 `/json/version` 的 `webSocketDebuggerUrl` 执行 18 项标准浏览器工具（`browser_navigate`、`browser_navigate_back`、`browser_tabs`、`browser_snapshot`、`browser_click`、`browser_type`、`browser_press_key`、`browser_fill_form`、`browser_select_option`、`browser_hover`、`browser_drag`、`browser_find`、`browser_file_upload`、`browser_handle_dialog`、`browser_console_messages`、`browser_wait_for`、`browser_take_screenshot`、`browser_run_code`）。
2. WHEN Bot 处于 `browserProfileMode = "shared"`（个人默认模式）THEN System SHALL 为每个运行中的 Bot 维护独立槽位 Profile 目录以防多 Chromium 写锁冲突，同时由 `BrowserBroker` 每 1.5s 经本地 CDP 在线协调各 Bot 的 Cookies、`localStorage`、`IndexedDB`、`Cache Storage` 与 Service Worker 注册状态，并将权威副本通过加密分片（`browser-authority.key` + `browser-authority.json.enc` / `.parts`）持久化落盘；同时由 `BrowserProfileAuthority` 在浏览器停止后原子发布 `PORTABLE_PROFILE_ENTRIES`（书签、历史、密码库、扩展与设置）并在下次启动前水合。
3. WHEN Bot 处于 `browserProfileMode = "isolated"`（专属/高隔离环境）THEN System SHALL 使用 `~/.botseat/isolated-browser-profiles/<botId>` 独立目录，严禁接入共享 `BrowserBroker` 或向 `BrowserProfileAuthority` 发布/读取共享状态，且拒绝与已启动的不同 Profile 模式混用。
4. WHEN `computer` 容器收到 `SIGTERM` 优雅停机或调用 `POST /v1/browser/clear-state` / `DELETE /v1/browser/state/:botId` THEN System SHALL 先通知 `BrowserBroker` 完成有界超时（5s）同步、向全部 Chromium 发送 `SIGTERM` 并等待最多 5s（超时 `SIGKILL` 1s）后再原子发布 Profile，确保重启后登录态不丢失；清状态接口须彻底清理对应或全部浏览器状态与 NSS 客户端证书（按参数控制）。

### 需求 6：VNC 一次性票据、RFB 逐帧只读守卫与 `generation` 原子控屏接管（`FP-051`）

**用户故事：** 作为监督 Bot 工作的用户，我希望随时零风险观看虚拟电脑画面并在需要输入密码或验证码时点击接管，同时确保多个设备并发操作、网络断连或进程崩溃都不会造成输入串台或误操作。

#### 验收标准

1. WHEN 已鉴权客户端请求建立 VNC 观察连接 THEN Server SHALL 签发 32 字节随机一次性票据（`ticket.<43-char base64url>`，有效期 30s，单实例上限 256 张未消费票据），通过 `Sec-WebSocket-Protocol: ["botseat-vnc", "ticket.<token>"]` 完成 `GET /api/v0/bots/:botId/screen/vnc` 握手并立即原子消费票据；URL Query 中严禁出现所有者会话令牌或底层 VNC 密码；单 Bot 并发 Viewer 上限 3 个，WebSocket 握手强制校验 Origin（兼容桌面/移动原生透明 Origin）。
2. WHEN Viewer 处于默认观察态或不再持有有效控制代次 THEN Server 的纯 Rust `RfbClientMessages` 解析器 SHALL 独立于 WebSocket 分片与粘包边界逐帧解析 RFB 3.8 协议，放行握手与 `FramebufferUpdateRequest (3)` 等非输入帧以维持画面流畅，但**静默丢弃全部输入帧（类型 `4` KeyEvent、`5` PointerEvent、`6` ClientCutText、`250`/`251`/`255` 扩展输入）且绝不事后重放**；遇到未知 RFB 扩展或单帧超 1 MiB 立即 Fail-Closed 关闭连接（Code `1003`）。
3. WHEN Viewer 发起接管、抢占（`force = true`）或释放控制权（`POST /v1/screens/:botId/takeover`）THEN `botseat-computer` SHALL 通过串行化 `ComputerControlStore` 维护单调递增的 `generation`：在写盘前先置 `controlPending = true` 并立即中止正在进行的 Agent 图形输入（`xdotool` 中断时自动释放全部已按下键码与鼠标按键防止卡键），通过同目录临时文件 + `fsync` + 原子 `rename` 持久化 `~/.botseat/computer-control.json`（权限 `0600`）后再提交生效；旧设备的延迟释放请求因 `(controlId, generation)` 不匹配必被忽略。
4. WHEN VNC 代理在异步鉴权 `/v1/screens/:botId/control` 延迟期间发生客户端断连、控制权转移至新 `generation` 或鉴权网络故障 THEN Server SHALL 保证已断连的排队按键绝不转发至上游 x11vnc、旧 Viewer 的后续按键全部丢弃且画面流保持存活、鉴权通道异常时 Fail-Closed 断开连接且新连接可正常恢复；并每 15s 定期复验会话权限，会话吊销或环境进入 `draining` 时主动断开全部关联 VNC 连接（Code `1008`）。
5. WHEN Bot 在对话中发出 `computer-handoff` 人工登录接管卡且用户在客户端完成“接管 → 操作 → 完成继续/跳过”闭环 THEN System SHALL 联动 `POST /api/v0/channel-messages/:mid/computer-handoff` 与控制权移交状态机，在用户交还控制权后自动恢复 Bot 执行。

### 需求 7：虚拟电脑显示参数、时区同步、剪贴板与帧流（`FP-052`）

**用户故事：** 作为观看与操作虚拟电脑的用户，我希望自定义桌面分辨率、确保容器内时间与我的本地时区一致，并能顺畅复制粘贴文本与预览实时画面。

#### 验收标准

1. WHEN `computer` 启动桌面会话或读取显示设置 THEN System SHALL 从 Server 内部接口拉取 `system_settings[namespace="computer_display"]` 配置（校验整数范围 `640..=7680` × `480..=4320`，默认 `1280×800`），缓存 30s 并在 Server 临时不可用时保留已缓存值以保证现有桌面持续可用。
2. WHEN 回合请求携带用户时区 `timeZone` THEN System SHALL 在该回合首个命令执行前通过原生时区同步逻辑（`box-clock`）串行更新容器时区且无需重启容器，相同时区自动去重跳过。
3. WHEN 持有有效控制权的 Viewer 调用 `POST /v1/screens/:botId/clipboard`（`paste`/`copy`/`cut`）THEN System SHALL 校验控制代次与最大 4 MiB 文本上限，写入 X11 `UTF8_STRING` 剪贴板并保持 selection owner 存活直至应用消费，同时更新人类活跃时间以防租约误超时。
4. WHEN 客户端拉取静态截图 `GET /v1/screens/:botId/frame` 或实时预览流 `GET /v1/screens/:botId/stream` THEN System SHALL 返回无缓存 PNG（`image/png`）或 15 fps 的 `multipart/x-mixed-replace; boundary=botseat-frame` MJPEG 流；单屏幕最多共享 3 路订阅者，慢速订阅者仅保留最新完整帧不积压内存，最后一个订阅者断开后立即回收采集进程。

### 需求 8：虚拟电脑私有网络防火墙与机器人双重审批门禁（`FP-053`）

**用户故事：** 作为在家庭局域网或企业内网部署 BotSeat 的用户，我希望精细控制虚拟电脑对私有网络（RFC1918/链路本地/IPv6 ULA）的访问权限，同时允许 Bot 在经我核验与批准后申请新增局部放行规则而不直接赋予其防火墙写权限。

#### 验收标准

1. WHEN 配置私有网络策略（持久化于 `system_settings[namespace="computer_network_policy"]`，兼容单机 `"global"` 与多机按 `computerId` 键）THEN System SHALL 支持 `lan`（默认：允许私有 TCP 经主路由表直连）与 `allowlist`（仅放行最多 128 条经规范化的私有 IPv4/IPv6 主机或 CIDR + 单端口/闭区间端口规则），修改必须携带 `expectedRevision` 执行乐观锁 CAS，版本冲突返回 `409`。
2. WHEN `botseat-computer` 应用策略至内核网络栈 THEN System SHALL 按**分阶段安装 + 失败回滚、全验证通过才发布就绪**流程管理 `table inet botseat_network`（`nftables` 规则集含 `transport`、`dns`、`enforce`、`rpf`、`forwarding` 链）、策略路由优先级（`pref 94` 直连网段、`95` 管理面、`96/97` 控制面与查看器端口回包、`98` 私有允许集合、`100/101` `fwmark 0x4f54`、`110` 出口表 `18791`）及 `rp_filter = 0` / `src_valid_mark = 1`；任一阶段失败立即回滚并保留上一份有效内核规则、如实回报 `state = "error"`。需明确：在容器内 Bot 用户具备 `NOPASSWD: ALL` 场景下，该网络拦截属于防误用与工程隔离，而非对抗恶意 root 的安全边界。
3. WHEN 本地模型配置包含合法私有字面量 IP 的 `baseUrl`（或存在显式宿主机代理 `BOTSEAT_HOST_PROXY_TARGET` / 宿主机桥接端点）THEN System SHALL 自动将其提取为内核路由与 `nftables` 例外集合，且仅当私有模型端点集合发生实际变化时才重新编译内核规则，避免云端模型列表刷新打断在途网络连接。
4. WHEN 顶层用户 Bot 请求放行新的私有目的地 THEN System SHALL 仅开放 `UpdateComputerNetworkPolicy` 专用受控操作（绝不授予 Bot 直接改写防火墙的权限），在 `approval_requests`（`kind = "computer_network_policy"`）中执行“核验卡片（`verification_pending`）→ 用户核验进入 `approval_pending` → 最终授权卡片 → 用户批准 `approved` → 一次性 CAS 消费生效”两阶段审批；规则快照在首次创建时锁定，后续调用不得篡改，且模式切换（`lan` ↔ `allowlist`）仅允许所有者在设置页手动操作。

### 需求 9：宿主机浏览器网络出口隧道与连通性探测（`FP-054`）

**用户故事：** 作为希望 Bot 通过我的桌面电脑网络访问外部网站的用户，我希望虚拟电脑的公网 TCP 与 DNS 流量可通过加密隧道经选定宿主机出口转发，并在设备休眠或断线时自动平滑故障转移。

#### 验收标准

1. WHEN 启用虚拟电脑网络出口管理（`BOTSEAT_COMPUTER_NETWORK=1`）THEN System SHALL 通过 `botseat0` TUN 设备（`198.18.0.1/32`、`fdfe:6f70:656e::1/128`，MTU 1500）、本地 SOCKS5 网关（默认端口 `18791`）与带原生 `SO_MARK = 0x4f54` 的控制/隧道套接字将容器内普通公网 TCP 流量封装进选定出口（设备 WS 通道 `/api/v0/machines/channel/browser-network` ↔ `/api/internal/browser-network/channel` 或服务器直出），并将未标记的 53 端口 UDP/TCP DNS 重定向至本地 `:5353` DoH 解析器；当隧道或路由接口异常时，`table 18791` 中的 `unreachable default (metric 42760)` 兜底路由 SHALL 阻止应用流量泄漏至容器默认网口。
2. WHEN 用户配置多台已分享连接的宿主机与“服务器连接”的优先级列表（存于 `system_settings[namespace="browser_network"]`，字段名统一为 `source_order`，与 `Spec 013` 一致）THEN System SHALL 自动选取最高优先级的可用出口：无响应出口在 6s 租约过期后自动切换至下一顺位，重新上线的高优先级出口须连续稳定在线 30s 后方可回切防抖；所有默认路由启用前必须通过非标记普通套接字复验，失败则撤销路由并记录 `verifyFailed`。
3. WHEN 调用 `POST /v1/browser-network/egress` 或 `POST /v1/browser-network/quality` THEN System SHALL 严格经当前生效的租约出口发起探测：`egress` 查询 `ipwho.is` 并校验次级站点可达性（8s 超时、2 分钟缓存），`quality` 通过 `speed.cloudflare.com` 测算 3 次延迟及 1 MiB 下载 / 256 KiB 上传速率（22s 超时、1 分钟缓存）；任何探测失败不得改变出口排序或重试业务请求。

### 需求 10：文件暂存同步、Agent 存储索引与磁盘压力告警（`FP-055`）

**用户故事：** 作为长期运行虚拟电脑的用户，我希望工作区、Bot 存储与对话镜像可安全增量快照与清理，且在磁盘即将耗尽前及时收到清晰提醒并避免误删用户文件。

#### 验收标准

1. WHEN `botseat-computer` 运行文件暂存同步（`box-store-sync`）THEN System SHALL 维护内容寻址对象池（`blobs`）、清单（`manifest.json`）与签名缓存（`.snapshot-signatures.json`），支持按脏前缀（`agentIds`/`workspace`/`chromeProfiles`）合并去重调度（默认 5s 防抖 + 120s 周期全量 + 运行中 Chromium 30 分钟间隔），启动时修复残留临时文件并支持 `BOTSEAT_BOX_COPY_IN=1` 回填与低压 Blob 垃圾回收。
2. WHEN 读写 `agent-store` 与 `transcript-mirror` THEN System SHALL 维护各 Bot 独立目录、对话信封与派生索引，支持 `GET /v1/agent-stores` 带 `ETag`/`If-None-Match`（`304`）增量查询、未知目录隔离（`reconcile`）与按 Bot 原子清除。
3. WHEN 磁盘压力监控（每 5 分钟心跳，同设备去重）检测到监控挂载点可用空间落入软阈值（≤ 8 GiB 或 ≤ 15%）或硬阈值（≤ 2 GiB 或 ≤ 5%）THEN System SHALL 触发低盘事件并持久化台账（恢复需满足迟滞阈值：软恢复 > 10 GiB 且 > 20%，硬恢复 > 3 GiB 且 > 8%），每个低盘周期对每个 Bot 仅注入一次 `<system_reminder>` 提醒其汇报最大目录并征得用户明确同意后方可清理。

### 需求 11：多云电脑管理、Bot 执行环境分配与定制镜像基线（`FP-056`）

**用户故事：** 作为个人高阶用户或企业空间员工，我希望灵活管理多台云电脑并为不同 Bot 分配共享、专属隔离、临时或纯问答执行环境，同时确保敏感环境故障绝不静默降级、换机与离职回收不丢交接资产且无隐私残留。

#### 验收标准

1. WHEN 管理云电脑注册表（`computers` 表）THEN System SHALL 完整支持 7 态生命周期机（`provisioning` → `ready` → `degraded` / `draining` / `frozen` → `revoked` → `reclaimed`）与 4 种 Bot 执行环境模式（`default_shared`、`dedicated_isolated`、`ephemeral_per_task`、`headless_only`）：
   - 个人空间零配置兼容单本地默认机，同时开放 `/api/v0/execution-environments` 的多云电脑 CRUD、连通探活（`/test`）、默认机切换、实时遥测（`/telemetry`）与 Bot 分机绑定；
   - 企业空间禁止个人 CRUD（返回 `403`），仅接受经 `/api/internal/execution-environments/sync` 同步的 Hub 分配清单（校验单调 `allocationRevision` 防乱序），且前端绝不暴露内部 `endpointUrl` 与控制令牌。
2. WHEN `ExecutionEnvironmentRouter` 为任务解析执行目标 THEN System SHALL 按序执行：冻结/停权校验 → 纯问答免桌面直通（`desktopRequired = false` 不占用任何图形槽位）→ 隔离等级强校验（`target.isolationRank >= max(bot.requiredIsolationRank, task.requiredIsolationRank)` 且 `lifecycleState = ready` 且 `policyRevision` 对齐）→ 受控本机范围校验（校验企业开关 + `host_machines.enabled` + 未过期未撤回的 `host_machine_grants` 精确匹配设备、范围、能力且高隔离任务恒禁本机浏览器出口）。
3. WHEN 专属/高隔离云电脑离线、故障、策略未确认或 Hub 失联 THEN System SHALL 执行 Fail-Closed 在安全点暂停受影响任务（返回 `env_dedicated_unavailable` / `env_isolation_policy_unverified`）并通知负责人，**严禁自动降级至默认共享机、低隔离机、受控本机或个人服务器**。
4. WHEN 执行换机排空（`/api/internal/execution-environments/drain-switch`）或停权/离职回收保全（`/freeze-reclaim`、`/freeze-employee`）THEN System SHALL 先切 `draining`/`frozen`、停止新任务、释放 VNC 租约、对结果不明的外部写操作标记 `run_side_effects.state = "pending_verify"`（绝不自动重放）、递增 `controlTokenEpoch` 拒收旧机迟到回调（`/callback-verify` 返回 `409`）；回收前必须核验不存在未保全的待交接/已转交企业 Bot（否则返回 `preservation_required` 阻塞回收），擦除失败时拒绝上报 `reclaim_ready`。
5. WHEN 社区或企业基于标准 `botseat-computer:<version>` 构建衍生定制镜像 THEN System SHALL 提供标准衍生 Dockerfile 模板与离线校验基线规范：禁止覆盖 `/usr/lib/botseat` 运行时与 `botseat-box-init`、禁止预写 `/usr/local` 持久化卷路径、安装额外 apt 包后必须刷新 `/usr/share/botseat/apt-baseline` 与 `/usr/lib/botseat/build-id`。

### 需求 12：多 Agent 运行时抽象与 ACP 接入（`FP-057`）

**用户故事：** 作为需要接入外部编码或专职 Agent 的团队与个人用户，我希望在保留原生 Rust Agent 循环为默认运行时的前提下，通过标准化 ACP 协议安全接入外部 Agent，并在企业空间严格守住模型统一供给、诚实计量与副作用核实红线。

#### 验收标准

1. WHEN 系统初始化运行时注册表（`RuntimeRegistry`）THEN System SHALL 默认将未指定引擎或 `runtimeEngine = "native"` 的回合路由至 `worker` 侧原生 Rust Agent 循环（`NativeAgentLoop`，经统一 `SandboxDriver` 驱动沙箱，不保留任何老 Hub `"pi"` 兼容映射），并将 `runtimeEngine = "acp"` 路由至 `botseat-computer` 侧 `AcpRuntimeAdapter`，同时通过 `GET /v1/runtime/acp/health` 与 `GET /v1/task-capabilities` 暴露运行时健康与 `acp_enterprise_admission_v1` 能力声明。
2. WHEN 企业空间发起 ACP 回合 THEN Server/Worker 与 Computer SHALL 执行双重 Fail-Closed 准入校验：适配器须在 `Hub 003` 白名单与允许版本范围内，且声明 `modelSourceMode = "hub_managed"`；任何要求员工个人登录、自备 API Key、直连第三方模型或本机模型的外部运行时或桥接插件必须被直接拦截（`rejected_policy` / `ACP_ADMISSION_DENIED`）。
3. WHEN `AcpRuntimeAdapter` 拉起外部 ACP 子进程 THEN System SHALL 创建独立进程组（`detached`），使用彻底清洗后的环境变量（剔除全部宿主密钥、`DATABASE_URL`、第三方 `OPENAI_`/`ANTHROPIC_`/`GOOGLE_`/`AWS_` 等前缀变量及 `BOTSEAT_CONTROL_TOKEN`），强制注入隔离临时 `HOME`/`XDG_*`/`TMPDIR` 目录，企业态仅注入短期 `BOTSEAT_HUB_GATEWAY_URL` 与 `BOTSEAT_ACP_ROUTE_HANDLE`；所有工具回调必须经 `AcpToolBridge` 通过宿主权限与访问模式检查。
4. WHEN ACP 上报用量或触发预算/异常中断 THEN System SHALL 将用量映射为幂等 `usage.reported`（状态取 `known`、`unknown` 或 `not_applicable`，缺失值绝不填 `0`）；`Hub 003` 触发硬预算限制时在 `runs.pause_reason_code` 独立列记录 `paused_budget` 暂停（不泄露预算数值）；工具调用涉及外部写操作（`external_side_effect`）须先预登记至 `run_side_effects`，若进程崩溃、超时、模型切换或撤权导致结果不明则在 `runs.pause_reason_code` 记录 `paused_needs_verification` 交由 Bot 唯一所有者人工核实，严禁盲目自动重放；取消或停权/离职交接时对进程组执行宽限 `SIGTERM -> SIGKILL` 强杀并立即吊销短期路由句柄与清除前任会话态。

### 需求 13：慢工具语音旁白触发与流式语音推流辅助（`FP-058`）

**用户故事：** 作为正在与 Bot 实时语音通话的用户，我希望 Bot 在执行耗时较长的工具时能用简短自然的话告诉我它在忙什么，并在最终回答生成过程中按句流式播报，以便减少通话冷场与首字延迟。

#### 验收标准

1. WHEN 实时语音通话中的回合调用耗时工具且通话静默超过 `3000 ms`（首句另叠加 `1500 ms` 开场应答预留）THEN `VoiceNarrator` SHALL 生成一条简短自然的进度旁白（英文 ≤ 20 词、中文 ≤ 25 字，单回合最多 5 条，推理超时 4s 且失败静默跳过不干扰主回合），且仅传入脱敏后的通用动作标签（如“正在运行命令”、“正在查看屏幕”），**严禁将工具参数、文件路径、命令原文、错误详情或结果传给旁白模型**。
2. WHEN 旁白已播报或 Bot 已开口说话 THEN `SaidLog`（最近 12 条）SHALL 按估算朗读时长（`max(1200ms, len * 80ms)`）重设静默计时器，并将已播报内容通过隐藏上下文提醒注入主 Agent，防止主 Agent 重复复述旁白。
3. WHEN 语音通话中主 Agent 正在流式生成 `SendToUser` 纯文本参数 THEN `SendToUserSpeech` SHALL 在检测到完整句子边界（中英文句号/问号/感叹号/分号/换行，且距上次切分 ≥ 8 字符，排除小数点/缩写及未闭合的 ```` ``` ```` 代码块）时按序流式送出语音分片，单分片失败则中止该调用后续流式并在消息落盘后由服务端补播剩余部分。

### 需求 14：容器自装软件跨重建自动重放（`FP-059`，精简保留）

**用户故事：** 作为经常让 Bot 在虚拟电脑中安装开发工具与脚本依赖的用户，我希望在更新镜像或重建 `computer` 容器后，Bot 之前通过 `apt`、`pip`、`uv` 或 `npm -g` 安装的软件能够自动在后台恢复，以便避免重复配置环境。

#### 验收标准

1. WHEN Bot 在容器内使用 `apt`/`dpkg` 安装或卸载软件包 THEN System SHALL 通过轻量 hook 与持久化卷 `/usr/local/var/lib/botseat/` 记录超出镜像基线（`/usr/share/botseat/apt-baseline`）的手装包名、来源源地址/签名密钥与本地 `.deb` 文件，按 1 GiB 上限淘汰最早下载的普通缓存（保留本地 `.deb`），并提供 `botseat-installs`（查看清单）与 `sudo botseat-installs forget <NAME>`（取消追踪）子命令。
2. WHEN `computer` 容器从新镜像或重建启动 THEN `botseat-box-init` SHALL 在后台异步触发精简重放任务（日志写入 `/usr/local/var/lib/botseat/replay.log`，状态写入 `replay.json`）：先离线使用保留的缓存与 `.deb`、再联机刷新独立 `replay-lists`（避免与 Bot 自身的 `apt-get update` 锁冲突）恢复软件，且绝不卸载镜像自身基线包。
3. WHEN 镜像 `build-id` 携带的 Python 次版本或 Node 主版本发生变化 THEN 重放任务 SHALL 对比持久化 `image.json`，按 `.dist-info/REQUESTED` 标记重装系统/用户侧 `pip` 显式安装包、重装绑定旧系统 Python 的 `uv` 工具并执行 `npm rebuild --global`。
4. WHEN 某软件包因来源失效或未保留 `.deb` 无法恢复 THEN System SHALL 标记该包在当前镜像 `build-id` 下失败并仅向每个 Bot 提醒一次，直到镜像 `build-id` 更新后才再次重试，避免每次重启反复报错。

## 非功能需求

### 非功能需求 1：性能与资源占用

1. WHEN `computer` 容器空载启动完成（无活跃图形桌面）THEN `botseat-box-init` 与 `botseat-computer` 常驻内存合计 SHALL 控制在 `< 50 MB`，`GET /health/live` 响应时间 P99 `< 10 ms`。
2. WHEN 客户端通过 VNC 代理观看虚拟电脑画面 THEN 纯 Rust `RfbClientMessages` 逐帧解析与转发增加的单跳延迟 SHALL 控制在 `< 2 ms`，且支持最高 4 MiB 背压上限保护（超限有序断开而非内存膨胀或丢弃 RFB 协议字节）。
3. WHEN 纯问答任务（`desktopRequired = false`）执行 THEN System SHALL 做到零 Xvfb/x11vnc/Chromium 进程拉起、零图形槽位占用。

### 非功能需求 2：可靠性、安全边界与容错

1. WHEN `computer` 容器执行重启、单容器重建或遭遇进程 `SIGKILL` THEN System SHALL 保证不依赖外部 sidecar 容器自愈就绪，控制权租约（`computer-control.json`）与控制代际（`control-epoch.json`）在崩溃前后保持原子一致，绝不产生双控制者或旧代次复活。
2. WHEN 遇到未知 RFB 扩展、失效控制代次、隔离等级不足、网络策略未同步、不可控企业 ACP 模型来源或未知外部写操作中断 THEN System SHALL 严格执行 Fail-Closed 策略（拦截、断连或安全暂停），绝不静默放行、降级或盲目重放。
3. WHEN 任意 `8790` 路径参数（`cwd`、`path`、`directoryScope`、`botId`）被传入 THEN System SHALL 先经 `realpath` 与严格边界校验，彻底阻断路径穿越与符号链接逃逸；所有敏感日志（管理 URL、模型密钥、工具私密参数）绝不写入标准输出或旁白提示词。

### 非功能需求 3：可维护性与验证纪律

1. WHEN 修改控屏协议、网络防火墙或执行环境状态机 THEN System SHALL 保持核心状态判定逻辑位于零 IO 的 `crates/botseat-core` 中，使单测与属性测试无需容器或 X11 即可高速覆盖。
2. WHEN 交付 `Spec 007` 任一子能力 THEN System SHALL 提供可重复运行的自动化验证脚本与黑盒/混沌测试（含确定性随机种子参数 `CONTROL_CHAOS_SEED`），覆盖协议级 RFB/SIGKILL 混沌、Linux cgroup/nftables/TUN 实测及多机/ACP 契约验证。

## 成功定义

- `FP-046` ～ `FP-059` 全部 14 项能力 100% 落地且每项绑定至少一项自动化黑盒或混沌测试；
- `computer` 容器独立启动无需 `computer-memory-init` 与任何 `*-init` 容器，由 `Spec 003` CLI 通过 Compose `mem_limit`/`memswap_limit` 封顶在 `<= 75% 宿主机 RAM` 且禁 swap，`botseat-box-init` 在开启 `nsdelegate` 的 Linux 宿主实测通过根上限校验与 `supervisor`/`desktops` 子组隔离，重复 `docker restart` 零启动死循环；
- 协议级屏幕接管测试分级通过：**日常验收门禁**确保确定性单次崩溃恢复（写盘前/落盘后双边界真实 `SIGKILL`）与核心混沌测试（确定性 RFB 分片/粘包、延迟鉴权断连/代次转移/断网）100% 通过；**发布前回归测试**覆盖 128 种子随机 RFB 模糊、30 种子并发接管/释放/重启及 20 轮连续 `SIGKILL` 压测 100% 零失败；
- Linux 容器网络隔离与浏览器隧道测试（`lan`/`allowlist`、模型私有 IP 自动例外、Bot 双重卡片审批、`rp_filter` 重置容错与 TUN 故障防泄漏）100% 通过；
- 多云电脑 7 态生命周期、专属机离线 Fail-Closed 禁降级、离职交接资产保全门禁、ACP 企业准入拦截与中断 `paused_needs_verification` 人工核实闭环以及 `FP-059` 重建软件自动重放全部验收通过。
