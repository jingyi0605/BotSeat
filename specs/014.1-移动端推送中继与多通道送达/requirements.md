# 需求文档 - 移动端推送中继与多通道送达

状态：Draft

## 简介

BotSeat 是自托管产品。服务端已有基于发件箱的推送投递器（`crates/botseat-worker/src/push/`），但它直连 APNs / FCM，需要服务器运维者自己持有签发 App 的 Apple 团队密钥和 Firebase 服务账号。官方 App 的这些凭据只有发布方持有，因此“官方 App + 自托管服务器”在后台或锁屏时收不到任何 Bot 消息提醒；Android 端目前也没有接入 FCM 客户端。

本 Spec 提供两种推送方式：

- **仅本地通知（默认）**：不经任何第三方。Android 通过“保持连接”前台服务直连自己的服务器，iOS 仅在 App 处于前台时提醒。
- **BotSeat 官方推送服务（手动开启）**：服务器所有者阅读并同意《BotSeat 官方推送服务协议》与隐私说明后，经发布方运营的官方中继（Cloudflare Worker）投递到 APNs / FCM，通知内容端到端加密。

方案评估见 [移动端推送通知方案评估](../014-Flutter跨平台移动端液态玻璃/docs/20261230-移动端推送通知方案评估.md)。

设计见 [design.md](./design.md)（验证映射见 §7.4），任务见 [tasks.md](./tasks.md)。

服务角色：

- 个人空间用户：在手机上及时收到 Bot 回复、决策请求等提醒。
- 服务器所有者：默认不向任何第三方发送数据；需要系统级推送时可自行开启官方推送服务，无需申请推送凭据、无需公网入口。
- 发布方：以零现金成本运营官方中继，并能识别、限流、封禁实例。
- 企业管理员：为企业空间选择推送路由。

## 术语表

- **System**：BotSeat 服务端、官方推送中继与 iOS/Android 移动端的合称。
- **官方中继（Relay）**：发布方部署在 Cloudflare Workers、绑定发布方自有域名的推送转发服务，持有官方 App 的 APNs 密钥与 Firebase 服务账号，只转发密文。
- **官方推送服务协议**：《BotSeat 官方推送服务协议》与《官方推送服务隐私说明》，带版本号，由官方中继公开提供。
- **实例凭证**：中继签发给每个 BotSeat 服务端的身份凭证，内含所同意的协议版本，用于识别、限流与封禁。
- **加密信封**：服务端用设备专属密钥加密后的通知内容，手机端解密后展示。
- **设备载荷密钥**：手机注册推送时生成、只在手机与其所属服务端之间共享的对称密钥。
- **推送路由**：服务端对 APNs/FCM 设备的投递方式，取值 `local_only`（仅本地通知，默认）、`relay`（经官方或自定义中继）、`direct`（使用服务器自有凭据直连）。
- **投递通道**：单个设备实际使用的通道，取值 `apns`、`fcm`、`unifiedpush`、`local_stream`（保持连接前台服务）。
- **UnifiedPush**：开放推送协议，由用户安装的分发器（如 ntfy）提供推送端点。
- **保持连接模式**：Android 前台服务常驻，维持到服务端的通知事件流连接，收到投递事件后在本地展示通知。

## 范围说明

### In Scope

- 官方中继：Cloudflare Worker 实现、实例注册、APNs/FCM 转发、限流、健康检查、协议与隐私说明页面、部署到发布方自有域名。
- 官方推送服务的手动开启：协议展示、同意记录、协议版本升级后的重新同意。
- 端到端加密的通知载荷：设备密钥生成与登记、服务端加密、iOS/Android 解密展示与兜底文案。
- 服务端推送路由（`local_only` / `relay` / `direct`）、`relay`、`unifiedpush`、`local_stream` 三种新投递方式。
- iOS：APNs 设备经中继投递，Notification Service Extension 解密；`local_only` 下前台提醒与说明。
- Android：FCM 客户端（经中继）、UnifiedPush 客户端、`specialUse` 前台服务的保持连接模式、通道自动选择与设置页状态展示。
- 移动端设置页中的官方推送服务开启入口与状态展示（桌面端常驻后台实时收消息，不提供该入口；桌面端通知设置只保留机器人消息提醒级别、使用桌面端时暂停移动端推送与测试通知，原生桌面通知固定开启且仅窗口失焦时提醒）。
- 企业空间：由管理员决定的推送路由配置接口与客户端只读展示；供 Hub 复用的中继协议说明。
- 现有在线活跃防重推、`final_only` 暂存、频道静音、角标同步、点击直达在所有新通道上保持一致。

