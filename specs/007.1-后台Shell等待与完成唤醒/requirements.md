# 需求文档 - 后台 Shell 等待与完成唤醒

状态：Approved

## 简介

在 BotSeat（`botseat-rs`）当前实现中，`FP-049`（后台长运行 Shell 与静默完成唤醒）仅完成了前半段：

1. `crates/botseat-computer/src/runtime/pty_shells.rs` 已实现 `PtyShellManager`，支持命令超时转后台、`await_shell` 与 `subscribe_revivals()`，但 `subscribe_revivals()` 仅在单元测试中被订阅，生产运行时后台命令完成后没有任何推送或轮询通道唤醒所属机器人。
2. `crates/botseat-core/assets/tool_contracts.json` 已收录 `AwaitShell` 静态契约，但 `botseat-core` 注册表、`botseat-worker` 的 `NativeAgentLoop`（`loop_runner.rs`）、`SandboxExecutionDriver` trait 与 `botseat-computer` HTTP 控制面均未打通 `AwaitShell` 路由，导致机器人无法在对话中等待或检查后台命令。
3. 既有 `PtyShellManager` 在快命令内联结束时存在竞争触发误唤醒、`await_shell` 未结束超时即标记已等待、无持久化回执防重启重复唤醒、以及 `stop` / `branch stop` / 远程与专属电脑不同 token/epoch 下的后台 Shell 清理与去重缺口。

本 Spec 旨在对照 `OutcomeGo` 原始语义并严格遵循《机器人提示词与工具注入架构及新增工具开发规范》，一次性补齐 `AwaitShell` 与静默完成唤醒（Quiet Revival）全链路，并通过真实对话与真实模型的端到端验收。

## 术语表

- **System**：BotSeat 后端系统（`botseat-core`、`botseat-computer`、`botseat-server`、`botseat-worker`、`botseat-daemon`）。
- **Background Shell（后台 Shell）**：由 `Shell` 工具在云电脑沙箱中启动、因运行时间超过 `timeoutMs`（或 `block_until_ms` 为 `0`）转入后台继续执行的 PTY 进程。
- **AwaitShell**：机器人用于等待或查询后台 Shell（支持超时、正则 `pattern` 匹配、纯休眠等待与非阻塞状态查询）的内置沙箱工具。
- **Quiet Revival（静默完成唤醒）**：当后台 Shell 执行结束且未被 `AwaitShell` 消费结果时，系统以结果摘要自动且仅一次唤醒所属机器人的后台回调机制。
- **Remote / Dedicated Computer（远程 / 专属云电脑）**：除默认本地 Docker `computer` 容器外，在 `computers` 表中独立登记的远程 `botseat-computer` 实例、专属隔离电脑（`role = 'dedicated'`、`bot.target_computer_id`）及 BYO 云沙箱驱动。

## 范围说明

### In Scope

- `AwaitShell` 端到端链路：静态 Tier 3 工具分层登记（严格不改写顶层 `tools`）、Worker `NativeAgentLoop` 路由、`SandboxExecutionDriver` trait 抽象与各驱动适配、`botseat-computer` `/v1/sandbox/await-shell` 接口及 `PtyShellManager` 语义完善（含超时、`pattern` 多行正则、非阻塞 `block_until_ms = 0`、无 `shell_id` 休眠、`bot_id` 归属隔离）。
- Quiet Revival 全链路：`botseat-computer` 持久化回执与推送转发器、`botseat-worker` 后台 Shell 监控轮询器（覆盖无法反连 Worker 的远程/专属电脑）、`botseat-server` `/api/internal/shell-completions` 永久幂等去重与 `bot_wake` 入队、`BotWakeMultiplexHandler` + `BotWakeQueueHandler` 路由与 `background_revival` 回合执行（含普通聊天与例程起源提示词）。
- 精确一次与零重复唤醒保证：`AwaitShell` 已消费终态、普通停止（`cancel_run` / `stop_bot` / `round_stop`）、分支停止（`stop_channel_branch`）及 `botseat-computer` 重启后均不产生重复或僵尸唤醒。
- 远程/专属云电脑全链路支持：`runs.target_computer_id` 准确落库、停止链路解密每台电脑独立 `control_token_enc` 并携带 `X-BotSeat-Control-Epoch`、按 `runIds` 精准调用 `/background-shells/stop-runs`。
- 前缀缓存稳定性与服务端 Parity PG17 回归测试、真实聊天与真实模型端到端验收记录及 `FP-049` 状态更新。

