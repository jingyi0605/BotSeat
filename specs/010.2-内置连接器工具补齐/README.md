# Spec 010.2：内置连接器工具补齐

## 概述

本 Spec 对齐原版 `OutcomeGo`（HEAD `0f9a819b8`），彻底消除 `botseat-rs` 中内置连接器清单（`crates/botseat-plugins/src/connectors/catalog.rs`）与真实分发器（`crates/botseat-plugins/src/connectors/dispatcher.rs`）之间的断层，确保**清单声明的每一个工具均具备真实、完整、与原版一致的参数 Schema 和协议实现**，同时打通事件驱动连接器（Home Assistant、CodexHost `_host_events_poll`）唤醒 Bot 与触发 Routine 的完整后台链路，并封堵已延期特性（`FP-093` iMessage 与 `FP-094` 通讯录）的无路由契约入口。

## 文档索引

- [requirements.md](requirements.md)：需求与验收标准（需求 1–7）
- [design.md](design.md)：架构设计、模块拆分、协议映射与测试策略（§1–§8）
- [tasks.md](tasks.md)：分阶段任务清单、状态追踪与验证方式
- [docs/README.md](docs/README.md)：验收记录与对账补充文档索引

## 关联规范与矩阵

- [机器人提示词与工具注入架构及新增工具开发规范](../../docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md)
- [全量功能对账总表（FP-074）](../001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md)
- [Spec 010：插件扩展、MCP 与外部消息](../010-插件扩展MCP与外部消息/README.md)
