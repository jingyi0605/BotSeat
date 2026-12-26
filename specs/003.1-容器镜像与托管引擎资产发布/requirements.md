# 需求文档 - 容器镜像与托管引擎资产发布

状态：Approved

## 简介

对照原版 `OutcomeGo`（HEAD `0f9a819b8`），当前 `botseat-rs` 的发布流水线存在三处阻断级缺口，导致无法交付一个真正可独立安装的产品：

1. `.github/workflows/cli-release.yml` 仅构建 CLI 二进制并生成引用 `ghcr.io/jingyi0605/botseat-{worker,computer,voice-local}:${BOTSEAT_VERSION:-latest}` 的 `compose.yaml`，没有任何作业构建、推送、合并多架构镜像，也没有将不可变摘要写入 `compose.yaml` 或验证镜像可匿名拉取。
2. `crates/botseat-cli/src/engine/managed.rs` 中的 `ManagedLimaEngine` 假设宿主机已预装 `limactl`；`ManagedWslEngine` 期待 `%LOCALAPPDATA%/BotSeat/wsl-engine/botseat-engine-rootfs.tar`，但全仓没有资产构建流水线，CLI 也没有断点续传与验签下载逻辑；桌面端下载器仅下载 CLI，且 macOS ARM64 资产名与 CLI 发布名不一致。
3. 仓库缺失 `install.sh` 与 `install.ps1` 安装脚本及对应的发布资产与验证流水线。

本 Spec 旨在补齐从源码到可安装 Release 资产、从干净宿主机安装到 `botseat status` 健康的完整端到端发布与安装闭环。

## 术语表

- **System**：BotSeat 发布流水线（GitHub Actions + 发布脚本）与 `botseat` CLI 托管引擎安装运行时。
- **摘要锁定 Compose（Digest-Pinned Compose）**：所有 BotSeat 镜像（`worker`、`computer`、`voice-local`）均以 `@sha256:<64位十六进制>` 不可变 OCI 索引摘要引用的 `compose.yaml`。
- **托管引擎资产（Managed Engine Assets）**：供无 Docker 宿主机自安装的受控运行时资产，包括 macOS `botseat-engine-darwin-{arm64,x86_64}.{tar.gz,qcow2}` 与 Windows `botseat-engine-windows-x86_64.tar.gz`。
- **私有托管目录**：位于安装目录 `<install_dir>/engine/` 下的自包含目录（`assets/`、`lima-runtime/`、`lima/`、`wsl/`），不污染宿主机全局 `~/.lima` 且不依赖宿主机预装 `limactl` 或 Docker。
- **匿名拉取校验（Anonymous Pull Verification）**：在未执行 `docker login` 的全新环境下按 `@sha256:...` 摘要拉取 GHCR 镜像，确保普通用户无需凭据即可安装。

## 范围说明

### In Scope

- `worker`、`computer`、`voice-local` 多架构（`linux/amd64`、`linux/arm64`）镜像原生构建、推送、manifest 合并、摘要锁定 `compose.yaml` 渲染与匿名拉取校验。
- 独立按需镜像验证工作流（`.github/workflows/verify-images.yml`）与跨平台安装器回归工作流（`.github/workflows/cli-installer.yml`）。
- macOS（`arm64`、`x86_64`）Lima 运行时（含 `entitlements.engine.mac.plist` 与 `macos-components.json`）及 Ubuntu Jammy 镜像打包签名脚本；Windows x64 可复现 WSL2 rootfs（`windows-x64.Dockerfile` 与 `THIRD-PARTY-NOTICES`）构建与校验脚本。
- `botseat-cli` 托管引擎资产断点续传下载器（HTTP `Range` / `206` / `416`、超时重试、`SHA256SUMS` + Sigstore 验签、本地缓存复用）。
- `ManagedLimaEngine` 与 `ManagedWslEngine` 全自动自安装（无宿主机 Docker/limactl 亦可完成拉取、验签、解压/导入、建 VM、启动 Docker 并运行栈）、资源配额与升级回滚对齐。
- `install.sh` 与 `install.ps1` 脚本、Release 统一 `SHA256SUMS` 与 Cosign `.sigstore.json` 签名资产。
- 修复 `docker/worker.Dockerfile`（补充健康检查所需 `curl`）与 `compose.yaml` / `image_pull.rs` 摘要保真覆盖，同步对齐桌面端 CLI 资产名与功能对账矩阵 `FP-010`/`FP-013`/`FP-016`。

