# Spec 014：跨平台移动端客户端（Flutter + Rust Core，iOS 26 液态玻璃风格）

状态：第 2 版（2026-12-25）。已按当前 Rust 服务端接口与原版 Android / iOS 复核，完成两轮独立复核；主要界面原型待用户定稿。

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程第六波（`FP-096`）的移动端施工级规格，采用 **Flutter（Impeller 120fps 渲染引擎）+ Rust Core（`crates/botseat-mobile-ffi`，经 `flutter_rust_bridge` v2 桥接，轻量扩展预留 C-ABI / `UniFFI` 契约）** 重新构建一套代码覆盖 **iOS 与 Android** 的跨平台移动端客户端：

1. **功能实现 100% 对齐现有移动端全量能力与存量平滑升级**：完整覆盖全部 **29 个顶层主路由**（含独立的 `/sidebar` 与 `/message-search`）与 Outcome 工作台 6 个内部子路由，锁定 Android 延续 `com.botseat.android` 包名、既有签名证书与 ECDSA P-256 更新公钥信任链（含旧版 `DraftStore`/`OutboxStore` 首次启动可重入迁移），锁定 iOS 延续 `dev.botseat.mobile` 包身份、构建号递增（原版 67，新版 ≥ 68，最低 iOS 18.0）、钥匙串与 `DiskStore` 草稿/发件箱迁移与**首期保留 Notification Service Extension（通知服务扩展）**（Siri / App Intents / Spotlight 显式列入 Out of Scope 二期演进）；完整覆盖个人/企业双空间三步引导登录、多空间快捷切换、聊天与多 Bot 群聊、全功能目标管理工作台（`Spec 019` 导航与智能收集，含企业委派与模板逐操作协作）、例行任务与 CalDAV/iCal、Bot 详情/记忆/资料库/模板市场、全功能插件中心、单聊与群聊实时语音（原生音频 ↔ Rust 环形缓冲区直连 + 静态 `libopus`）、云电脑 VNC、移动网络出口、APNs/FCM 推送、系统分享入口、服务端更新与通道切换、9 级触觉反馈与中英文实时 i18n。
2. **双端视觉统一采用 120fps iOS 26 液态玻璃（Liquid Glass）风格**：基于 Flutter Impeller（iOS Metal / Android Vulkan）构建标准递增边界圆角 SDF 折射 Fragment Shader 与 `BackdropFilter` 四层玻璃材质体系、悬浮胶囊导航栏、滚动边缘羽化、物理弹性 Sheet、对称左右滑空间抽屉、明暗双模式（Obsidian / Ceramic）与 4 强调色自适应、系统与手动双控的无障碍降级开关以及精细触觉联动。
3. **Rust Core 单一核心复用**：在 Cargo Workspace 内新增 `crates/botseat-mobile-ffi`，直接复用 `crates/botseat-core` 领域模型、协议 DTO、状态机与空间守卫，集中封装 HTTP/SSE/长轮询增量同步、离线耐用发件箱、按全端统一分区键（含 `spaceKind + origin + enterprise + user`）隔离的本地加密存储、统一静态链接 `libopus` + 原生无锁环形缓冲区直连的 `botseat-voice.v1` 实时语音引擎、ECDSA P-256 签名更新校验、字节级 SHA-256 截断置版本位设备 ID 派生以及 `botseat-browser-network.v1` 移动网络出口多路复用引擎，彻底消除双端协议分叉与独立 C++ JNI/Swift 重复实现。
4. **严格遵守企业双仓边界**：个人空间连接独立自托管 BotSeat Server，地址页勾选“连接到企业”后接入 BotSeat Hub；企业空间彻底隐藏全部 AI 模型、生图配置、企业托管语音模型/服务商配置及受限网页提供者写入口，禁止自定义模型，仅向员工展示本人在当前企业的只读 Token 用量（异常/更新中严格显示“未知”，绝不显示为 `0`），Hub 断连时 Fail-Closed 暂停任务且绝不回退个人服务器。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 11 项功能需求（新增需求 10 服务端兼容端点、需求 11 界面原型先行）与 3 项非功能需求；开头「修订记录」列出第 2 版修订 R1–R10
- 设计文档：[design.md](design.md) — Rust Core ↔ Flutter 桥接架构、存量迁移真实数据来源（§2.3.6）、控屏兼容端点（§2.3.7）、**原版 iOS 单色调 + 液态玻璃视觉体系**（§3.2）、29 顶层路由信息架构（§3.4）、界面原型与镜像开发规范（§3.5）、状态机、错误处理与测试映射
- 任务清单：[tasks.md](tasks.md) — 6 个阶段 26 个任务（阶段 0 计划复核与原型定稿；阶段 1 控屏端点 + Rust Core + 迁移 + 事件流，真机检查点）
- 补充文档：
  - [docs/20261225-主要界面原型说明.md](docs/20261225-主要界面原型说明.md) — 11 个主要界面高保真原型（`docs/mockups/`）逐屏说明、功能来源、依赖接口与定稿记录
  - [docs/20261225-计划复核记录.md](docs/20261225-计划复核记录.md) — 第 2 版独立复核意见与处置
  - [docs/screen-and-ffi-contract.md](docs/screen-and-ffi-contract.md) — 29 顶层路由对齐清单、FFI 接口、设备 ID 固定测试向量、Shader 参数与**按 Rust 服务端实际路由核对的端点清单及缺口登记**（§4）
  - [docs/README.md](docs/README.md) — 补充文档目录说明

