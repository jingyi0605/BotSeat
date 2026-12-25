# 需求文档 - 跨平台移动端客户端（Flutter + Rust Core，iOS 26 液态玻璃风格）

状态：第 2 版（2026-12-25）。已按当前 Rust 服务端接口与原版 Android / iOS 实现复核，完成两轮独立复核，待界面原型定稿。参见[设计](design.md)、[任务](tasks.md)与[主要界面原型说明](docs/20261225-主要界面原型说明.md)。

## 修订记录（第 2 版）

| 编号 | 问题（第 1 版） | 修订后 | 依据 |
| --- | --- | --- | --- |
| R1 | 端点全部写作 `/api/v0/*`，未核对 Rust 服务端实际路由 | 客户端继续发送原版使用的 `/api/v0/*`；Rust 服务端经 `ApiV0NormalizeLayer` 统一映射到 `/api/*`。端点清单按实际路由重写并标注缺口 | `crates/botseat-server/src/router.rs`、`docs/screen-and-ffi-contract.md` §4 |
| R2 | 未识别 Rust 服务端缺失的原版移动端依赖端点 | 新增需求 10：补齐 `/api/bots/{id}/screen`（状态）、`/screen/frame`、`/screen/stream`、`/screen/actions`、`/screen/pause`，并逐项处置复制机器人、附件转发/保存、插件机器人授权/启用、演示图片与会话校验缺口 | 原版 `apps/server/src/routes/bot.ts`、`AppViewModel.kt`、`API.swift` |
| R3 | iOS 最低版本写作 16+，扩展包标识未锁定 | iOS 最低 `18.0`（与原版 `IPHONEOS_DEPLOYMENT_TARGET` 一致）；扩展沿用 `dev.botseat.mobile.notifications` 与 `dev.botseat.mobile.share`；新版构建号 `≥ 68`（原版 `release.json` 为 `67`） | 原版 `BotSeatNative.xcodeproj`、`apps/ios/release.json` |
| R4 | 存量迁移只写了概念，未指明旧数据真实位置；iOS 只迁钥匙串，漏了草稿与发件箱 | Android 指明 `EncryptedSharedPreferences` 文件 `conversation-drafts` / `mobile-outbox` 的键格式；iOS 增加 `DiskStore` JSON（`drafts` / `outbox`）与钥匙串服务 `dev.botseat.mobile.swift.session`、`dev.botseat.mobile.swift.network-provider` | 原版 `DraftStore.kt`、`OutboxStore.kt`、`Persistence.swift`、`SecureSession.swift` |
| R5 | Outcome 工作台包含“探索想法”，但 Rust 服务端无 `/explore` 路由，原版移动端也未调用 | 删除探索想法；目标管理按 `Spec 019` 改为“总览 / 全部记录 / 待我处理 / 日历”与智能收集快速输入、待办延期 | `Spec 019` 需求 2、3 |
| R6 | 未覆盖第 1 版之后服务端新增能力 | 对话内图表与 HTML 富内容（`Spec 016`）、流式平滑渲染（`Spec 016.1`）、网盘文件来源（`Spec 017`）、机器人生成附件与桌面文档作业卡片（`Spec 018`）、附件预览（`Spec 018.1`）、首次配置 AI 服务引导（`Spec 015`）、记忆整理与梦境复盘（`Spec 005.2`）纳入移动端承接范围 | `specs/015` ～ `specs/019` |
| R7 | 视觉令牌为自拟配色，与原版 iOS 单色调设计不一致 | 视觉基准改为原版 iOS `NativePalette` 单色调 + 定稿原型；新增需求 11“界面原型先行与镜像开发” | 原版 `NativeDesign.swift`、用户 2026-12-25 要求 |
| R8 | 任务总数在 README 写作 24，实际为 23；阶段 1 未包含服务端缺口与真机验收 | 新增阶段 0（计划复核与原型定稿）；阶段 1 增加服务端控屏端点任务，检查点改为真机验收 | `tasks.md` |
| R9 | 第 2 版独立复核第 1 轮：控屏状态原样透传会泄露内部字段、动作租约字段层级不对；iOS 迁移漏附件与恢复字段；Android 漏旧分区身份来源；缺口清单漏插件模式/账号授权且方法写错；阶段 1 真机检查点缺业务入口；新增 Spec 的具体用户操作未进验收 | 控屏改为显式状态 DTO 与租约字段转换；iOS 连同 `.attachments/` 与 `deliveryUnconfirmed`/`uploadedFileIDs` 一起迁移；Android 读取 `mobile-sessions` 并兼容旧键；补齐并更正缺口清单；1.5 增加真机联调页与一次性联调服务端；各阶段任务补齐 Spec 015～019、005.2 的具体操作 | `docs/20261225-计划复核记录.md` |
| R10 | 第 2 版独立复核第 2 轮：`computer` 连续帧实际只给一帧；原版 takeover/clipboard/无凭据动作不兼容；Android 旧键可能串入企业分区；iOS 重新注册条件写错；端点清单仍有遗漏；企业用量原型超出本人范围 | 服务端循环拼接连续帧；takeover 合并状态、clipboard 字段兼容、动作租约规则；旧键只归个人空间；ID 沿用但凭据失效可用同 ID 重注册；补齐端点清单；删除“企业配额” | `docs/20261225-计划复核记录.md` |

## 简介

在 BotSeat Rust 轻量化重写体系中，服务端、Worker、CLI、虚拟电脑与桌面端均已完成向 Rust 与原生液态玻璃体验的收敛。原移动端存在 Android（Jetpack Compose + KMP）与 iOS（独立 SwiftUI）两套 UI、独立 C++ JNI Opus 封装及多处状态同步实现分叉的问题，维护成本高且双端视觉体验割裂。

本 Spec 对应 `Spec 001` 全量功能对账总表中的 **`FP-096`**，旨在基于 **Flutter + Rust Core（`crates/botseat-mobile-ffi`）** 打造全新的统一跨平台移动端客户端（iOS 与 Android）：

