# 设计文档 - 容器镜像与托管引擎资产发布

状态：Approved

## 1. 概述

### 1.1 目标

- 将 `botseat-rs` 从“只产 CLI 二进制”升级为“多架构容器镜像 + 摘要锁定 Compose + 签名托管引擎资产 + 一键安装脚本 + CLI 自安装闭环”的完整可安装产品发布体系。
- 保持单向简洁架构：复用 `botseat-cli` 已有的纯 Rust RFC 5280 / Fulcio / Rekor Sigstore 验签器与双容器 Compose 校验器，不引入多余运行时或重复 Schema。
- 确保每项核心能力都可在本地真实环境与 CI 中端到端可验证。

### 1.2 覆盖需求

- `requirements.md` 需求 1（多架构镜像构建、摘要锁定 Compose、匿名拉取校验）
- `requirements.md` 需求 2（macOS Lima / Windows WSL2 托管引擎资产构建、签名与发布）
- `requirements.md` 需求 3（CLI 断点续传校验下载与托管引擎自安装）
- `requirements.md` 需求 4（`install.sh` / `install.ps1` 安装脚本与发布资产）
- `requirements.md` 需求 5（安全发布门禁、矩阵更新与实机验收）
- `requirements.md` 需求 6（托管引擎故障恢复、Store/MSI WSL2 兼容、NAT 探测兜底与资产下载对等核验）

### 1.3 技术约束

- CLI 与桌面端：Rust（`tokio`、`reqwest`、`sha2`、`flate2`、`tar`、`ring`）。
- 发布与构建脚本：标准 POSIX Shell + Node.js（`.mjs`，CI 与开发机原生具备，零额外包安装）。
- 容器镜像：`docker/worker.Dockerfile`、`docker/computer.Dockerfile`、`docker/voice-local/Dockerfile`，支持 `linux/amd64` 与 `linux/arm64`。
- 托管引擎上游输入：Lima `v2.1.4`、Ubuntu Jammy Cloud Image `20261213`、Debian 13 snapshot（`windows-x64.Dockerfile`）。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
  subgraph CI["GitHub Actions 发布流水线 (cli-release.yml)"]
    M["meta (版本/publish判定)"]
    Q["quality (fmt/clippy/deny/test/脚本测试)"]
    IMG["images (worker/computer/voice-local × amd64/arm64)"]
    CLI["build-cli (5平台静态二进制)"]
    WIN["windows-engine (WSL2 rootfs)"]
    MAC["macos-engine (Lima arm64/x86_64 + codesign)"]
    MRG["merge-images (OCI多架构清单 + digest)"]
    VFY["verify-images (匿名 docker pull 校验)"]
    REL["release (摘要锁定compose + installers + SHA256SUMS + cosign + GH Release)"]
    M --> IMG --> MRG --> VFY --> REL
    M --> Q --> CLI --> REL
    M --> WIN --> REL
    M --> MAC --> REL
  end

  subgraph HOST["终端宿主机"]
    INST["install.sh / install.ps1"]
    BIN["botseat CLI"]
    ENG["私有托管引擎 (<install_dir>/engine/)"]
    STK["双容器栈 (worker + computer)"]
    INST -->|"SHA256校验安装"| BIN
    BIN -->|"Range断点续传 + SHA256SUMS + Sigstore"| ENG
    ENG -->|"docker compose up --wait"| STK
  end

  REL -->|"GitHub Release Assets"| INST
  REL -->|"GHCR 匿名拉取 @sha256"| STK
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `deploy/compose.yaml` | 权威发布用双容器 + 可选 profile Compose 模板 | `BOTSEAT_IMAGE_PREFIX` / `BOTSEAT_VERSION` | 渲染前标准 Compose 模板 |
| `scripts/release/render-release-compose.mjs` | 将 3 个镜像标签替换为 `@sha256:...` 不可变摘要 | 模板路径、输出路径、digest 目录 | 摘要锁定 `compose.yaml` |
| `scripts/release/smoke-image.sh` | 无服务启动的镜像工具链冒烟验证 | 镜像类型 + 本地镜像引用 | 退出码 0/非 0 |
| `scripts/release/build-macos-engine.mjs` | 下载校验 Lima + Ubuntu 镜像并 codesign 打包 | `arm64\|x86_64`、输出目录、签名凭据 | `botseat-engine-darwin-<arch>.{tar.gz,qcow2}` |
| `scripts/release/build-windows-engine.mjs` | 构建、校验并封装确定性 WSL2 rootfs | `windows-x64.Dockerfile`、`THIRD-PARTY-NOTICES` | `botseat-engine-windows-x86_64.tar.gz` |
| `scripts/release/install.sh` & `install.ps1` | 跨平台一键下载校验 CLI、配 PATH 并执行 `install` | 环境变量（`BOTSEAT_VERSION`、`BOTSEAT_RELEASE_BASE_URL` 等） | 安装好的 `botseat` 并启动安装 |
| `crates/botseat-cli/src/release/assets.rs` | 流式 HTTP `Range` 断点续传 + `SHA256SUMS` + Sigstore 验签下载器 | 目标目录、文件名、`EngineAssetConfig` | 验签落盘的本地资产路径 |
| `crates/botseat-cli/src/engine/managed.rs` | 私有 `ManagedLimaEngine` / `ManagedWslEngine` 自安装与运行控制 | `InstallationPaths`、`EngineAssetConfig`、`CommandRunner` | 就绪的容器引擎（`EngineDetection`） |
| `crates/botseat-cli/src/release/image_pull.rs` | 多镜像源测速与保留 `@sha256:` 摘要的 Compose 覆写生成 | 原 `compose.yaml` 字节、最快前缀、版本 | `compose.yaml.images-<hash12>.json` |

