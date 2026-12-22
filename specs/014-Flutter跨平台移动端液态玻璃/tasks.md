# 任务清单 - 跨平台移动端客户端（Flutter + Rust Core，iOS 26 液态玻璃风格）（人话版）

状态：Ready for Review

## 这份文档是干什么的

这份任务清单不是拿来堆术语的，是拿来让人快速知道：

- 先做什么
- 后做什么
- 每一步到底改什么
- 做完后怎么判断是不是真的完成了

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：搭好 Rust Core（`crates/botseat-mobile-ffi`）与 Flutter 跨平台工程地基

- [ ] 1.1 搭建 `crates/botseat-mobile-ffi` 与 `apps/mobile` 双向桥接工程骨架（锁定包身份与构建号，覆盖 `FP-096.1`）
  - 状态：TODO
  - 这一步到底做什么：在 Rust Workspace 里新建 `crates/botseat-mobile-ffi` 并挂上 `crates/botseat-core`，在 `apps/mobile` 初始化 Flutter 3.29+（Impeller）项目，锁定 Android 包名 **`com.botseat.android`**（衔接既有签名证书与 ECDSA 公钥信任链）与 iOS Bundle ID **`dev.botseat.mobile`**（构建号严格递增 `> 67`，预置 Share Extension 与 Notification Service Extension 精简独立目标），配置好 `flutter_rust_bridge` v2 自动代码生成与 iOS `xcframework` / Android 三架构 `.so` 交叉编译脚本。
  - 做完你能看到什么：iOS 模拟器和 Android 模拟器都能冷启动跑起来，页面上能直接收到 Rust Core 异步返回的握手版本号和 `StreamSink` 心跳事件。
  - 先依赖什么：`Spec 002` 的 `crates/botseat-core` 基础领域类型已就绪。
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §2.1「系统结构」、§2.3.1「Rust Core ↔ Flutter 零拷贝异步桥接与构建流水线」
    - `docs/screen-and-ffi-contract.md` §2
  - 主要改哪里：
    - `Cargo.toml`（Workspace 成员登记）
    - `crates/botseat-mobile-ffi/`
    - `apps/mobile/pubspec.yaml`、`apps/mobile/lib/bridge/`
    - `scripts/mobile/build-ffi.sh`
  - 这一步先不做什么：先不画正式业务页面，不接真实业务 API，不接 Opus 和网络出口。
  - 怎么算完成：
    1. `cargo test -p botseat-mobile-ffi` 跑通基础 FFI 单元测试
    2. 一键脚本能同时编出 iOS `BotSeatMobileCore.xcframework` 与 Android `arm64-v8a`/`armeabi-v7a`/`x86_64` `.so`
    3. Flutter 端能无报错完成一次异步调用与 `StreamSink` 事件订阅
  - 怎么验证：
    - 运行 `bash scripts/mobile/build-ffi.sh`、`cargo test -p botseat-mobile-ffi`、`flutter test`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.4
  - 对应设计：`design.md` §2.1、§2.2、§2.3.1、§3.3

- [ ] 1.2 实现全端统一空间分区加密存储、硬件主密钥托管、字节级 SHA-256 设备 ID 与企业空间策略守卫（`FP-096.1`、`FP-096.3`）
  - 状态：TODO
  - 这一步到底做什么：在 Rust Core 落地严格按全端统一公式 `hex(SHA-256("<spaceKind>|<normalizedServerOrigin>|<enterpriseIdOrPersonal>|<userId>"))` 物理隔离的加密数据库与 SHA-256 附件缓存索引（防止同服换号或同企换人串缓存/草稿），由 iOS Keychain / Android Keystore 提供 32 字节硬件包装主密钥；同时实现沿用现有字节级 SHA-256 截断置版本位与变体位算法的稳定 `machineId` 派生（附跨 Kotlin/Rust/Swift 固定测试向量校验）、企业空间请求头注入（能力集声明）、企业逐入口（模型/生图/语音自定义模型/受限网页提供者）写拦截与断连 Fail-Closed 状态机。
  - 做完你能看到什么：多空间、同服换号与同企换人数据物理分库零串扰，敏感凭据落盘全是 AES-256-GCM 密文，日志里零明文；三端设备 ID 算法逐字节完全一致；企业空间下误调任何受限配置写接口会被 Rust Core 直接拦下报 `enterprise_model_managed_by_hub`。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 3、需求 8
    - `design.md` §2.3.4、§2.3.5、§4.1、§4.2.4
    - `docs/screen-and-ffi-contract.md` §2.3「跨 Kotlin / Rust / Swift 设备 ID 固定测试向量」
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/storage/`
    - `crates/botseat-mobile-ffi/src/space_guard.rs`
    - `crates/botseat-mobile-ffi/src/fingerprint.rs`
    - `apps/mobile/ios/Runner/KeychainBridge.swift`、`apps/mobile/android/app/src/main/kotlin/.../KeystoreBridge.kt`
  - 这一步先不做什么：先不做登录页面 UI，先不做聊天同步。
  - 怎么算完成：
    1. 个人/企业、同服不同账号、同企不同员工均使用独立加密库路径，切换不串缓存/草稿，退企业可一键清干净
    2. 跨 Kotlin / Rust / Swift 设备 ID 固定测试向量 100% 逐字节吻合
    3. 单元测试覆盖企业断连 Fail-Closed 及模型/生图/语音模型/网页提供者写操作拦截
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi storage space_guard fingerprint`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2，需求 3 / 验收 3.3–3.5，需求 8 / 验收 8.1
  - 对应设计：`design.md` §2.3.4、§2.3.5、§4.1、§4.2.4、§6.1

