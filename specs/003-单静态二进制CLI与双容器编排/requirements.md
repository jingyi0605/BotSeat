# 需求文档 - 单静态二进制 CLI 与双容器编排

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 变更摘要**：新增 `BOTSEAT_SANDBOX_PROVIDER`（`none` / `docker` / `local-vm` / `wuying` / `e2b` / `daytona` / `boat`）单/双容器按需编排与 `status`/`doctor` 自适应规则；移除旧版 `OUTCOMEGO_*` 前缀回退兼容（见 [路线图文档](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)）。

## 简介

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 的 `FP-007` ～ `FP-016`，面向 BotSeat Rust 轻量化重写项目的部署与运维入口，解决现有 CLI 依赖脚本运行时、体积偏大、编排 10+ 容器（含 `postgres`、`migrate`、`computer-memory-init` 及多个 `*-init` 容器）导致启动慢、重启联动易出错的问题。

本能力同时服务三类核心使用者：
- **个人终端与服务器管理员**：通过单静态 `botseat` 命令一键完成安装、向导配置、状态查看、深度排障、远程访问与零失误升级回滚；
- **桌面端一键本地部署（`Spec 012`）**：作为受控后台执行载体，通过 stdin JSON 接收凭据/代理配置，通过 stdout NDJSON / `@@BOTSEAT_UPDATE@@` 流式回报进度，管理外部 Docker 或托管引擎（macOS Lima / Windows WSL2）；
- **企业员工实例运维（`Spec 011`）**：识别企业空间模式并实施 Fail-Closed 模型变更守卫，同时确保企业模式 `worker` 容器零启动内嵌 PG17。

## 术语表

- **System**：BotSeat 单静态二进制 CLI（`crates/botseat-cli`，可执行文件名 `botseat` / `botseat.exe`）及其管理的双容器编排栈。
- **双容器拓扑与 BYO 沙箱编排（2026-12-22 更新）**：本地完整模式（`BOTSEAT_SANDBOX_PROVIDER=docker`，默认）严格包含 **`worker`**（合并 API/Worker/内置迁移/大脑运行时，`stop_grace_period: 60s`；个人默认内嵌 PG17 挂新卷 `botseat_worker_pg`，亦允许外接 PG17；企业模式强制外接 PG17 且零启内嵌 PG17）与 **`computer`**（Compose 写入 `mem_limit`/`memswap_limit` 75% 封顶、内置 `botseat-box-init` 校验根上限并管理 `supervisor`/`desktops` 子组，`stop_grace_period: 30s`）两个核心容器；当用户选择 **`none`（零沙箱）**、**`local-vm`（macOS 26+ Apple `container`）** 或 **云沙箱（`wuying`/`e2b`/`daytona`/`boat`）** 时，Compose 仅编排 **`worker` 单容器**（`COMPOSE_PROFILES=worker-only`）；公网自动 HTTPS（`caddy`）与个人离线语音（`voice-local`）仍按需通过 Compose Profile 显式启用。
- **托管引擎（Managed Engine）**：由 BotSeat CLI 创建并管理生命周期的私有容器引擎——macOS 上为基于 Apple Virtualization 的 Lima 虚拟机（`managed-lima`），Windows x64 上为私有 WSL2 发行版 `botseat-engine`（`managed-wsl`）。
- **外部引擎（External Engine）**：用户宿主机已安装的本地 Docker 兼容引擎（`external`，如 Docker Engine、Docker Desktop、OrbStack 等）。
- **持久化升级作业（Durable Update）**：独立于当前终端或桌面端存活的后台升级工作进程，通过 `update-state.json`、`update-events.jsonl` 与目录锁 `update.lock` 实现断线续跟、防并发与失败自动回滚。
- **企业模型守卫（Enterprise Model Guard）**：在检测到企业员工实例时，Fail-Closed 拒绝全部模型/服务商修改与宿主机凭据导入命令，仅放行本人只读 `model usage` 的安全规则。

## 范围说明

### In Scope