### Out of Scope

- 不修改前端聊天 UI 样式，不新增任何 PostgreSQL 数据库表迁移（复用现有 `runs`、`run_items`、`job_queue`、`events`、`computers` 表）。
- 不变更 Tier 1 顶层工具数量（保持 Tier 1 ≤ 15）或重新引入会改写顶层 `tools` 的动态发现机制。
- 不实现宿主机本机桥接（`machineId` 指向用户 Mac/PC 的外部主机后台 Shell 轮询属于 Spec 013 范畴，本 Spec 聚焦沙箱/远程/专属云电脑，遇到未支持的 `machineId` 返回清晰错误提示）。

## 需求

### 需求 1：严格遵循三级静态工具架构的 `AwaitShell` 端到端链路

**用户故事：** 作为正在执行长耗时命令的机器人，我希望在命令转入后台后可通过 `AwaitShell` 等待其完成、按正则等待关键输出或查询当前状态，同时不破坏对话前缀缓存稳定性。

#### 验收标准

1. WHEN 系统构建带沙箱能力的会话工具目录 THEN System SHALL 将 `AwaitShell` 归入 Tier 3 动态命名空间 `sandbox`（契约严格源自 `ToolContractRegistry::global()`），在冻结 Layer 1 `<dynamic_tool_catalog>` 中暴露索引，通过 `FindTools` + `CallTool` 按需发现与调用，且严禁改写顶层 `tools` 数组或在 `READ_ONLY_SAFE_TOOLS` 中误标 `AwaitShell`。
2. WHEN 会话未启用沙箱（如 `NoneDriver` 或 `headless_only`）THEN System SHALL 自动隐藏 `sandbox` 动态命名空间及 `AwaitShell`，确保无沙箱场景顶层 `tools` 与目录零漂移。
3. WHEN 机器人调用 `AwaitShell` 且传入 `shell_id` THEN System SHALL 经由当前会话解析出的 `SandboxExecutionDriver` 调用对应云电脑的 `POST /v1/sandbox/await-shell`，校验 `bot_id` 归属并等待命令终态、多行正则 `pattern` 匹配或 `block_until_ms` 超时（支持 `block_until_ms = 0` 非阻塞查询，上限 `780000` ms），返回包含 `shellId`、`status`、`exitCode`、`output`、`elapsedMs`、`waitedMs` 及可选 `patternMatched`/`regexMatch` 的结构化结果。
4. WHEN 机器人调用 `AwaitShell` 省略 `shell_id` THEN System SHALL 在 `block_until_ms > 0` 时按指定时长可取消休眠并返回 `status = "slept"`；在 `block_until_ms = 0` 时返回参数校验错误。
5. WHEN `Shell` 命令在 `inline_timeout` 内超时转后台 THEN System SHALL 在 `run_items` 记录 `kind = 'command'`、`status = 'running'` 及包含 `shellId`/`background: true`/`computerId`/`channelId` 的元数据并置 `runs.background_work_pending = true`；WHEN `AwaitShell` 观察到该 Shell 终态 THEN System SHALL 将对应 `run_items` 置为 `completed`（标记 `awaited: true` 与 `revivalSuppressed: true`）并按剩余后台项重算 `runs.background_work_pending`。

### 需求 2：未等待后台 Shell 的精确一次静默完成唤醒（Quiet Revival）

**用户故事：** 作为与机器人对话的用户，我希望机器人在启动耗时后台命令并先回复我后，命令一旦完成机器人能自动收到结果摘要并主动回来告诉我结果，且不会重复打扰我。

#### 验收标准

