# Spec 007：虚拟电脑与控屏治理

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)，本 Spec 做以下 4 项核心修订：
> 1. **大脑迁回 `worker`，`computer` 瘦身为纯粹的沙箱执行面**：原放在 `botseat-computer` 内的 `NativeAgentLoop`（`FP-048` 编排循环）、推理接口（`/v1/infer*`）、网页工具与生图统一迁回 `worker`（`botseat-daemon`）；`botseat-computer` 专注执行 PTY Shell、工作区文件/Office、CDP 浏览器、X11/VNC 原子控屏、本地 stdio MCP 及可选第三方 CLI 代理 `AcpRuntimeAdapter`；**所有 LLM API Key 与 OAuth Token 永不进入沙箱**。
> 2. **新增 BYO Sandbox 解耦抽象（`SandboxDriver` Trait + `AgentHomeStore`）**：复用 `Spec 002` 表 `74 computers`（**0 新增表**，在 `capabilities JSONB` 承载 `provider_kind`/`provider_ref`/`workspace_revision`/`idle_timeout_ms`/`max_active_ms`），首批支持 **`none`（零沙箱）**、**`docker`（本地默认 `botseat-computer`）**、**`local-vm`（macOS 26+ Apple Silicon 原生 `container`）** 及首批云沙箱（**阿里云无影 `wuying` / `e2b` / `daytona` / `boat`**）；Windows 免 WSL/Hyper-V 场景直接走 `none` + BYO 云沙箱 + `Spec 013` 受控本机桥接（不做残缺的 Windows `AppContainer`）。
> 3. **ACP 代理安全化**：沙箱内可选 `AcpRuntimeAdapter` 改为携带短期单回合令牌访问 `worker` 的 `/api/internal/acp-model-proxy/*`，彻底隔绝宿主/用户真实模型密钥。
> 4. **移除旧 Hub 过渡兼容**：删除对老 OutcomeGo Hub 的 `native → pi` 引擎名兼容映射。

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程（第三波：虚拟电脑与多模态执行）的施工级技术规格，全面承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 功能对账总表中的 **`FP-046` ～ `FP-059`**（共 14 项能力，含经决策锁定的 `FP-059` 自装软件跨重建重放精简保留），并严格对齐 [Spec 002 核心领域模型与 PG17 数据库基座](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 的物理表定义与 [Spec 003 单静态二进制 CLI 与双容器编排](../003-单静态二进制CLI与双容器编排/README.md) 的极简双容器拓扑。

本 Spec 的核心架构收敛与工程边界：

1. **极简双容器自举（`FP-046`）**：由 `Spec 003` CLI 按宿主机 75% 内存算好上限并写入 Compose `mem_limit`/`memswap_limit`（容器根上限，禁 swap）及 `stop_grace_period: 30s`，同时将 `botseat_agent_data` 双挂 `worker` 与 `computer`；`computer` 容器内置纯 Rust PID 1 `botseat-box-init`，启动时**只校验根 `/sys/fs/cgroup/memory.max` 为有限值（兼容 Linux `nsdelegate`）**，然后创建并限制已委派的 `supervisor`/`desktops` 子组、初始化持久化卷目录权限、按“分阶段安装 + 失败回滚，全验证通过才发布就绪”完成容器网络命名空间配置、触发后台自装软件重放以及回收僵尸进程与转发信号，**彻底消除 `computer-memory-init` sidecar 与 4 个 `*-init` 辅助容器以及全部 C/Python/Shell 引导脚本**。
2. **纯粹的 8790 沙箱执行面与 `worker` 侧 Rust `NativeAgentLoop`（`FP-047` ～ `FP-049`、`FP-058`，2026-12-22 修订）**：`NativeAgentLoop`（含动态工具目录、参数修复、围栏与中断结算）迁回 `worker`（`botseat-daemon`）运行，经统一 `SandboxDriver` Trait 驱动沙箱；`crates/botseat-computer` 专注实现 `8790` 沙箱执行契约（健康探针、单调控制代际 `X-BotSeat-Control-Epoch` 门禁、`drain` 排空与 `wipe-user-state` 擦除、系统遥测、工作区与存储同步、后台 PTY Shell 静默唤醒、纯 Rust `calamine`/`rust_xlsxwriter` 表格处理、本地 stdio MCP、`/v1/dingtalk` 本地桥接兼容及慢工具语音旁白/断句推送）。
3. **原生 WebSocket CDP 浏览器与高可靠 VNC 控屏接管（`FP-050` ～ `FP-052`）**：用纯 Rust WebSocket CDP 客户端取代重型 Node 浏览器驱动，支持 18 项浏览器自动化工具、共享/隔离双模式 Profile 权威持久化与多 Bot 实时签入同步；在 `crates/botseat-server` 与 `crates/botseat-computer` 之间落地 VNC 一次性票据握手（URL 零令牌零密码）、纯 Rust RFB 3.8 逐帧只读拦截与 `generation` 单调代次原子租约控制（日常验收覆盖确定性单次崩溃恢复与核心混沌测试，大规模随机模糊与 20 轮强杀压测归入发布前回归测试）。
4. **私有网络防火墙、宿主机出口隧道与存储守护（`FP-053` ～ `FP-055`、`FP-059`）**：原生化 `nftables` 防火墙与 `lan`/`allowlist` 双模式策略（含模型私有 IP 自动例外与顶层 Bot 双重卡片审批门禁）、宿主机浏览器出口隧道与 DoH 重定向（`browser_network` 配置统一使用 `source_order`）、内容寻址快照同步（`box-store-sync`）与低盘压力迟滞告警，以及精简化的 `apt`/`pip`/`npm -g` 跨重建重放机制；同时诚实声明：当容器内 Bot 用户具备 `NOPASSWD: ALL` 时，容器内网络拦截与文件权限属于**防误用与工程隔离，而非对抗恶意 root 的安全边界**。
5. **多云电脑逻辑路由、BYO Sandbox 驱动矩阵与 ACP 多运行时接入（`FP-056` ～ `FP-057`，2026-12-22 修订）**：依托 Spec 002 锁定的 83 表（`computers`、`runs`、`run_items`、`run_side_effects`、`approval_requests`、`system_settings`、`host_machines`、`host_machine_grants`），提供个人/企业统一的多云电脑路由、**`SandboxDriver` 首批矩阵（`none` / `docker` / macOS 26 `local-vm` / `wuying` / `e2b` / `daytona` / `boat`）与 `AgentHomeStore` 可迁移工作区持久化**、4 种执行环境模式、Fail-Closed 隔离防降级与换机排空/离职保全，以及内部运行引擎 `native` + 可插拔 ACP 受控运行时接入（走 `worker` 短期 Model Proxy）与外部副作用人工核实闭环。

## 关联核心数据库表（对齐 Spec 002）

- `computers`（表 74）：多云电脑注册表、角色（`default`/`dedicated`/`ephemeral`）、隔离等级、`control_epoch` 与 7 态生命周期机
- `runs`（表 26，含 `required_isolation_rank`、`target_computer_id`、`desktop_required`、`working_directory`、`pause_reason_code`、`runtime_engine`）、`run_items`（表 27）、`run_side_effects`（表 28）：回合执行记录、流式明细项与外部副作用幂等/待核实台账
- `approval_requests`（表 70，含 `verification_pending`/`approval_pending`/`consumed` 状态与 `policy_version`）：统一审批门禁（承接 `computer_network_policy` 机器人双重防火墙确认及高风险宿主动作）
- `system_settings`（表 03）：按命名空间持久化 `computer_display`、`browser_network`（`source_order`）、`computer_network_policy` 等配置（支持单机 `"global"` 兼容与按 `computer_id` 分机扩展）
- `host_machines`（表 75）、`host_machine_grants`（表 76）：受控宿主机设备登记、浏览器网络出口共享与任务/能力级限定授权

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 覆盖 `FP-046` ～ `FP-059` 共 14 项功能需求、3 项非功能需求与量化成功指标
- 设计文档：[design.md](design.md) — `botseat-box-init` PID 1 自举架构、8790 控制面与 Rust Agent 循环、CDP 浏览器与 VNC/RFB 原子控屏协议、网络防火墙/隧道治理、多云电脑路由与 ACP 运行时设计、混沌与黑盒验收映射
- 任务清单：[tasks.md](tasks.md) — 人话版分阶段施工任务清单，逐项追踪 `FP-046` ～ `FP-059`、`requirements.md` 与 `design.md`
- 补充文档：
  - [docs/computer-control-protocol.md](docs/computer-control-protocol.md) — **8790 控制面完整端点清单、VNC/RFB 逐帧线协议与 `generation` 原子租约状态机、SIGKILL 混沌测试矩阵、网络 `nftables` 规则集与 ACP 事件契约**
  - [docs/README.md](docs/README.md) — 补充文档目录说明