- **功能完整零遗漏与存量平滑衔接**：以现有移动端全部 **29 个顶层主路由**、Outcome 工作台 6 个子路由及全部底层平台能力为完整功能基准，锁定 Android 延续 `com.botseat.android` 包名/签名证书/ECDSA 更新公钥信任链与旧 `DraftStore`/`OutboxStore` 可重入迁移，锁定 iOS 延续 `dev.botseat.mobile` 包身份、递增构建号（≥ 68）、钥匙串迁移及首期保留 Notification Service Extension，确保老用户覆盖升级无任何工作流或草稿丢失；
- **视觉双端高度统一**：以 **iOS 26 液态玻璃（Liquid Glass）** 为双端统一美学标杆，借助 Flutter Impeller 120fps 渲染引擎与自定义折射着色器，在 iOS 与 Android 上呈现一致的通透折射质感、悬浮胶囊交互、弹性物理动效与精细触觉；
- **协议与领域单一事实源**：移动端核心业务逻辑直接链接主仓 `crates/botseat-core`，并由 `crates/botseat-mobile-ffi` 统一承载网络同步、离线发件箱、Opus 编解码、签名更新校验与移动网络出口协议，大幅降低双端回归成本。

本能力服务于所有使用 iPhone、iPad 与 Android 手机的个人自托管用户及企业空间员工。

**开发流程约束**：先由界面原型定稿（需求 11），再按定稿原型镜像开发；原版功能以 `OutcomeGo` 仓库 `apps/android`（功能完成度基准）与 `apps/ios`（视觉基准）为准，接口以本仓库 Rust 服务端实际路由为准。

## 术语表

- **System**：全新的 BotSeat 跨平台移动端系统，由 Flutter 表现层（`apps/mobile`）、平台原生桥接层（iOS Swift / Android Kotlin）与 Rust 共享核心（`crates/botseat-mobile-ffi` + `crates/botseat-core`）共同组成。
- **Rust Core（`botseat-mobile-ffi`）**：编译为 iOS `xcframework` 与 Android `.so` 的 Rust 共享动态/静态库，通过 `flutter_rust_bridge` v2 向 Dart 暴露异步 API 与事件流，并为轻量系统扩展预留 C-ABI / `UniFFI` 契约。
- **Liquid Glass（液态玻璃）**：以 iOS 26 视觉语言为基准的动态光学界面体系，由圆角 SDF 边缘折射 Shader、实时高斯模糊背景、镜面 Fresnel 高光描边、悬浮胶囊容器、弹性物理形变与明暗环境自适应组成。
- **个人空间 / 企业空间**：个人空间直连自托管 BotSeat Server，可自主配置模型与生图服务；企业空间通过地址页勾选“连接到企业”接入 BotSeat Hub，隐藏全部模型配置并强制经 Hub 统一模型网关执行。
- **Delivery Nonce（`clientId`）**：移动端乐观发送消息时生成的稳定客户端幂等标识，用于离线发件箱重试与服务端回执去重对账。
- **Mobile Network Egress Provider（移动网络出口提供者）**：移动端经所有者显式授权后注册为 `deviceKind = "mobile"` 的设备节点，在受控生命周期内为虚拟电脑提供公共单播 TCP 网络出口转发。
- **Route Epoch**：服务端每次切换浏览器网络出口时递增的路由代次，代次变化时移动端必须立即栅栏拦截（fence）并销毁旧连接。

## 范围说明

### In Scope

- `crates/botseat-mobile-ffi` Rust 共享核心与 `apps/mobile` Flutter 跨平台工程（同时支持 iOS 18.0+ 与 Android 8.0 / API 26+，`targetSdk 35`、`compileSdk 36`，推荐 120Hz 高刷设备完整启用 Impeller 液态玻璃），严格延续 Android `com.botseat.android`（既有签名证书与 ECDSA P-256 更新公钥信任链 + 旧 `DraftStore`/`OutboxStore` 一次性可重入迁移）与 iOS `dev.botseat.mobile`（构建号 `≥ 68` + 钥匙串、`DiskStore` 草稿与发件箱迁移 + **首期保留 Notification Service Extension `dev.botseat.mobile.notifications`** 与 Share Extension `dev.botseat.mobile.share`）；
- 11 个主要界面（机器人列表、设置、设置详情、插件、机器人对话、机器人详情、机器人设置、目标管理、日历、资料库、媒体与文档查看器）的高保真原型定稿，以及按定稿原型镜像开发与截图对照验收（需求 11）；
- 补齐原版移动端依赖、Rust 服务端缺失的兼容端点，首批为 `/api/bots/{id}/screen*` 控屏 5 个端点（需求 10）；
- 承接第 1 版之后服务端新增的用户可见能力：对话内图表/指标卡/HTML 富内容（`Spec 016`）、流式平滑渲染（`Spec 016.1`）、网盘文件来源（`Spec 017`，按服务端开关降级）、机器人生成附件与桌面文档作业卡片（`Spec 018`）、附件预览（`Spec 018.1`）、首次配置 AI 服务引导（`Spec 015`）、目标管理与智能收集（`Spec 019`）、记忆整理与梦境复盘（`Spec 005.2`）；
- 完整的 Flutter Impeller 120fps iOS 26 液态玻璃设计系统（标准递增边界折射 Shader、`BackdropFilter` 四层分层、悬浮胶囊导航栏、弹性物理 Sheet、对称左右滑抽屉、明暗自适应、4 强调色、可访问性/性能降级开关、9 级跨平台触觉反馈）；
- 全部 **29 个顶层主路由**（含独立的 `/sidebar` 与 `/message-search`）及 Outcome 工作台 6 个子路由的 100% 功能对齐：
  - 个人/企业双入口三步引导登录、全端统一空间分区键（含 `spaceKind + origin + enterprise + user`）隔离、已保存空间快捷切换、深链企业邀请、企业断连 Fail-Closed 保护与退出/升级提示；
  - 会话目录、独立全局消息搜索（`/message-search`）、独立侧边栏管理（`/sidebar`）、新建会话/群聊、对话资料配置；
  - 聊天主画布、多 Bot 群聊接力、发送即时终止、活动状态面板（含 A2A 交互窗与 NeedsMe 待办）、离线耐用发件箱、草稿持久化、相册/文件/原生相机、语音备忘录录制与转写、全格式流式 Markdown 与 Rich Message 交互卡片、原生文档与缩放画廊预览；
  - 全功能目标管理工作台（`Spec 019` 导航：总览/全部记录/待我处理/日历，另有资料库；智能收集快速输入与待办延期 + 新建规划向导/目标详情与合同修订批准/运行取消/工作项执行日志 Transcript/验收评审与预审采纳/退回返工/决策卡片裁决/人工动作启停与回执/知识检索/企业委派与模板逐操作协作）、例行任务与 CalDAV/iCal 日程设置；
  - Bot 详情、Bot 独立分层记忆、Bot 资料库、Bot 模板市场；
  - 全功能插件管理（目录/分类搜索/已安装/详情/多账号 OAuth 与扫码连接/连接测试与更新回滚/工作区插件源/私有技能/URL 与 ZIP 草稿导入/自定义 MCP-JSON）；
  - 单聊与群聊实时语音通话（原生音频采集/播放 ↔ Rust 无锁环形缓冲区直连 + 静态编译 `libopus` 48kHz/24kHz 全双工、`botseat-voice.v1` 18 字节帧、VAD 尾静音预设与 PTT、候选打断/抢话、发光声纹光环、可拖拽迷你悬浮胶囊、语音引擎设置）；
  - 云电脑 VNC 远程视图（一次性票据、默认只读观察、代次 `generation` 互斥接管与手势/虚拟键鼠工具条）；
  - 移动网络出口提供者（沿用字节级 SHA-256 截断置版本位算法派生稳定 `machineId`、公共单播 TCP 白名单策略、Android 前台服务与常驻通知、iOS 前台活跃共享）；
  - APNs（iOS，**首期保留 Notification Service Extension**）与 FCM（Android）远程推送注册、在线活跃防重推、无 FCM 时 Android 同步连接本地通知兜底、精简独立链接流式系统分享入口（Android Share Intent / iOS Share Extension + App Group 临时文件回收）与 `botseat://` 深链路由；
  - 设置中心、个人空间模型/生图/网页搜索提供者/个人 Token 用量明细、企业空间逐入口隐藏模型/生图/企业托管语音模型与受限网页配置及只读 Token 用量、服务端更新与通道切换控制（`/api/v0/system/update`、`/api/v0/system/update-channel`）、Android ECDSA P-256 签名清单侧载更新、iOS 版本检查提示以及中英文实时 i18n。

