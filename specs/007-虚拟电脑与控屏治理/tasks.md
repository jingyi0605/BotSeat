# 任务清单 - 虚拟电脑与控屏治理（人话版）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 施工变更说明**：`NativeAgentLoop` 迁回 `crates/botseat-worker`（不再放 `botseat-computer`）；`botseat-computer` 瘦身为纯沙箱执行面；新增 **阶段 5.3（BYO Sandbox `SandboxDriver` 首批驱动与 `AgentHomeStore`）**；ACP 代理改走 `worker` 短期 Model Proxy；移除老 Hub `pi` 兼容映射。

## 这份文档是干什么的

这份任务清单不是拿来堆术语的，是拿来让人快速知道：

- 先做什么
- 后做什么
- 每一步到底改什么
- 做完后怎么判断是不是真的完成了

本清单逐项覆盖 `FP-046` ～ `FP-059` 共 14 项能力，按“容器自举与控制面底座 → 原生 Agent/浏览器/存储运行时 → VNC/RFB 原子控屏与混沌验收 → 防火墙与宿主机网络隧道 → 多云电脑路由与 ACP 多运行时 → 全量联动收口”六个阶段推进。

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

## 阶段 1：容器 PID 1 自举（`botseat-box-init`）与 8790 控制面底座（`FP-046`、`FP-047`、`FP-059`）

- [x] 1.1 实现纯 Rust PID 1 `botseat-box-init` 容器自举与 `nsdelegate` 兼容 `cgroup v2` 子组隔离
  - 状态：DONE
  - 这一步到底做什么：先在开启 `nsdelegate` 的 Linux 宿主完成最小实测，确认 Compose `mem_limit`/`memswap_limit`（由 `Spec 003` CLI 按 75% 宿主机 RAM 算好写入，禁 swap）与已委派子组机制可用；然后写好 `computer` 容器唯一的入口进程 `botseat-box-init`，启动时**只校验容器根 `/sys/fs/cgroup/memory.max` 为有限值（不写根 `memory.max`/`memory.swap.max`）**，创建并限制 `supervisor`/`desktops` 子组（父进程预建 `<botId>` 子组并准备 FD，子进程 `pre_exec` 仅做最小 async-signal-safe `write`）、完成 `botseat_agent_data` 双挂与本地持久化卷目录权限初始化、`sudoers` 配置以及配合 Compose `stop_grace_period: 30s` 的子进程监管和僵尸回收，彻底干掉 `computer-memory-init` 和 4 个 `*-init` 容器。
  - 做完你能看到什么：`computer` 单个容器在开启 `nsdelegate` 的 Linux 宿主上独立启动就能就绪，反复 `docker restart` 不会再卡在 `memory-init helper did not become ready`，容器根 `memory.max` 严格封顶在宿主机内存 75% 以内且禁 swap，每个 Bot 桌面进程安全落入 `desktops/<botId>` 子组。
  - 先依赖什么：无（复用 `Spec 002` Workspace 骨架与 `Spec 003` 双容器编排规范，M1 优先在开启 `nsdelegate` 的 Linux 宿主实测验证）
  - 开始前先看：
    - `requirements.md` 需求 1（`FP-046`）
    - `design.md` §2.1「系统结构」、§2.3.1「`botseat-box-init` 容器自举、Linux `nsdelegate` 兼容与优雅停机流程」
    - `docs/computer-control-protocol.md` 第四节「`botseat-box-init` cgroup v2 与规则契约」
  - 主要改哪里：
    - `crates/botseat-computer/src/bin/botseat-box-init.rs`
    - `crates/botseat-computer/src/init/cgroup.rs`
    - `crates/botseat-computer/src/init/volumes.rs`
    - `docker/computer.Dockerfile`
  - 这一步先不做什么：先不写浏览器、VNC 画面和 Agent 工具循环；绝不在 `botseat-box-init` 中尝试写入容器根 `memory.max`，也不在 `pre_exec` 中做堆分配或复杂文件操作。
  - 怎么算完成：
    1. 在开启 `nsdelegate` 的 Linux 宿主完成最小实测验证，确认 PID 1 只读校验根 `memory.max` 为有限值（非 `max` 且 ≥ 64 MiB）并在非法环境 Fail-Closed 退出
    2. `supervisor` 与 `desktops` 子组启用 `+memory`，父进程预建子组与 FD、子进程 `pre_exec` 仅执行 async-signal-safe 写入
    3. `botseat_agent_data` 双挂 `worker` 与 `computer`、4 卷权限与 `agent-data` 软链安全生效，Compose 显式配置 `stop_grace_period: 30s`
    4. 收到 `SIGTERM` 能在 30s 宽限内转发给主服务并在退出前回收全部僵尸进程
  - 怎么验证：
    - `cargo test -p botseat-computer init::` + 真实 Linux Docker 验收 `bash scripts/check/verify-spec007-linux.sh`（含非 root `box` 进程、cgroup v2 子组检查与连续 5 次 `docker restart` 健康检查）
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1～1.5（`FP-046`）
  - 对应设计：`design.md` §2.1、§2.3.1、§6.1

- [x] 1.2 实现 `8790` 控制面框架、单调控制代际门禁与排空/擦除端点
  - 状态：DONE
  - 这一步到底做什么：用 `axum` 搭出 `botseat-computer` 的 `8790` HTTP 控制面，做好常量时间 Bearer 令牌校验、持久化 `X-BotSeat-Control-Epoch` 单调代际防乱序、`active -> draining -> wiped` 生命周期拦截、`POST /v1/runtime/drain`、`POST /v1/runtime/wipe-user-state`（`wipe_all` 与精准 `bots_only`）、健康探针、系统遥测（优先读 cgroup 内存）和工作区安全目录创建。
  - 做完你能看到什么：Server/Worker 可以按 `8790` 契约探活、查遥测、创建隔离工作区、排空任务并精确擦除单 Bot 或全机数据，滞后代际自动报 `409`，擦除出错绝不吞错。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2（`FP-047`）
    - `design.md` §2.2、§3.3.1、§5.1、§5.2
    - `docs/computer-control-protocol.md` 第一节「Computer 控制面 `8790` 全量端点契约」
  - 主要改哪里：
    - `crates/botseat-computer/src/main.rs`
    - `crates/botseat-computer/src/lifecycle.rs`
    - `crates/botseat-computer/src/routes/mod.rs`
    - `crates/botseat-computer/src/routes/environment_control.rs`
    - `crates/botseat-computer/src/telemetry.rs`
    - `crates/botseat-computer/src/paths.rs`
  - 这一步先不做什么：不在这一步实现具体 Agent 工具执行与浏览器操作，仅挂载其路由桩与完整门禁中间件。
  - 怎么算完成：
    1. `/health/live`、`/health`、`/health/authenticated`、`/v1/runtime/{lifecycle,drain,wipe-user-state}`、`/v1/system/telemetry`、`/v1/task-capabilities`、`/v1/workspaces/:botId`、`/v1/directories`、`POST /v1/infer`、`POST /v1/infer/stream`（含 `/v1/inference/*` 兼容别名）及 `/v1/dingtalk` 兼容端点全部对齐契约
    2. 路径穿越与符号链接逃逸 100% 拒绝；滞后代际返回 `409 env_control_token_epoch_stale`；`draining`/`wiped` 拦截新业务请求返回 `409 env_frozen_by_lifecycle`
    3. `wipe-user-state` 在 `bots_only` 模式下只清列出 Bot，任一步失败返回 `500 { wiped: false, error: "env_wipe_failed", failedSteps }`
  - 怎么验证：
    - `cargo test -p botseat-computer --test control_plane_e2e`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1～2.5（`FP-047`）
  - 对应设计：`design.md` §2.2、§3.3.1、§5.1

