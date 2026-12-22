# 设计文档 - 虚拟电脑与控屏治理

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 1. **大脑与沙箱解耦（核心架构变更）**：`NativeAgentLoop`（原位于 `crates/botseat-computer/runtime/native.rs`）迁回 `crates/botseat-worker` 运行；`crates/botseat-computer` 专注沙箱执行面（PTY Shell、文件/Office、CDP 浏览器、X11/VNC 原子控屏、本地 stdio MCP 与可选 `AcpRuntimeAdapter`）；原 `8790` 上的 `/v1/infer`、`/v1/infer/stream`、`/v1/image-generation/*`、`/v1/web-providers/check` 全部收归 `worker` 内部模块（详见 `Spec 008`）。
> 2. **统一 `SandboxDriver` Trait 与 `AgentHomeStore`**：在 `botseat-core` 定义沙箱执行原语契约，在 `botseat-worker` 实现 `SandboxDriverRegistry`（首批实现：`NoneDriver`、`DockerComputerDriver` [对接 `:8790` 完整控制面]、`LocalVmDriver` [macOS 26+ Apple Silicon `container`]、`WuyingDriver` [阿里云无影]、`E2bDriver`、`DaytonaDriver`、`BoatDriver`）及可迁移工作区存储 `AgentHomeStore`（首期本地持久化目录，预留 S3/R2 加密对象存储扩展口）。
> 3. **ACP 代理安全化与去旧 Hub 兼容**：沙箱内 `AcpRuntimeAdapter` 改走 `worker` 的短期单回合令牌代理 `/api/internal/acp-model-proxy/*`；彻底删除老 OutcomeGo Hub 的 `native → pi` 引擎名映射。

## 1. 概述

### 1.1 目标

- 以容器内纯 Rust PID 1 `botseat-box-init` 配合 `Spec 003` CLI 写入的 Compose `mem_limit`/`memswap_limit`（75% 宿主机内存上限、禁 swap）与 `stop_grace_period: 30s` 取代原 `computer-memory-init` sidecar、4 个 `*-init` 容器及全部 C/Python/Shell 引导脚本，彻底锁定 BotSeat 极简双容器架构（`worker` + `computer`，`botseat_agent_data` 双挂）；
- 在 `crates/botseat-computer` 中用纯 Rust 原生重写 `8790` 全量控制面（含 `POST /v1/infer`、`POST /v1/infer/stream`、`/v1/inference/*` 兼容别名及 `/v1/dingtalk` 兼容端点）、Agent 工具循环、后台 PTY Shell、Excel 表格读写、WebSocket CDP 浏览器与 Profile 权威同步、屏幕槽位管理、语音旁白/断句辅助与精简软件重放；
- 在 `crates/botseat-server` 与 `crates/botseat-computer` 间建立协议级安全的 VNC 一次性票据代理、纯 Rust RFB 3.8 逐帧只读守卫与 `generation` 原子控制权租约（日常验收覆盖确定性单次崩溃恢复与核心混沌测试，大规模随机模糊与 20 轮 `SIGKILL` 归入发布前回归测试）；
- 以分阶段安装 + 失败回滚的 `nftables` + 策略路由 + `botseat0` TUN + 原生 `SO_MARK` 套接字实现虚拟电脑私有网络防火墙（含机器人双重卡片审批）与宿主机浏览器出口隧道（明确声明在 `NOPASSWD: ALL` 下属防误用与工程隔离，而非对抗恶意 root 的安全边界）；
- 基于 Spec 002 锁定的 PG17 物理表构建统一的多云电脑逻辑路由层（支持个人多机与企业隔离等级 Fail-Closed 防降级、换机排空保全及定制镜像基线）与可插拔 ACP 多 Agent 运行时体系。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 14（逐一对应 `FP-046` ～ `FP-059`）
- `requirements.md` 非功能需求 1（性能与资源占用）、非功能需求 2（可靠性、安全边界与容错）、非功能需求 3（可维护性与验证纪律）

### 1.3 技术约束

- **运行时与编译**：Rust Edition 2024（MSRV `1.86+`）、`tokio`、`axum`、`tokio-tungstenite`、`reqwest`（`rustls-tls`）、`socket2`（原生 `SO_MARK`）、`nix`（Linux 命名空间/mount/cgroup/信号/setpriv 等效控制）、`portable-pty`（后台 Shell PTY）、`calamine` + `rust_xlsxwriter`（纯 Rust Excel 读写）、`aes-gcm` + `sha2`（加密分片与内容寻址）、`tracing`。
- **容器内图形与底层工具**：`Xvfb`、`openbox`、`x11vnc`、`xdotool`、`xclip`、`ffmpeg`（x11grab MJPEG）、`Chromium`（本地 CDP）、`tun2socks`、`nft`、`ip`。除这些 Linux 标准系统工具外，**零 Node/Bun/Python 运行时依赖**（容器内仍可按需预装 Python/Node 供 Bot 开发任务使用，但 BotSeat 自身运行时与引导不依赖它们）。
- **数据库存储（严格对齐 Spec 002）**：`computers`、`runs`、`run_items`、`run_side_effects`、`approval_requests`、`system_settings`、`host_machines`、`host_machine_grants`（外键关联 `bots`、`context_sessions`、`users`）。
- **双仓协作红线**：企业空间仅使用 Hub 统一供给模型，隐藏模型配置，仅展示本人只读 Token 用量；每个 Bot 单一所有者，离职交接保留同一企业 Bot 并彻底清除前任私人数据与登录态；跨仓仅引用公开协议与编号（`Hub 003` / `Hub 004` / `Hub 008`）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TB
    subgraph Clients["客户端（Tauri 桌面 / 托管 Web / Flutter 移动）"]
        VncUi["VNC 观察/接管画布\n(Sec-WebSocket-Protocol: ticket.*)"]
        EnvUi["多云电脑 / 防火墙 / 出口 / 核实卡 UI"]
    end

    subgraph Worker["容器 1：worker（botseat-daemon，无特权）"]
        Router["ExecutionEnvironmentRouter\n(多机路由 / Fail-Closed 隔离门禁)"]
        VncProxy["ScreenVncProxy + RfbClientMessages\n(一次性票据 / 逐帧只读拦截)"]
        NetSvc["ComputerNetworkPolicySvc\n+ BrowserNetworkSvc\n+ HostMachineGrantSvc"]
        EnvCoord["EnvironmentLifecycleCoordinator\n(排空 / 撤权 / 离职保全)"]
        Pg[("PG17: computers / runs / run_items /\nrun_side_effects / approval_requests /\nsystem_settings / host_machines / host_machine_grants")]
    end

    subgraph Computer["容器 2：computer（唯一沙箱容器，Compose mem_limit/memswap_limit 75% 封顶 + stop_grace_period: 30s）"]
        Pid1["Rust PID 1: botseat-box-init\n1. 校验根 cgroup v2 memory.max 有限值(兼容 nsdelegate) + 创建/限制 supervisor & desktops 子组\n2. 共享卷 botseat_agent_data + 本地卷权限 + sudoers + agent-data 软链\n3. 分阶段安装 nftables / botseat0 TUN / 策略路由 / sysctl + 失败回滚，全验证通过发布就绪\n4. 后台触发 botseat-installs replay\n5. 监管 botseat-computer + 僵尸回收 + SIGTERM 转发"]
        Gw["crates/botseat-computer (HTTP :8790)\n纯沙箱执行面（零 LLM 密钥）+ Bearer + X-BotSeat-Control-Epoch 门禁"]
        RtReg["RuntimeRegistry\n└── AcpRuntimeAdapter (可选受控，单回合短令牌走 worker Proxy；native 位于 worker)"]
        Scr["ScreenBroker + ComputerControlStore\n(Xvfb/x11vnc/ffmpeg/xclip + 原子 generation)"]
        Cdp["NativeCdpDriver + BrowserBroker\n+ BrowserProfileAuthority"]
        NetMgr["NetworkReconciler + Tun2Socks + SO_MARK 隧道\n+ DoH :5353 + Egress/Quality 探针"]
        Store["BoxStoreSync + AgentStore + DiskPressureMonitor"]
    end

    Host["受控宿主机 (HostMachine)\nWS 出口隧道 / 限定能力"]
    Hub["BotSeat Hub\n(Hub 003 / Hub 004 / Hub 008)"]

    VncUi <-->|WS + Ticket| VncProxy
    EnvUi <--> Router & NetSvc
    Router & NetSvc & EnvCoord <--> Pg
    Router & EnvCoord <-->|HTTP :8790 + Epoch| Gw
    VncProxy <-->|WS RFB :6200+slot| Scr
    VncProxy -->|POST /v1/screens/:id/control| Gw
    NetSvc <-->|WS 隧道 / 策略拉取| NetMgr
    Host <-->|WS browser-network| NetSvc
    Hub -.企业同步/模型/交接.-> Router & EnvCoord
    Pid1 --> Gw
    Gw --> RtReg & Scr & Cdp & NetMgr & Store
