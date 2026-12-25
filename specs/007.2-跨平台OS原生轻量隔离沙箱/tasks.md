# 任务清单 - 跨平台 OS 原生轻量隔离沙箱与本地原生无容器安装（人话版）

状态：Done

## 这份文档是干什么的

这份任务清单用来清楚拆解“**跨平台纯 Rust OS 原生轻量隔离沙箱 + macOS/Windows 不使用云电脑时默认原生无容器安装**”的落地步骤：

- 阶段 1：把零 IO 策略模型和 `os-sandbox` 契约放到 `botseat-core`；
- 阶段 2：做出独立纯 Rust 跨平台沙箱引擎与可选 HTTP/SOCKS5 白名单代理（`crates/botseat-os-sandbox`）；
- 阶段 3：把 `OsSandboxDriver`（含后台 Shell 与工具自动裁剪）、`HostShellJobManager` 可选护栏和服务端健康/路由接通；
- 阶段 4：做出 `botseat-cli` 的 `EngineKind::Native` 原生无容器引擎（原生 `botseat-daemon` + 原生/外部 PG17），并升级桌面端「安装服务到本地」向导，让 macOS / Windows 选“不使用云电脑”时默认零容器原生安装；
- 阶段 5：完成真实环境端到端验收与独立 Agent 复核闭环。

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

## 阶段 1：零 IO 契约与纯领域策略模型（`botseat-core`）