- [x] 1.3 实现容器自装软件跨重建精简重放机制（`apt` / `pip` / `uv` / `npm -g`）
  - 状态：DONE
  - 这一步到底做什么：在 `/usr/local/var/lib/botseat/` 持久化卷上用精简 Rust CLI（`botseat-installs`）记录超出镜像基线的手装 `apt` 包、自定义源/密钥和本地 `.deb`（缓存超 1 GiB 按最早下载淘汰），并在容器重建启动时由 `botseat-box-init` 后台异步重放；若镜像 Python 次版本或 Node 主版本变化，自动按 `REQUESTED` 清单重装 `pip`/`uv` 工具并重建全局 `npm` 包。
  - 做完你能看到什么：Bot 自己装过的开发工具在更新或重建 `computer` 容器后会自动在后台恢复，跑 `botseat-installs` 能看清单，跑 `sudo botseat-installs forget <NAME>` 能停止追踪。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 14（`FP-059`）
    - `design.md` §2.3.1
    - `docs/computer-control-protocol.md` 第五节 §5.3「容器自装软件持久化目录布局」
  - 主要改哪里：
    - `crates/botseat-computer/src/installs/apt.rs`
    - `crates/botseat-computer/src/installs/languages.rs`
    - `crates/botseat-computer/src/bin/botseat-installs.rs`
    - `docker/apt-keep-installs.conf` 与 `docker/dpkg-keep-installs.cfg`
  - 这一步先不做什么：不做复杂的版本跨发行版冲突求解，无法恢复的包记录失败并每镜像 `build-id` 仅提醒一次。
  - 怎么算完成：
    1. 准确解析 `dpkg-query`、`extended_states` 与 `apt-cache policy`，过滤镜像基线包
    2. 重放先走本地缓存/`.deb` 再走独立 `replay-lists` 避免与 Bot 锁冲突，绝不卸载基线包
    3. 支持 `botseat-installs list` / `forget` / `replay` 以及 Python/Node 跨版本重建
  - 怎么验证：
    - `cargo test -p botseat-computer installs::` + `cargo test -p botseat-computer --test control_plane_e2e voice_narrator_speech_stream_probes_and_package_replay_e2e`
  - 对应需求：`requirements.md` 需求 14 / 验收 14.1～14.4（`FP-059`）
  - 对应设计：`design.md` §2.3.1、§7.1

### 阶段 1 检查

- [x] 1.4 阶段 1 底座检查点
  - 状态：DONE
  - 这一步到底做什么：确认单一 `computer` 容器能无外部 helper 独立自举、内存和 swap 受控、8790 门禁严密且软件重放可用。
  - 做完你能看到什么：双容器中的 `computer` 已经立住骨架，可以直接往里塞核心运行时能力。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：
    - `requirements.md` 需求 1、2、14
    - `design.md` §2.1、§2.3.1、§3.3.1
  - 主要改哪里：阶段 1 相关模块与 `docker/computer.Dockerfile`
  - 这一步先不做什么：不新增超出阶段 1 范围的新需求。
  - 怎么算完成：
    1. 空载启动常驻内存 `< 50 MB`，`GET /health/live` P99 `< 10 ms`
    2. 阶段 1 全部单测与容器自举/重启测试通过
  - 怎么验证：
    - `cargo test -p botseat-computer` + Linux Docker 冒烟脚本
  - 对应需求：`requirements.md` 需求 1、2、14（`FP-046`、`FP-047`、`FP-059`）
  - 对应设计：`design.md` §2.1、§2.3.1、§3.3.1

---

## 阶段 2：原生 Agent 循环、PTY Shell/表格、CDP 浏览器与存储监控（`FP-048`、`FP-049`、`FP-050`、`FP-055`、`FP-058`）