1. WHEN `Shell` 命令在 `inline_timeout` 内直接完成 THEN System SHALL 直接内联返回完整结果且绝不触发 Quiet Revival。
2. WHEN `Shell` 命令转入后台后结束，且无人通过 `AwaitShell` 消费其终态 THEN System SHALL 在原回合结束（或非 `running`）后以 `origin = "background_revival"` 精确一次唤醒所属机器人（优先回到原 `channelId`，缺失时回落该机器人主 DM 频道），注入包含命令摘要、退出码、耗时与输出尾部的唤醒提示词（且严禁复用或重复上一条用户消息），使机器人回复用户结果。
3. WHEN 后台 Shell 源自例程（`routine` / `automation`）且未在回合内等待 THEN System SHALL 使用静默例程唤醒提示词（对应 `OutcomeGo` `QUIET_REVIVAL_INSTRUCTION`），允许机器人在无新进展时静默结束而不强制报错。
4. WHEN 后台 Shell 在 `AwaitShell` 阻塞等待期间完成，或完成时已被 `AwaitShell` 消费终态 THEN System SHALL 抑制后续 Quiet Revival，保证机器人不被重复唤醒。
5. WHEN 同一 `(bot_id, shell_id)` 的完成回调因网络重试、推送与轮询并发或重启重复到达服务端 THEN System SHALL 通过 PostgreSQL 事务级 Advisory Lock 与永久 `dedupe_key` 校验确保仅入队并执行一次唤醒。

### 需求 3：停止、分支停止与云电脑重启后的零重复/零僵尸唤醒

**用户故事：** 作为用户，当我点击停止对话、停止分支、停止机器人或重启云电脑后，我不希望被已取消或已中止的后台命令再次唤醒。

#### 验收标准

1. WHEN 用户触发 `cancel_run`、`stop_channel_branch`、`stop_channel_round` 或 `stop_bot` THEN System SHALL 在 PG17 事务内将对应后台 Shell `run_items` 标记为 `cancelled`（`revivalSuppressed = true`）、清零 `runs.background_work_pending`、取消 `job_queue` 中待执行的关联 `shell_completion` 唤醒任务，并向目标云电脑发送精确的停止请求（按 `runIds` 调用 `/v1/bots/{bot_id}/background-shells/stop-runs`，整 Bot 停止调用 `/v1/bots/{bot_id}/background-shells/stop`）。
2. WHEN 云电脑收到停止请求 THEN `PtyShellManager` SHALL 终止对应进程组、将条目状态置为 `stopped` 并持久化 `manuallyStopped = true` / `notified = true`，绝不发射 Quiet Revival。
3. WHEN 后台命令在停止请求送达云电脑前毫秒级抢先完成 THEN 服务端回调校验与 Worker 唤醒执行器 SHALL 检出原 `runs.status = 'cancelled'` 或 `run_items` 已抑制并直接忽略唤醒，保证零误唤醒。
4. WHEN `botseat-computer` 优雅关闭或异常重启 THEN `PtyShellManager` SHALL 持久化任务回执至 `state_dir/shell-jobs/*.json`；重启加载时对已通知条目保持 `notified = true` 不再重发，对上一启动周期残留的 `running` 条目标记为 `stopped` 且不触发唤醒；Worker 侧监控遇到重启后失效的 `shell_id` 时自动清理 `run_items` 与 `background_work_pending` 且不唤醒机器人。

### 需求 4：远程云电脑与专属电脑驱动全兼容

**用户故事：** 作为使用远程调试云电脑（如 `10.255.0.45:28790`）、专属隔离电脑或第三方 BYO 云沙箱的用户，我希望 `AwaitShell`、Quiet Revival 和停止清理同样可靠生效，而非仅限同机默认 Docker 容器。

#### 验收标准

