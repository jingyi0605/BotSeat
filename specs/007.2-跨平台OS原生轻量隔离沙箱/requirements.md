# 需求文档 - 跨平台 OS 原生轻量隔离沙箱与本地原生无容器安装

状态：Implemented

## 简介

目前在 macOS 与 Windows 客户端执行「安装服务到本地」时，即使选择「不使用云电脑」（例如仅运行本地轻量服务，不启动本地 `computer` 容器），`botseat-cli` 与桌面端仍会默认要求检测或安装 Docker Desktop / Managed Lima VM（macOS）/ Managed WSL2（Windows）容器引擎来运行 `worker` 容器。在 Windows 上 WSL2 内存开销重、依赖 Hyper-V/虚拟化开关且常需重启，在 macOS 上 Lima VM 同样占用大量磁盘与内存，造成个人用户安装门槛过高；而如果只切到 `none` 模式，Bot 又会完全丧失命令行与文件操作能力。

本 Spec 结合 Anthropic 开源 `sandbox-runtime` 的“无容器 OS 原生隔离 + 本地出站代理白名单”设计思想，立足本项目**纯 Rust、单静态二进制、零 Node.js 运行时依赖**约束，打通两大闭环：
1. **原生无容器安装闭环（`EngineKind::Native`）**：无论 macOS 还是 Windows，只要在客户端或 CLI 选择「安装服务到本地 + 不使用云电脑」，默认直接采用**原生进程安装**（原生 `botseat-daemon` + 原生托管/外部 PG17），**不默认启用 Docker / Lima / WSL2 容器**；
2. **跨平台 OS 原生轻量沙箱闭环（`os-sandbox`）**：在无容器模式下默认提供纯 Rust OS 原生轻量隔离沙箱（Windows `CreateRestrictedToken(WRITE_RESTRICTED)` + NTFS 工作区 ACL + Job Object；macOS `sandbox-exec` Seatbelt；Linux `bubblewrap`）与可选纯 Rust 本地 HTTP/SOCKS5 域名白名单代理，并与云电脑形成清晰的“能力分层 + 多机共存 + 按需升级”体系。

- **服务角色**：
  - 在 macOS / Windows 个人电脑或受限办公机上本地安装 BotSeat、不愿安装 Docker / WSL2 / Lima VM 的用户；
  - 希望先零容器轻量启动，后续按需添加云电脑（无影 / E2B / Daytona / Boat / 远端 Docker）平滑扩展的个人用户；
  - 在桌面端开放宿主机 Shell（`FP-098`）并希望启用工作区写边界与敏感路径屏蔽的用户。
- **核心收益**：
  - macOS / Windows「安装服务到本地 + 不使用云电脑」全程 **0 容器、0 WSL2、0 Lima VM、0 管理员提权**，秒级完成启动；
  - 默认即可安全运行 Bot Shell、后台长运行等待唤醒与工作区文件读写，避免退化为“无手脚”的纯对话模式；
  - 保留 100% 既有容器虚拟电脑与云电脑能力，互不冲突、按 Bot 粒度自由共存。

## 术语表

- **System**：BotSeat 全栈系统（`botseat-core`、`botseat-os-sandbox`、`botseat-worker`、`botseat-host-bridge`、`botseat-server`、`botseat-daemon`、`botseat-cli` 与 `apps/desktop` 桌面端）。
- **原生无容器引擎（`EngineKind::Native` / `native`）**：直接在宿主操作系统上托管运行原生 `botseat-daemon` 二进制与本地原生（或外部）PostgreSQL 17 的部署模式，完全不依赖 Docker、Lima VM 或 WSL2。
- **OS 原生轻量沙箱（`os-sandbox`）**：不依赖容器或虚拟机的进程级操作系统原生隔离机制（Windows `CreateRestrictedToken(WRITE_RESTRICTED)` + NTFS ACL + Job Object；macOS `sandbox-exec` Seatbelt；Linux `bubblewrap`）。
- **不使用云电脑**：在客户端「安装服务到本地」场景下，不启用本地 Docker `computer` 容器虚拟电脑的模式（默认采用 `os-sandbox` 本地轻量沙箱，亦可在高级选项中选择 `none` 纯对话或外接按需云电脑，均默认走 `native` 原生引擎）。
- **出站域名白名单代理（`OsSandboxNetworkProxy`）**：内嵌于纯 Rust 进程中的按需本地 HTTP/HTTPS `CONNECT` 与 SOCKS5 代理，负责依据策略放行或拦截沙箱进程的出站连接。

