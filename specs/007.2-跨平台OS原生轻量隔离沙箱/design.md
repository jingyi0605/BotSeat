# 设计文档 - 跨平台 OS 原生轻量隔离沙箱与本地原生无容器安装

状态：Implemented

## 1. 概述

### 1.1 目标

- 彻底解决 macOS 与 Windows 客户端「安装服务到本地 + 不使用云电脑」仍被迫安装 Docker / Lima VM / WSL2 的痛点：新增 **`EngineKind::Native`（原生无容器进程引擎）**，默认直接托管原生 `botseat-daemon` + 原生/外部 PG17，完全不启用容器引擎；
- 构建纯 Rust、零 Node.js、零 WSL、零管理员权限的跨平台 OS 原生轻量沙箱引擎 **`crates/botseat-os-sandbox`**，作为原生无容器安装的默认沙箱后端（`BOTSEAT_SANDBOX_PROVIDER=os-sandbox`），同时作为桌面端 `botseat-host-bridge` 宿主机 Shell 的可选沙箱护栏；
- 建立与云电脑（`docker` / 无影 / E2B / Daytona / Boat）的清晰协同边界：通过 `SandboxExecutionDriver` 细粒度能力位静态裁剪不兼容的 `browser_*`/`screen_*` 工具，支持个人空间“本机原生 `os-sandbox` + 按需云电脑”多机共存与 `AgentHomeStore` 平滑升级，严守企业空间高隔离防降级门禁。

### 1.2 覆盖需求

- `requirements.md` 需求 1（零 IO 策略契约与 `SandboxProviderKind::OsSandbox`）
- `requirements.md` 需求 2（Windows 原生无 WSL/Docker/Admin 隔离后端）
- `requirements.md` 需求 3（macOS Seatbelt 与 Linux `bwrap` 原生后端及探针）
- `requirements.md` 需求 4（可选纯 Rust 本地 HTTP/SOCKS5 域名白名单代理）
- `requirements.md` 需求 5（`OsSandboxDriver` 生命周期、后台 Shell 与与云电脑能力协同）
- `requirements.md` 需求 6（`EngineKind::Native` 原生无容器安装与客户端向导闭环）
- `requirements.md` 需求 7（全栈集成、`HostShellJobManager` 护栏与企业隔离边界）
- `requirements.md` 非功能需求 1 ～ 3

### 1.3 技术约束

- **语言与工具链**：Rust Edition 2024（MSRV `1.86+`）+ 现有 React/TypeScript Tauri v2 桌面端；BotSeat 自身沙箱与原生运行时零 Node.js/Bun/Python 依赖；通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 与桌面端 `pnpm test`。
- **单向分层依赖**：
  - `crates/botseat-core`：零 IO、零网络、零平台 API；
  - `crates/botseat-os-sandbox`：仅依赖 `botseat-core`、`tokio`、`tracing`、`uuid` 以及条件编译的 `libc`（Unix）与 `windows-sys = "0.61"`（Windows，与 `apps/desktop/src-tauri` 对齐，零版本重复）；
  - `crates/botseat-worker`、`crates/botseat-host-bridge`、`crates/botseat-cli`、`crates/botseat-server` 复用 `botseat-os-sandbox` 与 `botseat-core`，彼此间保持单向边界。