### 2.3 关键流程

#### 2.3.1 发布与干跑流程（`cli-release.yml`）

1. `meta` 解析版本号与 `publish` 标志：`refs/tags/v*` 时 `publish=true`（校验 tag 与 `Cargo.toml` 版本一致）；`workflow_dispatch` 时 `publish=false`（干跑，不推送 GHCR、不签名、不创建 GitHub Release）。
2. 并行执行：
   - `quality`（Rust fmt/clippy/deny/test + release 脚本与安装器测试）
   - `build-cli`（5 平台静态二进制 + 15 MiB / 20 ms 校验）
   - `images`（`worker`、`computer`、`voice-local` × `amd64`/`arm64` 原生构建；干跑时本地 `load` 并执行 `smoke-image.sh`，发布时 `push-by-digest=true` 上传摘要）
   - `windows-engine`（Ubuntu amd64 构建 `windows-x64.Dockerfile` 并通过 `build-windows-engine.mjs` 产出 `botseat-engine-windows-x86_64.tar.gz`）
   - `macos-engine`（macOS 15 构建 `arm64` 与 `x86_64` 资产；发布模式使用 Developer ID `codesign`，干跑且无签名证书时使用 ad-hoc 签名以验证打包与 `codesign --verify --strict` 流程）
3. `merge-images`（仅 `publish=true`）：合并 `amd64` + `arm64` 摘要为多架构 `$IMAGE:$VERSION`，写出 `botseat-{worker,computer,voice-local}.digest`。
4. `verify-images`（仅 `publish=true`，无 `docker/login-action`）：匿名 `docker pull "$PREFIX-$image@$digest"` 逐个校验 3 个镜像可公开拉取。
5. `release`：汇总全部资产，渲染 `compose.yaml`（发布模式严格摘要锁定；干跑模式允许 `--allow-unpinned` 验证模板合法性），拷贝 `install.sh` / `install.ps1` / `THIRD-PARTY-NOTICES`，生成统一 `SHA256SUMS`；发布模式下固定 Cosign `v2.6.1` 使用 `cosign sign-blob --yes --new-bundle-format=true --use-signing-config=false --bundle` 签名全部资产与 `SHA256SUMS`，并在签名后立即校验 `.messageSignature.signature` 与 `.verificationMaterial.tlogEntries[0].inclusionPromise.signedEntryTimestamp`，最后发布到 GitHub Release。

#### 2.3.2 干净 macOS 自安装流程（无 Docker、无 `limactl`）

