# 设计文档 - 后台 Shell 等待与完成唤醒

状态：Approved

## 1. 概述

### 1.1 目标

- 严格按照《机器人提示词与工具注入架构及新增工具开发规范》将 `AwaitShell` 接入 Tier 3 `sandbox` 动态命名空间，实现 `FindTools` + `CallTool` 按需发现与调用，顶层 `tools` 与 Layer 0/1 零漂移。
- 完善 `botseat-computer` 的 `PtyShellManager` 与 HTTP 控制面（`/v1/sandbox/await-shell`、`/v1/sandbox/shell-completions`、`/v1/sandbox/shell-completions/ack`），消除快命令误唤醒与 `AwaitShell` 竞争条件，并持久化任务回执以安全应对重启。
- 打通**推送（Push）+ 轮询（Pull）双通道** Quiet Revival，借助 PG17 事务级 Advisory Lock 与永久 `dedupe_key` 保证精确一次唤醒，天然兼容默认容器、无法反连 Worker 的远程电脑、专属隔离电脑及 BYO 云沙箱驱动。
- 补齐 `cancel_run` / `stop_channel_branch` / `stop_channel_round` / `stop_bot` 的后台 Shell 围栏、独立电脑凭证认证与按 `runIds` 精准清理。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`AwaitShell` Tier 3 与端到端执行链路）
- `requirements.md` 需求 2（Quiet Revival 精确一次唤醒与去重）
- `requirements.md` 需求 3（停止、分支停止与云电脑重启零重复唤醒）
- `requirements.md` 需求 4（远程与专属云电脑驱动全兼容）
- `requirements.md` 需求 5（Parity、前缀稳定性与实机验收）

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core`、`botseat-db`、`botseat-computer`、`botseat-server`、`botseat-worker`、`botseat-daemon`），遵守单向依赖边界（`botseat-core` 零 IO / 零网络 / 零 DB）。
- 数据存储：PostgreSQL 17，**零新表迁移**，复用现有 `runs`、`run_items`、`job_queue`、`events`、`computers` 表。
- 认证授权：单台电脑控制面使用常量时间 Bearer Token + 单调 `X-BotSeat-Control-Epoch`，多电脑凭证来自 `computers.control_token_enc`（AES-256-GCM 解密）。
- 工具契约：严格以 `crates/botseat-core/assets/tool_contracts.json` 与 `ToolContractRegistry::global()` 为单一真源。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    LLM["Real LLM"] -->|"1. Shell(timeoutMs)"| Loop["Worker NativeAgentLoop"]
    LLM -->|"2a. CallTool(sandbox, AwaitShell)"| Loop
    Loop -->|"SandboxExecutionDriver"| Driver["DockerComputerDriver / Remote / Dedicated / BYO"]
    Driver -->|"POST /v1/sandbox/exec\nPOST /v1/sandbox/await-shell"| Comp["botseat-computer :8790\nPtyShellManager + Durable Receipts"]
    Loop -->|"run_items(running, shellId)\nruns.target_computer_id"| PG["PostgreSQL 17"]

    Comp -.->|"2b-Push: POST /api/internal/shell-completions\n(when BOTSEAT_WORKER_INTERNAL_URL reachable)"| Srv["botseat-server\nIdempotent Revival Gate"]
    Mon["Worker BackgroundShellMonitor\n(1.5s loop, per-computer driver)"] -->|"2b-Pull: GET /v1/sandbox/shell-completions\n+ POST .../ack"| Comp
    Mon -->|"Same PG17 Idempotent Transaction"| PG
    Srv -->|"Advisory Lock + Permanent dedupe_key\nEnqueue bot_wake(kind=shell_completion)"| PG
    PG -->|"BotWakeMultiplexHandler -> BotWakeQueueHandler\norigin=background_revival"| Exec["DaemonBotRunExecutor"]
    Exec -->|"Same Epoch Layer 0/1 + Layer 3 Revival Prompt"| LLM
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core` (`sandbox.rs`, `tool_contracts.rs`) | 定义 `SandboxAwaitShellRequest/Response`、`SandboxShellCompletion`、`ShellExecRequest` 扩展字段；将 `AwaitShell` 登记到 `IMPLEMENTED_BUILTIN_TOOLS`（Tier 3，非只读并发）；提供统一唤醒提示词渲染函数 | 工具契约、完成事件数据 | 强类型契约、确定性提示词文本 |
| `botseat-computer` (`pty_shells.rs`, `routes/mod.rs`, `main.rs`) | PTY 后台管理、并发 `active_awaiters` 防竞争、`regex` 多行匹配、持久化回执（`state_dir/shell-jobs/*.json`）、重启清理、`/v1/sandbox/await-shell`、`/v1/sandbox/shell-completions`、`/ack` 及推送转发器 | HTTP 控制面请求、PTY I/O、停止指令 | 执行/等待结果、完成列表、推送回调 |
| `botseat-worker` (`sandbox/*`, `loop_runner.rs`, `internal_tool_bridge.rs`, `daemon_executor.rs`, `relay.rs`, `turn_worker.rs`, `background_shells.rs`) | `SandboxExecutionDriver` 新增 `await_shell` / `poll_shell_completions` / `ack_shell_completions` / `stop_background_shells`；`DynamicToolCatalog` 注册 Tier 3 `sandbox` 命名空间；`Shell` 写 `run_items` 与 `background_work_pending`；`AwaitShell` 路由与状态回写；`BackgroundShellMonitor` 轮询远程/专属电脑；`BotWakeMultiplexHandler` + `BotWakeQueueHandler` 执行 `background_revival` 回合 | LLM 工具调用、`job_queue` 任务、PG17 活跃后台 Shell 记录 | 工具结果、唤醒对话回复、Ack |
| `botseat-server` (`version.rs`, `computer_client.rs`, `stop/*`) | `/api/internal/shell-completions` 永久幂等与原 run 取消守卫；`resolve_computer_target` 解密每台电脑独立 `control_token_enc` + `control_epoch`；`cancel_run` / `stop_channel_branch` / `stop_channel_round` / `stop_bot` 统一清理后台 Shell `run_items`、取消待执行唤醒任务并按 `runIds` 调用 `/stop-runs` | 电脑推送回调、用户停止 API 请求 | 幂等回执、`bot_wake` 任务、电脑停止确认 |