- [ ] 1.3 实现旧版 Android `DraftStore`/`OutboxStore` 与 iOS Keychain 首次启动一次性可重入迁移（`FP-096.1`）
  - 状态：TODO
  - 这一步到底做什么：
    1. 在 Android（`com.botseat.android`）覆盖升级首次启动时，读取旧版持久化 `DraftStore` 与 `OutboxStore` 数据，按新全端统一分区键幂等迁入 Rust Core 加密库的 `drafts` 与 `outbox_items` 表（保留原 `clientId` 防重复投递，写分项检查点支持中断重入、不覆盖新数据、校验前保留旧库只读副本）；
    2. 在 iOS（`dev.botseat.mobile`，构建号 > 67）覆盖升级首次启动时，完成既有 Keychain 凭据与硬件指纹条目向新 App Group / 硬件包装主密钥体系的可重入迁移，确保设备 `machineId` 稳定不断链。
  - 做完你能看到什么：存量 Android 和 iOS 老用户直接覆盖安装新版 Flutter 客户端后，未发完的草稿、发件箱待发消息和设备身份无缝继承，零静默丢失。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.2、非功能需求 2
    - `design.md` §2.3.6「存量 Android / iOS 本地数据一次性可重入迁移流程」
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/migration.rs`
    - `apps/mobile/android/app/src/main/kotlin/.../ExistingStoreMigrationBridge.kt`
    - `apps/mobile/ios/Runner/KeychainMigrationBridge.swift`
  - 这一步先不做什么：不在迁移过程中删除源数据文件（保留只读备份以便异常排障）。
  - 怎么算完成：
    1. 覆盖首次全量迁移、中断重入续迁、已完成跳过与防覆盖新数据单测全过
    2. 真实模拟旧版 Android `DraftStore`/`OutboxStore` 与旧版 iOS Keychain 条目升级后草稿、待发队列与 `machineId` 100% 完整保留
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi migration` + Android/iOS 覆盖安装冒烟测试
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2、非功能需求 2
  - 对应设计：`design.md` §2.3.6、§4.1

- [ ] 1.4 实现强有序事件流（SSE + 长轮询兜底）、断层恢复与离线耐用发件箱（`FP-096.1`、`FP-096.4`）
  - 状态：TODO
  - 这一步到底做什么：在 Rust Core 实现 `/api/v0/client-bootstrap`、SSE `/api/v0/events`、受限网络自动切长轮询 `/api/v0/events/poll`（单批 64 条）、`snapshot.required` 全量重建游标、乐观发送 UUIDv7 `clientId` 幂等发件箱与每会话草稿持久化。
  - 做完你能看到什么：断网发消息能稳稳进本地发件箱，恢复网络自动补发且和服务端推送的同一条消息合并成一条，绝不出现重复消息；游标过期时能自动拉快照对齐且不丢草稿。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 4
    - `design.md` §2.3.2「增量事件流与离线发件箱对账流程」、§4.2.1「会话同步与断层恢复状态机」、§6.2
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/sync/`
    - `crates/botseat-mobile-ffi/src/outbox.rs`
    - `crates/botseat-mobile-ffi/src/http_client.rs`
  - 这一步先不做什么：先不做实时语音、VNC 和移动网络出口。
  - 怎么算完成：
    1. SSE 连续失败 2 次自动降级长轮询，网络恢复后按指数退避回升 SSE
    2. 收到 `401` 立即停止所有后台重试并推送 `AuthRequired`
    3. 重复事件、断网补发、`snapshot.required` 均通过 Mock HTTP 集成测试
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi sync outbox`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.3，需求 4 / 验收 4.2，非功能需求 2
  - 对应设计：`design.md` §2.3.2、§4.2.1、§5.3、§6.2

### 阶段检查

- [ ] 1.5 阶段 1 检查点：Rust Core 内核、存量迁移与双端桥接站稳
  - 状态：TODO
  - 这一步到底做什么：确认 Rust Core 交叉编译、全端统一分区加密存储、旧 Android/iOS 存量数据迁移、企业空间守卫、增量同步和发件箱已经站稳，不带隐患进入视觉系统阶段。
  - 做完你能看到什么：双端能编出 FFI 产物，Rust 核心测试全绿，敏感日志脱敏拦截生效。
  - 先依赖什么：1.1、1.2、1.3、1.4
  - 开始前先看：`requirements.md` 需求 1、`design.md` §2.1、§2.3.6、§4.1、§6.2
  - 主要改哪里：阶段 1 全部相关文件
  - 这一步先不做什么：不提前写业务页面。
  - 怎么算完成：
    1. `cargo test -p botseat-mobile-ffi` 与 `cargo clippy` 零报错零告警
    2. `cargo deny check` 全部依赖合规通过
  - 怎么验证：执行全量 Rust 测试与双端构建脚本
  - 对应需求：`requirements.md` 需求 1、非功能需求 2
  - 对应设计：`design.md` §2.1、§2.3.6、§3.3、§4.1

---

## 阶段 2：打造 Flutter Impeller 120fps iOS 26 液态玻璃设计系统与触觉规范

- [ ] 2.1 实现液态玻璃折射 Fragment Shader（标准递增边界）与四级玻璃材质原语（`FP-096.2`）
  - 状态：TODO
  - 这一步到底做什么：编写 `shaders/liquid_glass.frag` 圆角 SDF 边缘折射与 Fresnel 镜面高光着色器（严格采用标准递增边界 `1.0 - smoothstep(0.0, uRimWidth, -sdf)` 消除 GLSL 未定义行为，统一 `uBackgroundTex`/`uSize`/`uDpr`/`uRadius`/`uRimWidth`/`uPressBoost` 物理像素 uniform），封装 `LiquidGlassSurface`（`subtle` / `card` / `floating` / `overlay` 四档材质）与 `BackdropGroup` 共享采样容器，并加入同屏活跃实时模糊表面 `≤ 3` 的调试断言守卫。
  - 做完你能看到什么：在真机和 Demo 画廊页上，悬浮玻璃卡片和胶囊有真实的 iOS 26 边缘光学折射、1px 镜面高光与通透感，列表滚动 120fps 丝滑不掉帧。
  - 先依赖什么：1.5
  - 开始前先看：
    - `requirements.md` 需求 2、非功能需求 1
    - `design.md` §3.2.1「Impeller 120fps 渲染管线与 GPU 预算红线」、§3.2.2「液态玻璃折射 Fragment Shader 与 BackdropFilter 四层分层规范」
    - `docs/screen-and-ffi-contract.md` §3.1
  - 主要改哪里：
    - `apps/mobile/shaders/liquid_glass.frag`
    - `apps/mobile/lib/design_system/liquid_glass_surface.dart`
    - `apps/mobile/lib/design_system/glass_budget_guard.dart`
  - 这一步先不做什么：先不拼装具体业务路由页面。
  - 怎么算完成：
    1. 四级材质完整可用，其中 `subtle`/`card` 零额外离屏模糊 Pass
    2. 同屏活跃实时模糊超过 3 层时在 Debug 测试下立即报错拦截
    3. 浅色与深色背景下边缘高光和正文可读性无脏边、无透字糊屏
  - 怎么验证：
    - `flutter test test/design_system/liquid_glass_test.dart` 与真机 Impeller Profile 帧率抽查
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1，非功能需求 1 / 验收 1.1–1.2
  - 对应设计：`design.md` §3.2.1、§3.2.2、§6.3