### Out of Scope

- 小米、荣耀、OPPO、vivo 厂商推送（需企业主体或上架）；华为推送留作后续子规格。
- iOS 本地推送连接（`NEAppPushProvider`）。
- Google Play 上架及其政策适配。
- Hub 仓库内的管理后台、企业路由下发与 Hub 自身的推送实现（由 Hub 仓库独立完成）。
- 可独立部署的 Rust 版中继二进制（企业自建中继可直接部署同一个 Worker 到自己的 Cloudflare 账号）。
- 协议文本的法律审核（由发布方自行完成，本 Spec 只提供草案与展示、同意机制）。

## 需求

### 需求 1：官方推送中继

**用户故事：** 作为开启了官方推送服务的服务器所有者，我希望服务器只需出站访问官方中继就能把提醒推到官方 App，以便不必申请 Apple/Google 凭据、也不必开放公网端口。

#### 验收标准

1. WHEN 已注册的服务端向中继提交一条 APNs 或 FCM 投递请求 THEN System SHALL 使用中继持有的凭据转发给 Apple 或 Google，并在 5 秒内返回 `delivered`、`invalid_token`、`retry` 或 `rejected` 之一。
2. WHEN 请求中的 APNs `topic` 或 FCM 目标不属于官方 App THEN System SHALL 拒绝转发并返回 `rejected`。
3. WHEN Apple 或 Google 报告设备令牌失效 THEN System SHALL 返回 `invalid_token`，由服务端停用该设备。
4. WHEN 中继处理任何请求 THEN System SHALL 不记录、不持久化设备令牌明文与通知密文，只保留计数类指标；Worker 追踪与请求日志不得包含发往 Apple 的设备令牌 URL。
5. WHEN 运维访问健康检查接口 THEN System SHALL 报告服务状态、当前协议版本以及 APNs、FCM 凭据是否已加载。
6. WHEN 中继部署完成 THEN System SHALL 通过发布方自有域名（Cloudflare 托管）提供服务，不使用 `workers.dev` 地址作为官方地址。

### 需求 2：实例注册与限流

**用户故事：** 作为发布方，我希望每个服务端都有可识别、可封禁的实例凭证，并按实例限流，以便中继不被滥用、不连累 Apple/Google 账号。

#### 验收标准

1. WHEN 服务器所有者同意协议并开启官方推送服务 THEN System SHALL 自动向中继注册并获得实例凭证，无需其他人工操作。
2. WHEN 投递请求缺少或携带无效的实例凭证 THEN System SHALL 返回 `401` 且不转发。
3. WHEN 单个实例在 1 分钟内的投递请求超过配置上限（默认 600 次） THEN System SHALL 返回 `retry` 及建议等待时间，不转发超出部分。
4. WHEN 发布方把某个实例加入封禁列表 THEN System SHALL 在配置生效后拒绝该实例的全部请求。
5. WHEN 同一来源地址在 1 小时内注册实例超过配置上限（默认 20 次） THEN System SHALL 拒绝新的注册请求。

### 需求 3：端到端加密的通知内容

**用户故事：** 作为个人空间用户，我希望锁屏通知能显示是哪个 Bot、说了什么，同时中继、Apple、Google 都看不到内容，以便兼顾及时与隐私。

#### 验收标准