### 2.3 关键流程

#### 2.3.1 路径 (a)：超时转后台 + `AwaitShell` 同步等待消费

1. 机器人调用 Tier 1 `Shell(command, timeoutMs)`，`loop_runner.rs` 通过 `SandboxExecutionDriver::execute_command` 发送 `POST /v1/sandbox/exec`（携带 `botId`、`runId`、`channelId`、`title`）。
2. 命令超过 `inline_timeout` 未结束，`PtyShellManager` 标记 `background = true` 并持久化回执，返回 `status = "running"` 与 `shellId`。
3. `loop_runner.rs` 在 PG17 写入 `run_items`（`kind = 'command'`、`status = 'running'`、`payload = { background: true, shellId, command, computerId, channelId, botId, providerKind, providerRef, endpointUrl }`）并置 `runs.background_work_pending = true`；向模型返回结构化结果与使用 `AwaitShell` 或等待自动通知的说明。
4. 机器人调用 `FindTools(namespace="sandbox")` 获取 `AwaitShell` Schema（同 Epoch 仅一次，不改写顶层 `tools`），随后调用 `CallTool(namespace="sandbox", toolName="AwaitShell", arguments={ shell_id, block_until_ms, pattern })`。
5. `loop_runner.rs` 经同一 `SandboxExecutionDriver::await_shell` 调用 `POST /v1/sandbox/await-shell`（请求超时动态设为 `block_until_ms + 30s`）。
6. `PtyShellManager::await_shell` 校验 `bot_id` 归属，通过 RAII 守卫递增 `active_awaiters`；若在等待期间命令结束，Watcher 线程见 `active_awaiters > 0` 仅唤醒 `done_notify` 而不发 Quiet Revival；`await_shell` 拿到终态后原子设置 `notified = true` 并持久化回执，返回完整输出。
7. `loop_runner.rs` 收到终态后将 PG17 中该 `shellId` 对应 `run_items` 更新为 `status = 'completed'`（`awaited: true, revivalSuppressed: true`），重算 `runs.background_work_pending`。该命令后续永不触发 Quiet Revival。

#### 2.3.2 路径 (b)：未等待后台完成 -> 精确一次 Quiet Revival