- [ ] 2.2 实现悬浮胶囊导航栏、滚动边缘羽化、弹性物理 Sheet 与对称抽屉转场（`FP-096.2`）
  - 状态：TODO
  - 这一步到底做什么：做出顶部悬浮液态胶囊栏（滚过 16dp 弹簧微缩）、底部悬浮分段胶囊栏（水滴滑动指示器）、列表上下边缘 `ShaderMask` 羽化、支持背景微缩景深与多档吸附的 `LiquidGlassSheet`、空间景深页面转场，以及目录页左右对称 72dp 滑动抽屉控制器。
  - 做完你能看到什么：列表内容自然滑入顶部和底部液态玻璃胶囊下方；弹出 Sheet 时主页面带景深优雅后退，跟手拖动阻尼回弹自然；左右滑手势互不冲突。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §3.2.3「悬浮胶囊导航栏与滚动边缘羽化」、§3.2.4「弹性物理 Sheet 与对称手势空间转场」
    - `docs/screen-and-ffi-contract.md` §3.2
  - 主要改哪里：
    - `apps/mobile/lib/design_system/floating_capsule_bar.dart`
    - `apps/mobile/lib/design_system/liquid_glass_sheet.dart`
    - `apps/mobile/lib/design_system/spatial_transitions.dart`
  - 这一步先不做什么：先不接后端真实数据。
  - 怎么算完成：
    1. 悬浮胶囊栏、水滴切换、滚动羽化、弹性 Sheet 吸附和背景景深缩放在双端表现一致
    2. 72dp 左右对称手势通过 Widget 手势单元测试（右滑设置、左滑 Outcome、互不误触）
  - 怎么验证：
    - `flutter test test/design_system/motion_and_gestures_test.dart`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.2、2.3
  - 对应设计：`design.md` §3.2.3、§3.2.4

- [ ] 2.3 实现明暗自适应令牌、可访问性降级开关、9 级触觉服务与中英文 i18n 框架（`FP-096.2`、`FP-096.9`）
  - 状态：TODO
  - 这一步到底做什么：落地 Obsidian（深色）/ Ceramic（浅色）双模式 × 4 强调色（黑/蓝/紫/绿）色彩令牌；接入系统无障碍特征 + 应用内“降低液态玻璃透明与动效”开关驱动 `LiquidFull → FrostedLite → SolidAccessible` 三级自动/手动切换；实现双端 9 级 `HapticEffect` 前台门禁播放器；搭好中英文实时无缝切换的 i18n 资源体系。
  - 做完你能看到什么：切外观、切强调色、切中英文或一键打开无障碍降级开关都能毫秒级瞬时生效，文字对比度达 WCAG AA，后台状态绝不误震。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 9、非功能需求 3
    - `design.md` §3.2.5、§3.2.6「可访问性降级开关与低端机回退矩阵」、§3.2.7「跨平台 9 级触觉反馈规范」
  - 主要改哪里：
    - `apps/mobile/lib/design_system/theme_tokens.dart`
    - `apps/mobile/lib/design_system/glass_quality_controller.dart`
    - `apps/mobile/lib/design_system/haptics.dart`
    - `apps/mobile/lib/l10n/`
    - `apps/mobile/ios/Runner/HapticsBridge.swift`、`apps/mobile/android/app/src/main/kotlin/.../HapticsBridge.kt`
  - 这一步先不做什么：先不填齐后续业务页所有细分词条，随页面开发逐页补齐并由自动化脚本查缺。
  - 怎么算完成：
    1. 8 种主题组合（2 明暗 × 4 强调色）与 3 档玻璃降级模式通过 Golden 快照测试
    2. 9 级触觉在前台开启时触发、在关闭开关或后台态时保持静默
    3. 语言切换不清空路由栈与输入框内容
  - 怎么验证：
    - `flutter test test/design_system/theme_accessibility_haptics_test.dart`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.4、2.5，需求 9 / 验收 9.3、9.4，非功能需求 3
  - 对应设计：`design.md` §3.2.5、§3.2.6、§3.2.7、§6.3

### 阶段检查

- [ ] 2.4 阶段 2 检查点：120fps 液态玻璃设计系统视觉与降级达标
  - 状态：TODO
  - 这一步到底做什么：在真实 iPhone（120Hz）与 Android（含老旧 API 26–30 与 120Hz 旗舰）上走查设计系统 Demo，确认玻璃折射质感、降级效果和帧率全部达标。
  - 做完你能看到什么：双端拥有一套一致、漂亮且跑得飞快的 iOS 26 液态玻璃组件库。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：`design.md` §3.2 全节、§7.2
  - 主要改哪里：阶段 2 设计系统相关文件
  - 这一步先不做什么：不写业务页面。
  - 怎么算完成：
    1. Impeller Profile 下 99% 帧耗时 `< 8.33ms`（120Hz）
    2. 三档降级与 8 组合 Golden 测试全通过
  - 怎么验证：真机 Profile 录屏查帧 + `flutter test test/design_system/`
  - 对应需求：`requirements.md` 需求 2、非功能需求 1
  - 对应设计：`design.md` §3.2、§6.3、§7.2

---

## 阶段 3：落地核心对话、多 Bot 群聊、资料记忆与全功能 Outcome 工作台