### Out of Scope

- 不在未经用户明确授权时推送正式 tag 或发布公开 GitHub Release。
- 不在本 Spec 中重写 Tauri 桌面端自身发版流水线（`release-desktop.yml`）或移动端发版流程。
- 不引入第三方未审核镜像代理作为默认下载源。

## 需求

### 需求 1：多架构容器镜像构建、摘要锁定 Compose 与匿名拉取校验

**用户故事：** 作为发布维护者与终端用户，我希望 CI 原生构建并推送多架构 `worker`、`computer`、`voice-local` 镜像，将不可变摘要写入发布的 `compose.yaml`，并在发布前通过匿名拉取校验，以便任何 x86_64/arm64 用户都能稳定、可复现地拉取并启动健康栈。

#### 验收标准

1. WHEN 发布流水线在 `v*` 标签或 `workflow_dispatch` 上运行时 THEN System SHALL 在原生 `ubuntu-latest`（`linux/amd64`）与 `ubuntu-24.04-arm`（`linux/arm64`）runner 上构建 `botseat-worker`、`botseat-computer`、`botseat-voice-local` 镜像；在 `workflow_dispatch` 干跑模式下仅构建与本地冒烟检验（`smoke-image.sh`），不推送镜像、不签名、不发布 Release。
2. WHEN 处于标签发布模式（`publish == true`）时 THEN System SHALL 按架构推送镜像摘要、合并为多架构 manifest list（`$IMAGE:$VERSION`），并提取三者的不可变 OCI index 摘要写入 `compose.yaml`（`worker`、`computer`、`voice-local` 均不得残留可变 `:${BOTSEAT_VERSION...}` 标签）。
3. WHEN 多架构镜像合并完成后、公开 GitHub Release 发布前 THEN System SHALL 在无 GHCR 登录凭据的 `verify-images` 作业中执行 `docker pull "$PREFIX-$image@$digest"` 匿名拉取全部 3 个镜像，任一失败立即阻断发布并输出设为 public 的指引链接。
4. WHEN 存在独立按需镜像验证需求时 THEN System SHALL 提供 `.github/workflows/verify-images.yml` 支持按架构（`amd64`/`arm64`/`both`）与镜像（`all`/`worker`/`computer`/`voice-local`）执行原生构建与 `smoke-image.sh` 检验。
5. WHEN `worker` 与 `computer` 容器按发布 `compose.yaml` 启动时 THEN System SHALL 使 `worker` 内置 `curl` 健康检查、传递 `BOTSEAT_RELEASE_VERSION` 与 `voice-local` 挂载路径完全一致，且 `image_pull.rs` 镜像源覆写保留原 `compose.yaml` 中的 `@sha256:...` 不可变摘要。

### 需求 2：托管引擎资产（macOS Lima / Windows WSL2）构建、签名与发布

**用户故事：** 作为没有安装 Docker Desktop 的 macOS 与 Windows 用户，我希望发布流水线自动构建、签名并发布托管引擎资产，以便 CLI 能直接下载官方受信任的运行环境。

#### 验收标准

1. WHEN 构建 macOS 托管引擎资产时 THEN System SHALL 基于固定版本与 SHA-256 校验的 `engine-assets/macos-components.json`（Lima `2.1.4`、`lima-additional-guestagents`、`ubuntu-jammy-cloud-image`）与 `engine-assets/entitlements.engine.mac.plist`，在 `arm64` 与 `x86_64` 架构下下载校验输入、使用 `codesign` 签名全部 Mach-O 文件并校验，产出 `botseat-engine-darwin-arm64.tar.gz`、`botseat-engine-darwin-arm64.qcow2`、`botseat-engine-darwin-x86_64.tar.gz`、`botseat-engine-darwin-x86_64.qcow2` 与 `engine-components-macos.json`。
2. WHEN 构建 Windows x64 托管引擎资产时 THEN System SHALL 基于 `engine-assets/windows-x64.Dockerfile` 在 `linux/amd64` 环境下构建可复现 Debian rootfs，校验 `dpkg/status` 与 `THIRD-PARTY-NOTICES` 及必备可执行文件（`docker`、`dockerd`、`docker-compose`、`systemctl`、`flock`、`sleep`、`tar`），写入 `/etc/wsl.conf`（`systemd=true`、`interop=false`）与 `/etc/systemd/system/docker.service`，产出体积 `<= 768 MiB` 的确定性归档 `botseat-engine-windows-x86_64.tar.gz`。
3. WHEN 组装统一发布包时 THEN System SHALL 将全部 CLI 二进制、摘要锁定 `compose.yaml`、`install.sh`、`install.ps1` 与全部托管引擎资产统一写入 `SHA256SUMS`，并在标签发布模式下为每个资产与 `SHA256SUMS` 生成 Cosign 无密钥 Sigstore 签名包（`*.sigstore.json`）。