1. 用户执行 `install.sh`：识别 `darwin-arm64`（或 `darwin-x86_64`），拉取 CLI 二进制与 `SHA256SUMS`，验证 SHA-256 后安装至 `~/.local/bin/botseat` 并执行 `botseat install`。
2. `botseat install`（或 `bootstrap`）解析引擎：外部 Docker 不可用时自动选择 `ManagedLimaEngine`（也可显式 `--engine managed`）。
3. `ManagedLimaEngine::ensure_assets_ready` 通过 `download_engine_asset` 断点续传下载并校验：
   - `botseat-engine-darwin-<arch>.tar.gz`
   - `botseat-engine-darwin-<arch>.qcow2`
4. `ManagedLimaEngine::ensure_ready`：
   - 若 `<install_dir>/engine/lima-runtime` 不存在，解压 `.tar.gz` 至临时目录，对 `bin/limactl` 执行 `/usr/bin/codesign --verify --strict` 校验并写入 `botseat-runtime.sha256` 后原子重命名。
   - 生成 `<install_dir>/engine/lima-config.yaml`（`vmType: "vz"`、`mountType: "virtiofs"`、本地 `.qcow2`、挂载 `<install_dir>`、转发 `apiPort` 与 `6200-6299`、内嵌多源测速 apt Docker 安装脚本与探针）。
   - 以 `LIMA_HOME=<install_dir>/engine/lima` 调用私有 `limactl create --tty=false --name botseat-lima <config>` 与 `limactl start --tty=false botseat-lima`，轮询直至 VM 内 `sudo -n docker info` 与 `docker compose version` 均就绪。
5. 下载校验发布 `compose.yaml`，生成 `.env` 与 `installation.json`，执行 `docker compose pull` 与 `up --detach --wait`，等待 `/api/v0/health` 就绪，最终 `botseat status` 返回 `RUNNING` 与退出码 `0`。

#### 2.3.3 Windows x64 WSL2 托管引擎自安装流程

1. `install.ps1` 校验下载 `botseat-windows-x86_64.exe` 至 `%LOCALAPPDATA%\BotSeat\bin\botseat.exe`，调用 `botseat.exe install`。
2. `ManagedWslEngine::ensure_assets_ready` 断点续传下载并校验 `botseat-engine-windows-x86_64.tar.gz` 到 `<install_dir>\engine\assets\`。
3. 若 `botseat-engine` 未注册，执行 `wsl.exe --import botseat-engine <install_dir>\engine\wsl <asset> --version 2`，随后在分发版内启动 `docker.service` 并等待 `docker info` + `docker compose version` 就绪。

#### 2.3.4 托管引擎故障恢复与兼容性状态机（阶段 5 增量设计）

覆盖需求：`requirements.md` 需求 6（6.1–6.6），对标 `OutcomeGo` 最终修复提交 `a34466a0f`、`0447423e8`、`82b62bfdd` 与 `feb1a8fdd`。

1. **Windows WSL2 环境探测与 Store/MSI 兼容（`82b62bfdd`）**：
   - `EngineDetection` 补充可选结构化错误码 `code: Option<DeployErrorCode>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`），保持向后兼容 JSON 序列化。
   - `ManagedWslEngine::detect_state(runner, defer_unavailable_probe)`：
     - 调用 `wsl.exe --status` 与 PowerShell `Win32_OptionalFeature` 查询，区分 `enabled`、`vm-only`、`disabled` 三态。
     - 当 `feature_state == "vm-only"` 时，调用 `wsl.exe --version` 检测 Store/MSI 打包版 WSL（兼容 UTF-16LE NUL 字节输出）：若可用则直接放行，即使存在旧版遗留 `deploy-state.json` 也不阻塞；若不可用则进入 `wsl_not_ready()`。
     - `wsl_not_ready()` 依次检查：（1）固件虚拟化（`Win32_ComputerSystem.HypervisorPresent` / `Win32_Processor.VirtualizationFirmwareEnabled`）关闭时返回 `VIRTUALIZATION_DISABLED`；（2）读取 `deploy-state.json` 判断等待重启标记，并与宿主机最近一次开机时间戳 `boot_time_ms` 比较（`REBOOT_CLOCK_SKEW_MS = 5_000`）：仅当 `recorded_at >= boot_time_ms - 5_000` 时返回 `REBOOT_REQUIRED`，系统已重启后自动回退为 `WSL_NOT_ENABLED`；（3）默认返回 `WSL_NOT_ENABLED`。
     - `enable_wsl_feature()` 启用成功且无需重启时自动清除 `deploy-state.json`。
     - 通过 PowerShell 查询 `HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss` 校验 `botseat-engine` 注册归属（`BasePath` 指向 `<install_dir>\engine\wsl` 且 `Version == 2`）；非 2 返回 `ENGINE_INCOMPATIBLE`，归属不明/异目录返回 `ENGINE_UNAVAILABLE`；若 POSIX 测试环境未提供 `powershell.exe`（`EngineUnavailable`），降级使用 `wsl.exe --list --verbose` 保证跨平台兼容。

2. **Windows WSL2 NAT 探测、`wsl --update` 重试与只读 `.wslconfig` 兜底（`a34466a0f`）**：
   - `probe_nat_network()` 执行 `wsl.exe --distribution <distro> --user root --exec /usr/bin/wslinfo --networking-mode`，归类为 `Nat` / `NonNat` / `Unavailable`。
   - `detect()` 保持纯只读：若 `probe == Unavailable`，不执行 `wsl --update`，仅调用只读 `inspect_wslconfig_networking()`（支持 UTF-8 / UTF-16LE / UTF-16BE BOM、解析 `[wsl2]` 下 `networkingMode`、忽略 `#`/`;` 注释、严禁创建或改写 `.wslconfig`）：缺失文件或未设键视为 `Nat`，显式非 NAT 返回 `ENGINE_INCOMPATIBLE`，不可读/非法值返回 `Stopped`（无错误码）。
   - `ensure_ready()` 采用 `defer_unavailable_probe = true` 避免重复探测：
     - `Nat`：直接启动 `docker.service` 并等待就绪。
     - `NonNat`：直接返回不可重试的 `ENGINE_INCOMPATIBLE`，绝不调用 `wsl --update`。
     - `Unavailable`：发出双语提示（`Updating WSL to check networking mode…` / `正在更新 WSL 以检查网络模式…`），最佳努力执行一次 `wsl.exe --update`（超时 `120s`），再重试 `probe_nat_network()`；若仍 `Unavailable`，再查只读 `.wslconfig`；若仍 `Undeterminable`，返回**可重试**的 `ENGINE_START_FAILED`（退出码 `3`，`Could not determine the WSL networking mode.` / `无法确定 WSL 网络模式。`）。

