# 设计文档 - 跨平台移动端客户端（Flutter + Rust Core，iOS 26 液态玻璃风格）

状态：第 2 版（2026-12-25，已完成两轮独立复核，原型待定稿；修订内容见 [requirements.md](requirements.md)「修订记录」R1–R10）。任务见 [tasks.md](tasks.md)，界面原型见 [docs/20261225-主要界面原型说明.md](docs/20261225-主要界面原型说明.md)。

## 1. 概述

### 1.1 目标

- 建立 **Flutter（UI 与 120fps 交互层）+ Rust Core（`crates/botseat-mobile-ffi`，唯一领域/协议/密码学/音视频内核）** 的统一双端移动架构，以单套代码高质量交付 iOS 与 Android，彻底消除双端协议与 UI 分叉；
- 设计并落地施工级的 **Flutter Impeller 120fps iOS 26 液态玻璃（Liquid Glass）视觉体系**，通过圆角 SDF 折射 Fragment Shader、分层 `BackdropFilter`、悬浮胶囊栏、物理弹性 Sheet、明暗双模式自适应、无障碍/性能降级矩阵与 9 级跨平台触觉反馈，让双端视觉统一达到 iOS 26 旗舰原生水准；
- 100% 承接现有移动端全部 **29 个顶层主路由**、Outcome 工作台 6 个子路由及全部系统级集成能力（原生 ↔ Rust 环形缓冲直连 Opus 实时语音、VNC 安全接管、移动网络出口与字节级 SHA-256 截断置版本位设备注册、APNs 含 Notification Service Extension / FCM 推送、精简流式系统分享、Android `com.botseat.android` 信任链 ECDSA 签名侧载更新与旧 `DraftStore`/`OutboxStore` 迁移、iOS `dev.botseat.mobile`（构建号 ≥ 68）与钥匙串迁移、个人/企业空间全端统一分区隔离与双语 i18n）；
- 严格复用 `Spec 002` 锁定的 PG17 物理表与 `Spec 004` ～ `Spec 011` 外部 `/api/v0/*` 协议，不引入任何后端私有分叉。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 11（需求 10 服务端兼容端点见 §2.3.7，需求 11 界面原型见 §3.5）
- `requirements.md` 非功能需求 1（120fps 性能与内存预算）、非功能需求 2（离线可靠性与安全隔离）、非功能需求 3（无障碍降级、可测试性与发布可维护性）

### 1.3 技术约束

- **Flutter 渲染与框架**：Flutter 稳定版 `3.50.x`（实施时在 `apps/mobile/.flutter-version` 锁定实际版本，CI 与本机一致），双端强制启用 **Impeller** 渲染后端（iOS Metal / Android Vulkan，老旧无 Vulkan 驱动 Android 8/9 自动回退 Impeller OpenGLES）；
- **状态管理与路由**：Flutter 侧采用轻量不可变状态投影（`Riverpod` 或单向 `ChangeNotifier/ValueListenable` 绑定 Rust `StreamSink` 推送的投影快照）+ `go_router` 声明式路由（统一承接 **29 个顶层主路由**、Outcome 6 子路由、`botseat://` 深链与系统分享入口）；
- **Rust 共享内核**：Workspace 新增 `crates/botseat-mobile-ffi`（Rust Edition 2024，MSRV `1.86+`），直接依赖 `crates/botseat-core`、`tokio`（精简 multi-thread 运行时）、`reqwest`（`rustls-tls`）、`tokio-tungstenite`、`rusqlite`（SQLite + 按全端统一分区键隔离的 AES-256-GCM 加密库）、`aes-gcm`、`p256`、`sha2`、`audiopus_sys`/`opus`（纯静态编译 `libopus`）；
- **FFI 桥接与轻量原生扩展边界**：主应用控制面采用 **`flutter_rust_bridge` v2**（异步命令 + `StreamSink` 低频状态投影）；实时语音 PCM 音频热路径采用 **原生音频采集/播放 ↔ Rust 无锁 SPSC 环形缓冲区 C-ABI 直连**（Dart 侧绝不搬运 PCM 字节流）；同时在 `crates/botseat-mobile-ffi` 保留精简独立链接的 C-ABI / `UniFFI` 子目标，专供 **iOS Share Extension**（流式分块上传 + App Group 临时文件回收）与 **iOS Notification Service Extension**（首期保留）直接链接复用，绝不在扩展进程拉起完整 Flutter Engine；
- **平台包身份、构建号与信任链锁定**：
  - **Android**：延续现有 `applicationId = "com.botseat.android"`（Debug 构建沿用原版 `.debug` 后缀）、既有 APK 签名证书与 `android-update.json` ECDSA P-256 更新清单公钥信任链（最低 Android `8.0 / API 26+`，`compileSdk 36`、`targetSdk 35`，与原版 `build.gradle.kts` 一致；Kotlin 2.x，NDK r27，JDK 17/21）；
  - **iOS**：延续现有 Bundle ID `dev.botseat.mobile`（团队 `828JR8JA8V`）、构建号递增（原版 `release.json` 为 `0.2.2 (67)`，新版本 `CFBundleVersion ≥ 68`）、保留 Notification Service Extension `dev.botseat.mobile.notifications` 与 Share Extension `dev.botseat.mobile.share`（Siri / App Intents / Spotlight 显式列入 Out of Scope 二期演进；最低 iOS `18.0`，与原版 `IPHONEOS_DEPLOYMENT_TARGET` 一致；Swift 6，Xcode 27）。
- **合规与安全门禁**：全仓受 `cargo-deny` 约束；所有密钥/会话 Token/机器凭据经硬件安全区（iOS Keychain / Android Keystore）保护；企业模式严守双仓协作规范，隐藏模型入口且断连 Fail-Closed。

