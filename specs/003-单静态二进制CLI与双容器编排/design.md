# 设计文档 - 单静态二进制 CLI 与双容器编排

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录（开发中增量指引）**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md) §3.1：
> 1. **按 `--sandbox` / `BOTSEAT_SANDBOX_PROVIDER` 模式编排**：`docker`（默认双容器 `worker` + `computer`）、`none` 或云沙箱（`e2b`/`daytona`/`boat`/`wuying`）采用 `COMPOSE_PROFILES=worker-only` 仅启单 `worker` 容器、`local-vm`（macOS 26+ Apple Silicon）启动 `worker` 并探测宿主机 Apple `container` CLI；
> 2. **健康与生命周期按沙箱模式自适应**：当 `BOTSEAT_SANDBOX_PROVIDER != docker` 时，`status`/`doctor`/`start`/`stop`/`restart`/`update` 不再将缺失本地 `computer` 容器判为失败；
> 3. **清理旧版 OutcomeGo Hub 兼容**：`SpaceEnvResolver` 与 `guards::enterprise` 移除 `OUTCOMEGO_*` 历史前缀回退，统一仅认 `BOTSEAT_*`。

## 1. 概述

### 1.1 目标

- 使用纯 Rust 在 `crates/botseat-cli` 实现跨平台单静态二进制 `botseat`，冷启动 `< 20 ms`、单文件 `≤ 15 MiB`、零脚本运行时依赖；
- 面向 **极简双核心容器架构（默认严格 2 容器：`worker` + `computer`；按需显式启用可选 `caddy` 公网自动 HTTPS 或 `voice-local` 个人离线语音）** 重构 Compose 编排、健康探针、日志抓取、容器观测、资源调整、代理注入与升级回滚流程，彻底去除原 `postgres`、`migrate`、`computer-memory-init` 及 4 个 `*-init` 历史服务依赖；
- 解决 Linux `nsdelegate` 限制：由 CLI 按 75% 宿主机/引擎内存计算上限并直接写入 Compose `mem_limit` 与 `memswap_limit`（等值禁 swap），由 `computer` 容器内 Rust PID 1（`botseat-box-init`）校验根上限并管理 `supervisor`/`desktops` 子组（与 `Spec 007` 闭环）；
- 统一空间与数据库解析器：仅由 `BOTSEAT_SERVER_KIND` 判空间模式（删除 `BOTSEAT_SPACE_MODE`），`BOTSEAT_DB_MODE` 仅决定数据库位置（个人空间默认内嵌 PG17 挂新卷 `botseat_worker_pg`，也允许外接 PG17；企业空间任一企业信号存在而外部 DB 不完整时，在触碰数据目录与 `initdb` 前 Fail-Closed 终止）+ **CLI 层 Fail-Closed 拦截全部企业模型/服务商修改命令**；
- 完整继承并硬化现有 BotSeat CLI 的桌面端集成协议（`bootstrap` stdin JSON + `--json-progress` NDJSON）、持久化升级与回滚状态机、托管引擎（Lima / WSL2）两阶段升级恢复事务、Tailscale 私有 HTTPS 治理与磁盘安全维护台账。

### 1.2 覆盖需求

- `requirements.md` 需求 1（`FP-007`）、需求 2（`FP-008`）、需求 3（`FP-009`）、需求 4（`FP-010`）、需求 5（`FP-011`）、需求 6（`FP-012`）、需求 7（`FP-013`）、需求 8（`FP-014`）、需求 9（`FP-015`）、需求 10（`FP-016`）
- `requirements.md` 非功能需求 1–3

### 1.3 技术约束

- **语言与编译**：Rust Edition 2024（MSRV `1.86+`），复用 `crates/botseat-core`（共享枚举、空间守卫规则、版本比较、错误码），不依赖 `botseat-db`/`botseat-server` 运行时实现
- **核心 Crate 选型**（全部符合 `deny.toml` 宽松许可）：
  - CLI 解析与补全：`clap`（derive + 自定义参数校验与模糊命令纠错）
  - 异步与网络：`tokio`（`rt-multi-thread` 轻量特征或 `current_thread` 按需）、`reqwest`（`rustls-tls` 零 OpenSSL 系统依赖）、`tokio-rustls`（代理与 TLS 证书探针）
  - 密码学与校验：`sha2`、`hex`、`rand`、`ed25519-dalek` / Sigstore 验证器（验证 `.sigstore.json` 证书身份与透明日志）
  - 序列化与正则：`serde`、`serde_json`、`serde_yaml`（仅用于校验 Compose 拓扑）、`semver`
  - 终端交互：`console` / `dialoguer`（TTY 隐藏输入与交互式向导）