### 需求 3：CLI 断点续传校验下载与托管引擎自安装

**用户故事：** 作为终端用户，我希望在没有 Docker、没有 `limactl` 的干净 macOS 或没有预置 rootfs 的 Windows 上，仅运行 `botseat install` / `botseat bootstrap` 即可自动断点续传下载、验签并安装托管引擎，直达健康的 `botseat status`。

#### 验收标准

1. WHEN CLI 需要托管引擎资产时 THEN System SHALL 通过统一资产下载器拉取 `SHA256SUMS` 与对应 `.sigstore.json`，支持 HTTP `Range: bytes=<offset>-` 断点续传（正确处理 `206 Partial Content`、`Content-Range`、`200 OK` 重下、`416` 重置、`file://` 本地源、停滞超时与退避重试），并在落盘前严格校验 SHA-256 与 Sigstore 签名；已存在且通过校验的本地缓存文件直接复用，篡改或坏签名必须拒绝并清理 `.part` 文件。
2. WHEN 在干净 macOS（无 Docker 且无 `limactl`）运行 `botseat install`、`botseat bootstrap` 或 `botseat engine start` 且选择/自动回退到托管引擎时 THEN System SHALL 自动下载并校验 `botseat-engine-darwin-<arch>.tar.gz` 与 `.qcow2`，解压至 `<install_dir>/engine/lima-runtime` 并校验 `limactl` 代码签名与 `botseat-runtime.sha256`，以独立 `LIMA_HOME=<install_dir>/engine/lima` 创建并启动 Apple `vz` VM（挂载 `<install_dir>`、转发 API 端口与 `6200-6299`、内置多源测速 apt 安装 `docker.io` + `docker-compose-v2`），随后完成双容器拉起直至 `botseat status` 返回健康（退出码 `0`）。
3. WHEN 在 Windows x64 使用托管 WSL2 引擎且 `botseat-engine` 尚未注册时 THEN System SHALL 自动断点续传下载并校验 `botseat-engine-windows-x86_64.tar.gz` 至 `<install_dir>/engine/assets/`，执行 `wsl.exe --import botseat-engine <install_dir>\engine\wsl <asset> --version 2` 导入分发版并启动 `docker.service`，直至容器引擎就绪；所有 `engine`、`resources`、`autostart`、`upgrade`、`rollback` 子命令均与私有引擎目录保持一致。
4. WHEN 桌面端下载 standalone CLI 时 THEN System SHALL 保持 macOS ARM64 资产名（`botseat-darwin-arm64`）与 CLI 发布命名完全一致，避免 404 不匹配。

### 需求 4：`install.sh` 与 `install.ps1` 安装脚本发布资产

**用户故事：** 作为新用户，我希望通过官方一行命令（`curl ... install.sh | sh` 或 `irm ... install.ps1 | iex`）即可自动识别平台与架构、下载校验 CLI、配置 PATH 并直接进入 `botseat install`。

#### 验收标准

1. WHEN `install.sh` 在 Linux（`x86_64`/`aarch64`）或 macOS（`arm64`/`x86_64`）运行时 THEN System SHALL 自动检测 OS 与架构、解析目标版本（默认 GitHub `releases/latest` 或 `BOTSEAT_VERSION`，并支持 `BOTSEAT_RELEASE_BASE_URL` 覆盖用于本地/私有验证）、下载对应 `botseat-<os>-<arch>` 与 `SHA256SUMS`、校验 SHA-256 一致性、安装到 `$HOME/.local/bin/botseat`（或 `BOTSEAT_BIN_DIR`）、幂等写入 Shell PATH（除非 `BOTSEAT_NO_MODIFY_PATH=1`），并执行 `botseat install "$@"`。
2. WHEN `install.ps1` 在 Windows PowerShell 5.1 / PowerShell 7 运行时 THEN System SHALL 识别架构并下载 `botseat-windows-x86_64.exe` 与 `SHA256SUMS`、校验 SHA-256、安装到 `%LOCALAPPDATA%\BotSeat\bin\botseat.exe`、幂等写入用户 PATH，并执行 `botseat.exe install @args`。
3. WHEN 构建 Release 包时 THEN System SHALL 将 `install.sh` 与 `install.ps1` 一并打包为顶级 Release 资产，纳入 `SHA256SUMS` 与 `.sigstore.json` 签名，并由 `.github/workflows/cli-installer.yml` 覆盖回归测试。