## 范围说明

### In Scope

- 在 `botseat-core` 新增 `SandboxProviderKind::OsSandbox`（`"os-sandbox"`）以及零 IO 沙箱策略契约、域名通配符匹配与 SSRF 拦截、敏感路径黑名单、Seatbelt `.sb` 渲染与 `bwrap` 参数构造器；
- 新增纯 Rust 共享 Crate `crates/botseat-os-sandbox`，实现 Windows（零 WSL/Docker/Admin）、macOS（`sandbox-exec` Seatbelt）、Linux（`bwrap`）原生进程沙箱启动器、平台探针与按需启停的纯 Rust 本地 HTTP/SOCKS5 域名白名单代理；
- 在 `botseat-worker` 实现 `OsSandboxDriver`（完整支持生命周期、安全 `fs_op`、Spec 007.1 后台 Shell `AwaitShell` / 静默完成唤醒与 `AgentHomeStore`），并在 `SandboxExecutionDriver` 增加细粒度能力位（`supports_browser` / `supports_screen`）使 `os-sandbox` 模式静态隐藏不兼容的浏览器/控屏工具；
- 在 `botseat-cli` 新增原生无容器引擎 **`EngineKind::Native`**（`"native"`）：
  - 当安装/引导选择「不使用本地容器云电脑」（`os-sandbox`、`none` 或外接云电脑）且未显式强制容器引擎时，默认自动选择 `native` 引擎，不检测/安装 Docker / Lima / WSL2；
  - 支持托管原生 `botseat-daemon` 进程与本地原生便携 PG17（或复用已安装的本机 PG17 / 用户外部 `DATABASE_URL`），完整贯通 `bootstrap`、`install`、`start`、`stop`、`restart`、`status`、`logs`、`doctor`、`autostart`、`uninstall`；
- 在 `apps/desktop`（`LocalDeployWizard.tsx`、`LocalServicesPanel.tsx` 与 `src-tauri/src/local_deploy/`）落地客户端体验：
  - 提供清晰开关/模式切换：**「不使用云电脑（原生安装，默认推荐）」**直接走 `engine = "native"` + `sandboxProvider = "os-sandbox"`，跳过 Docker / WSL2 / Lima 提示；仅在选择「使用本地虚拟电脑（Docker）」或显式容器引擎时才启用容器；
- 在 `botseat-daemon`、`botseat-server` 与 `botseat-host-bridge`（`HostShellJobManager` 可选 `sandbox_policy` 护栏）完成全栈集成，保持既有功能与企业空间高隔离门禁 100% 兼容。

### Out of Scope

- 不在 Windows 上安装需要管理员 UAC 提权的 WFP 内核驱动或创建系统级本地账户，亦不强制使用破坏常规开发工具链的 AppContainer；
- 不为 `os-sandbox` 提供图形桌面（X11/VNC）或内置 CDP 浏览器托管（此类需求继续由本地 Docker 虚拟电脑或云电脑承担）；
- 不直接引入或打包 Anthropic 官方 Node.js 包 `@anthropic-ai/sandbox-runtime`（严守零 Node.js 运行时红线）；
- 不在 `botseat-computer` Docker 容器内部叠套二次 `bwrap` 沙箱；
- 不新增数据库物理表（复用现有 `computers.capabilities` JSONB 与 83 表结构）。

## 需求

### 需求 1：零 IO 沙箱策略契约与 `SandboxProviderKind::OsSandbox` 扩展

**用户故事：** 作为 BotSeat 开发者与运维人员，我希望在 `botseat-core` 中以纯数据、零 IO 的方式定义 `os-sandbox` 驱动类型、文件系统隔离策略与网络出站白名单策略，以便所有 Crate 共用同一份确定性契约且可在任意平台完成单元测试。

#### 验收标准