- `FP-007`：跨平台单静态二进制 `botseat`、全局参数（`--dir` / `--language` / `--help` / `--version`）、中英文双语输出、命令拼写纠错、目录解析与标准退出码体系（`0`/`1`/`2`/`3`/`130`）；
- `FP-008`：`install`、`setup`、`bootstrap`（仅 stdin 读凭据 JSON、8 阶段 `--json-progress` NDJSON 流式进度、取消标记与脱敏日志）；
- `FP-009`：纯只读 `status` / `health`（含 `--json` 与活跃升级快照）与 `doctor` 深度诊断（宿主机、引擎、密钥权限、双容器、数据库/队列/Computer/存储、公开就绪度、转写与个人短推理探测）；
- `FP-010`：`update` 持久化升级作业、资产 SHA-256 与 Sigstore 签名校验、`--when-idle` 忙碌门禁、失败自动回滚、单静态 CLI 自举替换、后台 `UpdateAgent` 常驻代理与 `stable`/`beta` 更新通道控制；
- `FP-011`：`start`、`stop`、`restart`、`logs`（含脱敏 `--json`）、`containers`（含 `--stats` 与去重磁盘归属）、`uninstall`（默认保数据，`--purge` 彻底删除）；
- `FP-012`：`provider`（`list`/`login`/`logout`/`add`/`remove`，禁删激活服务商）、`model`（交互编辑器、`list`/`use`/`usage` 只读白名单）与 `account update`（改密全端会话吊销）及企业空间 Fail-Closed 守卫；
- `FP-013`：`engine`（`status`/`start`/`stop`/`upgrade`/`rollback`/`remove`/`docker`/`enable-wsl` 两阶段恢复事务）与 `resources`（`status`/`set` 内存/CPU/并发配额与边界校验）；
- `FP-014`：`proxy`（`status`/`set`/`test` stdin JSON、回环映射、强制 `NO_PROXY`、托管引擎 Docker drop-in 与回滚）、`autostart`（`status`/`set`）、`notifications`（`configure`/`status` APNs `.p8` 本地校验与热更新）；
- `FP-015`：远程访问 6 种模式（`local`/`private`/`tailscale`/`https`/`proxy`/`http`）与 `tailscale`（`enable`/`status`/`disable` 私有 HTTPS、严禁开启 Funnel、路由所有权台账与失败回滚）；
- `FP-016`：升级前自动备份与台账清理（`backup-retention.json`）、退役镜像安全回收（`image-retention.json`，严禁 `docker prune`）、符号链接安全守卫与 `Portable Archive v1` 衔接。

### Out of Scope

- `worker` 容器内 HTTP API / Worker 调度实现与内嵌 PG17 PID 1 监管实现（归属 `Spec 004`）；
- `computer` 容器内 `botseat-box-init` 与 8790 控制面实现（归属 `Spec 007`）；
- `Portable Archive v1` 归档格式内部编解码与 83 表 SQL 迁移（归属 `Spec 002`，本 Spec 仅负责 CLI 触发编排、老安装自动迁移命令流程与备份台账治理）；
- Tauri v2 桌面端界面与托盘宿主（归属 `Spec 012`，本 Spec 仅提供稳定的 CLI 进程接口与 JSON 协议）。

## 需求

### 需求 1：单静态二进制、双语界面、目录解析与退出码契约（对应 `FP-007`）

**用户故事：** 作为跨平台用户与自动化脚本作者，我希望 `botseat` 是一个无运行时依赖、秒级启动的单静态二进制，并具备清晰的双语帮助、明确的目录解析顺序与稳定的退出码，以便在终端、SSH 与桌面端宿主中可靠调用。

#### 验收标准

1. WHEN 在 Linux（x86_64/arm64）、macOS（arm64/x86_64）或 Windows（x64）执行 `botseat --version` 或 `botseat --help` THEN System SHALL 在不依赖 Node/Bun 的情况下直接运行并输出版本号或按 `--language` / `BOTSEAT_LANGUAGE` / 系统语言渲染的中英文帮助文本。
2. WHEN 解析目标安装目录 THEN System SHALL 严格遵循优先级：`--dir <path>` > `BOTSEAT_HOME` > Windows `installation-location.json`（仅允许默认目录或非默认盘符 `<X>:\BotSeat`）> 平台默认目录（Windows `%LOCALAPPDATA%\BotSeat`，POSIX `$XDG_CONFIG_HOME/botseat` 或 `~/.botseat`）。
3. WHEN 输入未知子命令、未知参数、非法参数值或缺失必填参数 THEN System SHALL 在 `stderr` 输出脱敏错误信息与编辑距离拼写建议（如有）并以标准错误码退出；对 `--password` 后紧跟明文值的调用直接拒绝以防止凭据进入 Shell 历史。
4. WHEN 桌面端携带 `BOTSEAT_DESKTOP_CLI_VERSION` 或 `BOTSEAT_DESKTOP_CLI_PREPARE` 调用受管本地运维命令 THEN System SHALL 校验版本匹配并校验目录合法性与本地引擎所有权，版本不匹配返回 `CLI_VERSION_MISMATCH`（退出码 `3`），引擎不可用返回 `ENGINE_UNAVAILABLE`（退出码 `2`）。