- [ ] 3.1 实现双空间三步引导登录、已保存空间切换与企业邀请深链（`FP-096.3`）
  - 状态：TODO
  - 这一步到底做什么：实现 `/login`（欢迎 → 服务器地址探测 + 勾选“连接到企业” → 凭据登录）和 `/account`（多空间切换、退出企业与账号信息），支持解析 `botseat://app/v1/enterprise/join?hub=...&invite=...` 邀请深链，并落地企业断连 Fail-Closed 暂停提示条与强制升级阻断弹窗。
  - 做完你能看到什么：能顺滑登录个人自托管服务器或勾选接入企业 BotSeat Hub，能在多个已保存空间之间秒切且互不串数据；企业断连时明确提示暂停而绝不偷偷切回个人服务器。
  - 先依赖什么：1.5、2.4
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.5、§3.4、§4.2.4
    - `docs/screen-and-ffi-contract.md` §1（路由 1、27）
  - 主要改哪里：
    - `apps/mobile/lib/features/auth/sign_in_screen.dart`
    - `apps/mobile/lib/features/account/account_screen.dart`
    - `apps/mobile/lib/router/deep_link_router.dart`
  - 这一步先不做什么：先不做设置中心各子页。
  - 怎么算完成：
    1. 三步登录流、企业邀请深链预填与已保存空间切换端到端跑通
    2. 企业断连时任务冻结提示清晰，无任何自动回退个人服路径
  - 怎么验证：
    - `flutter test test/features/auth/` + 联调个人服与企业 Hub 登录测试
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1–3.5
  - 对应设计：`design.md` §2.3.5、§3.4、§4.2.4、§6.1

- [ ] 3.2 实现会话目录、独立侧边栏管理（`/sidebar`）、独立全局消息搜索（`/message-search`）与新建/配置会话（`FP-096.4`）
  - 状态：TODO
  - 这一步到底做什么：实现 `/directory`（置顶/私聊/多 Bot 群聊/企业频道分组、未读角标、活跃脉冲、对称左右滑抽屉）、独立路由 `/sidebar`（自定义排序、置顶与隐藏持久化）、独立路由 `/message-search`（跨频道/消息/资料全文检索、筛选、高亮摘要与跳转精准定位消息）、`/conversation/create`（新建私聊/群聊）与 `/conversation/:id/profile`（群成员、群模式与免打扰设置）。
  - 做完你能看到什么：登录后瞬间展示缓存目录并增量刷新；右滑直接进设置、左滑直接进 Outcome 工作台；可独立管理侧边栏显示顺序与隐藏项，也可在全局搜索页精准定位任意历史消息。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §3.2.4、§3.4
    - `docs/screen-and-ffi-contract.md` §1（路由 2、7、8、28、29）
  - 主要改哪里：
    - `apps/mobile/lib/features/directory/`
    - `apps/mobile/lib/features/sidebar/`
    - `apps/mobile/lib/features/search/`
    - `apps/mobile/lib/features/conversation/`
  - 这一步先不做什么：先不做聊天消息页内部富卡片与媒体上传。
  - 怎么算完成：
    1. 目录分组、未读计数、状态脉冲与左右对称抽屉手势通过测试
    2. 独立路由 `/sidebar` 的拖拽排序/隐藏持久化重启不丢独立验收通过
    3. 独立路由 `/message-search` 的关键词检索、空态/错误态与点击跳转定位到具体消息独立验收通过
  - 怎么验证：
    - `flutter test test/features/directory/ test/features/sidebar/ test/features/search/`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1
  - 对应设计：`design.md` §3.2.4、§3.4

- [ ] 3.3 实现核心聊天画布、活动面板、离线发件箱、全格式富媒体卡片与相机/语音备忘录（`FP-096.4`）
  - 状态：TODO
  - 这一步到底做什么：实现 `/chat/:id` 与 `/outbox`：自适应弹性输入胶囊（失焦折叠 / 聚焦展开）、草稿恢复、分页历史、已读回执、引用回复、即时停止生成按钮；顶部活动状态面板（活动任务详情、A2A Bot 交互窗、`NeedsMe` 聚合）；全格式流式 Markdown（高亮/表格/公式）与全套 Rich Message 交互卡片（提问卡、用户表单卡、敏感凭据安全输入卡 `process-secrets`、外部草稿审阅卡、控屏登录接管卡、富媒体/地图卡）；附件菜单、原生相机拍照、离线语音备忘录录制与转写、全屏缩放画廊与原生文档预览。
  - 做完你能看到什么：在手机上能完整与单个或多个 Bot 顺滑对话、中途叫停、填写表单/安全凭据卡、拍照片或录语音备忘录转文字发送、点开 PDF/图片缩放预览，弱网消息自动进发件箱管理。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.2、§3.2.3、§3.4
    - `docs/screen-and-ffi-contract.md` §1（路由 3、25）
  - 主要改哪里：
    - `apps/mobile/lib/features/chat/`
    - `apps/mobile/lib/features/rich_media/`
    - `apps/mobile/lib/features/outbox/`
  - 这一步先不做什么：先不做实时语音通话全双工浮窗（阶段 4 做）。
  - 怎么算完成：
    1. `ChatComposer` 几何折叠/展开与 6 类交互卡片均通过 Widget 测试
    2. `process-secrets` 凭据提交后绝不写入本地草稿或日志
    3. 相机拍照、语音备忘录转写、离线发件箱补发去重全链路跑通
  - 怎么验证：
    - `flutter test test/features/chat/` + 真机拍照/录语音/断网发消息回归
  - 对应需求：`requirements.md` 需求 4 / 验收 4.2–4.5
  - 对应设计：`design.md` §2.3.2、§3.2.3、§3.4、§6.2