1. WHEN 用户配置 `BOTSEAT_SANDBOX_PROVIDER=os-sandbox` 或在 CLI 传入 `--sandbox os-sandbox` THEN System SHALL 将其解析为 `SandboxProviderKind::OsSandbox`（序列化字符串为 `"os-sandbox"`），且 `requires_local_computer_container()` 返回 `false`、`is_cloud_provider()` 返回 `false`。
2. WHEN 构造 `OsSandboxPolicy` 时未显式指定网络模式 THEN System SHALL 默认使用 `OsSandboxNetworkMode::Unrestricted`（放行网络且不启动代理），并自动填充跨平台默认敏感路径屏蔽清单（至少覆盖 `.ssh`、`.aws`、`.gnupg`、`~/.config/gcloud`、以及工作区内的 `.git/hooks`、`.bashrc`、`.zshrc`、`.gitconfig` 写保护）。
3. WHEN 使用域名匹配器校验目标主机名与白名单规则（精确匹配如 `github.com`、子域通配符如 `*.npmjs.org`、大小写及尾部点号规范化）THEN System SHALL 给出确定性放行/拒绝结果，并在默认情况下拒绝回环地址、私有网段与链路本地地址（防 SSRF）。
4. WHEN 传入包含空字节、越界路径穿越（`..`）或空白工作区路径的非法策略 THEN System SHALL 返回结构化 `CoreError::validation` 错误，绝不生成残缺的平台命令或策略文件。

### 需求 2：Windows 原生无 WSL / 无 Docker / 无管理员权限隔离后端

**用户故事：** 作为 Windows 个人或办公电脑用户，我希望在不安装 WSL2、Docker Desktop 且无需管理员提权的前提下，让 Bot 在原生 Windows 环境中安全运行命令行与脚本，同时限制其写入范围并能一键清理整棵子进程树。

#### 验收标准

1. WHEN 在 Windows 10/11 上通过 `OsSandboxLauncher` 启动命令 THEN System SHALL 为该任务创建配置了 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的 Windows Job Object，并将子进程及所有后代进程纳入该 Job；当任务超时、主动取消或授权吊销时，System SHALL 立即终止整棵进程树且不残留孤儿进程。
2. WHEN 在标准非管理员 Windows 用户下启动受限命令 THEN System SHALL 调用 `CreateRestrictedToken`（启用 `DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED` 并附加受控标准限制 SID `S-1-5-12`）剥离高危特权，同时通过 `SetNamedSecurityInfoW` 仅对当前用户拥有的 Bot 工作区目录及沙箱临时目录授予该限制 SID 的写入权限（无需管理员 UAC）。
3. WHEN 受限子进程尝试在 Bot 工作区目录内创建/修改文件或调用本机已安装的常规开发工具（如 `cmd.exe`、`powershell.exe`、`git`、`python`、`node`、`cargo`）THEN System SHALL 允许其正常执行与读写工作区；WHEN 受限子进程尝试向工作区外的用户目录或系统目录写入文件 THEN Windows 内核 SHALL 拒绝写入（`Access Denied`）。
4. WHEN 启动受限子进程 THEN System SHALL 清洗服务端敏感环境变量（如 `DATABASE_URL`、`BOTSEAT_AUTH_SECRET`、`BOTSEAT_CONTROL_TOKEN`、`OPENAI_*`、`ANTHROPIC_*` 等），并将 `USERPROFILE`、`HOME`、`TEMP`、`TMP`、`APPDATA`、`LOCALAPPDATA` 重定向至沙箱专属隔离目录，防止默认读写宿主用户配置文件。
5. WHEN Windows 令牌受限、ACL 授权或 Job Object 绑定失败 THEN System SHALL 执行 Fail-Closed 返回明确错误码并中止启动，绝不静默回退为无隔离普通进程。

### 需求 3：macOS 与 Linux 原生对等隔离后端与可用性探测

**用户故事：** 作为 macOS 或 Linux 用户，我希望在未安装 Docker（或未启用 Lima VM）时，也能通过统一的 `os-sandbox` 获得内核级文件系统与网络边界隔离。

#### 验收标准