1. 机器人启动超时后台 `Shell` 后不调用 `AwaitShell` 直接结束本轮回复，原 `runs.status` 变为 `'completed'`。
2. 后台命令在云电脑上结束后，`PtyShellManager` 将其状态更新为 `completed` 或 `failed`，因 `background == true && !manually_stopped && !notified && active_awaiters == 0`，持久化回执并向 `revival_tx` 广播 `QuietRevivalEvent`。
3. 双通道并行收敛：
   - **推送通道**：若 `botseat-computer` 配置了 `BOTSEAT_WORKER_INTERNAL_URL`，后台转发器立即（及失败 1s 重试）向 `POST /api/internal/shell-completions` 投递；若服务端返回 `{ deferred: true }`（原 run 仍在 `running`）则保持 `notified = false` 等待下秒重试；若返回 `2xx` 且非 deferred 则本地 `mark_notified(shell_id)`。
   - **轮询通道（远程/专属电脑保障）**：`botseat-worker` 的 `BackgroundShellMonitor` 扫描 PG17 中 `run_items.status = 'running' AND payload->>'shellId' IS NOT NULL` 且关联 `runs.status <> 'running'` 的条目；按 `computerId`（或默认驱动）构建对应 `SandboxExecutionDriver`，调用 `poll_shell_completions`（或非阻塞 `await_shell(block_until_ms=0)` 探测失联/已停止 Shell）；拿到终态后执行与服务端**完全相同的 PG17 幂等事务**，再调用 `ack_shell_completions`。
4. **PG17 精确一次事务**：
   - `pg_advisory_xact_lock(hashtext('shell-completion:' || bot_id || ':' || shell_id))`。
   - 校验原 `run` 非 `cancelled`、`bot.status = 'active'`、目标 `channel` 未归档、且 `run_items` 未标 `revivalSuppressed = true` / `awaited = true`。
   - 检查 `job_queue` 是否已存在任意状态的 `(queue_name = 'bot_wake', dedupe_key = 'shell-completion:{bot_id}:{shell_id}')` 记录；若已存在则直接返回 `duplicate: true`。
   - 更新 `run_items` 为 `completed`（标记 `revivalEnqueued: true`）、重算 `runs.background_work_pending`、写入 `run.item.completed` 事件、入队 `bot_wake` 任务（`kind = "shell_completion"`、`dedupe_key = "shell-completion:{bot_id}:{shell_id}"`、`replacePrompt = true`）并提交触发 `wakeup`。
5. `BotWakeMultiplexHandler` 将 `kind = "shell_completion"` 路由给 `BotWakeQueueHandler`：再次核查 `sourceRunId` 非 `cancelled`，以 `origin = "background_revival"` 与 `foreground` 租约（若前台忙碌则自动退避重试）执行 `DaemonBotRunExecutor`。
6. `DaemonBotRunExecutor` 在原 `channel_id` 与同一 `compaction_epoch` 内执行唤醒回合：`Layer 0 + Layer 1` 保持 100% 字节恒定，`Layer 2` 原样回放历史对话，`Layer 3` 使用 `replacePrompt = true` 仅注入唤醒提示词（不重复上一条用户消息），机器人读取结果摘要后回复用户。

#### 2.3.3 停止、分支停止与云电脑重启防护

1. **停止 / 分支停止 / 取消回合 / 群全停**：
   - DB 事务内将对应 `run_items` 置为 `cancelled`（`revivalSuppressed: true, stoppedByUser: true`）、`runs.background_work_pending = false`，并取消 `job_queue` 中 `status IN ('queued', 'running')` 且关联 `runId` / `sourceRunId`（`stop_bot` 涵盖整 Bot 的 `shell_completion`）的唤醒任务。
   - 通过 `resolve_computer_target` 解析目标电脑的 `base_url`、解密后的独立 `control_token_enc` 与 `control_epoch`，按需调用 `/v1/bots/{bot_id}/background-shells/stop-runs`（带 `runIds`）或 `/v1/bots/{bot_id}/background-shells/stop`。
   - `PtyShellManager` 杀掉进程组并持久化 `state = Stopped, manually_stopped = true, notified = true`。