### 需求 2：安装、向导配置与无交互 `bootstrap`（对应 `FP-008`）

**用户故事：** 作为个人用户或 Tauri 桌面端本地部署向导，我希望既能在终端交互式完成 `install` / `setup`，也能在无交互模式下通过 `bootstrap --json-progress` 安全注入所有者凭据并实时消费每一步部署进度。

#### 验收标准

1. WHEN 执行 `botseat bootstrap --json-progress` THEN System SHALL 拒绝从命令行参数读取密码，仅从非 TTY `stdin` 读取上限 4,096 字节、超时 1,500 ms 的 JSON 载荷 `{ "schemaVersion": 1, "owner": { "username", "password" } }`，校验合法性后按 `detect` → `engine` → `release` → `configure` → `pull` → `start` → `health` → `owner` 顺序在 `stdout` 逐行输出 `schemaVersion: 1` 的 NDJSON 事件，并确保密码绝不出现在任何进程参数、stdout 事件或 `logs/bootstrap-*.log` 脱敏日志中。
2. WHEN 执行首次 `install` 或 `bootstrap` 生成安装配置 THEN System SHALL 校验下载的 `compose.yaml` 结构、`SHA256SUMS` 与 Sigstore 签名（除非显式 `--allow-unsigned`），原子写入 `0600` 权限的 `.env`、`compose.yaml`、`installation.json`，并严格遵循以下编排与解析规则：
   - **按沙箱模式编排（2026-12-22 新增 `--sandbox` / `BOTSEAT_SANDBOX_PROVIDER`）**：支持 `docker`（默认本地双核心容器 `worker` `stop_grace_period: 60s` + `computer` `stop_grace_period: 30s`）、`none`（单 `worker` 容器零沙箱模式）、`local-vm`（macOS 26+ Apple Silicon 原生 `container` CLI，单 `worker` 容器）及首批云沙箱（`wuying` / `e2b` / `daytona` / `boat`，单 `worker` 容器）；非 `docker` 模式写入 `COMPOSE_PROFILES=worker-only` 且绝不拉取或启动本地 `computer` 容器；`caddy`（公网自动 HTTPS）与 `voice-local`（个人离线语音）仍按需通过 Compose Profile 显式启用；
   - **Linux `nsdelegate` 内存上限闭环**：在 `docker` 模式下，CLI 按 75% 宿主机/引擎内存计算上限并写入 Compose `mem_limit` 与 `memswap_limit`（与 `Spec 007` PID 1 校验有限上限并管理 `supervisor`/`desktops` 子组闭环）；
   - **统一空间与数据库解析器（2026-12-22 去旧前缀）**：仅识别 `BOTSEAT_*` 环境变量（移除 `OUTCOMEGO_*` 回退），只按 `BOTSEAT_SERVER_KIND`（`personal` / `enterprise_employee_instance`）判定空间模式（禁止使用 `BOTSEAT_SPACE_MODE`），`BOTSEAT_DB_MODE`（`embedded` / `external`）仅决定数据库位置；个人空间允许内嵌 PG17（使用新卷 **`botseat_worker_pg`**，严禁复用旧 `botseat_postgres`）或外接 PG17；企业空间只要存在任一企业信号（如 `BOTSEAT_SERVER_KIND=enterprise_employee_instance`、非空 `BOTSEAT_HUB_URL`、`BOTSEAT_ENTERPRISE_ID` 等）而外部 DB 配置不完整，必须在触碰数据目录与 `initdb` 前 Fail-Closed 终止；
   - **端口映射清晰分离**：宿主机映射端口为 `BOTSEAT_API_PORT`（默认 `8787`），容器内 `botseat-daemon` 监听端口为 `BOTSEAT_PORT`（默认 `8787`）。
3. WHEN `bootstrap` 收到 `SIGINT`、`SIGTERM` 或检测到 `BOTSEAT_BOOTSTRAP_CANCEL_FILE` 取消标记，或在首次安装中途任意阶段失败 THEN System SHALL 停止已尝试启动的栈并回滚本次新建的配置文件，输出 `stage: failed` 与包含 `code`、`retryable`、`action` 的 `error` 事件，并按错误码映射退出（`2`/`3`/`1`/`130`）。
4. WHEN `bootstrap` 在 `owner` 阶段创建初始所有者账号 THEN System SHALL 仅通过 `docker compose exec --no-TTY worker botseat-daemon owner-credentials` 的 stdin 传递凭据 JSON，成功后才写入 `installation.json.ownerUsername` 并清除 `deploy-state.json`。

