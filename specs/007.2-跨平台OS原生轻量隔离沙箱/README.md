# Spec 007.2 - 跨平台 OS 原生轻量隔离沙箱与本地原生无容器安装

本目录沉淀 BotSeat（`botseat-rs`）**跨平台纯 Rust OS 原生轻量隔离沙箱（`os-sandbox`）**与**macOS / Windows 本地原生无容器安装（`EngineKind::Native`）**规格。

核心产品目标：
1. **无论 macOS 还是 Windows，只要在客户端选择「安装服务到本地 + 不使用云电脑」，默认直接使用原生安装（原生 `botseat-daemon` + 原生/外部 PG17 + `os-sandbox`），不默认启用 Docker / Lima / WSL2 容器引擎**；
2. 仅当用户显式启用「本地虚拟电脑（Docker 容器）」或指定容器引擎时，才启动容器链路；
3. 保持与云电脑（`docker` / 无影 / E2B / Daytona / Boat）的能力分层与多机共存，支持按需添加云电脑平滑升级，且严守企业空间高隔离防降级红线。

## 文档索引

- [requirements.md](requirements.md)：业务背景、范围边界、7 组可验证功能需求与 3 组非功能需求
- [design.md](design.md)：`botseat-core` 零 IO 契约、`crates/botseat-os-sandbox` 三平台原生隔离与纯 Rust HTTP/SOCKS5 代理、`OsSandboxDriver` 能力声明与工具裁剪、`botseat-cli` `EngineKind::Native` 原生安装/生命周期引擎、桌面端 `LocalDeployWizard` 与 `HostShellJobManager` 集成设计
- [tasks.md](tasks.md)：分阶段可追踪任务清单、明确边界与验证方式
- [docs/README.md](docs/README.md)：验收记录、跨平台实测证据与独立 Agent 复核记录索引

## 关联规范与上游参考

- [Spec 007 - 虚拟电脑与控屏治理](../007-虚拟电脑与控屏治理/README.md)（`SandboxExecutionDriver`、`ExecutionEnvironmentRouter` 与 `AgentHomeStore`）
- [Spec 007.1 - 后台 Shell 等待与完成唤醒](../007.1-后台Shell等待与完成唤醒/README.md)（`AwaitShell` 与静默完成唤醒）
- [Spec 003 - 单静态二进制 CLI 与双容器编排](../003-单静态二进制CLI与双容器编排/README.md)（`botseat bootstrap` / `start` / `stop` / `status` / `doctor` / 托管资产验签下载）
- [Spec 012 - Tauri 桌面端液态玻璃与托管 Web](../012-Tauri桌面端液态玻璃与托管Web/README.md)（`LocalDeployWizard` 与 `local_deploy`）
- [Spec 013 - 本机屏幕控制与宿主机桥接](../013-本机屏幕控制与宿主机桥接/README.md)（`FP-098` 宿主机 Shell 执行器 `HostShellJobManager`）
- [机器人提示词与工具注入架构及新增工具开发规范](../../docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md)
- 行业参考（仅借鉴架构思想，本项目全部纯 Rust 原生实现、零 Node.js 依赖）：`anthropics/sandbox-runtime`（OS 原生无容器隔离 + 本地代理域名白名单模型）、Windows `CreateRestrictedToken(WRITE_RESTRICTED)` + Job Object 沙箱实践