2. **云电脑重启**：
   - 优雅关闭时调用 `shells.stop_for_bot(None)` 持久化全部运行中 Shell 为 `Stopped` + `notified = true`。
   - 重启初始化 `PtyShellManager::open(state_dir.join("shell-jobs"))` 时扫描已有回执：上一 `boot_id` 遗留的 `running` 条目标记为 `stopped` + `manually_stopped = true` + `notified = true`；已完成且 `notified = true` 的条目标记保持不变、绝不重发；若极端崩溃窗口残留 `completed` 且 `notified = false` 的旧回执，服务端永久 `dedupe_key` 仍拦截任何重复唤醒。
   - `BackgroundShellMonitor` 若在轮询时发现原 `shell_id` 在重启后的云电脑上返回 `404` 或 `status == "stopped"`，则将 `run_items` 置为 `cancelled`（`reason: "computer_restarted_or_stopped"`）并清零 `background_work_pending`，不唤醒机器人。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `crates/botseat-core/src/sandbox.rs`：新增 `SandboxAwaitShellRequest`、`SandboxAwaitShellResponse`、`SandboxShellCompletion` 及 Quiet Revival 提示词渲染纯函数；扩展 `SandboxExecRequest`（可选 `channel_id`、`title`）。
- `crates/botseat-core/src/tool_contracts.rs`：将 `AwaitShell` 加入 `IMPLEMENTED_BUILTIN_TOOLS`（Tier 3，明确不入 `TIER1_CORE_DIRECT_TOOLS`、不入 `READ_ONLY_SAFE_TOOLS`）。
- `crates/botseat-computer/src/runtime/pty_shells.rs`：增强 `PtyShellManager`（`open(dir)` 持久化回执、`background` 提升标志、`active_awaiters` 守卫、`regex` 多行 `pattern` 匹配、`bot_id` 归属校验、`pending_revivals()`、`mark_notified()`、重启脏态清理）。
- `crates/botseat-computer/src/routes/mod.rs` & `main.rs`：新增 `/v1/sandbox/await-shell`、`/v1/sandbox/shell-completions`、`/v1/sandbox/shell-completions/ack`，启动推送转发任务。
- `crates/botseat-worker/src/sandbox/*`：扩展 `SandboxExecutionDriver` trait 并在 `DockerComputerDriver` 及 BYO 驱动实现对应方法；动态超时覆盖 `block_until_ms + 30s`。
- `crates/botseat-worker/src/agent_loop/loop_runner.rs` & `spec005/internal_tool_bridge.rs`：在 `DynamicToolCatalog::with_defaults()` 注册 Tier 3 `sandbox` 命名空间（`AwaitShell`）；`render_dynamic_tool_catalog` 在 `has_sandbox_tools` 时输出 `sandbox` 命名空间；`loop_runner.rs` 实现 `AwaitShell` 执行与 `Shell` / `AwaitShell` 的 PG17 `run_items` 状态维护。
- `crates/botseat-worker/src/spec005/background_shells.rs`：共享 PG17 幂等完成落库与入队函数 + `BackgroundShellMonitor`（支持按 `computers` 表动态构建远程/专属驱动轮询并 Ack）。
- `crates/botseat-server/src/version.rs`、`computer_client.rs`、`stop/*`：升级 `post_internal_shell_completions` 永久幂等与原 run 取消/运行中延迟守卫；升级 `ComputerClient` 支持独立 token/epoch 与 `/stop-runs`；全停止路径联动清理后台 Shell。

### 3.2 数据结构

覆盖需求：1、2、3、4

#### 3.2.1 `SandboxAwaitShellRequest` / `SandboxAwaitShellResponse`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `botId` | `String` | 是 | 调用方机器人 ID | 必须与创建该 Shell 的 `bot_id` 一致 |
| `shellId` | `String` | 是 | 后台 Shell ID | 非空 |
| `blockUntilMs` | `Option<u64>` | 否 | 最大阻塞等待毫秒数 | 默认 `30000`，范围 `0..=780000` |
| `pattern` | `Option<String>` | 否 | RE2/Rust 多行正则 | 编译失败返回 `400 invalid_pattern` |
| `status`（响应） | `String` | 是 | `running` / `completed` / `failed` / `stopped` | 终态时原子标记 `notified = true` |
| `exitCode`（响应） | `Option<i32>` | 否 | 退出码 | 运行中为 `null` |
| `output`（响应） | `String` | 是 | 捕获的 stdout/stderr | 内存上限 2 MiB |
| `elapsedMs` / `waitedMs`（响应） | `u64` | 是 | 总耗时 / 本次等待耗时 | 毫秒 |
| `patternMatched` / `regexMatch`（响应） | `Option<bool>` / `Option<String>` | 否 | 正则是否命中及命中文本 | 命中文本截断 ≤ 1000 字符 |