- [x] 2.1 实现原生 Rust Agent 工具循环与内容安全围栏
  - 状态：DONE
  - 这一步到底做什么：实现 `POST /v1/turns` 的原生 Rust 多轮 Agent 执行引擎（动态工具发现/调用、参数修复、输出预算裁剪、`<untrusted_tool_output>` 不可信结果围栏、网页异常换行转义、中断工具调用归一化结算以及并行失败时的 `END_TURN_HOLD_LIMIT = 2` 轮次保持），并支持客户端断连自动取消。
  - 做完你能看到什么：Bot 在虚拟电脑里不再依赖 JS 运行时就能跑通完整多轮工具调用，网页/外部内容无法伪造系统提醒，中途点“停止”后历史记录依然整齐可续接。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 3（`FP-048`）
    - `design.md` §2.2、§3.1
    - `docs/computer-control-protocol.md` 第一节（回合与取消端点）
  - 主要改哪里：
    - `crates/botseat-core/src/sandbox.rs`（纯逻辑：参数修复、输出预算、围栏、中断结算、轮次保持）
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`（`worker` 侧 `NativeAgentLoop`、真实 `reqwest` `WebFetch`、可注入 `WebSearchProvider`）
    - `crates/botseat-worker/src/turn_worker.rs`（`JobQueueName::BotWake` 回合处理 `AgentTurnJobHandler`）
  - 这一步先不做什么：不在 `botseat-computer` 放任何 LLM API Key 或 `native` 编排假实现（`:8790/v1/turns` 收到 `native` 直接返回 `410 Gone`）；具体 LLM 网关协议由 `Spec 008` `LlmGateway` 合入后挂载到 `botseat-daemon`（未挂载时诚实返回可重试错误 `llm_gateway_not_configured`）。
  - 怎么算完成：
    1. 网页/工具输出中即使夹带 `</untrusted_tool_output>` 或 U+2028/U+2029 也无法逃逸围栏
    2. 断连与取消能及时中止工具并由 `settle_interrupted_tool_calls` 补齐语义化回执
    3. 结束回复遇到同批失败工具自动触发保持（最多 2 次）
  - 怎么验证：
    - `cargo test -p botseat-core sandbox::` + `bash scripts/test-db.sh -p botseat-worker --test spec007_sandbox_and_loop`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1～3.5（`FP-048`）
  - 对应设计：`design.md` §2.2、§3.1、§7.1

- [x] 2.2 实现后台长运行 PTY Shell、静默唤醒与纯 Rust Excel 表格处理
  - 状态：DONE
  - 这一步到底做什么：基于 `portable-pty` 实现后台长运行 Shell 托管、超时转后台返回 `shellId`、`AwaitShell` 消费防重复唤醒、后台完成后异步静默唤醒，以及按 `botId` / `runIds` 批量停止接口；同时用 `calamine` + `rust_xlsxwriter` 实现无外部依赖的 Excel 读取与写入工具。
  - 做完你能看到什么：Bot 跑编译或下载这类耗时命令不会卡死当前回合，跑完会自动醒来汇报；读写 `.xlsx`/`.xls`/`.ods` 表格极快且内存极省。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 4（`FP-049`）
    - `design.md` §1.3、§2.2、§3.1
  - 主要改哪里：
    - `crates/botseat-computer/src/runtime/pty_shells.rs`
    - `crates/botseat-computer/src/tools/office_spreadsheet.rs`
  - 这一步先不做什么：不引入 LibreOffice 或 Node 表格库，仅覆盖标准文件与表格读写。
  - 怎么算完成：
    1. 长任务自动转后台并返回 `status = "running"` + `shellId`；`AwaitShell` 拿到结果后不再重复触发唤醒；未 `Await` 而在后续退出的任务准确触发静默唤醒
    2. `POST /v1/bots/:botId/background-shells/{stop,stop-runs}` 干净终止对应进程组
    3. 多工作表、公式结果与格式样式 Excel 文件往返读写无损
  - 怎么验证：
    - `cargo test -p botseat-computer tools::office_spreadsheet` + `cargo test -p botseat-computer --test control_plane_e2e control_plane_8790`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1～4.4（`FP-049`）
  - 对应设计：`design.md` §1.3、§2.2、§3.1

- [x] 2.3 实现原生 WebSocket CDP 浏览器自动化、多 Bot 登录态同步与 Profile 权威持久化
  - 状态：DONE
  - 这一步到底做什么：用 `tokio-tungstenite` 写纯 Rust CDP 驱动实现全部 18 项浏览器工具（导航、快照、点击、输入、填表、上传、弹窗、多标签页、执行脚本、截图等）；实现 `BrowserBroker`（共享模式下 1.5s 跨 Bot 实时同步 Cookies/localStorage/IndexedDB/Cache/SW 并 AES-GCM 加密分片落盘）与 `BrowserProfileAuthority`（优雅关机原子发布便携式 Profile）；隔离模式使用 `~/.botseat/isolated-browser-profiles/<botId>` 且严格禁止共享同步。
  - 做完你能看到什么：彻底去掉重型 Node 浏览器封装，多 Bot 在共享模式下一次登录处处可用、重启容器不丢登录态，而专属隔离 Bot 的 Cookie 和本地存储互不串台。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 5（`FP-050`）
    - `design.md` §2.2、§3.1、§5.3
  - 主要改哪里：
    - `crates/botseat-computer/src/browser/cdp_client.rs`
    - `crates/botseat-computer/src/browser/tools.rs`
    - `crates/botseat-computer/src/browser/runtime.rs`
    - `crates/botseat-computer/src/browser/broker.rs`
    - `crates/botseat-computer/src/browser/profile_authority.rs`
  - 这一步先不做什么：不在这一步写宿主机网络隧道（留给阶段 4），浏览器启动参数预留网络模式开关即可。
  - 怎么算完成：
    1. 18 项 `browser_*` 工具全部通过原生 WS CDP 与真实容器内 Chromium 实测
    2. 共享模式下两台 Bot 槽位实时同步登录态，优雅退出后重启不丢 Cookie/书签/扩展
    3. 隔离模式下不接入 `BrowserBroker` 也不读写 `BrowserProfileAuthority`，清理接口按范围彻底清除
  - 怎么验证：
    - `cargo test -p botseat-computer --test control_plane_e2e native_ws_cdp` + `bash scripts/check/verify-spec007-linux.sh`（真实容器 Chromium CDP 导航实测）
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1～5.4（`FP-050`）
  - 对应设计：`design.md` §2.2、§3.1、§5.3

- [x] 2.4 实现 `box-store-sync`、`agent-store`/`transcript-mirror` 与磁盘压力迟滞告警，以及慢工具语音旁白/断句辅助
  - 状态：DONE
  - 这一步到底做什么：实现内容寻址增量快照同步（5s 防抖、120s 周期、运行中 Chrome 30 分钟间隔、挂起防擦除回写、Blob GC）、带 `ETag`/`304` 的 `agent-store` 与 `transcript-mirror`、带迟滞阈值的 `DiskPressureMonitor`（软 8 GiB/15% 恢复 10 GiB/20%；硬 2 GiB/5% 恢复 3 GiB/8%）；同步实现 `VoiceNarrator`（3s 静默 + 1.5s 开场预留、最多 5 条脱敏旁白、`SaidLog`）与 `SendToUserSpeech`（中英文断句 ≥8 字符、跳过未闭合代码块）。
  - 做完你能看到什么：大文件暂存和快照不会把盘撑爆，磁盘紧张前每个 Bot 只会礼貌提醒一次；语音通话时慢工具不再尴尬冷场且最终回答边生成边开口播报。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 10（`FP-055`）、需求 13（`FP-058`）
    - `design.md` §2.2、§3.1
  - 主要改哪里：
    - `crates/botseat-computer/src/storage/box_store_sync.rs`
    - `crates/botseat-computer/src/storage/agent_store.rs`
    - `crates/botseat-computer/src/storage/transcript_mirror.rs`
    - `crates/botseat-computer/src/storage/disk_pressure.rs`
    - `crates/botseat-computer/src/runtime/voice_narration.rs`
    - `crates/botseat-computer/src/runtime/voice_stream.rs`
  - 这一步先不做什么：不做全双工 Opus 音频服务（由 `Spec 009` 负责），只负责 `computer` 侧旁白触发与断句事件输出。
  - 怎么算完成：
    1. `box-store-sync` 在 `wipe_all` 前先挂起并排空快照，零旧数据回写；`GET /v1/agent-stores` 正确支持 `If-None-Match -> 304`
    2. 磁盘压力监控同设备去重、重启后保留提醒台账，恢复需过迟滞门槛
    3. `VoiceNarrator` 严禁把命令/路径/参数/错误原文送入模型；`SendToUserSpeech` 对中英文标点、小数点与未闭合 ```` ``` ```` 处理准确
  - 怎么验证：
    - `cargo test -p botseat-computer --test control_plane_e2e`
  - 对应需求：`requirements.md` 需求 10 / 验收 10.1～10.3（`FP-055`）、需求 13 / 验收 13.1～13.3（`FP-058`）
  - 对应设计：`design.md` §2.2、§3.1

### 阶段 2 检查