### Out of Scope

- **iOS Siri / App Intents / Spotlight 集成（二期演进）**：原版 iOS 已有 `SiriMessaging.swift`、`TeamIntents.swift`，首期明确不迁移（属于有意的功能回退，需在发布说明中写明），留待二期演进；
- “探索想法”（Explore）：Rust 服务端无对应路由，原版移动端也未调用，不实现；
- iOS 系统级 VPN / Packet Tunnel / 长期后台网络出口扩展（需独立评估 Network Extension 权限与审核，本 Spec 明确限定 iOS 前台活跃共享）；
- 修改后端既有核心业务语义或新增服务端数据库表（严格复用 `Spec 002` ～ `Spec 019` 既定契约）；仅允许按需求 10 补齐原版移动端已在用、Rust 服务端缺失的兼容端点；
- 桌面端 Tauri v2 或托管 Web 端 UI（已由 `Spec 012` 覆盖）；
- 手机端对本机其他应用的系统级跨应用无障碍控屏（移动端仅作为云电脑 VNC 观测/接管端与网络出口端）。

## 需求

### 需求 1：跨平台统一工程骨架与 Rust Core（`crates/botseat-mobile-ffi`）共享内核

**用户故事：** 作为移动端架构师与维护者，我希望业务逻辑、网络传输、事件同步、加密存储、Opus 编解码、更新验签与网络出口协议全部收敛于单一 Rust Core，并由一套 Flutter 工程同时交付 iOS 与 Android，以便彻底消除双端行为分叉与重复维护。

#### 验收标准

1. WHEN 构建跨平台移动端工程 THEN System SHALL 通过 `crates/botseat-mobile-ffi` 复用 `crates/botseat-core` 的领域模型、错误码与状态机，并通过 `flutter_rust_bridge` v2 生成类型安全的 Dart 异步接口与 `StreamSink` 事件流，成功交叉编译产出 iOS `xcframework`（真机 + 模拟器）与 Android `.so`（`arm64-v8a` / `armeabi-v7a` / `x86_64`）。
2. WHEN 访问受保护数据（会话 Token、机器凭据、空间配置、离线草稿、发件箱与事件游标）或从存量移动端版本覆盖升级 THEN System SHALL：
   - 由 Rust Core 直接复用 `botseat-core::SpacePartitionKey`（个人空间 `enterpriseId` 占位符固定为 `__personal__`、本机无登录用户 `userId` 占位符固定为 `__local__`，对齐 `Spec 011`），按全端统一空间分区键 `hex(SHA-256("<spaceKind>|<normalizedServerOrigin>|<enterpriseIdOr__personal__>|<userIdOr__local__>"))` 执行 AES-256-GCM 本地加密持久化（包含 `origin + enterprise + user`，彻底防止同服换号或同企换人串缓存/草稿），主密钥由平台原生硬件安全区（iOS Keychain / Android Keystore）托管，日志与诊断信息绝不输出明文凭据；
   - 在 Android 延续 `com.botseat.android` 覆盖升级首次启动时执行一次性可重入迁移：由 Kotlin 经 `androidx.security.crypto` 读取旧版 `EncryptedSharedPreferences` 文件 `conversation-drafts`（键 `<partitionHash>|<conversationId>`，值为草稿正文）与 `mobile-outbox`（键 `outbox:<partitionHash>`，值为 `PendingSend{id, channelId, content, attachments, failure, replyToMessageId}` JSON 数组），交给 Rust Core 按原分区哈希无损迁入新加密库（`PendingSend.id` 即 `clientId`，原样保留防重复投递）；
   - 在 iOS 延续 `dev.botseat.mobile`（构建号 `≥ 68`）首次启动时执行一次性可重入迁移：钥匙串服务 `dev.botseat.mobile.swift.session`（`current`、`active-partition`、`partition:<hash>`）与 `dev.botseat.mobile.swift.network-provider`（`machine-id`、`credential:<server>|<machineId>`、`consent:<server>|<deploymentId>`）条目，以及每个分区的 `DiskStore` JSON 文件（`Library/Application Support/BotSeat/`，文件名规则见 `design.md` §2.3.6，字段 `drafts`、`outbox`）中的草稿与待发消息和同名 `.attachments/` 目录中的暂存附件，保留 `deliveryUnconfirmed`、`uploadedFileIDs` 等恢复字段；已有 `machine-id` 的设备沿用原值；
   - 迁移旧分区哈希前，Rust Core 须用同一组输入验证 `botseat-core::SpacePartitionKey` 与原版 Kotlin/Swift 计算结果逐字节一致；不一致时按旧哈希建立映射，不得丢弃数据。
