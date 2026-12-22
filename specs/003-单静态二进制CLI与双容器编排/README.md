# Spec 003：单静态二进制 CLI 与双容器编排

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录（开发中增量指引）**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)，本 Spec 本次做以下 3 项明确变更（详见 `tasks.md` 阶段 6 增量适配清单）：
> 1. **新增 BYO Sandbox 编排模式（`--sandbox` / `BOTSEAT_SANDBOX_PROVIDER`）**：除默认本地双容器（`docker`：`worker` + `computer`）外，新增 **`none`（单 `worker` 容器零沙箱模式）**、**`local-vm`（macOS 26+ Apple Silicon 原生 `container`）** 及首批云沙箱（**`wuying` / `e2b` / `daytona` / `boat`**）；非 `docker` 模式下 Compose 仅启 `worker` 单容器（`COMPOSE_PROFILES=worker-only`），不拉取、不启动本地 `computer` 容器。
> 2. **`status` / `doctor` / `start` / `stop` / `restart` / `update` 按沙箱模式自适应**：当 `BOTSEAT_SANDBOX_PROVIDER != docker` 时，不再要求本地 `computer` 容器运行，改为按目标沙箱驱动探测配置与连通性（`none` 模式跳过沙箱探测）。
> 3. **删除旧版 OutcomeGo Hub 过渡兼容（减负项）**：`SpaceEnvResolver` 与企业守卫不再解析 `OUTCOMEGO_*` 历史前缀回退或输出迁移告警，统一仅识别 `BOTSEAT_*`。

## 概述

本 Spec 承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 第一波中的 `FP-007` ～ `FP-016`，定义 BotSeat 全新纯 Rust 单静态二进制命令行工具 `botseat`（`crates/botseat-cli`）及其面向 **极简双容器拓扑（`worker` + `computer`）** 的全生命周期部署、诊断、升级回滚、引擎治理与本地运维体系。

本 Spec 的核心架构收敛点：

1. **零脚本运行时单静态二进制**：用 Rust（`clap` + `tokio` + `reqwest/rustls`）编译原生跨平台单静态可执行文件（Linux x86_64/arm64、macOS arm64/x86_64、Windows x64），彻底消除 Node/Bun 运行时与打包开销，达成 `< 20 ms` 冷启动。
2. **严格双核心容器编排（`worker` + `computer`）与按需可选扩展**：
   - **默认核心部署严格 2 容器**：**`worker`**（合并 API、Worker 调度、自动数据库迁移与附件存储，`stop_grace_period: 60s`）与 **`computer`**（内置 Rust PID 1 `botseat-box-init`，`stop_grace_period: 30s`）；
   - **统一空间与数据库解析**：仅由 `BOTSEAT_SERVER_KIND`（`personal` / `enterprise_employee_instance`）判定空间模式，`BOTSEAT_DB_MODE`（`embedded` / `external`）仅决定数据库位置。个人空间默认内嵌 PG17（挂载新卷 **`botseat_worker_pg`**，严禁复用旧 `botseat_postgres`，检测旧库标志表立即 Fail-Closed 终止并引导迁移），也允许配置外接 PG17；企业空间任一企业信号存在而外部 DB 配置不完整时，在触碰数据目录与 `initdb` 前 Fail-Closed 终止（外部 DB 就绪时容器内零启动内嵌 PG17）；
   - **Linux `nsdelegate` 内存上限闭环**：CLI 按宿主机/引擎内存 75% 计算上限并直接写入 Compose 的 `mem_limit` 与 `memswap_limit`（二者相等以禁用 swap），`computer` 容器内 Rust PID 1（`botseat-box-init`）校验根上限为有限值并管理 `supervisor`/`desktops` 子组（与 `Spec 007` 闭环），彻底消除 `computer-memory-init`、`migrate` 及 4 个 `*-init` 辅助容器；
   - **按需可选容器**：仅在用户显式选择公网域名自动 HTTPS（`BOTSEAT_ACCESS_MODE=https`，`COMPOSE_PROFILES=https`）时按需启用 `caddy`，或个人离线语音模式（`COMPOSE_PROFILES=voice-local`）时按需启用 `voice-local`。
3. **协议与体验 100% 向前兼容**：完整保留现有 BotSeat CLI 的全部子命令集合、中英文双语输出、标准退出码（`0`/`1`/`2`/`3`/`130`）、桌面端无交互 `bootstrap`（仅 stdin 凭据 JSON + `--json-progress` NDJSON 流）、持久化 `update` 作业与回滚状态机、托管引擎（Lima / WSL2）事务升级与回滚、企业空间 Fail-Closed 模型守卫、Tailscale Serve 私有 HTTPS（绝不开启 Funnel）及磁盘/镜像安全维护机制。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 覆盖 `FP-007` ～ `FP-016` 共 10 项核心功能需求、3 项非功能需求与量化成功指标
- 设计文档：[design.md](design.md) — 单静态二进制模块化架构、双容器 Compose 编排、托管/外部引擎抽象、持久化升级/引擎回滚状态机、安全守卫与验证映射
- 任务清单：[tasks.md](tasks.md) — 按模板规范编写的人话版分阶段任务清单，逐项追踪 `requirements.md`、`design.md` 与 `FP-007` ～ `FP-016`
- 补充文档：
  - [docs/cli-contract.md](docs/cli-contract.md) — **CLI 完整外部契约手册**（全部子命令与参数矩阵、stdin JSON 协议、`--json-progress` 线协议、退出码与错误码表、安装目录文件布局与双容器环境变量契约）
  - [docs/README.md](docs/README.md) — 补充文档目录说明