3. **macOS Lima 首次启动失败恢复与归属强校验（`0447423e8`）**：
   - `ManagedLimaEngine` 新增 `safe_directories()`（拒绝符号链接）、`owner_record()`（解析 `botseat-instance.json`）、`owned()`（安全目录 + 实例目录存在 + `owner.directory == paths.root` + `verify_runtime_integrity()` 通过）与 `is_incomplete_instance()`（`owned() && !manifest_exists && owner.ready != Some(true)`）。
   - `inspect_state()`：
     - 存在实例目录但 `!owned()`（缺 owner、异目录、运行时未通过 `botseat-runtime.sha256` 校验）一律返回 `ENGINE_UNAVAILABLE`，零删除、零下载。
     - `limactl list --json` 无法报告状态时：若 `is_incomplete_instance()` 返回 `NeedsSetup`（允许重建恢复）；已安装实例返回 `ENGINE_UNAVAILABLE`。
     - 实例处于 `Running` 但 Docker 尚未就绪且 `is_incomplete_instance()` 时返回 `NeedsSetup`（允许续启）。
   - `ensure_ready()`：
     - 校验 `api_port` 合法性（`1..=65535` 且避开 `6200..=6299` 查看器端口段），非法返回 `INVALID_INPUT`。
     - 实例已存在且 `status` 不可报告：仅对 `incomplete` 执行 `delete_owned_instance -> create_instance -> start_and_wait`；已安装实例直接返回 `ENGINE_UNAVAILABLE`。
     - 实例已存在且 `status` 可报告：若端口变更且已有 `installation.json` 则返回 `PORT_IN_USE`（提示原端口）；否则优先执行 `start_and_wait` 续启（不删除、不重下资产）；若续启因可重试的 `ENGINE_START_FAILED` 失败且 `incomplete`，才执行二次校验归属后的 `delete --force`（及安全目录残留清理）+ 重建启动；若 `start_and_wait` 阶段 Docker 探测返回 `Unsupported`/`EngineIncompatible` 且 `incomplete`，转换为可重试的 `ENGINE_START_FAILED`。
     - 建机内置 `LIMA_DOCKER_PROVISION_SCRIPT` 保持 `apt-get` 最多 3 次退避重试与源回退。