- **发布构建目标**：`x86_64-unknown-linux-musl`、`aarch64-unknown-linux-musl`、`aarch64-apple-darwin`、`x86_64-apple-darwin`、`x86_64-pc-windows-msvc`，开启 `lto = "thin"`、`codegen-units = 1`、`strip = true`

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    User["终端用户 / SSH 管理员"]
    Desktop["Tauri v2 桌面端 (Spec 012)\nstdin JSON + --json-progress"]

    subgraph CLI["crates/botseat-cli (单静态二进制 botseat)"]
        Parser["cli::args & i18n\n命令解析 / 中英文双语 / 拼写纠错"]
        Guards["guards::enterprise & lock\n企业守卫 / 互斥目录锁 / 恢复阻塞检查"]
        Ops["commands::*\ninstall/setup/bootstrap/status/doctor\nupdate/start/stop/restart/logs/containers\nprovider/model/account/resources/proxy\nautostart/notifications/tailscale/uninstall"]
        Engine["engine::EngineProvider\n├── ExternalEngine (本地 Docker)\n├── ManagedLimaEngine (macOS 13.5+)\n└── ManagedWslEngine (Windows x64)"]
        Compose["compose::ComposeProject\n双核心容器编排 (worker 60s + computer 30s)\n可选按需: caddy (https) / voice-local"]
        Release["release::Verifier\nSHA256SUMS + Sigstore + 镜像源测速"]
        Updater["update::DurableWorker & UpdateAgent\n后台升级状态机 / 在线或PG-only备份 / 回滚 / 台账维护"]
        Redactor["security::Redactor\n全路径密钥与口令脱敏"]
    end

    subgraph Stack["默认双核心容器运行时 + 按需可选"]
        Worker["容器 1: worker (stop_grace_period=60s)\n(API + Worker + 迁移 + 个人内嵌 PG17[botseat_worker_pg] / 外接 0 启 PG17)"]
        Computer["容器 2: computer (stop_grace_period=30s)\n(Compose mem_limit/memswap_limit 75% + botseat-box-init PID 1 管理 supervisor/desktops)"]
        Optional["按需可选容器 (显式 Profile)\ncaddy (https) / voice-local (个人离线语音)"]
    end

    HostSvc["宿主机集成\nLaunchAgent / systemd user / Task Scheduler\nTailscale CLI / .wslconfig"]

    User & Desktop --> Parser --> Guards --> Ops
    Ops --> Engine --> Compose
    Ops --> Release
    Ops --> Updater
    Ops --> HostSvc
    Ops -.控制面 HTTP (127.0.0.1:BOTSEAT_API_PORT -> 容器 BOTSEAT_PORT).-> Worker
    Compose --> Worker & Computer & Optional
    Ops & Updater --> Redactor
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `cli::args` / `i18n` | 全量 41 个子命令解析、参数合法性校验、中英文双语翻译、编辑距离拼写建议 | `argv`、`BOTSEAT_LANGUAGE` | `CliCommand` 或 `CliError(exit_code)` |
| `config::paths` / `manifest` | 安装目录解析、原子文件读写（`0600` + `fsync` + `rename`）、`.env` 读写、`installation.json` 校验 | `--dir`、环境变量、文件内容 | `InstallationPaths`、`InstallationManifest` |
| `guards::enterprise` | 联合检查进程环境与 `.env`，Fail-Closed 拦截企业空间模型写操作与宿主机凭据导入 | 进程环境 + `InstallationPaths` | `SpaceMode` 或 `EnterpriseGuardError(exit=2)` |
| `guards::lock` | 目录锁 `update.lock/owner.json` 抢占、存活检测与僵死锁清理；`engine-recovery.json` 阻断检查 | `InstallationPaths` | RAII `LockGuard` |
| `engine::*` | `EngineProvider` 抽象（`external` / `managed-lima` / `managed-wsl`）、探测、启停、资源调整、两阶段升级回滚 | `CommandRunner`、操作参数 | `EngineDetection`、受管 Docker/Compose 调用 |
| `compose::stack` | 双容器 Compose 调用组装、端口冲突与外来服务检测、服务状态解析、`stats`/`df` 去重磁盘统计 | `ComposeTarget`、`.env` | 服务快照、健康结论、命令退出状态 |
| `commands::bootstrap` | 无交互 8 阶段部署、stdin 凭据解析、NDJSON 进度流、取消标记监听与首装失败回滚 | stdin JSON、`AbortSignal` | NDJSON 事件流 + 标准退出码 |
| `commands::status_doctor` | 纯只读 `status`/`health` 与深度 `doctor`（宿主机/双容器/DB/队列/Computer/通知/存储/转写/短推理） | `InstallationPaths`、`CommandRunner` | 人类可读报告或 JSON 快照 |
| `update::durable` | 独立 `detached` 升级工作进程、断线附着回放、`--when-idle` 门禁、备份与回滚状态机、CLI 自升级 | `UpdateOptions`、`job_id` | `update-state.json`、`update-events.jsonl`、`@@BOTSEAT_UPDATE@@` |
| `update::agent` | 后台常驻更新代理（LaunchAgent / systemd user / Windows 隐藏进程），每 2 秒轮询本机控制面 | 控制面响应 `ServerUpdateRequest` | 受控触发 `botseat update --when-idle --json-progress` |
| `commands::network` | `proxy`（stdin JSON、回环映射、drop-in、4 项探针）、`tailscale`（禁 Funnel、路由台账、回滚） | stdin JSON / 选项 | 脱敏配置状态与探测报告 |
| `maintenance::disk` | 符号链接守卫、`backup-retention.json` 备份保留（默认 3 份）、`image-retention.json` 安全镜像回收 | `InstallationPaths`、镜像 ID 集 | 清理结果与告警 |

### 2.3 关键流程

#### 2.3.1 统一空间/DB 解析、双核心容器拓扑、卷属主责任与 `nsdelegate` 内存闭环

1. **统一空间与数据库解析器（消除二义性，Fail-Closed）**：
   - **空间模式唯一真源**：CLI 与 `worker` PID 1 统一调用 `botseat-core::SpaceEnvResolver`（同时识别标准 `BOTSEAT_*` 与旧前缀 `OUTCOMEGO_*` 回退），只按 `BOTSEAT_SERVER_KIND`（回退 `OUTCOMEGO_SERVER_KIND`，`personal` 默认 | `enterprise_employee_instance`）判定空间模式，**彻底删除 `BOTSEAT_SPACE_MODE`**；同时把非空 `BOTSEAT_HUB_URL`/`OUTCOMEGO_HUB_URL`、`BOTSEAT_ENTERPRISE_ID`/`OUTCOMEGO_ENTERPRISE_ID`、`BOTSEAT_HUB_INSTANCE_TOKEN`/`OUTCOMEGO_HUB_INSTANCE_TOKEN` 视为企业信号。
   - **数据库位置唯一真源**：`BOTSEAT_DB_MODE`（`embedded` | `external`）仅决定数据库位置。
     - **个人空间（`BOTSEAT_SERVER_KIND=personal` 且无任何企业信号）**：默认 `BOTSEAT_DB_MODE=embedded`（内嵌 PG17，挂载新卷 **`botseat_worker_pg`**），**也允许显式配置 `BOTSEAT_DB_MODE=external` + 外部 `DATABASE_URL` 连接个人外接 PG17**；
     - **企业空间（`BOTSEAT_SERVER_KIND=enterprise_employee_instance` 或存在任一企业信号）**：强制要求 `BOTSEAT_DB_MODE=external` 且提供完整有效的外部 `DATABASE_URL`；若任何企业信号存在而外部 DB 配置缺失或不完整，CLI 与 `worker` PID 1 均在**触碰 `/data/postgres` 与调用 `initdb` 前 Fail-Closed 终止**，绝不静默回落内嵌库。
   - **端口映射分离**：宿主机对外端口由 `BOTSEAT_API_PORT`（默认 `8787`）控制，Compose 映射为 `${BOTSEAT_BIND_HOST:-127.0.0.1}:${BOTSEAT_API_PORT:-8787}:${BOTSEAT_PORT:-8787}`，容器内 `botseat-daemon` 统一监听 `BOTSEAT_PORT`（默认 `8787`）。