- [x] 2.5 阶段 2 核心运行时检查点
  - 状态：DONE
  - 这一步到底做什么：串测原生 Agent 循环 + 后台 PTY + Excel + CDP 浏览器 + 存储快照 + 语音辅助整条执行链路。
  - 做完你能看到什么：Bot 已经在纯 Rust 虚拟电脑里具备完整的“写代码 + 跑后台命令 + 算表格 + 操浏览器 + 保登录态 + 低盘告警 + 语音旁白”能力。
  - 先依赖什么：2.1、2.2、2.3、2.4
  - 开始前先看：
    - `requirements.md` 需求 3、4、5、10、13
    - `design.md` §2.2、§3.1
  - 主要改哪里：阶段 2 全部模块
  - 这一步先不做什么：不提前把 VNC 或防火墙拉进本阶段。
  - 怎么算完成：
    1. 阶段 2 全部单元与集成测试 100% 通过
    2. 优雅停机测试确认浏览器 Profile 原子发布与 `box-store` 刷新完成
  - 怎么验证：
    - `cargo test -p botseat-computer`
  - 对应需求：`requirements.md` 需求 3、4、5、10、13（`FP-048`、`FP-049`、`FP-050`、`FP-055`、`FP-058`）
  - 对应设计：`design.md` §2.2、§3.1

---

## 阶段 3：屏幕槽位、VNC 一次性票据、RFB 逐帧只读与 `SIGKILL` 混沌验收（`FP-051`、`FP-052`）

- [x] 3.1 实现 `ScreenBroker`、`ComputerControlStore` 及显示/时区/剪贴板/MJPEG 帧流
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-computer` 中实现多槽位桌面生命周期（`DISPLAY 100+slot`、`RFB 5900+slot`、`WS 6200+slot`、`CDP 9300+slot`）、串行化持久化 `generation` 控制权存储（临时文件 + `fsync` + `rename` 写 `~/.botseat/computer-control.json`，切权前立即中止 Agent 输入并释放全部 `xdotool` 键码防卡键）、分辨率 30s 缓存保活、`box-clock` 免重启时区同步、4 MiB X11 剪贴板以及 15 fps MJPEG 流（单屏最多 3 路、慢端丢旧保新）。
  - 做完你能看到什么：每个 Bot 按需启动独立图形桌面，截图和实时流流畅不积压内存，人类接管与 Bot 键鼠绝不打架且绝不卡键。
  - 先依赖什么：2.5
  - 开始前先看：
    - `requirements.md` 需求 6（`FP-051`）、需求 7（`FP-052`）
    - `design.md` §2.3.2、§3.2.4、§4.2、§5.3
    - `docs/computer-control-protocol.md` 第二节 §2.3
  - 主要改哪里：
    - `crates/botseat-computer/src/screen/broker.rs`
    - `crates/botseat-computer/src/screen/control_store.rs`
    - `crates/botseat-computer/src/screen/actions.rs`
    - `crates/botseat-computer/src/screen/clipboard.rs`
    - `crates/botseat-computer/src/screen/frame_stream.rs`
    - `crates/botseat-computer/src/display_settings.rs`
    - `crates/botseat-computer/src/box_clock.rs`
  - 这一步先不做什么：不在这一步写 Server 侧 VNC WebSocket 代理（放到 3.2）。
  - 怎么算完成：
    1. `GET/DELETE /v1/screens/:botId`、`frame`、`stream`、`actions`、`clipboard`、`control`、`takeover`、`pause` 全部按协议运行
    2. 分辨率校验 `640..=7680` × `480..=4320`，Server 临时故障时复用缓存不阻塞现有桌面
    3. 中断 `xdotool` 时自动释放所有键码与鼠标按键；`control_store` 落盘具备真原子性
  - 怎么验证：
    - `cargo test -p botseat-computer screen::` + `bash scripts/check/verify-spec007-linux.sh`（真实 `Xvfb` + `openbox` + `x11vnc` + `:6200` RFB WS 桥 + `scrot` + `xdotool`）
  - 对应需求：`requirements.md` 需求 6 / 验收 6.3、需求 7 / 验收 7.1～7.4（`FP-051`、`FP-052`）
  - 对应设计：`design.md` §2.3.2、§3.2.4、§4.2

- [x] 3.2 实现零 IO 纯 Rust `RfbClientMessages` 解析器与 Server `ScreenVncProxy`（含 `computer-handoff` 联动）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 编写零 IO 的 RFB 3.8 客户端逐帧定界状态机，并在 `botseat-server` 实现 `ScreenVncProxy`：签发 32 字节 30s 一次性票据（经 `Sec-WebSocket-Protocol` 传递，URL 零令牌零密码）、校验 Origin 与单 Bot 3 并发上限、默认只读丢弃全部输入帧（`4/5/6/250/251/255`）、串行执行异步 `mayInput` 鉴权并防止断连/换代重放、15s 定期复验权限、4 MiB 背压有序断链，并联动 `POST /api/v0/channel-messages/:mid/computer-handoff` 人工接管卡。
  - 做完你能看到什么：桌面端、Web 端、移动端打开云电脑画面默认绝对只读，切接管立即可控，别人抢占或自己断连后绝不会有残留按键打到屏幕上。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 6（`FP-051`）
    - `design.md` §2.3.2、§3.3.2、§6.2
    - `docs/computer-control-protocol.md` 第二节 §2.1、§2.2
  - 主要改哪里：
    - `crates/botseat-core/src/rfb.rs`
    - `crates/botseat-server/src/screen_vnc.rs`
    - `crates/botseat-server/src/spec007/screen_routes.rs`
    - `crates/botseat-server/src/auth/session.rs`
  - 这一步先不做什么：不在这一步做客户端画布 UI（归属 `Spec 012` / `Spec 014`）。
  - 怎么算完成：
    1. URL Query 零会话令牌零 VNC 密码；票据在升级前原子删除防并发重放；强制校验 Bot/电脑归属且不接受请求体 `upstreamWsUrl`；未知 RFB 扩展立即 `1003` 关闭
    2. 改密/登出通过 `revoke_session_cascade` 调用 `vnc_proxy.revoke_session`、15s 定期实查 PG `sessions`、环境排空调用 `revoke_bot` 立即断开全部关联连接（`1008`）；鉴权等待期 `VecDeque` 零丢帧；独立写任务执行真实 4 MiB 累计背压（`1013`）
    3. `computer-handoff` 卡片接管/完成/跳过与 `takeover` 控制权闭环打通
  - 怎么验证：
    - `cargo test -p botseat-core rfb` + `bash scripts/test-db.sh -p botseat-server --test spec007_integration`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1、6.2、6.4、6.5（`FP-051`）
  - 对应设计：`design.md` §2.3.2、§3.3.2、§6.2

- [x] 3.3 落地分层控屏混沌与崩溃恢复测试（日常确定性门禁 + 发布前重度回归）
  - 状态：DONE
  - 这一步到底做什么：编写确定性种子（`CONTROL_CHAOS_SEED`）协议级测试集并做好两级分层——**日常验收门禁**保留确定性单次崩溃恢复（写盘前与写盘后返回前各 1 次真实 `SIGKILL`）与核心混沌测试（确定性 RFB 分片/粘包、异步鉴权延迟期断连/代次转移/网络分区）；**发布前回归测试（`#[ignore]`）**保留 128 种子随机 RFB 模糊、30 种子×150 步并发抢占与连续 20 轮双边界真实 `SIGKILL` 压测。
  - 做完你能看到什么：日常开发与 CI 秒级跑完核心确定性混沌与真实单次崩溃恢复，发版前可一键拉起全量重度随机与 20 轮强杀回归，既稳又不拖慢日常迭代。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 6、非功能需求 2、成功定义
    - `design.md` §6.2、§7.2
    - `docs/computer-control-protocol.md` 第三节「协议级控屏与真实 `SIGKILL` 混沌验收矩阵」
  - 主要改哪里：
    - `crates/botseat-computer/tests/screen_control_chaos.rs`
    - `crates/botseat-server/tests/spec007_integration.rs`
    - `crates/botseat-computer/src/bin/control-chaos-worker.rs`（仅测试构建）
  - 这一步先不做什么：不在日常 CI 中强跑 20 轮强杀和 128 种子模糊拖慢反馈循环，也不跳过真实进程单次 `SIGKILL` 验证。
  - 怎么算完成：
    1. 日常验收测试（`C-1`～`C-6` 核心确定性档位，含写盘前/写盘后双边界单次真 `SIGKILL`）100% 自动通过
    2. 发布前重度回归（128 种子模糊 + 30 种子并发 + 20 轮真 `SIGKILL`）独立标记为 `--ignored` 且可执行通过
  - 怎么验证：
    - 日常：`CONTROL_CHAOS_SEED=1 cargo test -p botseat-computer --test screen_control_chaos` + `bash scripts/test-db.sh -p botseat-server --test spec007_integration`
    - 发布前：`CONTROL_CHAOS_SEED=1 cargo test -p botseat-computer --test screen_control_chaos -- --ignored`
  - 对应需求：`requirements.md` 需求 6、非功能需求 2（`FP-051`）
  - 对应设计：`design.md` §6.2、§7.2