### 需求 5：安全发布门禁、矩阵同步与实机端到端验收

**用户故事：** 作为项目负责人，我希望在推送任何 tag 或公开发布前，全部变更先经本地质量门禁、实机端到端安装验收与独立 Agent 复核，且功能矩阵如实更新。

#### 验收标准

1. WHEN 开发与验证进行中时 THEN System SHALL 严禁未经用户明确确认推送 tag 或触发真实公开 Release；CI 验证仅通过 `workflow_dispatch` 干跑或用户批准的测试 tag。
2. WHEN 端到端验收执行时 THEN System SHALL 在以下环境逐项实测并留存记录至 `docs/`：
   - 干净 macOS（无可用 Docker 与 `limactl`）：从真实发布资产经 `install.sh` 安装并自建托管 Lima 引擎，到达健康的 `botseat status`；
   - 带 Docker 的 Linux：从真实发布资产经 `install.sh` 安装并拉起栈，到达健康的 `botseat status`；
   - Windows：若环境可用则实测，否则诚实标记为 `BLOCKED` 并记录已覆盖的自动化验证项与缺口。
3. WHEN Spec 003.1 完成时 THEN System SHALL 更新 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 中的 `FP-010`、`FP-013`、`FP-016` 描述与验证状态，且通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、CLI 全部测试及独立 Agent 复核（最多 2 轮）。

### 需求 6：托管引擎故障恢复、Store/MSI WSL2 兼容与网络探测兜底（阶段 5 增量对账）

**用户故事：** 作为在旧版 Windows WSL、仅启用 `VirtualMachinePlatform` 的 Store/MSI 版 WSL，或首次建机中途中断的 macOS 宿主机上部署 BotSeat 的用户，我希望托管引擎在探测、首次启动失败与系统重启后均能自动恢复或给出可重试错误，而非被误判为不可恢复的不兼容或永久卡在重启提示。

#### 验收标准

1. WHEN Windows 托管 WSL2 引擎在运行态无法通过 `/usr/bin/wslinfo --networking-mode` 探测网络模式（例如旧版 WSL 返回非零退出码或空输出）时 THEN System SHALL 在 `ensure_ready` 中先执行一次最佳努力的 `wsl.exe --update`（超时 120s，不因更新失败直接终止）并重试探测；若 `wslinfo` 明确报告 `nat` 或显式非 NAT 模式（如 `mirrored`、`virtioproxy`、`none`），则绝不调用 `wsl.exe --update`（非 NAT 直接返回不可重试的 `ENGINE_INCOMPATIBLE`）。
2. WHEN 执行 `wsl.exe --update` 并重试后 `wslinfo` 仍不可用（或在只读 `detect()` 中 `wslinfo` 不可用）时 THEN System SHALL 以严格只读方式解析用户 `.wslconfig`（支持 UTF-8 / UTF-16LE / UTF-16BE BOM、忽略注释，严禁创建或修改该文件）：未配置 `[wsl2].networkingMode` 或设为 `nat` 视为 NAT；显式设为非 NAT 模式返回 `ENGINE_INCOMPATIBLE`；若路径缺失、不可读（例如目录）或键值非法无法判断，在 `detect()` 返回 `Stopped`（不标 `ENGINE_INCOMPATIBLE`），在 `ensure_ready()` 返回**可重试**的 `ENGINE_START_FAILED`（退出码 `3`），并输出中英双语提示。
3. WHEN Windows 宿主机仅启用 `VirtualMachinePlatform` 可选功能（`vm-only`）而未启用旧版 `Microsoft-Windows-Subsystem-Linux` 功能时 THEN System SHALL 通过 `wsl.exe --version` 判断是否安装了 Store/MSI 打包版 WSL：若已安装则判定环境满足 WSL2 要求，不误报 `WSL_NOT_ENABLED` 且不受遗留 `deploy-state.json` 阻塞；若仍为旧版 inbox WSL（`--version` 不可用）则继续报 `WSL_NOT_ENABLED`，待启用/安装打包版 WSL 后自动清理过期部署状态。
4. WHEN `deploy-state.json` 记录了等待重启（`reboot_required` / `awaiting-reboot`）且 Windows 宿主机在记录时间之后已经完成重启（按 `recorded_at < boot_time - 5s` 容忍时钟偏移判定）但 WSL 功能仍未就绪时 THEN System SHALL 自动忽略过期重启标记并回退报告 `WSL_NOT_ENABLED`（若固件虚拟化关闭则优先报告 `VIRTUALIZATION_DISABLED`），避免用户永久陷入 `REBOOT_REQUIRED` 死循环。
5. WHEN macOS 托管 Lima 引擎存在首次启动未完成的残留实例（已通过安全目录、非符号链接、`botseat-instance.json` 目录归属与 `botseat-runtime.sha256` 运行时校验，且尚未生成 `installation.json` 且 `ready != true`）时 THEN System SHALL 优先尝试直接续启该残留实例（成功则不删除、不重新下载资产并写入 `ready: true`）；若续启失败（可恢复 `ENGINE_START_FAILED`）或 `limactl list` 无法报告该残留实例状态，仅在二次校验归属通过后执行 `delete --force` 并重建启动；首次建机/启动阶段 Docker 未就绪或失败须返回可重试的 `ENGINE_START_FAILED`；对已完整安装（存在 `installation.json` 或 `ready == true`）的实例失败时绝不删除，对无归属/异目录/未验签运行时的外部实例一律拒绝并返回 `ENGINE_UNAVAILABLE` 且零删除。
6. WHEN macOS Lima 首次建机执行内置 Docker 安装脚本（`LIMA_DOCKER_PROVISION_SCRIPT`）时 THEN System SHALL 对 `apt-get update && apt-get install` 执行最多 3 次退避重试（`sleep $((attempt * 2))`），并在镜像源失败时回退原 `/etc/apt/sources.list.orig` 重试；同时确认 `crates/botseat-cli/src/release/assets.rs` 已对等满足 `OutcomeGo@feb1a8fdd`（60 秒无数据停滞超时 + HTTP `Range` 断点续传 + 临时 `.part` 续传保留与验签失败即删）。