1. WHEN 在 macOS 上执行受限命令 THEN System SHALL 根据 `OsSandboxPolicy` 动态生成合法的 Apple Seatbelt（`.sb`）策略并通过 `/usr/bin/sandbox-exec -f` 启动进程：工作区内可写、工作区外写操作被内核拒绝、敏感目录（如 `~/.ssh`、`~/.aws` 等）读操作被内核拒绝，且 `.git/hooks`、`.bashrc`、`.zshrc`、`.gitconfig` 强制禁写。
2. WHEN 在 macOS 上启用 `Allowlist` 或 `DenyAll` 网络模式 THEN System SHALL 在 Seatbelt 策略中禁止全部直接 IP 网络出站；在 `Allowlist` 模式下仅放行到纯 Rust 本地代理端口的回环连接，确保绕过代理直连外网被内核拦截。
3. WHEN 在 Linux 上执行受限命令 THEN System SHALL 通过 `bubblewrap`（`bwrap`）以 `--ro-bind / /`、`--dev /dev`、`--proc /proc`、`--tmpfs /tmp`、`--bind <workspace>`、`--die-with-parent`、`--new-session` 启动进程，并对存在的敏感目录挂载只读/空 `tmpfs` 遮蔽。
4. WHEN 在 Linux 上启用 `DenyAll` 网络模式 THEN System SHALL 传入 `--unshare-net` 在内核层彻底断网；WHEN 启用 `Allowlist` 模式 THEN System SHALL 将流量导向纯 Rust 本地白名单代理并如实上报执行模式。
5. WHEN 探针检测当前平台隔离原语不可用（如 Linux 缺少 `bwrap` 或内核禁用非特权 userns）THEN `health_status()` SHALL 返回 `"unavailable"`，实际执行请求 SHALL Fail-Closed 返回可读诊断错误。

### 需求 4：可选纯 Rust 本地网络出站域名白名单代理

**用户故事：** 作为对出站网络有合规或防误用要求的用户，我希望默认情况下网络放行、零额外开销，但在按策略启用域名白名单或断网模式时，由内嵌纯 Rust 代理统一过滤 HTTP/HTTPS 与 SOCKS5 流量，且不依赖任何 Node.js 组件。

#### 验收标准

1. WHEN 策略网络模式为 `OsSandboxNetworkMode::Unrestricted` THEN System SHALL 不启动本地代理监听器、不向子进程注入代理环境变量（零端口占用、零额外开销）。
2. WHEN 策略网络模式为 `OsSandboxNetworkMode::Allowlist` THEN System SHALL 在 `127.0.0.1:0` 上按需启动纯 Rust HTTP/HTTPS `CONNECT` 代理与 SOCKS5（RFC 1928）代理，并向子进程注入 `HTTP_PROXY`、`HTTPS_PROXY`、`ALL_PROXY`、`NO_PROXY`；白名单域名正常透传，非白名单域名或目标为私网/回环地址的请求被明确拒绝（HTTP `403 Forbidden` / SOCKS5 `0x02`）并记录脱敏日志。
3. WHEN 策略网络模式为 `OsSandboxNetworkMode::DenyAll` THEN System SHALL 在 Unix 平台于内核层彻底断网，在 Windows 无 Admin 模式下注入指向恒拒代理端口的环境变量并明确记录协作式拦截状态。
4. WHEN 代理所服务的沙箱会话结束或驱动销毁 THEN System SHALL 优雅关闭所有监听套接字与在途转发任务，不发生端口或 Tokio 任务泄漏。

### 需求 5：`OsSandboxDriver` 完整生命周期、后台 Shell 对齐与与云电脑能力协同

**用户故事：** 作为 Bot 使用者，我希望在 `os-sandbox` 模式下能完整使用命令行、后台长运行等待唤醒与文件读写工具，且模型不会看到注定不可用的桌面/浏览器工具；同时当我需要云电脑时可以随时共存并平滑升级。

#### 验收标准

1. WHEN `OsSandboxDriver::provision` / `wake` 被调用 THEN System SHALL 为对应 `bot_id` 初始化独立工作区与沙箱临时目录并返回有效的 `SandboxInstanceHandle`；`suspend` 与 `destroy` 分别终止活跃子进程树并按生命周期清理临时态。
2. WHEN `OsSandboxDriver::execute_command` 执行短命令或超时转后台的长命令 THEN System SHALL 在 OS 沙箱内启动进程、捕获有界输出，并完整支持 `await_shell`、`poll_shell_completions`、`ack_shell_completions` 与 `stop_background_shells`（对齐 Spec 007.1 状态与正则匹配语义）。
3. WHEN `OsSandboxDriver::fs_op` 执行 `ReadFile` / `WriteFile` / `ListDir` / `Mkdir` THEN System SHALL 在纯 Rust 侧执行规范化路径校验与符号链接防逃逸检查，严格限定在 `<workspace_root>/<bot_id>` 内，支持图片 base64 + MIME 嗅探且兼容 `/workspace/...` 逻辑前缀。
4. WHEN `SandboxExecutionDriver` 暴露工具目录 THEN System SHALL 按驱动声明的能力位（`supports_browser` / `supports_screen`）在构建静态工具目录时决定可见性：`os-sandbox` 暴露 Shell / `AwaitShell` / 文件工具并**自动隐藏 `browser_*` 与 `screen_*` 工具**（严格遵守不于轮中/同 Epoch 改写顶层 `tools` 的提示词缓存规范）；若仍被直接调用 `browser_call`/`screen_*`，则诚实返回 `CoreError::unavailable`。
5. WHEN 调用 `export_workspace` / `import_workspace` THEN System SHALL 复用 `AgentHomeStore` 完成工作区检查点归档与恢复，支持个人用户后续新增云电脑时无缝迁移工作区。