4. **资产下载停滞超时与 Range 断点续传对等核验（`feb1a8fdd`）**：
   - 核验 `crates/botseat-cli/src/release/assets.rs` 已实现 `DEFAULT_STALL_TIMEOUT = 60s`（按 chunk 停滞超时）、`Range: bytes=<offset>-` 断点续传（`206`/`200`/`416`）、瞬时错误保留 `.part` 续传与验签失败立即删除 `.part` 并校验 `SHA256SUMS` + Sigstore，与 `OutcomeGo@feb1a8fdd` 完全对等，无需重复改动。

5. **双语本地化消息（`crates/botseat-cli/src/i18n.rs`）**：
   - 新增 `ManagedEngineMessage` 枚举与中英双语渲染函数（通过 `BOTSEAT_LANGUAGE` 显式切换 `zh-CN` / `en`，默认 `en` 保持脚本与测试输出稳定），覆盖全部新增错误与提示文案。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `deploy/compose.yaml`：发布版权威 Compose 模板，与 `crates/botseat-cli/src/compose/mod.rs` 保持环境变量、卷、healthcheck 和 profile 一致。
- `crates/botseat-cli/src/release/assets.rs`：流式断点续传验签下载器。
- `crates/botseat-cli/src/engine/managed.rs`：绑定 `InstallationPaths` 的 `ManagedLimaEngine` 与 `ManagedWslEngine`。
- `engine-assets/*` & `THIRD-PARTY-NOTICES`：可审计、版本与摘要锁定的托管引擎构建输入。
- `scripts/release/*`：发布脚本集合（Compose 摘要渲染、镜像冒烟、macOS/Windows 引擎构建、安装脚本）。

### 3.2 数据结构

覆盖需求：2、3

#### 3.2.1 发布资产清单契约

| 资产文件名 | 适用平台 | 纳入 `SHA256SUMS` | 伴生 `.sigstore.json` |
| --- | --- | --- | --- |
| `compose.yaml` | 全部 | 是 | 是 |
| `install.sh` | Linux / macOS | 是 | 是 |
| `install.ps1` | Windows | 是 | 是 |
| `THIRD-PARTY-NOTICES` | 全部 | 是 | 是 |
| `botseat-linux-x86_64` | Linux x64 | 是 | 是 |
| `botseat-linux-aarch64` | Linux arm64 | 是 | 是 |
| `botseat-darwin-arm64` | macOS arm64 | 是 | 是 |
| `botseat-darwin-x86_64` | macOS x64 | 是 | 是 |
| `botseat-windows-x86_64.exe` | Windows x64 | 是 | 是 |
| `botseat-engine-darwin-arm64.tar.gz` | macOS arm64 | 是 | 是 |
| `botseat-engine-darwin-arm64.qcow2` | macOS arm64 | 是 | 是 |
| `botseat-engine-darwin-x86_64.tar.gz` | macOS x64 | 是 | 是 |
| `botseat-engine-darwin-x86_64.qcow2` | macOS x64 | 是 | 是 |
| `botseat-engine-windows-x86_64.tar.gz` | Windows x64 | 是 | 是 |
| `SHA256SUMS` | 全部 | — | 是 |

#### 3.2.2 `EngineAssetConfig`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `repository` | `String` | 是 | GitHub 仓库（默认 `jingyi0605/BotSeat`） | 用于构造默认 URL 与 Sigstore SAN 校验 |
| `version` | `String` | 是 | 目标版本号（如 `0.1.0`） | 自动规范化为 `v<version>` tag |
| `base_url_override` | `Option<String>` | 否 | 自定义发布基址（支持 `https://` / 本地 `http://127.0.0.1` / `file://`） | 来自 `--release-base-url` 或 `BOTSEAT_RELEASE_BASE_URL` |
| `allow_unsigned` | `bool` | 是 | 显式跳过 Sigstore 验签（默认 `false`） | 仍强制校验 `SHA256SUMS` |
| `stall_timeout` | `Duration` | 是 | 单块读取停滞超时（默认 60s） | 避免大镜像下载假死 |
| `header_timeout` | `Duration` | 是 | 连接与响应头超时（默认 15s） | 快速故障转移 |
| `max_attempts` | `u32` | 是 | 瞬时网络错误最大重试次数（默认 3） | 验签失败绝不重试 |
| `max_asset_bytes` | `u64` | 是 | 单资产体积上限（默认 `1024 MiB`） | 防止恶意超大响应耗尽磁盘 |

