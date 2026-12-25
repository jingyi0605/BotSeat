# Spec 007.1 - 后台 Shell 等待与完成唤醒

本目录沉淀 BotSeat（`botseat-rs`）`FP-049` 后台长运行 Shell（PTY）等待工具 `AwaitShell` 与静默完成唤醒（Quiet Revival）全链路补齐规格。

## 文档索引

- [requirements.md](requirements.md)：业务背景、范围边界、5 组可验证需求与非功能要求
- [design.md](design.md)：三级静态工具注入设计、`PtyShellManager` 持久化回执与去重状态机、推送+轮询双通道唤醒、远程/专属电脑驱动适配与停止围栏设计
- [tasks.md](tasks.md)：分阶段可追踪任务清单与验证方式
- [docs/README.md](docs/README.md)：验收记录与独立复核记录索引

## 关联规范与参考实现

- [机器人提示词与工具注入架构及新增工具开发规范](../../docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md)
- [Spec 007 - 虚拟电脑与控屏治理](../007-虚拟电脑与控屏治理/README.md)
- [Feature Parity Matrix (`FP-049`)](../001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md)
- 上游参考实现（`OutcomeGo`）：`packages/shell-jobs/src/index.ts`、`apps/computer/src/native-tool-executor.ts`、`packages/messaging/src/quiet-revival.ts`、`apps/worker/src/worker.ts`、`packages/messaging/src/worker-prompts.ts`