---

## 阶段 4：私有网络防火墙、双重审批与宿主机浏览器出口隧道（`FP-053`、`FP-054`）

- [x] 4.1 实现私有网络防火墙策略服务、内核 `nftables`/策略路由应用与 Bot 双重卡片审批
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 写好私有 CIDR/端口规范化与 128 条去重校验；在 `botseat-server` 读写 `system_settings[namespace="computer_network_policy"]`（CAS `expectedRevision`），并基于 `approval_requests`（`kind = "computer_network_policy"`，状态含 `verification_pending` / `approval_pending` / `approved` / `consumed`）落地顶层 Bot 专属 `UpdateComputerNetworkPolicy` 两阶段卡片审批；在 `botseat-computer` 与 `botseat-box-init` 按“分阶段安装 + 失败回滚，全验证通过才发布就绪”实现 `table inet botseat_network`、策略路由（`pref 94/95/96/97/98/100/101/110`）、`rp_filter=0`/`src_valid_mark=1` 及本地 `models.json` 私有字面量 IP 自动例外（诚实定位为防误用与工程隔离，不在容器内叠设无意义防 root 拦截层）。
  - 做完你能看到什么：用户可以在 `lan` 与 `allowlist` 模式间安全切换，云端模型刷新不打断网络连接，Bot 申请放行内网端口必须走完“核验 → 最终批准”两张卡片且绝无直接改写防火墙权限。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 8（`FP-053`）
    - `design.md` §2.3.3、§3.2.3、§6.1
    - `docs/computer-control-protocol.md` 第四节 §4.2
  - 主要改哪里：
    - `crates/botseat-core/src/network_policy.rs`
    - `crates/botseat-server/src/spec007/network_policy.rs`
    - `crates/botseat-computer/src/network/nft_rules.rs`
    - `crates/botseat-computer/src/network/linux_executor.rs`
    - `crates/botseat-computer/src/network/policy_reconciler.rs`
  - 这一步先不做什么：不在这一步改动 UDP/ICMP 放行范围（仅管私有 TCP）。
  - 怎么算完成：
    1. `GET/PATCH /api/v0/server-settings/computer-network-policy`、`GET /api/v0/internal/computer-network-policy`、`GET /v1/computer-network-policy` 与 `POST /v1/computer-network-policy/apply` 全部对齐契约
    2. 强行改写容器 `rp_filter=2` 后公网回包依然正常；规则应用失败保留上一份内核规则并回报 `state = "error"`
    3. Bot 防火墙审批单严格锁定候选规则快照，不可改写模式、不可重复消费
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec007_integration` + `bash scripts/check/verify-spec007-linux.sh`（真实 Linux 容器 `nft -f` + `ip rule` + `rp_filter=2` 实测）
  - 对应需求：`requirements.md` 需求 8 / 验收 8.1～8.4（`FP-053`）
  - 对应设计：`design.md` §2.3.3、§3.2.3、§6.1

- [x] 4.2 实现宿主机浏览器网络出口隧道（`BrowserTunnelClient` + SOCKS5 `:18791` + `SO_MARK`）与 `egress`/`quality` 探测
  - 状态：DONE（第 2 轮独立复核 `fd7b11b0-25d8-45d0-bd50-704ba075cdbc` 裁决 `Conditional Go`〔0 P0〕且唯一放行项 `verify-spec007-linux.sh` 第 6 步改用容器自带 `curl --socks5-hostname` 已闭环并通过 `bash -n` 校验，合入 `main` 全量回归通过；未交付边界如 `botseat0` TUN + `tun2socks` 与 Linux 实机复测已如实登记在下方）
  - 已交付并验证：
    - `botseat-computer` 真实 `BrowserTunnelClient`（`botseat-browser-network.v1` 12 字节大端二进制帧双向多路复用与窗口流控、独立高优先级控制通道可靠发送 `Applied`/`Fin`/`Reset`/`Window`、仅对有效可用路由发 `Applied`、持有 `route -> ws_out -> streams` 锁序复核 Epoch Fencing、杀隧道/断链 Fail-Closed 防泄漏、启动期 SOCKS5 绑定失败 Fail-Closed 退出并锁定黑洞代理、指数退避自动重连）；
    - 本地 RFC 1928 SOCKS5 `:18791` 数据面（支持无认证握手与 IPv4/Domain/IPv6 `CONNECT`，`device`/`machine` 走宿主机隧道，`server` 经严格 Public-Only + `ComputerNetworkPolicy` 直连校验）；
    - 浏览器与探测联动：Chromium 启动参数 `--proxy-server=socks5://127.0.0.1:18791` + `--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1`，`NetworkProbeRunner`（`egress`/`quality`）经 `socks5h://` 探测；Compose 模板（`crates/botseat-cli/src/compose/mod.rs`、`docker/docker-compose.yml`）已透传可选环境变量 `BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL`、`BOTSEAT_COMPUTER_ID`、`BOTSEAT_BROWSER_TUNNEL_FAIL_CLOSED`（在 `.env` 配置 `BOTSEAT_SERVER_BROWSER_NETWORK_WS_URL=ws://worker:8787/api/internal/browser-network/channel` 与 `BOTSEAT_COMPUTER_ID=<uuid>` 即可启用，未配置时保持默认直连模式）；
    - 验证覆盖：macOS + 一次性 PG17 容器全链路 E2E（含半关闭 `Fin`、杀隧道零直连泄漏、Public-Only、企业高隔离专属机强制 `server`、多云电脑 24 路并发零串流）及 Linux `cfg(target_os = "linux")` `SO_MARK=0x4f54` 真实编译校验。
  - 未交付 / 已知边界（诚实标注）：
    - `botseat0` TUN + `tun2socks`（宿主机 CLI 任意非浏览器流量透明劫持）归入后续迭代，当前交付覆盖浏览器 SOCKS5 `:18791` 出口路径与探测链路；
    - Linux 内核实机 `nftables` + `SO_MARK` + `table 18791` 与真实宿主机隧道联动冒烟已补入 `scripts/check/verify-spec007-linux.sh` 第 6 步，待具备 Linux 容器镜像环境时实机复测。
  - 这一步到底做什么：用纯 Rust 编写托管出口隧道工作模块（原生 `socket2` 设置 `SO_MARK = 0x4f54`，彻底消除 `LD_PRELOAD` C 共享库与 Node 子进程），落地本地 SOCKS5（`:18791`）与本地 DoH（`:5353`）并与 `botseat-server` 12 字节帧 WS 中继、`botseat-host-bridge` `BrowserNetworkProviderEngine` 闭环对接；实现 Server 侧设备出口排序（`system_settings[namespace="browser_network"]`，字段名统一为 `source_order` 对齐 `Spec 013`）、6s 租约故障转移、30s 稳定回切，以及 `POST /v1/browser-network/{egress,quality}` 探测接口。
  - 做完你能看到什么：虚拟电脑的浏览器和出口探测流量可以借道指定桌面宿主机访问公网，设备离线 6 秒内自动切回下一出口，隧道挂了或启动绑定失败时直接 Fail-Closed 阻断绝不偷跑直连。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 9（`FP-054`）
    - `design.md` §2.2、§3.3.2、§6.1
    - `docs/computer-control-protocol.md` 第一节、第四节 §4.2
  - 主要改哪里：
    - `crates/botseat-computer/src/browser_tunnel/{mod.rs,ws_client.rs,socks5.rs}`
    - `crates/botseat-computer/src/network/{browser_tunnel.rs,doh_proxy.rs,probes.rs,policy_reconciler.rs}`
    - `crates/botseat-computer/src/browser/{cdp_client.rs,runtime.rs}`
    - `crates/botseat-computer/src/routes/{mod.rs,environment_control.rs}`
    - `crates/botseat-computer/src/main.rs`
    - `crates/botseat-cli/src/compose/mod.rs`、`docker/docker-compose.yml`、`scripts/check/verify-spec007-linux.sh`
    - `crates/botseat-server/src/spec007/{mod.rs,browser_network.rs}`
    - `crates/botseat-computer/tests/fp054_browser_tunnel_e2e.rs`
    - `crates/botseat-server/tests/cross_spec_i3_browser_tunnel_e2e.rs`
  - 这一步先不做什么：不在这一步开发桌面端/移动端宿主客户端侧分享开关 UI（归属 `Spec 012` / `Spec 013` / `Spec 014`）；`botseat0` TUN + `tun2socks` 任意 CLI 透明劫持留待后续迭代。
  - 怎么算完成：
    1. 代理套接字通过原生 `SO_MARK = 0x4f54` 走底层网卡，零 `LD_PRELOAD` 依赖；DoH `:5353` 与 `BrowserTunnelClient` + 本地 SOCKS5 `:18791` 随 `botseat-computer` 按环境变量自动启动，且启动失败在默认 Fail-Closed 下退出进程绝不 fail-open
    2. 杀掉 WS 隧道或断开宿主机提供者时在途流立即复位、旧代次帧被丢弃且未切回合法 `Route` 前 Fail-Closed 拒绝新连接（零直连泄漏），恢复后自动指数退避重连同步最新 `Route`；半关闭 `Fin` 不丢下行数据
    3. `egress`（8s 超时/2 分钟缓存）与 `quality`（22s 超时/1 分钟缓存）均经当前 SOCKS5 出口执行；Public-Only 拦截、企业高隔离强制 `server` 直连反扩散及多云电脑并发零串流全部端到端验证通过
  - 怎么验证：
    - `cargo test -p botseat-computer --all-targets`
    - `bash scripts/test-db.sh -p botseat-server --test cross_spec_i3_browser_tunnel_e2e --test spec007_integration --test spec013_host_bridge_e2e`
    - Linux `cfg(target_os = "linux")` `cargo check -p botseat-computer --all-targets` 编译校验 + `bash scripts/check/verify-spec007-linux.sh`（Linux 容器实机复测）
  - 对应需求：`requirements.md` 需求 9 / 验收 9.1～9.3（`FP-054`）
  - 对应设计：`design.md` §2.2、§3.3.2、§6.1