- **零数据库表变更**：复用现有 83 表结构与 `computers.capabilities` JSONB（`providerKind: "os-sandbox"`）。
- **提示词缓存稳定性红线**：`os-sandbox` 隐藏 `browser_*`/`screen_*` 工具严格在构建静态工具目录阶段按 `SandboxExecutionDriver` 能力位完成，绝不在轮中或同 Epoch 改写顶层 `tools`。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TB
    subgraph Desktop["桌面端 (apps/desktop: SignInFlow / LocalDeployWizard / LocalServicesPanel)"]
        Wizard["安装服务到本地向导\n• 不使用云电脑(默认) => engine=native + sandbox=os-sandbox\n• 本地虚拟电脑(Docker) => engine=auto/external/managed + sandbox=docker\n• 外接云电脑 => engine=native + sandbox=wuying/e2b/daytona/boat"]
        Bridge["botseat-host-bridge\nHostShellJobManager (可选 sandbox_policy)"]
    end

    subgraph Cli["单静态二进制 CLI (crates/botseat-cli)"]
        EngSel["EngineSelector / EngineKind\n├── Native (默认用于不使用本地容器云电脑)\n├── External (Docker)\n├── ManagedLima (macOS VM)\n└── ManagedWsl (Windows WSL2)"]
        NativeEng["NativeEngine\n• 托管原生 botseat-daemon 进程 (PID/日志/优雅停机)\n• 托管原生便携/本机 PG17 或连接外部 DATABASE_URL\n• 零 Docker / 零 Lima / 零 WSL2"]
    end

    subgraph Daemon["原生运行的 botseat-daemon (Server + Worker + Web UI)"]
        Health["/api/v0/health\n真实探针 runtime.computer = ready | unavailable"]
        Router["ExecutionEnvironmentRouter\n• 个人空间：本机 os-sandbox 与按需云电脑共存\n• 企业空间：isolation_rank 单调防降级"]
        Loop["NativeAgentLoop\n按驱动能力位静态裁剪工具\n(os-sandbox: Shell + AwaitShell + FS，隐藏 browser_*/screen_*)"]
        Driver["OsSandboxDriver (SandboxExecutionDriver)\n+ BackgroundShell + Safe FsOp + AgentHomeStore"]
    end

    subgraph OsSandbox["crates/botseat-os-sandbox (纯 Rust 平台隔离引擎)"]
        Probe["probe_os_sandbox()"]
        Proxy["OsSandboxNetworkProxy\n按需 HTTP CONNECT + SOCKS5 白名单代理 (127.0.0.1:0)"]
        Win["Windows Backend\nJob Object + CreateRestrictedToken(WRITE_RESTRICTED)\n+ Workspace NTFS ACL + Env Isolation"]
        Mac["macOS Backend\nsandbox-exec -f <temp.sb>\n内核级文件 + 网络出站收口"]
        Lin["Linux Backend\nbwrap --ro-bind / / --bind <ws>\n敏感路径遮蔽 + --unshare-net"]
    end

    Wizard -->|botseat bootstrap / start / stop / status / logs| Cli
    EngSel --> NativeEng
    NativeEng -->|启动监管| Daemon
    Loop --> Driver
    Driver --> OsSandbox
    Bridge --> OsSandbox
    OsSandbox --> Probe & Proxy & Win & Mac & Lin