1. WHEN 手机注册推送设备 THEN System SHALL 在手机端生成 256 位设备载荷密钥，经已认证的接口只登记到自己所属的服务端，并加密保存在服务端。
2. WHEN 服务端向已登记载荷密钥的设备经 APNs/FCM（`relay` 或 `direct` 路由）或 UnifiedPush 投递一条提醒 THEN System SHALL 用该设备的载荷密钥以 AES-256-GCM 加密标题、正文与跳转信息，明文部分只保留通用文案、作用域标识、密钥版本与角标数。
3. WHEN 手机收到加密提醒并成功解密 THEN System SHALL 展示 Bot（或频道）名称与消息摘要，点击后直达对应会话或决策卡。
4. WHEN 解密失败（密钥缺失、版本不匹配或密文损坏） THEN System SHALL 展示通用文案“你有一条新消息”，点击后打开 App 首页，并在下次启动时重新登记密钥。
5. WHEN 加密后的载荷会超过 APNs/FCM 4096 字节上限 THEN System SHALL 先截断正文摘要再加密，保证投递成功。

### 需求 4：服务端推送路由与投递通道

**用户故事：** 作为服务器所有者，我希望默认只用本地通知、不向第三方发送任何数据，也能按需改为官方推送服务或自有凭据直连。

#### 验收标准

1. WHEN 服务端未做任何推送配置 THEN System SHALL 使用 `local_only` 路由：不向官方中继、APNs、FCM 发送任何请求，`local_stream` 与用户自行选择的 `unifiedpush` 设备照常投递。
2. WHEN 路由为 `local_only` THEN System SHALL 对 `apns`、`fcm` 设备的待投递记录标记为已跳过（`skipped`），不计入失败。
3. WHEN 运维把路由设为 `direct` 且已配置自有 APNs 密钥或 FCM 服务账号 THEN System SHALL 沿用现有直连投递，不经中继。
4. WHEN 运维把中继地址改为自定义地址（如企业自建的同款 Worker） THEN System SHALL 向新地址重新注册实例并使用新凭证。
5. WHEN 中继暂时不可用或返回 `retry` THEN System SHALL 按现有退避策略重试，最多 5 次，不丢失应用内消息。
6. WHEN 任一通道投递 THEN System SHALL 继续遵守在线活跃防重推、`final_only` 暂存释放、频道静音与 Bot 提醒级别。

### 需求 5：iOS 推送

**用户故事：** 作为 iPhone 用户，我希望服务器开启官方推送服务后，后台和锁屏都能收到 Bot 提醒；未开启时清楚知道原因。

#### 验收标准

1. WHEN App 获得通知权限并取得 APNs 令牌 THEN System SHALL 连同 `apnsEnvironment`、`apnsTopic` 与设备载荷密钥一起登记到服务端（无论当前路由为何，路由切换后无需重新登记）。
2. WHEN 提醒到达 THEN System SHALL 由 Notification Service Extension 从共享钥匙串读取密钥并解密，在系统时限内完成展示，超时则展示通用文案。
3. WHEN App 以 TestFlight 或 App Store 版本运行 THEN System SHALL 使用 `production` APNs 环境；开发版本使用 `development` 环境，中继按登记的环境投递。
4. WHEN 服务端路由为 `local_only` THEN System SHALL 仅在 App 处于前台时以应用内方式提醒，并在推送设置中说明“服务器未开启后台推送”，服务器所有者可从此处进入开启流程（需求 11）。

### 需求 6：Android 经 FCM 推送

**用户故事：** 作为有 Google 服务的 Android 用户，我希望服务器开启官方推送服务后通过系统级通道收到提醒，不需要 App 常驻后台。

#### 验收标准

1. WHEN 设备具备 Google Play 服务、FCM 可用且服务端路由为 `relay` 或 `direct` THEN System SHALL 注册 FCM 令牌并以 `fcm` 通道登记到服务端。
2. WHEN 高优先级加密数据消息到达 THEN System SHALL 在消息服务中解密并展示本地通知，点击直达对应会话。
3. WHEN FCM 令牌刷新 THEN System SHALL 自动重新登记。
4. WHEN 构建官方 APK THEN System SHALL 在构建时注入 `google-services.json`，该文件不提交到代码仓库；缺少该文件时 APK 仍能构建，FCM 通道不可用。

### 需求 7：Android 经 UnifiedPush 推送

**用户故事：** 作为没有 Google 服务、但愿意安装 ntfy 等分发器的 Android 用户，我希望不依赖常驻前台服务也能收到提醒。

#### 验收标准

