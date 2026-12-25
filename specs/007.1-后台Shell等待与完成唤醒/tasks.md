# 任务清单 - 后台 Shell 等待与完成唤醒（人话版）

状态：Done

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每完成一个任务立刻回写状态。

---

## 阶段 1：契约定义与云电脑 `PtyShellManager` / HTTP 控制面补齐

- [x] 1.1 扩展 `botseat-core` 契约、Tier 3 工具登记与唤醒提示词纯函数
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 补齐 `SandboxAwaitShellRequest/Response`、`SandboxShellCompletion`、`ShellExecRequest` 扩展字段，将 `AwaitShell` 登记为 Tier 3 工具，并编写与 `OutcomeGo` 一致的唤醒提示词渲染函数。
  - 做完你能看到什么：`botseat-core` 提供完整强类型契约与单一真源登记，顶层 Tier 1 工具清单保持不变。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §3.1、§3.2
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - 主要改哪里：
    - `crates/botseat-core/src/sandbox.rs`
    - `crates/botseat-core/src/tool_contracts.rs`
  - 这一步先不做什么：不改数据库表结构，不改写顶层 Tier 1 工具列表。
  - 怎么算完成：
    1. `IMPLEMENTED_BUILTIN_TOOLS` 包含 `AwaitShell` 且不在 `TIER1_CORE_DIRECT_TOOLS` 或 `READ_ONLY_SAFE_TOOLS` 中。
    2. `botseat-core` 单测全绿。
  - 怎么验证：
    - `cargo test -p botseat-core`（166 passed）
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、需求 2 / 验收 2.2–2.3
  - 对应设计：`design.md` §3.1、§3.2

- [x] 1.2 完善 `botseat-computer` 的 `PtyShellManager`、持久化回执、HTTP 接口与推送转发
  - 状态：DONE
  - 这一步到底做什么：修复快命令误唤醒、lost-wakeup 与 `inline_timeout == 0` 竞争，加入 `active_awaiters` 守卫、`regex` 多行 CRLF 匹配、`bot_id` 归属隔离、持久化回执与重启清理，并在 `8790` 路由暴露 `/v1/sandbox/await-shell`、`/v1/sandbox/shell-completions`、`/v1/sandbox/shell-completions/ack` 及 `BOTSEAT_WORKER_INTERNAL_URL` 推送转发任务。
  - 做完你能看到什么：`botseat-computer` 能可靠执行 `AwaitShell`、在重启后不重发旧唤醒、并同时支持主动推送与拉取确认。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3
    - `design.md` §2.3、§3.2、§3.3、§4.2
  - 主要改哪里：
    - `crates/botseat-computer/src/runtime/pty_shells.rs`
    - `crates/botseat-computer/src/routes/mod.rs`
    - `crates/botseat-computer/src/main.rs`
    - `crates/botseat-computer/tests/control_plane_e2e.rs`
  - 这一步先不做什么：不触碰远端 `10.255.0.45` 正在运行的调试容器。
  - 怎么算完成：
    1. `POST /v1/sandbox/await-shell`、`GET /v1/sandbox/shell-completions`、`POST /v1/sandbox/shell-completions/ack` 均可正常响应并过鉴权/纪元检查。
    2. 重启加载旧回执不会重复触发唤醒；快命令内联结束不触发唤醒；`AwaitShell` 消费终态后不触发唤醒；停止后不触发唤醒。
  - 怎么验证：
    - `cargo test -p botseat-computer`（27 unit + 4 control_plane_e2e + 5 tunnel_e2e passed）
  - 对应需求：`requirements.md` 需求 1 / 验收 1.3、需求 2 / 验收 2.1/2.4、需求 3 / 验收 3.2/3.4
  - 对应设计：`design.md` §2.3.1–2.3.3、§3.2.2、§3.3.1–3.3.2、§4.2

---

## 阶段 2：Server 幂等唤醒、全路径停止清理与远程/专属电脑鉴权