### 需求 3：纯只读 `status`/`health` 与深度自检 `doctor`（对应 `FP-009`）

**用户故事：** 作为运维人员与客户端应用，我希望 `status`（及其别名 `health`）绝对只读且响应有界，`doctor` 能一次性深度排查宿主机、双容器、数据库、队列、Computer、存储与推理连接问题。

#### 验收标准

1. WHEN 执行 `botseat status` 或 `botseat health` THEN System SHALL 严格保持只读（绝不启动、停止、修改容器或改写任何配置文件）；文本模式下仅当全部预期核心服务运行且 `/api/v0/health` 匹配预期版本返回 `ready` 时退出 `0`，否则输出可操作下一步指引并以退出码 `2` 退出。
2. WHEN 执行 `botseat status --json` THEN System SHALL 输出包含 `engine`、`stack`（状态为 `not-installed|stopped|starting|running|unhealthy|updating` 及服务列表）、`version`、`apiPort`、`ownerUsername`、`spaceMode`、`spaceModeLabel` 的 JSON 快照并返回 `0`；执行 `botseat status --json-progress` 且存在活跃升级作业时直接输出当前 `@@BOTSEAT_UPDATE@@` 进度事件。
3. WHEN 执行 `botseat doctor` THEN System SHALL 依次检测平台架构、内存/磁盘阈值（推荐 ≥8 GiB）、安装目录可写性、引擎与 Docker Compose 版本（≥ v2.20）、清单完整性、`.env` `0600` 权限与 4 项 ≥32 字符密钥、网络暴露合规性、核心容器运行态（`docker` 模式检查 `worker` + `computer`，`none`/`local-vm`/云沙箱模式仅要求 `worker` 运行，外加显式启用的可选 `caddy`/`voice-local`）、完整卷挂载与属主（含 `botseat_worker_pg` 严禁旧库标志表、`botseat_agent_data` 在 `docker` 模式双挂、`worker` 只读挂载 `botseat_workspace` 与 `botseat_voice_models`）、深度服务探针（PG17 连通与迁移、作业队列与租约、按当前 `BOTSEAT_SANDBOX_PROVIDER` 探测对应沙箱——`docker` 探 Computer 8790、`local-vm` 探 Apple `container` 服务、云沙箱探凭据与连通性、`none` 跳过、推送通知、存储卷权限）、健康端点与外来端口冲突检测、转写检测，并在个人空间已配置模型时执行最长 40 秒的短推理连通性探测（企业空间跳过模型配置探测）；任一检查为 `fail` 时退出 `2`，仅 `warn` 或全 `pass` 时退出 `0`。

### 需求 4：持久化升级、回滚状态机、更新代理与通道选择（对应 `FP-010`）

**用户故事：** 作为服务器管理员与桌面/移动端用户，我希望升级在断网或关闭终端/应用后仍在宿主机持续完成，具备严格的签名验证、空闲等待、失败自动回滚与稳定/开发通道切换能力。

#### 验收标准

1. WHEN 执行 `botseat update` THEN System SHALL 在检测到已有活跃升级进程且目标版本匹配时直接附着回放 `update-events.jsonl` 与 `update-state.json`；否则创建独立 `detached` 工作进程并持有目录锁 `update.lock`，按 `checking` → `updating-cli` → `downloading` → `pulling` → `backing-up` → `restarting` → `verifying` → `complete` 推进；携带 `--json-progress` 时每阶段输出 `@@BOTSEAT_UPDATE@@{...,"safeToCloseDesktop":true}`。
2. WHEN 校验升级目标版本与通道 THEN System SHALL 拒绝默认降级（除非 `--allow-downgrade`）并拒绝在 `stable` 通道安装预发布版本（除非 `--allow-prerelease` 或 `BOTSEAT_UPDATE_CHANNEL=beta` / 服务端通道设为 `beta`）；下载资产必须通过 Compose 结构校验、`SHA256SUMS` 与 Sigstore 签名校验（除非显式 `--allow-unsigned`）；升级前必须确认可用磁盘 ≥ 4 GiB。
3. WHEN 指定 `--when-idle`（或 `BOTSEAT_UPDATE_WHEN_IDLE=1`）THEN System SHALL 在拉取镜像前与停止容器前两次查询 `GET /api/v0/internal/busy-bots`，只要存在正在工作的 Bot 即刻以零副作用拒绝升级，绝不中断正在执行的任务。
4. WHEN 升级进入备份、停服与切版阶段 THEN System SHALL 严格遵守停机与备份顺序（**绝不先停 `worker` 再对已停容器执行 `pg_dump`**）：
   - 在个人内嵌 PG17 模式下，优先采用**维护模式在线备份**（先 `stop -t 30 computer` 并让 `worker` 排空新写，在 `worker` 与内嵌 PG17 仍运行时执行 `pg_dump` 导出至 `backups/postgres-<from>-before-<to>-<ts>-<uuid>.sql` 并登记台账，再以 `stop -t 60 worker` 优雅停机），或先停 `worker` 后通过**独立 PG-only 离线维护入口**（仅启 PG17、禁启 `botseat-daemon` 与自动迁移）执行离线 `pg_dump`；
   - 在外接 PG17（个人外接或企业外部 DB）模式下跳过破坏性本地 `dropdb/createdb` 流程；
   - 随后原子写入新配置并重启双核心容器校验 `/api/v0/health` 与预期版本；任一步失败则进入 `rolling-back` 阶段，追加失败诊断至 `update.log`，恢复旧 `compose.yaml`/`.env`/`compose.local.yaml`/`installation.json`，个人内嵌模式先停新栈、通过独立 PG-only 离线维护入口还原备份库（防止新版自动迁移污染还原），再重启旧版栈。