- [x] 1.1 扩展 `SandboxProviderKind::OsSandbox` 与纯 Rust `os_sandbox` 策略模型
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 新增 `SandboxProviderKind::OsSandbox`（`"os-sandbox"`），新增零 IO 的 `os_sandbox.rs`（文件系统/网络策略结构、校验、域名通配符 + SSRF 拦截、macOS Seatbelt `.sb` 渲染器、Linux `bwrap` 参数构造器），并为 `HostShellJobRequest` 增加向后兼容的可选字段 `sandbox_policy`。
  - 做完你能看到什么：所有 Crate 都能共用一套零 IO、确定性的沙箱策略与渲染逻辑。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 7.2
    - `design.md` §3.1、§3.2.1、§3.2.3
  - 主要改哪里：
    - `crates/botseat-core/src/space_env.rs`
    - `crates/botseat-core/src/os_sandbox.rs`
    - `crates/botseat-core/src/lib.rs`
    - `crates/botseat-core/src/host_bridge/host_jobs.rs`
  - 这一步先不做什么：不在 `botseat-core` 做任何文件 IO、网络或平台系统调用。
  - 怎么算完成：
    1. `SandboxProviderKind::parse("os-sandbox")` 与序列化往返通过，`requires_local_computer_container()` 和 `is_cloud_provider()` 均为 `false`
    2. 域名白名单/黑名单/通配符/私网 SSRF 拦截单测全通过
    3. macOS `.sb` 与 Linux `bwrap` 渲染覆盖三网络模式单测通过
    4. `HostShellJobRequest` 缺省 `sandbox_policy` 反序列化与既有 JSON 100% 兼容
  - 怎么验证：
    - `cargo test -p botseat-core && cargo clippy -p botseat-core --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1～1.4、需求 7 / 验收 7.2
  - 对应设计：`design.md` §3.1、§3.2.1、§3.2.3

---

## 阶段 2：纯 Rust 跨平台沙箱引擎与可选出站代理（`crates/botseat-os-sandbox`）

- [x] 2.1 创建 `crates/botseat-os-sandbox` 并实现纯 Rust HTTP/SOCKS5 域名白名单代理
  - 状态：DONE
  - 这一步到底做什么：新建工作区 Crate `crates/botseat-os-sandbox`，实现按需启停的纯 Rust 本地代理 `OsSandboxNetworkProxy`（HTTP `CONNECT` + 明文 HTTP + SOCKS5 RFC 1928），统一调用 `botseat-core` 域名与非私网 IP 校验；`Unrestricted` 模式零监听端口，`DenyAll` 提供恒拒黑洞模式。
  - 做完你能看到什么：无需 Node.js，子进程可按域名白名单受控访问网络，非白名单和私网 SSRF 请求直接被拒（`403` / `0x02`）。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 4、非功能需求 1.3
    - `design.md` §2.3.4
  - 主要改哪里：
    - `Cargo.toml`
    - `crates/botseat-os-sandbox/Cargo.toml`
    - `crates/botseat-os-sandbox/src/lib.rs`
    - `crates/botseat-os-sandbox/src/proxy.rs`
  - 这一步先不做什么：不做 TLS MITM 解密或内容级 DLP。
  - 怎么算完成：
    1. HTTP `CONNECT`、明文 HTTP、SOCKS5 三种协议放行/拒绝/私网拦截全通过
    2. `Unrestricted` 不起任何端口；`ProxyHandle` 释放后无端口与任务泄漏
  - 怎么验证：
    - `cargo test -p botseat-os-sandbox proxy`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1～4.4、非功能需求 1.3
  - 对应设计：`design.md` §2.3.4

- [x] 2.2 实现 Windows 原生无 WSL/Docker/Admin 隔离后端
  - 状态：DONE
  - 这一步到底做什么：使用 `windows-sys 0.61` 实现零管理员权限 Windows 隔离：Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）、仅对用户自有工作区与沙箱临时目录写入 `S-1-5-12` NTFS ACE、`CreateRestrictedToken(DISABLE_MAX_PRIVILEGE | WRITE_RESTRICTED)`、`CreateProcessAsUserW` 挂起创建→绑定 Job→恢复运行，清洗密钥环境变量并重定向 `USERPROFILE`/`TEMP`/`APPDATA` 及按需注入代理。
  - 做完你能看到什么：Windows 10/11 零 WSL、零 Docker、零 UAC 即可把 Bot 命令写操作锁在工作区内，并支持瞬杀整棵进程树。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2、非功能需求 2.2
    - `design.md` §2.3.2、§5.1、§8.1
  - 主要改哪里：
    - `crates/botseat-os-sandbox/src/platform/mod.rs`
    - `crates/botseat-os-sandbox/src/platform/windows.rs`
    - `crates/botseat-os-sandbox/src/probe.rs`
  - 这一步先不做什么：不装 WFP 管理员驱动，不建新系统账户，不强制破坏工具链的 AppContainer。
  - 怎么算完成：
    1. 完整实现 Job Object、NTFS 工作区 ACE、写受限令牌、环境隔离与整树销毁
    2. 任一安全步骤失败严格 Fail-Closed，所有 Win32 句柄经 RAII 关闭
    3. Windows 目标条件编译 / 交叉检查通过
  - 怎么验证：
    - Windows 目标 `cargo check`（或已安装交叉目标）及环境构造纯逻辑单测
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1～2.5、非功能需求 2.2
  - 对应设计：`design.md` §2.3.2、§5.1、§6.2

- [x] 2.3 实现 macOS（Seatbelt）与 Linux（`bwrap`）原生隔离后端及跨平台探针
  - 状态：DONE
  - 这一步到底做什么：实现 macOS `/usr/bin/sandbox-exec -f`（自动管理 `0600` 临时 `.sb`、内核级写/读/网络出站收口、`setsid` 进程组杀树）与 Linux `bwrap`（只读根、工作区绑定、敏感目录 `tmpfs` 遮蔽、`--unshare-net` 与进程组杀树），以及真实可用的 `probe_os_sandbox()`。
  - 做完你能看到什么：在本机 macOS 与远端 Linux 均可直接实测内核拦截越界写、敏感文件读与非白名单出站流量。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 3、非功能需求 1.2、2.1
    - `design.md` §2.3.3
  - 主要改哪里：
    - `crates/botseat-os-sandbox/src/platform/macos.rs`
    - `crates/botseat-os-sandbox/src/platform/linux.rs`
    - `crates/botseat-os-sandbox/src/launcher.rs`
    - `crates/botseat-os-sandbox/src/probe.rs`
  - 这一步先不做什么：不引入 Node.js 或强制性外部桥接守护进程。
  - 怎么算完成：
    1. 本机 macOS 实测全部通过（工作区可写、越界写被拒、敏感路径读被拒、`.git/hooks` 禁写、`Allowlist` 直连被内核拒而走代理放行、`DenyAll` 断网、`kill_tree` 杀后代进程）
    2. Linux `bwrap` 逻辑与探针完成且可实测
    3. 临时 `.sb` 文件无泄漏
  - 怎么验证：
    - `cargo test -p botseat-os-sandbox && cargo clippy -p botseat-os-sandbox --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1～3.5、非功能需求 1.2
  - 对应设计：`design.md` §2.3.3、§6.2

---

## 阶段 3：`OsSandboxDriver`、工具能力裁剪、服务端与宿主机桥接

