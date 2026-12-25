# 补充文档：移动端 29 顶层路由对齐矩阵、FFI 契约与液态玻璃参数规范

状态：修订中（第 2 版，2026-12-25：§1 路由 14 按 `Spec 019` 修订，§4 按 Rust 服务端实际路由重写并登记缺口）

> 本文档为 `Spec 014`（`FP-096`）的工程落地速查手册，提供全量 **29 个顶层主路由** + Outcome 6 子路由映射、`crates/botseat-mobile-ffi` 异步与 C-ABI 音频环形缓冲直连签名、跨 Kotlin/Rust/Swift 设备 ID 固定测试向量、Liquid Glass Shader 令牌参数以及移动端消费后端 `/api/v0/*` 接口的完整清单。

---

## 1. 全量 29 个顶层主路由 + Outcome 6 子路由功能对齐矩阵

| # | 路由路径（GoRouter） | 对应页面能力 | 关键交互与特殊约束 |
| --- | --- | --- | --- |
| 1 | `/login` | 三步引导登录（Welcome → Endpoint → Credentials） | 地址页支持勾选“连接到企业”接 BotSeat Hub；支持已保存空间一键切换（`savedSpaces`）与企业邀请深链预填 |
| 2 | `/directory` | 主会话目录 | 分组（置顶/私聊/群聊/企业频道）、未读角标、状态脉冲；**右滑 ≥72dp 进设置，左滑 ≥72dp 进 Outcome 工作台** |
| 3 | `/chat/:conversationId` | 对话主画布 | 乐观发送（`clientId`）、草稿、引用回复、停止生成、活动面板（含 A2A 窗口与 NeedsMe）、附件菜单/相机/语音备忘录、全格式 Markdown 与 Rich Widget 卡片、实时语音入口 |
| 4 | `/bot/:conversationId/details?tab=:tab` | Bot 详情页 | 头像/图标/配色、角色指令、音色、通知级别、归档与单所有者独占标识 |
| 5 | `/bot/:conversationId/memory` | Bot 独立分层记忆 | 按作用域（`agent`/`user`）、层级（`profile`/`log`/`note`）与可见性浏览、检索、编辑与快照 |
| 6 | `/bot/:conversationId/library` | Bot / 频道资料库 | 资料筛选、检索与附件预览联动 |
| 7 | `/conversation/:conversationId/profile` | 会话资料配置 | 群成员管理、群模式（接力/统筹）、免打扰与群任务入口 |
| 8 | `/conversation/create` | 新建私聊 / 多 Bot 群聊 | 选择单个或多个 Bot，设置名称与初始配置 |
| 9 | `/bot/:conversationId/computer` | 云电脑 VNC 远程视图 | 短期一次性票据握手（URL 零 Token/零密码）、默认只读观察、申请/释放 `generation` 互斥接管、双指缩放与虚拟键鼠栏 |
| 10 | `/marketplace` | Bot 模板市场 | 浏览角色模板卡片与一键实例化（遵循单所有者独占） |
| 11 | `/plugins` | 全功能插件中心 | 全屏液态玻璃页；推荐/分类/搜索、目录 vs 已安装（按插件计数）、详情与多账号连接（OAuth/手动回调/二维码/字段与密钥/测试/更新回滚导出）、工作区（插件源/私有技能/URL与ZIP草稿/自定义MCP）；离页停轮询 |
| 12 | `/routines` | 例行任务列表 | 展示 Cron/Interval/Event 例行任务状态、启停开关、立即试跑与执行历史 |
| 13 | `/routines/editor` | 例行任务编辑器 | 新建/编辑触发规则、时区感知 Cron、关联 Bot/频道与提示词 |
| 14 | `/outcomes` | 全功能 Outcome 工作台（含 6 子路由） | 底部三主视图：目标（总览/全部记录/待我处理，`Spec 019`；智能收集与待办延期）、日历（日/周/月/日程）、资料库；子路由：`Root`、`NewOutcome`（规划向导+草案轮询）、`Outcome(:id)`（详情/修订/批准/运行/取消/Transcript/评审/预审采纳/返工）、`Decision(:id)`（裁决/撤回）、`HumanAction(:id)`（启停/回执/知识检索阅读）、`EnterpriseCollab`（企业委派创建/列表/详情/接受/拒绝/进展/完成/取消与企业模板浏览/同步/实例化/策略受限提示）；工作台根右滑回目录 |
| 15 | `/settings` | 全局设置中心 | 外观、4 强调色、**液态玻璃降级开关**、语言切换（中/英）、触觉总开关、通知偏好及按空间过滤的服务端设置入口；根部左滑回目录 |
| 16 | `/updates` | 更新管理页 | 服务端更新（`/api/v0/system/update`）与通道切换（`/api/v0/system/update-channel`） + **Android（延续 `com.botseat.android` 信任链）ECDSA P-256 签名清单侧载更新**（校验包名/HTTPS/SHA-256/证书摘要后交 `PackageInstaller`）+ iOS（延续 `dev.botseat.mobile`，build ≥ 68）版本检查提示 |
| 17 | `/network-sharing-details` | 移动网络共享详情 | 显式服务器同意开关、字节级 SHA-256 截断置版本位 `machineId` 状态、租约/活跃流监控、Android 前台服务提示 / iOS 仅前台说明 |
| 18 | `/providers` | AI 模型提供者（仅个人空间） | 服务端预设 + 自定义服务商 CRUD、OAuth/API Key 与连通性探测；**企业空间绝对隐藏且 FFI 拒写** |
| 19 | `/token-usage` | 企业只读 Token 用量（仅企业空间） | 本人在当前企业只读汇总，非 `ready` 或缺失值严格显示“未知 / Unknown”绝不显示 `0` |
| 20 | `/personal-token-usage-details` | 个人 Token 用量明细（仅个人空间） | 按 Bot / 时间窗口 / 模型多维统计 |
| 21 | `/web-providers` | 网页搜索与抓取提供者 | 个人空间提供者优先级配置与连通性测试；**企业空间按策略逐入口隐藏或只读锁禁写（FFI 拒写）** |
| 22 | `/image-generation` | 机器人生图设置（仅个人空间） | 生图服务商/模型配置与测试；**企业空间绝对隐藏且 FFI 拒写** |
| 23 | `/calendar-settings` | 日历与日程同步设置 | iCalendar 订阅链接管理与 CalDAV 双向同步账号配置 |
| 24 | `/realtime-voice` | 实时语音设置 | VAD 尾静音预设（`500/900/1500/2500ms`）、默认输入模式（开放麦/按住说话）；**企业空间隐藏自定义语音模型/服务商密钥配置入口且 FFI 拒写**；全屏语音面板与迷你悬浮胶囊（`LiveVoiceView`）挂载在应用根 Overlay，跨所有路由持久悬浮 |
| 25 | `/outbox` | 离线耐用发件箱 | 查看待发/失败消息，支持单条重试、编辑与删除（含旧版 Android `OutboxStore` 迁移数据） |
| 26 | `/share` | 系统分享接收页 | 承接 Android `ACTION_SEND`/`ACTION_SEND_MULTIPLE` 与 iOS 精简流式 Share Extension（App Group 临时文件自动回收），选定目标会话投放文本/链接/多文件 |
| 27 | `/account` | 账号与多空间管理 | 展示当前身份、全端统一分区键隔离的已保存空间列表快速切换、退出企业提示与登出 |
| 28 | `/sidebar` | 侧边栏管理（独立路由与独立验收） | 自定义会话排序、置顶与隐藏并持久化，重启后顺序不丢失 |
| 29 | `/message-search` | 全局消息搜索（独立路由与独立验收） | 跨频道消息与资料库全文检索、高亮摘要、空态/错误态处理与点击精准定位历史消息 |