3. WHEN 建立服务端增量同步 THEN System SHALL 由 Rust Core 优先维持 SSE（`/api/v0/events`）连接并在受限网络自动降级为长轮询（`/api/v0/events/poll`，单批 64 条、`waitMs` 0–25000ms），严格按单调 `sequence` 推进持久化游标；收到 `snapshot.required` 时自动触发全量快照重建并重置游标。
4. WHEN 平台原生能力需要操作系统 API（Keychain/Keystore、音频采集播放、相机/相册、APNs/FCM、Android 前台服务、系统分享与包安装器） THEN System SHALL 通过显式定义的平台适配器接口解耦接入，确保 Rust Core 在无真机环境下可通过 `cargo test` 独立执行全部协议与状态机测试。

### 需求 2：iOS 26 液态玻璃（Liquid Glass）双端统一视觉体系与 120fps 交互规范

**用户故事：** 作为 iOS 与 Android 用户，我希望两端客户端都拥有一致、通透、极具现代感的 iOS 26 液态玻璃美学、悬浮胶囊控制栏、流体弹性动效与顺滑 120fps 手感，同时在弱视或低端设备场景下可一键降级保障清晰可读。

#### 验收标准

0. WHEN 设计或实现任何页面 THEN System SHALL 以原版 iOS 单色调视觉（`NativeDesign.swift` 的 `NativePalette`：浅色画布 `#FCFCFC`、深色画布 `#141414`、用户气泡浅色 `#1C1C1C` / 深色白 18%、助手气泡 `#F2F2F2` / `#202020`、链接 `#016CEC`）与需求 11 定稿原型为视觉基准，采用面向主流 6.7″–6.9″ 旗舰屏的高信息密度排版（顶栏 `44dp`、底栏 `48dp`、正文 `14–14.5sp`、会话行紧凑排布且所有可点控件热区 ≥ `44×44dp`），强调色仅用于激活态与少量状态点缀。
1. WHEN 应用运行于支持 Flutter Impeller（iOS Metal / Android Vulkan）的设备 THEN System SHALL 通过自定义液态玻璃折射 Fragment Shader 与 `BackdropFilter` 分层渲染四级材质（`subtle`、`card`、`floating`、`overlay`），呈现圆角边缘折射、1px 镜面 Fresnel 高光描边与微弱环境光反射，并在 120Hz 高刷屏上维持流畅滚动与过渡。
2. WHEN 展示顶部导航栏、底部主导航/输入器胶囊与列表滚动区域 THEN System SHALL 采用悬浮液态玻璃胶囊形态与滚动边缘羽化遮罩（`ShaderMask`），滚动内容自然潜入玻璃胶囊下方；底部输入胶囊未聚焦且无草稿时保持紧凑单行，聚焦或有草稿/附件时以 Spring 物理弹性展开为多行输入区与工具栏。
3. WHEN 弹出模态面板（附件菜单、选择器、审批卡、插件详情、语音控制等）或页面切换 THEN System SHALL 使用物理阻尼弹性 Sheet（支持跟手拖拽微缩背景与速度惯性吸附）与空间景深转场；目录页支持对称水平滑动手势（右滑 ≥72dp 呼出设置，左滑 ≥72dp 呼出 Outcome 工作台，反向滑动平滑返回）。
4. WHEN 用户切换外观（跟随系统 / 浅色 Ceramic / 深色 Obsidian）或 4 种强调色（黑 / 蓝 / 紫 / 绿） THEN System SHALL 实时动态重算液态玻璃底色、高光强度与语义对比度，确保正文消息、代码与表格始终满足 WCAG AA 可读对比度。
5. WHEN 系统开启“降低透明度 / 高对比度 / 减少动态效果”，或用户在设置中手动开启“液态玻璃降级模式”，或运行于不支持实时硬件模糊的低端 Android（API 26–30 或低性能 GPU） THEN System SHALL 自动将折射/模糊降级为高对比度多层半透明渐变 + 精致描边并缩短/取消物理位移动画，绝不崩溃或出现文字糊不可读。

### 需求 3：双空间身份隔离、引导登录与多账号切换

**用户故事：** 作为个人用户或企业员工，我希望能够清晰区分个人空间与企业空间，通过简洁的引导页或企业邀请链接登录并快速切换已保存空间，同时严格满足企业模型治理与断连安全策略。

#### 验收标准

1. WHEN 用户首次启动或添加新空间 THEN System SHALL 提供三步液态玻璃引导流（欢迎页 → 服务器地址与连通性校验页 → 凭据登录页）；在地址页勾选“连接到企业”时，探测并接入 BotSeat Hub，且支持一键切换至已保存的个人或企业空间（`savedSpaces`）。
2. WHEN 用户点击企业邀请深链（`botseat://app/v1/enterprise/join?hub=...&invite=...` 或等价 Web 邀请链接） THEN System SHALL 自动解析并预填企业 Hub 地址与邀请参数，引导完成企业接入验证。
3. WHEN 客户端向服务端或 Hub 发起请求 THEN System SHALL 按当前空间自动注入 `X-BotSeat-Space-Intent`、`X-BotSeat-Client-Capabilities`（包含 `space_isolation_v1`、`hide_model_settings_v1`、`enterprise_disconnect_fail_closed_v1`、`bot_ownership_guard_v1`、`enterprise_exit_notice_v1`）、`X-BotSeat-Client-Type` 与 `X-BotSeat-Client-Version`。
4. WHEN 客户端处于企业空间 THEN System SHALL 在设置中心与所有二级入口逐入口彻底隐藏 AI 模型（`/providers`）、自定义模型、生图配置（`/image-generation`）、企业托管的实时语音模型/服务商配置（`/realtime-voice` 中的自定义模型与密钥项）以及受企业策略限制的网页搜索/抓取提供者配置（`/web-providers` 隐藏或只读锁禁写），并在 Rust Core 层同步拦截对应写请求；仅展示本人在当前企业的只读 Token 用量视图（当状态为 `updating`、`not_applicable`、`unknown` 或数值缺失时严格显示“未知 / Unknown”，绝不显示 `0`）；且当企业 Hub 断连或策略暂停时进入 Fail-Closed 暂停提示态，绝不自动切换或回退至个人服务器。
5. WHEN 用户切换空间、同服切换账号、同企切换员工或退出企业空间 THEN System SHALL 严格按包含 `spaceKind + origin + enterprise + user` 的全端统一分区键隔离本地数据库、附件缓存、草稿、发件箱与待办状态，绝不串缓存/草稿，也绝不将企业凭据、企业任务或聊天记录带入个人空间；遇到会话过期（`401`）或密码修改吊销时立即终止后台重试并引导重新认证。