5. WHEN 单静态 CLI 需要随新版本自升级 THEN System SHALL 先将新版本 CLI 下载、校验并暂存，移交新版本执行后续升级并在新栈健康后完成原子替换（Windows 需等待 follower 退出再替换），同时通过后台常驻 `UpdateAgent`（macOS LaunchAgent、Linux systemd user service、Windows 隐藏进程）每 2 秒轮询 `POST /api/v0/internal/system/update-agent` 承接应用内触发的升级请求。

### 需求 5：双容器生命周期、日志、容器观测与安全卸载（对应 `FP-011`）

**用户故事：** 作为本地和远程运维人员，我希望通过简洁统一的命令启停、重启、查看日志/资源占用及卸载 BotSeat，且默认卸载绝不误删用户数据。

#### 验收标准

1. WHEN 执行 `botseat start` THEN System SHALL 校验账号已完成引导（除非允许未完成）、启动托管引擎（如适用）、校验端口无冲突且无外来服务占用，对已全部就绪的栈幂等跳过，否则执行双容器 `up --detach --remove-orphans --wait --wait-timeout 180` 并等待健康就绪，同时恢复自启与 `UpdateAgent`。
2. WHEN 执行 `botseat stop` THEN System SHALL 按 Compose `stop_grace_period` 同步传入停机超时（`docker compose stop -t 60` 对应 `worker` 60 秒、`computer` 30 秒）优雅停止双容器栈、停止并注销 `UpdateAgent`，同时保留全部容器、数据卷与安装配置。
3. WHEN 执行 `botseat restart [service]` THEN System SHALL 仅允许重启核心服务（`worker`、`computer`）及已显式启用的可选服务（`caddy`、`voice-local`），在持有操作锁下按对应超时重建或重启目标服务，并在涉及 `worker`/`computer` 时等待健康检查恢复，支持 `--json` 返回最新状态快照。
4. WHEN 执行 `botseat logs` 或 `botseat containers` THEN System SHALL 支持流式 `logs -f` 与脱敏 `logs --json --tail <10..1000>`（禁止 `--follow` 与 `--json` 同用，强制剔除 `.env` 密钥、代理口令、Authorization 头与常见 API Key）；`containers --json --stats` 返回双容器核心列表、实时 CPU/内存与按单一归属去重计算后的磁盘占用字节数。
5. WHEN 执行 `botseat uninstall` THEN System SHALL 在缺少 TTY 时要求显式 `--yes`；默认仅执行 `down --remove-orphans`、移除自启与 `UpdateAgent`、写入 `installation.json.uninstalledAt` 并完整保留数据卷与配置目录；仅在传入 `--purge` 时永久删除容器、数据卷、托管引擎与安装目录（桌面端调用时按需保留 CLI 载体）。

### 需求 6：模型服务商、模型切换、只读用量与所有者账号管理（对应 `FP-012`）

**用户故事：** 作为个人用户，我希望在命令行管理 AI 服务商凭据、自定义端点、默认推理模型与账号密码；作为企业员工，我希望 CLI 严守企业模型治理规则，仅展示本人只读 Token 用量。

#### 验收标准