#### 3.2.3 私有托管目录布局（`<install_dir>/engine/`）

- `engine/assets/`：已校验落盘的托管引擎资产缓存及下载期 `.part` 临时文件（权限 `0600`）。
- `engine/lima-runtime/`：解压后的私有 Lima 运行时（`bin/limactl`、`share/lima/...`、`botseat-runtime.sha256`）。
- `engine/lima/`：独立 `LIMA_HOME`，含 `botseat-instance.json`（记录 `directory`、`apiPort`、`ready`）与 `botseat-lima/lima.yaml`。
- `engine/lima-config.yaml`：建机时写入的 Apple `vz` 配置。
- `engine/wsl/`：私有 WSL2 分发版 `botseat-engine` 的 `ext4.vhdx` 存放目录。

### 3.3 接口契约

覆盖需求：1、3、4

#### 3.3.1 `download_engine_asset`

- 类型：Rust async function (`crates/botseat-cli/src/release/assets.rs`)
- 签名：`pub async fn download_engine_asset(dest_dir: &Path, filename: &str, config: &EngineAssetConfig) -> CliResult<PathBuf>`
- 输入：目标目录、单段安全文件名、下载与验签配置。
- 输出：验签落盘后的最终文件路径 `dest_dir.join(filename)`。
- 校验：拒绝含路径分隔符或 `..` 的文件名；优先检查缓存；下载流式落 `.part` 并流式计算 SHA-256；校验 `SHA256SUMS` 与 `.sigstore.json`（除非 `allow_unsigned`）。
- 错误：`AssetDownloadFailed`（网络/超时/超限/截断）、`AssetVerificationFailed`（404 缺失、摘要或签名不匹配、非法文件名）。

#### 3.3.2 CLI 新增可选参数与环境变量

- `botseat install`：新增 `--engine <auto|external|managed>`（默认 `auto`）与 `--release-base-url <url>`。
- `botseat bootstrap`：新增 `--release-base-url <url>`。
- `botseat engine start` / `upgrade`：新增 `--release-base-url <url>` 与 `--allow-unsigned`（透传给托管引擎资产下载）。
- 环境变量：`BOTSEAT_RELEASE_BASE_URL` 作为全局发布基址覆盖（优先级低于显式命令行参数）；`install.sh` / `install.ps1` 同样支持 `BOTSEAT_RELEASE_BASE_URL`、`BOTSEAT_VERSION`、`BOTSEAT_REPOSITORY`、`BOTSEAT_BIN_DIR`、`BOTSEAT_NO_MODIFY_PATH`。

#### 3.3.3 摘要保真 `write_compose_image_override`

- 类型：Rust function (`crates/botseat-cli/src/release/image_pull.rs`)
- 行为：解析 `compose_bytes` 中 `worker`、`computer`、`voice-local` 的原镜像引用：若含 `@sha256:<64hex>` 则生成 `{prefix}/botseat-<svc>@sha256:<64hex>`；否则回退为 `{prefix}/botseat-<svc>:{version}`，绝不将已锁定摘要降级为可变标签。

## 4. 数据与状态模型

### 4.1 数据关系

- `InstallationPaths` 拥有 `engine_dir()`、`engine_assets_dir()`、`lima_runtime_dir()`、`lima_home_dir()`、`wsl_data_dir()` 全部派生路径，保证 `install`/`bootstrap`/`status`/`start`/`stop`/`resources`/`autostart`/`engine upgrade`/`engine rollback` 访问同一套私有目录。
- `ManagedLimaEngine` 通过 `botseat-instance.json` 绑定安装目录与 API 端口；当重装或端口变化时校验端口一致性。