## 非功能需求

### 非功能需求 1：性能与体积

1. WHEN 编译 `botseat` 静态二进制时 THEN System SHALL 继续满足单文件 `<= 15 MiB` 且冷启动 `< 20 ms`。
2. WHEN 打包 `botseat-engine-windows-x86_64.tar.gz` 时 THEN System SHALL 保证归档体积 `<= 768 MiB`；下载器单文件上限支持大镜像（默认 `1024 MiB`）且使用流式写入与流式 SHA-256 计算，避免将数百 MiB 资产一次性加载进内存。

### 非功能需求 2：可靠性

1. WHEN 网络中断、返回 `206` 分片、返回 `416` 范围失效或流停滞超过 60s 时 THEN System SHALL 在 `.part` 文件上自动退避重试或安全重建并继续完成下载。
2. WHEN 下载的资产 SHA-256 或 Sigstore 签名校验失败时 THEN System SHALL 立即删除被污染的 `.part` 临时文件并拒绝写入最终资产路径，返回 `ASSET_VERIFICATION_FAILED`。

### 非功能需求 3：可维护性

1. WHEN 调整 Compose 拓扑、镜像清单或托管引擎组件版本时 THEN System SHALL 通过单一真源（`deploy/compose.yaml`、`engine-assets/macos-components.json`、`engine-assets/windows-x64.Dockerfile`、`THIRD-PARTY-NOTICES`）驱动 CI 与脚本，消除手写内联重复 YAML。
2. WHEN 任意安装或引擎初始化失败时 THEN System SHALL 输出明确错误码与排障路径（含 Lima/WSL 日志位置），且不泄露凭据或密钥。

## 成功定义

- CI 工作流完整具备多架构镜像构建/合并/匿名拉取校验、摘要锁定 `compose.yaml` 渲染、macOS/Windows 托管引擎资产构建与签名、`install.sh`/`install.ps1` 发布资产打包能力。
- 干净 macOS（无 Docker / 无 `limactl`）与 Linux（有 Docker）实机通过发布资产端到端安装并达到健康 `botseat status`（退出码 `0`）；Windows 状态如实记录。
- `cargo fmt`、`cargo clippy`、`cargo test -p botseat-cli`、脚本/安装器测试全绿，通过独立 Agent 复核且更新 `FP-010`/`FP-013`/`FP-016`。