### 需求 4：会话目录、多 Bot 群聊、离线发件箱与全格式富媒体对话体验

**用户故事：** 作为高频对话用户，我希望在手机上流畅管理全部 Bot 私聊与多 Bot 群聊，即使地铁弱网也能放心发消息并自动对账，同时完整处理图片、文档、语音备忘录、交互表单卡片与 Bot 活动详情。

#### 验收标准

1. WHEN 用户进入主目录（`DIRECTORY`） THEN System SHALL 按置顶、私聊、多 Bot 群聊与企业频道分组呈现会话列表，展示未读计数、静默标识、活跃状态脉冲与最近摘要，支持进入全局消息搜索（`MESSAGE_SEARCH`）、侧边栏排序与隐藏管理（`SIDEBAR`）、新建私聊/群聊（`CREATE`）与对话资料配置（`PROFILE`）。
2. WHEN 用户在对话页（`CHAT`）发送文本、引用回复或附件 THEN System SHALL 以唯一 `clientId` 立即渲染乐观消息，网络不可用时自动持久化至离线耐用发件箱（`OUTBOX`）并在恢复后幂等补发去重；支持保存每个会话的本地草稿、向上分页拉取历史、自动上报已读回执，以及在 Bot 流式回复或工具执行中途点击“立即停止”中断当前轮次。
3. WHEN Bot 正在后台并发执行任务或开展多 Bot 协作 THEN System SHALL 在对话顶栏提供活动状态面板入口（`ActivityPanel`），支持查看实时运行任务列表、任务详情、Bot 间点对点协作窗口（`AgentExchangeWindow`）以及“需要我处理”待办聚合（`NeedsMe`）。
4. WHEN 对话包含结构化富媒体或交互卡片 THEN System SHALL 完整渲染流式 Markdown（代码块高亮、表格、数学公式，流式增量按 `Spec 016.1` 逐帧平滑显示、持久化消息原位接管）、对话内图表/增强数据表/指标卡片与受限 HTML 富内容（`Spec 016`）、机器人生成的文件附件卡片与桌面文档作业状态卡片（`Spec 018`，移动端只展示状态与结果，不执行桌面作业）、提问选择卡（`widget-response` / `widget-dismiss`）、用户表单卡（`user-form` + `prefill`）、敏感凭据安全输入卡（`process-secrets`，绝不落明文缓存）、外部草稿审阅卡（`external-draft`）、云电脑人工登录接管卡（`computer-handoff`）以及富媒体/地图地点卡片。
5. WHEN 用户添加或预览多媒体附件 THEN System SHALL 支持系统相册/文件选取、已连接网盘多选文件（`Spec 017`，服务端未启用时隐藏入口）、原生相机即拍即发、离线语音备忘录录制与服务端转写（`/api/v0/transcriptions`），以及支持手势缩放与滑动关闭的全屏图片画廊、PDF/DOCX/表格/Markdown/JSON/纯文本/音视频预览（与原版 Android `DocumentPreview.kt` 一致：8 类有效预览 + 不可预览降级，另按 `Spec 018.1` 增加 PPTX 内容预览，过大文件仅显示开头并提示下载），查看器提供保存、分享、转发到对话与“用其他应用打开”。

### 需求 5：全功能 Outcome 工作台、决策收件箱、例行任务、资料库与 Bot 详情/记忆

**用户故事：** 作为任务发起人与数字员工管理者，我希望在手机端直接完成 Outcome 规划、契约审批、决策裁决、人工回执与成果验收，无需切回桌面端，并能管理例行任务、日程、资料库及各 Bot 的身份与记忆。

#### 验收标准

1. WHEN 用户从目录页左滑、目录顶栏目标按钮或深链/角标进入目标管理工作台（`OUTCOMES`） THEN System SHALL 以底部悬浮分段胶囊呈现三大主视图——**目标**（`Spec 019` 导航：总览 / 全部记录 / 待我处理；总览依次展示四项统计、需要我处理、进行中、近期安排、最近完成）、**日历**（日 / 周 / 月 / 日程四种视图，按机器人与日程类型筛选，覆盖定时任务、目标截止、人工任务、待办、外部日历）与**资料库**（按类型/机器人/来源筛选、置顶、标签、回收站与关联目标），并在企业空间提供企业协作视图（`EnterpriseCollab`）。顶栏“＋”提供智能收集快速输入（回车提交、中文输入法与粘贴安全、失败不丢稿、可指定机器人）与新建目标。
2. WHEN 用户在移动端管理 Outcome 全生命周期与企业协作 THEN System SHALL 完整支持：发起新建规划向导（含异步规划草案轮询与确认创建）、查看与发起契约修订、批准合同版本、启动/取消目标运行、分页阅读工作项执行日志（Transcript）、逐条验收评审（按 5 级可信度展示证据与输出、支持预审采纳与打回返工）、待办行内完成与延期（明天 / 3 天后 / 下周 / 下个月 / 自定义，不得提前现有期限）、待办转为目标、在决策卡片与人工动作页完成裁决/撤回、开始/暂停人工任务、提交回执与检索阅读知识资料；在企业空间 `EnterpriseCollab` 中完整支持企业委派（创建、列表、详情、接受、拒绝、汇报进展、完成、取消）与企业模板（浏览、同步、实例化、受限策略提示）逐操作命令（绝不出现“请在桌面端完成”阻塞提示）。
3. WHEN 用户管理自动化与日程 THEN System SHALL 提供例行任务列表与编辑器（`ROUTINES` / `ROUTINE_EDITOR`，支持 `cron` / `interval` / `event` 触发配置、暂停、恢复、立即试跑与执行历史），以及日程订阅与 CalDAV 同步配置页（`CALENDAR_SETTINGS`）。
4. WHEN 用户打开 Bot 详情、记忆、资料库或模板市场 THEN System SHALL 在机器人详情页（`BOT_DETAILS` 概览）展示头像、描述、状态、快捷操作（对话、实时语音、云电脑、复制机器人）与记忆/资料库/定时任务/相关目标入口，在机器人设置页（`BOT_DETAILS?tab=settings`）编辑名称、描述、身份认知（角色指令）、图标/颜色/自定义头像、专属模型与推理强度（或跟随全局）、实时语音音色、图片生成开关、消息免打扰与通知、从侧边栏隐藏、归档与删除，按作用域与可见性查看/搜索/管理 Bot 独立记忆与快照，服务端支持时提供记忆整理与梦境复盘（`Spec 005.2`）（`BOT_MEMORY`）、浏览 Bot 专属资料库（`BOT_LIBRARY`）以及从模板市场浏览并一键安装角色模板（`MARKETPLACE`，遵循单所有者独占原则）。