---

## 2. `crates/botseat-mobile-ffi`（`flutter_rust_bridge` v2）核心接口签名

```rust
// --- 1. 初始化、空间与认证 ---
pub async fn mobile_init(config: MobileInitConfig) -> Result<BootstrapSnapshot, MobileError>;
pub async fn probe_server(url: String, connect_to_enterprise: bool) -> Result<ServerProbeResult, MobileError>;
pub async fn sign_in(req: SignInRequest) -> Result<MobileSpaceSession, MobileError>;
pub async fn sign_out(space_id: String, wipe_local: bool) -> Result<(), MobileError>;
pub async fn switch_saved_space(space_id: String) -> Result<BootstrapSnapshot, MobileError>;
pub fn parse_deep_link(raw_url: String) -> DeepLinkAction;

// --- 2. 强有序事件流与投影订阅 (StreamSink) ---
pub fn subscribe_projections(sink: StreamSink<ProjectionDelta>) -> Result<(), MobileError>;
pub fn subscribe_channel_messages(channel_id: String, sink: StreamSink<ChannelFeedDelta>) -> Result<(), MobileError>;
pub fn subscribe_space_policy(sink: StreamSink<SpacePolicySnapshot>) -> Result<(), MobileError>;
pub fn subscribe_live_voice(sink: StreamSink<LiveVoiceEvent>) -> Result<(), MobileError>;
pub fn subscribe_network_egress(sink: StreamSink<EgressStatusSnapshot>) -> Result<(), MobileError>;

// --- 3. 消息、发件箱、草稿与富媒体 ---
pub async fn load_channel_history(channel_id: String, before_seq: Option<i64>, limit: u32) -> Result<HistoryPage, MobileError>;
pub async fn send_message_optimistic(req: SendMessageRequest) -> Result<OutboxMessageEntry, MobileError>;
pub async fn stop_channel_branch(channel_id: String, branch_id: String) -> Result<(), MobileError>;
pub async fn submit_message_interaction(req: MessageInteractionRequest) -> Result<(), MobileError>;
pub async fn retry_outbox_item(client_id: String) -> Result<(), MobileError>;
pub async fn save_draft(channel_id: String, draft: DraftPayload) -> Result<(), MobileError>;
pub async fn transcribe_audio_file(local_path: String, mime_type: String) -> Result<String, MobileError>;

// --- 4. Outcome / 决策 / 人工动作 / 企业委派与模板 / 例行任务 / 记忆 / 插件 ---
pub async fn outcome_command(cmd: OutcomeCommand) -> Result<OutcomeCommandResult, MobileError>;
pub async fn enterprise_delegation_command(cmd: EnterpriseDelegationCommand) -> Result<EnterpriseDelegationResult, MobileError>; // Create|List|Detail|Accept|Reject|Progress|Complete|Cancel
pub async fn enterprise_template_command(cmd: EnterpriseTemplateCommand) -> Result<EnterpriseTemplateResult, MobileError>;       // List|Sync|Instantiate
pub async fn routine_command(cmd: RoutineCommand) -> Result<RoutineCommandResult, MobileError>;
pub async fn bot_memory_command(cmd: BotMemoryCommand) -> Result<BotMemoryResult, MobileError>;
pub async fn plugin_command(cmd: PluginCommand) -> Result<PluginCommandResult, MobileError>;

// --- 5. 实时语音控制面 (Flutter 侧仅消费低频状态/RMS/字幕，不搬运 PCM) ---
pub async fn voice_start_session(req: StartLiveVoiceRequest) -> Result<VoiceSessionHandleDto, MobileError>;
pub async fn voice_stop_session(session_id: String) -> Result<(), MobileError>;
pub async fn voice_control_action(action: VoiceControlAction) -> Result<(), MobileError>;
pub fn voice_notify_audio_interruption(kind: AudioInterruptionKind) -> Result<(), MobileError>; // Began|EndedResume|RouteChanged

// --- 6. 云电脑 VNC 票据与控制权租约 ---
pub async fn vnc_request_ticket(bot_id: String) -> Result<VncSessionTicket, MobileError>;
pub async fn vnc_request_control(bot_id: String, viewer_session_id: String) -> Result<ControlLeaseDto, MobileError>;
pub async fn vnc_release_control(bot_id: String, control_id: String) -> Result<(), MobileError>;

// --- 7. 移动网络出口、推送、服务端更新与 ECDSA 签名更新 ---
pub fn derive_mobile_machine_id(platform: String, raw_hardware_id: String) -> String; // 字节级 SHA-256 截断置版本位算法
pub async fn egress_set_enabled(server_url: String, enabled: bool, device_label: String) -> Result<EgressStatusSnapshot, MobileError>;
pub async fn egress_notify_network_change(path_kind: NetworkPathKind) -> Result<(), MobileError>;
pub async fn egress_notify_lifecycle(is_foreground: bool) -> Result<(), MobileError>;
pub async fn register_push_device(req: RegisterPushDeviceRequest) -> Result<(), MobileError>;
pub async fn update_notification_presence(active_channel_id: Option<String>, is_foreground: bool) -> Result<(), MobileError>;
pub async fn server_update_status_and_trigger(trigger: bool) -> Result<ServerUpdateSnapshot, MobileError>;     // /api/v0/system/update
pub async fn server_update_channel_get_or_set(channel: Option<String>) -> Result<UpdateChannelDto, MobileError>; // /api/v0/system/update-channel
pub fn verify_android_update_manifest(raw_json: String, expected_app_id: String) -> Result<VerifiedUpdateManifest, MobileError>;
pub async fn verify_file_sha256(local_path: String, expected_sha256: String) -> Result<bool, MobileError>;
```