1. WHEN 检测到当前进程环境或目标安装 `.env` 属于企业员工实例（以 `BOTSEAT_SERVER_KIND=enterprise_employee_instance` 为权威空间判定，或检测到非空 `BOTSEAT_HUB_URL` / `BOTSEAT_ENTERPRISE_ID` 等任一企业信号）THEN System SHALL 以 Fail-Closed 策略拒绝 `provider list/login/logout/add/remove`、`model`、`model list`、`model use`，返回错误码 `enterprise_model_managed_by_hub` 并退出 `2`，同时始终允许执行只读 `botseat model usage [--json]`。
2. WHEN 在个人空间执行 `provider` 命令 THEN System SHALL 支持 `list`、`login [id] [--auth oauth|api-key]`、`logout [id]`、`add <id> --name --base-url --api <openai-completions|openai-responses|anthropic-messages|google-generative-ai>` 及 `remove <id>`，并**严格禁止删除当前激活的服务商**。
3. WHEN 执行 `model` 命令 THEN System SHALL 支持 TTY 交互模型编辑器、`model list [provider]`、`model use <provider> <model> [--thinking off|minimal|low|medium|high|xhigh|max]`（校验模型支持对应思考档位）；执行 `model usage [--json]` 时仅通过严格白名单输出个人只读字段（`spaceMode`, `spaceId`, `status`, `totalTokens`, `inputTokens`, `outputTokens`, `windowLabel`, `updatedAt`），绝不泄露费用、预算、配额、模型路由或他人用量。
4. WHEN 执行 `botseat account update [--username <name>] [--password]` THEN System SHALL 通过安全隐藏输入或 stdin 通道调用 `worker` 内部 `owner-credentials` 更新凭据、同步更新 `installation.json.ownerUsername`，并触发吊销全部客户端登录会话。

### 需求 7：容器引擎治理（External / Lima / WSL2）与资源配额调整（对应 `FP-013`）

**用户故事：** 作为 macOS/Windows 本地部署用户与高级运维人员，我希望统一观测并管理外部 Docker 或托管 Lima/WSL2 引擎的启停、事务级升级回滚，以及精细调控容器与虚拟机的内存、CPU 与并发配额。

#### 验收标准

1. WHEN 执行 `botseat engine status [--json] [--engine auto|external|managed]` THEN System SHALL 探测并返回引擎类型（`external|managed-lima|managed-wsl`）、状态（`ready|stopped|needs-setup|unsupported`）、版本、Compose 版本、cgroup 版本与可用内存；对已有安装严格锁定既定 `engine.kind`，禁止静默切换。
2. WHEN 执行托管引擎生命周期命令 THEN System SHALL 支持 `engine start`、`engine stop`、`engine remove --purge-data`（仅允许在 `uninstalledAt` 已设置后执行）、`engine docker -- <args...>`（屏蔽宿主机 `DOCKER_HOST`/`DOCKER_CONTEXT`，支持 `compose` 自动拼接安装目录参数）以及 Windows 专属 `engine enable-wsl --yes`（记录 `deploy-state.json` 以承接提权或重启后继续部署）。
3. WHEN 执行 `botseat engine upgrade --version <v> --yes` 或 `botseat engine rollback --yes` THEN System SHALL 通过两阶段恢复日志 `engine-recovery.json`（`quiescing` → `replacing`）执行停服、卷清点与备份、旧引擎检查点、新引擎就绪与卷恢复、栈启动健康验证；任一阶段失败自动尝试回滚，若恢复日志残留未清除则阻断除 `engine rollback` 与只读查询外的一切变更命令。
4. WHEN 执行 `botseat resources status [--json]` 或 `botseat resources set` THEN System SHALL 强制校验所有边界：`computerMemory` ≥ 1 GiB、`desktopMemory` ≥ 1 GiB 且严格小于 `computerMemory`、`computerMemory ≤ 75% × engineMemory`、`computerCpu` 为 `1..hostCores`（0.5 步长）或 `none`/`unlimited`/`0` 且 `≤ engineCpu`、`workerConcurrency` ∈ `[1, 64]`、`engineMemory` ∈ `[2 GiB, hostMemory]`、`engineCpu` ∈ `[1, hostCores]`；将计算好的 `computerMemory` 同步写入 Compose `mem_limit` 与 `memswap_limit`（与 Linux `nsdelegate` 下 `Spec 007` PID 1 子组治理闭环）；修改 Windows `.wslconfig` 必须显式传 `--apply-wslconfig`；更新后按需仅重建受影响的 `computer` 或 `worker` 容器，失败自动回滚 `.env` 与 `compose.local.yaml`。

### 需求 8：网络代理、开机自启与 APNs 推送凭据管理（对应 `FP-014`）