### 需求 6：原生无容器本地安装（`EngineKind::Native`）与客户端交互闭环

**用户故事：** 作为 macOS 或 Windows 桌面端用户，当我点击「安装服务到本地」且选择「不使用云电脑」时，我希望系统直接采用原生无容器安装，不下载或启动 Docker、Lima VM 或 WSL2，并能在桌面端像既有服务一样完成启停、状态查看、日志、开机自启与卸载。

#### 验收标准

1. WHEN 用户在 macOS 或 Windows 桌面端「安装服务到本地」向导中选择「不使用云电脑」（默认选项）THEN 客户端 SHALL 自动采用 `engine = "native"` 与 `sandboxProvider = "os-sandbox"`（允许在高级选项中改选 `none` 纯对话或第三方云电脑，同样默认走 `engine = "native"`），且**绝不默认启用 Docker / Lima / WSL2 容器引擎**，亦不弹出“请启用 WSL / 安装 Docker”的阻断提示。
2. WHEN 用户显式选择「使用本地虚拟电脑（Docker 容器）」或显式指定容器引擎（`external` / `managed`）THEN 客户端与 CLI SHALL 保持既有 Docker / Managed Lima / Managed WSL2 双容器安装流程 100% 兼容。
3. WHEN `botseat-cli` 以 `EngineKind::Native` 执行 `bootstrap` 或 `install` THEN System SHALL：
   - 跳过 Docker / Lima / WSL2 检测与镜像拉取，无需 `docker-compose.yml`；
   - 解析原生 `botseat-daemon` 二进制（同目录/打包二进制或经 `SHA256SUMS` + Sigstore 验签下载至 `<install_dir>/runtime/bin/`）；
   - 解析数据库：若用户配置了外部 `DATABASE_URL` 则直接使用；否则自动定位本机已安装的 PostgreSQL 17 或经 `SHA256SUMS` + Sigstore 验签下载便携版 PG17 至 `<install_dir>/runtime/postgres/`，并在 `<install_dir>/data/postgres` 执行 `initdb` 初始化与本地回环 `127.0.0.1:<pg_port>` 启动；
   - 拉起原生 `botseat-daemon`（配置 `BOTSEAT_SANDBOX_PROVIDER=os-sandbox` 与 `BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT=<install_dir>/data/os-sandbox`），等待 `/api/v0/health` 就绪并完成所有者初始化，持久化 `installation.json`（`engine.kind = "native"`）。
4. WHEN 对已安装的 `EngineKind::Native` 实例执行 `botseat start`、`stop`、`restart`、`status`、`logs`、`doctor`、`autostart`、`uninstall` 或在桌面端 `LocalServicesPanel` 操作启停/查看日志/卸载 THEN System SHALL 以原生进程监管（PID 文件 + 优雅 `SIGTERM`/Windows 终止 + PG17 同步启停 + 日志文件读取）透明支持全部操作，与容器模式保持一致的 JSON/UI 契约。
5. WHEN 原生安装已完成且用户后续希望使用云电脑 THEN 用户 SHALL 可直接在客户端「电脑管理」中添加一台远程 Docker 虚拟电脑或第三方云电脑（无影 / E2B / Daytona / Boat）并按 Bot 绑定，本机无需推倒重装，亦无需在本机安装容器引擎。

### 需求 7：全栈服务集成、`HostShellJobManager` 可选护栏与企业隔离边界

**用户故事：** 作为服务端与桌面端桥接使用者，我希望 `botseat-daemon`、`botseat-server` 与 `botseat-host-bridge` 无缝适配 `os-sandbox`，且不破坏任何既有个人/企业安全边界。