---

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph FlutterUI["apps/mobile (Flutter 3.29+ / Impeller 120fps)"]
        DS["Liquid Glass Design System\n(SDF 折射 Shader + 4 级材质 + 悬浮胶囊 + 弹性 Sheet + 降级开关)"]
        Router["Declarative Router\n(29 顶层主路由 + Outcome 6 子路由 + DeepLink + Share)"]
        State["Reactive Projection Store\n(消费 Rust 低频 StreamSink，零本地协议重复)"]
        VncUi["VNC 安全接管视图 / 实时语音声纹浮窗 / 富媒体画廊"]
    end

    subgraph PlatformBridge["薄平台原生桥接层 (MethodChannel / EventChannel / C-ABI 音频直连)"]
        IosNative["iOS (Swift, dev.botseat.mobile)\nKeychain · AVAudioEngine(直连Rust环缓) · APNs\nNotification Service Extension · Haptics\nShare Extension(精简C-ABI流式)"]
        AndroidNative["Android (Kotlin, com.botseat.android)\nKeystore · AudioRecord/Track(直连Rust环缓) · FCM\nForegroundService(Voice/Net/Sync)\nPackageInstaller · Share Intent"]
    end

    subgraph RustCore["crates/botseat-mobile-ffi (staticlib / cdylib)"]
        Frb["flutter_rust_bridge v2 控制面 + C-ABI SPSC 音频热路径"]
        CoreReuse["复用 crates/botseat-core\n领域 DTO · 错误码 · Outcome/Decision/Space 状态机"]
        SyncEngine["Sync & Outbox Engine\nSSE + Long-Poll 游标机 · clientId 幂等发件箱"]
        CryptoStore["Encrypted Local Store & Migrator\n全端统一分区键(origin+enterprise+user) AES-256-GCM\n旧 Android Draft/Outbox & iOS Keychain 可重入迁移"]
        OpusEngine["Voice & Opus Engine\n无锁 SPSC 环形缓冲直连 · 静态 libopus · 0x4F56 18B 帧 · VAD"]
        EgressEngine["Mobile Network Egress Engine\n字节级 SHA-256 截断置版本位 machineId · 公共 TCP 白名单"]
        UpdateVerify["Update Manifest Verifier\nECDSA P-256 验签 · APK SHA-256 & 证书摘要核验"]
    end

    Backend["BotSeat Worker / BotSeat Hub\n(/api/v0/* REST · SSE · WS Voice/VNC/Egress)"]

    DS --> Router --> State
    Router --> VncUi
    State <--> Frb
    FlutterUI <--> IosNative
    FlutterUI <--> AndroidNative
    IosNative -.硬件主密钥/PCM流/网络变化.-> Frb
    AndroidNative -.硬件主密钥/PCM流/网络变化.-> Frb
    Frb --> CoreReuse & SyncEngine & CryptoStore & OpusEngine & EgressEngine & UpdateVerify
    SyncEngine & OpusEngine & EgressEngine <--> Backend
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core` | 全仓唯一领域模型、协议 DTO、错误码、Space/Outcome/Decision/Voice 纯逻辑 | 领域命令与载荷 | 状态转移与校验结果 |
| `crates/botseat-mobile-ffi` | 移动端统一业务运行时：HTTP/SSE/长轮询同步、离线发件箱、空间分区加密存储、静态 `libopus` 实时语音引擎、移动网络出口多路复用引擎、ECDSA 更新验签、硬件指纹派生 | Dart FFI 调用、平台 PCM 字节流、网络状态回调、后端响应 | `StreamSink` 状态投影、解码 PCM 帧、验签结果、错误对象 |
| `apps/mobile/lib/design_system` | iOS 26 液态玻璃设计系统：GLSL 折射 Shader、4 级玻璃原语、悬浮胶囊栏、弹性物理 Sheet、明暗自适应令牌、降级开关与 9 级触觉服务 | 主题配置、系统无障碍特性、滚动偏移、手势速度 | 120fps Impeller 图层与触觉指令 |
| `apps/mobile/lib/features/*` | 全部 29 个顶层主路由与 Outcome 6 子路由的声明式页面、富媒体渲染、VNC 交互与双语 i18n | Rust 投影快照与用户交互事件 | FFI 命令调用与液态玻璃界面 |
| `apps/mobile/ios` & `apps/mobile/android` | 极薄平台硬件宿主：Keychain/Keystore 密钥存取、音频采集/播放、APNs/FCM、Android 3 类 ForegroundService、系统分享、深链、PackageInstaller | 平台系统事件与 Dart MethodChannel 调用 | 硬件主密钥、PCM 缓冲、推送令牌、分享载荷、网络路径状态 |

### 2.3 关键流程

#### 2.3.1 Rust Core ↔ Flutter 零拷贝异步桥接与构建流水线

1. **初始化握手**：Flutter `main()` 启动后先经平台通道从 iOS Keychain / Android Keystore 读取（或首次随机生成）32 字节设备包装密钥（`master_key`），连同应用数据目录路径和设备硬件指纹摘要传入 `mobile_init(config)`；Rust Core 在独立后台 `tokio` 线程池完成加密数据库打开、上次会话恢复与空间策略加载，绝不阻塞 UI 主线程。
2. **单向事件推送（无轮询）**：Rust Core 为五大高频流暴露独立 `StreamSink`：
   - `EventProjectionStream`（目录、会话、未读数、活动面板、Outcome 角标增量变更）
   - `ChatMessageStream(channel_id)`（当前会话流式输出、卡片状态、发件箱对账更新）
   - `LiveVoiceStream`（**仅推送低频 UI 状态**：通话状态、音频能量 RMS ~30fps、发言人切换与音画同步字幕；**严禁经 Dart `StreamSink` 搬运 PCM 音频字节**）
   - `NetworkEgressStream`（移动网络共享租约状态、活跃流数量、限流/错误告警）
   - `SpacePolicyStream`（企业空间在线/暂停、账号吊销、更新红点聚合状态）
3. **PCM 音频热路径（原生音频采集/播放 ↔ Rust 无锁环形缓冲区直连）**：
   - **数据结构与所有权**：`OpusVoiceEngine` 在 Rust 侧为每次会话独占分配两条固定容量 SPSC 无锁环形缓冲区——上行缓冲（48kHz 16-bit 单声道，容量 10 帧 = 200 ms = 9,600 样本）与下行缓冲（24kHz 16-bit 单声道，硬上限 2 s = 48,000 样本，前瞻目标 1 s），通过带引用计数句柄 `VoiceRingHandle` 暴露给原生音频层；
   - **线程安全与零分配约束**：iOS `AVAudioEngine` 采集/渲染实时回调与 Android `AudioRecord`/`AudioTrack` 高优先级音频线程仅调用 C-ABI 函数 `botseat_voice_ring_write_uplink(handle, ptr, frames)` / `botseat_voice_ring_read_downlink(handle, ptr, frames)`，全程采用原子 `Acquire`/`Release` 读写指针、零堆分配、零互斥锁阻塞；下行欠载自动填零静音防爆音；
   - **生命周期屏障与打断恢复**：挂断或异常结束时严格遵守“先停止原生音频引擎并等待回调彻底排空退出 → 再调用 `botseat_voice_ring_release(handle)` 释放 Rust 缓冲”；系统来电打断（iOS `AVAudioSessionInterruptionNotification` / Android `OnAudioFocusChangeListener`）或音频路由切换（拔耳机/蓝牙切换）时，原生层立即暂停读写、通知 Rust 推进 `stopped_generation` 并清空残余缓冲，打断结束后重新配置采样率并无缝恢复采集播放。
4. **跨平台构建流水线**：
   - **Android**：`cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -o apps/mobile/android/app/src/main/jniLibs build --release -p botseat-mobile-ffi`（内置交叉编译静态 `libopus`）。
   - **iOS**：`cargo build --release --target aarch64-apple-ios -p botseat-mobile-ffi` 与 `aarch64-apple-ios-sim`，通过 `xcodebuild -create-xcframework` 打包主库与面向 Share Extension / Notification Service Extension 的精简 C-ABI 静态库子集。

#### 2.3.2 增量事件流与离线发件箱对账流程

1. 认证成功后，Rust Core 立即向界面发射本地加密库缓存的目录快照（`< 100ms` 首屏可见），并行拉取 `/api/v0/client-bootstrap` 与 `/api/v0/events?after=<cursor>`。
2. SSE 收到每条 `ProductEvent` 后，在单一 SQLite 事务内完成投影更新与 `cursor = sequence` 原子写入；若网络代理拦截 SSE 或连续握手失败 2 次，自动无缝切入 `/api/v0/events/poll?after=<cursor>&waitMs=25000`（单批至多 64 条），网络恢复后按指数退避（`1s → 2s → 4s → 8s → 16s → 30s` 上限 + 随机抖动）尝试回升 SSE。
3. 当收到 `topic = "snapshot.required"` 时，清空易失投影表、重新执行 bootstrap 全量快照拉取并重置游标，本地未发出的草稿与 `outbox_items` 完整保留不受影响。
4. 用户发送消息时，Rust Core 立即生成 UUIDv7 `clientId`（Delivery Nonce），先落 `outbox_items(state = pending)` 并立即投影至 `ChatMessageStream`；发送成功回执或事件流携带相同 `clientId` 到达时原子合并为同一条逻辑消息，绝不出现重复气泡。

#### 2.3.3 实时语音 Opus 全双工链路

1. 用户在单聊或群聊（最多 6 名成员）点击实时语音，Flutter 请求权限（麦克风 + Android 12+ `BLUETOOTH_CONNECT`），Android 启动 `LiveVoiceForegroundService`，iOS 配置 `AVAudioSession(category: .playAndRecord, mode: .voiceChat, options: [.allowBluetooth, .defaultToSpeaker])`。
2. Rust `OpusEngine` 调用 `POST /api/v0/voice/sessions` 获取短期票据，以子协议 `botseat-voice.v1` 建立 WebSocket 并发送 `hello`（声明 `splitSpeech`、`pauseOutput`、`pushToTalk`、`managedModels` 能力集）。
3. 上行路径：原生 `AVAudioEngine`/`AudioRecord` 采集 48kHz 单声道 20ms PCM（960 样本）→ 硬件 AEC/NS 预处理 → 原生音频线程直接经 `botseat_voice_ring_write_uplink` 写入 Rust 无锁 SPSC 上行环形缓冲区 → Rust 后台音频任务读取并以静态 `libopus` 编码（VOIP 模式，目标 24–32 kbps，载荷 ≤ 1,275 字节）→ 封装 18 字节大端头（Magic `0x4F56`、ver `1`、dir `1`、generation、seq、timestampMs、len）→ WS 发送；同时计算归一化 RMS 能量以 ~30fps 经 `LiveVoiceStream` 推送至 Flutter 驱动液态玻璃声纹光环。
4. 下行路径：接收 dir `2` 帧 → 校验 `generation > stopped_generation`（拦截已打断代次残帧）→ Rust `libopus` 解码为 24kHz PCM → 写入带背压保护的下行 SPSC 环形缓冲（1s 前瞻 / 2s 硬上限）→ 原生 `AudioTrack`/`AVAudioEngine` 渲染线程直接经 `botseat_voice_ring_read_downlink` 拉取播放并触发 `onAudible` 字幕音画同步事件回传 Flutter；系统来电打断或蓝牙/听筒切换时自动重置水位并清空过期代次帧。

#### 2.3.4 移动网络出口注册与公共 TCP 转发流程

1. 用户在 `NETWORK_SHARING_DETAILS` 为当前服务器开启共享，Rust Core 读取平台硬件指纹摘要，严格沿用现有**字节级 SHA-256 截断置版本位算法**派生确定性 `machineId`（`fingerprint = hex(SHA-256("botseat:host-machine:fingerprint:v1:<platform>:<raw_lower>"))`，`bytes = SHA-256("botseat:host-machine:id:v1:" + fingerprint)[0..16]`，`bytes[6] = (bytes[6] & 0x0f) | 0x50`，`bytes[8] = (bytes[8] & 0x3f) | 0x80`，跨 Kotlin/Rust/Swift 固定测试向量见 `docs/screen-and-ffi-contract.md` §2.3），首次调用 `POST /api/v0/machines/enroll`（`deviceKind = "mobile"`），将返回的 `credential` 加密落盘并记录针对 `(server_url, deployment_id)` 的显式同意状态（consent）。
2. 通过 `POST /api/v0/machines/channel/connect` 与 `GET /api/v0/machines/channel/browser-network-identity` 取得 `connectionId` 与 `deploymentId` 后，升级 `/api/v0/machines/channel/browser-network` WebSocket。
3. Rust `EgressEngine` 每 2 秒续租一次（6 秒未续租即进入不可用态）；收到与当前 `route_epoch` 匹配的 `Open` 帧时，先规范化主机名并执行异步 DNS 解析，对**全部返回 IP** 逐一执行公共单播策略校验（拒绝 IPv4/IPv6 loopback、`10/8`、`172.16/12`、`192.168/16`、`169.254/16`、`100.64/10`、`fc00::/7`、`fe80::/10`、多播、未指定地址及云 metadata `169.254.169.254`）；全部合规后建立 TCP 连接（15 秒超时），按单流 128/256 KiB 窗口、单帧 ≤ 64 KiB、总队列 ≤ 16 MiB 转发 `Data`/`Window`/`Fin`/`Reset`。
4. 任一 `route_epoch` 变更、切网/切 VPN、用户关闭开关、退出登录或 iOS 进入后台时，Rust Core 立即销毁所有活跃 TCP socket 并拒绝任何迟到的连接回调。

#### 2.3.5 企业空间 Fail-Closed 与模型策略守卫流程

1. 登录地址页勾选“连接到企业”或解析企业邀请深链后，Rust Core 向目标 Hub 探测空间元数据并声明必选企业能力集，强制校验 `ServerKind` 与 `SpaceKind`。
2. 只要当前活动空间为 `SpaceKind::Enterprise`：
   - Rust Core 在 FFI 策略快照中下发 `hide_model_settings = true`、`can_configure_models = false`、`can_configure_image_generation = false`、`hide_voice_model_config = true`、`web_providers_policy = Hidden | ReadOnly`、`show_enterprise_readonly_token_usage = true`；
   - Flutter UI 依据该策略逐入口彻底隐藏设置中心与二级页中的 AI 模型（`/providers`）、生图（`/image-generation`）、实时语音中的自定义模型/服务商密钥配置（`/realtime-voice`）与受限网页搜索提供者写入口（`/web-providers`），且 Rust Core 内部同步拦截一切写模型、写生图、写语音模型与受限网页提供者接口调用，直接返回 `enterprise_model_managed_by_hub`；
   - 当 Hub 连续心跳失败或下发 `paused_unverified` / `revoked` / `restricted_expired` 时，`SpacePolicyStream` 切换至 `EnterprisePausedOffline` / `Blocked` 状态，冻结队列中受影响任务并在顶栏/首页展示明确企业暂停提示，**严禁自动回退个人空间或改用个人模型**。

#### 2.3.6 存量 Android / iOS 本地数据一次性可重入迁移流程

1. **Android 存量升级迁移（`com.botseat.android`）**：
   - **旧数据位置（原版 `DraftStore.kt` / `OutboxStore.kt`）**：两份 `EncryptedSharedPreferences`，主密钥为 `MasterKey`（`AES256_GCM`，Android Keystore 别名 `_androidx_security_master_key_`），键加密 `AES256_SIV`、值加密 `AES256_GCM`：
     - `conversation-drafts`：键 `<partitionHash>|<conversationId>`，值为草稿正文字符串；
     - `mobile-outbox`：键 `outbox:<partitionHash>`，值为 `List<PendingSend>` JSON，`PendingSend = {id, channelId, content, attachments: List<MessageAttachment>, failure?, replyToMessageId?}`，附件已在入队前上传。
   - **旧分区身份来源**：同目录第三份加密文件 `mobile-sessions`（原版 `AndroidCoreAdapters.kt` 的 `AndroidSecureSessionStore`），键为各空间 `accountKey`，值为 `Session` JSON，另有活动账号索引键；草稿与发件箱的键除当前 `<partitionHash>` 形式外，还兼容原版的旧形式 `server|userId`、`server|accountName`（原版 `DraftStore.kt`、`OutboxStore.kt` 的旧键回退逻辑）。迁移桥同时导出三份文件。
   - **读取方式**：新应用保留 `androidx.security:security-crypto` 依赖，由 Kotlin `LegacyStoreMigrationBridge` 用同一主密钥别名打开三份文件（同包名、同签名覆盖安装后 Keystore 密钥可用），一次性导出为明文 JSON 仅在内存中交给 Rust `migrate_legacy_android(payload)`，不落临时文件。
   - **写入规则**：Rust Core 用 `mobile-sessions` 中每个已保存空间的 `(spaceKind, server, enterpriseId, userId)` 按 `botseat-core::SpacePartitionKey` 重算分区，并按原版 `SpaceAccess.kt` 规则算出旧哈希，带哈希的键按其所属空间迁移。**没有空间信息的旧形式键只归入个人空间**（原版 `AppViewModel.kt` 的 `migrateLegacyPersonalData` 对企业会话直接跳过），三种形式完整复刻：`<server 去尾斜杠并小写>|<accountName 小写>`、`<server 去尾斜杠>|<userId>`、`<server 去尾斜杠并小写>|<userId 小写>`；同域同账号的个人空间与企业空间并存时，旧形式键不得进入企业分区。无法识别的旧分区原样暂存，待对应用户重新登录后再归入。`PendingSend.id` 作为 `clientId` 写入 `outbox_items`（已存在同 `clientId` 则跳过），草稿仅在目标分区该会话无新草稿时写入；每个分区写入后记检查点 `migration_checkpoints(source, partition, done_at)`，中断重启从未完成分区继续；全部完成写标记 `migration-android-v1`。
   - **旧数据保留**：迁移不删除旧 `SharedPreferences` 文件；新版本运行 2 个版本周期后再按发布说明清理。
   - **真机验证前提**：旧版与新版必须同 `applicationId`、同签名证书（Debug 验证使用原版 `com.botseat.android.debug` 与同一 debug keystore 构建旧包）。
2. **iOS 存量升级迁移（`dev.botseat.mobile`，构建号 `≥ 68`）**：
   - **位置与文件名**：根目录 `Library/Application Support/BotSeat/`（原版 `SavedBotDirectory.swift`）。原版 `Persistence.swift` 的 `DiskStore` 文件名 = 标准 Base64 编码分区哈希后把 `/` 换成 `_`、`+` 换成 `-`，**保留 `=` 填充**，截取前 180 字符，再加 `.json`；同名 `.attachments/` 目录存放暂存附件，文件名为 `StagedFile.id`（UUID）。迁移桥按此规则枚举，不靠文件名反推哈希，而是读 JSON 后用会话分区对上。
   - **草稿与发件箱字段**：`SavedState.drafts: [String: Draft]`（`text`、`attachments`、`stagedFiles`、`replyTo`、`isFork`、`widgetSelections`、`widgetCustomAnswers`）；`SavedState.outbox: [PendingSend]`（`input.clientId`、`channelId`、`createdAt`、`failure`、`deliveryUnconfirmed`、`stagedFiles`、`uploadedFileIDs`、`draftKey`）。
   - **迁移规则**：Swift `LegacyStoreMigrationBridge` 读取 JSON 交给 Rust `migrate_legacy_ios(payload)`；被引用的暂存附件先复制进新附件缓存（按 `StagedFile.id` 去重），复制成功后才写入草稿/发件箱并提交该分区检查点；`deliveryUnconfirmed = true` 的待发消息迁移后先按 `clientId` 调 `message-deliveries` 对账再决定是否重发，`uploadedFileIDs` 原样保留以免重复上传。其余规则同 Android（`clientId` 去重、新草稿优先、检查点可重入、标记 `migration-ios-v1`、不删除源文件）。
   - **钥匙串**：会话服务 `dev.botseat.mobile.swift.session` 下的账号为 `current`（最早单槽旧格式）、`active-partition`（活动分区哈希）、`partition:<hash>`（各分区 `SessionRecord` JSON）；网络出口服务 `dev.botseat.mobile.swift.network-provider` 下的账号为 `machine-id`（持久化 UUID）、`credential:<server>|<machineId>`、`consent:<server>|<deploymentId>`。硬件指纹由 `machine-id` 现算（`botseat:host-machine:fingerprint:v1:ios:<machineId 小写>` 的 SHA-256），不单独存储。迁移把这些条目幂等搬到新 App Group 共享访问组；**已有 `machine-id` 的设备永久沿用该 ID**，只有全新安装才按 §2.3.4 派生，与需求 8.1 一致；凭据按原版 `MobileNetworkProvider.swift` 的逻辑处理——当前服务器有凭据先恢复，无凭据或凭据失效时用同一 `machine-id` 重新 `enroll`；`consent` 同部署共享授权一并迁移。

#### 2.3.7 服务端控屏兼容端点（需求 10.1）

原版服务端（`OutcomeGo/apps/server/src/routes/bot.ts`）向移动端提供 7 个控屏端点。Rust 服务端已有 `takeover`、`clipboard`、`vnc`、`vnc-ticket`，缺 5 个；已有的 `takeover`、`clipboard` 与原版客户端也不完全兼容。实现位于 `crates/botseat-server/src/spec007/screen_routes.rs`（沿用同文件的 `reqwest` 转发方式），方案如下：

| 端点 | 行为（对齐原版） | Rust 实现 |
| --- | --- | --- |
| `GET /api/bots/{bot_id}/screen` | 返回原版 `ScreenStatusView` 的移动端子集 | 代理 `GET /v1/screens/{bot_id}` 后**显式构造状态 DTO**（见下），不原样透传 |
| `GET /api/bots/{bot_id}/screen/frame` | 最新一帧图像，`content-type` 透传（缺省 `image/png`），`cache-control: no-store, max-age=0` | 代理 `GET /v1/screens/{bot_id}/frame` |
| `GET /api/bots/{bot_id}/screen/stream` | `multipart/x-mixed-replace; boundary=botseat-frame` 连续帧，`cache-control: no-store`、`x-accel-buffering: no`，客户端断开即停止 | `computer` 的 `/v1/screens/{bot_id}/stream` 每次只返回一帧（一个 JPEG 分段）就结束，因此**由服务端循环拉取**（约每 250 ms 一次）并原样拼接分段，客户端断开时响应体被丢弃、循环随之停止；首次上游 `404` 返回 `501`，其他失败返回 `503`；不改 `computer` |
| `POST /api/bots/{bot_id}/screen/actions` | 控屏动作；`controlId`、`generation` 在顶层，或原版的无凭据旧式接管 | 见下“动作租约规则”；上游错误统一转成服务端 `{error: {code, message}}` 格式（如 `409 stale_control_generation`） |
| `POST /api/bots/{bot_id}/screen/pause` | `{"paused": bool}`，返回状态 DTO | 先 `GET /v1/screens/{bot_id}` 确保会话存在（`computer` 只在已有会话上记录暂停），再代理 `POST …/pause`；若上游仍未返回会话则 `409 screen_control_rejected`，不误报成功 |
| `POST /api/bots/{bot_id}/screen/takeover`（已有，改造） | 原版移动端把响应当作新状态读取 `humanTakeover` | 转发后再取一次会话，返回“状态 DTO + 上游租约视图（`controlSession` 完整对象、`ignored`）”的合并结果；桌面端读取的 `controlSession.generation` 不变 |
| `POST /api/bots/{bot_id}/screen/clipboard`（已有，改造） | 原版 Android 发送 `{action: "paste", text}` | 缺少 `operation` 时把 `action` 改名为 `operation` 再转发 |

- **状态 DTO（移动端子集，不是完整 `ScreenStatusView`）**：`botId`；`state`（上游成功且 `liveX11 = true` 为 `ready`，否则 `starting`；机器人 `failed` 为 `failed`）；`width`、`height`；`display`（由 `":N"` 解析为数字，未知为 `-1`）；`humanTakeover`（= 上游 `controlSession.active`）；`controlPending`（取自上游 `controlSession.controlPending`）；`controlSession`（有控制者时为 `{id, generation}`，否则 `null`）；`controlGeneration`（当前代次，新增字段，供新客户端发起接管）；`agentInputPaused`（= 上游 `agentPaused`）；`apps`（固定 `["chromium","thunar","terminal"]`，与原版 `pendingView` 一致，`computer` 不提供此字段）。机器人未激活时返回原版 `pendingView` 同款占位视图，不访问 `computer`。原版的 `viewerUrl` 与浏览器能力字段移动端未读取，不返回。**不得返回** `viewerPassword`、`rfbPort`、`viewerPort`、`browserDebugPort`、`browserProfileDir`、`slot` 等内部字段；远程画面继续走现有一次性 `vnc-ticket`。
- **动作租约规则**：经此接口的动作都来自人，绝不以“无凭据”转发（`computer` 会把它当作机器人输入，绕过人工接管租约）。
  1. 顶层带 `controlId`：必须同时带 `generation`，否则 `400 invalid_screen_control`；转成嵌套 `control: {controlId, generation}`。
  2. 不带 `controlId`：先查当前会话，若控制者是原版无凭据接管留下的 `__legacy__`，按其当前代次构造 `control`（原版 iOS/Android 的“接管 → 打开应用/输入 → 释放”流程依赖这一点）；否则返回 `409 screen_control_required`。
  3. 已带嵌套 `control` 的新客户端请求原样转发。
- 守卫：与同文件 `post_screen_takeover` 相同的登录、机器人所有者与企业空间守卫；不新增数据库表。
- 测试：`bash scripts/test-db.sh -p botseat-server --test spec014_screen_compat`（默认参数只跑 `botseat-db`）。模拟 `computer` 用例验证状态 DTO 不含内部字段、占位视图、他人机器人 `403`、单帧、同一连接收到多帧、断开后上游不再被拉取、暂停；进程内真实 `computer` 路由用例验证无租约 `409`、显式租约有效/过期代次/错误控制者/缺代次、旧式接管后动作可用、剪贴板 `action → operation`、暂停持久化。真实链路用远端调试专用 `computer`（`http://10.255.0.45:28790`）跑同文件的 `--ignored` 用例：真实 X11 帧、同一连接多帧且画面变化、四种租约情况、暂停/恢复。
- 其余缺口端点（复制机器人、附件转发/保存、插件机器人授权/启用/模式/按账号授权、演示图片、会话校验）在功能所在阶段处置，处置结果登记在 `docs/screen-and-ffi-contract.md` §4.2。

---

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7、8、9

- `LiquidGlassSurface` / `LiquidGlassCapsule` / `LiquidGlassSheet`（`apps/mobile/lib/design_system`）：基于 Impeller 自定义折射 Fragment Shader 与 `BackdropFilter` 的液态玻璃核心渲染组件群。
- `BotSeatHaptics`（`apps/mobile/lib/design_system/haptics.dart`）：跨平台 9 级触觉语义播放器与前台/偏好门禁控制器。
- `MobileCoreRuntime`（`crates/botseat-mobile-ffi/src/runtime.rs`）：持有全局 `tokio` 运行时、空间分区加密存储、HTTP/SSE/WS 引擎与全部 `StreamSink` 分发器。
- `OpusVoiceEngine`（`crates/botseat-mobile-ffi/src/voice/`）：静态编译 `libopus` 封装、18 字节二进制帧编解码、能量 VAD、代次停止守卫与回环背压缓冲。
- `MobileEgressAdapter`（`crates/botseat-mobile-ffi/src/egress.rs`）：轻量生命周期与移动前后台适配包装层，**直接复用 `crates/botseat-host-bridge::browser_network::BrowserNetworkProviderEngine` 唯一纯 Rust 实现**（零重复实现 `botseat-browser-network.v1` 64 路 Mux、2s/6s 租约、Route Epoch Fencing 与 Public-Only 拨号器，对齐 `Spec 013`）。
- `UpdateManifestVerifier`（`crates/botseat-mobile-ffi/src/update.rs`）：ECDSA P-256 更新清单规范载荷验签与 APK SHA-256 / 证书指纹双重核验器。

---

### 3.2 iOS 26 液态玻璃视觉体系与 Impeller 120fps 渲染设计

覆盖需求：2、9、非功能需求 1、非功能需求 3

#### 3.2.1 Impeller 120fps 渲染管线与 GPU 预算红线

1. **渲染引擎配置**：
   - iOS 端默认并锁定 Impeller Metal 后端，启用 `CADisableMinimumFrameDurationOnPhone = true` 解锁 ProMotion 120Hz 刷新率；
   - Android 端默认启用 Impeller Vulkan 后端（API 29+ 主流 GPU），在缺少稳定 Vulkan 驱动的旧设备自动回退 Impeller OpenGLES，并在启动阶段通过 `flutter_displaymode` 协商屏幕最高刷新率（90Hz / 120Hz）。
2. **硬性 GPU 同屏实时模糊预算**：
   - **同屏活跃的实时 `BackdropFilter` / 折射 Shader 表面严格 `≤ 3` 个**（典型组合：顶部悬浮胶囊栏 1 个 + 底部悬浮输入/导航胶囊 1 个 + 当前弹窗/弹性 Sheet 或迷你语音胶囊 1 个）；
   - 严禁在 `ListView.builder` / `SliverList` 的单个消息气泡、会话列表行、Outcome 卡片上使用实时 `BackdropFilter`！列表级元素统一采用 `GlassTier.subtle` / `GlassTier.card` 的静态光学近似层（多层半透明渐变填充 + 1px 顶部镜面高光描边 + 微弱内阴影），在 120Hz 滚动下保持 `0` 额外离屏模糊 Pass；
   - 实时模糊表面必须使用 `ClipRRect` 紧致裁剪并配置 `BackdropGroup`（Flutter `3.27+` 共享背景快照原语），使同一层级的多个并排胶囊（如顶栏左返回圆钮 + 中间标题胶囊 + 右侧语音圆钮）**共享单次底层背景采样**，GPU 开销直降 60%+。

#### 3.2.2 液态玻璃折射 Fragment Shader 与 `BackdropFilter` 四层分层规范

为还原 iOS 26 Liquid Glass 独有的“透镜边缘折射 + 液态光泽边缘 + 通透内芯”质感，系统将每个活跃悬浮玻璃组件划分为 **4 层光学合成栈**：

```mermaid
flowchart BT
    L0["底层内容画布 (Focus Canvas / 对话流 / 列表 / 柔和环境光晕)"]
    L1["层 1：BackdropFilter 共享背景高斯模糊 (sigma = 18..28, TileMode.mirror)\n+ ColorFilter 轻微提亮饱和度 (Saturation 1.18x)"]
    L2["层 2：Custom GLSL Fragment Shader (shaders/liquid_glass.frag)\n圆角矩形 SDF 计算边缘厚度 -> 径向折射畸变 + 微弱 RGB 色散边缘 + 顶部入射镜面高光"]
    L3["层 3：自适应半透明染色面 (Tint Surface, 随深/浅色与强调色动态调节 Alpha)"]
    L4["层 4：1px Fresnel 渐变镜面描边 (顶边强高光 -> 侧边柔和 -> 底边环境反光) + 柔和环境投影"]

    L0 --> L1 --> L2 --> L3 --> L4
```

- **GLSL Fragment Shader 核心算法设计（`apps/mobile/shaders/liquid_glass.frag`）**：
  - 入口 uniforms（与 `docs/screen-and-ffi-contract.md` §3.1 严格 1:1 对齐，全部几何量统一物理像素单位）：
    - `uBackgroundTex (sampler2D)`（经 Flutter `ImageFilter.shader` / `BackdropFilter` 传入的已模糊背景采样纹理输入）
    - `uSize (vec2)`（物理像素尺寸 `logicalSize * uDpr`）、`uDpr (float)`（设备像素比 `devicePixelRatio`）
    - `uRadius (float)`（物理像素圆角半径 `logicalRadius * uDpr`）、`uRimWidth (float)`（物理像素边缘折射厚度带，默认浅色 `11.0 * uDpr` / 深色 `12.0 * uDpr`）
    - `uRefractionStrength (float)`（`0.018` 浅 / `0.024` 深）、`uChromaticAberration (float)`（`0.0020` 浅 / `0.0028` 深）
    - `uSpecularAngle (float)`（入射光弧度，默认 `-0.7854` 即 `-45°`）、`uRimHighlightAlpha (float)`（`0.88` 浅 / `0.26` 深）
    - `uTintColor (vec4)`、`uIsDark (float)`（`0.0` 浅 / `1.0` 深）、`uPressBoost (float)`（`0.0 .. 1.0` 按压瞬态高光增亮系数）；
  - 通过标准圆角矩形有向距离场（Rounded Box SDF，物理像素坐标）计算任意像素到玻璃边缘的法线向量 `N` 与归一化边缘深度，**严格使用 GLSL 标准递增边界**避免 `edge0 > edge1` 未定义行为：
    `edgeFactor = 1.0 - smoothstep(0.0, uRimWidth, -sdf);`
  - 仅在边缘折射带（`edgeFactor > 0.0`）沿法线方向对 `uBackgroundTex` 施加微小非均匀 UV 折射偏移与极其克制的 RGB 通道分离（避免“彩虹脏边”），内部中心区域保持近乎 1:1 清晰透视以保证文字极高可读性；
  - 叠加基于 `uSpecularAngle` 与边缘法线点积的 **Fresnel 镜面边缘高光（Specular Rim）**，在按钮按压或手势拖动时随 `uPressBoost` 动态增亮高光，呈现真实液态水滴张力感。
- **四级玻璃材质层级表（`GlassTier`）**：

| 层级枚举 | 典型使用场景 | 渲染管线 | 模糊 Sigma | 圆角半径 | 投影策略 |
| --- | --- | --- | --- | --- | --- |
| `GlassTier.subtle` | 会话行、消息代码卡、表单分组内嵌底板 | 静态半透明渐变 + 0.5px 发丝高光（无实时模糊） | `0`（零 Pass） | `14–16 dp` | 无投影 |
| `GlassTier.card` | Outcome 卡片、决策卡片、插件卡片、设置分组容器 | 静态双层光学底色 + 1px Fresnel 渐变描边 | `0`（零 Pass） | `20–24 dp` | 极柔环境微影（`alpha 0.06`） |
| `GlassTier.floating` | 顶部悬浮胶囊、底部导航/输入胶囊、迷你语音药丸、悬浮操作按钮 | `BackdropGroup` + 实时模糊 + `liquid_glass.frag` 折射 Shader | `22`（浅）/ `26`（深） | `999 dp`（胶囊）或 `28 dp` | 双层弥散影（近影 + 远环境影） |
| `GlassTier.overlay` | 弹性底部 Sheet、确认弹窗、下拉玻璃菜单、全屏语音面板 | 独立实时模糊 + 高不透明度防透字染色 + 折射顶边高光 | `28`（浅）/ `32`（深） | `30–34 dp` | 强空间分层影 + 背景压暗 Scrim |

#### 3.2.3 悬浮胶囊导航栏与滚动边缘羽化

1. **顶部悬浮液态胶囊栏（Floating Capsule Top Bar）**：
   - 采用 SafeArea 顶部悬空布局（距状态栏底留白 `6–8 dp`），左右两侧独立圆形液态玻璃按钮（`44×44 dp`，共享 `BackdropGroup`）与居中标题/状态药丸组成，摒弃传统通栏硬边 AppBar 与横线分割。
   - 当页面向下滚动超过 `16 dp` 时，顶部标题药丸通过物理弹簧平滑微缩（`scale 1.0 → 0.94`）并略微提升背板不透明度以保证文字清晰；顶部与底部列表边缘均包裹 `ShaderMask` 渐隐遮罩（顶部 `20 dp`、底部 `28 dp` 线性 Alpha 羽化），使消息与卡片自然流经悬浮胶囊之下。
2. **底部悬浮主胶囊与自适应对话输入器（Morphing Capsule Composer）**：
   - 在目录页与 Outcome 工作台底部，提供悬浮液态玻璃分段胶囊栏（`FloatingGlassTabCapsule`，内含滑动高亮“水滴指示器”以物理弹簧跟随指尖/点击平滑形变拉伸再回弹）；
   - 在聊天页底部，复用 `ChatComposer` 几何契约：未聚焦且无草稿/附件时呈紧凑单行胶囊（左附件圆钮 + 中输入框 + 右语音/发送圆钮）；聚焦、有文本、有引用回复或待发送附件时，以 `SpringDescription(mass: 1.0, stiffness: 380, damping: 30)` 平滑垂直形变展开为圆角玻璃面板（`radius: 26dp`）并显露下方独立操作栏与字数/停止按钮。

#### 3.2.4 弹性物理 Sheet 与对称手势空间转场

1. **弹性物理 Sheet（`LiquidGlassSheet`）**：
   - 继承自定制路由，弹出时背后主页面同步轻微后退微缩（`scale: 1.0 → 0.955`、`borderRadius: 0 → 24dp`、微暗 `scrim: alpha 0.28`），还原 iOS 26 空间景深层次；
   - 支持多档位吸附（如 `0.45` / `0.78` / `0.94` 屏高）、超拉橡胶阻尼（Overscroll Rubber-Banding）及跟手滑动速度惯性关闭；顶部内嵌 `36×4.5 dp` 液态胶囊指示条，拖动时随速度微变宽并触发 `HapticEffect.Soft`。
2. **空间景深 Push/Pop 与目录对称抽屉手势**：
   - 普通页面推入使用 `SpatialDepthPageTransition`（前页轻微缩小 `0.96` 并降暗，新页从右滑入伴随微弱弹性减速，支持 iOS 原生边缘右滑返回与 Android 预测性返回手势 Predictive Back）；
   - 目录页（`DIRECTORY`，非搜索态）水平拖拽手势与现有 Android 交互 100% 一致：
     - **向右拖 ≥ `72 dp`**（或松手速度 `> 600 dp/s`）：对称抽屉滑入设置页（`SETTINGS`），设置页根部向左滑返回目录；
     - **向左拖 ≥ `72 dp`**（或松手速度 `> 600 dp/s`）：对称抽屉滑入 Outcome 工作台（`OUTCOMES`），工作台根部向右滑返回目录；
     - 拖过阈值瞬间触发一次 `HapticEffect.Selection` 确认手感。

#### 3.2.5 明暗自适应双模式色彩与强调色令牌

视觉基准为原版 iOS（`NativeDesign.swift`）的单色调设计与 §3.5 定稿原型：画面以黑白灰为主，彩色只出现在机器人头像、状态点与少量强调激活态。支持 `Appearance`（`System` / `Light` / `Dark`）与 4 种强调色（`Black` / `Blue` / `Purple` / `Green`，默认 `Black`）瞬时切换。

**基础令牌（直接取自原版 `NativePalette`，浅色 / 深色）**：

| 令牌 | 浅色 | 深色 | 用途 |
| --- | --- | --- | --- |
| `background` | `#FCFCFC` | `#141414` | 主画布 |
| `surface` / `assistant` | `#F2F2F2` | `#202020` | 助手气泡、输入框底、次级面 |
| `text` | `#000000` | `#FFFFFF` | 正文 |
| `muted` | `#8E8E8E` | `#8E8E93` | 次级文字 |
| `faint` | `#BFBFBF` | `#666666` | 三级文字、占位 |
| `user` | `#1C1C1C` | `#FFFFFF @ 0.18` | 用户气泡 |
| `separator` | `#E4E4E4` | `#343434` | 分隔线 |
| `link` / `chatInsertion` | `#016CEC` | `#016CEC` / `#395FF1` | 链接与输入光标 |
| `settingsBackground` / `settingsSurface` / `settingsBorder` | `#F2F2F7` / `#FFFFFF` / `#E4E4E8` | `#1C1C1C` / `#272629` / `#333235` | 设置分组页 |
| `inboxUnread` | `#0E6DD2` | `#0E6DD2` | 未读点 |
| `receiptCheck` | `#347D5B` | `#559978` | 完成/回执 |
| `danger` | `#C83A3A` | `#F48182` | 危险操作 |

- **信息密度与排版规范（高密旗舰基准，强制约束真实 Flutter App 实现）**：
  - 面向当前主流 6.7″–6.9″ 旗舰屏（iPhone `440×956 pt` / `1320×2868 px`、Android `412×915 dp` / `1236×2745 px`）采用紧凑高信息密度设计，禁止按“系统放大显示”式大留白排布：
  - 顶栏悬浮胶囊高 `44 dp`、底栏悬浮胶囊高 `48 dp`（底部 Tab 胶囊 `54 dp`）、页面左右边距 `16 dp`、卡片/分组外距 `14 dp`；
  - 字号阶梯：大标题 `28 sp`、顶栏标题 `15.5 sp`、列表主标题 `14.5–15 sp`、正文/消息 `14–14.5 sp`、次级说明 `12–13 sp`、角标/徽章 `10.5–11.5 sp`（支持系统动态字体缩放并做合理上限保护）；
  - 列表行密度：会话行头像 `42 dp` / 行垂直内边距 `8 dp`、置顶区一行 5 列（头像 `48 dp`）、设置分组行 `minHeight: 44 dp`，全页面所有可点击控件保持最小 `44×44 dp` 触控热区。

下述 Obsidian / Ceramic 玻璃参数作用于悬浮玻璃层，不改变上表的画布与文字颜色：

- **深色模式 · Obsidian Liquid Glass（黑曜石液态玻璃）**：
  - 主画布采用中性无蓝偏黑曜石底色（`#0B0B0D` ～ `#121214`），避免 OLED 脏灰；
  - `GlassTier.floating` 底色 `#242428 @ 0.56` + 顶部镜面高光 `#FFFFFF @ 0.26` → 侧边 `#FFFFFF @ 0.10` → 底部环境反光 `#FFFFFF @ 0.05`；
  - 正文主色 `#F5F5F7`，次级 `#A1A1AA`，三级 `#71717A`；AI 回复区采用无框轻排版保证零压迫感。
- **浅色模式 · Ceramic Liquid Glass（陶瓷通透液态玻璃）**：
  - 主画布采用温暖微灰陶瓷白（`#F4F5F8`）配极克制环境微光晕；
  - `GlassTier.floating` 底色 `#FFFFFF @ 0.68` + 顶部纯白镜面高光 `#FFFFFF @ 0.92` → 侧边 `#FFFFFF @ 0.45` → 底部 `#000000 @ 0.08` 柔和勾边；
  - 正文主色 `#111318`，次级 `#525866`，三级 `#878E9B`。
- **强调色动态染色**：强调色（黑 / 蓝 `#1769E0`/`#60A5FA` / 紫 `#7B4FD1`/`#A78BFA` / 绿 `#1A7F54`/`#34D399`）作用于用户消息气泡、胶囊激活水滴指示器、主按钮、脉冲活跃态与极轻微的环境光晕，确保文字对比度在全部 8 种（2 明暗 × 4 强调色）组合下均 ≥ `4.5:1`。

#### 3.2.6 可访问性降级开关与低端机回退矩阵

建立统一运行时渲染等级枚举 `GlassQualityMode`，由“系统无障碍设置 + 应用内手动开关 + 设备能力探测”三源联合决策：

| 渲染等级 | 触发条件 | 光学渲染行为 | 动效行为 |
| --- | --- | --- | --- |
| `LiquidFull`（完整液态玻璃） | Impeller Metal/Vulkan 可用 + 未开启降级/省电/无障碍透明降级 | 开启 `BackdropGroup` + 实时模糊 + `liquid_glass.frag` 折射高光 | 完整 120fps Spring 物理形变与景深转场 |
| `FrostedLite`（轻量化雾面降级） | 低端 GPU / Android OpenGLES 兼容回退 / 系统低电量模式 | 关闭自定义折射 Shader，保留单层低 Sigma（`12`）高斯模糊 + 1px 静态高光描边 | 简化曲线动效，取消背景缩放景深 |
| `SolidAccessible`（高对比度无障碍降级） | 系统开启 `reduceTransparency` / `highContrast`，或用户手动开启设置项 **“降低液态玻璃透明与动效”** | 完全关闭实时模糊与折射，悬浮胶囊/Sheet 切换为高不透明度陶瓷/石墨实色面板（`alpha 0.96–1.0`）+ 高对比度 1.5px 清晰轮廓线 | 系统 `disableAnimations` 开启时切换为纯淡入淡出（`< 100ms`）或零动画即时状态切换 |

#### 3.2.7 跨平台 9 级触觉反馈规范

保持与现有移动端的 9 级语义词表 100% 一致，受唯一门禁 `HapticPolicy.allows(userPrefEnabled, appLifecycleResumed)` 保护（后台异步到达绝不震动）：

| `HapticEffect` 语义 | 典型触发场景 | iOS 原生实现 | Android 原生实现 |
| --- | --- | --- | --- |
| `Selection` | 胶囊分段切换、目录抽屉越过 72dp 阈值、日期/选项滚动刻度 | `UISelectionFeedbackGenerator.selectionChanged()` | API 34+ `SEGMENT_TICK` / 否则 `CLOCK_TICK` |
| `Soft` | 弹性 Sheet 吸附、输入胶囊展开/折叠、滚动到底部按钮显现 | `UIImpactFeedbackGenerator(style: .soft)` | `CLOCK_TICK` |
| `Light` | 普通玻璃按钮点按、菜单项点击、语音按住说话抬起 | `UIImpactFeedbackGenerator(style: .light)` | `VIRTUAL_KEY` |
| `Rigid` | 虚拟键盘按键、代码复制、停止生成按钮点击 | `UIImpactFeedbackGenerator(style: .rigid)` | `KEYBOARD_TAP` |
| `Medium` | 发送消息、开启/暂停人工动作、启动/接管 VNC 控制权 | `UIImpactFeedbackGenerator(style: .medium)` | `CONTEXT_CLICK` |
| `Heavy` | 长按弹出上下文菜单、强制终止运行、取消目标确认 | `UIImpactFeedbackGenerator(style: .heavy)` | `LONG_PRESS` |
| `Success` | 登录成功、合同批准、决策裁决提交、验收通过、插件安装完成 | `UINotificationFeedbackGenerator(.success)` | API 30+ `CONFIRM` / 否则 `VIRTUAL_KEY` |
| `Warning` | 企业断连暂停提示、网络共享租约降级、接近长度上限 | `UINotificationFeedbackGenerator(.warning)` | `LONG_PRESS` |
| `Error` | 鉴权失败、更新签名验签失败、表单校验拦截、请求拒绝 | `UINotificationFeedbackGenerator(.error)` | API 30+ `REJECT` / 否则 `LONG_PRESS` |

---

### 3.3 Rust Core（`crates/botseat-mobile-ffi`）数据结构与 FFI 接口契约

覆盖需求：1、3、4、5、6、7、8、9（完整 FFI 函数签名表见 `docs/screen-and-ffi-contract.md` §2）

#### 3.3.1 核心 FFI 数据结构

1. **`MobileSpaceSession`（空间与会话视图模型）**

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `space_partition_key` | `String` | 是 | 全端统一空间分区键：`hex(SHA-256("<spaceKind>\|<normalizedServerOrigin>\|<enterpriseIdOrPersonal>\|<userId>"))`（严格对齐 `Spec 011`，含 `origin + enterprise + user`，杜绝同服换号或同企换人串缓存/草稿） | 决定加密库独立目录与分库 |
| `server_url` | `String` | 是 | 规范化服务端或 Hub 基地址 | 合法 HTTP/HTTPS URL |
| `space_kind` | `SpaceKind` | 是 | `Personal \| Enterprise` | 复用 `botseat-core` |
| `user_id` | `String` | 是 | 当前登录用户唯一标识 | 纳入分区键哈希输入 |
| `enterprise_id` / `enterprise_name` | `Option<String>` | 否 | 企业 ID 与名称（仅企业空间） | `enterprise_id` 纳入分区键哈希输入 |
| `connection_state` | `EnterpriseConnectionState` | 是 | `SignedOut \| ProbingAndGating \| Blocked \| EnterpriseOnline \| EnterprisePausedOffline` | 企业断连 Fail-Closed |
| `model_policy` | `SpaceModelPolicy` | 是 | `{ hide_model_settings, can_edit_models, can_edit_image_gen, hide_voice_model_config, web_providers_policy, readonly_token_usage }` | 企业空间逐入口强制锁定 |

2. **`OutboxMessageEntry`（离线耐用发件箱条目）**

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `client_id` | `String` | 是 | UUIDv7 幂等 Delivery Nonce | 主键，服务端去重依据 |
| `space_id` | `String` | 是 | 所属空间分区 | 严禁跨空间补发 |
| `channel_id` | `String` | 是 | 目标频道/私聊 ID | — |
| `content` | `String` | 是 | 消息正文 | — |
| `attachment_refs` | `Vec<LocalAttachmentRef>` | 是 | 待上传/已获 SHA-256 附件列表 | 断点复用 SHA-256 |
| `reply_to_message_id` | `Option<String>` | 否 | 引用回复消息 ID | — |
| `status` | `OutboxStatus` | 是 | `Pending \| Uploading \| Sending \| FailedRetryable \| FailedTerminal \| Reconciled` | 严格单向收敛 |

3. **`VerifiedUpdateManifest`（Android ECDSA 签名更新清单）**

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `version` | `String` | 是 | 语义化版本号 | 正则 `^\d+\.\d+\.\d+(?:-[A-Za-z]+\.\d+)?$` |
| `version_code` | `i64` | 是 | Android 递增构建号 | `> 0` 且需高于当前已装版本 |
| `application_id` | `String` | 是 | 目标包名 | 必须精确匹配当前安装 `applicationId` |
| `apk_url` | `String` | 是 | APK 下载地址 | 必须为 `https://` |
| `size_bytes` | `i64` | 是 | APK 精确字节数 | `> 0` |
| `sha256` | `String` | 是 | APK 文件 SHA-256（64 位十六进制） | 下载后 Rust Core 逐字节核验 |
| `certificate_sha256` | `String` | 是 | 签名证书 SHA-256（64 位十六进制） | 安装前由 Android 核验与清单一致 |

#### 3.3.2 `flutter_rust_bridge` v2 异步接口契约分组

- **引导与空间管理**：`mobile_init`、`probe_server(url, connect_to_enterprise)`、`sign_in`、`sign_out`、`switch_saved_space(space_id)`、`parse_deep_link(raw_url)`；
- **同步与聊天**：`subscribe_projections`、`subscribe_channel_messages(channel_id)`、`load_channel_history(channel_id, before_seq)`、`send_message_optimistic`、`retry_outbox_item`、`stop_channel_branch`、`submit_message_widget`、`save_draft`、`upload_attachment`、`transcribe_audio`；
- **Outcome、例行任务、资料与记忆**：`outcome_list`、`outcome_inbox`、`outcome_create_plan`、`outcome_poll_plan`、`outcome_create`、`outcome_detail`、`outcome_submit_revision`、`outcome_approve_revision`、`outcome_run_or_cancel`、`outcome_work_item_transcript`、`outcome_submit_review`、`outcome_adopt_prereview`、`outcome_rework`、`decision_resolve_or_withdraw`、`human_work_item_action`、`outcome_knowledge_search_read`、`explore_list_create_propose_discard`、`routine_crud_and_control`、`bot_memory_and_library_ops`；
- **插件中心**：`plugin_catalog_and_installed`、`plugin_detail_and_connections`、`plugin_install_uninstall`、`plugin_connection_oauth_or_qr`、`plugin_workspace_sources_skills_drafts_mcp`；
- **实时语音与 VNC**：`voice_start_session`、`voice_stop_session`、`voice_set_input_mode`、`voice_barge_in`（PCM 上下行音频热路径经 C-ABI `botseat_voice_ring_{write_uplink,read_downlink,release}` 原生直连 Rust 环形缓冲，不走 Dart `StreamSink`）、`vnc_request_ticket`、`vnc_request_control_lease`、`vnc_release_control_lease`；
- **移动网络出口、推送与更新**：`egress_enable_or_disable`、`egress_on_network_changed`、`egress_on_lifecycle_changed`、`register_push_device`、`update_notification_presence`、`verify_android_update_manifest`、`verify_downloaded_apk_sha256`、`server_update_status_and_trigger`（对接 `/api/v0/system/update`）、`server_update_channel_get_and_set`（对接 `/api/v0/system/update-channel`）。

#### 3.3.3 平台原生通道、iOS Share Extension 与 Notification Service Extension 轻量化边界

- **原生硬件插件（`MethodChannel` / `EventChannel` + C-ABI 音频直连）**：仅承载 Dart/Rust 无法直接调用的 OS API（iOS Keychain / Android EncryptedSharedPreferences + Keystore 包装密钥、原生低延迟音频采集播放直连 Rust 无锁环形缓冲、相机/系统文件选择器、APNs/FCM 令牌与通知点击回调、Android `LiveVoiceForegroundService` / `MessageSyncForegroundService` / `NetworkProviderForegroundService`、Android `PackageInstaller`、本地文档预览桥接）。
- **iOS Share Extension（精简独立链接目标 + 流式上传 + App Group 回收）**：严禁假设固定“120 MB 系统内存上限”或启动 Flutter Engine。Share Extension 作为独立极简 SwiftUI 扩展目标，仅静态链接最小化 C-ABI 子集，通过 App Group 共享目录读取当前空间索引，对图片与大文件采用**分块流式上传**（绝不将整文件读入内存）；投递完成、失败或取消后立即删除 App Group 临时文件，主 App 每次启动同时清扫超过 24 小时的孤儿临时文件，并以真机分享大文件 Instruments 峰值内存作为上线验收门禁。
- **iOS Notification Service Extension（首期保留）**：首期保留原生轻量通知服务扩展（同样仅链接最小原生/C-ABI 子集，不启动 Flutter Engine），负责远程推送富内容解码、消息摘要本地化与附件缩略图下载，并在系统时间窗口内完成安全降级回退。

---

### 3.4 全量 29 个顶层主路由信息架构与功能对齐映射

为保证现有移动端功能一个不漏，新 Flutter 端声明式路由表严格映射全部 **29 个顶层主路由**（将 `/sidebar` 与 `/message-search` 拆分为两个独立路由单独验收）+ **Outcome 工作台 6 个内部子路由**（完整路由参数与对应后端端点清单见 `docs/screen-and-ffi-contract.md` §1）：

| 分组 | 路由标识与覆盖能力 | 对应需求 |
| --- | --- | --- |
| **认证与空间**（2） | `login`（三步引导 + 勾选企业 + 已保存空间切换）、`account`（个人/企业空间管理、切服、登出、账号信息） | 需求 3 |
| **目录与导航**（5） | `directory`（主目录 + 左右对称抽屉手势）、`sidebar`（独立侧边栏排序与隐藏管理）、`message-search`（独立全局消息与资料搜索直达）、`conversation/create`（新建私聊/多 Bot 群聊）、`conversation/:conversationId/profile`（会话配置） | 需求 4 |
| **对话与发件箱**（2） | `chat/:conversationId`（主聊天 + 活动面板 + A2A 窗口 + NeedsMe + 富媒体/卡片 + 相机/语音备忘录 + 停止生成）、`outbox`（离线耐用发件箱） | 需求 4 |
| **Bot 与市场**（4） | `bot/:conversationId/details?tab=:tab`（Bot 详情）、`bot/:conversationId/memory`（独立分层记忆）、`bot/:conversationId/library`（Bot 资料库）、`marketplace`（角色模板市场） | 需求 5 |
| **Outcome 工作台**（1 主 + 6 子） | `outcomes`（底部分段胶囊：目标[总览/全部记录/待我处理，对齐 `Spec 019`] + 日历[日/周/月/日程] + 资料库；顶栏“＋”智能收集与新建目标）及其内部子路由：`Root`、`NewOutcome`、`Outcome(:id)`、`Decision(:id)`、`HumanAction(:id)`、`EnterpriseCollab`（企业委派创建/接受/拒绝/进展/完成/取消与企业模板浏览/同步/实例化） | 需求 5 |
| **自动化与日程**（3） | `routines`（例行任务列表）、`routines/editor`（例行任务编辑器）、`calendar-settings`（iCal / CalDAV 日历同步） | 需求 5 |
| **插件生态**（1） | `plugins`（目录/已安装/详情/多账号连接/OAuth 与扫码/工作区/私有技能/草稿导入/自定义 MCP） | 需求 6 |
| **语音与云电脑**（2） | `realtime-voice`（实时语音设置，企业模式隐藏自定义模型与密钥配置；全屏与迷你悬浮胶囊 `LiveVoiceView` 挂载于根 Overlay）、`bot/:conversationId/computer`（云电脑 VNC 一次性票据只读与代次接管） | 需求 7 |
| **系统分享与设置**（9） | `share`（系统分享投放）、`settings`（设置中心）、`updates`（服务端更新 `/api/v0/system/update` 与通道切换 `/api/v0/system/update-channel` + Android 签名侧载更新 / iOS 版本检查）、`network-sharing-details`（移动网络出口与设备状态）、`providers`（仅个人空间 AI 模型与服务端预设）、`web-providers`（网页搜索提供者，企业空间按策略隐藏/只读锁禁写）、`image-generation`（仅个人空间生图设置）、`token-usage`（企业只读 Token 用量）与 `personal-token-usage-details`（个人多维 Token 用量明细） | 需求 3、8、9 |

### 3.5 界面原型与镜像开发规范（需求 11）

- **原型位置**：`docs/mockups/`（HTML 源文件，单文件一屏，共用 `glass.css` 与 `kit.js`，支持 `?device=iphone|android`）、`docs/mockups/png/`（iPhone 16/17 Pro Max `440×956 pt` @3x = `1320×2868 px`）与 `docs/mockups/png-android/`（主流安卓旗舰 `412×915 dp` @3x = `1236×2745 px`）；说明文档 [docs/20261225-主要界面原型说明.md](docs/20261225-主要界面原型说明.md) 逐屏列出功能来源（原版 Android 文件）与依赖接口（Rust 服务端路由）。
- **覆盖页面**：机器人列表（`directory`）、设置（`settings`）、设置详情（`providers` 与企业 `token-usage`）、插件（`plugins`）、机器人对话（`chat/:id`）、机器人详情（`bot/:id/details`）、机器人设置（`bot/:id/details?tab=settings`）、目标管理（`outcomes` 目标页）、日历（`outcomes` 日历页）、资料库（`outcomes` 资料库页）、媒体查看器与文档查看器（全屏预览覆盖层）；关键页面附深色版本。
- **玻璃预算标注**：每屏原型标注实时玻璃表面（顶栏胶囊组、底部胶囊组、当前弹层），不超过 §3.2.1 的 3 个；列表行、卡片使用 `subtle` / `card` 静态层。
- **镜像开发**：Flutter 页面实现后，分别在 iPhone 旗舰尺寸（`440×956 pt`）与主流安卓旗舰尺寸（`412×915 dp`）模拟器/真机上截图，与双套原型 PNG 并排对照，验证布局与高信息密度指标（首屏展示条数、间距与字号阶梯），差异写入验收记录；原型调整须先改原型再改代码。
- **定稿门禁**：原型未经用户确认前，不启动阶段 2 视觉实现；阶段 1（内核与骨架）不依赖原型，可并行。

---

## 4. 数据与状态模型

### 4.1 本地加密存储与全端统一空间分区隔离

- **物理分区原则**：每个已登录空间严格按全端统一公式计算分区键 `space_partition_key = hex(SHA-256("<spaceKind>|<normalizedServerOrigin>|<enterpriseIdOr__personal__>|<userIdOr__local__>"))`（直接调用 `botseat-core::SpacePartitionKey`；Origin 归一化与原版 Kotlin `SpaceAccess.kt` 的已知差异——Rust 只按 `/` 截取 authority，Kotlin 还按 `?`、`#` 截取——迁移时两种算法都算一遍以兼容旧值，不改变现有全端分区键，跨语言固定向量覆盖默认端口、查询串、片段、IPv6、个人空间空用户与企业用户）（同时涵盖 `origin`、`enterprise`、`user`，彻底防止同服换号或同企换人串缓存/草稿），对应独立加密数据库文件 `spaces/<space_partition_key>/projection.db` 与独立附件缓存目录 `spaces/<space_partition_key>/attachments/`（内容寻址 SHA-256，受 512 MB LRU 上限治理）；敏感凭据与机器密钥存放在独立加密表 `secure_kv`（每条记录使用随机 96-bit Nonce + AES-256-GCM 加密，密钥由硬件 Keychain/Keystore 包装）。
- **零泄密与快速切换**：切换已保存空间时，Rust Core 仅暂停原空间 SSE/长轮询任务并卸载其内存投影句柄、激活目标空间分区，**不删除任何一方离线草稿**；退出企业空间或收到撤销通知时，可按策略执行企业分区数据彻底清除并确保零残留进入个人空间。
- **表结构对齐**：本地投影表严格对应 `Spec 002` 服务端核心实体（`bots`、`channels`、`channel_messages`、`outcomes`、`outcome_decisions`、`routines`、`library_entries`、`plugin_installations`），外加移动端专属表：`sync_cursors`、`drafts`、`outbox_items`、`attachment_cache_index`、`egress_consents`、`ui_preferences`。

### 4.2 状态流转

#### 4.2.1 会话同步与断层恢复状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `HydratingCache` | 冷启动加载本地加密缓存 | 应用启动且存在有效空间 | 缓存投影发射完成 → `Bootstrapping` |
| `Bootstrapping` | 拉取 `/api/v0/client-bootstrap` 全量基准 | 首次登录、冷启动或收到 `snapshot.required` | 成功写入基准与游标 → `StreamingSse`；返回 `401` → `AuthRequired` |
| `StreamingSse` | SSE 实时增量消费中 | Bootstrap 完成或网络恢复 | SSE 断开或受限 → `LongPollingFallback`；收到 `snapshot.required` → `Bootstrapping` |
| `LongPollingFallback` | 长轮询兜底同步（`waitMs=25000`） | SSE 连续失败 2 次 | 指数退避探活 SSE 成功 → `StreamingSse`；断网 → `OfflineCached` |
| `OfflineCached` | 离线只读浏览 + 本地草稿/发件箱入队 | 无可用网络或服务端不可达 | 网络恢复事件触发 → `StreamingSse` / `Bootstrapping` |
| `AuthRequired` | 会话过期或改密全端吊销 | 任意受保护接口返回 `401` | 停止全部后台重试，用户重新认证成功 → `Bootstrapping` |

#### 4.2.2 实时语音会话状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Idle` | 未通话 | 初始态或会话已完全清理 | 用户发起单聊/群聊实时语音 → `Connecting` |
| `Connecting` | 申请票据、启动前台/音频会话与 WS 握手 | 麦克风权限通过 | 收到服务端 `ready` 协商能力交集 → `Listening`；失败 → `Recovering` / `Idle` |
| `Listening` | 开放麦 VAD 监听或等待按住说话 | `ready` 完成或播报结束 | 检测到语音活动 / 按下 PTT → `Capturing` |
| `Capturing` | 持续采集编码发送 48kHz Opus 帧 | 语音起始触发 | 尾静音超时 / 松开 PTT → `Thinking` |
| `Thinking` / `Speaking` | 等待大脑响应并解码播放 24kHz Opus 下行流 | 发送端话轮结束 | 播报完毕 → `Listening`；候选打断 → `HoldingOutput`；确定抢话 → `BargeIn`（递增 `stopped_generation` 立即丢弃旧音频） |
| `Minimized`（UI 正交态） | 通话保持连接，界面收起为可拖拽液态玻璃迷你胶囊 | 用户下拉/点击最小化 | 点击迷你胶囊恢复全屏视图，或点击挂断 → `Idle` |

#### 4.2.3 移动网络出口租约与 Epoch Fencing 状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `Disabled` | 未开启共享 | 默认状态或用户关闭 | 用户确认当前 server/deployment consent → `Enrolling` |
| `Enrolling` | 硬件指纹稳定 `machineId` 注册或凭据恢复 | 开启共享 / 回到前台（iOS） | 获 `credential` + `connectionId` + `deploymentId` → `Active`；凭据失效清理并提示重登 |
| `Active` | Device Channel 已连、2s 续租健康、可转发公共 TCP | 握手成功并取得有效租约 | `route_epoch` 变化 → 立即销毁旧流并保持 `Active`；切网/断连 → `Reconnecting`；iOS 退后台 / Android Doze 超 6s 未续租 → `Unavailable` |
| `Reconnecting` | 已 fence 旧连接，有界指数退避重连 | 切网、切 VPN 或短暂断网 | 重连并取得新租约 → `Active`；用户停止或撤销授权 → `Disabled` |
| `Unavailable` | 平台限制或租约失效（诚实展示不可用，不绕过限制） | iOS 进入 inactive/background 或 Android 省电限流导致 6s 租约过期 | iOS 回到 active 且保留授权 → `Enrolling`；用户关闭 → `Disabled` |

#### 4.2.4 企业空间连接与断连 Fail-Closed 状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `EnterpriseOnline` | 已接入 Hub 且策略活跃 | 企业登录与能力集握手通过 | Hub 断连或返回 `paused_unverified` → `EnterprisePausedOffline`；返回 `revoked`/`restricted_expired` → `Blocked` |
| `EnterprisePausedOffline` | 企业断连暂停态（Fail-Closed） | Hub 不可达或策略暂停 | 仅当 Hub 恢复连通且策略重验通过 → `EnterpriseOnline`；或用户主动手动切换/退出空间（**绝不自动回退个人服**） |
| `Blocked` | 企业策略阻断或客户端版本需强制升级 | 账号吊销、策略封禁或升级阻断 | 仅允许查看阻断说明、升级客户端或退出企业空间 |

---

## 5. 错误处理

### 5.1 错误类型

- `TransportError`：无网、DNS 失败、TLS 证书错误、超时或 SSE 中断（可重试）。
- `AuthAndSpaceError`：`401` 会话过期/改密吊销、`403 enterprise_model_managed_by_hub`、企业策略暂停或升级阻断。
- `ContractAndDomainError`：未知必填字段不兼容、`409` 决策重复裁决/控制代次过期、`410` 规划草案或票据过期、`404` 服务端不支持某可选扩展（如 Explore）。
- `SecurityAndIntegrityError`：ECDSA 更新清单验签失败、APK SHA-256 或证书指纹不匹配、网络出口目标命中私网/保留地址策略拒绝。
- `PlatformMediaError`：麦克风/相机/蓝牙权限被拒、音频焦点被系统通话打断、硬件不支持高刷或实时模糊。

### 5.2 错误响应格式与 FFI 映射

后端标准错误 `{ "error": { "code", "message", "retryable", "details" } }` 经 Rust Core 统一映射为强类型 `MobileError`：

```rust
pub struct MobileError {
    pub kind: MobileErrorKind,
    pub code: String,
    pub http_status: Option<u16>,
    pub retryable: bool,
    pub user_message_zh: String,
    pub user_message_en: String,
    pub diagnostic_context: Option<String>, // 经脱敏过滤，严禁含 Token/密码/密钥
}
```

### 5.3 处理策略

1. **输入验证与表单草稿保护**：请求失败、409 冲突或 410 过期时，Flutter 绝不清空用户已填写的表单、规划描述或消息草稿，弹出液态玻璃轻提示并触发 `HapticEffect.Error`。
2. **认证失效熔断**：任何请求收到 `401` 时，Rust Core 立即停止该空间的后台同步、发件箱自动重试与网络出口连接，保留本地草稿并引导重新登录。
3. **可选能力优雅降级**：若连接旧版服务端返回 `404`（例如 Explore 或部分新扩展端点），仅在该功能页展示友好兼容性提示，不影响主聊天与目录运行。
4. **安全校验零容忍**：更新清单验签、APK 校验和、VNC 票据、企业模型锁与网络出口公共单播白名单任一校验失败均立即中止，绝不提供“忽略风险继续”按钮。
5. **零敏感信息日志**：Rust `tracing` 与 Flutter 异常上报钩子统一经过红线脱敏过滤器，自动擦除 `Authorization`、`Cookie`、机器凭据、Webhook 密钥、`process-secrets` 表单值与 OAuth 回调码。

---

## 6. 正确性属性

### 6.1 属性 1：企业空间逐入口模型隐藏与断连 Fail-Closed 不变量

*对于任何* 处于 `SpaceKind::Enterprise` 的客户端状态、网络中断序列与页面跳转路径，系统都应该满足：界面逐入口绝不渲染 AI 模型（`/providers`）、生图（`/image-generation`）、企业托管语音模型/密钥项（`/realtime-voice`）及受限网页提供者写入口（`/web-providers`）；Rust Core 层同步拦截对应写请求；只读 Token 用量在非 `ready` 或空值时必显示“未知/Unknown”而非 `0`；Hub 断连后受影响任务暂停且绝不自动切换至个人服务器或个人模型。

**验证需求：** 需求 3、需求 9

### 6.2 属性 2：事件游标单调一致与离线发件箱幂等不变量

*对于任何* 弱网重连、SSE/长轮询切换、重复推送事件或进程被杀重启序列，系统都应该满足：持久化事件游标仅在投影事务提交后严格单调递增；相同 `clientId` 的乐观消息与服务端回执永远收敛为唯一逻辑消息；`snapshot.required` 触发后视图状态与服务端权威状态完全一致且不丢失未发送本地草稿。

**验证需求：** 需求 1、需求 4、非功能需求 2

### 6.3 属性 3：液态玻璃 GPU 预算与无障碍降级不变量

*对于任何* 路由页面与弹层组合，系统都应该满足：同屏活跃实时 `BackdropFilter`/折射 Shader 表面数 `≤ 3`；当系统开启“降低透明度/高对比度/移除动画”或用户开启降级开关时，自动切换至 `SolidAccessible` 高对比度模式且所有控件语义标签与可点击状态保持完整可达。

**验证需求：** 需求 2、非功能需求 1、非功能需求 3

### 6.4 属性 4：签名更新防篡改与移动网络出口公共单播白名单不变量

*对于任何* 更新清单或移动网络出口 `Open` 目标请求，系统都应该满足：ECDSA P-256 验签、包名、HTTPS、APK SHA-256 或证书摘要任一项不符均坚决拒装；任何解析结果包含 loopback/私有/link-local/metadata/非单播地址的 TCP 请求均被拒绝；`route_epoch` 变更或 iOS 退后台后旧 socket 立即销毁且迟到连接绝不复用旧流。

**验证需求：** 需求 8、需求 9

### 6.5 属性 5：实时语音 18 字节二进制帧与代次停止不变量

*对于任何* 实时语音上行/下行 Opus 帧与打断操作，系统都应该满足：二进制帧严格遵守 18 字节 `0x4F56` 协议头与 ≤ 1,275 字节 Opus 载荷限制；一旦发生确定抢话（`barge_in`）并推进 `stopped_generation`，所有 `generation ≤ stopped_generation` 的迟到下行音频帧必被静默丢弃、绝不播放残音。

**验证需求：** 需求 7

---

## 7. 测试策略

### 7.1 Rust Core 单元与属性测试（`cargo test -p botseat-mobile-ffi`）

- 同步游标机与 `snapshot.required` 断层恢复测试、SSE ↔ 长轮询自动切换测试；
- 离线发件箱 `clientId` 幂等去重、全端统一空间分区键（验证同服换号与同企换人零串扰）与旧版 Android `DraftStore`/`OutboxStore` / iOS Keychain 可重入迁移单测；
- 静态 `libopus` 48kHz/24kHz 编码-解码回环、无锁 SPSC 环形缓冲区并发读写与关闭屏障、18 字节 `0x4F56` 帧编解码与 `stopped_generation` 拦截单测；
- ECDSA P-256 签名更新清单正反例单测（篡改版本/包名 `com.botseat.android`/HTTP 链接/SHA-256/证书摘要/签名均必拒）；
- 移动网络出口帧协议、2s/6s 租约、128/256 KiB 窗口流控、Route Epoch Fencing 与公共单播 IPv4/IPv6 目标策略属性测试；
- 字节级 SHA-256 截断置版本位设备 ID 跨 Kotlin/Rust/Swift 固定测试向量校验、深链解析（聊天/Outcome/决策/企业邀请）与企业空间逐入口写拦截守卫单测。

### 7.2 Flutter Widget、Golden 与 Impeller 帧率测试（`flutter test`）

- 液态玻璃组件树验证：自动断言所有页面同屏活跃实时 `BackdropFilter` 数量 `≤ 3`，验证 `LiquidFull` / `FrostedLite` / `SolidAccessible` 三档降级切换、标准递增边界 `smoothstep` 着色器编译通过与 8 组（明暗 × 4 强调色）Golden 视觉快照；
- 核心交互契约测试：复现 `ChatComposer` 失焦折叠 / 聚焦展开几何契约、目录左右滑 72dp 对称抽屉手势、9 级触觉前台门禁测试、中英文 i18n 词条全覆盖（零缺失键校验）；
- 全部 **29 个顶层主路由**（含独立 `/sidebar` 与 `/message-search`）与 Outcome 6 子路由使用 Fake Rust FFI 桩完成 Widget 冒烟与状态流转断言（含企业模式逐入口隐藏 AI 模型/生图/语音自定义模型/网页写配置与只读 Token 用量“未知”文案断言）。

### 7.2.1 原型截图对照

- 每个原型覆盖页面在 iPhone 393×852 pt 下生成实现截图，与 `docs/mockups/png/` 同名原型并排存档于验收记录，逐项记录差异与处理结论。

### 7.3 平台集成与真机 E2E 对拍测试

- **iOS 真机（120Hz ProMotion）与 Android 真机（含 API 26–30 兼容机与 120Hz 旗舰机）**：
  - 使用 Flutter DevTools / `flutter drive --profile` 采集长对话滚动、目录抽屉滑动、弹性 Sheet 拖动与实时语音声纹帧时间，验证 99% 帧 `< 8.33 ms`（120Hz）；
  - 联调真实 Rust `worker` + `computer`（及企业 Hub 测试环境）完成全链路黑盒对拍：双空间登录、企业断连 Fail-Closed、多 Bot 群聊、Outcome 规划/审批/决策/人工回执/验收/返工、插件安装与 OAuth/扫码连接、Opus 实时语音与打断、VNC 票据只读与代次接管、移动网络出口公共 TCP 转发与私网拒绝、APNs/FCM 推送与本地通知兜底、Android/iOS 系统分享投放、Android 签名 APK 侧载安装与坏签名拒装。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.1、§2.3.1、§3.3、§4.1 | `cargo test -p botseat-mobile-ffi`、iOS `xcframework` + Android 3-ABI `.so` 交叉编译、分区加密隔离测试 |
| `requirements.md` 需求 2 | `design.md` §3.2（§3.2.1～§3.2.6）、§6.3 | Impeller Profile 120fps 压测、同屏玻璃预算断言、8 组合 Golden 视觉对比、无障碍/降级开关测试 |
| `requirements.md` 需求 3 | `design.md` §2.3.5、§3.4、§4.2.4、§6.1 | 企业空间隐藏模型 & 只读用量“未知”断言、Hub 断连 Fail-Closed 联调、深链企业邀请测试 |
| `requirements.md` 需求 4 | `design.md` §2.3.2、§3.4、§4.2.1、§6.2 | 发件箱弱网幂等去重测试、活动面板与全格式卡片 Widget 渲染测试、相机/语音备忘录真机验证 |
| `requirements.md` 需求 5 | `design.md` §3.4、`docs/screen-and-ffi-contract.md` §1 | Outcome 全生命周期（规划/修订/批准/运行/日志/验收/返工/决策/人工回执/智能收集/待办延期）真机闭环、例行任务与记忆测试 |
| `requirements.md` 需求 6 | `design.md` §3.4、`docs/screen-and-ffi-contract.md` §1、§4 | 插件目录/详情/OAuth/扫码/工作区/私有技能/自定义 MCP 端到端联调与后台停轮询验证 |
| `requirements.md` 需求 7 | `design.md` §2.3.3、§4.2.2、§6.5 | Opus 18 字节帧回环与 `barge_in` 测试、单/群聊实时语音真机联调、VNC 票据只读与代次接管验证 |
| `requirements.md` 需求 8 | `design.md` §2.3.4、§3.3.3、§4.2.3、§6.4 | 硬件指纹稳定注册、公共 TCP 转发与私网拒绝真机测试、APNs/FCM 推送、Share Intent / iOS Share Extension 验收 |
| `requirements.md` 需求 9 | `design.md` §3.2.7、§3.3.1、§6.4 | ECDSA 签名更新清单正反例校验与侧载安装实测、9 级触觉前台门禁验证、中英文 i18n 零缺词自动化检查 |
| `requirements.md` 需求 10 | `design.md` §2.3.7、`docs/screen-and-ffi-contract.md` §4 | 10.1：`bash scripts/test-db.sh -p botseat-server --test <目标>` PG17 集成测试 + 远端调试 `computer` 真实帧/暂停/四种租约动作链路；10.2：各缺口端点在所属任务（3.3、3.5、4.1）的业务场景中真机验收，结论回写契约文档 §4.2 |
| `requirements.md` 需求 11 | `design.md` §3.5、§7.2.1 | 用户确认原型定稿记录 + 实现截图与原型并排对照 |

---

## 8. 风险与待确认项

### 8.1 风险

- **Android 碎片化 GPU 上的 Impeller Vulkan 与自定义折射 Shader 表现**：部分中低端 Android GPU 的 Vulkan 驱动可能存在自定义 Fragment Shader 精度差异或掉帧。**缓解**：设计了 `LiquidFull → FrostedLite → SolidAccessible` 三级自动/手动降级矩阵，并在阶段 2 建立真实低端/旗舰 Android 机型性能基线测试。
- **静态链接 `libopus` 在 iOS/Android 交叉编译与符号冲突**：部分第三方音频插件若自带动态/静态 `opus` 符号可能产生链接冲突。**缓解**：在 `crates/botseat-mobile-ffi` 内部启用静态编译并控制符号隐藏导出（`-fvisibility=hidden`），只导出 `flutter_rust_bridge` 与精简 C-ABI 符号。
- **iOS 扩展进程严格内存约束（Share Extension / Notification Service Extension）**：不同 iOS 版本与机型的 Jetsam 扩展内存上限动态变化，切忌假设固定的“120 MB 上限”，若误在扩展进程中启动完整 Flutter Engine 极易被系统强杀。**缓解**：Share Extension 与 Notification Service Extension 均作为极简独立原生目标，仅静态链接最小化 C-ABI 子集，Share Extension 采用流式分块上传 + App Group 临时文件即时/启动回收，并在真机通过 Instruments 峰值内存实测验收。
- **国内无 GMS Android 设备的推送到达率**：无 FCM 环境下后台被系统强杀后无法收到离线推送。**缓解**：保留现有经过验证的前台同步服务 + 本地通知兜底机制，并在设置页清晰告知用户保活与 FCM 状态。

### 8.2 已锁定决策与待确认项

- **已锁定（不再悬决）**：
  - Android 延续现有 **`com.botseat.android`** 包名、既有 APK 签名证书与 ECDSA P-256 更新清单公钥信任链，并落地旧版 `DraftStore`/`OutboxStore` 一次性可重入迁移；
  - iOS 延续现有 **`dev.botseat.mobile`** 包身份、构建号递增（原版 67，新版 ≥ 68）与钥匙串、DiskStore 草稿/发件箱迁移；**首期保留 Notification Service Extension**，**Siri / App Intents / Spotlight** 显式归入二期演进（Out of Scope）。
- **待确认项**：
  - **真机与签名前提**：阶段 1 检查点需 1 台 iPhone（开启开发者模式、Xcode 登录团队 `828JR8JA8V` 或可用的开发团队）与 1 台 Android 手机（USB 调试，最好装有原版 `com.botseat.android` 以验证迁移）；若 `xcode-select` 未指向完整 Xcode，构建脚本优先用 `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer` 指定，不强制改全局设置。
  - **iOS 发布节奏**：确认首期 iOS 构建以 TestFlight 内测先行还是同步上架 App Store，并在 `UPDATES` 页面配置对应的版本检查与跳转文案。
  - **多 Agent 联合复核收口**：本 Spec 与 `Spec 009`（实时语音）、`Spec 011`（企业双仓）、`Spec 013`（宿主机注册与网络出口）已完成关键契约对齐，编码启动前执行最终 CI 联调确认。
