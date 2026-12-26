# 任务清单 - 容器镜像与托管引擎资产发布（人话版）

状态：Done

## 这份文档是干什么的

记录 Spec 003.1 从引擎资产配方、发布脚本、CLI 断点续传与私有托管引擎自安装，到 CI 流水线、实机端到端验收与独立复核的每一步进度。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

---

## 阶段 1：规范建档与基础设施对齐

- [x] 1.1 创建 Spec 003.1 规格文档与目录结构
  - 状态：DONE
  - 这一步到底做什么：按 `specs/000-Spec规范/Spec模板` 建立 `specs/003.1-容器镜像与托管引擎资产发布/` 下的 `README.md`、`requirements.md`、`design.md`、`tasks.md` 与 `docs/README.md`。
  - 做完你能看到什么：完整的需求、设计、任务追踪文档体系。
  - 先依赖什么：无
  - 开始前先看：
    - `specs/000-Spec规范/Spec模板/`
    - `specs/003-单静态二进制CLI与双容器编排/README.md`
  - 主要改哪里：
    - `specs/003.1-容器镜像与托管引擎资产发布/*`
  - 这一步先不做什么：不改代码与 CI。
  - 怎么算完成：
    1. 模板四件套及 `docs/README.md` 全部落盘且互链清晰。
    2. 需求、设计章节、任务与验证方式可逐项追踪。
  - 怎么验证：
    - 人工走查全部 Spec 文件。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

- [x] 1.2 建立发布权威 Compose 模板、修复 `worker.Dockerfile` 健康检查并新增托管引擎资产配方
  - 状态：DONE
  - 这一步到底做什么：补齐 `deploy/compose.yaml`（对齐 `crates/botseat-cli/src/compose/mod.rs`），给 `docker/worker.Dockerfile` 补 `curl`，新增 `engine-assets/`（`macos-components.json`、`entitlements.engine.mac.plist`、`windows-x64.Dockerfile`）与 `THIRD-PARTY-NOTICES`。
  - 做完你能看到什么：仓库内有单一真源的发布 Compose 与可审计的 macOS/Windows 托管引擎配方。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §2.2、§3.1
  - 主要改哪里：
    - `deploy/compose.yaml`
    - `docker/worker.Dockerfile`
    - `crates/botseat-cli/src/compose/mod.rs`
    - `engine-assets/*`
    - `THIRD-PARTY-NOTICES`
  - 这一步先不做什么：先不改 GitHub Actions 工作流。
  - 怎么算完成：
    1. `deploy/compose.yaml` 通过 `botseat-cli` 的 `validate_compose_yaml` 校验。
    2. `worker.Dockerfile` 包含 `curl`，`worker` 与 `voice-local` 环境变量/卷对齐。
    3. `engine-assets/` 与 `THIRD-PARTY-NOTICES` 齐全。
  - 怎么验证：
    - `cargo test -p botseat-cli compose`
  - 对应需求：`requirements.md` 需求 1（1.5）、需求 2（2.1、2.2）
  - 对应设计：`design.md` §2.2、§3.1

- [x] 1.3 实现发布脚本与一键安装脚本（Compose 摘要渲染、镜像冒烟、引擎构建、`install.sh`/`install.ps1`）
  - 状态：DONE
  - 这一步到底做什么：编写 `render-release-compose.mjs`、`smoke-image.sh`、`build-macos-engine.mjs`、`build-windows-engine.mjs`、`install.sh`、`install.ps1` 及自动化脚本回归测试 `test-release-scripts.mjs`。
  - 做完你能看到什么：本地与 CI 都可直接调用这组脚本构建引擎资产、渲染摘要锁定 Compose、生成安装脚本并跑通测试。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 4
    - `design.md` §2.2、§3.2.1
  - 主要改哪里：
    - `scripts/release/render-release-compose.mjs`
    - `scripts/release/smoke-image.sh`
    - `scripts/release/build-macos-engine.mjs`
    - `scripts/release/build-windows-engine.mjs`
    - `scripts/release/install.sh`
    - `scripts/release/install.ps1`
    - `scripts/release/test-release-scripts.mjs`
  - 这一步先不做什么：不推送任何外部镜像或 Release。
  - 怎么算完成：
    1. `node scripts/release/test-release-scripts.mjs` 全部通过。
    2. `bash -n scripts/release/install.sh && bash -n scripts/release/smoke-image.sh` 无语法错误。
  - 怎么验证：
    - 运行 `node scripts/release/test-release-scripts.mjs`。
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 4
  - 对应设计：`design.md` §2.2、§3.2.1