**用户故事：** 作为处于受限网络环境或运营移动推送的用户，我希望安全配置容器与引擎代理、管理托管引擎开机自启，并零重启热更新 APNs 推送签名私钥。

#### 验收标准

1. WHEN 执行 `botseat proxy set --config-stdin [--yes] [--json]` THEN System SHALL 从 stdin 读取 `LocalProxyUpdate` JSON，自动合并强制 `NO_PROXY` 清单（包含 `127.0.0.1,localhost,::1,worker,computer,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,host.docker.internal`），将容器侧回环代理主机映射为引擎宿主机地址（`managed-lima` → `host.lima.internal`，`managed-wsl` → 宿主机网关 IP，`external` → `host.docker.internal`），必要时写入托管引擎 Docker daemon drop-in 并重建 `worker` 与 `computer`；任一步失败完整回滚 `proxy.json`、`.env`、drop-in 与容器；执行 `proxy test --config-stdin --json` 时完成 `proxy-tcp`、`model-api`、`github`、`registry` 4 项探测（支持 HTTP/HTTPS/SOCKS5）并脱敏返回。
2. WHEN 执行 `botseat autostart status [--json]` 或 `botseat autostart set --enabled <true|false> [--json]` THEN System SHALL 对托管引擎注册或移除宿主机登录自启项（macOS LaunchAgent `com.botseat.managed-engine`、Windows 计划任务 `BotSeat-ManagedEngine`）并更新 `installation.json.autostart`；对 `external` 引擎返回 `serviceSupported: false` 与明确说明。
3. WHEN 执行 `botseat notifications configure`（支持 `--config <json>` 或 `--key-file <p8> --key-id --team-id --topic`）或 `notifications status` THEN System SHALL 限制文件大小 ≤ 32 KiB、本地校验私钥与字段格式后通过内部控制面 `PUT /api/internal/server-settings/notifications` 加密落盘（查询走 `GET`、清除走 `DELETE`），实时生效无需重启容器，输出时仅打印白名单元数据、绝不回显私钥。

### 需求 9：远程访问多模式与 Tailscale 私有 HTTPS（对应 `FP-015`）

**用户故事：** 作为需要在手机和异地电脑安全访问私有 BotSeat 实例的用户，我希望通过向导或 `botseat tailscale` 命令一键启用加密远程访问，同时绝不意外将服务暴露到公网。

#### 验收标准

1. WHEN 在 `setup` 中配置远程访问 THEN System SHALL 支持全部 6 种访问模式（`local`、`private`、`tailscale`、`https` 内置 Caddy、`proxy` 外部反代、`http` 明文测试），并在 `https`/`proxy`/`tailscale` 模式下强制 `BOTSEAT_BIND_HOST=127.0.0.1`、`BOTSEAT_VIEWER_BIND_HOST=127.0.0.1` 与 `https://` 公开地址。
2. WHEN 执行 `botseat tailscale enable [--https-port <1..65535>] [--json]` THEN System SHALL 仅允许在 `external` 引擎且已完成账号引导的安装上运行，检查 Tailscale 在线与 HTTPS 证书能力，**严禁启用 Tailscale Funnel**，检测到 `AllowFunnel` 或 `Foreground` 或其他路由冲突时直接拒绝覆盖；创建或复用私有 Serve 映射后登记自管路由至 `tailscale-routes.json`，并验证 DNS、TLS 证书与端点健康；任一步失败自动清理新建路由、恢复旧 `.env` 与容器栈且绝不静默降级为 HTTP。
3. WHEN 执行 `botseat tailscale disable [--json]` 或 `botseat tailscale status [--json]` THEN System SHALL 仅移除未被外部篡改的 BotSeat 自管路由，完整保留复用的用户自有路由与外部修改的路由并报告冲突；当启用态或残留自管路由存在问题时以退出码 `2` 退出。

### 需求 10：升级前自动备份、磁盘维护与安全镜像回收（对应 `FP-016`）

**用户故事：** 作为长期运行 BotSeat 实例的管理员，我希望每次升级自动保留数据库回滚点并回收旧版本废弃镜像以防止磁盘被填满，同时绝不误删手工备份或任何仍在使用的容器/镜像。

#### 验收标准