### 需求 6：全功能插件中心、连接管理与插件工作区

**用户故事：** 作为插件与外部连接器使用者，我希望在手机上也能像桌面端一样浏览插件目录、安装卸载插件、配置多个外部账号连接（含 OAuth 与扫码配对）并维护自定义 MCP 与插件源。

#### 验收标准

1. WHEN 用户从目录底部或设置中心打开插件中心（`PLUGINS`） THEN System SHALL 占满安全区展示全屏液态玻璃页面，提供推荐/分类/关键字搜索与“插件目录 / 已安装（含动态计数）”切换，清晰区分空列表与网络失败态并保留最近一次可用快照。
2. WHEN 用户进入插件详情与账号连接页 THEN System SHALL 展示发布者、版本、安装步骤与动态状态，支持按连接账号执行安装/卸载（以后端读回为准）、字段与加密密钥配置（凭据不写持久界面态）、OAuth 浏览器授权与手动回调、二维码扫码设备配对（`device-link`）、重连/断开/刷新、工具连通性测试以及渠道更新/回滚/导出。
3. WHEN 用户进入插件工作区 THEN System SHALL 支持插件源的保存/刷新/删除、私有技能的创建/编辑/删除/同步、通过 URL / ZIP / 清单导入并安装草稿，以及添加与校验自定义 MCP-JSON 配置；轮询任务必须在页面离开或退至后台时立即停止。
4. WHEN 客户端处于企业空间 THEN System SHALL 联动企业 Hub 插件策略，禁用策略拦截项并在受限时清晰提示企业管理策略原因。

### 需求 7：实时语音对话（Opus 全双工）与云电脑 VNC 安全接管视图

**用户故事：** 作为移动办公用户，我希望在通勤或外出时通过低延迟实时语音与单个或多个 Bot 自然对话，也能随时查看 Bot 的云端电脑画面并在需要登录或确认时安全接管键鼠操作。

#### 验收标准

1. WHEN 用户在单聊或群聊启动实时语音对话 THEN System SHALL 请求麦克风（及 Android 12+ 蓝牙设备）权限，通过 Rust Core 建立 `botseat-voice.v1` WebSocket 通道与 18 字节大端二进制帧传输（Magic `0x4F56`，上行 48kHz / 下行 24kHz 20ms 单声道 Opus，载荷 ≤ 1,275 字节）；PCM 音频热路径 SHALL 采用**原生音频采集/播放（iOS `AVAudioEngine` / Android `AudioRecord` & `AudioTrack`）↔ Rust 无锁环形缓冲区 C-ABI 直连**，由 Rust 静态编译 `libopus` 统一编解码，Flutter/Dart 侧仅消费低频状态、音频能量与字幕，并在系统来电打断与蓝牙/耳机路由切换时自动暂停与无爆音恢复。
2. WHEN 实时语音会话进行中 THEN System SHALL 支持开放麦克风模式（支持 VAD 尾静音预设 `500 / 900 / 1500 / 2500 ms`、候选打断 `output.hold`/`output.resume` 与确定抢话 `barge_in`）与按住说话（Push-to-Talk）切换、群聊最多 6 名 Bot 成员选择与字幕音画同步、发光呼吸声纹光环展示，以及收起为可自由拖拽的迷你液态玻璃悬浮胶囊（`live-voice-floating-pill`），Android 端由前台语音服务保活、iOS 端配置 `AVAudioSession` VoiceChat 模式支持锁屏/后台通话。
3. WHEN 用户进入云电脑远程视图（`COMPUTER`） THEN System SHALL 先向服务端申请短期一次性 VNC 票据再升级 `/api/v0/bots/:botId/screen/vnc` WebSocket，绝不在 URL 中传递会话 Token 或 VNC 密码；默认以只读观察态连入并丢弃一切触控/键盘 RFB 输入，提供双指缩放/平移浏览。
4. WHEN 用户点击“接管控制”并获得服务端返回的最新 `generation` 控制租约 THEN System SHALL 激活触控点击、拖拽与悬浮虚拟键盘/快捷键栏；当控制权被抢占、连接中断或用户主动释放时立即退回只读态且不重放任何排队输入。

### 需求 8：移动网络出口提供者、硬件指纹稳定设备注册与系统生态集成

**用户故事：** 作为需要临时共享手机网络或通过手机及时响应 Bot 的用户，我希望能够安全可控地把手机注册为云电脑的公共网络出口，并能稳定接收系统推送通知、从任意其他 App 分享内容给 Bot 以及通过深链一键直达。

#### 验收标准

1. WHEN 用户在“网络共享详情（`NETWORK_SHARING_DETAILS`）”中为当前服务器显式开启移动网络共享 THEN System SHALL 使用基于设备硬件指纹（Android `ANDROID_ID` / iOS 由 Keychain 持久化的 `machine-id` 现算指纹；从原版升级的设备直接沿用已有 `machine-id`）沿用现有**字节级 SHA-256 截断置版本位与变体位算法**派生的确定性 `machineId`（跨 Kotlin/Rust/Swift 固定测试向量一致）完成 `/api/v0/machines/enroll`（`deviceKind = "mobile"`），保存加密机器凭据并建立 `/api/v0/machines/channel/browser-network` 认证 WebSocket。
2. WHEN 移动网络出口运行于 Rust Core 引擎 THEN System SHALL 严格执行 2 秒租约续租（6 秒超时判不可用）、Route Epoch 变化立即栅栏清理旧流、128/256 KiB 单流窗口与 16 MiB 总队列流控，以及公共单播 TCP 白名单策略（坚决拒绝 loopback、RFC1918 私网、link-local、metadata 及非单播地址，绝不暴露手机局域网或本机文件）。
3. WHEN 平台生命周期或网络路径变化 THEN System SHALL 在 Android 上由显式 Foreground Service 持有连接并展示含“立即停止”按钮的常驻通知（切网/切 VPN 自动 fence 重建，Doze 限流后诚实标为不可用）；在 iOS 上严格限定前台活跃期间运行，进入 inactive/background 时立即停止连接并标为不可用，返回前台且用户仍授权时自动重连。
4. WHEN 服务端触发提醒或用户从外部应用分享内容 THEN System SHALL 分别通过 iOS APNs（**首期保留原生 Notification Service Extension** 处理富内容推送解码与附件预处理，不启动 Flutter Engine）与 Android FCM 注册推送令牌（`/api/v0/notification-devices`），在线活跃时通过 `notification-presence` 抑制重复推送，无 FCM 的 Android 设备在前台同步服务存活期间自动使用本地通知兜底；同时支持 Android `ACTION_SEND`/`ACTION_SEND_MULTIPLE` 与 iOS 精简独立链接目标 Share Extension（流式上传 + App Group 临时文件即时/启动回收，绝不拉起 Flutter Engine）将文本、网页链接、图片与多文件投放至目标 Bot/频道（`SHARE` 路由），以及通过 `botseat://` 深链直达指定会话、消息、Outcome 或决策卡片。