### 2.2 原生音频热路径 C-ABI 环形缓冲区直连契约（严禁经 Dart 搬运 PCM）

```c
// 由 Rust OpusVoiceEngine 分配并持有所有权；原生实时音频回调线程零堆分配、无锁调用
// 返回实际写入/读取的 i16 单声道样本数；下行欠载时自动填零静音防爆音
size_t botseat_voice_ring_write_uplink(uint64_t ring_handle, const int16_t* samples_48k, size_t sample_count);
size_t botseat_voice_ring_read_downlink(uint64_t ring_handle, int16_t* out_samples_24k, size_t sample_count);
// 仅在原生音频引擎已完全停止且回调线程排空退出后调用，释放 Rust 侧句柄引用计数
void   botseat_voice_ring_release(uint64_t ring_handle);
```

### 2.3 跨 Kotlin / Rust / Swift 设备 ID 固定测试向量

算法（与服务端及 `Spec 013` 严格一致）：
1. `raw_norm = trim(raw_hardware_id).to_lowercase()`
2. `fingerprint = hex(SHA-256("botseat:host-machine:fingerprint:v1:" + platform + ":" + raw_norm))`
3. `bytes[0..16] = SHA-256("botseat:host-machine:id:v1:" + fingerprint)[0..16]`
4. `bytes[6] = (bytes[6] & 0x0f) | 0x50`（版本位 5），`bytes[8] = (bytes[8] & 0x3f) | 0x80`（RFC 4122 Variant 1）
5. `machineId = format_uuid(bytes)`