1. WHEN 机器人路由到远程或专属 `computers` 记录执行回合 THEN System SHALL 将解析出的 `computer.id` 写入 `runs.target_computer_id` 并在后台 Shell `run_items` 中记录 `computerId`，使 `AwaitShell`、后台完成监控与停止链路均精准命中该目标电脑。
2. WHEN 远程或专属 `botseat-computer` 无法反连 Worker（如跨网段/NAT 或未配置 `BOTSEAT_WORKER_INTERNAL_URL`）THEN Worker 侧 `BackgroundShellMonitor` SHALL 通过 `build_driver_from_computer` 使用该电脑独立 `base_url`、解密后的 `control_token_enc` 与 `control_epoch` 主动轮询完成事件并确认（Ack），实现与推送通道同等可靠的精确一次唤醒。
3. WHEN 服务端执行停止/分支停止/取消回合涉及远程或专属电脑 THEN `ComputerClient` SHALL 使用目标电脑独立的解密 `control_token_enc` 与 `X-BotSeat-Control-Epoch` 头调用对应控制面接口，避免 `401` 或 `409` 失效。
4. WHEN 使用 `E2bDriver`、`DaytonaDriver`、`WuyingDriver`、`BoatDriver` 等 BYO 驱动 THEN `SandboxExecutionDriver` trait SHALL 提供统一的 `await_shell`、`poll_shell_completions`、`ack_shell_completions` 与 `stop_background_shells` 契约并在对应驱动中完成对接。

### 需求 5：工具契约 Parity、前缀缓存稳定性与实机验收

**用户故事：** 作为维护者，我希望本次改动完全满足工程门禁与提示词缓存不变量，并有真实对话与真实模型的端到端验收证据。

#### 验收标准

1. WHEN 运行服务端路由 Parity 与 Worker 前缀稳定性 PG17 测试 THEN `IMPLEMENTED_BUILTIN_TOOLS` 包含 `AwaitShell`，跨轮及 `background_revival` 唤醒回合的 `tools_sha`、`system_sha`、`prompt_cache_key` 保持 100% 字节恒定。
2. WHEN 运行临时 PG17 集成测试与工程门禁 THEN `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 与全部定向测试 100% 通过。
3. WHEN 在真实聊天与真实模型下执行端到端验收 THEN 必须同时记录并展示：(a) 超时命令通过 `AwaitShell` 获取结果；(b) 未等待命令结束后机器人仅被唤醒一次并返回结果；(c) 停止/分支停止与云电脑重启后零重复唤醒。

## 非功能需求

### 非功能需求 1：性能与资源开销

1. WHEN 无活跃后台 Shell 时 THEN Worker 侧 `BackgroundShellMonitor` 仅执行轻量索引查询，不产生对云电脑的无效 HTTP 轮询。
2. WHEN 后台 Shell 输出量较大时 THEN 单会话内存输出捕获受 `MAX_SHELL_OUTPUT_BYTES`（2 MiB）限制，持久化回执与唤醒摘要尾部截断至有界长度（≤ 4 KiB），历史已完成回执按 24h / 256 条自动裁剪。

### 非功能需求 2：可靠性与一致性

1. WHEN `AwaitShell` 传入超过 30 秒的 `block_until_ms` THEN `DockerComputerDriver` HTTP 请求超时必须动态扩展为 `block_until_ms + 30s`，不得被默认 30s 客户端超时误中断。
2. WHEN `botseat-computer` 推送通道与 Worker 轮询通道同时投递同一完成事件 THEN PG17 Advisory Lock 与永久 `dedupe_key` 保证严格幂等，仅产生一条 `bot_wake` 任务与一次机器人回复。

### 非功能需求 3：可维护性

1. WHEN 排查后台 Shell 与唤醒问题时 THEN 关键节点（转后台、`AwaitShell` 消费、推送/轮询完成、去重跳过、停止清理、重启恢复）均输出结构化 `tracing` 日志（含 `bot_id`、`run_id`、`shell_id`、`computer_id`，严禁打印任何密钥/token）。

## 成功定义

- `AwaitShell` 与 Quiet Revival 在默认容器、远程电脑与专属电脑场景下均端到端工作正常。
- 通过临时 PG17 自动化回归测试（覆盖 `AwaitShell`、Quiet Revival、去重、停止/分支停止、电脑重启、远程/专属驱动、Parity 与前缀稳定性）。
- 通过真实聊天 + 真实模型的实机端到端验收，并留存完整验收记录与独立 Agent 复核记录。
- 更新 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 中 `FP-049` 状态与说明。