- [ ] 3.4 实现全功能 Outcome 工作台、决策收件箱、人工动作与企业委派/模板逐操作协作子视图（`FP-096.5`）
  - 状态：TODO
  - 这一步到底做什么：完整实现 `/outcomes` 三大主标签（`Overview`[待处理/全部目标/探索想法]、`Library`、`Calendar`[月/日视图]）及全部 6 个内部子路由：`NewOutcome`（规划向导 + 异步轮询草案）、`Outcome`（详情/合同修订与批准/启动运行/取消/工作项执行日志 Transcript 分页/5 级可信度证据评审/预审采纳/退回返工）、`Decision`（裁决/撤回）、`HumanAction`（开始/暂停/提交回执/知识检索与阅读）、`EnterpriseCollab`（逐操作落地企业委派命令：创建/列表/详情/接受/拒绝/提交进展/完成/取消，以及企业模板命令：浏览/同步/一键实例化/受限策略提示）；并支持推送与深链直达具体 Outcome 或 Decision。
  - 做完你能看到什么：目录左滑直接进入液态玻璃 Outcome 工作台，在手机上就能独立走完从“发起规划 → 批准合同 → 裁决决策/完成人工步骤 → 验收通过或打回返工”以及企业委派与模板协作全闭环，再也没有“请去桌面端操作”的死胡同。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §3.4
    - `docs/screen-and-ffi-contract.md` §1（路由 14）、§2、§4
  - 主要改哪里：
    - `apps/mobile/lib/features/outcomes/`
    - `crates/botseat-mobile-ffi/src/api/outcomes.rs`
  - 这一步先不做什么：不修改服务端 Outcome 状态机语义。
  - 怎么算完成：
    1. 三主标签与 6 子路由全部可用，404（服务端未开 Explore）友好降级不崩溃
    2. 企业委派（创建/列表/详情/接受/拒绝/进展/完成/取消）与企业模板（浏览/同步/实例化/策略受限提示）逐操作命令单测与联调验收全部通过
    3. 表单提交失败或 409/410 时完整保留用户输入，工作台根右滑返回目录手势丝滑一致
  - 怎么验证：
    - `flutter test test/features/outcomes/`、`cargo test -p botseat-mobile-ffi enterprise_collab` + 联调服务端完整跑一遍新建→批准→决策→人工回执→验收/返工与企业委派模板闭环
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1、5.2
  - 对应设计：`design.md` §3.4、§5.3

- [ ] 3.5 实现例行任务、日程同步设置及 Bot 详情/独立记忆/资料库/模板市场（`FP-096.5`）
  - 状态：TODO
  - 这一步到底做什么：实现 `/routines`、`/routines/editor`（Cron/Interval/Event 配置、暂停、恢复、试跑、执行历史）、`/calendar-settings`（iCal 订阅流与 CalDAV 同步）、`/bot/:id/details`、`/bot/:id/memory`（作用域/层级/可见性筛选与快照）、`/bot/:id/library` 与 `/marketplace`（角色模板浏览与安装）。
  - 做完你能看到什么：可在手机上随时启停或试跑自动化例行任务、配置日历同步、维护每个 Bot 的指令与独立记忆、浏览资料库并从模板市场安装新 Bot。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §3.4
    - `docs/screen-and-ffi-contract.md` §1（路由 4、5、6、10、12、13、23）
  - 主要改哪里：
    - `apps/mobile/lib/features/routines/`
    - `apps/mobile/lib/features/bot_details/`
    - `apps/mobile/lib/features/marketplace/`
    - `crates/botseat-mobile-ffi/src/api/routines_and_bots.rs`
  - 这一步先不做什么：先不做插件中心（阶段 4 做）。
  - 怎么算完成：
    1. 例行任务 CRUD/暂停/恢复/试跑与 CalDAV 设置接口全部跑通
    2. Bot 详情、分层记忆读写与模板安装遵循单所有者独占规则
  - 怎么验证：
    - `flutter test test/features/routines/ test/features/bot_details/`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.3、5.4
  - 对应设计：`design.md` §3.4

### 阶段检查

- [ ] 3.6 阶段 3 检查点：核心对话、Outcome 与资料记忆主链路跑通
  - 状态：TODO
  - 这一步到底做什么：联合检查登录、多空间切换、目录、聊天/富媒体、Outcome 全生命周期、例行任务与 Bot 记忆主链路是否完整闭环。
  - 做完你能看到什么：日常办公 80% 高频流程在 iOS 与 Android 上都已经能用液态玻璃顺滑跑通。
  - 先依赖什么：3.1 ～ 3.5
  - 开始前先看：`requirements.md` 需求 3–5、`design.md` §3.4
  - 主要改哪里：阶段 3 全部相关文件
  - 这一步先不做什么：不提前混入插件、实时语音与网络出口。
  - 怎么算完成：
    1. 阶段 3 全部 Widget 与 FFI 测试通过
    2. 真实服务端联调核心对话与 Outcome 全闭环零阻断
  - 怎么验证：运行全套测试并做一次双端真机主链路走查
  - 对应需求：`requirements.md` 需求 3、需求 4、需求 5
  - 对应设计：`design.md` §2.3.2、§2.3.5、§3.4

---

## 阶段 4：落地全功能插件管理、实时语音（Opus）与云电脑 VNC 接管视图