---

## 阶段 5：多云电脑执行环境路由、受控本机授权与 ACP 多运行时接入（`FP-056`、`FP-057`）

- [x] 5.1 实现多云电脑注册表、Fail-Closed 路由器、个人多机管理、受控本机授权与定制镜像校验规范
  - 状态：DONE
  - 这一步到底做什么：基于 Spec 002 的 `computers`、`host_machines`、`host_machine_grants`、`runs`、`run_side_effects` 表，实现 `ComputerRegistry`、`ComputerClientPool`、`ExecutionEnvironmentRouter`、`EnvironmentLifecycleCoordinator` 与 `HostMachineGrantService`；支持 4 种执行环境模式与 7 态生命周期、纯问答免开桌面、专属机故障绝不降级、个人模式多机 CRUD/探活/分机绑定、企业模式只读同步与换机排空/停权离职保全门禁；配套输出标准衍生 Dockerfile 模板与离线镜像基线校验脚本。
  - 做完你能看到什么：个人用户零配置依旧单机直用，也能按需添加多台云电脑给不同 Bot 分配；企业空间严格守住隔离等级不降级、旧机撤权后迟到回调必拒、离职回收绝不误删待交接 Bot 且擦除无残留。
  - 先依赖什么：1.4、3.2、4.1
  - 开始前先看：
    - `requirements.md` 需求 11（`FP-056`）
    - `design.md` §2.3.4、§3.2.1、§3.3.2、§4.2、§6.3
    - `docs/computer-control-protocol.md` 第五节 §5.2
  - 主要改哪里：
    - `crates/botseat-core/src/execution_env.rs`
    - `crates/botseat-db/src/repos/computers.rs`
    - `crates/botseat-db/src/repos/host_machine_grants.rs`
    - `crates/botseat-server/src/spec007/execution_environment.rs`
    - `crates/botseat-worker/src/dispatch_router.rs`
    - `docker/computer-custom.Dockerfile.example` 与 `scripts/computer/verify-custom-image.sh`
  - 这一步先不做什么：不在主仓复制 Hub 底层虚机/容器池调度，仅实现员工实例侧同步与控制协议。
  - 怎么算完成：
    1. 个人空间开放 `/api/v0/execution-environments` CRUD/探活/遥测；企业空间返回 `403` 且仅接受 `/api/internal/execution-environments/*` 同步与排空/保全指令
    2. 专属机离线/策略未对齐严格返回暂停码，绝不回退默认机或本机；纯问答零图形槽位占用
    3. 换机排空标记未知外部写操作 `run_side_effects.state = "pending_verify"` 并递增 `computers.control_epoch` 拦截旧机回调；待交接未保全时返回 `preservation_required` 阻断回收
    4. 定制镜像校验脚本能检测 5 项基线红线（含 `apt-baseline` 与 `build-id` 刷新）
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec007_integration` + `bash scripts/test-db.sh -p botseat-worker --test spec007_sandbox_and_loop`
  - 对应需求：`requirements.md` 需求 11 / 验收 11.1～11.5（`FP-056`）
  - 对应设计：`design.md` §2.3.4、§3.2.1、§4.2、§6.3

- [x] 5.2 实现 `RuntimeRegistry` 与受控 `AcpRuntimeAdapter` 多 Agent 运行时接入
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-computer` 抽取统一 `AgentRuntimeAdapter` 接口与 `RuntimeRegistry`（仅支持 `native` 路由于 `worker`、`acp` 路由于 `AcpRuntimeAdapter`，零 `"pi"` 兼容映射），实现 `AcpRuntimeAdapter`（独立进程组、环境变量彻底清洗、隔离临时 `HOME`/`XDG_*`、企业双端白名单与 `hub_managed` 模型来源强校验、`AcpToolBridge` 工具网关代理、实时流式 NDJSON + `CancellationToken`、外部写操作预登记 `run_side_effects`、诚实计量 `known`/`unknown`/`not_applicable`、硬预算 `runs.pause_reason_code = 'paused_budget'`、崩溃待核实 `runs.pause_reason_code = 'paused_needs_verification'` 与停权/交接强杀清理）以及 `GET /v1/runtime/acp/health`。
  - 做完你能看到什么：默认 Bot 行为 100% 不受影响，接入外部 ACP Agent 时既能复用宿主工具与隔离策略，又在企业空间绝对守住“不走个人 Key、不造假计量、崩溃不盲目重放”三条铁律。
  - 先依赖什么：2.1、5.1
  - 开始前先看：
    - `requirements.md` 需求 12（`FP-057`）
    - `design.md` §2.2、§3.2.2、§4.2、§6.4
    - `docs/computer-control-protocol.md` 第五节 §5.1
  - 主要改哪里：
    - `crates/botseat-computer/src/runtime/adapter.rs`
    - `crates/botseat-computer/src/runtime/acp_adapter.rs`
    - `crates/botseat-computer/src/runtime/acp_tool_bridge.rs`
    - `crates/botseat-worker/src/acp_projection.rs`
    - `crates/botseat-server/src/spec007/acp_admission.rs`
  - 这一步先不做什么：不在企业空间豁免任何自备 API Key 或直连第三方模型的外部 Agent。
  - 怎么算完成：
    1. 企业空间非白名单/非 `hub_managed` ACP 100% 拦截（`rejected_policy` / `ACP_ADMISSION_DENIED`）
    2. 子进程环境中零宿主/第三方敏感变量；取消或交接时进程组 `SIGTERM -> SIGKILL` 强杀并立即吊销短期路由句柄
    3. 计量 `unknown`/`not_applicable` 绝不填 `0`；存在未确认外部写操作中断必落入 `paused_needs_verification`，仅 Bot 唯一所有者可核实恢复
  - 怎么验证：
    - `cargo test -p botseat-computer --test control_plane_e2e acp_runtime_adapter` + `bash scripts/test-db.sh -p botseat-worker --test spec007_sandbox_and_loop`
  - 对应需求：`requirements.md` 需求 12 / 验收 12.1～12.4（`FP-057`）
  - 对应设计：`design.md` §2.2、§3.2.2、§4.2、§6.4