1. WHEN 用户在通道设置中手动选择 UnifiedPush 且已安装分发器 THEN System SHALL 获取推送端点并以 `unifiedpush` 通道登记到服务端。
2. WHEN 服务端投递 `unifiedpush` 设备 THEN System SHALL 直接向该端点发送加密信封，不经官方中继（该通道不受 `local_only` 路由限制，因为分发器由用户自行选择）。
3. WHEN 端点返回 `404` 或 `410` THEN System SHALL 停用该设备，客户端下次启动时提示重新选择通道。
4. WHEN 设备未安装任何分发器 THEN System SHALL 在通道设置中提示安装方式，并允许改用保持连接模式。

### 需求 8：Android 保持连接模式

**用户故事：** 作为不想经任何第三方、或手机没有 Google 服务的用户，我希望 App 直连自己的服务器收到提醒，并清楚知道需要哪些系统设置。

#### 验收标准

1. WHEN 用户开启保持连接模式 THEN System SHALL 启动 `specialUse` 类型的前台服务，显示常驻通知，维持到服务端的通知事件流连接，并以 `local_stream` 通道登记设备。
2. WHEN 服务端为 `local_stream` 设备投递提醒 THEN System SHALL 写入只对该用户可见的定向投递事件，前台服务收到后展示本地通知，点击直达。
3. WHEN 网络切换或连接中断 THEN System SHALL 自动重连并从上次游标补齐，补齐期间漏掉的提醒在重连后展示。
4. WHEN 手机重启 THEN System SHALL 在开机后自动恢复前台服务（用户已开启该模式时）。
5. WHEN 用户首次开启该模式 THEN System SHALL 引导用户授予通知权限、忽略电池优化，并尽力打开当前机型的自启动设置页。

### 需求 9：通道选择与状态可见

**用户故事：** 作为移动端用户，我希望 App 自动选择可用的推送通道，并能在设置里看到当前通道、状态和测试推送。

#### 验收标准

1. WHEN Android App 首次启用通知 THEN System SHALL 按以下规则自动选择：服务端路由为 `relay` 且协议有效、设备有 Google 服务时用 FCM（官方安装包的 FCM/APNs 令牌只能经发布方凭据送达，`direct` 下按本地推送处理）；否则默认开启保持连接模式；UnifiedPush 仅在用户手动选择时使用。用户可随时手动更改。
2. WHEN 服务端路由从 `local_only` 切换为 `relay` / `direct`（或反向） THEN System SHALL 在下次 App 启动或回到前台时按规则 1 重新选择通道，并提示用户。
3. WHEN 用户打开“推送与通知”设置 THEN System SHALL 以单选列表展示推送方式（本地推送 / BotSeat 官方推送 / UnifiedPush，iOS 无 UnifiedPush），并只展示当前所选方式的设置：本地推送为通知权限、电池优化、自启动；官方推送为服务状态、协议版本与停用；UnifiedPush 为分发器与登记状态；三者都含最近一次投递结果与时间。
4. WHEN 用户点击“发送测试推送” THEN System SHALL 经当前通道发送一条测试提醒，并展示投递结果。

### 需求 10：企业空间推送路由由管理员决定

**用户故事：** 作为企业管理员，我希望决定企业空间的推送走官方推送服务、企业自建中继、直连还是仅本地通知，以便符合企业的数据与合规要求。

#### 验收标准

1. WHEN 服务端处于企业空间（`config.is_enterprise()`）且收到 Hub 经内部接口下发的推送路由配置 THEN System SHALL 应用该配置（路由、中继地址、管理员已同意的协议版本），并拒绝员工端修改。
2. WHEN 员工在企业空间打开推送设置 THEN System SHALL 只读展示当前路由与通道状态，不提供任何路由修改或官方推送开启入口；员工仍可选择本机的投递通道。
3. WHEN 企业未下发任何推送路由配置 THEN System SHALL 使用 `local_only`（与个人空间默认一致），并在设置页说明“企业管理员尚未开启后台推送”；管理员下发路由后自动切换。
4. WHEN Hub 需要实现企业自有中继 THEN System SHALL 提供版本化的中继协议说明；企业也可将同一个中继 Worker 部署到自己的 Cloudflare 账号。

