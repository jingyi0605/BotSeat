# Spec 001：BotSeat Rust 轻量化重写总体规划

状态：Ready for Review

## 概述

本 Spec 是 BotSeat 向 Rust 技术栈进行全面轻量化重写的顶层总体规划，用于统一全仓库的工程架构、核心领域边界、对外协议契约、PostgreSQL 17 数据模型、桌面端（含 macOS 26 原生液态玻璃）与 Flutter 跨平台移动端演进方案，以及分阶段黑盒验收标准。各领域详细施工规格由下方 `Spec 002` ～ `Spec 014` 承接。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 9 项核心功能需求、3 项非功能需求与量化成功指标
- 设计文档：[design.md](design.md) — 双容器架构、8 大 Crate Workspace 拓扑、macOS 26 原生液态玻璃方案、PG17 8 大数据域、错误处理、正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 覆盖 M1 → M6 共 6 个阶段的可追踪任务与阶段检查点（人话版）
- 补充文档：
  - [docs/feature-parity-matrix.md](docs/feature-parity-matrix.md) — **全量功能对账总表（`FP-001` ～ `FP-100`，零遗漏总账本）**
  - [docs/hub-compatibility-and-evolution.md](docs/hub-compatibility-and-evolution.md) — **原 OutcomeGo Hub 双向兼容策略与 H1–H3 后续改造方案**
  - [docs/api.md](docs/api.md) — 完整 HTTP REST / SSE / WebSocket / 屏幕接管 / CLI 外部接口契约
  - [docs/README.md](docs/README.md) — 补充文档目录说明

## 多阶段子 Spec 规划地图（`Spec 002` ～ `Spec 014`）

为确保全量能力零遗漏，遵循 **「总表锁定边界 → 领域施工级子 Spec → 联合复核整改 → 黑盒对拍验收」** 四步闭环：

| 波次 | 子 Spec 编号 | 子 Spec 主题 | 对账条目范围 | 状态 |
| --- | --- | --- | --- | --- |
| 第一波 | [`Spec 002`](../002-核心领域模型与PG17数据库基座/README.md) | 核心领域模型、PG17 精简库与数据迁移（83 表单一事实源） | `FP-001` ～ `FP-006` | `Ready for Review` |
| 第一波 | [`Spec 003`](../003-单静态二进制CLI与双容器编排/README.md) | 单静态二进制 CLI 与双容器编排 | `FP-007` ～ `FP-016` | `Ready for Review` |
| 第二波 | [`Spec 004`](../004-worker合并主进程与事件流/README.md) | `worker` 合并主进程、鉴权、事件流与活动面板 | `FP-017` ～ `FP-025` | `Ready for Review` |
| 第二波 | [`Spec 005`](../005-Bot身份记忆群聊与日程/README.md) | Bot 身份记忆、群聊接力、统筹群与日程 | `FP-026` ～ `FP-037` | `Ready for Review` |
| 第二波 | [`Spec 006`](../006-Outcome交付验收与资料空间/README.md) | Outcome 交付验收闭环、决策收件箱与资料空间 | `FP-038` ～ `FP-045` | `Ready for Review` |
| 第三波 | [`Spec 007`](../007-虚拟电脑与控屏治理/README.md) | 虚拟电脑、`botseat-box-init`、控屏与多云电脑 | `FP-046` ～ `FP-059` | `Ready for Review` |
| 第三波 | [`Spec 008`](../008-LLM多服务商生图与网页工具/README.md) | LLM 多服务商网关、生图、网页工具与用量统计 | `FP-060` ～ `FP-066` | `Ready for Review` |
| 第三波 | [`Spec 009`](../009-实时语音与级联流式控屏/README.md) | 实时语音对话、本地语音与级联流式控屏 | `FP-067` ～ `FP-070` | `Ready for Review` |
| 第四波 | [`Spec 010`](../010-插件扩展MCP与外部消息/README.md) | 插件扩展体系、MCP、外发通知与外部消息 | `FP-071` ～ `FP-076`、`FP-099` | `Ready for Review` |
| 第四波 | [`Spec 011`](../011-企业空间接入与原Hub兼容/README.md) | 企业空间接入、跨员工委派、离职交接与原 Hub 兼容 | `FP-077` ～ `FP-082`、`FP-097` | `Ready for Review` |
| 第五波 | [`Spec 012`](../012-Tauri桌面端液态玻璃与托管Web/README.md) | Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web | `FP-083` ～ `FP-089`、`FP-100` | `Ready for Review` |
| 第五波 | [`Spec 013`](../013-本机屏幕控制与宿主机桥接/README.md) | 本机屏幕控制与宿主机桥接 | `FP-090` ～ `FP-095`、`FP-098` | `Ready for Review` |
| 第六波 | [`Spec 014`](../014-Flutter跨平台移动端液态玻璃/README.md) | 跨平台移动端客户端（Flutter + Rust Core，iOS 液态玻璃风格） | `FP-096` | `Ready for Review` |