### 需求 9：应用内签名更新清单校验、全局设置、触觉反馈与中英文双语 i18n

**用户故事：** 作为移动客户端用户，我希望在一个清晰统一的设置中心管理外观、降级开关、触觉、语言、模型/用量、服务商以及服务端与客户端更新，并确保 Android 侧载安装包经过严格密码学签名验证。

#### 验收标准

1. WHEN 用户打开设置中心（`SETTINGS`） THEN System SHALL 按空间策略动态呈现入口：通用设置（外观模式、强调色、液态玻璃降级开关、语言实时切换中/英、触觉反馈开关、推送与通知偏好、时区、流式显示 Bot 回复、整理会话 `SIDEBAR`）、个人空间专属项（AI 模型与 服务端预设（`GET /api/inference-provider-presets`，不在客户端写死数量）/自定义服务商 `PROVIDERS`、生图设置 `IMAGE_GENERATION`、个人 Token 用量明细 `PERSONAL_TOKEN_USAGE_DETAILS`、个人可写网页搜索提供者 `WEB_PROVIDERS` 与个人完整实时语音模型设置 `REALTIME_VOICE`）、企业空间专属项（只读企业 Token 用量 `TOKEN_USAGE`，且绝不渲染模型与生图入口，同步隐藏实时语音自定义模型/密钥项并按企业策略隐藏或锁定 `WEB_PROVIDERS` 写入口）、公共服务端项（网络共享 `NETWORK_SHARING_DETAILS`、日历同步 `CALENDAR_SETTINGS`、插件中心 `PLUGINS`、发件箱 `OUTBOX`、更新管理 `UPDATES`、账号与空间管理 `ACCOUNT`）。
2. WHEN 用户在更新管理页（`UPDATES`）检查或安装更新 THEN System SHALL 支持通过 `/api/v0/system/update` 与 `/api/v0/system/update-channel` 查看、切换通道与触发已连接 BotSeat 服务端更新；同时在 Android 端锁定延续现有 **`com.botseat.android`** 包名、签名证书与内嵌 ECDSA P-256 更新清单公钥信任链，由 Rust Core 校验 `android-update.json` 规范签名载荷、包名一致与 HTTPS 地址，下载后双重核验 APK SHA-256 与签名证书摘要再移交系统 `PackageInstaller`（任一校验失败坚决拒装）；在 iOS 端锁定延续 **`dev.botseat.mobile`** 与递增构建号（`≥ 68`），检查版本清单并引导至合规分发渠道（TestFlight / App Store / 企业分发页）。
3. WHEN 用户在应用中执行按钮按压、滑块切换、发送消息、语音启停、裁决确认或遇到校验错误 THEN System SHALL 通过统一 9 级触觉语义词表（`Selection` / `Light` / `Medium` / `Rigid` / `Soft` / `Heavy` / `Success` / `Warning` / `Error`）触发对应平台的原生精细震动反馈；仅在用户开启触觉开关且应用处于前台活跃态时触发，后台异步回执保持静默。
4. WHEN 用户在运行时切换界面语言（简体中文 / English） THEN System SHALL 立即更新全部 29 个顶层主路由页面、弹窗、系统提示与错误消息文案，不丢弃当前输入草稿或导航栈，且双语词条零缺失、无硬编码混杂。

### 需求 10：补齐原版移动端依赖、Rust 服务端缺失的兼容端点

**用户故事：** 作为从原版移动端升级的用户，我希望新客户端连接 Rust 服务端后，云电脑画面、复制机器人、附件转发等原有功能仍然可用，而不是出现 404。

#### 验收标准

1. WHEN 客户端请求 `GET /api/bots/{id}/screen`（状态）、`GET /api/bots/{id}/screen/frame`（单帧图像）、`GET /api/bots/{id}/screen/stream`（`multipart/x-mixed-replace` 连续帧）、`POST /api/bots/{id}/screen/actions`（顶层携带 `controlId` 与 `generation` 的控屏动作）、`POST /api/bots/{id}/screen/pause`（`{"paused": bool}`） THEN Rust 服务端 SHALL 按原版 `apps/server/src/routes/bot.ts` 语义，经 `computer_client` 代理到 `computer` 的 `/v1/screens/{id}`、`/frame`、`/stream`、`/actions`、`/pause`，沿用现有控屏路由（`/screen/takeover`、`/screen/clipboard`）的机器人所有者与企业空间守卫；状态与暂停响应按原版 `ScreenStatusView` 字段构造，不暴露 `computer` 内部的查看密码、端口与目录；动作请求把顶层租约字段转为 `computer` 的嵌套 `control`，租约代次过期时返回 `409`，不执行动作。
2. WHEN 客户端调用原版其余缺口端点（`POST /api/bots/{id}/duplicate`、`POST /api/assets/{sha256}/forward`、`POST /api/assets/{sha256}/save`、`GET /api/plugins/{key}/bot-access`、`POST /api/plugins/{key}/enablement`、`POST /api/plugins/{key}/mode`、`POST /api/plugin-connections/{id}/grant`、`GET /api/presentation-image?url=…`、`GET /api/auth/get-session`） THEN 在对应功能所在阶段 SHALL 逐项给出处置：补齐服务端端点，或改用 Rust 服务端已有的等价端点（如会话校验改用 `GET /api/client-bootstrap`，`401` 视为会话失效），处置结果写入 `docs/screen-and-ffi-contract.md` §4。
3. WHEN 新增或修改服务端端点 THEN System SHALL 通过 `scripts/test-db.sh` 临时 PG17 集成测试验证；控屏端点另须在远端调试专用 `computer`（`http://10.255.0.45:28790`）上走真实链路，其余端点在所属功能的业务场景中验收。

### 需求 11：界面原型先行与按定稿原型镜像开发