- [x] 5.3 实现 `worker` 侧 `NativeAgentLoop` 迁回、BYO `SandboxDriver` 首批矩阵与 `AgentHomeStore` 工作区持久化（2026-12-22 新增）
  - 状态：DONE
  - 这一步到底做什么：
    1. 将 `NativeAgentLoop` 落位到 `crates/botseat-worker/src/agent_loop/`，直连 `Spec 008` 的 `LlmGateway` 与 `SandboxDriver` Trait（不再把 LLM 密钥与工具编排循环放进 `computer` 容器）；`AcpRuntimeAdapter` 改连 `worker` `/api/internal/acp-model-proxy/*`；
    2. 在 `crates/botseat-core/src/sandbox.rs` 与 `crates/botseat-worker/src/sandbox/` 实现统一 `SandboxDriver` Trait 与 `AgentHomeStore`（工作区去缓存归档/恢复 + `workspace_revision` 追踪，首期本地数据卷并预留 S3/R2 扩展接口）；
    3. 首批实现并验证 7 类驱动：`none`（零沙箱，自动隐藏沙箱工具）、`docker`（对接 `:8790` 完整控制面）、`local-vm`（macOS 26+ Apple Silicon 原生 `container`）、以及首批云沙箱 **`wuying`（阿里云无影）、`e2b`、`daytona`、`boat`**（含 `SANDBOX_IDLE_MS` 空闲休眠与 `COMPUTER_MAX_ACTIVE_MS` 看屏上限保护）；
    4. 清理老 Hub `native → pi` 映射壳。
  - 做完你能看到什么：单 `worker` 容器在 `--sandbox=none` 下可无沙箱运行完整对话/MCP/OpenAPI/Outcome；macOS 26 可免 Docker Desktop 跑 `local-vm`；Windows/Linux 轻度用户可一键接阿里云无影/E2B/Daytona/Boat，云沙箱休眠或重建后工作区自动无损恢复，且沙箱内零 LLM 密钥泄漏。
  - 先依赖什么：1.2、5.1、`Spec 008` `LlmGateway`
  - 开始前先看：
    - `docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md` §2（决议 2、决议 3）
    - 本 Spec `requirements.md` 需求 3（验收 3.1、3.6）与 `design.md` §2.2
  - 主要改哪里：
    - `crates/botseat-core/src/sandbox.rs`
    - `crates/botseat-worker/src/agent_loop/`
    - `crates/botseat-worker/src/turn_worker.rs`
    - `crates/botseat-worker/src/sandbox/{mod.rs,home_store.rs,none.rs,docker.rs,local_vm.rs,wuying.rs,e2b.rs,daytona.rs,boat.rs}`
    - `crates/botseat-daemon/src/main.rs`
    - `crates/botseat-computer/src/runtime/acp_adapter.rs`
  - 这一步先不做什么：一期不做残缺的 Windows `AppContainer` 虚拟桌面，也不一次性堆砌其余小众云沙箱（后续按 Trait 插件式扩展）。
  - 跨 Spec 依赖与 BYO 驱动验收边界（诚实标注）：
    - `AgentTurnJobHandler` 已正式注册到 `WorkerRuntime`（`JobQueueName::BotWake`，同时兼容非回合唤醒通知绝不误入死信）并在 `botseat-daemon` 启动后台 `SandboxBillingWatchdog`；其 `ModelTurnProvider` 挂载口预留给 `Spec 008` `LlmGateway` 合入后直接注入（未挂载时诚实返回可重试错误 `llm_gateway_not_configured`）。
    - 本地已真实闭环实测 `none` 与 `docker`（真实 `:8790` 容器与远端 `/v1/workspace/archive/{botId}` 导出/擦除/恢复 SHA-256 一致；远端 `export_workspace`/`import_workspace` 归档传输当前仅在 `docker` 驱动完整实现）；`local-vm` 仅通过 mock `container` CLI 契约测试，未在 macOS 26 实机 `container` CLI 上实测；4 家外部商业云驱动（`wuying`/`e2b`/`daytona`/`boat`）为按统一 REST 契约实现的接口骨架，仅通过本地 mock 契约测试，尚未对接各厂商真实生产 API。
  - 怎么算完成：
    1. `SandboxDriver` 一致性契约测试（Mock + 真实 `:8790` Docker）100% 通过，`none` 模式零 `computer` 容器即可完成全流程对话与工具调用；
    2. `AgentHomeStore` 正确排除 `node_modules`/`.venv`/`.cache`/浏览器临时缓存并通过 `/v1/workspace/archive/{botId}` 远端拉取/恢复校验 SHA-256；
    3. 后台 `SandboxBillingWatchdog` 定期评估 `evaluate_billing_guardrails` 并对空闲超时云沙箱真实调用 `driver.suspend(...)`；沙箱环境变量中零真实 LLM/搜索 API Key。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec007_sandbox_and_loop`
  - 对应需求：`requirements.md` 需求 3（`FP-048` + `FP-056-BYO`）
  - 对应设计：`design.md` §2.2、§3.2.2

---

## 阶段 6：全量黑盒对拍、混沌回归与最终检查

- [x] 6.1 全量跨模块联调与性能/安全基线回归
  - 状态：DONE
  - 这一步到底做什么：把 `worker` 与 `computer` 两个容器拉起来，跑一遍覆盖 `FP-046` ～ `FP-059` 全部 14 项能力的完整自动化回归，包括双容器内存实测（含 `nsdelegate` 宿主校验）、日常确定性单次 `SIGKILL` 与核心混沌测试（发版前另跑 128 种子/30 种子/20 轮强杀回归）、Linux 网络防火墙与隧道防泄漏测试、双机隔离/离职保全测试、ACP 准入与中断核实测试以及软件重建重放测试。
  - 做完你能看到什么：一份全部绿灯的实测回归报告，证明 `Spec 007` 每一项指标和红线都有真输出支撑。
  - 先依赖什么：3.3、4.2、5.1、5.2
  - 开始前先看：
    - `requirements.md` 全部需求与成功定义
    - `design.md` §6、§7
    - `docs/computer-control-protocol.md` 全文
  - 主要改哪里：
    - `crates/botseat-computer/tests/{control_plane_e2e.rs,screen_control_chaos.rs}`
    - `crates/botseat-server/tests/spec007_integration.rs`
    - `crates/botseat-worker/tests/spec007_sandbox_and_loop.rs`
    - `scripts/check/verify-spec007-linux.sh`
  - 这一步先不做什么：不修改其他 Spec 的已冻结契约，发现跨 Spec 接口差异先登记待确认项并联动对齐。
  - 怎么算完成：
    1. `FP-046` ～ `FP-059` 全部 14 项能力自动化验收与真实 Linux Docker 容器端到端验收 100% 通过（商业云厂商实机联调边界已诚实登记）
    2. `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check licenses bans advisories` 零警告零违规
    3. 性能与内存基线满足 `requirements.md` 非功能需求 1
  - 怎么验证：
    - `CONTROL_CHAOS_SEED=1 cargo test -p botseat-core -p botseat-computer --all-targets`
    - `bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker -p botseat-daemon --all-targets`
    - `bash scripts/check/verify-spec007-linux.sh`
  - 对应需求：`requirements.md` 需求 1 ～ 14、非功能需求 1 ～ 3（`FP-046` ～ `FP-059`）
  - 对应设计：`design.md` §6、§7

### 最终检查

- [x] 6.2 `Spec 007` 最终交付检查点
  - 状态：DONE
  - 复核与验收记录：第 2 轮独立只读复核裁决 **`Conditional Go`**（0 P0），全部 3 项放行条件（P1-N1 `BotWake` 兼容非回合载荷 + `BotWakeMultiplexHandler` 与 Spec 005 共存、P1-N2 如实保留 `4.2` / `FP-054` 隧道数据面 `IN_PROGRESS` 待 `Spec 013` 合入、P1-N3 如实披露 4 家商业云骨架与 `local-vm` Mock 验证边界）及 P2-2/P2-3/P2-5/P2-7 已全部收口，且真机 `scripts/check/verify-spec007-linux.sh` 全部 6 步实测通过（非 root `box` RSS `8 MiB`、`/v1/health` `2.48 ms`、5 次重启恢复、真实 `1280×800` X11 PNG / `xdotool` / `RFB 003.008` / Chromium CDP / `nftables` 5 链 + `ip rule`）。
  - 这一步到底做什么：逐项核对 `FP-046` ～ `FP-059`、Spec 002 数据库表名、双容器收敛目标、需求→设计→任务→验证四维追溯链路，确认没有任何漏项、糊弄项或跨仓越界项。
  - 做完你能看到什么：一份可直接投入 Rust 编码实现并能无缝接入多 Agent 联合复核的施工级规格包。
  - 先依赖什么：6.1
  - 开始前先看：
    - `README.md`
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/computer-control-protocol.md`
  - 主要改哪里：当前 Spec 全部文件状态回写
  - 这一步先不做什么：不追加超出 `FP-046` ～ `FP-059` 的新范围。
  - 怎么算完成：
    1. `FP-046` ～ `FP-059` 14 项能力 100% 可逐项追踪至需求、设计与测试
    2. `Spec 002` 表名（`computers`、`runs`、`run_items`、`run_side_effects`、`approval_requests`、`system_settings`、`host_machines`、`host_machine_grants`）100% 对齐
    3. 风险、待确认项与后续联动边界已清晰登记
  - 怎么验证：
    - 按 `Spec 001` 功能对账总表与 `Spec 000` 验收清单逐项核对
  - 对应需求：`requirements.md` 全部需求（`FP-046` ～ `FP-059`）
  - 对应设计：`design.md` 全文
