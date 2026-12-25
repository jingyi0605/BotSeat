# Spec 010.5 - WhatsApp 个人账号与常驻连接器运行时

状态：In Progress

## 概述

本 Spec 为 `botseat-rs` 补齐两项核心能力：

1. **可复用的常驻连接器运行时（Persistent Connector Runtime）**：在 `botseat-worker` / `botseat-daemon`（保持轻量 `alpine:3.21`，零 `botseat-computer` 云电脑依赖）中提供按连接监督的长生命周期 `stdio` MCP 进程管理、崩溃自动重启、跨重启/升级保留的账号私有状态目录（`/data/plugin-state`），以及游标持久化与去重长轮询（`events.longPoll`）事件唤醒链路。
2. **个人 WhatsApp 账号原生连接器（`whatsapp` `v1.0.13`）**：封装上游 `openclaw/wacli v0.26.0`（按 `linux-x64` / `linux-arm64` 双重 SHA-256 锁定并附带完整许可声明），支持桌面端二维码扫码配对、后台历史同步、与原版一致的全量 18 个 Bot 工具（另含大结果分页 `read_result` 与 6 个宿主专属工具）、不发送已读回执的读取行为、不确定发送绝不自动重试，以及按联系人、按聊天/群组或按单账号全量的新消息唤醒例程。

## 文档索引

- [requirements.md](requirements.md)：需求规格与验收标准
- [design.md](design.md)：架构设计、运行位置裁决、Portable Archive 与企业离职交接状态治理方案、接口与数据契约
- [tasks.md](tasks.md)：分阶段实现与验收任务清单
- [docs/README.md](docs/README.md)：验收记录与补充说明索引

## 关联映射

- 总功能对账矩阵：`specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`（修订 `FP-075`，新增 `FP-101`）
- 关联规范：
  - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
- 复用既有能力：
  - 设备扫码配对状态机与桌面 `DeviceLinkBlock.tsx`
  - 例程事件触发器（`FP-036` / `FP-072`）
  - 外部草稿规则（`FP-073`）与企业插件策略（`FP-082`）
  - `events.longPoll` 清单校验（`manifest.rs`）