### 4.2 状态流转

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `NeedsSetup` | 私有 `limactl` 未安装或 VM/WSL2 分发版尚未创建 | `lima-runtime/bin/limactl` 缺失、`botseat-lima` 不存在或 `botseat-engine` 未注册 | 下载验签资产并完成创建/导入与启动进入 `Ready` |
| `Stopped` | VM 或 WSL2 分发版已存在但未运行或 Docker 未就绪 | 实例处于 `Stopped` 状态或 `docker info` 失败 | `ensure_ready` 启动实例并探测 Docker 就绪进入 `Ready` |
| `Ready` | 实例运行中且 Docker 与 Compose v2.20+ 均可用 | `docker info` 与 `docker compose version` 均成功 | `stop` / `remove` / 宿主机重启 |
| `Unsupported` | 宿主机不满足托管引擎最低系统要求或 Compose 版本过低 | 非支持系统架构或 Compose < 2.20 | 切换外部 Docker 引擎 |

## 5. 错误处理

### 5.1 错误类型

- `AssetDownloadFailed`：下载连接超时、读取停滞、HTTP 非预期状态码、超过体积上限、断流且耗尽重试次数。
- `AssetVerificationFailed`：`SHA256SUMS` 缺失条目或摘要不匹配、`.sigstore.json` 验签失败、`limactl` `codesign --verify --strict` 失败、非法资产文件名。
- `EngineStartFailed`：Lima `create`/`start` 失败、VM 内 Docker 探测超时、WSL `--import` 或 `docker.service` 启动失败。

### 5.2 处理策略

1. 断点续传恢复：非 `AssetVerificationFailed` 的瞬时网络错误保留 `.part` 文件并在下次重试携带 `Range: bytes=<offset>-` 续传；收到 `416` 时删除 `.part` 并从 0 重下一次。
2. 验签失败清理：一旦 SHA-256 或 Sigstore 校验失败，立即删除 `.part` 与无效目标文件，绝不继续重试，也不将坏文件留在缓存中。
3. 零凭据泄露：日志与错误输出不包含任何密钥或未脱敏环境变量；`verify-images` 作业严禁登录 GHCR。

## 6. 正确性属性

### 6.1 属性 1：发布 Compose 不可变摘要不变量

*对于任何* 非干跑发布的 `compose.yaml`，`worker`、`computer`、`voice-local` 三项服务的 `image` 字段必须全部以 `@sha256:[a-f0-9]{64}` 结尾，且经 `write_compose_image_override` 覆写镜像前缀后仍保持相同 `@sha256` 摘要。

**验证需求：** 需求 1（验收 1.2、1.5）

### 6.2 属性 2：托管资产零篡改落盘不变量

*对于任何* 经 `download_engine_asset` 下载的文件，只有同时通过 `SHA256SUMS` 哈希匹配与 Sigstore 验签（未显式开启 `allow_unsigned` 时）后才允许从 `.part` 原子重命名至最终路径。

**验证需求：** 需求 3（验收 3.1）

### 6.3 属性 3：干净宿主机无预装依赖不变量

*对于任何* 无宿主机 `docker` 与无宿主机 `limactl` 的 macOS 13.5+ 环境，`ManagedLimaEngine` 仅依赖自带释放的 `<install_dir>/engine/lima-runtime/bin/limactl` 与 `LIMA_HOME=<install_dir>/engine/lima`，即可拉起 Docker 并完成栈部署。

**验证需求：** 需求 3（验收 3.2）

## 7. 测试策略

### 7.1 单元测试

- Rust `botseat-cli` 单测：
  - `release::assets`：真实本地 TCP HTTP 测试服务器覆盖 `200 OK`、中途中断后 `Range` + `206 Partial Content` 续传、`416` 重置重下、缓存命中复用、坏 SHA-256 拒绝并清理 `.part`、坏/缺失 Sigstore 拒绝、超大响应拒绝、`file://` 本地源加载。
  - `engine::managed`：私有 `lima-runtime/bin/limactl` 与 `LIMA_HOME` 命令构建、`lima-config.yaml` 生成（`vz`、`virtiofs`、端口转发、apt 多源脚本）、`ManagedWslEngine` 从 `<install_dir>/engine/assets/botseat-engine-windows-x86_64.tar.gz` 导入。
  - `release::image_pull`：摘要锁定 `compose.yaml` 镜像前缀覆写保留 `@sha256:` 不变量。