- [ ] 4.1 实现全功能插件中心、多账号连接（OAuth / 二维码）与插件工作区（`FP-096.6`）
  - 状态：TODO
  - 这一步到底做什么：实现全屏 `/plugins` 页面（推荐/分类/搜索、目录与已安装计数切换）、插件详情与多账号连接管理（字段与密钥配置、OAuth 浏览器回调与手动回调、二维码扫码配对、重连/断开/刷新、工具测试、更新/回滚/导出）以及插件工作区（插件源管理、私有技能 CRUD 与同步、URL/ZIP/清单草稿导入安装、自定义 MCP-JSON 添加）；联动企业空间插件策略并在离开页面或退后台时立刻停止轮询。
  - 做完你能看到什么：手机上拥有和桌面端一致的插件管理体验，扫码绑定微信/飞书或 OAuth 授权连接器顺畅无卡顿，失败时保留上次可用数据不白屏。
  - 先依赖什么：3.6
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §3.4
    - `docs/screen-and-ffi-contract.md` §1（路由 11）、§4
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/api/plugins.rs`
    - `apps/mobile/lib/features/plugins/`
  - 这一步先不做什么：不把宿主专属工具（如轮询/投递）暴露给任何前端 Bot 面板。
  - 怎么算完成：
    1. 目录搜索、安装卸载（以后端读回为准）、多账号连接与工作区自定义 MCP 全流程可用
    2. 密钥和回调地址绝不写入持久化 UI 状态，页面退出/切后台后零残留轮询
  - 怎么验证：
    - `flutter test test/features/plugins/` + 真实连接器 OAuth/扫码与自定义 MCP 联调
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1–6.4
  - 对应设计：`design.md` §3.4、§5.3

- [ ] 4.2 实现原生音频 ↔ Rust 环形缓冲直连、静态 `libopus` 实时语音引擎与声纹悬浮胶囊（`FP-096.7`）
  - 状态：TODO
  - 这一步到底做什么：在 `crates/botseat-mobile-ffi` 内静态编译 `libopus`，实现无锁 SPSC 上/下行 PCM 环形缓冲区与 C-ABI 直连函数（`botseat_voice_ring_{write_uplink,read_downlink,release}`，明确句柄所有权、停机排空屏障与实时回调零分配零锁安全）、`botseat-voice.v1` 18 字节大端二进制帧（Magic `0x4F56`）、48kHz 上行 / 24kHz 下行 20ms 单声道 Opus 编解码、VAD 尾静音预设（500/900/1500/2500ms）、PTT、候选打断与确定抢话 `stopped_generation` 过滤；在 Android 接入 `AudioRecord`/`AudioTrack` 直连 C-ABI 环缓 + 前台语音 Service + 音频焦点打断恢复 + 蓝牙权限，在 iOS 接入 `AVAudioEngine` 直连 C-ABI 环缓 + `AVAudioSession(voiceChat)` + 来电/路由变更打断恢复；在 Flutter 根 Overlay 仅消费低频状态/RMS 能量/字幕渲染全屏液态玻璃声纹光环、群聊最多 6 Bot 成员选择、可拖拽迷你动态胶囊（`live-voice-floating-pill`）与 `/realtime-voice` 设置页（企业模式隐藏自定义语音模型/密钥入口）。
  - 做完你能看到什么：双端原生音频线程直连 Rust 环形缓冲区，零 Dart PCM 搬运抖动，单聊与群聊实时语音清晰低延迟、来电/切蓝牙自动平滑恢复、随时可自然抢话打断，收起后化作一颗会呼吸的液态玻璃迷你悬浮药丸。
  - 先依赖什么：3.6
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §2.3.1、§2.3.3「实时语音 Opus 全双工链路」、§4.2.2「实时语音会话状态机」、§6.5
    - `docs/screen-and-ffi-contract.md` §2.2
    - `Spec 009`（对齐 `botseat-voice.v1` 与 18 字节帧协议）
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/voice/`
    - `apps/mobile/ios/Runner/LiveVoiceAudioBridge.swift`
    - `apps/mobile/android/app/src/main/kotlin/.../LiveVoiceAudioBridge.kt` & `LiveVoiceForegroundService.kt`
    - `apps/mobile/lib/features/voice/`
  - 这一步先不做什么：不做移动端本地离线模型推理（离线语音容器位于服务端可选 profile）。
  - 怎么算完成：
    1. Rust Core Opus 编解码回环、无锁 SPSC 环形缓冲并发与停机屏障、18 字节帧与 `stopped_generation` 拦截单元测试全过
    2. 单聊与群聊（多 Bot）实时语音在双端真机上清晰双向通话、来电打断与蓝牙切换自动恢复、抢话不留残音、迷你胶囊可丝滑拖拽
    3. 确认 Flutter/Dart 层零 PCM 字节搬运，企业模式下 `/realtime-voice` 隐藏自定义模型/密钥项
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi voice` + iOS/Android 真机联调实时语音、来电打断与蓝牙耳机切换测试
  - 对应需求：`requirements.md` 需求 7 / 验收 7.1、7.2，需求 3 / 验收 3.4
  - 对应设计：`design.md` §2.3.1、§2.3.3、§4.2.2、§6.5

- [ ] 4.3 实现云电脑 VNC 一次性票据只读观察与代次互斥接管视图（`FP-096.7`）
  - 状态：TODO
  - 这一步到底做什么：实现 `/bot/:id/computer`：先经 Rust Core 申请短期一次性 VNC 票据再建立 `/api/v0/bots/:botId/screen/vnc` 握手（URL 绝不携带会话 Token 或 VNC 密码）；默认以只读观察态连入并忽略所有触控输入，支持双指缩放与平滑平移；点击“接管控制”申请最新 `generation` 控制租约后解锁触控点击/拖拽与悬浮液态玻璃虚拟键盘快捷键栏，失权或断连时立即退回只读态。
  - 做完你能看到什么：在手机上能像远程桌面一样清楚观看 Bot 操作云电脑，遇到需要登录验证时一键安全接管、操作完一键归还，全程不泄漏任何令牌。
  - 先依赖什么：3.6
  - 开始前先看：
    - `requirements.md` 需求 7
    - `design.md` §3.4、`Spec 007`（对齐 VNC 票据与控制租约协议）
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/api/vnc.rs`
    - `apps/mobile/lib/features/computer/computer_viewer_screen.dart`
  - 这一步先不做什么：不做手机端对本机其他 App 的无障碍控屏。
  - 怎么算完成：
    1. 只读态下点击/拖动画面不会向远端发送任何 RFB 键鼠帧
    2. 申请接管成功、被其他端抢占退回只读、断连重连均正确流转且 URL 抓包零 Token
  - 怎么验证：
    - 真机联调 `worker` + `computer` 观看与接管测试 + 抓包确认无 Token/密码外泄
  - 对应需求：`requirements.md` 需求 7 / 验收 7.3、7.4
  - 对应设计：`design.md` §3.4

### 阶段检查