- [x] 3.1 实现 `OsSandboxDriver`（含安全 `fs_op`、Spec 007.1 后台 Shell 与静态工具裁剪）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-worker` 实现 `OsSandboxDriver`（工作区初始化、受限命令、超时转后台 + `await_shell`/`poll_shell_completions`/`ack_shell_completions`/`stop_background_shells`、防软链逃逸 `fs_op`、`AgentHomeStore`），并在 `SandboxExecutionDriver` 补齐 `supports_browser()`/`supports_screen()`，在构建静态工具目录时为 `os-sandbox` 自动隐藏 `browser_*` 与 `screen_*` 工具。
  - 做完你能看到什么：无容器模式下 Bot 可完整执行 Shell、后台等待唤醒与文件读写，模型不会看到不可用的浏览器/控屏工具，且与云电脑多机共存互不干扰。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.3.5、§4.2、§6.3
  - 主要改哪里：
    - `crates/botseat-worker/Cargo.toml`
    - `crates/botseat-worker/src/sandbox/os_sandbox.rs`
    - `crates/botseat-worker/src/sandbox/mod.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/lib.rs`
  - 这一步先不做什么：不在轮中或同 Epoch 动态改写顶层 `tools`。
  - 怎么算完成：
    1. `OsSandboxDriver` 全生命周期、后台 Shell 唤醒、安全 `fs_op` 与 `AgentHomeStore` 测试通过
    2. 静态工具目录单测确认 `os-sandbox` 暴露 Shell/FS 且隐藏 `browser_*`/`screen_*`
    3. 直接调用 `browser_call`/`screen_*` 诚实返回 `CoreError::unavailable`
  - 怎么验证：
    - `cargo test -p botseat-worker os_sandbox`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1～5.5
  - 对应设计：`design.md` §2.3.5、§4.2、§6.3

- [x] 3.2 接入 `botseat-daemon`、`botseat-server` 与 `botseat-host-bridge`
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-daemon` 注册 `OsSandboxDriver`；在 `botseat-server` 的 `health.rs` 上报 `os-sandbox` 真实探针状态并保持企业空间隔离防降级；在 `botseat-host-bridge` 的 `HostShellJobManager` 支持可选 `sandbox_policy`（缺省 `None` 零回归）。
  - 做完你能看到什么：服务端健康接口真实反映 `os-sandbox` 状态，宿主机 Shell 支持按需开启 OS 沙箱护栏。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §2.2、§3.2.3、§3.3.2
  - 主要改哪里：
    - `crates/botseat-daemon/src/main.rs`
    - `crates/botseat-server/Cargo.toml`
    - `crates/botseat-server/src/health.rs`
    - `crates/botseat-server/src/spec007/execution_environment.rs`
    - `crates/botseat-host-bridge/Cargo.toml`
    - `crates/botseat-host-bridge/src/shell_jobs.rs`
    - `crates/botseat-host-bridge/tests/host_shell_and_transfer.rs`
  - 这一步先不做什么：不强制所有宿主机 Shell 默认开启沙箱（保持向后兼容）。
  - 怎么算完成：
    1. `BOTSEAT_SANDBOX_PROVIDER=os-sandbox` 健康接口集成测试通过
    2. `HostShellJobManager` 无策略回归测试 + 有策略实测（工作区可写、越界写被拒、撤权杀树）全部通过
  - 怎么验证：
    - `cargo test -p botseat-host-bridge --test host_shell_and_transfer && bash scripts/test-db.sh -p botseat-server --test health_bootstrap_integration`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.1～7.3
  - 对应设计：`design.md` §2.2、§3.3.2、§6.4

---

## 阶段 4：原生无容器安装引擎（`botseat-cli`）与桌面端向导改造（`apps/desktop`）