---

## 阶段 2：CLI 断点续传验签下载与托管引擎自安装

- [x] 2.1 实现 `botseat-cli` 流式断点续传验签引擎资产下载器（`release/assets.rs`）与摘要保真覆写（`release/image_pull.rs`）
  - 状态：DONE
  - 这一步到底做什么：实现支持 HTTP `Range`/`206`/`416`、停滞超时重试、本地缓存复用、`SHA256SUMS` 与 Sigstore 严格验签的流式下载器；修复 `image_pull.rs` 覆写镜像前缀时保留 `@sha256:` 摘要。
  - 做完你能看到什么：大体积托管引擎资产可断点续传、断网恢复、坏签名即拒；摘要锁定 Compose 切换镜像源不降级回可变标签。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 1（1.5）、需求 3（3.1）
    - `design.md` §3.2.2、§3.3.1、§3.3.3、§5
  - 主要改哪里：
    - `crates/botseat-cli/src/release/assets.rs`
    - `crates/botseat-cli/src/release/mod.rs`
    - `crates/botseat-cli/src/release/image_pull.rs`
  - 这一步先不做什么：暂不修改 `managed.rs` 调用逻辑。
  - 怎么算完成：
    1. 本地 TCP Mock 服务器单测覆盖 200/206 续传/416 重下/缓存复用/坏摘要拒装/坏签名拒装/超限拒绝/`file://`。
    2. `image_pull.rs` 单测验证 `@sha256:` 摘要保真。
  - 怎么验证：
    - `cargo test -p botseat-cli release::`
  - 对应需求：`requirements.md` 需求 1（1.5）、需求 3（3.1）
  - 对应设计：`design.md` §3.2.2、§3.3.1、§3.3.3

- [x] 2.2 改造 `ManagedLimaEngine` 与 `ManagedWslEngine` 支持私有目录自安装并对齐桌面端 CLI 资产名
  - 状态：DONE
  - 这一步到底做什么：让 `ManagedLimaEngine` / `ManagedWslEngine` 绑定 `InstallationPaths`，自动下载验签资产、解压验证私有 `limactl`（`LIMA_HOME=<install_dir>/engine/lima`）或导入私有 `botseat-engine` WSL2 分发版；同步更新 `install` / `bootstrap` / `engine` / `resources` / `autostart` / `upgrade` 等调用方，并在 `apps/desktop/src-tauri/src/downloader.rs` 对齐 macOS arm64 资产名。
  - 做完你能看到什么：无 Docker、无 `limactl` 的 macOS 与无预置 rootfs 的 Windows 都可仅靠 `botseat` CLI 自行完成托管引擎拉取与安装。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 3（3.2、3.3、3.4）
    - `design.md` §2.3.2、§2.3.3、§3.2.3、§3.3.2
  - 主要改哪里：
    - `crates/botseat-cli/src/config/paths.rs`
    - `crates/botseat-cli/src/args.rs`
    - `crates/botseat-cli/src/engine/mod.rs`
    - `crates/botseat-cli/src/engine/managed.rs`
    - `crates/botseat-cli/src/engine/upgrade.rs`
    - `crates/botseat-cli/src/commands/*`
    - `apps/desktop/src-tauri/src/downloader.rs`
  - 这一步先不做什么：不改服务端业务逻辑。
  - 怎么算完成：
    1. `ManagedLimaEngine` 使用私有 `lima-runtime/bin/limactl`、`LIMA_HOME`、`lima-config.yaml`（Apple `vz` + 多源 apt Docker 供给）。
    2. `ManagedWslEngine` 自动下载验签 `botseat-engine-windows-x86_64.tar.gz` 并导入 `<install_dir>/engine/wsl`。
    3. `cargo test -p botseat-cli --all-targets` 全绿，桌面端 Rust 测试通过。
  - 怎么验证：
    - `cargo test -p botseat-cli --all-targets`
  - 对应需求：`requirements.md` 需求 3
  - 对应设计：`design.md` §2.3.2、§2.3.3、§3.2.3、§4