### 需求 11：官方推送服务的手动开启与协议同意

**用户故事：** 作为服务器所有者，我希望只有在我阅读并同意协议后，服务器才会使用 BotSeat 官方推送服务，并能随时关闭。

#### 验收标准

1. WHEN 服务器所有者在移动端设置的推送方式中选择“BotSeat 官方推送”且服务器尚未开启官方推送服务 THEN System SHALL 从官方中继读取当前协议版本，展示协议摘要（中继会接触哪些数据、不会接触哪些数据、第三方 Apple/Google/Cloudflare、费用与可用性说明）与完整协议、隐私说明链接（以独立弹出面板展示，不与设置项平铺），并要求勾选同意；选择后立即弹出协议，同意后直接进入已开启状态，取消则选中项退回原推送方式。
2. WHEN 服务器所有者同意 THEN System SHALL 记录同意的协议版本、时间与操作账号，将路由切换为 `relay`（官方地址），并向中继注册实例。
3. WHEN 非服务器所有者的普通成员打开推送设置 THEN System SHALL 只展示当前路由，不提供开启入口。
4. WHEN 发布方提高中继要求的最低协议版本 THEN System SHALL 使旧版本实例的投递返回 `terms_outdated`，服务端停止经中继投递并回退为仅本地通知效果，设置页提示服务器所有者重新阅读并同意新版本。
5. WHEN 服务器所有者关闭官方推送服务 THEN System SHALL 将路由切回 `local_only`，删除本地保存的实例凭证，之后不再向中继发送任何请求。
6. WHEN 路由切换为自定义中继地址或 `direct` THEN System SHALL 不要求同意官方推送服务协议。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 服务端产生一条待推送提醒 THEN System SHALL 在 2 秒内（p95）发起到中继或 UnifiedPush 端点的提交（从发件箱写入到请求发出，不含中继自身处理时间）。
2. WHEN 中继处理一次投递 THEN System SHALL 将每次请求的 CPU 时间控制在 Cloudflare Workers 免费方案限额内（APNs/FCM 访问令牌缓存复用，不在每次请求中重新签名）。

### 非功能需求 2：可靠性

1. WHEN 中继、Apple、Google 或分发器暂时不可用 THEN System SHALL 通过发件箱重试，不影响应用内消息的完整性。
2. WHEN 保持连接模式的连接中断 THEN System SHALL 在网络恢复后 30 秒内重连。

### 非功能需求 3：隐私与成本

1. WHEN 服务端未开启官方推送服务 THEN System SHALL 不向发布方或任何第三方推送服务发送任何请求（用户自行选择的 UnifiedPush 分发器除外）。
2. WHEN 通知经中继、Apple、Google 或 UnifiedPush 分发器传输 THEN System SHALL 只暴露密文与通用文案。
3. WHEN 发布方运营官方中继 THEN System SHALL 运行在 Cloudflare Workers 免费方案（含所需的 Durable Objects / KV 免费额度）与发布方已有域名上，不产生新的现金成本。

### 非功能需求 4：可维护性

1. WHEN 新增投递通道（如后续的华为推送） THEN System SHALL 只需新增一个通道实现与设备通道枚举值，不改动路由与偏好逻辑。
2. WHEN 排查投递问题 THEN System SHALL 在服务端记录每台设备最近一次投递结果，在中继记录按实例、按结果分类的计数。

## 成功定义

- 新部署的自托管服务器默认不向任何第三方发送推送请求；Android 开启保持连接模式后能在后台收到提醒。
- 服务器所有者在设置中阅读并同意协议后一键开启官方推送服务，无需其他配置；之后 iPhone、带 Google 服务的 Android 在后台或锁屏 10 秒内收到 Bot 回复提醒，点击直达。
- 装有 ntfy 的无 Google 服务 Android、开启保持连接模式的国内 Android 手机同样在 10 秒内收到提醒。
- 抓取中继日志与 APNs/FCM 请求，无法还原任何通知正文。
- 官方中继运行在 Cloudflare Workers 免费方案与发布方自有域名上，具备健康检查、协议页面与密钥轮换说明。