- [x] 4.1 在 `botseat-cli` 实现 `EngineKind::Native`（原生 `botseat-daemon` + 原生/外部 PG17 全生命周期）
  - 状态：DONE
  - 这一步到底做什么：
    1. 扩展 `EngineKind::Native`（`"native"`）、`EngineSelector::Native` 与 `SandboxProviderArg::OsSandbox`；
    2. 当 `EngineSelector::Auto` 且 `sandbox != docker`（即不使用本地容器云电脑）时，默认自动选 `EngineKind::Native`，绝不触发 Docker / Lima / WSL2 检测或镜像拉取；
    3. 新增 `crates/botseat-cli/src/engine/native.rs`：实现原生 `botseat-daemon` 查找/验签下载、本地原生 PG17（本机已有/便携验签下载/外部 `DATABASE_URL`）的 `initdb` + `pg_ctl` 托管、PID/日志管理与全生命周期命令（`bootstrap`/`install`/`start`/`stop`/`restart`/`status`/`logs`/`doctor`/`autostart`/`uninstall`）。
  - 做完你能看到什么：在 macOS 或 Windows 上运行 `botseat bootstrap --sandbox os-sandbox`（或 `--sandbox none`）完全零容器、零 Docker、零 WSL2/Lima，直接拉起本机原生服务并支持全部运维命令。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.2～6.4
    - `design.md` §2.3.1、§3.2.2、§3.3.1、§4.1
  - 主要改哪里：
    - `crates/botseat-cli/Cargo.toml`
    - `crates/botseat-cli/src/args.rs`
    - `crates/botseat-cli/src/config/manifest.rs`
    - `crates/botseat-cli/src/config/env.rs`
    - `crates/botseat-cli/src/config/paths.rs`
    - `crates/botseat-cli/src/engine/mod.rs`
    - `crates/botseat-cli/src/engine/native.rs`
    - `crates/botseat-cli/src/commands/bootstrap.rs`
    - `crates/botseat-cli/src/commands/install_setup.rs`
    - `crates/botseat-cli/src/commands/lifecycle.rs`
    - `crates/botseat-cli/src/commands/status.rs`
    - `crates/botseat-cli/src/commands/doctor.rs`
    - `crates/botseat-cli/src/commands/autostart.rs`
  - 这一步先不做什么：不破坏既有 `external` / `managed-lima` / `managed-wsl` 锁定实例与容器升级路径。
  - 怎么算完成：
    1. 引擎选择矩阵单测全通过（非 `docker` 默认 `Native`、`docker` 走容器、已有 `installation.json` 锁定不漂移）
    2. `botseat-cli` 原生模式全生命周期测试（`bootstrap`/`status`/`start`/`stop`/`restart`/`logs`/`doctor`/`uninstall`）通过
    3. 既有容器模式测试零回归
  - 怎么验证：
    - `cargo test -p botseat-cli`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.2～6.4
  - 对应设计：`design.md` §2.3.1、§3.2.2、§3.3.1、§4.1、§6.1