三端必过固定测试向量（Rust / Kotlin / Swift 单元测试强校验）：

| 平台 | `raw_hardware_id` | 期望 `hardwareFingerprint`（64 位小写 hex） | 期望 `machineId` |
| --- | --- | --- | --- |
| `android` | `9774d56d682e549c` | `fcc457f07aa98df3b4173ff82a87112036b3899462bfcab374068750c2f778ae` | `eba99b06-b59e-5338-b49a-7ddb2b07a55b` |
| `ios` | `A1B2C3D4-E5F6-47A8-9B0C-1234567890AB` | `23cf8cff1b781ce83e999db51c4fed6c92a6b59dbb244515d32a22eb26500a81` | `99add0ee-38b6-5d10-b3b8-ea90cff6b9ee` |

---

## 3. iOS 26 Liquid Glass Shader 与视觉令牌速查表

### 3.1 `shaders/liquid_glass.frag` Uniforms 规范（与 `design.md` §3.2.2 严格统一）

> **GLSL 递增边界铁律**：边缘权重必须写为 `edgeFactor = 1.0 - smoothstep(0.0, uRimWidth, -sdf);`，严禁将 `edge0 > edge1` 传入 `smoothstep`（GLSL 未定义行为）。所有几何量统一物理像素单位。

| Uniform | 类型 | 浅色（Ceramic）默认 | 深色（Obsidian）默认 | 说明 |
| --- | --- | --- | --- | --- |
| `uBackgroundTex` | `sampler2D` | `BackdropFilter` 共享背景纹理 | `BackdropFilter` 共享背景纹理 | 经 Impeller 传入的已模糊背景采样纹理 |
| `uSize` | `vec2` | `logicalSize * uDpr` | `logicalSize * uDpr` | 物理像素尺寸 |
| `uDpr` | `float` | `devicePixelRatio` | `devicePixelRatio` | 设备像素比（逻辑像素 → 物理像素统一换算因子） |
| `uRadius` | `float` | `24.0 * uDpr` / `uSize.y * 0.5` | `24.0 * uDpr` / `uSize.y * 0.5` | 物理像素圆角或全胶囊半径 |
| `uRimWidth` | `float` | `11.0 * uDpr` | `12.0 * uDpr` | 物理像素玻璃边缘折射厚度带（必 `> 0.0`） |
| `uRefractionStrength` | `float` | `0.018` | `0.024` | 边缘法线折射偏移强度 |
| `uChromaticAberration` | `float` | `0.0020` | `0.0028` | 克制色散量（严禁过饱和彩虹边） |
| `uSpecularAngle` | `float` | `-0.7854`（`-45°`） | `-0.7854`（`-45°`） | 入射光角度（弧度） |
| `uRimHighlightAlpha` | `float` | `0.88` | `0.26` | 顶部 Fresnel 镜面高光透明度 |
| `uTintColor` | `vec4` | `#FFFFFF @ 0.66` | `#232327 @ 0.56` | 玻璃染色基色 |
| `uIsDark` | `float` | `0.0` | `1.0` | 深浅模式开关（`0.0` 浅色 / `1.0` 深色） |
| `uPressBoost` | `float` | `0.0 .. 1.0` | `0.0 .. 1.0` | Spring 按压瞬态高光增亮系数 |