- [ ] 4.4 阶段 4 检查点：插件、实时语音与 VNC 远程控制闭环验收
  - 状态：TODO
  - 这一步到底做什么：确认插件管理、Opus 实时语音与 VNC 控屏三大重互动能力在 iOS 和 Android 上稳定可用、无内存或音频资源泄漏。
  - 做完你能看到什么：三大专业交互能力均能在真机上长时间稳定运行。
  - 先依赖什么：4.1、4.2、4.3
  - 开始前先看：`requirements.md` 需求 6、需求 7，`design.md` §2.3.3、§6.5
  - 主要改哪里：阶段 4 全部相关文件
  - 这一步先不做什么：不新增超出范围的协议改动。
  - 怎么算完成：
    1. 连续 10 分钟实时语音无爆音、无内存持续增长
    2. 插件轮询离页零泄漏，VNC 接管/释放无死锁
  - 怎么验证：双端真机冒烟与 Profiler 内存检查
  - 对应需求：`requirements.md` 需求 6、需求 7
  - 对应设计：`design.md` §2.3.3、§4.2.2、§6.5

---

## 阶段 5：落地移动网络出口、系统推送/分享、签名更新与双端真机发布验收

- [ ] 5.1 接入共享 Rust 浏览器网络出口引擎、Android 前台共享服务与 iOS 前台共享（`FP-096.8`）
  - 状态：TODO
  - 这一步到底做什么：在 `crates/botseat-mobile-ffi/src/egress.rs` 编写轻量移动生命周期包装层，**直接复用 `crates/botseat-host-bridge::browser_network::BrowserNetworkProviderEngine` 唯一纯 Rust 实现**（零重复编写 `botseat-browser-network.v1` 帧编解码、2 秒/6 秒租约、Route Epoch Fencing、128/256 KiB 窗口与 16 MiB 流控及 Public-Only 拨号器）；在 Android 上接入显式 Foreground Service（常驻可停止通知）+ `ConnectivityManager` 切网回调；在 iOS 上接入前台活跃生命周期与 `NWPathMonitor`（退后台立即停用并标不可用）；在 Flutter 实现 `/network-sharing-details` 授权与监控页。
  - 做完你能看到什么：开启授权后手机作为稳定 `deviceKind = "mobile"` 设备注册到服务器，云电脑浏览器可安全经手机公共网络访问外网；访问局域网/私网/metadata 地址必被拒绝；切网或退出后台立即清理旧连接。
  - 先依赖什么：1.5、3.6、`Spec 013` `botseat-host-bridge::browser_network`
  - 开始前先看：
    - `requirements.md` 需求 8
    - `design.md` §2.3.4「移动网络出口注册与公共 TCP 转发流程」、§3.1、§4.2.3、§6.4
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/egress.rs`（依赖 `botseat-host-bridge::browser_network`）
    - `apps/mobile/android/app/src/main/kotlin/.../NetworkProviderForegroundService.kt`
    - `apps/mobile/ios/Runner/NetworkPathBridge.swift`
    - `apps/mobile/lib/features/network_sharing/`
  - 这一步先不做什么：不在 `botseat-mobile-ffi` 重复实现第二套网络出口协议引擎；不做系统 VPN / Packet Tunnel，不宣称 iOS 长期后台共享。
  - 怎么算完成：
    1. `botseat-host-bridge` 引擎与 `botseat-mobile-ffi` 生命周期包装的帧、租约、窗口、Epoch Fencing 与私网/回环/metadata 拒绝策略单元测试 100% 通过
    2. Android 前台服务可从通知一键停止，iOS 退后台立即标不可用、回前台有授权自动重连
  - 怎么验证：
    - `cargo test -p botseat-host-bridge browser_network && cargo test -p botseat-mobile-ffi egress` + 双端真机联调 `worker` + `computer` 公共 TCP 访问与私网拦截测试
  - 对应需求：`requirements.md` 需求 8 / 验收 8.1–8.3
  - 对应设计：`design.md` §2.3.4、§4.2.3、§6.4

- [ ] 5.2 实现 APNs（含 Notification Service Extension）/ FCM 推送、精简流式系统分享与深链路由（`FP-096.8`）
  - 状态：TODO
  - 这一步到底做什么：接入 iOS APNs（**首期保留原生 Notification Service Extension** 处理富内容解码与通知附件预处理，零 Flutter Engine）与 Android FCM 设备令牌注册（`/api/v0/notification-devices`），上报前台在线活跃态防重推（`notification-presence`）；在无 FCM 的 Android 设备上保留前台同步服务驱动的本地提醒兜底；实现 Android `ACTION_SEND` / `ACTION_SEND_MULTIPLE` 分享入口与 `/share` 投放页，以及精简独立链接目标的原生 iOS Share Extension（仅链接最小 C-ABI 静态库子集，实现大文件分块流式上传与 App Group 临时文件即时/启动回收，绝不假设固定 120 MB 上限且不启动 Flutter Engine）；打通全部 `botseat://` 深链冷热启动直达。
  - 做完你能看到什么：App 在后台或锁屏能准时收到消息/决策富推送，点通知直达对应聊天或决策卡；从浏览器、相册或微信点“分享给 BotSeat”能流式投递文字、链接或大文件给任意 Bot 且不留临时垃圾文件。
  - 先依赖什么：3.6
  - 开始前先看：
    - `requirements.md` 需求 8、非功能需求 1 / 验收 1.3
    - `design.md` §3.3.3「平台原生通道、iOS Share Extension 与 Notification Service Extension 轻量化边界」、§3.4
  - 主要改哪里：
    - `apps/mobile/ios/Runner/PushBridge.swift`、`apps/mobile/ios/NotificationServiceExtension/`、`apps/mobile/ios/ShareExtension/`
    - `apps/mobile/android/app/src/main/kotlin/.../PushMessagingService.kt` & `MessageSyncForegroundService.kt` & `ShareIntentHandler.kt`
    - `apps/mobile/lib/features/share/share_target_screen.dart`
  - 这一步先不做什么：不把 Firebase 项目密钥提交进代码仓库；首期不实现 Siri / App Intents / Spotlight（已列入 Out of Scope 二期演进）。
  - 怎么算完成：
    1. 在线活跃会话不重推，离线/后台正常收到 APNs（含 Notification Service Extension 富推送）/FCM 或 Android 本地兜底提醒并点击直达
    2. Android 多文件分享与 iOS Share Extension 流式大文件分享通过真机 Instruments 峰值内存实测（零 OOM 强杀），投递完成后 App Group 临时目录清理干净、主 App 启动清扫孤儿文件验证通过
    3. 冷启动 `botseat://` 深链正确跳转聊天、Outcome、决策卡与企业邀请
  - 怎么验证：
    - 载荷解析与 App Group 回收单测 + iOS/Android 真机富推送、大文件流式分享（Instruments 峰值内存记录）与冷启动深链实测
  - 对应需求：`requirements.md` 需求 8 / 验收 8.4、非功能需求 1 / 验收 1.3
  - 对应设计：`design.md` §3.3.3、§3.4