1. WHEN 维护路径检查运行 THEN System SHALL 校验安装目录、`backups/` 及台账文件各路径分量均无符号链接（`realpath == path` 且非 symlink），否则安全跳过维护并打印警告，绝不执行删除。
2. WHEN 个人内嵌 PG17 模式升级成功并执行备份清理 THEN System SHALL 依据 `backup-retention.json` 仅处理升级器显式登记、有效非空且 `nlink == 1` 的顶层 `.sql` 文件，默认保留最新 `3` 份（可由 `BOTSEAT_BACKUP_RETENTION_COUNT` 覆盖，`0` 表示全部保留）及当前回滚点；手工备份、未登记文件与子目录永不触碰；升级失败绝不删除任何备份。
3. WHEN 升级健康验证与 CLI 替换全部完成后执行旧镜像清理 THEN System SHALL 通过 `image-retention.json` 与专属标签 `botseat-retention-<uuid>:<sha256>` 保护当前栈（`current`）与上一正常栈（`rollback`）全部镜像，仅按未强制 `docker image rm` 逐个回收不再被任何运行/已停容器引用且无额外人工标签的已退役自有镜像，**严禁调用 `docker system prune` 或 `--force`**。
4. WHEN 用户从老安装升级至双容器新架构或需要跨机迁移/全量冷备份 THEN System SHALL 严禁直接复用旧 `botseat_postgres` 卷（检测到旧库标志表必须 Fail-Closed 终止并提示迁移命令），提供完整的老安装 CLI 自动迁移命令流程：从旧安装导出 `Portable Archive v1`（`botseat migrate export --output <archive>`）→ 初始化全新 `botseat_worker_pg` 卷 → 导入 `Portable Archive v1`（`botseat migrate import --archive <archive>`，支持同密钥校验或 `--source-secret-stdin` 换密钥重加密）→ 核对 83 表行数与序列高水位后切入双容器栈，同时保持与托管引擎 `botseat engine docker -- ...` 流式备份的兼容衔接。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 在目标平台执行 `botseat --version` 或 `botseat --help` THEN System SHALL 在 `< 20 ms` 内冷启动完成退出（不含容器引擎子进程耗时）。
2. WHEN 编译发布单静态二进制（strip + LTO）THEN System SHALL 将单平台二进制体积控制在 `≤ 15 MiB`，且只读 `status` 命令全部子进程探针具备严格超时上限（单探针 ≤ 10–15 s），不发生无限挂起。

### 非功能需求 2：可靠性

1. WHEN 写入任何关键配置文件（`.env`、`compose.yaml`、`compose.local.yaml`、`installation.json`、`proxy.json`、`update-state.json`、`tailscale-routes.json`、`engine-recovery.json`）THEN System SHALL 一律采用“同目录临时文件 + 权限 `0600` + `fsync` + 原子 `rename`”，避免崩溃留下半截损坏文件。
2. WHEN 两个写操作并发执行（`bootstrap` / `update` / `start` / `stop` / `restart` / `resources set` / `proxy set` / `tailscale enable` / `engine upgrade` / `uninstall`）THEN System SHALL 通过进程存活感知的互斥目录锁 `update.lock` 串行化，自动回收已死亡进程遗留的过期锁。
3. WHEN 升级、代理变更、资源调整、Tailscale 切换或托管引擎升级中途失败 THEN System SHALL 严格执行事务回滚并向用户明确报告恢复结果与日志位置。

### 非功能需求 3：可维护性

1. WHEN 输出任何日志、错误消息、JSON 事件或容器日志抓取结果 THEN System SHALL 统一经过敏感信息脱敏器（覆盖明文密码、`.env` 密钥、代理 URL 凭据、`Authorization` 头与 `sk-`/`ghp_`/`github_pat_` 等令牌模式）。
2. WHEN 编写双容器编排与平台引擎适配代码 THEN System SHALL 通过 `CommandRunner` 与 `EngineProvider` Trait 抽象全部外部进程与系统调用，确保 100% 业务逻辑可在无真实 Docker/Lima/WSL2 环境下通过确定性单测与黑盒集成测试覆盖。

## 成功定义

- Linux / macOS / Windows 单静态 `botseat` 二进制均编译通过，冷启动 `< 20 ms`，单文件体积 `≤ 15 MiB`；
- `FP-007` ～ `FP-016` 全部 10 项对账条目均有对应自动化单测与 CLI 黑盒 E2E 验证，验证覆盖：双容器（`worker` + `computer`）个人内嵌 PG17 与企业外部 DB 零启 PG17、凭据零泄露、退出码精确匹配、升级断线重连与失败自动回滚、引擎两阶段恢复、企业守卫 Fail-Closed、Tailscale 禁 Funnel、磁盘与镜像零误删；
- 与 `Spec 001`、`Spec 002`、`Spec 011`、`Spec 012` 的接口与文件格式契约 100% 对齐无冲突。
