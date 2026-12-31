# Spec 024 - 项目空间主机器人跨实例群聊协作（实例侧）

状态：In Progress

## 一句话说明

本 Spec 是 BotSeat Hub **Spec 014（项目空间主机器人跨实例群聊协作）** 在开源主仓库 `botseat-rs` 中的配套规格，负责公开通信契约（`botseat-hub-protocol`）、员工实例侧项目群桥接与主机器人工具（`botseat-server` / `botseat-worker` / `botseat-core`）以及桌面端项目群和统一对外协作入口（`apps/desktop`）。

## 关联主规格

- Hub 主规格：`botseat-hub` 仓库 `Spec 014 - 项目空间主机器人跨实例群聊协作`
- 双仓协作规范：[BotSeat 与 Hub 双仓协作规范](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)

## 文档

- [需求文档](requirements.md)
- [设计文档](design.md)
- [任务清单](tasks.md)
- [补充文档](docs/README.md)

## 涉及范围

- **阶段 1（公共协议契约）**：`crates/botseat-hub-protocol` 新增项目席位、项目摘要、项目群消息、结构化 `@`、派单/交付/验收请求、项目路径、项目请求头、项目错误码与四类 `project.*` 协作事件（对应 Hub Spec 014 任务 2.1）。
- **阶段 2（实例侧与桌面端）**：`ProjectChatBridge`、主机器人 Tier 3 项目群工具与静态引导、项目上下文/用量头与主机器人变更上报、桌面端机器人列表项目群与统一管理入口及 `ProjectPicker`（对应 Hub Spec 014 任务 4.1 ～ 4.6）。
- **双仓边界**：严格保持 MIT 公共契约独立性，不引入 Hub 私有源码、内部表结构或本地路径依赖。