#### 验收标准

1. WHEN `botseat-daemon` 启动 THEN `SandboxDriverRegistry` 与 `build_driver_from_computer` SHALL 自动注册并可实例化 `OsSandboxDriver`；当 `BOTSEAT_SANDBOX_PROVIDER=os-sandbox` 时 `/api/v0/health` SHALL 在 `runtime.computer` 返回真实平台探针状态（`"ready"` / `"unavailable"`），探针就绪即返回 `200 ready`。
2. WHEN `HostShellJobRequest`（`botseat-host-bridge`）未携带 `sandbox_policy` THEN `HostShellJobManager` SHALL 保持 100% 既有 `FP-098` 行为不变；WHEN 显式携带 `sandbox_policy` THEN `HostShellJobManager` SHALL 通过 `botseat-os-sandbox` 在隔离环境下运行宿主机 Shell，并保留超时、有界输出与撤权瞬杀整棵进程树语义。
3. WHEN 处于企业空间且任务/Bot 要求高隔离等级（`required_isolation_rank > 0`）或专用云电脑（`DedicatedIsolated`）THEN `ExecutionEnvironmentRouter` SHALL 严守单调防降级红线，绝不将高隔离任务降级到 `os-sandbox`。

## 非功能需求

### 非功能需求 1：性能与资源开销

1. WHEN 在 macOS / Windows 上以「原生无容器 + `os-sandbox`」模式启动本地服务 THEN 常驻额外虚拟化开销 SHALL 为 `0`（零 VM、零 WSL2 内存占用），冷启动就绪时间远优于容器 VM 模式；
2. WHEN 使用 `os-sandbox` 执行一次轻量命令（如 `echo ok`）THEN 沙箱封装额外启动开销 SHALL 控制在 `< 150 ms`；
3. WHEN 网络模式为默认 `Unrestricted` THEN 代理模块 SHALL 占用 `0` 个监听端口与 `0` 个后台任务。

### 非功能需求 2：可靠性与诚实安全边界

1. WHEN 平台原生沙箱原语不可用、令牌受限/ACL 授权失败或策略构建异常 THEN System SHALL 严格 Fail-Closed 拒绝启动，严禁静默以无沙箱模式执行；
2. WHEN 运行于 Windows 零管理员权限模式 THEN 文档与诊断日志 SHALL 诚实声明网络白名单属于协作式代理隔离（不防恶意程序故意绕过代理直连 IP），文件系统写隔离由内核 `WRITE_RESTRICTED` + NTFS ACL 强保障；
3. WHEN 发生进程取消、超时或撤权 THEN 整棵子进程树（Unix 进程组 / Windows Job Object）SHALL 在 `<= 2 s` 内彻底退出，且临时 `.sb` / PID 文件无泄漏。

### 非功能需求 3：可维护性与工程纪律

1. WHEN 扩展工作区 Crate THEN 必须严守单向分层依赖（`botseat-core` 零 IO / 零平台 API，`botseat-os-sandbox` 仅依赖 `botseat-core`、`tokio` 及条件编译的 `windows-sys 0.61` / `libc`），通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 与桌面端 `pnpm test` / `tsc --noEmit`；
2. WHEN 排查安装或沙箱拦截问题 THEN System SHALL 输出结构化脱敏日志（绝不打印口令、API Key 或敏感文件内容）。

## 成功定义

- macOS 与 Windows 客户端选择「安装服务到本地 + 不使用云电脑」默认走 `EngineKind::Native` + `os-sandbox`，完全不触碰 Docker / Lima / WSL2，且全生命周期（安装、启动、状态、日志、重启、停止、卸载）闭环打通；
- `botseat-os-sandbox` 与 `OsSandboxDriver` 在本机 macOS 完成真实内核隔离 + 纯 Rust 代理 + 后台 Shell + 原生无容器 `botseat-cli` 启动/运行/停止实机业务验收，在远端 Linux `10.255.0.45` 完成 `bwrap` 实测，Windows 平台后端通过严格编译与逻辑测试并产出可复现的 Windows 实机验收脚本；
- 既有 Docker / Lima / WSL2 容器安装链路、`none`/`local-vm`/云沙箱、企业空间防降级门禁与 `FP-098` 宿主机 Shell 全量回归测试零破坏；
- 独立 Agent 复核闭环完成并归档至 `docs/`。