- [x] 4.2 改造桌面端「安装服务到本地」向导与 Tauri `local_deploy`（不使用云电脑默认走原生安装）
  - 状态：DONE
  - 这一步到底做什么：
    1. 更新 `apps/desktop/src-tauri/src/local_deploy/`（允许 `os-sandbox` 与 `engine = "native"`，`expected_core_services_for_sandbox("os-sandbox")` 返回 `["worker"]`，preflight 在原生模式下不要求 Docker/WSL）；
    2. 更新 `apps/desktop/src/features/settings/LocalDeployWizard.tsx`、相关类型 `types.ts` 与中英文文案 `i18n/`：在「安装服务到本地」中默认选择「不使用云电脑（原生安装，零容器）」→ 自动提交 `engine = "native"` + `sandboxProvider = "os-sandbox"`（高级选项支持切换 `none`、外接云电脑，或显式开启「本地虚拟电脑（Docker 容器）」切回容器引擎），不再在原生模式下误弹 WSL/Docker 提醒；
    3. 更新 `apps/desktop/src/test/phase-5.test.tsx` 等受影响测试。
  - 做完你能看到什么：macOS 和 Windows 用户打开桌面端点击「安装服务到本地」，不选云电脑直接一步完成原生无容器安装，无需碰 Docker / Lima / WSL2。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.1、6.2、6.5
    - `design.md` §2.3.1、§3.3.2
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/local_deploy/installation.rs`
    - `apps/desktop/src-tauri/src/local_deploy/mod.rs`
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
    - `apps/desktop/src/features/settings/LocalDeployWizard.tsx`
    - `apps/desktop/src/features/settings/LocalServicesPanel.tsx`
    - `apps/desktop/src/test/phase-5.test.tsx`
  - 这一步先不做什么：不重构与本地安装无关的其他设置页或画廊组件。
  - 怎么算完成：
    1. 桌面端默认「不使用云电脑」提交 `engine: "native"` + `sandboxProvider: "os-sandbox"`
    2. 切换「本地虚拟电脑（Docker）」自动恢复容器引擎选择
    3. `cargo test`（`src-tauri` 相关单测）与 `pnpm test` / `pnpm exec tsc --noEmit` 全通过
  - 怎么验证：
    - `cd apps/desktop && pnpm exec tsc --noEmit && pnpm test` 以及 `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml local_deploy`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1、6.2、6.5
  - 对应设计：`design.md` §2.3.1、§3.3.2、§6.1

### 阶段检查

- [x] 4.3 阶段 4 检查点（全工作区 + 桌面端静态检查与回归）
  - 状态：DONE
  - 这一步到底做什么：全仓库运行 Rust 格式化、Clippy、Deny 与前端类型/单元测试，确保无告警无回归。
  - 做完你能看到什么：前后端 + CLI + 引擎代码全部干净通过门禁检查。
  - 先依赖什么：4.1、4.2
  - 开始前先看：
    - `requirements.md` 非功能需求 3.1
    - `design.md` §7
  - 主要改哪里：修复检查发现的问题
  - 这一步先不做什么：不新增范围外特性。
  - 怎么算完成：
    1. `cargo fmt --check` 通过
    2. `cargo clippy --workspace --all-targets -- -D warnings` 通过
    3. `cargo deny check` 通过
    4. `apps/desktop` `tsc --noEmit` 与 Vitest 测试通过
  - 怎么验证：
    - 上述全部检查命令实际执行通过
  - 对应需求：`requirements.md` 非功能需求 3.1
  - 对应设计：`design.md` §1.3、§7

---

## 阶段 5：真实环境业务验收与独立 Agent 复核闭环

- [x] 5.1 跨平台真实环境业务验收与验收文档沉淀
  - 状态：DONE
  - 这一步到底做什么：
    1. **macOS 实机端到端验收**：真实编译原生 `botseat-cli` 与 `botseat-daemon`，在零 Docker / 零 Lima 临时目录执行原生 `bootstrap --sandbox os-sandbox` → `status` → `curl /api/v0/health` → 真实 Bot/Driver 执行沙箱命令、验证越界写/敏感读/白名单代理/后台 Shell 唤醒 → `logs` → `restart` → `stop` → `uninstall`；
    2. **Linux 远端实测（`ubuntu@10.255.0.45`）**：严格遵守远端机隔离红线，验证 `bwrap` 探针与真实隔离；
    3. **PG17 集成回归**：运行 `bash scripts/test-db.sh` 验证服务端与企业隔离零回归；
    4. **Windows 实机验收脚本**：完成 Windows 条件/交叉编译检查，并沉淀一键 Windows 实机验收步骤文档。
  - 做完你能看到什么：有完整的真实运行输出与证据归档，证明零容器原生安装与 OS 沙箱在真实链路跑通。
  - 先依赖什么：4.3
  - 开始前先看：
    - `requirements.md` 全部需求与成功定义
    - `design.md` §7.2、§7.3
  - 主要改哪里：
    - `specs/007.2-跨平台OS原生轻量隔离沙箱/docs/20261225-实机业务验收记录.md`
    - `specs/007.2-跨平台OS原生轻量隔离沙箱/docs/README.md`
  - 这一步先不做什么：不触碰远端调试机任何非 `botseat-debug` 容器或目录。
  - 怎么算完成：
    1. macOS 原生无容器全链路实测与 OS 沙箱实测全部通过并留档
    2. Linux `bwrap` 实测（或环境限制如实记录）与 PG17 集成测试通过
    3. Windows 编译检查通过且实机验收清单可复现
  - 怎么验证：
    - 核对验收记录中的实际命令与输出证据
  - 对应需求：`requirements.md` 全部需求与成功定义
  - 对应设计：`design.md` §7.2、§7.3

- [x] 5.2 独立 Agent 复核闭环与最终检查点
  - 状态：DONE
  - 这一步到底做什么：按项目纪律委派独立 Agent 对 Spec 007.2 需求、设计、代码、跨平台兼容、安全边界诚实性与实机验收证据做独立复核（最多 2 轮复核与整改），归档复核报告并回写 `tasks.md` 状态。
  - 做完你能看到什么：经过独立复核确认无遗漏、无过度防御、无回归，Spec 007.2 达到正式交付标准。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md`、`design.md`、`tasks.md`、`docs/`
  - 主要改哪里：
    - 整改涉及文件（如有）
    - `specs/007.2-跨平台OS原生轻量隔离沙箱/docs/20261225-独立复核记录.md`
    - `specs/007.2-跨平台OS原生轻量隔离沙箱/tasks.md`
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 独立 Agent 复核问题全部整改并回归验证通过
    2. 所有已完成任务状态更新为 `DONE` 并勾选 `[x]`
    3. 遗留风险与 Windows 实机待验项如实记录
  - 怎么验证：
    - 独立 Agent 复核结论为通过 + 全量检查命令通过
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
