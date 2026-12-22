# Spec 007：虚拟电脑与控屏治理

状态：Ready for Review

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程（第三波：虚拟电脑与多模态执行）的施工级技术规格，全面承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 功能对账总表中的 **`FP-046` ～ `FP-059`**（共 14 项能力，含经决策锁定的 `FP-059` 自装软件跨重建重放精简保留），并严格对齐 [Spec 002 核心领域模型与 PG17 数据库基座](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 的物理表定义与 [Spec 003 单静态二进制 CLI 与双容器编排](../003-单静态二进制CLI与双容器编排/README.md) 的极简双容器拓扑。

本 Spec 的核心架构收敛与工程边界：

1. **极简双容器自举（`FP-046`）**：由 `Spec 003` CLI 按宿主机 75% 内存算好上限并写入 Compose `mem_limit`/`memswap_limit`（容器根上限，禁 swap）及 `stop_grace_period: 30s`，同时将 `botseat_agent_data` 双挂 `worker` 与 `computer`；`computer` 容器内置纯 Rust PID 1 `botseat-box-init`，启动时**只校验根 `/sys/fs/cgroup/memory.max` 为有限值（兼容 Linux `nsdelegate`）**，然后创建并限制已委派的 `supervisor`/`desktops` 子组、初始化持久化卷目录权限、按“分阶段安装 + 失败回滚，全验证通过才发布就绪”完成容器网络命名空间配置、触发后台自装软件重放以及回收僵尸进程与转发信号，**彻底消除 `computer-memory-init` sidecar 与 4 个 `*-init` 辅助容器以及全部 C/Python/Shell 引导脚本**。
2. **完整 8790 控制面与高可靠 Rust Agent 运行时（`FP-047` ～ `FP-049`、`FP-058`）**：在 `crates/botseat-computer` 中原生实现 `8790` 端口全部控制面契约（健康探针、单调控制代际 `X-BotSeat-Control-Epoch` 门禁、`drain` 排空与 `wipe-user-state` 擦除、系统遥测、工作区与存储同步、回合流式执行、`POST /v1/infer` 与 `POST /v1/infer/stream` 及 `/v1/inference/*` 兼容别名、`/v1/dingtalk` 钉钉本地桥接兼容、后台 PTY Shell 静默唤醒、纯 Rust `calamine`/`rust_xlsxwriter` 表格处理，以及慢工具语音旁白与流式语音断句推送）。
3. **原生 WebSocket CDP 浏览器与高可靠 VNC 控屏接管（`FP-050` ～ `FP-052`）**：用纯 Rust WebSocket CDP 客户端取代重型 Node 浏览器驱动，支持 18 项浏览器自动化工具、共享/隔离双模式 Profile 权威持久化与多 Bot 实时签入同步；在 `crates/botseat-server` 与 `crates/botseat-computer` 之间落地 VNC 一次性票据握手（URL 零令牌零密码）、纯 Rust RFB 3.8 逐帧只读拦截与 `generation` 单调代次原子租约控制（日常验收覆盖确定性单次崩溃恢复与核心混沌测试，大规模随机模糊与 20 轮强杀压测归入发布前回归测试）。
4. **私有网络防火墙、宿主机出口隧道与存储守护（`FP-053` ～ `FP-055`、`FP-059`）**：原生化 `nftables` 防火墙与 `lan`/`allowlist` 双模式策略（含模型私有 IP 自动例外与顶层 Bot 双重卡片审批门禁）、宿主机浏览器出口隧道与 DoH 重定向（`browser_network` 配置统一使用 `source_order`）、内容寻址快照同步（`box-store-sync`）与低盘压力迟滞告警，以及精简化的 `apt`/`pip`/`npm -g` 跨重建重放机制；同时诚实声明：当容器内 Bot 用户具备 `NOPASSWD: ALL` 时，容器内网络拦截与文件权限属于**防误用与工程隔离，而非对抗恶意 root 的安全边界**。
5. **多云电脑逻辑路由与 ACP 多运行时接入（`FP-056` ～ `FP-057`）**：依托 Spec 002 锁定的 83 表（`computers`、`runs`、`run_items`、`run_side_effects`、`approval_requests`、`system_settings`、`host_machines`、`host_machine_grants`），提供个人/企业统一的多云电脑路由、4 种执行环境模式、Fail-Closed 隔离防降级与换机排空/离职保全，以及默认内部运行引擎 `native`（对老 OutcomeGo Hub 兼容上报 `pi`）+ 可插拔 ACP 受控运行时接入与外部副作用人工核实闭环。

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