### 3.2 空间动效物理参数（Spring Spec）

| 动效场景 | `mass` | `stiffness` | `damping` | 目标行为 |
| --- | --- | --- | --- | --- |
| 玻璃按钮按压微缩（`scale 1.0 → 0.965`） | `1.0` | `520.0` | `34.0` | 干脆紧致、零拖泥带水 |
| 底部胶囊分段指示器 & 输入器形变 | `1.0` | `380.0` | `30.0` | 轻微液态过冲弹性 |
| 弹性底部 Sheet 弹出/档位吸附 | `1.0` | `320.0` | `28.0` | 顺滑惯性阻尼、跟手无抖动 |
| 目录左右对称抽屉 & 空间景深推入 | `1.0` | `340.0` | `32.0` | 临界阻尼空间感切换 |

---

## 4. 移动端依赖后端端点总览（按 Rust 服务端实际路由，2026-12-25 核对）

> **前缀约定**：客户端沿用原版的 `/api/v0/*` 前缀；Rust 服务端 `ApiV0NormalizeLayer`（`crates/botseat-server/src/router.rs`）把 `/api/v0/*` 统一映射到 `/api/*`，下表按服务端实际路径（省略 `v0`）列出。核对方法：从 `crates/botseat-server/src` 抽取全部 `.route(...)` 共 447 条（含方法），与原版 Android、iOS 的调用按“方法 + 归一化路径”逐一比对；字符串拼接出的动态路径（如 `path + "/mode"`）单独追踪。路由存在但处理器明确禁用（返回 `404`）的不算可用。

