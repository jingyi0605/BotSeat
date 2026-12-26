# Spec 003.1：容器镜像与托管引擎资产发布

状态：Done（阶段 1–4 实机验收与阶段 5 托管引擎恢复修复、单测、伪造 PATH CLI 验收与独立复核均已通过；阶段 5 真机 Windows / 干净 macOS 验证与线上正式 Tag 发布待后续执行）

## 概述

本 Spec 是 [Spec 003：单静态二进制 CLI 与双容器编排](../003-单静态二进制CLI与双容器编排/README.md) 的发布闭环子规格，面向 `FP-010`、`FP-013`、`FP-016`，解决当前 `botseat-rs` 发布流水线无法产出真正可安装产品的问题：

1. **多架构容器镜像与摘要锁定编排**：在 CI 中原生构建并推送 `linux/amd64` + `linux/arm64` 多架构 `botseat-worker`、`botseat-computer`、`botseat-voice-local` 镜像至 GHCR，将不可变 OCI index 摘要（`@sha256:...`）写入发布的 `compose.yaml`，并在发版前执行匿名拉取校验（`verify-images`）。
2. **托管引擎资产构建、签名与发布**：构建并签名发布 macOS（`arm64` / `x86_64`）托管 Lima 运行时与固定 Ubuntu Jammy 镜像，以及 Windows x64 可复现 WSL2 rootfs（`botseat-engine-windows-x86_64.tar.gz`），登记第三方组件清单 `THIRD-PARTY-NOTICES` 与 `SHA256SUMS` / `.sigstore.json`。
3. **CLI 断点续传校验下载与托管引擎自安装**：为 `botseat-cli` 补齐支持 HTTP `Range` 断点续传、`SHA256SUMS` 与 Sigstore 验签的引擎资产下载器；使 `ManagedLimaEngine` 在无宿主机 Docker 和 `limactl` 的干净 macOS 上自动拉取、验签、解压并独立运行私有 `limactl` + `LIMA_HOME` + Apple `vz` VM，使 `ManagedWslEngine` 自动拉取、验签并导入私有 `botseat-engine` WSL2 分发版。
4. **一键安装脚本作为发布资产**：生成并随 Release 发布 `install.sh` 与 `install.ps1`（同步纳入 `SHA256SUMS` 与 `.sigstore.json`），支持在线或指定发布源自动下载校验 `botseat` CLI 并拉起 `botseat install`。
5. **托管引擎故障恢复与兼容兜底（阶段 5）**：移植原版 `OutcomeGo` 最终修复（`a34466a0f`、`0447423e8`、`82b62bfdd`），补齐 Windows WSL2 NAT 探测 `wsl --update` 重试与只读 `.wslconfig` 兜底、Store/MSI WSL `VirtualMachinePlatform`-only 兼容与过期重启状态自动回退、macOS Lima 首次启动失败后残留实例安全续启/归属校验重建，并核验 `feb1a8fdd` 下载停滞超时与 Range 断点续传对等性。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 覆盖多架构镜像、托管引擎资产、CLI 自安装与断点续传验签、安装脚本与端到端验收的完整需求
- 设计文档：[design.md](design.md) — 发布资产契约、摘要锁定 Compose 渲染、多架构 CI 流水线、CLI 断点续传验签与私有 Lima/WSL2 运行时布局设计
- 任务清单：[tasks.md](tasks.md) — 分阶段可执行任务清单与逐项追踪状态
- 补充文档：
  - [docs/README.md](docs/README.md) — 补充文档与阶段验收记录导航