2. **默认严格 2 容器 + 按需可选容器 + 停机时序**：
   - 默认核心部署（`COMPOSE_PROFILES=direct`）严格仅启动 **2 个容器**：**`worker`**（Compose 写死 `stop_grace_period: 60s`）与 **`computer`**（Compose 写死 `stop_grace_period: 30s`）。CLI 的 `botseat stop`、升级/重启/卸载停服均同步传入 `docker compose stop -t 60`（单停 `computer` 传 `-t 30`），确保与 `Spec 004` PID 1 停机预算严格匹配、绝不提前 `SIGKILL`。
   - **`caddy`**（仅 `BOTSEAT_ACCESS_MODE=https`、`COMPOSE_PROFILES=https` 公网自动 HTTPS）与 **`voice-local`**（仅个人离线语音、`COMPOSE_PROFILES=voice-local`）均为显式按需可选 Profile 容器，未启用时 0 进程、0 拉取。
3. **Linux `nsdelegate` 内存上限闭环**：
   - 在启用 `nsdelegate` 的 Linux 宿主机上，内核拒绝容器在私有 cgroup 命名空间内直接写根 `/sys/fs/cgroup/memory.max`。因此由 CLI 按宿主机/引擎可用内存的 **75%** 计算上限（结合 `resources set` 配额约束），直接将 `mem_limit` 与等值的 `memswap_limit`（禁用 swap）写入 `compose.yaml` / `compose.local.yaml`；`computer` 容器内 `botseat-box-init`（`Spec 007`）启动后仅校验根上限为有限值并创建/限制 `supervisor` 与 `desktops` 子组，实现全平台一致闭环。
4. **个人内嵌 PG17 新卷隔离与老安装迁移防呆**：
   - 个人内嵌 PG17 必须挂载全新命名卷 **`botseat_worker_pg`**，**严禁直接复用旧版 `botseat_postgres` 卷**。`worker` 启动与 CLI 升级检查一旦在数据卷中检测到旧版 Prisma/v1 标志表（如 `_prisma_migrations` 或旧 119 模型标志表），立即 **Fail-Closed 终止**，并打印老安装迁移命令引导：
     ```bash
     # 1. 从旧安装在线/离线导出 Portable Archive v1（含 83 表对应 JSONL + assets + /workspace + manifest.json 逐文件 SHA-256）
     botseat migrate export --output ./botseat-migration.tar.zst
     # 2. 切换至双容器新配置（使用全新空卷 botseat_worker_pg）并导入（换密钥时加 --source-secret-stdin）
     botseat migrate import --archive ./botseat-migration.tar.zst
     # 3. 验证 83 表行数与序列高水位无误后启动新双容器栈；旧卷 botseat_postgres 保持不动直至用户确认清理
     botseat start && botseat doctor
     ```
5. **双容器完整卷挂载与属主责任表**：

| 命名卷 | 挂载目标与模式 | 属主初始化责任 | 用途与生命周期边界 |
| --- | --- | --- | --- |
| `botseat_worker_pg` | `worker`: `/data/postgres` (`rw`) | `worker` PID 1（`postgres` 用户，`0700`） | 个人内嵌 PG17 专用新卷；**严禁复用旧 `botseat_postgres`**；外接 DB 模式不初始化、不写入 |
| `botseat_assets` | `worker`: `/data/assets` (`rw`) | `worker` PID 1（`botseat` 用户，`0700`） | SHA-256 内容寻址附件存储 |
| `botseat_agent_data` | **双挂**：`worker`: `/data/agent-data` (`rw`)；`computer`: `/home/box/agent-data` (`rw`) | 共享固定 UID/GID 契约（`worker` 与 `computer` `botseat-box-init` 协同初始化权限） | Bot 持久化技能、模板与共享运行时数据目录 |
| `botseat_workspace` | `computer`: `/workspace` (`rw`)；**`worker`: `/workspace:ro`（只读）** | `computer` `botseat-box-init`（`box` 用户） | Bot 与用户共享工作区；`worker` 只读挂载用于归档导出与文件校验，严禁越权写入 |
| `botseat_voice_models` | **`worker`: `/voice-models:ro`（只读）**；按需 `voice-local`: `/voice-models` (`rw`) | `voice-local`（启用时）或模型预置步骤 | 个人离线语音 ASR/TTS 模型目录 |
| `botseat_computer_home` | `computer`: `/home/box` (`rw`) | `computer` `botseat-box-init`（`box` 用户） | 虚拟电脑用户主目录、模型凭据与浏览器 Profile |
| `botseat_computer_local` | `computer`: `/usr/local` (`rw`) | `computer` `botseat-box-init` | 自装软件持久化前缀（`/usr/local/var/lib/botseat/`） |
| `botseat_box_store` | `computer`: `/var/lib/botseat-box` (`rw`) | `computer` `botseat-box-init` | 虚拟电脑运行状态与槽位元数据 |
| `caddy_data` / `caddy_config` | 按需 `caddy`: `/data`、`/config` (`rw`) | `caddy`（仅 `COMPOSE_PROFILES=https`） | 公网自动 HTTPS 证书与状态 |

#### 2.3.2 无交互 `bootstrap` 8 阶段流式部署与首装回滚