- Node/Shell 脚本测试（`scripts/release/test-release-scripts.mjs`）：
  - `render-release-compose.mjs` 摘要注入、缺摘要失败、残留可变标签失败。
  - `install.sh` 模拟发布源安装、校验失败拒绝、PATH 幂等写入与 `BOTSEAT_NO_MODIFY_PATH=1` 行为。
  - `install.ps1` 资产名、SHA256 校验逻辑与语法静态检查。

### 7.2 集成与资产构建测试

- 本地真实执行 `build-macos-engine.mjs` 构建 macOS arm64 Lima 运行时与 Ubuntu 镜像包并校验 `codesign --verify --strict` 与 `SHA256SUMS`。
- 在 Linux Docker 主机（`ubuntu@10.255.0.45`）真实构建 `windows-x64.Dockerfile` 并运行 `build-windows-engine.mjs` 产出并校验 `botseat-engine-windows-x86_64.tar.gz`。
- 构建 `worker`、`computer`、`voice-local` 镜像并执行 `scripts/release/smoke-image.sh`。

### 7.3 端到端实机验收

- **干净 macOS（无 Docker / 无 `limactl`）**：清空/隔离 `PATH`（剔除 `docker` 与 `limactl`）、指定独立 `BOTSEAT_HOME` 与本地发布源 HTTP 服务，运行真实 `install.sh` → 自动下载校验 CLI → 自动断点续传下载校验 Lima 资产 → 启动真实 `botseat-lima` Apple `vz` VM → 部署双容器栈 → `botseat status` 健康通过，验收后彻底清理测试 VM 与临时目录。
- **Linux with Docker（`ubuntu@10.255.0.45` 隔离目录与隔离端口）**：运行真实 `install.sh` → 下载校验 Linux 静态 CLI → 启动容器栈 → `botseat status` 健康通过，验收后彻底清理测试容器、卷与目录（严禁触碰宿主机其他项目）。
- **Windows**：若无可用 Windows 真机则如实记为 `BLOCKED` 并注明已完成的 rootfs 构建与单测验证范围。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.1、§3.3.3 | `render-release-compose.mjs` 测试 + `smoke-image.sh` + CI workflow 检查 |
| `requirements.md` 需求 2 | `design.md` §3.2.1 | 本地实跑 `build-macos-engine.mjs` 与 Linux 实跑 `build-windows-engine.mjs` |
| `requirements.md` 需求 3 | `design.md` §2.3.2、§2.3.3、§3.3.1 | `cargo test -p botseat-cli` + macOS 无 Docker/limactl 实机 E2E |
| `requirements.md` 需求 4 | `design.md` §3.2.1、§3.3.2 | `test-release-scripts.mjs` + macOS/Linux 真实 `install.sh` 端到端执行 |
| `requirements.md` 需求 5 | `design.md` §7.3 | `cargo fmt/clippy/test` + 阶段验收记录 + 独立 Agent 复核 |
| `requirements.md` 需求 6 | `design.md` §2.3.4 | `cargo test -p botseat-cli engine::` + 伪造 `wsl.exe`/`powershell.exe`/`limactl` PATH 实跑 `botseat` CLI 业务验收 + 阶段验收记录 |

## 8. 风险与待确认项

### 8.1 风险

- 本机 `botseat-rs` 仓库当前无已配置 git remote，若后续需触发 GitHub Actions `workflow_dispatch` 干跑或发布测试 tag，需用户确认目标远端及权限。
- 无可用 Windows 宿主机时，Windows 真机 `wsl.exe --import` + `install.ps1` 端到端运行将按诚实原则标记 `BLOCKED`。
- macOS 正式签名依赖 GitHub Secrets（`MACOS_CERTIFICATE_BASE64`、`MACOS_CERTIFICATE_PASSWORD` 与变量 `MACOS_SIGNING_IDENTITY`）；干跑模式若未配置则降级为 ad-hoc 签名并明确输出告警，发布模式则严格要求有效签名身份。

### 8.2 待确认项

- 是否需要向远端推送分支以在 GitHub Actions 上执行真实 `workflow_dispatch` 干跑或指定测试 tag（未获用户明确确认前绝不推送 tag 或发布正式 Release）。