#### 3.2.2 `ShellJobReceipt`（`state_dir/shell-jobs/<shell_id>.json`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `shellId` | `String` | 是 | Shell 唯一标识 | 仅允许安全文件名字符 |
| `botId` | `String` | 是 | 所属机器人 ID | 归属校验 |
| `runId` / `channelId` | `Option<String>` | 否 | 发起回合与频道 ID | 用于回写 `run_items` 与唤醒目标频道 |
| `command` / `title` | `String` / `Option<String>` | 是/否 | 命令文本与摘要标题 | 截断 ≤ 4000 字符 |
| `bootId` | `String` | 是 | 创建时的电脑进程启动 ID | 重启识别残留 `running` 条目 |
| `state` | `String` | 是 | `running` / `completed` / `failed` / `stopped` | — |
| `background` | `bool` | 是 | 是否已提升至后台 | 仅 `true` 才允许 Quiet Revival |
| `notified` | `bool` | 是 | 是否已被 `AwaitShell` 消费或已确认唤醒 | 持久化防重启重复唤醒 |
| `manuallyStopped` | `bool` | 是 | 是否因停止/重启中止 | `true` 时永不唤醒 |

### 3.3 接口契约

覆盖需求：1、2、3、4

#### 3.3.1 `POST /v1/sandbox/await-shell`（`botseat-computer :8790`）

- 鉴权：复用 `control_plane_gate_middleware`（Bearer Token + `X-BotSeat-Control-Epoch` + `active` 生命周期）。
- 请求体：`SandboxAwaitShellRequest`。
- 响应体：`200 OK` + `SandboxAwaitShellResponse`；`400 invalid_pattern`（非法正则）；`404 shell_not_found`（不存在或 `botId` 不匹配）。

#### 3.3.2 `GET /v1/sandbox/shell-completions` & `POST /v1/sandbox/shell-completions/ack`（`botseat-computer :8790`）

- `GET /v1/sandbox/shell-completions?botId=<可选>`：返回当前所有 `background == true && !manually_stopped && !notified && active_awaiters == 0 && state != Running` 的 `SandboxShellCompletion` 列表。
- `POST /v1/sandbox/shell-completions/ack`：请求体 `{ "shellIds": ["sh-..."] }`，将对应回执持久化为 `notified = true`，返回 `{ "acked": N }`。

#### 3.3.3 `POST /api/internal/shell-completions`（`botseat-server`）

- 鉴权：`BOTSEAT_CONTROL_TOKEN` + 可选 `x-botseat-computer-id` / `x-botseat-control-epoch` 校验。
- 行为：
  - 若 `run_id` 对应 `runs.status == 'running'`：返回 `202 Accepted` `{ "ok": true, "deferred": true }`，不提前消费，让推送/轮询在原回合结束后投递。
  - 若 `run_id` 对应 `runs.status == 'cancelled'` 或 `run_items` 已标 `revivalSuppressed`/`awaited`：更新清理状态，返回 `200 OK` `{ "ok": true, "ignored": true }`。
  - 否则在 `pg_advisory_xact_lock` 下校验永久 `dedupe_key = "shell-completion:{bot_id}:{shell_id}"`：若已存在返回 `200 OK` `{ "ok": true, "duplicate": true }`；否则原子入队 `bot_wake(kind="shell_completion")` 并返回 `200 OK` `{ "ok": true, "enqueued": true }`。

## 4. 数据与状态模型

### 4.1 数据关系

- `runs.target_computer_id` 关联 `computers.id`，在 `DaemonBotRunExecutor::execute_bot_turn` 解析出云电脑后回写，确保后续停止与监控均能唯一定位目标电脑。
- `run_items`（`kind = 'command'`）以 `payload->>'shellId'` 关联云电脑上的后台 Shell；终态由 `AwaitShell`、服务端回调、Worker 轮询或停止围栏任意一方收敛，且始终保持 `runs.background_work_pending` 与剩余 `running` 后台项一致。
- `job_queue`（`queue_name = 'bot_wake'`）以 `dedupe_key = 'shell-completion:{bot_id}:{shell_id}'` 作为永久幂等凭证，跨完成/取消/失败所有状态唯一。