```mermaid
flowchart LR
    S0["读 stdin JSON\n(≤4KiB, 1.5s超时)"] --> S1["1. detect\n引擎/端口/磁盘/内存"]
    S1 --> S2["2. engine\n托管引擎就绪 (external跳过)"]
    S2 --> S3["3. release\n下载并验签 compose"]
    S3 --> S4["4. configure\n原子写 .env & compose"]
    S4 --> S5["5. pull\n测速拉取双容器镜像 & 能力探针"]
    S5 --> S6["6. start\ncompose up -d --wait"]
    S6 --> S7["7. health\n轮询 /api/v0/health"]
    S7 --> S8["8. owner\nstdin 注入账号 + 写 manifest"]
    S8 --> Done["emit result + exit 0"]
```

- 任一阶段出现取消信号或异常：若为首次安装（`fresh = true`），先尝试 `compose down`（若已启动）再恢复/删除本次创建的全部文件，确保无残留半安装态阻断重试。

#### 2.3.3 持久化升级与自动回滚状态机

1. **入口分流**：读取 `update-state.json` 与 `activeUpdateProcess()`；若已有存活工作进程：目标版本匹配则直接进入 `followUpdateJob()` 尾随回放 `update-events.jsonl`，版本冲突则报错退出；无活跃进程则生成 UUID v4 `jobId`，拉起 `detached` 子进程（环境变量 `BOTSEAT_UPDATE_WORKER_JOB=<jobId>`、输出重定向至 `0600` `update.log`）并由前台进入尾随模式。
2. **CLI 预升级接力**：若目标版本大于当前 `CLI_VERSION`，先下载校验新版单静态二进制至暂存路径，以相同 `jobId` 与晋升环境变量（`BOTSEAT_CLI_UPDATE_SOURCE/TARGET/VERSION/FOLLOWER_PID`）拉起新版 CLI 接管后续升级事务。
3. **核心升级事务（持有 `update.lock`）**：
   - `checking`：校验通道/降级规则 → 启动托管引擎（若已停）→ `--when-idle` 第一次忙碌检查；
   - `downloading`：下载并校验新 `compose.yaml` + `SHA256SUMS` + Sigstore 签名 → 写入 `compose.yaml.next` → 预检（磁盘 ≥ 4 GiB、引擎连通、`compose config --quiet`）→ 采集当前镜像集 `previousImages`；
   - `pulling`：拉取新版双容器镜像（托管引擎启用多源测速并写入镜像覆写文件）；
   - **最后空闲关口**：若 `--when-idle`，再次检查 `/api/v0/internal/busy-bots`，忙碌则清理 `compose.yaml.next` 零副作用退出；
   - `backing-up`：**严禁先停 `worker` 再对已停容器 `exec pg_dump`**。个人内嵌 PG17 模式严格对齐 [Spec 004 设计文档](../004-worker合并主进程与事件流/design.md#231-worker-容器双模式启动离线维护入口与-pid-1-60s-优雅停机fp-017) 的两种合规路径：① **维护模式在线备份（默认）**：先 `stop -t 30 computer` 切断沙箱侧写入、排空 `worker` 写入，在 `worker` 与内嵌 PG17 仍运行时执行 `docker compose exec -T worker pg_dump -U botseat -d botseat --clean --if-exists` 落盘校验并登记 `backup-retention.json`，随后再执行 `stop -t 60 worker`；② **独立 PG-only 离线维护入口（降级/离线路径）**：若在线 `exec` 不可用或处于完全离线维护，先停双容器再运行一次性维护命令 `docker compose run --rm --no-deps --entrypoint botseat-worker-init worker --pg-only-maintenance -- pg_dump -U botseat -d botseat --clean --if-exists`（仅拉起 PG17，禁启 `botseat-daemon` 与自动迁移）。外接 PG17（个人外接或企业外部库）跳过本地 `dropdb`/覆盖式备份，仅 `stop -t 60` 停服；
   - `restarting`：原子覆盖 `.env`、`compose.yaml`（含 `mem_limit`/`memswap_limit` 与 `stop_grace_period`）、镜像源覆写 → 执行双容器 `up --detach --remove-orphans --wait --wait-timeout 180`；
   - `verifying`：轮询 `/api/v0/health` 直至 `status == "ready"` 且 `release.releaseVersion == target` → 写入新 `installation.json`；
   - `updating-cli`：若存在暂存新版 CLI，等待 Windows follower 退出后原子替换当前可执行文件；
   - **成功收尾**：执行 `retainStackImages()` 与 `retainDatabaseBackups()` → 写入 `status: "complete"`；
   - **失败回滚（`rolling-back`）**：采集 `compose ps` 与 `worker` 最近 200 行日志追加至 `update.log` → `stop -t 60` 停掉故障新栈 → 恢复旧 `compose.yaml`/`.env`/`compose.local.yaml`/`installation.json` → 个人内嵌模式通过**独立 PG-only 离线维护入口**（`docker compose run --rm -T --no-deps --entrypoint botseat-worker-init worker --pg-only-maintenance -- psql -v ON_ERROR_STOP=1 -U botseat -d botseat`，stdin 喂入本次升级前 SQL 备份，仅启 PG17、禁自动迁移）还原刚才创建的 SQL 备份 → 重启旧栈并复验 `/api/v0/health` 报告最终恢复状态（若回滚自身失败则明确输出 `ROLLBACK_FAILED` 与人工恢复路径）。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 10

- `CommandRunner` Trait：封装所有同步/流式子进程执行（含超时、stdin 注入、环境清理与中断信号），生产实现 `SystemCommandRunner`，测试实现 `MockCommandRunner`。
- `EngineProvider` Trait：统一抽象 `ExternalEngine`、`ManagedLimaEngine`、`ManagedWslEngine`，提供 `detect()`、`ensure_ready()`、`docker()`、`compose_invocation()`、`memory_bytes()`、`cpu_cores()`、`stop()`、`remove()`、`apply_docker_proxy_drop_in()`、`checkpoint()`、`replace_engine()`、`restore_engine()`。
- `UpdateTransaction` 与 `EngineUpgradeTransaction`：两套独立的崩溃安全状态机，分别由 `update-state.json` 和 `engine-recovery.json` 持久化。
- `SensitiveRedactor`：全局统一脱敏管线，贯穿 `bootstrap` 日志、NDJSON 事件、`logs --json`、`proxy test` 与 `CliError` 输出。

### 3.2 数据结构

覆盖需求：1、2、3、4、5、7、8、9、10（完整协议字段与示例见 [docs/cli-contract.md](docs/cli-contract.md)）

#### 3.2.1 `InstallationManifest`（`installation.json`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `schemaVersion` | `u32` | 是 | 结构版本 | 固定为 `1` |
| `repository` | `String` | 是 | 发布仓库（默认 `jingyi0605/BotSeat`） | `owner/repo` |
| `version` | `String` | 是 | 当前已安装版本 | 合法 SemVer |
| `composeUrl` | `String` | 是 | 当前安装对应的 Compose 发布地址 | HTTPS URL |
| `installedAt` / `updatedAt` | `String` | 是 | 安装与最近更新时间 | RFC 3339 UTC |
| `uninstalledAt` | `Option<String>` | 否 | 保留数据卸载时间 | 存在时允许 `engine remove --purge-data` |
| `projectName` | `Option<String>` | 否 | Compose 项目名（默认 `botseat`） | `^[a-z0-9][a-z0-9_-]{0,62}$` |
| `ownerUsername` | `Option<String>` | 否 | 已完成引导的所有者用户名 | 空时 `start` 与 `tailscale` 拒启 |
| `engine` | `InstallationEngine` | 是 | `{ kind, name?, version?, assetVersion?, createdAt? }` | `kind` 写入后不可变更 |
| `autostart` | `Option<{ enabled: bool }>` | 否 | 托管引擎开机自启开关 | 默认 `true` |

#### 3.2.2 `PersistedUpdateState`（`update-state.json` / `update-events.jsonl`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `schemaVersion` | `u32` | 是 | 状态结构版本 | 固定为 `1` |
| `jobId` | `String` | 是 | 本次升级任务 ID | UUID v4 |
| `sequence` | `u64` | 是 | 同任务内单调递增事件序号 | 从 `0` 递增 |
| `workerPid` | `Option<u32>` | 否 | 后台工作进程 PID | 用于存活探测 |
| `status` | `String` | 是 | `running` / `complete` / `error` | 枚举值 |
| `phase` | `String` | 是 | `checking` / `downloading` / `backing-up` / `pulling` / `restarting` / `verifying` / `updating-cli` / `rolling-back` / `complete` / `error` | 枚举值 |
| `fromVersion` / `targetVersion` | `String` / `Option<String>` | 是/否 | 升级前/目标版本 | SemVer |
| `message` | `String` | 是 | 当前阶段用户可读描述 | 已脱敏 |
| `backupPath` | `Option<String>` | 否 | 本次升级前数据库备份绝对路径 | 仅个人内嵌模式 |
| `startedAt` / `updatedAt` | `String` | 是 | 开始与最新更新时间 | RFC 3339 UTC |

### 3.3 接口契约

覆盖需求：1 ～ 10（全部 41 个子命令参数与 JSON Schema 详见 [docs/cli-contract.md](docs/cli-contract.md)）

#### 3.3.1 CLI → `worker` 内部控制面调用

- 类型：本机回环 HTTP（`http://127.0.0.1:<BOTSEAT_API_PORT>`），禁用 HTTP 重定向（`redirect = none`），携带 `Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`
- 关键端点：
  - `GET /api/v0/health`（免鉴权，返回 `status`, `runtime.{database,queue,computer,inference}`, `release.releaseVersion`）
  - `GET /api/v0/internal/busy-bots`（`--when-idle` 忙碌门禁）
  - `POST /api/v0/internal/system/update-agent`（后台更新代理每 2 秒心跳与领取 `ServerUpdateRequest`）
  - `GET /api/v0/internal/workspace/token-usage`（`model usage` 只读个人用量查询，字段经严格白名单过滤）
  - `GET/PUT/DELETE /api/internal/server-settings/notifications`（APNs 配置状态读取、热更新与清除）
  - `GET/PUT /api/v0/internal/inference/*`（个人空间模型/服务商目录、OAuth/API Key 登录、自定义服务商管理与模型校验）
- 容器内一次性指令（严格对齐 [Spec 004 设计文档](../004-worker合并主进程与事件流/design.md#231-worker-容器双模式启动离线维护入口与-pid-1-60s-优雅停机fp-017)，仅通过 `docker compose exec -T worker` + stdin 传参，或离线维护 `docker compose run --rm --no-deps --entrypoint botseat-worker-init worker`）：
  - `botseat-daemon owner-credentials`（仅从 stdin 接收 `{ "operation": "setup"|"update", "username", "password" }`，用户名长度 `3..=30`）
  - 在线维护模式备份（仅 `BOTSEAT_DB_MODE=embedded`）：`docker compose exec -T worker pg_dump -U botseat -d botseat --clean --if-exists`
  - 离线 PG-only 维护备份（仅 `BOTSEAT_DB_MODE=embedded`，禁启 daemon 与自动迁移）：`docker compose run --rm --no-deps --entrypoint botseat-worker-init worker --pg-only-maintenance -- pg_dump -U botseat -d botseat --clean --if-exists`
  - 离线 PG-only 维护还原（仅 `BOTSEAT_DB_MODE=embedded`，stdin 喂入备份 SQL）：`docker compose run --rm -T --no-deps --entrypoint botseat-worker-init worker --pg-only-maintenance -- psql -v ON_ERROR_STOP=1 -U botseat -d botseat`
  - `botseat migrate export` / `botseat migrate import`：直连外接 PG17 或通过 `botseat-worker-init --pg-only-maintenance` 临时回环桥接内嵌 PG17，调用 `botseat-db` 原生 `Portable Archive v1`（JSONL + SHA-256 资产清单）完成跨版本迁移与全量导出/导入。

#### 3.3.2 桌面端 ↔ CLI 进程协议

- 凭据注入：`botseat bootstrap --json-progress` 仅读 stdin JSON，stdout 逐行输出 `DeployProgressEvent` NDJSON；支持 `BOTSEAT_BOOTSTRAP_CANCEL_FILE` 优雅取消；
- 代理注入：`botseat proxy set --config-stdin --json` 与 `proxy test --config-stdin --json` 仅读 stdin `LocalProxyUpdate` JSON；
- 升级流式汇报：`botseat update --json-progress` 与 `botseat status --json-progress` 输出带固定前缀 `@@BOTSEAT_UPDATE@@` 的单行 JSON；
- 版本校验：桌面端通过 `BOTSEAT_DESKTOP_CLI_VERSION` 校验内置 CLI 版本一致，通过 `BOTSEAT_DESKTOP_CLI_PREPARE` 请求载体准备路径。

## 4. 数据与状态模型

### 4.1 安装目录文件布局（全部敏感文件 `0600`，目录 `0700`）

| 路径 | 用途 | 写入策略 |
| --- | --- | --- |
| `compose.yaml` | 经验签的双核心容器编排文件（`worker` 60s + `computer` 30s + 按需 `caddy`/`voice-local`，含 `mem_limit`/`memswap_limit`） | 原子写入 `0600` |
| `compose.local.yaml` | 本地资源配额覆写（`computer` `mem_limit`/`memswap_limit`/`cpus`） | 原子写入 `0600` |
| `compose.yaml.images-<hash>.json` | 托管引擎多源测速镜像覆写（按 Compose 内容哈希隔离，回滚不污染） | 原子写入 `0600` |
| `.env` | 端口、访问模式、数据库模式（`embedded`/`external`）、4 个 64 位十六进制密钥、资源配额、代理与更新通道 | 原子写入 `0600` |
| `installation.json` | 安装元数据、已锁定引擎类型、所有者用户名、自启开关 | 原子写入 `0600` |
| `proxy.json` | 代理模式、主机端口、凭据与 `noProxy` 配置 | 原子写入 `0600` |
| `tailscale-routes.json` | BotSeat 自管 Tailscale Serve 路由所有权记录 | 原子写入 `0600` |
| `update-state.json` / `update-events.jsonl` / `update.log` | 持久化升级状态、事件流与详细日志 | 原子写 / 追加 `0600` |
| `update.lock/owner.json` | 写操作互斥锁与持有进程 PID | `mkdir 0700` 原子创建 |
| `update-agent.lock/pid` & `update-agent-request.json` | 后台更新代理单实例锁与已受理请求日志（防重启重复执行） | 原子写入 `0600` |
| `engine-recovery.json` & `engine-backup-<rand>/` | 托管引擎升级两阶段恢复日志与卷/检查点备份目录 | 原子写入 `0600` |
| `deploy-state.json` | Windows WSL2 等待提权/重启的部署续接状态 | 原子写入 `0600` |
| `backups/` + `backup-retention.json` | 个人内嵌 PG17 升级前 SQL 备份与受管台账 | 目录 `0700`，文件 `0600` |
| `image-retention.json` | 当前/回滚镜像受管台账（配合 `botseat-retention-<uuid>` 标签） | 原子写入 `0600` |
| `logs/bootstrap-<ts>-<uuid>.log` | 脱敏部署日志（单文件 ≤ 10 MiB，自动保留最新 5 份） | `O_CREAT|O_EXCL 0600` |

### 4.2 状态流转

#### 4.2.1 托管引擎升级恢复状态机（`engine-recovery.json`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `None`（无日志） | 引擎正常，无待恢复事务 | 初始态或升级/回滚完成删除日志 | `engine upgrade` 完成 `prepare` 资产预下载与卷清点后创建日志进入 `quiescing` |
| `quiescing` | 正在停栈、备份数据卷与旧引擎检查点 | 写入 `engine-recovery.json { phase: "quiescing", backup }` | 备份与检查点完成，原子更新为 `replacing`；若失败则无需还原引擎镜像，直接重拉原栈并删日志 |
| `replacing` | 已替换托管引擎并正在恢复卷与验证健康 | 原子写入 `phase: "replacing"` | 新引擎验证通过并更新 `installation.json.engine.assetVersion` 后删日志；若失败则自动触发 `restoreEngine()` + 重启验证，自动恢复仍失败则保留日志进入“待人工回滚态” |
| 待人工回滚态（日志残留） | 上次引擎升级自动恢复失败 | `engine-recovery.json` 存在 | 阻断全部变更命令，直至执行 `botseat engine rollback --yes` 恢复旧引擎并通过健康检查后删除日志 |

#### 4.2.2 持久化升级状态机（`PersistedUpdateState`）

| 状态（`phase`） | `status` | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `checking` | `running` | 抢占 `update.lock` 成功 | 校验版本/通道与首次空闲门禁通过进入 `updating-cli` 或 `downloading`；冲突/忙碌进入 `error` |
| `updating-cli` | `running` | 新版本高于当前 CLI（首次拉起新版交接，或新栈就绪后正式替换） | 交接新版进程或完成原子替换 |
| `downloading` | `running` | 开始下载发布清单 | 通过 Compose 校验 + SHA-256 + Sigstore 与磁盘/引擎预检进入 `pulling` |
| `pulling` | `running` | 开始拉取新版双容器镜像 | 镜像就绪且第二次 `--when-idle` 通过进入 `backing-up` |
| `backing-up` | `running` | 已停业务容器 | 个人模式完成 `pg_dump` 落盘登记（企业模式跳过本地覆盖备份）进入 `restarting` |
| `restarting` | `running` | 原子写入新 `.env`/`compose.yaml` | 双容器 `up -d --wait` 成功进入 `verifying`；失败进入 `rolling-back` |
| `verifying` | `running` | 等待 `/api/v0/health` 与版本匹配 | 就绪并写入新 `manifest` 进入 `complete`（含清理台账）；超时/异常进入 `rolling-back` |
| `rolling-back` | `running` | `restarting`/`verifying` 或切版失败 | 采集日志、还原配置与个人备份库并尝试拉起旧栈后进入 `error` |
| `complete` / `error` | 终态 | 升级成功或失败收尾 | 释放 `update.lock`；下次新升级覆盖 |

## 5. 错误处理

### 5.1 错误类型与退出码体系

- **`0`**：命令成功、`status` 处于 `RUNNING`、`status --json` 输出成功、`doctor` 无 `fail`（允许 `warn`）；
- **`1`**：一般未知错误（`UNKNOWN`）或发布资产验签/摘要失败（`ASSET_VERIFICATION_FAILED`）；
- **`2`**：用户输入或环境前置条件失败——`INVALID_INPUT`、参数解析错误、`status` 未就绪、`doctor` 存在 `fail`、`enterprise_model_managed_by_hub` 企业守卫拦截、`PORT_IN_USE`、`DISK_SPACE_LOW`、`MEMORY_LOW`、`ENGINE_UNAVAILABLE`、`ENGINE_INCOMPATIBLE`、`VIRTUALIZATION_DISABLED`、`WSL_NOT_ENABLED`、`REBOOT_REQUIRED`、`ELEVATION_DENIED`、`WINDOWS_UNSUPPORTED`、`MACOS_UNSUPPORTED`、Tailscale 启用/校验失败；
- **`3`**：可重试的运行时/网络/资源竞争失败——`ENGINE_START_FAILED`、`ASSET_DOWNLOAD_FAILED`、`IMAGE_PULL_FAILED`、`STACK_START_FAILED`、`HEALTH_TIMEOUT`、`OWNER_CREATE_FAILED`、`BUSY`、`CLI_VERSION_MISMATCH`；
- **`130`**：收到 `SIGINT`/`SIGTERM` 或取消标记文件（`CANCELLED`）。

### 5.2 错误响应格式

- 终端文本模式：统一经 `SensitiveRedactor` 脱敏后按当前语言输出结构化 `✗ <message>` 到 `stderr`；
- `bootstrap --json-progress` 模式：输出至 `stdout` 的结构化错误事件：

```json
{
  "schemaVersion": 1,
  "ts": "2026-12-21T14:30:00.000Z",
  "type": "error",
  "stage": "detect",
  "code": "PORT_IN_USE",
  "retryable": true,
  "message": "Free the occupied port or choose another API port.",
  "action": {
    "kind": "free-port",
    "detail": "Choose an API port outside the screen-viewer port range."
  }
}
```

### 5.3 处理策略

1. **输入验证错误**：参数解析与 stdin JSON 校验在触碰任何磁盘文件或容器引擎前完成，保证零副作用退出（退出码 `2`）。
2. **业务与安全规则错误**：企业守卫、禁删激活服务商、禁开 Tailscale Funnel、禁改既有 `engine.kind`、禁带明文 `--password` 均即时拒绝并给出明确纠偏命令。
3. **外部依赖错误**：Docker/Lima/WSL2/Tailscale/GitHub 下载均设独立超时，网络下载支持镜像源回退与多镜像测速；容器错误优先输出脱敏诊断摘要并指引查看 `update.log` 或运行 `botseat doctor`。
4. **回滚与补偿**：`bootstrap`（首装）、`update`、`resources set`、`proxy set`、`tailscale enable/disable`、`engine upgrade` 六类变更操作均遵循“先拍快照 → 原子写入 → 验证就绪 → 失败还原旧态”闭环。

## 6. 正确性属性

### 6.1 属性 1：凭据与密钥零泄露不变量

*对于任何* `bootstrap`、`account update`、`provider login`、`proxy set`、`notifications configure` 与 `logs --json` 调用，明文密码、API Key、`.p8` 私钥、代理口令与 `.env` 密钥绝不得出现在任意子进程 `argv`、`stdout` JSON 事件、终端错误消息或落盘日志文件中。

**验证需求：** 需求 1、需求 2、需求 5、需求 6、需求 8

### 6.2 属性 2：`status` 纯只读不变量

*对于任何* 已安装、未安装、损坏或运行中的目录状态，执行 `botseat status` / `botseat health`（无论是否携带 `--json`）前后，安装目录全部文件字节内容、文件 mtime 与容器运行集合均不得发生任何修改。

**验证需求：** 需求 3

### 6.3 属性 3：升级与引擎变更回滚原子性

*对于任何* 在 `restarting`/`verifying` 失败的 `botseat update` 或在 `quiescing`/`replacing` 失败的 `botseat engine upgrade`，系统均必须将配置与（个人模式）数据恢复至变更前快照，或在恢复失败时持久化 `engine-recovery.json` 阻断后续变更直到人工回滚完成。

**验证需求：** 需求 4、需求 7

### 6.4 属性 4：统一空间/DB 解析、企业 Fail-Closed 与零启内嵌 PG17

*对于任何* 进程环境或 `.env` 中 `BOTSEAT_SERVER_KIND=enterprise_employee_instance` 或存在任一企业信号（如非空 `BOTSEAT_HUB_URL`、`BOTSEAT_ENTERPRISE_ID`）的场景，CLI 必须拒绝全部模型/服务商变更（返回 `enterprise_model_managed_by_hub`、退出码 `2`），`model usage` 仅输出严格白名单字段；当外部 DB 配置不完整时必须在触碰 `/data/postgres` 与 `initdb` 前 Fail-Closed 终止，外部 DB 就绪时固定 `BOTSEAT_DB_MODE=external` 确保 `worker` 零启动内嵌 PG17；个人空间允许选择 `embedded`（使用新卷 `botseat_worker_pg`）或 `external`。

**验证需求：** 需求 2、需求 3、需求 4、需求 6

### 6.5 属性 5：磁盘与镜像维护零误删不变量

*对于任何* 符号链接路径、未登记的手工备份、子目录、仍在被运行/已停容器引用的镜像或带有其他人工标签的镜像，以及 `current`/`rollback` 两代保护镜像集，`disk-maintenance` 在任何执行路径下均不得删除它们。

**验证需求：** 需求 10

## 7. 测试策略

### 7.1 单元测试

- `cli::args`：全部 41 个子命令、全参数组合、非法参数、拼写建议、`--password` 防明文、退出码映射；
- `security::Redactor`：覆盖密码、JSON 编码密码、`.env` 密钥、代理 URL 凭据、`Authorization` 头、`sk-`/`ghp_`/`github_pat_` 模式；
- `config` & `guards`：目录优先级（含 Windows 盘符白名单）、`.env` 原子读写、企业守卫双源 Fail-Closed、目录锁与僵死 PID 回收；
- `resources` & `proxy` & `tailscale`：全部资源边界公式、回环主机映射、`NO_PROXY` 合并、`tailscaleRoute` 冲突与 Funnel 拒绝判定；
- `maintenance::disk`：符号链接拦截、备份台账保留边界（`count=0/3`、`nlink>1`、空文件、子目录）与镜像保护标签逻辑；
- `release`：Compose 结构校验、`SHA256SUMS` 解析、Sigstore 验签与镜像源回退。

### 7.2 集成测试（基于 `MockCommandRunner` + 本地临时 HTTP Mock 服务）

- `bootstrap` 全 8 阶段 NDJSON 事件序列、stdin 超时/超长拒绝、取消标记中止与首装文件清理回滚；
- `status` 只读不变量（前后目录快照哈希比对）与退出码（`0`/`2`）；`doctor` 全探针 `pass`/`warn`/`fail` 组合；
- `update` 双进程持久作业：断线重连附着回放、`--when-idle` 两次忙碌门禁拒绝、坏包/坏签名拒装、`verifying` 超时自动触发 `rolling-back` 与数据库恢复、企业外部 DB 跳过破坏性 `dropdb`；
- `engine upgrade` / `engine rollback`：模拟 `quiescing`/`replacing` 中途崩溃，验证 `engine-recovery.json` 阻断后续命令及 `engine rollback --yes` 恢复；
- `proxy set` / `tailscale enable` 失败自动回滚验证。

### 7.3 端到端测试（真实双容器 Docker 环境）

- 在真实 Linux/macOS Docker 环境中执行完整黑盒链路：`bootstrap` → `status --json` → `doctor` → `containers --json --stats` → `logs worker --json` → `resources set` → `restart computer` → `account update` → `update`（含健康失败模拟自动回滚）→ `uninstall`（验证保数据）→ `uninstall --purge`；
- 验证个人模式 `worker` 容器启动内嵌 PG17 且升级前生成有效备份；验证企业模式 `worker` 容器 0 启内嵌 PG17 且 `model`/`provider` 变更均返回 `enterprise_model_managed_by_hub`（退出码 `2`）；
- 验证跨平台 Release 构建产物冷启动 `< 20 ms`、单文件 `≤ 15 MiB`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1（`FP-007`） | §1.3、§2.2、§5.1、`docs/cli-contract.md` §1/§4 | 参数单测 + 跨平台静态构建 + 冷启动/体积校验 |
| 需求 2（`FP-008`） | §2.3.2、§3.3.2、§6.1、`docs/cli-contract.md` §2/§3 | `bootstrap` 集成测试 + 凭据零泄露断言 |
| 需求 3（`FP-009`） | §2.2、§3.3.1、§6.2 | `status` 只读快照比对 + `doctor` 故障注入集成测试 |
| 需求 4（`FP-010`） | §2.3.3、§3.2.2、§4.2.2、§6.3 | 持久化升级断线附着 + 坏包拒装 + 回滚 E2E |
| 需求 5（`FP-011`） | §2.3.1、§3.1、`docs/cli-contract.md` §1 | 双容器启停/日志脱敏/卸载保数据与 `--purge` 回归测试 |
| 需求 6（`FP-012`） | §2.2、§3.3.1、§6.4 | 企业守卫 Fail-Closed 单测 + `provider`/`model`/`account` E2E |
| 需求 7（`FP-013`） | §2.2、§4.2.1、§6.3 | 托管引擎状态机与 `resources set` 边界校验集成测试 |
| 需求 8（`FP-014`） | §2.2、§3.3.2、`docs/cli-contract.md` §2 | `proxy` 4 项探针与回滚、`autostart`、`notifications` 集成测试 |
| 需求 9（`FP-015`） | §2.2、§5.3、`docs/cli-contract.md` §1 | `tailscale` 禁 Funnel、路由所有权与失败回滚集成测试 |
| 需求 10（`FP-016`） | §2.2、§4.1、§6.5 | 符号链接拦截、备份留存与镜像安全回收单测/集成测试 |

## 8. 风险与待确认项

### 8.1 风险

- **Sigstore 纯 Rust 验签实现复杂度**：纯 Rust 验证 GitHub Actions OIDC Fulcio 证书链 + Rekor 透明日志 Merkle 证明需确保 crate 成熟度且满足 `deny.toml` 许可要求；若某子组件引入额外 C 依赖，需评估选用纯 Rust `sigstore` / `x509-cert` + `p256`/`ecdsa` 组合以保证 musl 静态链接顺畅。
- **Windows 单静态自升级文件锁**：Windows 正在运行的 `botseat.exe` 不能原地覆盖，必须严格延续“follower 退出等待 + 暂存路径接力原子替换 + 后台 `UpdateAgent` 拷贝副本运行”的机制，并在 Windows 真机 CI 上回归验证。
- **托管引擎（Lima / WSL2）宿主机真机差异**：macOS Apple Virtualization 端口转发与 Windows WSL2 NAT/镜像网络探测高度依赖真实宿主环境，除 Mock 单元测试外必须在 M2/M3 阶段安排 macOS 与 Windows 真机冒烟验收。

### 8.2 待确认项与跨 Spec 契约对齐

- 复核 [docs/cli-contract.md](docs/cli-contract.md) 中 `provider` / `model` 与 `worker` 控制面内部端点 `/api/v0/internal/inference/*` 的路径命名，确保与后续 `Spec 004` / `Spec 008` 完全一致；
- **已对齐（跨 Spec 登记）**：个人内嵌 PG17 模式下的 CLI ↔ `worker` 在线/离线数据库维护参数约定已与 [Spec 004 设计文档](../004-worker合并主进程与事件流/design.md#231-worker-容器双模式启动离线维护入口与-pid-1-60s-优雅停机fp-017) 双向锁定为 `docker compose exec -T worker pg_dump -U botseat -d botseat --clean --if-exists` 以及 `botseat-worker-init --pg-only-maintenance -- pg_dump|psql ...`（`-U botseat -d botseat`）。