---

## 阶段 3：CI 发布/校验工作流与矩阵同步

- [x] 3.1 升级 `.github/workflows/cli-release.yml` 并新增 `verify-images.yml` 与 `cli-installer.yml`
  - 状态：DONE
  - 这一步到底做什么：在 `cli-release.yml` 中加入 `meta`、`images`（`worker`/`computer`/`voice-local` × `amd64`/`arm64`）、`windows-engine`、`macos-engine`、`merge-images`、`verify-images`（匿名拉取）、摘要锁定 `compose.yaml`、安装脚本与全量资产 Cosign 签名；新增独立 `verify-images.yml` 与 `cli-installer.yml`。
  - 做完你能看到什么：push tag 可端到端产出完整签名 Release，branch `workflow_dispatch` 可安全干跑校验。
  - 先依赖什么：1.3、2.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 4、需求 5
    - `design.md` §2.1、§2.3.1
  - 主要改哪里：
    - `.github/workflows/cli-release.yml`
    - `.github/workflows/verify-images.yml`
    - `.github/workflows/cli-installer.yml`
  - 这一步先不做什么：不推送 tag，不触发真实发版。
  - 怎么算完成：
    1. YAML 语法与工作流一致性静态检查通过。
    2. 干跑逻辑明确区分 `publish == 'true'` 与 `workflow_dispatch`。
  - 怎么验证：
    - 使用 Python/Node 解析校验全部 `.github/workflows/*.yml` 并运行工作流一致性检查。
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 4、需求 5
  - 对应设计：`design.md` §2.1、§2.3.1