### 4.2 状态流转

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `InlineRunning` | 前台执行中（`background = false`） | `run_command` 启动子进程 | 内联完成（直接返回，永不唤醒）或超时提升为 `BackgroundRunning` |
| `BackgroundRunning` | 后台运行中（`background = true, notified = false`） | 超过 `inline_timeout` 或 `timeoutMs = 0` | 子进程退出进入 `BackgroundFinished`；或停止/重启进入 `Stopped` |
| `BackgroundFinished` | 后台已结束待交付（`state = completed/failed, notified = false`） | 进程退出且 `active_awaiters == 0` | `AwaitShell` 消费或 Quiet Revival 确认（Ack）后进入 `Consumed` |
| `Consumed` | 结果已交付（`notified = true`） | `AwaitShell` 返回终态或 `mark_notified` | 超过 24h / 256 条后裁剪 |
| `Stopped` | 被用户停止或重启中止（`manually_stopped = true, notified = true`） | 收到 stop/stop-runs 或电脑关闭/重启恢复 | 永不触发 Quiet Revival，到期裁剪 |

## 5. 错误处理

### 5.1 错误类型

- `invalid_tool_args` / `invalid_pattern`：缺少必填参数、`block_until_ms > 780000`、省略 `shell_id` 且 `block_until_ms == 0`、非法正则。
- `shell_not_found`：未知 `shell_id` 或跨机器人越权查询。
- `stale_control_epoch` / `unauthorized`：过期控制纪元或错误电脑 Token。
- `await_shell_not_supported`：不支持后台 Shell 的驱动（如 `NoneDriver`、`LocalVmDriver`）或未支持的 `machineId`。

### 5.2 处理策略

1. 输入验证错误：在 Worker 或 Computer 边界立刻返回清晰 `400` / `CoreError::validation`，不阻塞等待。
2. 瞬时网络/服务中断：推送通道保留 `notified = false` 退避重试，轮询通道在下一周期重连；一旦送达，服务端永久幂等拦截重复。
3. 电脑重启或进程失联：重启恢复与轮询对账共同将孤儿 Shell 收敛为 `stopped` / `cancelled`，清零 `background_work_pending` 且绝不产生虚假唤醒。

## 6. 测试与验收策略

1. **单元测试与控制面测试（`botseat-core`、`botseat-computer`）**：
   - 快命令内联完成零误唤醒；超时后台完成精确一次发射；`AwaitShell` 消费终态抑制唤醒；`AwaitShell` 中途超时不抑制后续完成唤醒；`pattern` 多行正则命中与非法正则拒收；`bot_id` 隔离；停止/按 `runIds` 停止零唤醒；重启持久化回执零重复唤醒。
2. **PG17 集成测试（`scripts/test-db.sh`）**：
   - `botseat-server`：路由 Parity 测试（含 `AwaitShell`）；`/api/internal/shell-completions` 永久幂等、运行中延迟、原 run 取消忽略；`cancel_run` / `stop_channel_branch` / `stop_bot` 携带独立电脑 Token 调用 `/stop-runs` 与 `/stop`。
   - `botseat-worker`：端到端 PG17 测试覆盖 (1) 真实 `botseat-computer` + `DaemonBotRunExecutor` + `AwaitShell` 路径；(2) 未等待后台完成通过推送与通过远程/专属电脑 `BackgroundShellMonitor` 轮询精确唤醒一次；(3) 停止/分支停止及电脑重启后零重复唤醒；(4) `spec004_2_prefix_and_parity` 验证 `tools_sha` / `system_sha` / `prompt_cache_key` 跨普通轮与 `background_revival` 轮 100% 字节恒定。
3. **真实对话 + 真实模型实机验收**：
   - 启动隔离的实机链路（真实模型提供商 + 真实 `botseat-computer` + 真实 `botseat-daemon`），在真实聊天会话中让机器人执行超过超时的命令，实测并记录：(a) `AwaitShell` 等待并返回结果；(b) 不调用 `AwaitShell` 结束回合后机器人被自动唤醒一次并回报结果；(c) 停止/分支停止与重启 `botseat-computer` 均无重复唤醒。