### 4.1 已存在的端点

| 能力域 | 端点（`/api` 前缀） |
| --- | --- |
| 认证与引导 | `GET auth/config`、`POST auth/login`（原版实际调用的登录入口；`POST auth/sign-in/username` 虽注册但由 `disabled_auth_path` 返回 `404`，不可用）、`POST auth/sign-out`、`GET client-bootstrap`、`GET client-runtime`、`GET settings`、`GET/PATCH settings/sidebar`、`GET/PATCH time-zone`、`GET/PATCH feature-settings`、`GET system/busy-bots` |
| 企业空间 | `GET workspace/model-policy`、`GET workspace/token-usage`、`GET workspace/token-usage/details`、`GET enterprise/me/computers`、`/enterprise/collab/*`（委派 `delegations/{id}/{acceptance,decision,deliver,forward,progress}`、`directory`、`channels`、`auto-accept-rules`、`outbox/flush`）、`/enterprise/templates/*`（`catalog`、`{id}/instantiate-outcome`、`{id}/import-bot`、`{id}/preflight`、`directives/pull`、`permissions`）、`/enterprise/skills/*` |
| 事件流与通知 | `GET events`、`GET events/poll`、`POST notification-devices`、`DELETE notification-devices/{installation_id}`、`GET/PATCH notification-preferences`、`POST/PUT notification-presence`、`GET notification-state` |
| 机器人 | `GET/POST bots`、`GET/PATCH/DELETE bots/{id}`、`POST bots/{id}/archive`、`GET/PUT/DELETE bots/{id}/avatar`、`POST bots/{id}/{clear-history,retry,stop}`、`GET bots/{id}/transcript`、`GET/POST bots/{id}/routines`、`bots/{id}/memories*`、`bots/{id}/memory-snapshots*`、`bots/{id}/memory-curation*`、`bots/{id}/dreams*`、`bots/{id}/identity/revisions*` |
| 会话与消息 | `GET/POST channels`、`GET/DELETE channels/{id}`、`GET channels/{id}/history`、`POST channels/{id}/messages`、`GET channels/{id}/message-deliveries/{client_id}`、`POST channels/{id}/read`、`GET channels/{id}/reply-preview`、`PATCH channels/{id}/{name,profile,hidden,notification-mute,coordination}`、`PUT channels/{id}/members`、`POST channels/{id}/branches/{bid}/stop`、`POST channels/{id}/round/stop`、`GET channels/{id}/{branches,activity,library,routines,tasks,client-state}`、`GET/PUT/DELETE channels/{id}/avatar`、`GET groups`、`GET conversations/{id}`、`POST conversations/{id}/messages` |
| 消息交互卡片 | `POST channel-messages/{mid}/{widget-response,widget-dismiss,secret,external-draft,user-form,user-form/prefill,computer-handoff,reaction,bot-template}`、`POST channel-messages/{mid}/desktop-job/{action}`、`GET channel-messages/{mid}/context` |
| 活动面板与待办 | `GET activity`、`GET activity/panel`、`GET activity/panel/{bots,groups,tasks}/{id}`、`POST activity/panel/tasks/{task_id}/dismiss`、`POST activity/panel/approvals/{id}/{approve,reject}`、`GET/POST activity/requests/{id}[/stop]`、`GET needs-me`、`POST approvals/{id}/{approve,deny}` |
| 附件、搜索与转写 | `POST assets`、`GET assets/{sha256}`、`GET search`、`POST transcriptions` |
| 目标管理 | `GET/POST outcomes`、`POST outcomes/intake`（智能收集）、`GET outcome-inbox`、`GET/PATCH outcomes/{id}`、`outcomes/{id}/{plan,runs,cancel,acceptance,reviews,reviews/adopt-prereview,rework,revisions,revisions/{n}/approve,work-items,work-items/{wid}/transcript,knowledge/search,knowledge/read,due,convert,thread,thread/messages,attachments,brief,metrics}`、`GET/POST decisions/{id}[/resolve,/withdraw]`、`GET work-items/{wid}`、`POST work-items/{wid}/{start,pause,receipts}`、`POST work-items/{wid}/receipts/{rid}/decide`、`POST outcomes/{id}/actions`、`GET plugin-work`、`POST plugin-work/{work_id}/acknowledge` |
| 日历与例行任务 | `GET schedule`、`GET schedule/external[/calendars]`、`GET calendar/capabilities`、`GET/POST calendar/feeds`、`DELETE calendar/feeds/{id}`、`POST calendar/feeds/{id}/rotate`、`GET/POST calendar/sync-accounts`、`PATCH/DELETE calendar/sync-accounts/{id}`、`POST calendar/sync-accounts/{id}/rotate`、`GET/POST channels/{id}/routines`、`GET/PATCH/DELETE routines/{id}`、`POST routines/{id}/{pause,resume,test}`、`GET routines/{id}/executions` |
| 资料库 | `GET library/entries`、`GET library/entries/recent`、`PATCH/DELETE library/entries/{eid}`、`POST library/entries/{eid}/{forward,links,materialize,open,pin,restore,trash}`、`POST library/files`、`GET/PUT library/preferences` |
| 插件 | `GET plugins`、`GET plugins/{catalog,installed,composer,online-directory}`、`POST plugins/install`、`POST plugins/{plugin_key}/{install,connections,invoke}`、`DELETE plugins/{key}`、`POST plugins/{key}/{update,rollback}`、`GET plugins/{key}/export`、`POST plugins/custom-mcp[/preview]`、`plugin-connections/{id}/*`（`authenticate*`、`device-link/poll`、`configure`、`connect`、`disconnect`、`test`、`accounts`、`storage/*`）、`GET plugin-connections/status`、`GET plugin-management`、`POST plugins/sync`、`GET plugins/{key}/package`、`GET/POST plugin-sources`、`PUT/DELETE plugin-sources/{id}`、`POST plugin-sources/{id}/refresh`、`GET/POST plugin-skills`、`PUT/DELETE plugin-skills/{id}`、`POST plugin-drafts/{url,archive,import}`、`PUT/DELETE plugin-drafts/{id}`、`POST plugin-drafts/{id}/install` |
| 语音与云电脑 | `POST voice/sessions`、`GET/DELETE voice/sessions/{id}`、`POST voice/sessions/{id}/tickets`、`WS voice/sessions/{id}/stream`、`POST bots/{bot_id}/screen/vnc-ticket`、`WS bots/{bot_id}/screen/vnc`、`POST bots/{bot_id}/screen/{takeover,clipboard}`（已按原版移动端改造，见 `design.md` §2.3.7） |
| 位置共享 | `GET/PUT/DELETE location`、`PUT location/sharing`（原版 iOS `LocationSharing.swift`，任务 3.3 地图与位置卡承接） |
| 网络出口 | `POST machines/enroll`、`POST machines/channel/{connect,disconnect,heartbeat}`、`GET machines/channel/browser-network-identity`、`WS machines/channel/browser-network`、`GET/PATCH server-settings/browser-network`、`POST server-settings/browser-network/quality`、`GET server-settings/machines`、`PATCH/DELETE server-settings/machines/{machine_id}`、`POST server-settings/machines/cleanup`（任务 5.1） |
| 服务商与设置 | `GET inference-provider-presets`、`POST inference-providers`、`DELETE inference-providers/{id}`、`POST inference-providers/{id}/auth-sessions`、`inference-provider-auth-sessions/{sid}[/respond]`、`DELETE inference-custom-providers/{id}`、`GET server-settings`、`PATCH server-settings/inference`、`POST server-settings/inference/test`、`GET/PUT server-settings/image-generation`、`POST server-settings/image-generation/test`、`GET/PATCH server-settings/web-providers`、`POST server-settings/web-providers/check`、`GET/PUT server-settings/voice`、`POST server-settings/voice/check`、`GET server-settings/voice/models`、`POST server-settings/voice/models/actions`、`GET/PUT server-settings/transcription`、`POST server-settings/transcription/{check,models}`、`GET feature-settings` |
| 服务端更新 | `GET system/version`、`GET/POST system/update`、`GET/PUT system/update-channel` |

