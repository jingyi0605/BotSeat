# Spec 013.1：桌面端宿主机桥接接入与本机控屏原生闭环

状态：In Progress

## 概述

本 Spec 是 [Spec 013：本机屏幕控制与宿主机桥接](../013-本机屏幕控制与宿主机桥接/README.md) 的子规格，专门承接 Spec 013 中因并行开发边界挂起/待收口的 **任务 `4.3`（桌面原生本机控屏平台、防截屏控屏边框与倒计时确认浮层）** 与 **任务 `5.4`（全量对账与真机端到端验收）**，并打通 Tauri v2 桌面端（`apps/desktop`）到后端（`botseat-server` / `botseat-worker`）的真实宿主机运行时闭环，使机器人在真实对话中能够端到端调用全部宿主机能力。

### 解决的核心问题

此前 `crates/botseat-host-bridge` 已经实现 `HostBridgeWorker`、硬件指纹身份、纯出站长轮询、宿主机 Shell 作业、256 MiB 双向文件互传、Chrome Cookie 本地解密、浏览器网络出口引擎与屏幕控制状态机，但：

1. `apps/desktop/src-tauri/Cargo.toml` 尚未引入 `botseat-core` / `botseat-host-bridge` 路径依赖，桌面端从未真正启动 `HostBridgeWorker` 与 `BrowserNetworkProviderEngine`；
2. 桌面设置页中“共享此电脑的网络连接”（`BrowserNetworkSection.tsx`）与“手动连接电脑桥接地址”（`ServerSection.tsx`）仍为未实现占位；
3. `HostBridgeWorker` 尚未挂载 `/v1/screen/*`（`voice-session`/`sync-frame`/`ax-list`）路由消费，且 `apps/desktop/src-tauri` 尚未实现 macOS 与 Windows 原生 `HostScreenPlatform`、防截屏控屏边框与倒计时确认窗口；
4. 真实机器人对话链路（`botseat-core` 契约 + `botseat-worker` 三级工具目录 + `botseat-server` `internal_tools`）仅挂载了基础版 `ListMachines`，尚未端到端打通宿主机 `Shell`/`AwaitShell`、`CopyToBox`/`CopyFromBox`、`RequestCookieOriginApproval`（含审批门禁）与 `HostScreen`（仅个人空间、保留像素尺寸的多模态回图）。

### 对齐与边界

- **对齐 `Spec 013` 任务**：直接承接并推进 `Spec 013` 任务 `4.3` 与 `5.4`，并同步更新 [Spec 001 全量功能对账总表](../001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md) 中的 `FP-090`、`FP-091`、`FP-092`、`FP-095`、`FP-098`。
- **对齐原版参考行为**：对齐 `OutcomeGo`（`HEAD 0f9a819b8`）的 `apps/desktop/src/main/host/*`、`browser-network.ts`、`screen-control-overlay.html`、`screen-control-confirm.html`、`native/screen-input.swift` 与 `native/windows-*`。
- **架构红线**：
  - `botseat-core` 保持零平台 API、零 IO、零异步、零数据库；
  - `apps/desktop/src-tauri` 保持独立 `Cargo.lock`，通过相对路径依赖引入 `botseat-core` 与 `botseat-host-bridge`；
  - 机器人工具契约与提示词严格遵守 [机器人提示词与工具注入架构及新增工具开发规范](../../docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md)（新工具统一归入 Tier 3，严禁改写同 Epoch 顶层 `tools`，严禁空路由）。
- **明确 Out of Scope**：`FP-093`（macOS iMessage 白名单收发桥接）与 `FP-094`（macOS 通讯录本地读取桥接）继续保持 `DEFER`，本 Spec 绝不实现。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 7 项核心功能需求（宿主机注册与轮询、宿主机 Shell 与 256 MiB 互传、Chrome Cookie 审批提取、浏览器网络共享、手动桥接地址、macOS/Windows 本机控屏与防截屏浮层/确认窗/急停、授权吊销即时中止）与非功能需求
- 设计文档：[design.md](design.md) — Tauri 宿主桥接生命周期、双平台原生 `HostScreenPlatform` 架构、防截屏浮层/倒计时确认窗设计、手动桥接协议、机器人真实对话工具路由与验证映射
- 任务清单：[tasks.md](tasks.md) — 分阶段可执行任务清单、阻塞标注规则（Windows 真机实测透明化）与验收门禁
- 补充文档：[docs/README.md](docs/README.md) — 实机验收记录索引（含 [docs/20261225-实机端到端验收记录.md](docs/20261225-实机端到端验收记录.md)）