**用户故事：** 作为产品负责人，我希望先确认主要界面的高保真原型，再让开发严格照原型实现，避免返工。

#### 验收标准

1. WHEN 进入阶段 2（设计系统）之前 THEN System SHALL 交付 11 个主要界面的高保真原型（机器人列表、设置、设置详情、插件、机器人对话、机器人详情、机器人设置、目标管理、日历、资料库、媒体与文档查看器），同时提供当前主流旗舰分辨率的 iPhone 16/17 Pro Max（`440×956 pt` / `1320×2868 px` @3x）与主流安卓旗舰（`412×915 dp` / `1236×2745 px` @3x）双套预览，采用高信息密度排版，浅色为主并附关键页面深色版本，原型内容必须对应原版 Android 已实现功能与 Rust 服务端真实可用接口，并经用户确认定稿。
2. WHEN 实现原型覆盖的页面 THEN System SHALL 以定稿原型为视觉基准（布局、间距、圆角、字号、玻璃层级、图标与文案），在同尺寸设备上截图与原型并排对照，差异须在验收记录中逐项说明；原型修改须先更新原型再改代码。
3. WHEN 原型未覆盖的页面（例如登录引导、发件箱、网络共享详情） THEN System SHALL 复用定稿原型的组件与令牌，不另起视觉风格。

## 非功能需求

### 非功能需求 1：120fps 渲染性能、冷启动、内存与扩展峰值预算（目标值与实测口径）

1. WHEN 在主流 120Hz 设备（iPhone 15/16 Pro、旗舰 Android）滚动长对话历史、切换悬浮胶囊或拉起弹性 Sheet THEN System SHALL 基于 Flutter Impeller 实现目标 P99 帧渲染耗时 `< 8.33 ms`（120Hz）/ `< 16.67 ms`（60Hz），零着色器编译首帧掉帧（Zero Shader Jank）。**实测口径**：使用 `flutter drive --profile` 采集连续 30 秒滚动与 Sheet 拖拽帧时间 P99。
2. WHEN 渲染液态玻璃界面 THEN System SHALL 严格控制同屏活跃实时 `BackdropFilter` / 折射 Shader 表面数量 `≤ 3` 个（仅限悬浮顶栏、悬浮底栏/输入胶囊与当前模态弹层/迷你语音胶囊），消息列表气泡与目录卡片严禁逐项嵌套独立实时模糊。
3. WHEN 应用冷启动、日常驻留、运行扩展或构建发布包 THEN System SHALL 满足以下目标值与实测口径：
   - **冷启动至首屏可交互**：目标 `< 800 ms`（实测口径：中高端真机已登录缓存目录态，连续 5 次冷启取中位数）；
   - **主 App 常驻内存**：目标 `120–220 MB`（实测口径：日常多轮聊天含图与目录切换后 Profiler 驻留 PSS/Footprint 稳态值）；
   - **iOS Share Extension / Notification Service Extension 峰值内存**：目标严格控制在系统低内存阈值以下、大文件流式分享绝不触发 Jetsam OOM 强杀（实测口径：真机分享 200 MiB 视频/多图时 Xcode Instruments Memory 峰值记录，严禁假设固定 120 MB 上限）；
   - **安装包体积（分 ABI）**：目标 `≤ 35 MB`（实测口径：Release 构建后单 ABI Android APK / iOS thinned IPA 体积）。

### 非功能需求 2：离线可靠性、游标一致与企业安全隔离

1. WHEN 弱网、切网或进程被系统回收重启 THEN System SHALL 完整保留最后持久化的事件游标、未发送草稿与发件箱队列，恢复连接后不丢消息、不产生重复发送记录。
2. WHEN 执行企业空间操作或处理敏感凭据 THEN System SHALL 保证空间分区物理隔离、日志零密钥泄漏、企业断连零个人回退、更新清单验签与网络出口公共单播白名单不可绕过。

### 非功能需求 3：无障碍降级、可测试性与跨平台发布可维护性

1. WHEN 开启 VoiceOver / TalkBack、大字号动态字体（最高 200% 缩放）、高对比度或降低透明度 THEN System SHALL 保持所有交互控件具备清晰语义标签（`Semantics`）、最小 `44×44 pt / 48×48 dp` 触控热区且无布局溢出截断。
2. WHEN 执行 CI 质量门禁 THEN System SHALL 支持一条流水线独立运行 `cargo test`（Rust Core 协议/状态机/验签/Opus/网络出口单测）、`flutter test`（Widget + Golden + 降级对比测试）以及双端签名打包（Android Signed APK/AAB + 签名 `android-update.json`、iOS IPA/xcarchive）。

## 成功定义

- 11 个主要界面原型经用户定稿，实现页面与原型截图对照差异逐项说明；
- 需求 10 的服务端兼容端点全部补齐或明确改用等价端点，原版移动端依赖接口在 Rust 服务端零 404；
- `crates/botseat-mobile-ffi` 编译通过 iOS `xcframework` 与 Android 3 架构 `.so`，复用 `crates/botseat-core` 且协议/Opus 环形缓冲/验签/网络出口/跨端设备 ID 固定测试向量单元测试覆盖率 ≥ 90%；
- 全部 **29 个顶层主路由**（含独立 `/sidebar` 与 `/message-search`）+ Outcome 工作台 6 个子路由（含企业委派与模板逐操作命令）在 iOS 与 Android 真机上完成功能对拍，100% 覆盖 `FP-096` 全部细分能力，无“请回桌面端完成”阻断；
- Android 延续 `com.botseat.android` 信任链且旧 `DraftStore`/`OutboxStore` 迁移零丢稿；iOS 延续 `dev.botseat.mobile`（构建号 ≥ 68）、完成钥匙串与 `DiskStore` 草稿/发件箱迁移、首期保留 Notification Service Extension，且 Siri/App Intents/Spotlight 明确归入 Out of Scope；
- iOS 与 Android 真机完成 120fps iOS 26 液态玻璃视觉走查（浅色/深色 × 4 强调色 × 降级开关），Impeller 滚动帧率与 Share Extension 真机峰值内存达标；
- 企业双仓边界（逐入口隐藏 AI 模型/生图/企业托管语音模型/受限网页写配置、只读用量未知值保护、断连不回退）、原生 ↔ Rust 环形缓冲直连 Opus 实时语音、VNC 只读/代次接管、移动网络出口公共 TCP 隔离、APNs/FCM 推送、流式系统分享、服务端更新与通道切换以及 Android ECDSA 签名更新全部通过真机黑盒验收。