- [x] 3.2 质量门禁、全量单测与更新功能对账矩阵 `FP-010`/`FP-013`/`FP-016`
  - 状态：DONE
  - 这一步到底做什么：执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p botseat-cli --all-targets` 与脚本测试，并更新 `feature-parity-matrix.md` 中的 `FP-010`/`FP-013`/`FP-016`。
  - 做完你能看到什么：代码格式、静态检查、全部自动化测试全绿，功能矩阵准确反映 Spec 003.1 能力。
  - 先依赖什么：3.1
  - 开始前先看：
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 主要改哪里：
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不跳过任何警告或失败用例。
  - 怎么算完成：
    1. `fmt` / `clippy` / `test` 全部通过。
    2. `FP-010`/`FP-013`/`FP-016` 已准确更新。
  - 怎么验证：
    - 实际运行命令并核对输出。
  - 对应需求：`requirements.md` 需求 5（5.3）
  - 对应设计：`design.md` §7.1

---

## 阶段 4：实机端到端验收与独立 Agent 复核闭环

- [x] 4.1 构建本地真实发布包并执行干净 macOS（无 Docker/limactl）与 Linux（带 Docker）端到端验收
  - 状态：DONE
  - 这一步到底做什么：构建真实的容器镜像、macOS arm64 Lima 引擎资产、Linux Windows WSL2 rootfs、摘要锁定 `compose.yaml`、`install.sh`/`install.ps1`、`SHA256SUMS`，并在（1）无 Docker 与无 `limactl` 的隔离 macOS 环境、（2）带 Docker 的 Linux（`10.255.0.45` 隔离目录与隔离端口）上从发布资产经 `install.sh` 完成真实安装直达健康 `botseat status`；Windows 如无可用真机则如实记为 `BLOCKED`；编写阶段验收记录 `docs/20261224-阶段验收记录.md`。
  - 做完你能看到什么：真实日志与退出码证明从发布包安装到 `botseat status` 健康全链路跑通，测试资源已彻底清理。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 5（5.2）
    - `design.md` §7.2、§7.3
  - 主要改哪里：
    - `specs/003.1-容器镜像与托管引擎资产发布/docs/20261224-阶段验收记录.md`
  - 这一步先不做什么：不推送 tag，不触碰 `10.255.0.45` 上任何既有业务容器或目录。
  - 怎么算完成：
    1. 干净 macOS（无 Docker/limactl）实机到达健康 `botseat status`。
    2. Linux（带 Docker）实机到达健康 `botseat status`。
    3. Windows 实测或如实记 `BLOCKED`（含 Linux 下 `windows-x64.Dockerfile` rootfs 真实构建验证）。
    4. 所有实测命令与结果完整写入验收记录。
  - 怎么验证：
    - 核对实机命令输出与验收文档。
  - 对应需求：`requirements.md` 需求 5（5.2）
  - 对应设计：`design.md` §7.2、§7.3

- [x] 4.2 独立 Agent 复核闭环（最多 2 轮）与最终检查点
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 审查全部代码、CI 工作流、Spec 003.1 与实机验收记录，按意见完成整改（最多 2 轮），提交规范中文 commit 并更新所有任务状态。
  - 做完你能看到什么：独立复核通过、工作区干净、可交付完整汇报（Spec 路径、commit 范围、验收记录路径与未验证项）。
  - 先依赖什么：4.1
  - 开始前先看：
    - `specs/003.1-容器镜像与托管引擎资产发布/*`
  - 主要改哪里：复核指出的整改项与 `tasks.md` 状态
  - 这一步先不做什么：不擅自推送 tag 或发布正式 Release。
  - 怎么算完成：
    1. 独立复核 Agent 给出明确通过结论（或完成最多 2 轮整改）。
    2. 全部已完成任务勾选 `[x]`，最终检查点通过。
  - 怎么验证：
    - 复核报告 + `git status` + `git log`。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 阶段 5：托管引擎故障恢复、Store/MSI WSL2 兼容与 NAT 探测兜底（对齐 `OutcomeGo` 最终修复）

- [x] 5.1 扩展 Spec 003.1 需求、设计与任务文档并核验 `release/assets.rs` 下载器对等性
  - 状态：DONE
  - 这一步到底做什么：在 `requirements.md` 追加需求 6、在 `design.md` 追加 §2.3.4 与验证映射、在 `tasks.md` 追加阶段 5，并逐项核验 `crates/botseat-cli/src/release/assets.rs` 与 `OutcomeGo@feb1a8fdd`（60s 停滞超时 + Range 断点续传 + 摘要/签名校验）的对等性。
  - 做完你能看到什么：阶段 5 的需求、设计、任务追踪闭环，并记录 `feb1a8fdd` 已对等结论。
  - 先依赖什么：4.2
  - 开始前先看：
    - `OutcomeGo` commits `a34466a0f`、`0447423e8`、`82b62bfdd`、`feb1a8fdd`
    - `crates/botseat-cli/src/release/assets.rs`
    - `crates/botseat-cli/src/engine/managed.rs`
  - 主要改哪里：
    - `specs/003.1-容器镜像与托管引擎资产发布/{README.md,requirements.md,design.md,tasks.md}`
  - 这一步先不做什么：不修改 `release/assets.rs`（已确认对等）。
  - 怎么算完成：
    1. 需求 6、设计 §2.3.4、任务 5.1–5.4 全部落盘且相互可追踪。
  - 怎么验证：
    - 人工核对文档互链与 `release/assets.rs` 实现。
  - 对应需求：`requirements.md` 需求 6（6.1–6.6）
  - 对应设计：`design.md` §2.3.4

- [x] 5.2 实现 `ManagedWslEngine` 与 `ManagedLimaEngine` 故障恢复逻辑与中英双语提示
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-cli/src/i18n.rs` 新增托管引擎双语消息；在 `crates/botseat-cli/src/engine/mod.rs` 为 `EngineDetection` 增加可选 `code: Option<DeployErrorCode>`；在 `crates/botseat-cli/src/engine/managed.rs` 完整移植：（1）`82b62bfdd` Store/MSI WSL `vm-only` 兼容与重启后自动清理过期 `REBOOT_REQUIRED`；（2）`a34466a0f` NAT 探测失败时 `wsl --update` 重试 + 只读 `.wslconfig` 兜底 + 无法确定返回可重试 `ENGINE_START_FAILED`；（3）`0447423e8` Lima 首次启动失败后残留实例优先续启、失败后仅删已校验归属实例并重建、已安装实例永不删除、外部实例拒绝且零删除、首次启动失败可重试与 `apt-get` 3 次重试断言。
  - 做完你能看到什么：`ManagedWslEngine` 与 `ManagedLimaEngine` 完整具备上述三项恢复能力与双语输出，且保持既有单测与调用方 100% 兼容。
  - 先依赖什么：5.1
  - 开始前先看：
    - `design.md` §2.3.4
    - `crates/botseat-cli/src/engine/managed.rs`
    - `crates/botseat-cli/src/engine/mod.rs`
    - `crates/botseat-cli/src/i18n.rs`
  - 主要改哪里：
    - `crates/botseat-cli/src/i18n.rs`
    - `crates/botseat-cli/src/engine/mod.rs`
    - `crates/botseat-cli/src/engine/external.rs`
    - `crates/botseat-cli/src/engine/native.rs`
    - `crates/botseat-cli/src/engine/managed.rs`
  - 这一步先不做什么：不修改 `crates/botseat-cli` 以外的 crate，不修改 `commands/` 或 `config/`。
  - 怎么算完成：
    1. 全部缺失行为与中英双语提示实现完毕。
    2. 对标 `OutcomeGo/apps/cli/test/managed-engine.test.ts` 的全部场景补齐 Rust 单元测试并通过。
  - 怎么验证：
    - `HEAVY_OWNER=S6 /tmp/botseat-agent-tools/heavy.sh cargo test -p botseat-cli`
  - 对应需求：`requirements.md` 需求 6（6.1–6.6）
  - 对应设计：`design.md` §2.3.4

- [x] 5.3 编译 `botseat` CLI 并基于伪造 PATH 可执行脚本完成业务验收与证据归档
  - 状态：DONE
  - 这一步到底做什么：编译真实 `botseat` 二进制，在临时隔离目录中构造伪造 `wsl.exe`/`powershell.exe`/`limactl` 脚本置于 `PATH` 前端，真实运行 `botseat engine status --json` 与 `botseat engine start` 覆盖每条失败→恢复/拒绝场景（绝不触碰本机真实 `limactl`/Docker/WSL），并将命令与输出证据归档至 `specs/003.1-容器镜像与托管引擎资产发布/docs/20261226-托管引擎恢复修复阶段验收记录.md`，同时诚实标注真机 Windows / 干净 macOS 验证项为剩余待测项。
  - 做完你能看到什么：可复现的真实 CLI 黑盒业务验收日志与阶段验收文档。
  - 先依赖什么：5.2
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.3.4、§7.4
  - 主要改哪里：
    - `specs/003.1-容器镜像与托管引擎资产发布/docs/20261226-托管引擎恢复修复阶段验收记录.md`
    - `specs/003.1-容器镜像与托管引擎资产发布/docs/README.md`
  - 这一步先不做什么：不在本机运行真实破坏性引擎命令，不推送或提交代码。
  - 怎么算完成：
    1. 伪造 PATH 实跑 `botseat` 二进制覆盖 WSL `vm-only`、过期重启回退、NAT `wsl --update` 恢复、`.wslconfig` 只读兜底/不可判定重试、Lima 残留续启/重建/已安装保护/外部实例拒绝与双语输出。
    2. 验收记录文档落盘并在 `docs/README.md` 登记。
  - 怎么验证：
    - 实际执行脚本并核对退出码与 stdout/stderr 输出。
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.3.4、§7.4

- [x] 5.4 独立 Agent 复核闭环与最终质量门禁
  - 状态：DONE
  - 这一步到底做什么：委派独立只读复核 Agent 审查 Spec 003.1 阶段 5 文档、代码改动、单测与业务验收记录，处理整改意见（最多 2 轮），执行 `rustfmt --edition 2024`（仅格式化本人改动文件）、`cargo fmt --check`、`cargo test -p botseat-cli` 与 `cargo clippy --workspace --all-targets -- -D warnings`（他人文件问题仅报告不越界修改），回写 `tasks.md` 状态。
  - 做完你能看到什么：独立复核通过、质量门禁结果明确、任务状态准确回写。
  - 先依赖什么：5.3
  - 开始前先看：
    - `specs/003.1-容器镜像与托管引擎资产发布/*`
  - 主要改哪里：
    - 复核指出的整改项与 `tasks.md`、`README.md`
  - 这一步先不做什么：不 commit、不 push、不修改他人负责的 crate。
  - 怎么算完成：
    1. 独立复核 Agent 给出明确通过结论（或完成最多 2 轮整改）。
    2. `botseat-cli` 全部单测与黑盒验收通过，质量门禁已运行并如实汇报。
  - 怎么验证：
    - 独立复核报告与门禁命令真实输出。
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.3.4