## `FP-096` 细分功能覆盖速查表

| 细分能力编号 | 移动端能力域 | 对应需求 | 对应设计章节 | 对应任务 |
| --- | --- | --- | --- | --- |
| `FP-096.0` | 计划复核、11 个主要界面原型定稿、原版移动端依赖的服务端缺口端点 | 需求 10、需求 11 | §2.3.7、§3.5、`docs/screen-and-ffi-contract.md` §4 | 0.1、0.2、1.1（其余缺口在 1.5、3.3、3.5、4.1 处置） |
| `FP-096.1` | Flutter + Rust Core（`crates/botseat-mobile-ffi`）跨平台骨架、全端统一分区加密存储、存量升级迁移与增量同步 | 需求 1 | §2.1、§2.2、§2.3.1、§2.3.2、§2.3.6、§3.3、§4.1 | 1.2 ～ 1.6 |
| `FP-096.2` | Flutter Impeller 120fps iOS 26 液态玻璃视觉、标准 SDF Shader、悬浮胶囊、弹性 Sheet、明暗自适应、降级开关与 9 级触觉 | 需求 2、需求 9 | §3.2（§3.2.1 ～ §3.2.7） | 2.1 ～ 2.4 |
| `FP-096.3` | 个人/企业双入口登录、多空间分区隔离、企业逐入口隐藏模型/生图/语音/网页写配置、只读 Token 用量与深链企业邀请 | 需求 3 | §2.3.5、§3.4、§4.1、§4.2.4、§6.1 | 1.3、3.1、5.3 |
| `FP-096.4` | 会话目录、独立全局消息搜索、独立侧边栏管理、多 Bot 群聊、活动面板、离线发件箱、相机/语音备忘录与全格式富媒体卡片 | 需求 4 | §2.3.2、§3.4、§4.2.1、§6.2 | 1.5、3.2、3.3 |
| `FP-096.5` | 全功能目标管理工作台（总览/全部记录/待我处理/智能收集/资料库/日历/规划/合同/验收/返工/决策/人工动作/企业委派与模板逐操作协作）、例行任务与 Bot 记忆/资料库/市场 | 需求 5 | §3.4、`docs/screen-and-ffi-contract.md` §1 | 3.4、3.5 |
| `FP-096.6` | 全功能插件中心（目录/详情/多账号 OAuth 与扫码连接/工作区/私有技能/草稿/自定义 MCP） | 需求 6 | §3.4、`docs/screen-and-ffi-contract.md` §1、§4 | 4.1 |
| `FP-096.7` | 单聊与群聊实时语音（原生音频 ↔ Rust 环形缓冲直连 + 静态 Opus 全双工、VAD/PTT、声纹悬浮胶囊）与云电脑 VNC 一次性票据只读/接管视图 | 需求 7 | §2.3.3、§3.3、§4.2.2、§6.5 | 4.2、4.3 |
| `FP-096.8` | 移动网络出口提供者（字节级 SHA-256 截断置版本位 `machineId`、公共 TCP 策略、Android 前台服务 / iOS 前台共享）、APNs（含 Notification Service Extension）/FCM 推送与精简流式系统分享入口 | 需求 8 | §2.3.4、§3.3.3、§4.2.3、§6.4 | 5.1、5.2 |
| `FP-096.9` | 设置中心、服务端更新与通道切换控制、Android `com.botseat.android` 信任链 ECDSA 签名清单侧载更新、iOS `dev.botseat.mobile`（build ≥ 68）版本检查与中英文双语 i18n | 需求 9 | §3.2.7、§3.3、§6.4 | 2.3、5.3、5.4 |

## 关键架构决策基线

1. **唯一业务与协议内核在 Rust（`crates/botseat-mobile-ffi`）**：直接复用 `crates/botseat-core`，不手写第二套 Dart/Kotlin/Swift 领域状态机、Opus JNI 绑定或网络出口协议栈；Flutter 层仅负责 120fps 渲染、手势交互、路由与薄平台硬件插件调用。
2. **双端统一 iOS 26 液态玻璃（Liquid Glass）**：iOS 与 Android 均运行于 Flutter Impeller（Metal / Vulkan）管线，通过自定义 GLSL Fragment Shader + 受控 `BackdropFilter` 实现一致的镜面折射、圆角边缘高光与流体弹性胶囊体验，并受 GPU 同屏活跃玻璃预算（≤ 3 层实时折射）和系统/手动降级开关约束。
3. **不新增服务端冗余表或私有协议**：完全复用 `Spec 002` 锁定的 PG17 物理表（`push_devices`、`host_machines`、`host_machine_grants`、`voice_sessions`、`outcomes`、`outcome_decisions`、`model_usage_records` 等）及 `Spec 004` ～ `Spec 011` 定义的标准 `/api/v0/*` REST/SSE/WS 协议。
4. **安全与平台边界诚实透明**：凭据与机器密钥严格落 iOS Keychain / Android Keystore；移动网络出口仅开放公共单播 TCP，Android 采用显式前台服务（常驻可停止通知），iOS 明确限定前台活跃共享（退后台即停用，不宣称未审核的后台隧道）。