```

### 2.2 模块职责

| 模块 | 所属 Crate / 目录 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- | --- |
| `SandboxProviderKind::OsSandbox` & `os_sandbox` | `botseat-core` (`space_env.rs`, `os_sandbox.rs`) | `"os-sandbox"` 枚举、零 IO 策略校验、域名通配符/SSRF 判定、Seatbelt `.sb` 渲染、`bwrap` argv 构造 | 策略/域名/路径 | 校验结果、平台策略文本/参数 |
| `OsSandboxNetworkProxy` | `botseat-os-sandbox` (`proxy.rs`) | 按需在 `127.0.0.1:0` 启停纯 Rust HTTP `CONNECT` + 明文 HTTP + SOCKS5 代理 | `OsSandboxNetworkPolicy` | `ProxyHandle` |
| `Windows/Mac/Linux Backend` & `probe` | `botseat-os-sandbox` (`platform/*`, `probe.rs`, `launcher.rs`) | 三平台原生进程隔离、整树销毁与平台原语可用性探针 | `OsSandboxSpawnSpec` | `SandboxedChild` / `OsSandboxProbeReport` |
| `OsSandboxDriver` & 能力位 | `botseat-worker` (`sandbox/os_sandbox.rs`, `sandbox/mod.rs`, `agent_loop/loop_runner.rs`) | 实现 `SandboxExecutionDriver`、后台 Shell（Spec 007.1）、安全 `fs_op`、`AgentHomeStore` 与 `supports_browser`/`supports_screen` 静态工具裁剪 | 工具调用 / 生命周期请求 | 沙箱执行结果、裁剪后的静态工具目录 |
| `NativeEngine` & 原生 PG17 托管 | `botseat-cli` (`engine/native.rs`, `engine/mod.rs`, `config/manifest.rs`, `commands/*`) | 原生无容器引擎：解析/验签原生 `botseat-daemon` 与 PG17、执行 `initdb`/`pg_ctl`、监管 daemon PID/日志/健康探测/自启/卸载 | CLI 参数与 `.env` | 原生安装实例与全套状态/日志输出 |
| 桌面端本地安装与托管管理 | `apps/desktop` (`LocalDeployWizard.tsx`, `LocalServicesPanel.tsx`, `src-tauri/src/local_deploy/*`) | “不使用云电脑”默认走 `engine = "native"` + `sandboxProvider = "os-sandbox"`；兼容既有容器部署 | 用户表单与状态轮询 | `botseat` CLI 调用与状态展示 |
| `HostShellJobManager` 护栏 | `botseat-host-bridge` (`shell_jobs.rs`) | 当 `sandbox_policy` 为 `Some` 时经 `OsSandboxLauncher` 执行，缺省 `None` 零回归 | `HostShellJobRequest` | `HostShellJobView` |

### 2.3 关键流程

#### 2.3.1 客户端「安装服务到本地 + 不使用云电脑」默认原生安装流程（macOS & Windows 统一）

1. **客户端选择与引擎自动映射**：
   - 用户在桌面端 `LocalDeployWizard` 选择「安装服务到本地」：
     - **模式 1（默认推荐）：不使用云电脑（原生轻量安装）** → `engine = "native"`、`sandboxProvider = "os-sandbox"`（高级选项可改 `none` 或第三方云电脑，同样默认 `engine = "native"`）；
     - **模式 2：使用本地虚拟电脑（Docker 容器）** → `engine = "auto"`（或用户指定 `external`/`managed`）、`sandboxProvider = "docker"`。
   - 当 `engine == "native"` 时，桌面端 Preflight **跳过 Docker/Lima/WSL2 错误警告与“启用 WSL”按钮**，改为展示当前 OS 原生沙箱探针与本机端口/磁盘检查状态。
2. **`botseat bootstrap --engine native --sandbox os-sandbox` 执行流程**：
   - **Stage 1 (`detect`)**：校验 `api_port`（仅检查单 API 端口，不占 `6200-6299` VNC 端口）与磁盘空间（原生安装最低可用磁盘门槛放宽至 `1 GiB`，内存门槛放宽至 `1 GiB`，彻底照顾低配办公机）；探测 `probe_os_sandbox()` 确认平台沙箱可用（仅当 `sandbox == os-sandbox` 时校验）。
   - **Stage 2 (`runtime`)**：
     - 定位原生 `botseat-daemon`：按顺序查找 ① `BOTSEAT_DAEMON_BIN` 显式覆盖 → ② 与 `botseat` CLI 同目录的 `botseat-daemon(.exe)` → ③ `<install_dir>/runtime/bin/botseat-daemon(.exe)` → ④ 从官方 Release 经 `SHA256SUMS` + Sigstore 验签下载对应平台原生二进制；
     - 定位原生 PostgreSQL 17（仅当未配置外部 `DATABASE_URL`）：按顺序查找 ① `BOTSEAT_POSTGRES_BIN_DIR` → ② `<install_dir>/runtime/postgres/bin/`（便携版 PG17，缺失时走 `SHA256SUMS` + Sigstore 验签下载解压）→ ③ 系统 `PATH` / 标准安装目录（macOS Homebrew `postgresql@17` / Postgres.app，Windows `Program Files\PostgreSQL\17\bin`）中版本匹配 PG17 的 `initdb`/`pg_ctl`/`postgres`/`pg_isready`。
   - **Stage 3 (`config`)**：原子生成 `.env`（保留既有 4 个密钥），写入 `BOTSEAT_SANDBOX_PROVIDER=os-sandbox`、`BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT=<install_dir>/data/os-sandbox`、`BOTSEAT_DB_MODE=embedded`（或 `external`）、`BOTSEAT_API_PORT=<port>`，写入 `installation.json`（`engine.kind = "native"`，锁定引擎类型防误切）。
   - **Stage 4 (`database`)**：若为本地原生 PG17，挑选空闲回环端口（默认 `55432` 或从 `55432..55532` 探测并写入 `.env` 的 `BOTSEAT_NATIVE_PG_PORT` 与 `DATABASE_URL`），在 `<install_dir>/data/postgres` 幂等执行 `initdb -U botseat -A scram-sha-256 --pwfile=...` 并通过 `pg_ctl start`（`-o "-h 127.0.0.1 -p <pg_port> -k <socket_dir>"`）启动，轮询 `pg_isready` 就绪。
   - **Stage 5 (`daemon`)**：以前台脱钩后台进程方式启动原生 `botseat-daemon`（注入 `.env`、重定向日志至 `<install_dir>/logs/daemon.log` 并记录 `<install_dir>/run/daemon.pid`；`botseat-daemon` 自动执行 83 表 PG17 迁移）。
   - **Stage 6 (`health` & `owner`)**：轮询 `GET http://127.0.0.1:<api_port>/api/v0/health` 直到 `status == "ready"` 且 `runtime.computer == "ready"`（`none` 时为 `"disabled"`），执行既有 `owner-credentials` 初始化并登记原生开机自启（macOS LaunchAgent / Windows 登录注册表 Run 或计划任务，遵循既有 `manage_os_services` 开关）。
3. **原生安装生命周期命令（完全透明复用现有 CLI 入口）**：
   - `botseat start`：按序启动原生 PG17（若本地托管）→ 启动 `botseat-daemon` → 等待 `/api/v0/health`；
   - `botseat stop`：向 `daemon.pid` 发优雅停止信号（Unix `SIGTERM` / Windows 优雅关闭或 `TerminateProcess`）等待最多 15s → `pg_ctl stop -m fast`；
   - `botseat restart [worker]`：平滑重启 `botseat-daemon`（不强制重启 PG17）；
   - `botseat status --json`：只读检查 PG17 与 `daemon.pid` 存活 + `/api/v0/health`，返回与容器模式同构的 `StatusSnapshot`（`engine.kind = "native"`，`services` 含 `worker` 逻辑服务项）；
   - `botseat logs`：直接读取/流式 tail `<install_dir>/logs/daemon.log` 并经 `SensitiveRedactor` 脱敏；
   - `botseat uninstall [--purge-data]`：停止进程、移除自启服务、按 `--purge-data` 决定是否清理 `<install_dir>/data/`。

#### 2.3.2 Windows 零管理员权限原生隔离启动流程

1. **目录准备**：在 `<workspace_root>/<bot_id>/` 下创建 `workspace/`（工作区）、`.botseat-tmp/`（隔离临时目录）、`.botseat-home/`（隔离 `USERPROFILE`/`APPDATA`/`LOCALAPPDATA`），均归属当前登录用户。
2. **工作区 NTFS DACL 授权（零管理员权限）**：
   - 采用标准内置限制 SID `S-1-5-12`（`NT AUTHORITY\RESTRICTED`），规避 Capability SID 在 `CreateRestrictedToken` 下的 `ERROR_INVALID_PARAMETER` 问题；
   - 通过 `GetNamedSecurityInfoW` + `SetEntriesInAclW` + `SetNamedSecurityInfoW` 仅向当前用户拥有的 `workspace/`、`.botseat-tmp/`、`.botseat-home/` 追加可继承的 `S-1-5-12` 读写删 ACE（标准用户对自有目录即有 `WRITE_DAC` 权限，无需 UAC）。
3. **写受限令牌（`CreateRestrictedToken`）**：
   - 调用 `CreateRestrictedToken(token, DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED, 0, null, 0, null, 1, &[S-1-5-12], &mut restricted_token)`：
     - **读兼容**：系统目录与已安装工具链（`powershell.exe`/`cmd.exe`/`git`/`python`/`node`/`cargo`）与 Schannel TLS 保持正常可用；
     - **写隔离**：内核强制校验主令牌 + `S-1-5-12`，工作区及沙箱临时目录外的任何写/删操作均被内核拒绝（`Access Denied`）。
4. **环境清洗 + 按需代理注入 + Job Object 绑定**：
   - 剔除服务端密钥环境变量，保留 Windows 工具链基础变量并重定向 `USERPROFILE`/`HOME`/`TEMP`/`TMP`/`APPDATA`/`LOCALAPPDATA`；
   - `Allowlist`/`DenyAll` 时注入 `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` 指向纯 Rust 本地代理；
   - 创建 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Job Object，`CreateProcessAsUserW(..., CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT)` → `AssignProcessToJobObject` → `ResumeThread`，退出/取消/超时调用 `TerminateJobObject` 瞬杀整棵进程树。

#### 2.3.3 macOS Seatbelt（`sandbox-exec`）与 Linux `bubblewrap`（`bwrap`）启动流程

- **macOS**：动态渲染 `.sb` 策略至 `0600` 临时文件（默认禁写全盘、仅放行 `<workspace>` + `<sandbox_tmp>` + 最小 `/dev` 写节点；后置强制禁写 `.git/hooks`/`.bashrc`/`.zshrc`/`.gitconfig`；显式禁读 `~/.ssh`/`~/.aws`/`~/.gnupg`/`~/.config/gcloud` 及策略追加路径；`Allowlist` 时 `(deny network-outbound (remote ip "*:*"))` 并仅放行 `localhost:<proxy_ports>`；`DenyAll` 禁止所有 IP 出站），通过 `/usr/bin/sandbox-exec -f` 在独立进程组（`setsid`）启动，结束/Drop 自动清理 `.sb`。
- **Linux**：探针自检 `bwrap --ro-bind / / -- true`；执行时 `--ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --bind <ws> <ws> --bind <tmp> <tmp> --die-with-parent --new-session`，对存在的敏感目录挂载 `--tmpfs` 遮蔽，工作区内 `.git/hooks` 等覆盖 `--ro-bind`；`DenyAll` 追加 `--unshare-net`，`Allowlist` 注入本地代理地址并记录执行模式；缺 `bwrap` 或禁用 userns 严格 Fail-Closed。

#### 2.3.4 纯 Rust 本地 HTTP/SOCKS5 域名白名单代理流程

- `Unrestricted` 模式：**不监听任何端口、零任务开销**；
- `Allowlist` 模式：按需绑定 `127.0.0.1:0`（HTTP/HTTPS `CONNECT` + 明文 HTTP 与 SOCKS5 RFC 1928 双监听器）；每个目标经 `evaluate_network_target` 校验 `denied_domains > private_ip_guard > allowed_domains`，并在连接前解析 DNS 校验全部结果 IP 非私网/回环/链路本地（防 DNS Rebinding / SSRF，除非显式 `allow_private_networks = true`），拒绝返回 HTTP `403` / SOCKS5 `0x02`；
- `DenyAll` 模式（Windows 协作式兜底）：按需监听恒拒代理端点，对任何连接直接返回 `403` / `0x02`；
- 会话结束或 Drop 立即关闭监听器并取消所有转发任务。

#### 2.3.5 与云电脑的能力平衡与共存流程

1. **驱动能力位静态声明**：在 `SandboxExecutionDriver` 新增默认方法：
   - `exposes_sandbox_tools(&self) -> bool`（`!= None`）
   - `supports_browser(&self) -> bool`（默认 `true`，`None` 与 `OsSandbox` 返回 `false`）
   - `supports_screen(&self) -> bool`（默认 `true`，`None` 与 `OsSandbox` 返回 `false`）
2. **静态工具目录裁剪**：`NativeAgentLoop` 与 `daemon_executor` 在构建会话静态工具目录时：
   - 仅当 `exposes_sandbox_tools()` 为 `true` 时注入 `Shell`、`AwaitShell`、文件读写工具；
   - 仅当 `supports_browser()` 为 `true` 时将 `browser_*` 纳入 Tier 3 延迟发现目录；
   - 仅当 `supports_screen()` 为 `true` 时暴露云电脑控屏工具（不影响 `Spec 013` 宿主机 `HostScreen`）。
3. **多机共存与平滑升级**：个人原生安装后（默认 `os-sandbox`），用户随时可在「电脑管理」注册远程 Docker 虚拟电脑或第三方云电脑（`computers` 表不同行对应不同 `providerKind`），不同 Bot 可分别绑定本机 `os-sandbox` 与云电脑；企业空间中 `os-sandbox` 的 `isolation_rank` 恒为 `0`，高隔离任务经 `ExecutionEnvironmentRouter` 严格只路由到合规云电脑。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1 ～ 7

- `botseat_core::space_env::SandboxProviderKind::OsSandbox` & `botseat_core::os_sandbox`
- `botseat_os_sandbox::{OsSandboxLauncher, OsSandboxNetworkProxy, probe_os_sandbox}`
- `botseat_worker::sandbox::OsSandboxDriver` & `SandboxExecutionDriver` 细粒度能力位
- `botseat_cli::engine::native::NativeEngine` & `EngineKind::Native`
- `apps/desktop`：`LocalDeployWizard` / `LocalServicesPanel` / `src-tauri/src/local_deploy`
- `botseat_host_bridge::shell_jobs::HostShellJobManager` 可选 `sandbox_policy`

### 3.2 数据结构

覆盖需求：1 ～ 7

#### 3.2.1 `OsSandboxPolicy` 与 `OsSandboxNetworkPolicy`（`crates/botseat-core/src/os_sandbox.rs`）

| 字段 | 类型 | 必填 | 默认值 | 说明 |
| --- | --- | --- | --- | --- |
| `workspace_dir` | `String` | 是 | 无 | Bot 可写工作区绝对路径 |
| `extra_writable_dirs` | `Vec<String>` | 否 | `[]` | 额外允许写目录 |
| `deny_read_paths` | `Vec<String>` | 否 | 默认敏感路径集合 | 禁读敏感路径（支持 `~/` 展开） |
| `mandatory_deny_write_names` | `Vec<String>` | 否 | `[".git/hooks", ".bashrc", ".zshrc", ".gitconfig"]` | 强制禁写配置/钩子 |
| `network.mode` | `OsSandboxNetworkMode` | 是 | `Unrestricted` | `unrestricted` \| `allowlist` \| `deny_all` |
| `network.allowed_domains` | `Vec<String>` | 否 | `[]` | 允许域名（支持精确与 `*.domain`） |
| `network.denied_domains` | `Vec<String>` | 否 | `[]` | 显式拒绝域名（优先级高于白名单） |
| `network.allow_private_networks` | `bool` | 否 | `false` | 是否允许代理连接私网/回环 IP |
| `memory_limit_bytes` | `Option<u64>` | 否 | `None` | 可选子进程树内存上限 |

#### 3.2.2 `EngineKind` 与 `EngineSelector` 扩展（`crates/botseat-cli`）

| 枚举 | 新增变体 | 序列化值 | 含义 |
| --- | --- | --- | --- |
| `EngineKind` | `Native` | `"native"` | 本地原生无容器进程引擎（原生 `botseat-daemon` + 原生/外部 PG17） |
| `EngineSelector` | `Native` | `"native"` | 显式指定原生无容器引擎；当 `Auto` 且 `sandbox != docker` 时默认自动选 `Native` |

#### 3.2.3 `HostShellJobRequest` 增量兼容字段（`crates/botseat-core/src/host_bridge/host_jobs.rs`）

| 新增字段 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `sandbox_policy` | `Option<OsSandboxPolicy>` | `None` | `#[serde(default, skip_serializing_if = "Option::is_none")]`，缺省与既有完全一致 |

### 3.3 接口契约

覆盖需求：1、4、5、6、7

#### 3.3.1 环境变量与原生目录布局

| 变量名 | 默认值 | 说明 |
| --- | --- | --- |
| `BOTSEAT_SANDBOX_PROVIDER` | `docker`（原生安装写入 `os-sandbox`） | 新增 `os-sandbox` |
| `BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT` | `<install_dir>/data/os-sandbox` | `OsSandboxDriver` 工作区根目录 |
| `BOTSEAT_OS_SANDBOX_NETWORK_MODE` | `unrestricted` | `unrestricted` \| `allowlist` \| `deny_all` |
| `BOTSEAT_OS_SANDBOX_ALLOWED_DOMAINS` | 空 | 逗号分隔域名白名单 |
| `BOTSEAT_DAEMON_BIN` | 自动发现/下载 | 可选覆盖原生 `botseat-daemon` 路径 |
| `BOTSEAT_POSTGRES_BIN_DIR` | 自动发现/下载 | 可选覆盖原生 PG17 `bin` 目录 |
| `BOTSEAT_NATIVE_PG_PORT` | `55432`（自动避让空闲端口） | 本地原生托管 PG17 回环端口 |

原生安装目录布局（`<install_dir>`）：
```text
<install_dir>/
  .env
  installation.json          # engine.kind = "native"
  runtime/
    bin/botseat-daemon(.exe) # 原生 daemon 二进制（若未复用同目录）
    postgres/                # 便携原生 PG17（仅本地托管且未用系统 PG17 时）
  data/
    postgres/                # PG17 PGDATA
    assets/                  # 上传资产目录
    os-sandbox/<bot_id>/     # OsSandboxDriver 各 Bot 隔离工作区
  run/
    daemon.pid               # 原生 daemon PID 文件
    postgres/                # Unix socket 目录（Unix）
  logs/
    daemon.log               # botseat-daemon 标准输出/错误日志
    postgres.log             # 本地 PG17 日志
```

#### 3.3.2 桌面端与 CLI 契约

- `apps/desktop/src-tauri/src/local_deploy/installation.rs`：`ALLOWED_SANDBOX_PROVIDERS` 增加 `"os-sandbox"`；`expected_core_services_for_sandbox("os-sandbox")` 返回 `vec!["worker"]`；`LocalDeployStartRequest.engine` 接受 `"native"`，且前端选择「不使用云电脑」时默认传 `engine: "native", sandboxProvider: "os-sandbox"`；
- `GET /api/v0/health`：`os-sandbox` 模式下 `runtime.computer` 反映真实 `probe_os_sandbox()` 结果（`"ready"` / `"unavailable"`）；
- `botseat doctor`：`EngineKind::Native` 跳过 Docker/Lima/WSL 检查，改为校验原生 `botseat-daemon`、PG17 可用性与 `probe_os_sandbox()`。

## 4. 数据与状态模型

### 4.1 引擎选择矩阵（`EngineSelector` × `SandboxProviderKind`）

| 用户/客户端场景 | `sandbox_provider` | `EngineSelector` | 实际解析的 `EngineKind` | 是否启用容器 |
| --- | --- | --- | --- | --- |
| 安装服务到本地 + 不使用云电脑（默认） | `os-sandbox` | `auto` / `native` | `Native` | **否** |
| 安装服务到本地 + 纯对话无沙箱 | `none` | `auto` / `native` | `Native` | **否** |
| 安装服务到本地 + 外接第三方云电脑 | `wuying` / `e2b` / `daytona` / `boat` | `auto` / `native` | `Native` | **否** |
| 安装服务到本地 + 本地虚拟电脑（Docker） | `docker` | `auto` / `external` / `managed` | `External` / `ManagedLima` / `ManagedWsl` | **是** |
| 已有容器安装升级/启停 | 任意（已锁定 `installation.json`） | 任意（严格锁定不漂移） | 保持原 `manifest.engine.kind` | 保持原状 |

### 4.2 `OsSandboxDriver` 后台 Shell 状态流转

对齐 Spec 007.1：`running -> completed | failed | killed`，带 `256 KiB` 有界输出、`Arc<Notify>`、`notified` 去重标志与 `poll_shell_completions` / `ack_shell_completions`。

## 5. 错误处理

### 5.1 错误类型

- `os_sandbox_policy_invalid`（`400`）：非法路径/空字节/越界策略；
- `os_sandbox_unavailable`（`503`）：平台原语不可用（Fail-Closed）；
- `os_sandbox_acl_failed`（`503`）：Windows 工作区 NTFS ACE 授权失败（如非 NTFS 或系统目录）；
- `os_sandbox_spawn_failed`（`503`）：受限令牌 / Seatbelt / `bwrap` 启动失败；
- `os_sandbox_proxy_failed`（`503`）：纯 Rust 本地代理初始化失败；
- `native_runtime_missing`（CLI `DeployErrorCode`）：原生 `botseat-daemon` 或 PG17 未找到且无法下载；
- `browser_not_supported` / `screen_not_supported`（`503`）：`os-sandbox` 诚实拒绝浏览器/控屏调用。

### 5.2 处理策略

1. 任何平台隔离原语失败严格 Fail-Closed，严禁静默裸跑；
2. 已有 `installation.json` 严格锁定 `engine.kind`，绝不静默在 `native` 与容器引擎间漂移破坏已有数据卷；
3. 所有临时 `.sb`、Win32 Job/Token 句柄、按需代理监听器均通过 RAII `Drop` 确定性清理。

## 6. 正确性属性

### 6.1 属性 1：无云电脑默认零容器不变量

*对于任何* 在 macOS 或 Windows 客户端新建的「安装服务到本地 + 不使用云电脑」安装（`sandbox_provider` 为 `os-sandbox`、`none` 或第三方云电脑，且未显式指定容器引擎），`botseat-cli` 与桌面端必须解析为 `EngineKind::Native`，不得调用 `docker`、`limactl` 或 `wsl.exe`。

**验证需求：** 需求 6.1、需求 6.3

### 6.2 属性 2：Fail-Closed 与工作区写边界不变量

*对于任何* 开启 `os-sandbox` 的执行请求，原语异常必须拒绝启动；成功启动后，`fs_op` 拒绝对工作区外的软链/越界访问，OS 内核拒绝向工作区及沙箱临时目录之外写入。

**验证需求：** 需求 2、需求 3、需求 5.3

### 6.3 属性 3：静态工具裁剪与前缀缓存不变量

*对于任何* 绑定 `OsSandboxDriver` 的 Bot，会话初始化构建静态工具目录时暴露 Shell / `AwaitShell` / 文件工具且不暴露 `browser_*` / `screen_*`，且在回合执行中途绝不动态修改顶层 `tools` 列表。

**验证需求：** 需求 5.4

### 6.4 属性 4：零破坏向后兼容不变量

*对于任何* 既有 `docker`/`managed-lima`/`managed-wsl` 安装目录以及 `sandbox_policy = None` 的宿主机 Shell 请求，行为与升级前保持 100% 一致；企业高隔离任务永不降级到 `os-sandbox`。

**验证需求：** 需求 6.2、需求 7.2、需求 7.3

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`SandboxProviderKind::OsSandbox`、`OsSandboxPolicy` 校验、域名通配符/SSRF 拦截、Seatbelt `.sb` 与 `bwrap` argv 快照；
- `botseat-os-sandbox`：纯 Rust HTTP `CONNECT` / 明文 HTTP / SOCKS5 代理白名单/黑名单/SSRF/关闭释放测试；
- `botseat-cli`：`EngineKind::Native` 引擎解析矩阵（`auto` + 非 Docker 选 `native`、`auto` + `docker` 选容器、既有 manifest 锁定不漂移）、原生目录/PG17 初始化与启停状态机模拟测试；
- `apps/desktop`：`LocalDeployWizard` 单测（默认“不使用云电脑”选 `engine=native` + `sandboxProvider=os-sandbox`，切换“本地虚拟电脑”恢复容器引擎）、`src-tauri` `installation.rs` 校验单测。

### 7.2 集成与实机测试

- **macOS 本机实测**：
  1. 真实 `/usr/bin/sandbox-exec` 沙箱：工作区可写、工作区外写被拒、敏感路径读被拒、`.git/hooks` 禁写、`Allowlist` 直连被内核拦截而走纯 Rust 代理放行、`DenyAll` 断网、`kill_tree` 杀后代进程；
  2. 真实 `EngineKind::Native` 端到端冒烟：在临时目录调用真实 `botseat-cli` + 原生 `botseat-daemon` + 本地原生 PG17（不启动任何 Docker/Lima），完整跑通 `bootstrap -> status -> /api/v0/health -> logs -> restart -> stop -> start -> uninstall`；
  3. 真实 `OsSandboxDriver`（后台 Shell `AwaitShell`、安全 `fs_op`、工具目录自动隐藏 `browser_*`/`screen_*`）与 `HostShellJobManager` 可选护栏实测；
- **Linux 远端实测（`10.255.0.45`）**：真实 `bwrap` 隔离与探针实测；
- **Windows 编译与契约验证**：交叉/条件编译检查 `platform/windows.rs` 与 `engine/native.rs` Windows 分支，并沉淀 Windows 实机一键验收脚本；
- **PG17 回归测试**：`bash scripts/test-db.sh` 验证服务端健康接口、多电脑路由与企业隔离防降级零回归。

### 7.3 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §3.1、§3.2.1 | `cargo test -p botseat-core` |
| `requirements.md` 需求 2 | `design.md` §2.3.2 | Windows 后端条件/交叉编译检查 + 策略单测 + Windows 实机验收脚本 |
| `requirements.md` 需求 3 | `design.md` §2.3.3 | 本机 macOS `sandbox-exec` 实测 + 远端 Linux `bwrap` 实测 |
| `requirements.md` 需求 4 | `design.md` §2.3.4 | `cargo test -p botseat-os-sandbox proxy` |
| `requirements.md` 需求 5 | `design.md` §2.3.5、§4.2 | `cargo test -p botseat-worker os_sandbox` + 工具可见性测试 |
| `requirements.md` 需求 6 | `design.md` §2.3.1、§3.2.2、§4.1 | `cargo test -p botseat-cli` + macOS 原生无容器端到端实测 + 桌面端 `pnpm test` |
| `requirements.md` 需求 7 | `design.md` §2.2、§3.3.2 | `bash scripts/test-db.sh` + `cargo test -p botseat-host-bridge` |

## 8. 风险与待确认项

### 8.1 风险

- **原生二进制与便携 PG17 发布分发**：桌面端发版打包时，需将对应平台的原生 `botseat-daemon(.exe)` 与 `botseat(.exe)` 置于同目录（或由发布流水线同步校验下载至 `<install_dir>/runtime/bin/`）；原生便携 PG17 压缩包随发版流水线补充前，`NativeEngine` 优先支持本机已安装的 PG17（如 Homebrew `postgresql@17` / Windows 官方 PG17）或外部 `DATABASE_URL`，并在缺失时给出一步到位指引；
- **Windows 无管理员权限网络边界**：诚实声明为协作式代理隔离（内核写隔离由 `WRITE_RESTRICTED` + NTFS ACL 强制保障）；
- **Windows 非 NTFS 分区**：ACL 授权失败时 Fail-Closed 并提示将工作区目录置于本机 NTFS 分区；
- **macOS 托管静态 Web UI 路径**：原生 `botseat-daemon` 运行时若未设置 `BOTSEAT_WEB_ROOT`，桌面端直连 API 不受影响，托管 Web UI 仅在存在静态目录时挂载。

### 8.2 待确认项

- 便携版 PG17 压缩包发布流水线（GitHub Release 打包 macOS/Windows PG17 资产）是否同步在本 Spec 补齐脚本，或本 Spec 先完成 `NativeEngine` 下载/验签/自动发现本机 PG17 + 外部 `DATABASE_URL` 全链路、便携包 CI 构建随发版流程统一接入（当前设计采用后者，确保本 Spec 内即可实机端到端验收通过）。