### 4.2 缺口登记（原版移动端在用、Rust 服务端不存在）

| 原版端点 | 原版调用方 | 处置 | 负责任务 | 状态 |
| --- | --- | --- | --- | --- |
| `GET /api/bots/{id}/screen` | Android `AppViewModel.kt`、iOS `ComputerView.swift` | 补齐，代理 `computer` `GET /v1/screens/{id}` 后构造原版 `ScreenStatusView`（不透传内部字段，见 `design.md` §2.3.7） | 1.1 | 已实施 |
| `GET /api/bots/{id}/screen/frame` | 原版服务端 `bot.ts` 提供，原版移动端未直接调用；新客户端用作云电脑页预览帧 | 补齐，代理 `/v1/screens/{id}/frame` | 1.1 | 已实施 |
| `GET /api/bots/{id}/screen/stream` | 原版服务端 `bot.ts` 提供，原版移动端未直接调用；新客户端用作 VNC 不可用时的连续帧兜底 | 补齐，代理 `/v1/screens/{id}/stream` | 1.1 | 已实施 |
| `POST /api/bots/{id}/screen/actions` | Android `AppViewModel.kt`、iOS `ComputerView.swift`（`open_app`） | 补齐，代理 `/v1/screens/{id}/actions`，顶层 `controlId`/`generation` 转嵌套 `control` | 1.1 | 已实施 |
| `POST /api/bots/{id}/screen/pause` | Android `AppViewModel.kt` | 补齐，代理 `/v1/screens/{id}/pause` | 1.1 | 已实施 |
| `GET /api/auth/get-session` | Android `HttpMobileGateway.kt`、iOS `AppStore.swift` | 不补齐；客户端改用 `GET /api/client-bootstrap` 校验会话（`401` 即失效） | 1.5 | 已决定 |
| `POST /api/bots/{id}/duplicate` | Android `AppViewModel.kt` | 补齐或改走 `channel-messages/{mid}/bot-template`，实施时定 | 3.5 | 待定 |
| `POST /api/assets/{sha256}/forward`、`/save` | Android `LiveFeatureGateway.kt` | 优先改用 `library/files` 与 `library/entries/{eid}/forward`，不满足时补齐 | 3.3 | 待定 |
| `GET /api/presentation-image?url=…` | iOS `Core/API.swift` | 演示消息远程图片代理，实施时确认是否需要 | 3.3 | 待定 |
| `GET /api/plugins/{key}/bot-access` | iOS `PluginsView.swift` | 补齐（现有 `plugin-connections/{id}/storage/bot-access` 只管网盘存储权限，不能替代） | 4.1 | 待定 |
| `POST /api/plugins/{key}/enablement` | iOS `PluginsView.swift` | 补齐 | 4.1 | 待定 |
| `POST /api/plugin-connections/{id}/grant` | iOS `PluginsView.swift`（按账号授权） | 补齐 | 4.1 | 待定 |
| `POST /api/plugins/{key}/mode` | Android `PluginWorkspaceScreens.kt`、iOS `PluginManagementViews.swift` | 补齐（插件运行模式切换） | 4.1 | 待定 |
| `GET /api/explore/*` | 第 1 版计划误列，原版移动端未调用 | 删除，不实现 | — | 已决定 |