## 关键架构决策基线

1. **极简双容器部署拓扑（默认 2 容器 + 按需可选扩展）**：
   - **默认核心容器严格 2 个**：**`worker`**（合并原 `server`、`worker`、`migrate`、`asset-store-init` 为单 Rust 进程 `--role=all`，个人模式内嵌 PG17 挂新卷 `botseat_worker_pg`，企业模式零启动内嵌 PG17）+ **`computer`**（Compose 写入 `mem_limit`/`memswap_limit` 封顶，容器内 Rust PID 1 `botseat-box-init` 验证根上限并管理 `supervisor`/`desktops` 子组，彻底消除 `computer-memory-init` sidecar 与 `*-init` 容器）。
   - **显式按需可选服务**：公网自动 HTTPS（`caddy`）与个人离线语音（`voice-local`）仅在用户主动开启对应配置/profile 时附加运行。
2. **后端与运行时**：统一采用纯 Rust Cargo Workspace（8 个核心 Crate + 单进程入口与容器自举二进制），全面替代原 Node/Bun 后端、Worker、CLI 与虚拟电脑运行时。
3. **数据层演进**：面向 PostgreSQL 17 采用 `sqlx` 原生内置迁移，由 [Spec 002 物理表字典](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 统一维护 **83 张独立物理表**（精确 1:1 承接原 119 个模型语义与约束，绝不牺牲唯一性强压表数），并提供 `Portable Archive v1`（分层覆盖数据库 + 附件资产 + `/workspace` + 随迁卷清单与密钥重加密）与旧 `scrypt` 密码无感升级。
4. **桌面端与 Web 端**：采用 **Tauri v2（100% Rust 原生宿主 + 全新极简轻量前端）**，替代重型 Electron 桌面端；在 macOS 26 通过 Rust + `objc2-app-kit` 挂载真实系统原生 `NSGlassEffectView` 实现液态玻璃视觉（macOS 14/15 自动平滑降级 `NSVisualEffectView`），在 Windows 适配 Mica/Acrylic，并同步产出由 `worker` 容器托管的桌面/移动 Web 端。
5. **跨平台移动端演进（`Spec 014`）**：采用 **Flutter + Rust Core（`flutter_rust_bridge` / `UniFFI`）** 重新开发统一的跨平台 iOS 与 Android 客户端，功能完整对标现有 Android 客户端，双端视觉统一采用 120fps iOS 26 液态玻璃（Liquid Glass）风格。
6. **双仓协作与原 Hub 向前兼容**：严格遵守 [20261215-BotSeat与Hub双仓协作规范.md](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)，在 Rust `worker` 中内置对原 OutcomeGo Hub 的双前缀环境变量/请求头、Ed25519 验签与 Shadow Session 兼容层，支持新旧员工实例共存并按 H1→H3 渐进改造 Hub（详见 [docs/hub-compatibility-and-evolution.md](docs/hub-compatibility-and-evolution.md)）。