- [ ] 5.3 实现全局设置中心、企业逐入口配置隐藏、服务端更新/通道切换与 Android ECDSA 签名侧载更新（`FP-096.3`、`FP-096.9`）
  - 状态：TODO
  - 这一步到底做什么：实现 `/settings` 及全部二级配置页：个人空间开放 `/providers`（38 预设 + 自定义服务商）、`/image-generation`、`/personal-token-usage-details`、个人可写 `/web-providers` 与完整 `/realtime-voice`；企业空间逐入口严格隐藏 `/providers`、`/image-generation`、`/realtime-voice` 自定义模型/密钥配置与受限 `/web-providers` 写入口，仅显示 `/token-usage` 本人只读用量（非 `ready` 或缺失值严格显示“未知 / Unknown”）；落地 `/updates` 对接服务端更新与通道切换接口（`GET/POST /api/v0/system/update`、`GET/PUT /api/v0/system/update-channel`）、Android（延续 `com.botseat.android` 与既有 ECDSA P-256 公钥信任链）清单验签/SHA-256/证书摘要双重核验交 `PackageInstaller` 以及 iOS（延续 `dev.botseat.mobile` 构建号 `> 67`）版本检查提示。
  - 做完你能看到什么：设置中心清晰整洁，企业空间所有模型、生图、语音自定义模型和受限网页提供者入口逐一隐藏锁死；支持在 App 内切换服务端更新通道与触发升级，Android 侧载更新任何篡改必拒。
  - 先依赖什么：2.3、3.6
  - 开始前先看：
    - `requirements.md` 需求 3、需求 9
    - `design.md` §2.3.5、§3.3.1、§6.1、§6.4
    - `docs/screen-and-ffi-contract.md` §1（路由 15、16、18–22、24）、§4
  - 主要改哪里：
    - `crates/botseat-mobile-ffi/src/update.rs`
    - `apps/mobile/android/app/src/main/kotlin/.../UpdatePackageInstaller.kt`
    - `apps/mobile/lib/features/settings/`
    - `apps/mobile/lib/features/updates/`
  - 这一步先不做什么：不在代码仓库内保存任何私钥或正式发布签名证书。
  - 怎么算完成：
    1. 企业模式下逐入口验收通过：设置页与路由守卫彻底隐藏 `/providers`、`/image-generation`、`/realtime-voice` 自定义模型/密钥与受限 `/web-providers` 写入口，FFI 写接口一律返回 `enterprise_model_managed_by_hub`，只读用量未知值永不显示 `0`
    2. `/api/v0/system/update` 与 `/api/v0/system/update-channel` 服务端更新/切通道集成测试通过
    3. ECDSA P-256 验签正反例测试（篡改任意字段或非 `com.botseat.android` 包名必拒）全过，Android 真机完成覆盖升级与签名校验实测
  - 怎么验证：
    - `cargo test -p botseat-mobile-ffi update`、`flutter test test/features/settings/` + Android 真机覆盖升级与企业逐入口隐藏回归
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4，需求 9 / 验收 9.1、9.2
  - 对应设计：`design.md` §2.3.5、§3.3.1、§6.1、§6.4

### 最终检查

- [ ] 5.4 最终检查点：双端真机 120fps 液态玻璃、无障碍降级与 `FP-096` 全量黑盒验收
  - 状态：TODO
  - 这一步到底做什么：在真实 iPhone（120Hz）与 Android 真机（旗舰 120Hz + API 26–30 兼容机）上逐项对照 `FP-096` 做完发布级黑盒验收，确认功能、视觉、性能（按实测口径记录）、安全、存量迁移、i18n 与签名构建全部达到交付标准。
  - 做完你能看到什么：一份完整的双端真机验收记录，iOS 与 Android 均达到可发布质量，没有任何遗漏能力或未解决风险。
  - 先依赖什么：5.1、5.2、5.3
  - 开始前先看：
    - `requirements.md` 全部需求与成功定义
    - `design.md` §6「正确性属性」、§7「测试策略」
    - `docs/screen-and-ffi-contract.md` §1 29 顶层主路由全量清单
  - 主要改哪里：补齐验收中发现的尾项修复、更新状态与验收记录
  - 这一步先不做什么：不再追加新需求（Siri / App Intents / Spotlight 保持 Out of Scope 二期演进）。
  - 怎么算完成：
    1. 全部 **29 个顶层主路由**（含独立 `/sidebar` 与 `/message-search`）+ Outcome 6 子路由（含企业委派与模板逐操作命令）在 iOS 与 Android 真机 100% 走通
    2. Impeller 120fps 滚动 P99、冷启动中位数、主 App 常驻内存、iOS Share Extension / Notification Service Extension 真机峰值内存、同屏玻璃预算 ≤ 3、三档降级与 VoiceOver/TalkBack 均按实测口径达标
    3. Android `com.botseat.android` 覆盖升级迁移 + 信任链验签、iOS `dev.botseat.mobile`（build > 67）钥匙串迁移 + Notification Service Extension、中英文词条零缺词、日志零明文凭据全部通过
  - 怎么验证：
    - 执行 `cargo test -p botseat-mobile-ffi`、`flutter test`、i18n 完整性脚本、双端真机黑盒回归清单与签名产物检查
  - 对应需求：`requirements.md` 全部需求（需求 1 ～ 9、非功能需求 1 ～ 3）
  - 对应设计：`design.md` 全文