- [x] 2.1 升级 `botseat-server` 唤醒回调幂等、停止围栏与每台电脑独立凭证
  - 状态：DONE
  - 这一步到底做什么：升级 `/api/internal/shell-completions` 为事务级 Advisory Lock + 永久 `dedupe_key` 幂等（支持原 run 运行中延迟、已取消忽略、已等待忽略），并升级 `ComputerClient` 与全部停止接口（`cancel_run`、`stop_channel_branch`、`stop_channel_round`、`stop_bot`、`stop_subagents_recursive`）支持独立 `control_token_enc` / `control_epoch` 与按 `runIds` 精准停止后台 Shell。
  - 做完你能看到什么：任意重复回调都不会触发第二次唤醒；停止、分支停止、群全停或子代理停止都能彻底清理远程/专属电脑上的后台 Shell 并抑制唤醒。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4
    - `design.md` §2.3.2–2.3.3、§3.3.3
  - 主要改哪里：
    - `crates/botseat-server/src/version.rs`
    - `crates/botseat-server/src/computer_client.rs`
    - `crates/botseat-server/src/stop/mod.rs`
    - `crates/botseat-server/src/stop/run_cancel.rs`
    - `crates/botseat-server/src/stop/branch_stop.rs`
    - `crates/botseat-server/src/stop/round_stop.rs`
  - 这一步先不做什么：不新增任何 DB 表或 SQL 迁移。
  - 怎么算完成：
    1. 重复调用 `/api/internal/shell-completions` 仅入队 1 条 `bot-wake(kind="shell_completion")` 任务。
    2. `cancel_run` / `stop_channel_branch` / `stop_channel_round` / `stop_bot` / `stop_subagents_recursive` 均能清理 `run_items`、取消待执行唤醒任务并按目标电脑独立凭证停止后台 Shell。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test stop_integration`（2 passed）
    - `bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling`（5 passed）
  - 对应需求：`requirements.md` 需求 2 / 验收 2.5、需求 3 / 验收 3.1/3.3、需求 4 / 验收 4.3
  - 对应设计：`design.md` §2.3.2–2.3.3、§3.3.3

---

## 阶段 3：Worker 驱动路由、`AwaitShell` 执行、远程轮询监控与 Quiet Revival 回合

- [x] 3.1 扩展 `SandboxExecutionDriver`、各驱动实现及 `NativeAgentLoop` Tier 3 `AwaitShell` 路由
  - 状态：DONE
  - 这一步到底做什么：在 `SandboxExecutionDriver` trait 增加 `await_shell` / `poll_shell_completions` / `ack_shell_completions` / `stop_background_shells` 并在 `DockerComputerDriver` 及 4 个 BYO 驱动实现；在 `DynamicToolCatalog` 注册 Tier 3 `sandbox` 命名空间（`AwaitShell`）；在 `loop_runner.rs` 实现 `AwaitShell` 路由（含休眠、取消响应、参数校验、终态回写 `run_items`）及 `Shell` 转后台记账；在 `internal_tool_bridge.rs` 渲染 `sandbox` 动态目录索引。
  - 做完你能看到什么：带沙箱的机器人可通过 `FindTools("sandbox")` + `CallTool("sandbox", "AwaitShell", ...)` 等待后台命令，且顶层 `tools` 与无沙箱场景零漂移。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 4
    - `design.md` §2.3.1、§3.1
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - 主要改哪里：
    - `crates/botseat-worker/src/sandbox/mod.rs`
    - `crates/botseat-worker/src/sandbox/docker.rs`
    - `crates/botseat-worker/src/sandbox/{e2b,daytona,wuying,boat}.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
  - 这一步先不做什么：不把 `AwaitShell` 提升到 Tier 1。
  - 怎么算完成：
    1. `DockerComputerDriver::await_shell` 动态设置 HTTP 超时为 `block_until_ms + 30s`。
    2. `loop_runner.rs` 端到端路由 `AwaitShell` 并在终态后更新 `run_items` 与 `runs.background_work_pending`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec007_1_background_shells --test spec007_sandbox_and_loop`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.5、需求 4 / 验收 4.4
  - 对应设计：`design.md` §2.3.1、§3.1

- [x] 3.2 打通 `BackgroundShellMonitor`、唤醒队列消费、`replacePrompt` 与 `botseat-daemon` 挂载
  - 状态：DONE
  - 这一步到底做什么：新增 `BackgroundShellMonitor` 轮询所有远程/专属/默认电脑的活跃后台 Shell 并用同一 PG17 幂等事务入队唤醒；在 `DaemonBotRunExecutor` 与 `AgentTurnJobHandler` 落库 `runs.target_computer_id` 并透传 `channel_id`/`computer_id`；支持 `background_revival` 的 `replacePrompt` 与 `has_routine_origin`；在 `BotWakeMultiplexHandler` 与 `BotWakeQueueHandler` 路由执行 `shell_completion`（含执行前二次检查 `awaited`/`revivalSuppressed`）；在 `botseat-daemon/src/main.rs` 挂载监控任务。
  - 做完你能看到什么：无论是默认容器还是无法反连的远程/专属电脑，未等待的后台命令结束后都会精确一次唤醒对应机器人并回复结果。
  - 先依赖什么：2.1、3.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4
    - `design.md` §2.1、§2.3.2–2.3.3、§4.1
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/background_shells.rs`（新增）
    - `crates/botseat-worker/src/spec005/mod.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/spec005/relay.rs`
    - `crates/botseat-worker/src/turn_worker.rs`
    - `crates/botseat-daemon/src/main.rs`
  - 这一步先不做什么：不修改前端代码。
  - 怎么算完成：
    1. `BackgroundShellMonitor` 可按 `computers` 表动态实例化远程/专属电脑驱动轮询完成事件并 Ack，且处理重启失联 Shell 时零误唤醒。
    2. `BotWakeQueueHandler` 在 `sourceRunId` 已取消或 `awaited`/`revivalSuppressed` 时直接跳过，正常完成时在原频道执行 `background_revival` 回合。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity --test spec007_1_background_shells`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1–2.5、需求 3 / 验收 3.3–3.4、需求 4 / 验收 4.1–4.2
  - 对应设计：`design.md` §2.3.2–2.3.3、§4.1

---

## 阶段 4：PG17 回归测试、端到端验收、独立复核与文档收口

- [x] 4.1 补齐自动化回归测试并跑通全部工程门禁
  - 状态：DONE
  - 这一步到底做什么：新增专项 PG17 集成测试与双真实进程黑盒 E2E 测试覆盖 `AwaitShell` 路径、未等待 Quiet Revival（推送+远程/专属轮询）、去重、停止/分支停止、重启零重复唤醒、Parity 与跨唤醒轮前缀缓存稳定性，并跑通 `fmt` / `clippy` / `deny` / 全部相关测试。
  - 做完你能看到什么：所有自动化测试与工程门禁全部通过。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §6
  - 主要改哪里：
    - `crates/botseat-worker/tests/spec007_1_background_shells.rs`（新增）
    - `tests/blackbox/spec007_1_background_shells_e2e.rs`（新增）
    - `crates/botseat-daemon/Cargo.toml`
    - `crates/botseat-server/tests/spec004_2_tools_and_scheduling.rs`
    - `crates/botseat-server/tests/stop_integration.rs`
    - `crates/botseat-worker/tests/spec004_2_prefix_and_parity.rs`
  - 这一步先不做什么：不触碰本地 `.env` 开发库。
  - 怎么算完成：
    1. `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 全绿。
    2. 全部临时 PG17 测试与双进程 E2E 测试通过。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
    - `bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling --test stop_integration`
    - `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity --test spec007_1_background_shells --test spec007_sandbox_and_loop`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec007_1_background_shells_e2e`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1–5.2
  - 对应设计：`design.md` §6

- [x] 4.2 双真实进程端到端验收并留存验收记录（含未验证项如实披露）
  - 状态：DONE
  - 这一步到底做什么：以实编译的真实 `botseat-daemon --role=all` + 真实 `botseat-computer` 进程 + 临时 PG17 容器完整验收路径 (a) `AwaitShell`、路径 (b) Quiet Revival、分支停止、Bot 停止与真实 `SIGTERM` 重启 `botseat-computer`，并如实记录未在真实外网大模型下人工手测的边界与复测步骤。
  - 做完你能看到什么：输出带日期中文验收文档 `specs/007.1-后台Shell等待与完成唤醒/docs/20261225-实机验收记录.md`。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 5 / 验收 5.3
    - `design.md` §6
  - 主要改哪里：
    - `specs/007.1-后台Shell等待与完成唤醒/docs/20261225-实机验收记录.md`（新增）
  - 这一步先不做什么：不伪造真实外网模型通过结果。
  - 怎么算完成：
    1. 两条主路径 (a)/(b) 与停止/分支停止/重启防重路径全部通过真实双进程测试并留存日志与未验证项说明。
  - 怎么验证：
    - 查看 `specs/007.1-后台Shell等待与完成唤醒/docs/20261225-实机验收记录.md`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.3
  - 对应设计：`design.md` §6

- [x] 4.3 委派独立 Agent 复核闭环、更新 `FP-049` 并提交代码
  - 状态：DONE
  - 这一步到底做什么：委派独立 Agent 完成 2 轮复核（首轮发现 5 项 MAJOR + 5 项 MINOR，全部 5 项 MAJOR 与 4 项 MINOR 整改完毕后次轮 APPROVED），输出复核记录，更新 `feature-parity-matrix.md` 中 `FP-049` 状态，同步任务清单并按中文规范提交代码。
  - 做完你能看到什么：独立复核闭环通过、`FP-049` 准确更新、规范中文提交落地。
  - 先依赖什么：4.2
  - 开始前先看：
    - `AGENTS.md`
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 主要改哪里：
    - `specs/007.1-后台Shell等待与完成唤醒/docs/20261225-独立复核记录.md`（新增）
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
    - `specs/007.1-后台Shell等待与完成唤醒/tasks.md`
  - 这一步先不做什么：不推送远端，不修改无关功能。
  - 怎么算完成：
    1. 独立复核 0 BLOCKER / 0 MAJOR，终审 APPROVED，最终回归测试全绿。
    2. `FP-049` 更新完毕，全部改动按中文规范提交。
  - 怎么验证：
    - `git log -n 5 --oneline`
  - 对应需求：`requirements.md` 需求 5
  - 对应设计：`design.md` §6