```

### 2.2 模块职责

> **BYO 驱动与隧道数据面当前验收边界诚实声明（2026-12-22）**：
> 1. 首批 7 类 BYO `SandboxDriver` 中：`none` 与 `docker`（真实 `:8790` 容器、Linux Docker 实机验收及远端 `/v1/workspace/archive/{botId}` `AgentHomeStore` 归档往返）已完成真实端到端闭环；`local-vm` 仅通过 mock `container` CLI 契约测试，尚未在 macOS 26 实机 `container` CLI 上实测；4 家外部商业云驱动（`wuying`、`e2b`、`daytona`、`boat`）当前为按统一 REST 契约实现的接口骨架，仅通过本地 mock 契约测试，尚未对接各厂商真实生产 API；远端 `export_workspace`/`import_workspace` 归档传输当前仅在 `docker` 驱动完整实现。
> 2. `FP-054`（宿主机浏览器出口隧道）：控制面出口排序状态机（6s 故障转移 / 30s 稳定回切）、`egress`/`quality` 探测、`SO_MARK=0x4f54` 套接字工具、DoH `:5353` 与策略路由规则已完成；隧道数据面（`tun2socks`、SOCKS5 `:18791`、宿主机设备通道 WS 中继及杀隧道防泄漏容器实测）状态为 `IN_PROGRESS`，待 `Spec 013` 宿主机设备通道合入后联调补齐。

| 模块 | 所属 Crate / 二进制 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- | --- |
| `botseat-box-init` | `crates/botseat-computer` (`bin/botseat-box-init.rs`) | PID 1 自举：校验 Compose 根 `cgroup v2` 有限上限（兼容 `nsdelegate`）并管理 `supervisor`/`desktops` 子组、卷权限初始化、分阶段网络安装与回滚验证、后台软件重放与子进程监管 | Compose 内存上限、`/sys/fs/cgroup`、持久化卷 | 已验证隔离的容器环境与 `botseat-computer` 托管进程 |
| `ControlGate & Lifecycle` | `crates/botseat-computer` (`lifecycle.rs`, `routes.rs`) | `8790` HTTP 路由、常量时间 Bearer 鉴权、`X-BotSeat-Control-Epoch` 单调推进、`active -> draining -> wiped` 与精准/全量擦除 | HTTP 请求、控制代际头/体 | JSON/NDJSON 响应、持久化 `control-epoch.json` |
| `NativeAgentLoop` | `crates/botseat-worker`（`agent_loop/`，2026-12-22 由 `computer` 迁回） | 原生 Rust Agent 工具循环、动态目录（集成 `Spec 010` `LazyToolCatalog`）、参数修复、输出预算裁剪、`<untrusted_tool_output>` 围栏、中断结算与结束保持，直接调用 `Spec 008` `LlmGateway` 与 `SandboxDriver` | 回合上下文、工具目录 | 流式 `RunItem` 事件、副作用预登记与用量计量 |
| `SandboxDriverRegistry & AgentHomeStore` | `crates/botseat-core` + `crates/botseat-worker`（`sandbox/`，2026-12-22 新增） | 统一 `SandboxDriver` Trait（`provision`/`wake`/`execute`/`fs`/`browser`/`screen`/`export_workspace`/`import_workspace`/`suspend`/`destroy`），首批装配 `none`、`docker`（`:8790`）、macOS 26 `local-vm`、`wuying`、`e2b`、`daytona`、`boat`；管理工作区去缓存持久化与计费沙箱空闲休眠/看屏超时 | `computers` 行、工具调用与生命周期指令 | 统一命令/文件/屏幕结果、`workspace_revision` 检查点 |
| `PtyShell & OfficeIo` | `crates/botseat-computer` (`runtime/shells.rs`, `office.rs`) | 后台长运行 PTY Shell、静默唤醒、按 Bot/Run 终止；`calamine`/`rust_xlsxwriter` Excel 读写 | Shell 命令、`AwaitShell`、表格路径 | 输出流、后台唤醒事件、结构化单元格 |
| `CdpBrowser & Broker` | `crates/botseat-computer` (`browser/*`) | 原生 WS CDP 18 工具、共享模式 1.5s 跨 Bot 登录态实时同步（加密分片）、隔离模式独立 Profile 与停机原子发布 | 浏览器工具调用、CDP 调试端口 | 页面快照/动作回执、`browser-authority` 与 `profile-authority` |
| `ScreenBroker & ControlStore` | `crates/botseat-computer` (`screen/*`) | 多槽位桌面（`DISPLAY 100+slot`、`RFB 5900+slot`、`WS 6200+slot`、`CDP 9300+slot`）、`generation` 原子控制权、显示/时区/剪贴板/MJPEG 流 | 屏幕控制与输入请求 | 屏幕状态、PNG/MJPEG 流、`computer-control.json` |
| `RfbClientMessages & VncProxy` | `crates/botseat-core` + `crates/botseat-server` | VNC 一次性票据签发/消费、纯 Rust 逐帧 RFB 3.8 定界与只读拦截、异步控制权鉴权序列化、15s 定期复验与背压保护 | 客户端 WS 二进制帧、票据请求 | 过滤后的上游 RFB 帧、背压/安全断链 |
| `NetworkPolicy & Tunnel` | `crates/botseat-computer` (`network/*`) + `crates/botseat-server` | 私有网络 `lan`/`allowlist` 策略同步、本地 `models.json` 私有 IP 自动例外、分阶段 `nftables`/策略路由更新与失败回滚、`botseat0` TUN + `SO_MARK` 隧道、DoH `:5353` 与出口/质量探测 | 策略快照、宿主机 WS 隧道 | 已验证内核路由表、出口 IP/速度诊断、策略应用状态 |
| `BoxStore & DiskPressure` | `crates/botseat-computer` (`storage/*`) | 内容寻址快照/去重/GC、`agent-store` 索引与 ETag、`transcript-mirror`、低盘迟滞监控与单次提醒台账 | 脏前缀提示、挂载点 `statfs` | `manifest.json`/Blobs、磁盘压力提醒 |
| `ExecutionEnvironmentRouter` | `crates/botseat-core` + `crates/botseat-server` + `crates/botseat-worker` | 多云电脑注册表（`computers`）、4 种模式解析、隔离等级单调防降级、纯问答免桌面、受控本机 `host_machine_grants` 门禁、换机排空与离职交接保全 | Bot/任务上下文、Hub 同步指令、个人 CRUD | 目标 `Computer` 路由、暂停码或擦除确认 |
| `AcpRuntimeAdapter` | `crates/botseat-computer` (`runtime/acp.rs`) | 可插拔 ACP 子进程管理、环境深度清洗、企业白名单/模型来源二次校验、`AcpToolBridge`、副作用预登记与强杀清理 | `ComputerTurnRequest` + `enterprisePolicy` | 统一 `ComputerEvent`、`usage.reported`、`paused_needs_verification` |
| `VoiceAssist & PackageReplay` | `crates/botseat-computer` (`runtime/voice.rs`, `installs.rs`) | 慢工具 3s 静默语音旁白、`SaidLog`、`SendToUserSpeech` 断句推流；`apt`/`pip`/`uv`/`npm -g` 精简清单记录与后台重放 | 工具生命周期事件、流式文本、dpkg/apt hook | 脱敏旁白/语音分片、`replay.json`/`replay.log` |

### 2.3 关键流程

#### 2.3.1 `botseat-box-init` 容器自举、Linux `nsdelegate` 兼容与优雅停机流程（`FP-046`）

1. **容器根内存封顶与已委派 `cgroup v2` 子组隔离**（当 `BOTSEAT_DESKTOP_MEMORY_LIMIT` 启用时）：
   - **根上限由外部编排锁定（解决 Linux `nsdelegate` 硬阻断）**：在开启 `nsdelegate` 的 Linux 宿主上，内核拒绝容器命名空间内 PID 1 写根 `/sys/fs/cgroup/memory.max` 和 `memory.swap.max`。因此容器根内存上限统一由 `Spec 003` CLI 按 `min(用户配置, floor((host_ram * 3 / 4) / 1 MiB) * 1 MiB)`（≥ 64 MiB）计算，并写入 Compose `mem_limit` 与 `memswap_limit`（二者相等即禁 swap）。
   - **PID 1 只校验根上限、仅操作已委派子组**：`botseat-box-init` 启动后对 `/sys/fs/cgroup` 调用 `statfs` 确认 `f_type == CGROUP2_SUPER_MAGIC` 且包含 PID `1`；**只读校验** `/sys/fs/cgroup/memory.max` 为有限整数（拒绝 `"max"` 或 `< 64 MiB`），绝不写根 `memory.max` / `memory.swap.max`，校验不通过立即 Fail-Closed 退出。
   - **子组委派与 `pre_exec` 线程安全（async-signal-safe）**：创建 `/sys/fs/cgroup/supervisor`，将根 `cgroup.procs` 内全部 PID（含 PID 1 与并发 `docker exec`）迁入 `supervisor/cgroup.procs` 直至根为空，在根 `cgroup.subtree_control` 写入 `+memory`（遇 `EBUSY` 短重试最多 100 次，失败 Fail-Closed）；创建 `/sys/fs/cgroup/desktops`（`0755`）并写入 `+memory` 至 `desktops/cgroup.subtree_control`。拉起单 Bot 桌面/浏览器子进程时，**父进程在 `spawn` 之前预先创建 `/sys/fs/cgroup/desktops/<botId>`、写入其 `memory.max` 并打开 `cgroup.procs` 文件描述符（带 `O_CLOEXEC`）**；子进程 `pre_exec` 闭包**仅执行最小 async-signal-safe 系统调用**（直接 `libc::write(fd, b"0\n")`），严禁在 `pre_exec` 中进行任何堆分配、锁竞争、日志打印或高级文件操作。
   - **只读 `/sys/fs/cgroup` 挂载降级策略（`P2-3`）**：若宿主机 Docker（如非特权 Docker Desktop）以只读方式挂载 `/sys/fs/cgroup`（创建子组或写 `cgroup.subtree_control` 返回 `EROFS`/`EACCES`/`EPERM`），`botseat-box-init` 依然严格坚持根 `memory.max` 有限值（非 `max` 且 ≥ 64 MiB）Fail-Closed 校验，随后打印结构化告警日志 `[botseat-box-init] WARN cgroup_v2 status=degraded_readonly root_memory_max_bytes=<bytes> reason=<err>` 并优雅降级继续启动；当 `/sys/fs/cgroup` 可写时完整建立 `supervisor`/`desktops` 子组并打印 `status=delegated`。
   - **M1 前置实测要求**：在 M1 编码阶段开始前，必须在开启 `nsdelegate` 的 Linux 宿主（含项目远程调试宿主）完成上述“Compose 根上限 + PID 1 只读校验 + `supervisor`/`desktops` 子组委派”的最小实测验证。
2. **卷挂载统一、权限与诚实性边界声明**：
   - **卷挂载与优雅停机宽限**：`botseat_agent_data` 双挂至 `worker` 与 `computer`（配合 `computer` 的 `botseat_computer_home`、`botseat_computer_local`、`botseat_workspace`、`botseat_box_store` 卷）；Compose 为 `computer` 显式设置 `stop_grace_period: 30s`，保障 Chromium / Profile / `box-store` 优雅退出不被 Docker 10s 默认宽限提前强杀。
   - 校验 `BOTSEAT_AGENT_UID`（默认 `1000`，严禁为 `0`），写入 `/etc/sudoers.d/botseat-runner`（`#<uid> ALL=(ALL:ALL) NOPASSWD: ALL`，`0440`）；创建并规范目录权限：`/home/box`（`0700`）、`/home/box/sand-data`（`0700`，并安全维护 `/home/box/agent-data` 软链，拒绝覆盖非空目录或普通文件）、`/workspace` 与 `/workspace/slides`（`0755`）、`/home/box/Downloads`、`/home/box/Documents`、`/usr/local/var/lib/botseat/apt/{archives,lists}/partial`；凭据目录（`0700`）下密钥文件 `0600`。
   - **工程隔离诚实性声明**：鉴于容器内 `box` 用户持有 `NOPASSWD: ALL` 以便自由安装工具与开发调试，容器内的网络拦截与文件权限明确定位为**防误用与工程隔离，而非对抗恶意 root 的安全边界**；绝不在容器内额外堆砌无意义的伪安全拦截层（真正的强安全隔离由独立容器/虚机、专属云电脑与容器外控制面强制执行）。
3. **容器网络命名空间分阶段安装与失败回滚**（当 `BOTSEAT_COMPUTER_NETWORK=1`）：
   - 按严格阶段顺序安装，任一阶段失败立即执行逆向回滚（清理已建 `botseat0` / 路由规则 / `table inet botseat_network`）并报错退出，**仅在全部阶段自检验证通过后才原子写入 `/run/botseat-network-ready` 发布就绪**：
     - 阶段 A：通过 `nft -f -` 加载 `table inet botseat_network`；
     - 阶段 B：创建并拉起 `botseat0` TUN（`198.18.0.1/32`、`fdfe:6f70:656e::1/128`，MTU `1500`）；
     - 阶段 C：写入策略路由表 `18791` 兜底 `unreachable default metric 42760` 及 `pref 94/95/96/97/98/100/101/110`；
     - 阶段 D：遍历 `/proc/sys/net/ipv4/conf/*` 写入 `rp_filter=0` 与 `src_valid_mark=1`；
     - 阶段 E：核验表/设备/规则/sysctl 状态完整一致，全部通过才发布 `/run/botseat-network-ready`。
4. **后台软件重放与主进程监管**：
   - 异步派发 `botseat-installs replay` 后台任务（不阻塞 `8790` 健康就绪）。
   - 以原生子进程模式拉起 `botseat-computer`（保留内核可用 inheritable capability 集，不再依赖 `setpriv` Shell 包装），PID 1 主循环负责 `waitpid(-1, WNOHANG)` 回收所有孤儿/僵尸进程；收到 `SIGTERM`/`SIGINT` 后转发给 `botseat-computer`，在 `stop_grace_period: 30s` 宽限内等待其优雅关闭 Chromium/发布 Profile/刷新 `box-store` 后再退出，确保零数据损坏。

#### 2.3.2 VNC 一次性票据、RFB 逐帧只读与 `generation` 原子控屏流程（`FP-051`）

```mermaid
sequenceDiagram
    participant Client as 客户端 (Viewer)
    participant Server as botseat-server (ScreenVncProxy)
    participant Comp as botseat-computer (ScreenBroker + ControlStore)
    participant X11 as x11vnc (:6200+slot)

    Client->>Server: 1. 请求 VNC 观察票据 (带 Owner Session)
    Server->>Comp: GET /v1/screens/:botId (取 viewerPort/password)
    Server-->>Client: { path, protocols: ["botseat-vnc", "ticket.<43-char>"], password }
    Client->>Server: 2. WS Upgrade GET /api/v0/bots/:botId/screen/vnc<br/>Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>
    Note over Server: 立即原子删除 ticket；校验 Origin/30s TTL/并发<=3
    Server->>X11: 建立上游 WS 桥接

    rect rgb(245, 245, 250)
        Note over Client,X11: 默认只读观察态
        Client->>Server: RFB 握手 + FramebufferUpdateRequest(3) + 误发 KeyEvent(4)
        Note over Server: RfbClientMessages 逐帧定界；放行非输入帧；<br/>KeyEvent(4) 校验 mayInput -> false -> 静默丢弃不重放
        Server->>X11: 仅转发握手与 FramebufferUpdateRequest(3)
    end

    rect rgb(235, 248, 240)
        Note over Client,Comp: 申请接管 (Take Control)
        Client->>Server: POST /api/v0/bots/:botId/screen/takeover { active: true, controlId, force }
        Server->>Comp: POST /v1/screens/:botId/takeover
        Note over Comp: ControlStore 串行队列：<br/>1) controlPending = true，中断 Agent 输入并释放 xdotool 键位<br/>2) generation += 1<br/>3) 写临时文件 + fsync + 原子 rename computer-control.json (0600)<br/>4) 提交生效 controlPending = false
        Comp-->>Server: { controlSession: { id, generation } }
    end

    Client->>Server: KeyEvent(4) / PointerEvent(5)
    Server->>Comp: POST /v1/screens/:botId/control { controlId, generation }
    Comp-->>Server: { allowed: true }
    Note over Server: 按序串行转发；若鉴权延迟期间断连或 generation 变更则丢弃不转发
    Server->>X11: 转发输入帧
```

#### 2.3.3 私有网络策略合并与 Bot 双重卡片审批流程（`FP-053`）

1. **所有者手动维护**：`PATCH /api/v0/server-settings/computer-network-policy` 校验 `expectedRevision` 与最多 128 条规范化私有 CIDR/端口规则，原子更新 `system_settings[namespace="computer_network_policy"]` 并递增 `revision`。
2. **Computer 合并与内核应用**：`NetworkReconciler` 每 2s 轮询 Server 内部策略快照，仅当 `revision`/`mode`/`rules` 或本地 `models.json` 私有字面量 IP 端点集合发生变化时，经文件锁 `/run/botseat-host-bridge.lock` 分阶段应用 `nftables` 规则集与 `ip rule pref 98`（先增新、后删旧；任一步失败立即回滚并保持上一份有效内核策略，如实回报 `state = "error"`）。
3. **顶层 Bot 申请局部放行**：
   - 首次调用 `UpdateComputerNetworkPolicy`（仅允许顶层用户 Bot）：校验请求 `mode` 与当前一致（禁止 Bot 切模式），将新增私有规则合并入当前快照并锁定写入 `approval_requests`（`kind = "computer_network_policy"`，`status = "verification_pending"`，记录 `expectedRevision` 与幂等 `(sourceRunId, sourceCallId)`），在所有者 Bot DM 发送核验卡片。
   - 用户点击“核验策略”后状态流转至 `approval_pending`、清空 `widgetMessageId` 并唤醒 Bot；Bot 携带同一 `approvalId` 第二次调用触发最终授权卡片。
   - 用户最终批准进入 `approved` 后唤醒 Bot；第三次调用在同一 PG 事务内校验 `bot_id`、DM 频道、`status = approved`、未过期且未消费，按 `expectedRevision` 执行 CAS 更新策略并标记已消费。任一步拒绝、关闭、过期或版本冲突均终止该审批单。

#### 2.3.4 多云电脑换机排空与停权离职保全流程（`FP-056`）

1. **换机排空（`drain-switch`）**：
   - 校验幂等键；将旧机 `computers.lifecycle_state` 置为 `draining`，递增 `computers.control_epoch`；
   - 调用旧机 `POST /v1/runtime/drain`（携带新 `X-BotSeat-Control-Epoch`），终止在途运行与后台 Shell、释放 VNC 会话（Server 侧同步 `revokeBot`）；
   - 扫描关联 `runs` 与 `run_side_effects`：存在未确认外部写操作的回合标记 `state = "pending_verify"` 并安全暂停，绝不自动在新机重放；
   - 将旧机置为 `revoked`（旧机后续迟到回调经 `/callback-verify` 因代际滞后返回 `409`）；待新目标电脑健康与策略版本校验通过后原子更新路由。
2. **停权/离职回收保全（`freeze-reclaim`）**：
   - 将目标机置为 `frozen`，切断所有访问并递增 `computers.control_epoch`；
   - 核查绑定该机的所有企业 Bot 状态：若存在处于 `frozen` 或 `handover_pending` 且尚未完成资产保全清单的 Bot，**返回 `preservation_required` 阻断回收**；
   - 若存在 `transferred`（已转交）Bot，在清理阶段使用 `mode = "bots_only"` 或仅清除离职者所属 Bot，绝不误删已转交资产；
   - 全部保全核验通过后调用 `POST /v1/runtime/wipe-user-state`，确认返回 `wiped = true` 后才置为 `reclaimed` 并上报 `reclaim_ready`；任一步擦除失败返回 `500 env_wipe_failed`，保持 `revoked` 并阻止环境被复用。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：需求 1 ～ 需求 14

- `botseat_core::screen_control`（零 IO）：纯 Rust `RfbClientMessages` 状态机、控制权租约迁移纯函数、显示/剪贴板参数校验。
- `botseat_core::execution_env`（零 IO）：多云电脑 7 态生命周期机、`ExecutionEnvironmentRouter` 隔离等级单调判定、受控本机授权匹配器、ACP 准入与副作用状态机。
- `botseat_core::network_policy`（零 IO）：私有 CIDR/掩码规范化、端口区间校验、128 条去重排序、模型私有 IP 过滤规则。
- `botseat_box_init`（Linux 原生 PID 1）：校验 Compose 根 `cgroup v2` 有限上限（兼容 `nsdelegate`）与已委派 `supervisor`/`desktops` 子组管理、卷权限、分阶段网络安装与失败回滚、`installs replay` 派发与进程监管。
- `botseat_computer::gateway`：`axum` HTTP `:8790` 全量端点、`EnvironmentLifecycleManager`、遥测采样器。
- `botseat_computer::runtime`：`RuntimeRegistry`（`NativeAgentLoop` + `AcpRuntimeAdapter`）、`PtyShellManager`、`VoiceNarrator`、`SendToUserSpeech`、`OfficeSpreadsheet`。
- `botseat_computer::browser`：`NativeCdpClient`、`BrowserBroker`、`BrowserProfileAuthority`。
- `botseat_computer::screen`：`ScreenBroker`、`ComputerControlStore`、`FrameStreamHub`。
- `botseat_computer::network`：`NetworkPolicyReconciler`、`BrowserNetworkTunnel`（`SO_MARK` 套接字 + `tun2socks` + DoH `:5353` + `egress`/`quality` 探针）。
- `botseat_computer::storage`：`BoxStoreSync`、`BotAgentStore`、`TranscriptMirror`、`DiskPressureMonitor`、`PackageReplay`。
- `botseat_server::screen_vnc` & `routes/execution_environment`：VNC 一次性票据代理、多机内部/外部路由、`HostMachineGrantService`、`ComputerNetworkPolicyService`。

### 3.2 数据结构

覆盖需求：需求 1 ～ 需求 14（表名严格对齐 Spec 002 `schema-and-migration.md`）

#### 3.2.1 `computers` 表（严格对齐 Spec 002 域 8 表 74）

| 字段 | PG17 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `UUID PK` | 是 | 云电脑唯一标识 | 应用层 UUID v7 |
| `owner_user_id` | `TEXT NOT NULL` | 是 | 所有者用户 ID（兼容 Hub 非 UUID `memberId`） | 强隔离所有权 |
| `enterprise_id` | `TEXT NULL` | 否 | 所属企业 ID（`NULL` 表示个人空间，非空表示企业空间） | 企业空间禁止个人 CRUD |
| `name` | `TEXT NOT NULL` | 是 | 展示名称 | 非空 |
| `role` | `TEXT NOT NULL` | 是 | `default` / `dedicated` / `ephemeral` | 同员工至多 1 台活跃 `default` |
| `lifecycle_state` | `TEXT NOT NULL` | 是 | 7 态生命周期值 | `provisioning` / `ready` / `degraded` / `draining` / `frozen` / `revoked` / `reclaimed` |
| `isolation_rank` | `INT NOT NULL` | 是 | 有序隔离等级数值 | 默认 `0`，严格禁止向下兼容降级 |
| `base_url` | `TEXT NOT NULL` | 是 | 控制面 `8790` URL | 内部专用，严禁透传前端 |
| `control_token_enc` | `BYTEA NULL` | 否 | AES-256-GCM 加密的独立控制令牌（遵循 Spec 002 密钥派生） | 为空则使用默认共享令牌 |
| `control_epoch` | `BIGINT NOT NULL` | 是 | 单调递增控制代际（对应 `X-BotSeat-Control-Epoch`） | 默认 `1`，排空/撤权递增 |
| `capabilities` | `JSONB NOT NULL` | 是 | 运行与分配扩展元数据（规范承载 `hubAllocationId`、`viewerHost`、`isolationTier`、`allocationRevision`、`policyRevision`、`healthStatus`、`expiresAt`、`notes` 等） | 默认 `'{}'::jsonb` |
| `browser_profile_mode` | `TEXT NOT NULL` | 是 | `shared` / `isolated` | 默认 `'shared'`；`dedicated` 强制 `'isolated'` |
| `image_ref` | `TEXT NULL` | 否 | 当前镜像引用与基线标识 | 定制衍生镜像审计 |
| `last_heartbeat_at` | `TIMESTAMPTZ NULL` | 否 | 最近健康探测/心跳时间 | 新鲜度判定依据 |
| `created_at` / `updated_at` | `TIMESTAMPTZ` | 是 | 时间戳 | 自动维护 |

#### 3.2.2 `runs`、`run_items` 与 `run_side_effects` 协同字段（严格对齐 Spec 002 域 4 表 26～28）

| 表与核心字段 | 说明 | 约束 |
| --- | --- | --- |
| `runs`（表 26）：`runtime_engine`, `runtime_adapter_id`, `ownership_epoch`, `target_computer_id`, `required_isolation_rank`, `desktop_required`, `working_directory`, `external_side_effect_state`, `pause_reason_code`, `status`, `result_summary` | `runtime_engine` 统一记录 `'native'` 或 `'acp'`（2026-12-22 移除老 Hub `'pi'` 映射壳）；暂停原因使用**独立列 `pause_reason_code`**（如 `paused_budget`、`paused_needs_verification`、`env_dedicated_unavailable`，**不再塞入 `result_summary`**）；同时直接记录 `required_isolation_rank`、`target_computer_id`、`desktop_required`、`working_directory` 与 `external_side_effect_state` | 仅允许当前 `ownership_epoch` 单所有者恢复暂停回合 |
| `run_items`（表 27）：`run_id`, `sequence`, `kind`, `status`, `payload` | 承载原生循环与 ACP 统一投影事件（`agent_message`/`reasoning`/`command`/`file_change`/`tool`/`compaction`/`error`） | `sequence` 回合内单调递增 |
| `run_side_effects`（表 28）：`action_id (UNIQUE)`, `run_id`, `bot_id`, `computer_id`, `action_type`, `classification`, `target_summary`, `external_ref`, `state (none\|pending_verify\|confirmed)`, `verification_decision`, `verified_by_user_id` | 外部写操作（`external_side_effect`）发起前预登记，防换机或 ACP 崩溃后盲目重放 | 未经唯一所有者核实不得清除 `pending_verify` |

#### 3.2.3 `approval_requests`、`system_settings`、`host_machines` 与 `host_machine_grants`（严格对齐 Spec 002 表 70、03、75、76）

| 表名 | 本 Spec 使用契约 |
| --- | --- |
| `approval_requests`（表 70） | `kind = 'computer_network_policy'` 承载 Bot 防火墙两阶段审批：`status` 严格对齐 Spec 002 枚举（`verification_pending` → `approval_pending` → `approved` → `consumed` / `denied` / `expired`，并带 `policy_version`、`consumed_at`）；`request_payload` 锁定 `{ channelId, sourceRunId, sourceCallId, expectedRevision, mode, mergedRules, widgetMessageId }` |
| `system_settings`（表 03） | 命名空间 `computer_display`（`{ default: {width, height}, byComputer: {...} }`）、`computer_network_policy`（`{ global: {mode, rules, revision}, byComputer: {...} }`）、`browser_network`（JSONB 落库统一 `source_order` 并带 `#[serde(alias = "sourceOrder")]` 兼容，HTTP/WS 线协议统一 `sourceOrder`：`{ deployment_id, mode, source_order: [...], revision, by_computer: {...} }`，与 `Spec 013` 严格一致） |
| `host_machines`（表 75） | `machine_id`、`device_kind (desktop\|mobile)`、`hardware_fingerprint_hash`、`capabilities`、`enabled`、`last_seen_at`；支持浏览器网络出口共享登记 |
| `host_machine_grants`（表 76） | `id`、`machine_id`、`owner_user_id`、`scope_type (task\|bot)`、`scope_id`、`allowed_capabilities`、`allow_browser_egress (BOOL DEFAULT false)`、`allow_host_shell`、`allow_file_transfer`、`expires_at`、`revoked_at` |

#### 3.2.4 `ComputerControlRecord`（`~/.botseat/computer-control.json`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `<botId>.generation` | `u64` | 是 | 单调递增控制代次 | 每次切换/释放严格 `+1` |
| `<botId>.owner` | `Option<String>` | 是 | 当前持有者 `controlId`（`null` 表示 Bot 可操作） | 正则 `^[a-zA-Z0-9:_-]{1,128}$` |

### 3.3 接口契约

覆盖需求：需求 1 ～ 需求 14（完整 8790 端点表、RFB 帧长表与事件 JSON 样例详见补充文档 [docs/computer-control-protocol.md](docs/computer-control-protocol.md)）

#### 3.3.1 Computer 控制面 `8790` 核心接口组

- **类型**：HTTP/1.1 + NDJSON Stream + MJPEG Stream
- **鉴权与门禁**：除 `GET /health/live` 与 `GET /health` 外全部强制校验 `Authorization: Bearer <token>`（常量时间比对）与 `X-BotSeat-Control-Epoch`（滞后返回 `409 env_control_token_epoch_stale`，非 `active` 生命周期对非查询/非控制端点返回 `409 env_frozen_by_lifecycle`）。
- **核心端点分组**：
  1. 健康与遥测：`GET /health/live`、`GET /health`、`GET /health/authenticated`、`GET /v1/runtime/lifecycle`、`GET /v1/system/telemetry`、`GET /v1/task-capabilities`、`GET /v1/runtime/acp/health`
  2. 排空与擦除：`POST /v1/runtime/drain`、`POST /v1/runtime/wipe-user-state`
  3. 回合与 Shell：`POST /v1/turns`（NDJSON 流）、`POST /v1/turns/:runId/cancel`、`POST /v1/bots/:botId/background-shells/{stop,stop-runs}`、`GET/DELETE /v1/context-sessions/:id`
  4. 屏幕与控屏：`GET/DELETE /v1/screens/:botId`、`GET /v1/screens/:botId/{frame,stream}`、`POST /v1/screens/:botId/{actions,clipboard,control,takeover,pause}`
  5. 浏览器与网络：`POST /v1/browser/clear-state`、`DELETE /v1/browser/state/:botId`、`GET /v1/browser-network`、`POST /v1/browser-network/{egress,quality}`、`GET /v1/computer-network-policy`
  6. 工作区与存储：`PUT /v1/workspaces/:botId`、`PUT /v1/directories`、`GET /v1/agent-stores`（支持 `ETag`/`304`）、`PUT/DELETE /v1/agent-stores/:botId`、`POST /v1/agent-stores/reconcile`、`GET/PUT/DELETE /v1/transcripts/:botId`、`DELETE /v1/box-store/agents/:botId`
  7. 表单、MCP、推理与兼容网关：`POST /v1/user-forms/:botId/:formId/{prepare,submit,dismiss,prefill}`、`/v1/mcp/connections/:id/*`、`POST /v1/infer`、`POST /v1/infer/stream`（保留 `/v1/inference/*` 兼容别名及服务商/认证管理路由）、`/v1/image-generation/*`、`/v1/dingtalk`（钉钉本地桥接兼容端点，归属 `botseat-computer` 8790 控制面）、`/v1/web-providers/check`、`/v1/bitwarden/check`

#### 3.3.2 Server 侧 VNC 票据与多云电脑 / 本机授权 / 防火墙 API

- **VNC 票据与代理**：
  - 票据签发：返回 `{ path: "/api/v0/bots/:botId/screen/vnc", protocols: ["botseat-vnc", "ticket.<43-char>"], password }`
  - WebSocket 升级：`GET /api/v0/bots/:botId/screen/vnc`（必须携带 `Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`，回传 `sec-websocket-protocol: botseat-vnc`）
  - 接管卡片回执：`POST /api/v0/channel-messages/:mid/computer-handoff`
- **多云电脑外部 API（个人模式可写，企业模式只读）**：
  - `GET /api/v0/execution-environments`、`GET /api/v0/execution-environments/telemetry`
  - `POST /api/v0/execution-environments`、`PATCH/DELETE /api/v0/execution-environments/:id`（支持 `?reassignToDefault=true`）、`POST /api/v0/execution-environments/:id/test`
- **多云电脑内部治理 API（Hub / 内部密钥鉴权）**：
  - `GET /api/internal/execution-environments`、`POST /api/internal/execution-environments/{sync,drain-switch,freeze-reclaim,freeze-employee,callback-verify}`、`PATCH /api/internal/execution-environments/host-machine-policy`、`POST /api/internal/execution-environments/:id/health-probe`
- **受控本机授权 API**：
  - `GET/POST /api/v0/host-machine-grants`、`DELETE /api/v0/host-machine-grants/:id`
- **防火墙与浏览器出口设置 API**：
  - `GET/PATCH /api/v0/server-settings/computer-network-policy`、`GET /api/v0/internal/computer-network-policy`、`GET /api/v0/internal/computer-display`
  - `GET/PATCH /api/v0/server-settings/browser-network`、WS 通道 `/api/v0/machines/channel/browser-network` ↔ `/api/internal/browser-network/channel`

## 4. 数据与状态模型

### 4.1 数据关系

- **1 实例 ↔ N 台 `computers`**：个人空间自动引导 1 台本地默认机（并支持手动扩展多台远程/本地容器）；企业空间由 `Hub 004` 同步本人获准电脑清单，至多 1 台活跃 `default`，可并存多台 `dedicated` 与 `ephemeral`。
- **1 台 `computers` ↔ 独立运行上下文**：每台电脑独立维护健康探测、网络策略应用版本、显示参数与控制代际 `control_epoch`；`dedicated` 与高隔离模式强制 `browser_profile_mode = "isolated"` 与独立 `directoryScope`。
- **1 个 `bot` ↔ 1 槽位屏幕与控制租约**：仅当 `desktop_required = true` 或 Viewer 打开画面时才延迟分配槽位（上限 100 槽位：`DISPLAY 100..199`、`RFB 5900..5999`、`WS 6200..6299`、`CDP 9300..9399`）；控制权租约按 `botId` 独立持久化。
- **1 次 `run` ↔ N 条 `run_side_effects`**：所有外部写操作先登记后执行，确保换机或 ACP 崩溃时可精确区分幂等可重跑与待人工核实。

### 4.2 状态流转

#### 云电脑 7 态生命周期状态机（`computers.lifecycle_state`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `provisioning` | 已登记等待就绪 | 新增电脑或 Hub 下发新分配 | 健康与网络策略校验均通过 → `ready`；超时/失败 → `degraded` |
| `ready` | 健康且可路由匹配隔离等级的任务 | 探测与策略版本对齐 | 健康失联/策略漂移 → `degraded`；换机/到期 → `draining`；停权/离职 → `frozen` |
| `degraded` | 异常或策略未确认，拒绝新派发 | 探活失败、策略错配或 Hub 失联 | 恢复健康且重验通过 → `ready`；换机/停权 → `draining`/`frozen` |
| `draining` | 排空中，拒收新回合与新接管 | 收到换机、维护或临时机到期指令 | 排空/暂停完成且 `control_epoch` 递增吊销 → `revoked` |
| `frozen` | 停权/离职冻结态，全面切断访问并保全资产 | 停权、离职或交接保全门禁触发 | 恢复在职 → `ready`；保全核验完成并吊销 → `revoked` |
| `revoked` | 旧机控制权永久失效，待彻底擦除 | 排空或冻结完成且旧代际作废 | `wipe-user-state` 全步成功并回报 Hub → `reclaimed` |
| `reclaimed` | 终态，确认无残留交还回收 | 擦除确认与保全门禁均通过 | 终态（不可复用） |

#### 屏幕控制权状态机（`ComputerControlStore`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `agent_active`（`owner = null`） | Bot 持有默认图形/CDP 控制权；Viewer 默认只读 | 初始态或当前持有者携带匹配 `(controlId, generation)` 释放 | 人类发起接管 → `transitioning` |
| `transitioning`（`controlPending = true`） | 切换中间态，阻断一切 Agent 与 Viewer 输入 | 收到合法 `takeover` 请求 | 终止 Agent 输入并完成临时文件 + `fsync` + `rename` 落盘 → `viewer_active` / `agent_active`；写盘失败回滚内存态 |
| `viewer_active`（`owner = controlId, generation = G`） | 唯一 Viewer 持有键鼠与剪贴板控制权，Bot 图形输入被拒 | 原子写盘提交成功 | 持有者以 `(controlId, G)` 释放 → `agent_active`；新设备 `force = true` 抢占 → `transitioning`（`G+1`）；`drain`/销毁 → 强制清空 |

#### ACP 回合状态机（叠加 `runs.status`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending_admission` | 待准入与所有权核验 | 发起 ACP 回合 | 校验通过 → `running`；失败 → `rejected_policy` |
| `running` | 受控子进程运行中 | 双重准入 + 隔离环境启动 | `completed` / `cancelled` / `failed` / `paused_budget` / `paused_needs_verification` |
| `paused_budget` | `Hub 003` 硬预算或不可计量暂停 | 预算策略触发暂停 | 限制解除且所有者恢复，或终止 |
| `paused_needs_verification` | 异常中断且存在 `pending_verify` 外部副作用 | 崩溃/断连/切换/超时遇未知外部写操作 | 唯一所有者选择“已确认继续 / 重试 / 终止” |

## 5. 错误处理

### 5.1 错误类型

- `401 unauthorized`：Control Token 常量时间比对失败、VNC 会话失效或企业内部调用未鉴权。
- `400 invalid_request` / `invalid_control_token_epoch`：路径穿越、非法 `browserProfileMode`、非法 CIDR/端口范围、非法代际号、超出 4 MiB 剪贴板或 1 MiB RFB 单帧限制。
- `403 forbidden` / `ACP_ADMISSION_DENIED`：VNC 票据失效/重放/Origin 不匹配、企业空间调用个人电脑写接口、非 Bot 唯一所有者操作、ACP 未入白名单或模型来源不受控。
- `409 env_control_token_epoch_stale` / `env_frozen_by_lifecycle` / `env_dedicated_unavailable` / `env_isolation_policy_unverified` / `preservation_required` / `run_not_dispatched`：代际滞后、环境排空或冻结、专属机离线禁降级、策略未对齐、离职交接资产未保全或策略 CAS 版本冲突。
- `429 too_many_requests`：VNC 待消费票据超 256 张或单 Bot 并发 Viewer / MJPEG 订阅者超 3 路。
- `500 env_wipe_failed`：擦除任一步失败，附带完整 `failedSteps` 明细。
- `503 dependency_unavailable`：工作区未就绪、出口连通性探测失败或内部状态不可用。

### 5.2 错误响应格式

```json
{
  "error": {
    "code": "env_dedicated_unavailable",
    "message": "Dedicated isolated computer is unavailable; task paused without fallback",
    "retryable": true,
    "details": {
      "computerId": "01941234-5678-7abc-8def-0123456789ab",
      "lifecycleState": "degraded",
      "requiredIsolationRank": 2
    }
  }
}
```

> 内部 `8790` 控制面同时保持对简洁字段 `{ "error": "<code>", "currentControlEpoch": 3 }` 与 `{ "wiped": false, "error": "env_wipe_failed", "failedSteps": [...] }` 的向前兼容，由 Server 路由层统一归一化为外部标准错误信封。

### 5.3 处理策略

1. **Fail-Closed 优先**：`botseat-box-init` 私有 cgroup/有限内存校验失败、RFB 遇到未知扩展、专属机离线、防火墙策略应用失败、网络隧道断连、企业 ACP 来源不可证明，全部立即拦截、断连或安全暂停，严禁静默降级或裸奔放行。
2. **输入中断无卡键**：Agent 图形操作被接管或取消打断时，在 `finally` 路径发送全部键码 `keyup` 与鼠标 `mouseup 1/2/3`，避免残留修饰键导致后续操作错乱。
3. **不丢数据不吞错**：`wipe-user-state` 任一步出错绝不上报成功；`box-store-sync` 在 `wipe_all` 之前必须先挂起定时快照并等待在途快照结束，防止异步写回已擦除的用户数据；浏览器优雅退出等待最长 5s 后才强制终止并原子发布 Profile。
4. **单侧控流与防重放**：外部写操作先登记 `run_side_effects`，异常中断置 `pending_verify` 交人工核实；防火墙审批、换机排空与离职交接均带幂等键。

## 6. 正确性属性

### 6.1 属性 1：容器内存与网络工程隔离硬边界

*对于任何* `computer` 容器启动、重启与内核 `rp_filter` 重置事件，系统都应该满足：无需外部 sidecar 容器即可通过 Compose `mem_limit`/`memswap_limit` 75% 封顶（禁 swap）并由 `botseat-box-init` 校验有限根上限及建立已委派 `supervisor`/`desktops` 子组（兼容 Linux `nsdelegate`）；当启用 `BOTSEAT_COMPUTER_NETWORK=1` 且出口隧道失效时，普通非特权应用公网 TCP 与未授权私有 TCP 流量 100% 被阻止，绝不泄漏至容器默认网口（同时诚实界定：在 `NOPASSWD: ALL` 下属于防误用与工程隔离，而非对抗恶意 root 的安全边界）。

**验证需求：** 需求 1、需求 8、需求 9

### 6.2 属性 2：屏幕控制权单代次互斥与 `SIGKILL` 崩溃原子性

*对于任何* 并发接管/抢占/滞后释放序列、任意字节切分的 RFB 3.8 流、异步鉴权延迟期间的断连/转移/网络错误，以及在落盘前与落盘后施加的真实进程 `SIGKILL`，系统都应该满足：任意时刻至多一个控制者；只读 Viewer 零输入穿透；已断连或旧代次的按键绝不转发或事后重放；进程重启后控制权归属与 `generation` 严格原子一致。

**验证需求：** 需求 6、非功能需求 2

### 6.3 属性 3：多云电脑隔离不降级与回收零误删/零残留

*对于任何* 个人或企业任务派发、换机排空与停权离职回收操作，系统都应该满足：实际目标满足 `isolation_rank >= max(bot, task)` 且绝不降级至低隔离机或本机；纯问答任务零图形槽位占用；`control_epoch` 递增后旧机零写入成功；未保全的待交接/已转交企业 Bot 绝不被回收误删，而确认 `reclaimed` 的环境零前任数据与浏览器登录态残留。

**验证需求：** 需求 2、需求 5、需求 11

### 6.4 属性 4：企业 ACP 模型单一受控与外部副作用不盲目重放

*对于任何* 企业空间 ACP 回合与异常中断场景，系统都应该满足：非白名单或非 `hub_managed` 模型来源 100% 拦截；ACP 子进程环境中零宿主密钥与第三方供应商凭据；计量缺失明确标示 `unknown`/`not_applicable` 绝不填 `0`；存在未确认 `external_side_effect` 的中断回合必落入 `paused_needs_verification`，未经唯一所有者核实绝不重放。

**验证需求：** 需求 3、需求 12

## 7. 测试策略

### 7.1 单元测试

- `crates/botseat-core`：
  - `RfbClientMessages` 确定性核心分片/粘包单测（覆盖握手 4 阶段、全部已知消息长度、未知类型 Fail-Closed、超 1 MiB 拒收；128 种子随机模糊移至发布前回归测试）；
  - `ComputerControlStore` 逻辑与 `ExecutionEnvironmentRouter` 隔离防降级、`HostMachineGrant` 匹配、`ComputerNetworkPolicy` CIDR/端口规范化与 128 条上限、磁盘压力迟滞状态机、`VoiceNarrator`/`SendToUserSpeech` 断句与脱敏单测；
  - `untrusted_tool_output` 围栏注入防护、`settleInterruptedToolCalls` 与 `END_TURN_HOLD_LIMIT` 单测。
- `crates/botseat-computer`：
  - `apt`/`pip`/`uv`/`npm -g` 解析与 1 GiB 缓存 LRU 淘汰单测（`FP-059`）；
  - `calamine` / `rust_xlsxwriter` 多 Sheet 表格往返单测；
  - `EnvironmentLifecycleManager` 代际单调与状态转换单测。

### 7.2 集成与协议级混沌测试

- **协议级屏幕接管混沌测试分层（`tests/blackbox/screen_control_chaos.rs`）**：
  - **日常验收门禁（快速确定性）**：
    - 确定性单次崩溃恢复：覆盖“落盘前暂停点（`before-persist`）”与“原子 `rename` 后、ACK 返回前暂停点（`after-persist-before-ack`）”各执行 1 次真实子进程 `SIGKILL`，验证重启后归属与 `generation` 原子一致且旧持有者延迟释放无效；
    - 核心混沌测试：小规模确定性 RFB 分片/粘包与并发抢占序列，以及 VNC 代理端到端异步鉴权延迟测试（延迟鉴权期客户端断连不重放按键、代次转移丢弃旧 Viewer 按键并保持画面流存活、鉴权通道断网 Fail-Closed 且恢复后新连接可用）。
  - **发布前回归测试（`--ignored` / Release 门禁）**：
    - 128 种子随机 RFB 分片/粘包模糊测试、30 种子 × 150 步随机并发接管/释放/重启压测，以及连续 20 轮双边界真实子进程 `SIGKILL` 压测。
- **Linux 容器内核实测套件（Docker Linux 环境，M1 优先在开启 `nsdelegate` 宿主执行）**：
  - `test-computer-memory-setup`：验证 Compose `mem_limit`/`memswap_limit` 75% 封顶下 `botseat-box-init` 无外部 helper 独立启机、在 `nsdelegate` 宿主通过根上限只读校验、`supervisor`/`desktops` 子组与 async-signal-safe `pre_exec` 限额生效、连续 `docker restart` 零失败；
  - `test-computer-network-linux`：验证 `lan`/`allowlist`、`models.json` 私有 IP 自动例外、强行改写 `rp_filter=2` 后公网回包不丢、Bot 防火墙双重卡片审批闭环；
  - `test-browser-network-linux`：验证 `botseat0` TUN + `SO_MARK` 隧道、DoH `:5353`、杀掉 `tun2socks` 时流量阻断零泄漏、6s 租约故障转移与 30s 稳定回切；
  - `test-package-replay`：安装 apt/pip/npm 包后重建 `computer` 容器，验证自动后台恢复及 `forget` 生效。
- **PG17 集成测试（`bash scripts/test-db.sh`）**：
  - `computers` 7 态同步/排空/保全、`host_machine_grants` 范围匹配与即时吊销、`approval_requests` 防火墙两阶段 CAS 事务、`run_side_effects` 幂等登记与人工核实。

### 7.3 端到端测试

- 双台 `computer` 容器（1 台 `default_shared` + 1 台 `dedicated_isolated`）+ 1 台模拟 `HostMachine` 联调：验证纯问答免开桌面、专属机离线暂停不降级、换机排空与旧机 `409` 迟到回调拦截、离职交接保全门禁与 `wipe-user-state` 无残留；
- 单台 `computer` 容器 + Mock `Hub 003` 联调 ACP：验证默认原生循环回归、不可控 ACP 拦截、受控 ACP 工具桥接、未知用量与硬预算暂停、模拟崩溃触发 `paused_needs_verification` 与人工核实恢复。

### 7.4 验证映射

| 需求 | FP 编号 | 设计章节 | 验证方式 |
| --- | --- | --- | --- |
| 需求 1 | `FP-046` | §2.1、§2.3.1 | Linux 容器 `botseat-box-init` 内存/swap/子组/重启实测 |
| 需求 2 | `FP-047` | §2.2、§3.3.1 | `8790` 全端点契约、代际 `409`、排空与 `wipe-user-state` 集成测试 |
| 需求 3 | `FP-048` | §2.2、§3.1 | 原生 Agent 循环、围栏防注入、中断结算与 `END_TURN_HOLD` 单测/集成 |
| 需求 4 | `FP-049` | §2.2、§3.1 | PTY 后台静默唤醒、`stop-runs` 与 `calamine`/`rust_xlsxwriter` 读写测试 |
| 需求 5 | `FP-050` | §2.2、§3.1 | 原生 WS CDP 18 工具、`BrowserBroker` 跨 Bot 同步、隔离 Profile 与重启留态测试 |
| 需求 6 | `FP-051` | §2.3.2、§3.2.4、§4.2、§6.2 | 日常验收：确定性双边界单次 `SIGKILL` + 核心混沌测试；发布前回归：128 种子模糊 + 30 种子并发 + 20 轮 `SIGKILL` |
| 需求 7 | `FP-052` | §2.2、§3.3.1 | 分辨率缓存保活、时区切换、4 MiB 剪贴板与 3 路 MJPEG 帧流测试 |
| 需求 8 | `FP-053` | §2.3.3、§3.2.3、§6.1 | Linux `nftables`/策略路由/`rp_filter` 重置容错与 Bot 双重审批 E2E |
| 需求 9 | `FP-054` | §2.2、§3.3.2、§6.1 | Linux `botseat0` TUN 隧道、故障零泄漏、30s 回切与 `egress`/`quality` 探针测试 |
| 需求 10 | `FP-055` | §2.2、§3.1 | `box-store-sync` 增量/GC、`agent-store` ETag 与低盘迟滞提醒台账测试 |
| 需求 11 | `FP-056` | §2.3.4、§3.2.1、§4.2、§6.3 | 双机路由、专属机故障禁降级、个人 CRUD、本机授权撤回、离职保全与衍生镜像校验 |
| 需求 12 | `FP-057` | §2.2、§3.2.2、§4.2、§6.4 | ACP 准入拦截、环境清洗、工具桥接、计量未知/硬预算暂停与中断人工核实测试 |
| 需求 13 | `FP-058` | §2.2、§3.1 | `VoiceNarrator` 静默门槛/脱敏与 `SendToUserSpeech` 中英文断句单测/集成 |
| 需求 14 | `FP-059` | §2.3.1、§7.1 | `apt`/`pip`/`uv`/`npm -g` 清单记录、`forget` 与重建容器后台自动恢复测试 |

## 8. 风险与待确认项

### 8.1 风险

- **原生 WebSocket CDP 替代重型浏览器驱动的长尾边界**：文件上传对话框、多 iframe 嵌套选择器与高并发页面崩溃重连需通过覆盖 18 工具的真实 Chromium 集成用例锁定行为一致性。
- **不同 Linux 宿主机内核与容器运行时（Docker / Lima / WSL2 / LXC）对 `cgroup v2 nsdelegate` 与 `nftables` 的能力差异**：已通过“Compose 写 `mem_limit`/`memswap_limit` + PID 1 只校验根上限并管理已委派子组”消除 `nsdelegate` 硬阻断，M1 阶段须优先在开启 `nsdelegate` 的 Linux 宿主完成实测；无 `cgroup v2` 或无界内存配置时明确 Fail-Closed 报错提示。
- **单机到多机全链路遗漏风险**：除主对话与 Worker 外，附件暂存、子代理、插件交换与外部消息媒体拉取均需统一收口至 `ExecutionEnvironmentRouter`，杜绝硬编码单一默认机 URL。

### 8.2 待确认项

- **多 Agent 联合复核（编码前门禁）**：待 `Spec 001` ～ `Spec 014` 全部定稿后，跨 Spec 核对 `Spec 007` 与 `Spec 003`（双容器 Compose 参数）、`Spec 008`（推理与生图代理）、`Spec 009`（语音旁白/流式消费）、`Spec 011`（企业 `Hub 003`/`004`/`008` 联合契约）与 `Spec 013`（宿主机设备通道）的接口字段一致性。
- **定制衍生镜像离线校验脚本发布形态**：确认在 `scripts/computer/verify-custom-image.sh` 之外，是否同步内置为 `botseat computer verify-image` 子命令供企业管理员直接离线核验。
