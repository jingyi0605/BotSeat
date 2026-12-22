# 需求文档 - 本机屏幕控制与宿主机桥接

状态：Ready for Review

## 简介

BotSeat 的机器人除了在容器化虚拟电脑（`Spec 007`）中完成通用任务外，在大量真实办公与个人效率场景中，仍需与用户自己的物理设备安全协同：

- **本机图形应用操作痛点**：涉及本机已登录桌面软件、无 CLI 接口的设计/办公应用、或需要真实图形交互的任务，仅靠容器化云电脑无法直接触达；但同时必须确保用户全程可见、高风险有确认、随时可一键或 `Esc×2` 打断且绝不泄露密码框或隐私窗口内容。
- **多设备管理与重复记录痛点**：用户常同时拥有多台电脑与手机，桌面端重装、开发版与正式版切换容易产生大量离线重复设备记录，且缺少按任务/Bot 细粒度限定与即时吊销的受控授权机制。
- **浏览器网络出口协同痛点**：容器化云电脑默认经服务端机房出口访问目标站点，容易受地域或风控限制；用户需要能够显式授权自己的 Mac、Windows、Linux 电脑或手机作为受控浏览器网络出口，并在操作界面随时观察与手动切换。
- **本机浏览器登录态导入痛点**：当用户在云电脑浏览器需要复用本机 Chrome 已登录站点会话时，需要一套安全、可控、按站点精确挑选且明文不落盘的本地 Cookie 加密提取桥接。

- **本机命令与文件互传痛点**：用户在日常研发与办公中，经常需要机器人列举可访问宿主机、在受控授权范围内执行本机 Shell 作业（如编译检查、本地工具链调用）并在宿主机与虚拟电脑之间双向传输素材/构建产物，同时要求单文件体积受控、严格遵循授权开关且随时可一键撤权中止。

本 Spec 服务于**个人空间用户**与**受企业策略约束的企业空间员工**，通过纯 Rust 轻量化架构打通宿主机硬件身份、出站中继、`HostMachineGrant` 授权吊销、跨平台本机控屏、设备浏览器网络出口、Chrome Cookie 本地提取以及宿主机 Shell 执行与文件互传（`FP-098`）七大协同链路。

## 术语表

- **System**：基于 Rust 重写后的 BotSeat 服务端（`botseat-server` / `botseat-worker`）、虚拟电脑运行时（`botseat-computer`）、Tauri v2 桌面端宿主（`apps/desktop/src-tauri`）及移动端共享 Rust 引擎的整体。
- **宿主机（HostMachine）**：安装了 BotSeat 桌面端（`desktop`）或移动端（`mobile`）并向服务端登记的物理设备，对应 `Spec 002` 的 `host_machines` 表。
- **硬件指纹（Hardware Fingerprint）**：基于操作系统稳定硬件标识经单向命名空间 SHA-256 哈希生成的不可逆摘要，用于派生确定性 `machineId` 及服务端同机去重合并，绝不对外透传原始硬件串或指纹本身。
- **出站中继（Machine Relay）**：由宿主机主动向服务端发起的长轮询/WebSocket 反向隧道，避免宿主机开放公网端口。
- **HostMachineGrant**：持久化于 `Spec 002` `host_machine_grants` 表的显式细粒度授权记录，限定某台宿主机在指定范围（`task` 或 `bot`）、能力白名单、是否允许浏览器出口（`allow_browser_egress`）、是否允许宿主机 Shell 执行（`allow_host_shell`）、是否允许宿主机文件互传（`allow_file_transfer`）与过期时间内的受控访问权。
- **屏幕会话（Screen Session）**：同一台电脑上自首个 `HostScreen` 调用或实时语音控屏启动开始，至最近一次调用结束后 30 秒无新调用（或用户主动停止/断开）为止的连续受控周期；控屏边框/指示浮层、全局急停监听与变化门控帧流仅在屏幕会话期间生效。
- **Drive 模式**：通过操作系统原生事件注入真实鼠标与键盘操作，会移动真实指针。
- **Background 模式**：通过操作系统无障碍接口（macOS Accessibility / Windows UI Automation）直接对目标控件执行按下、聚焦或文本插入，不移动真实指针且绝不静默降级为 Drive 模式。
- **浏览器网络出口（Browser Network Egress）**：经 `botseat-browser-network.v1` 二进制多路复用 WebSocket 将云电脑浏览器公共 TCP 出站流量路由至服务端或用户显式授权的桌面/移动设备的受控通道。

## 范围说明

### In Scope

- **`FP-090`（`KEEP`）本机屏幕控制闭环**：
  - 跨平台 Rust 原生屏幕抓取（首期完整支持 macOS 与 Windows，Linux 提供可插拔后端与 X11 兼容）、1280px 上限缩放与 250 KB 阶梯降质 JPEG 压缩；
  - 基于 128×72 真实像素网格与 32×18 分块的像素差分、变化门控帧流（上限 2 fps，语音控屏 1 fps）与 `waitForStableScreen` 画面稳定性检测；
  - Drive 模式键鼠注入、Background 无障碍操作、`focus_app` 应用激活及与 `Spec 009` 实时语音控屏对接的控制端点（`voice-session`、`sync-frame`、`ax-list`）；
  - 4 类高风险守卫（`payment` / `delete` / `credentials` / `send`）与带倒计时的非抢焦确认浮层；
  - 防截屏的控屏边框与顶部状态指示浮层（含停止/恢复入口，适配 macOS 26 原生液态玻璃与降级样式）；
  - 密码框/安全文本框严格不可读与用户可配置隐私遮挡窗口/区域涂黑保护；
  - `Esc×2` 急停、Drive 期间用户接管检测、休眠/断连/关开关秒级中止、串行执行队列与元数据白名单日志；
  - 服务端内存级变更门控观测流（`ScreenFrameStreamService`），单机仅保留最新 1 帧且永不落盘。
- **`FP-091`（`KEEP`）宿主机硬件指纹、设备治理与授权吊销**：
  - 跨平台硬件指纹读取、确定性 RFC 4122 v5 `machineId` 派生与共享身份文件原子落盘；
  - 注册事务内按同硬件指纹自动去重合并（迁移授权与浏览器网络顺序引用）、`desktop`/`mobile` 设备类型区分、一键清理离线/重复设备接口；
  - 宿主机纯出站长轮询中继（含单次非重放语义、大文件流式落盘上传暂存、取消通知）与桌面端回环桥接及 `NativeActionReceipts` 持久化幂等回执；
  - `HostMachineGrant` 授权创建、查询、范围校验与即时级联吊销（同步切断中继、浏览器出口与屏幕流）及 `approval_requests(kind = 'host_action')` 高风险审批门禁。
- **`FP-092`（`KEEP`）设备浏览器网络出口桥接与状态协同**：
  - 纯 Rust 共享 `BrowserNetworkProviderEngine`（12 字节帧头 `botseat-browser-network.v1` 多路复用、租约续期、route epoch fencing、Public-Only IP 与混合 DNS 拦截、Happy Eyeballs 拨号）；
  - 桌面端（macOS / Windows / Linux）按 `(serverUrl, deploymentId)` 显式用户同意、网卡指纹变化与休眠自动刷新；
  - 移动端（对接 `Spec 014` Flutter + Rust Core）Android 前台服务与 iOS Active Scene 前台共享协议适配；
  - 服务端 `BrowserNetworkService` 唯一路由权威（`system_settings(namespace = 'browser_network')` 持久化、乐观锁 `revision`、断线立即 failover 与 30 秒 failback、企业高隔离/专用云电脑反扩散禁止、电脑操作界面出口查看与手动置顶切换）。
- **`FP-095`（`KEEP`）宿主机 Chrome Cookie 本地加密提取桥接**：
  - 两阶段 `RequestCookieOriginApproval` 协议（无参枚举可用配置与域名列表；按精确列表项提取，单次上限 32 项，严格防主机名注入与符号链接逃逸）；
  - Rust 原生跨平台解密（macOS Keychain `v10` AES-128-CBC、Windows DPAPI `v10`/`v11` AES-256-GCM、Linux Secret Service）、Chrome DB `version >= 24` 域哈希校验、过期过滤、CHIPS `partitionKey` 保留与密钥 `zeroize` 零残留。
- **`FP-098`（`KEEP`）宿主机 Shell 执行与文件互传**：
  - 面向虚拟电脑与机器人的宿主机工具链：`ListMachines`、`CopyToBox`（宿主机 → 虚拟电脑）、`CopyFromBox`（虚拟电脑 → 宿主机）以及宿主机异步作业管理 `host/jobs`（含 `/v1/shell`、`/v1/await-shell`、输出有界截取与中止）；
  - 强制 **`256 MiB` 单文件大小上限**、流式暂存落盘（零整文件内存缓冲）与 `O_NOFOLLOW` 防路径/符号链接逃逸；
  - 强制校验 `host_machine_grants.allow_host_shell` 与 `host_machine_grants.allow_file_transfer` 授权位，且在授权吊销、过期、设备禁用或中继断连时即时终止正在运行的宿主机 Shell 进程树与在途文件传输流。

### Out of Scope

- **`FP-093`（`DEFER`，已由用户裁决首期延后）**：macOS iMessage 白名单收发桥接（`imessage-bridge`，含 `chat.db` 读取、AppleScript 发送、附件转发与 `messages_allowed_recipients` 白名单管理）不在首期实现，归入二期或独立可选插件扩展。
- **`FP-094`（`DEFER`，已由用户裁决首期延后）**：macOS 通讯录本地读取桥接（`contacts` / `FindContacts`）随 `FP-093` 一并首期延后，不在本 Spec 首期实现。
- **企业空间本机屏幕控制**：依据产品与安全边界决策，本机屏幕控制（`FP-090`）仅在个人空间开放，企业空间不启用、不渲染设置开关、不向机器人暴露 `HostScreen` 工具。
- **iOS 长期后台 Network Extension 网络出口**：移动端首期仅覆盖 Android 显式前台服务（Foreground Service）与 iOS Active Scene 前台共享，不申请或实现 iOS Network Extension 后台常驻代理。
- **移动端作为本机控屏或 Chrome Cookie 提取目标**：手机端仅可作为受控 `mobile` 浏览器网络出口提供者登记，不承担 `HostScreen` 控屏目标或桌面 Chrome Cookie 提取职责。
- **屏幕录像与历史帧归档**：桌面端与服务端不录制、不持久化任何屏幕视频或历史截图帧；进入模型对话历史的工具图片沿用现有会话存储与保持尺寸策略。

## 需求

### 需求 1：跨平台本机屏幕抓取、像素差分稳定检测与观测帧流（`FP-090`）

**用户故事：** 作为个人空间用户，我希望机器人能低延迟地看清我电脑的真实屏幕、在动作后智能确认界面已渲染稳定，并让我通过只占极少带宽的变化门控帧流实时查看操作画面。

#### 验收标准

1. WHEN 图形化 worker 调用 `HostScreen` 的 `screenshot` 动作或完成任意输入动作 THEN System SHALL 返回按目标显示器缩放至最多 `1280` 像素宽（原显示器更窄时保持原宽）且体积不超过 `250 KB` 的 JPEG 图像与显示器几何信息（`display`、`width`、`height`、`displays`）；超限时 SHALL 先按 `70 -> 55 -> 40` 降质、仍超限再按 `0.75x` 缩宽（下限 `320px`）；机器人运行时 SHALL 使用保持尺寸模式（`preserveDimensions`）且在 `repairImageHistory` 中保留 `HostScreen` 原始像素尺寸以防坐标偏移。
2. WHEN 宿主机连接多块显示器（含负坐标偏移、竖屏或高 DPI 缩放） THEN System SHALL 默认按操作系统主显示器标识（而非枚举序号 `0`）选择目标显示器，允许通过 `display` 指定显示器，并在坐标换算时精确映射至全局逻辑点/物理像素坐标系。
3. WHEN 屏幕会话处于活跃状态且开启变化门控帧流 THEN System SHALL 以 `128×72` 真实灰度采样网格与 `32×18`（576 块）分块比较（单采样点亮度差 `> 6`、最小变化分块 `>= 3`、持续防抖 `>= 150 ms`）决定是否编码发送，绝不依赖操作系统脏区域或帧状态标志；对静止帧 SHALL 做到零 JPEG 编码开销，且将发送速率严格封顶在 `<= 2 fps`（间隔 `>= 500 ms`；语音控屏活跃时封顶 `1 fps` / `1000 ms`）。
4. WHEN 一次 `HostScreen` 批次动作执行完毕且最后一个动作不是 `wait` 或 `screenshot` THEN System SHALL 使用与变化门控相同的真实像素比较执行画面稳定性检测（默认每 `80 ms` 采样、连续静止 `240 ms` 返回 `stable: true`、硬超时 `2000 ms` 返回当前最新帧与 `stable: false` 及可读 `stabilityNote`；语音模式压缩至 `60 ms / 120 ms / 400 ms`，快动作可跳过等待）。
5. WHEN 服务端运行 `ScreenFrameStreamService` 接收设备推流（`botseat-screen-stream-v1`）与客户端订阅 THEN System SHALL 校验设备凭证、活跃中继 `connectionId`、浏览器观看者同源 `Origin`（防 CSWSH）及 10 秒周期重验，在内存中每台设备严格仅保留最新 1 帧（永不落盘、不写日志），对慢观看者（缓冲超 `1 MB`）丢弃旧帧防堆积，并在 `session_end`、断连、关闭开关或撤回时立即清缓存并关闭通道。
6. WHEN 宿主机缺少系统截屏权限（如 macOS 屏幕录制权限） THEN System SHALL 拒绝执行、返回 `permission_missing` 可读说明并触发本机系统权限引导，绝不返回仅含壁纸的空白图冒充成功。

### 需求 2：本机键鼠注入、Background 无障碍、风险确认浮层、边框提示、隐私遮挡与急停（`FP-090`）

**用户故事：** 作为个人空间用户，我希望机器人既能用键鼠完成任意图形操作，也能在不抢鼠标的 Background 模式下精准操作控件，同时通过明显的控屏边框、高风险确认弹窗、密码与隐私遮挡以及随时可用的 `Esc×2`/人工接管保障绝对安全。

#### 验收标准

1. WHEN 图形化 worker 发出 Drive 动作（`click`、`move`、`drag`、`type`、`key`、`scroll`、`wait`）或批处理 `then`（常规最多 9 步、语音控屏最多 31 步，且 `then` 禁止含 `screenshot`） THEN System SHALL 按顺序串行执行，任一步失败立即停止并说明已完成步数且绝不重放已完成动作；当目标 Bot 尚无有效帧、显示器拓扑变化（`display_changed`）或发生过用户接管后，SHALL 拒绝坐标类动作并要求重新截屏（`screenshot_required`）。
2. WHEN 图形化 worker 发出 Background 无障碍动作（`ax_press`、`ax_focus`、`ax_insert_text`、`focus_app`）或语音控屏调用 `/v1/screen/ax-list` THEN System SHALL 通过平台原生无障碍接口（macOS Accessibility，支持 Electron/Chromium 自动启用 `AXManualAccessibility`/`AXEnhancedUserInterface`；Windows UI Automation）操作目标控件而不移动真实指针；目标控件不支持时 SHALL 返回 `ax_unsupported` 且绝不静默降级为 Drive 模式。
3. WHEN 任一待执行动作命中 4 类高风险规则（优先级：`payment` > `delete` > `credentials` > `send`，涵盖交互触发控件点击/无障碍按下、向安全/凭据输入框输入或粘贴、`Cmd/Ctrl+Delete` 删文件、即时通讯应用 `Cmd/Ctrl+Enter` 发送及用户自定义规则，且过滤导航/草稿/历史记录等误报词） THEN System SHALL 在宿主机弹出置顶非抢焦倒计时确认浮层（默认 `15 s`，可配 `3 s..120 s`），仅用户明确点击确认方可执行；用户取消、关闭窗口、信号中止或倒计时到期一律取消执行（返回 `confirmation_cancelled` / `confirmation_timeout`）并禁止自动重试；语音控屏下同步通过帧流发送 `voice_confirmation(pending|resolved)` 事件。
4. WHEN 宿主机处于活跃屏幕会话期间 THEN System SHALL 在受控显示器呈现持续可见的控屏边框提示与顶部状态指示浮层（展示“机器人正在控制此电脑”、含停止/恢复入口，macOS 26 适配原生 `NSGlassEffectView` 液态玻璃并兼容降级），且启用系统防截屏保护（macOS `NSWindowSharingNone` / Windows `WDA_EXCLUDEFROMCAPTURE`）避免浮层被截入发给模型的画面。
5. WHEN 抓取屏幕或读取无障碍元素信息 THEN System SHALL 永不读取或返回密码框/安全文本框（`AXSecureTextField` / `IsPassword`）的内容（`ax-list` 仅保留 `{ idx, role, secure: true }` 并剔除 `title`/`identifier`）；对用户配置的隐私遮挡窗口/应用（如密码管理器、私密窗口）SHALL 在编码前自动涂黑遮蔽对应矩形区域；所有结构化日志与遥测 SHALL 仅记录白名单元数据（`machineId`、`botId`、`callId`、`actions`、`durationMs`、`result`、`reasonCode`），严禁写入截图字节、键入字符或控件标题。
6. WHEN 屏幕会话期间用户在 1 秒内连按两次真实 `Esc`（`Esc×2`）或点击浮层停止入口 THEN System SHALL 立即中断当前与排队调用、释放全部已按下的鼠标与键盘按键（`releaseAll`），进入 `stopped` 状态并拒绝后续调用（`user_stopped`）直至用户主动点击恢复或重启应用；WHEN Drive 执行期间发生真实用户点击、按键或累计位移超过阈值（默认 `24 pt`）的真实鼠标移动 THEN System SHALL 通过注入事件标记精确区分非注入输入，立即暂停注入、释放键鼠、使全部 Bot 缓存帧失效并返回 `user_took_over`；WHEN 无法安装全局输入监听 THEN System SHALL 拒绝进入 Drive 模式（`input_monitor_unavailable`），截图仍可用。
7. WHEN 同一宿主机并发收到多个 Bot 的 `HostScreen` 请求、或遭遇本机开关关闭、休眠、中继断连或调用方取消 THEN System SHALL 串行化排队（单机同刻仅执行 1 个调用，按 `botId` 独立维护最近一帧几何）、在调用取消时立即移出队列，并在关闭开关（`screen_off`）、系统休眠（`system_suspend`）或断连（`machine_disconnected`）时于秒级内中止动作、释放键鼠并停流。
8. WHEN `Spec 009` 实时语音控屏调用 `/v1/screen/voice-session`（`start|stop|emergency_stop`）、`/v1/screen/sync-frame` 或携带 `(voiceSessionId, voiceAuthEpoch)` 执行动作 THEN System SHALL 严格校验 `voiceAuthEpoch` 与帧序号及显示器拓扑一致性，防旧语音代次或过期帧（`frame_stale` / `screen_voice_session_revoked`）穿透执行。

### 需求 3：宿主机硬件指纹、同机去重、出站中继与 `HostMachineGrant` 授权吊销（`FP-091`）

**用户故事：** 作为多设备用户或企业空间员工，我希望我的每台电脑和手机都有稳定不重复的设备身份、无需公网端口即可可靠连接服务端、能一键清理离线或重复记录，并在企业或受控场景下用细粒度授权随时授予或秒级吊销本机访问权。

#### 验收标准

1. WHEN 桌面端在标准应用数据目录正常启动 THEN System SHALL 读取操作系统硬件标识（macOS `IOPlatformUUID`、Windows `MachineGuid`、Linux `/etc/machine-id` 或 `/var/lib/dbus/machine-id`），以命名空间 `botseat:host-machine:fingerprint:v1` 计算单向 SHA-256 指纹并按 `botseat:host-machine:id:v1` 派生 RFC 4122 v5 确定性 `machineId`，通过临时文件加原子硬链接写入共享身份文件（`0600` 权限）；当使用显式 `--user-data-dir` 或隔离测试目录启动时 SHALL 仅在独立目录生成局部身份且不上报硬件指纹。
2. WHEN 设备调用 `POST /api/v0/machines/enroll` 注册并携带 `deviceKind (desktop|mobile)` 与可选 `hardwareFingerprint` THEN System SHALL 校验用户会话与入参，在同一 PostgreSQL 事务内查找到相同 `hardware_fingerprint_hash` 且 `transport = 'relay'` 的历史旧记录：若全部旧记录均为禁用态则返回 `403 machine_disabled`；否则自动将旧记录的 `host_machine_grants` 与 `system_settings(namespace = 'browser_network')` 中的 `machineId`/`sourceOrder` 引用无损迁移至新 `machineId` 并删除重复旧行，同时断开受影响旧连接；对外设备清单响应 SHALL 永不返回注册凭证、凭证哈希、硬件指纹或会话 ID。
3. WHEN 用户触发一键设备清理 `POST /api/v0/machines/cleanup` THEN System SHALL 支持 `mode = "offline"`（删除全部非在线且非 `excludeMachineId` 的离线设备）与 `mode = "duplicates"`（同硬件指纹按当前/在线/启用/有指纹/最近活跃/创建时间降序保留最优 1 条，无指纹历史行按 `device_kind + lower(label)` 去重且永不删除带独立硬件指纹的记录），且在任何模式下均绝不删除当前在线设备或被显式排除的设备。
4. WHEN 宿主机通过纯出站中继通道连接服务端 THEN System SHALL 完整支持 `/connect`、`/poll`（`20 s` 长轮询、`45 s` 在线活性、单批最多 `8` 请求、每机排队与暂存上限 `32`）、`/heartbeat`、`/disconnect` 与 `/requests/:id/{body,response,failure}`；正常完成请求时 SHALL 不唤醒空闲长轮询以避免额外 RTT，失败/取消/超时时 SHALL 立即唤醒以通知宿主机 `cancelled`；大文件上传 SHALL 先流式落盘暂存防内存膨胀；对变更类宿主操作 SHALL 在中继断连后报错并禁止自动重放，且桌面端通过 `NativeActionReceipts` 按 `(botId, callId)` 与参数 SHA-256 指纹实现持久化幂等回执保护。
5. WHEN 在企业空间或受控本机治理下创建与校验 `HostMachineGrant` THEN System SHALL 将授权记录写入 `Spec 002` `host_machine_grants`（必填 `machine_id` 引用 `host_machines(id)`、`owner_user_id`、`scope_type (task|bot)`、`scope_id`、非空 `allowed_capabilities`、布尔 `allow_browser_egress`、`allow_host_shell`、`allow_file_transfer` 及可选 `expires_at`），企业策略关闭时拒绝注册与连接（`403 env_host_machine_unauthorized`），企业空间调用宿主桥接能力时严格校验存在未过期、未吊销且匹配 `(machine_id, owner_user_id, scope_type, scope_id, capability)` 及对应能力开关位的有效授权；高风险宿主机动作如需所有者审批，复用 `approval_requests(kind = 'host_action')`。
6. WHEN 任一授权被单条吊销、整机禁用/删除、员工冻结/离职、登录会话吊销或企业本机策略关闭 THEN System SHALL 在同一事务落盘吊销状态与脱敏审计事件，并在秒级内级联执行中继断连、浏览器网络出口吊销、本机屏幕流撤回，以及正在执行的宿主机 Shell 作业（`host/jobs` 杀进程树）与在途文件传输流即时中止。

### 需求 4：桌面端与移动端浏览器网络出口注册、隧道转发与状态协同（`FP-092`）

**用户故事：** 作为需要稳定访问特定地域或受限站点的用户，我希望电脑（macOS / Windows / Linux）与手机（Android / iOS）都能显式授权作为云电脑浏览器的安全网络出口，并能在电脑操作界面直观查看当前出口状态与一键切换。

#### 验收标准

1. WHEN 桌面端（macOS / Windows / Linux）或移动端（Android / iOS）开启浏览器网络共享 THEN System SHALL 先完成设备登记与 `/channel/connect`，再通过 `GET /api/v0/machines/channel/browser-network-identity` 获取服务端 `deploymentId`，仅在本地针对 `<normalizedServerUrl>#<deploymentId>` 存在用户显式同意记录时，方以子协议 `botseat-browser-network.v1` 建立出站 WebSocket `/api/v0/machines/channel/browser-network` 并发起首个租约挑战（`lease`）。
2. WHEN 服务端 `BrowserNetworkService` 管理多来源路由 THEN System SHALL 将配置持久化于 `system_settings(namespace = 'browser_network')`（含 `deploymentId`、`mode = 'ranked'`、含 `"server"` 且无重复最多 17 项的 `sourceOrder` 及乐观锁 `revision`），支持按 `computer_id` 分机扩展；新授权设备首次取得有效租约时自动加入优先级池（保留显式置顶的 `"server"`）；活动设备断线或租约（`6 s`）超时立即按序 failover，原高优设备恢复后需持续健康 `30 s` 方可执行 failback 以防抖动。
3. WHEN 路由来源变化、手动切换或通道重建 THEN System SHALL 立即生成新 `routeEpoch` 并向所有 peer 发送 `invalidate`，强制 fence 并销毁全部旧 epoch 的流、在途 DNS 与迟到 TCP 套接字，确保旧出口绝不继续转发任何字节。
4. WHEN 桌面或移动 Provider 收到 `Open(id, { host, port, epoch })` 请求 THEN System SHALL 校验 `epoch` 匹配、并发流上限 `64`、流窗口（`128 KiB` / `256 KiB`）与队列上限（`16 MiB`），并对目标执行严格 Public-Only 策略：规范化域名、拒绝 `localhost`/`.local`/带 `%` 区域标识/非公网单播 IP 及 IPv6 过渡段（`64:ff9b::/96`、`64:ff9b:1::/48`、`2001::/23`、`2002::/16`、`3fff::/20`），对 DNS 返回的**全部**解析结果逐一核验（任一非公网即整条拒绝 `destination_blocked`），采用交替双栈 Happy Eyeballs 拨号（DNS `5 s`、单次 TCP `3 s`、总超时 `15 s`）。
5. WHEN 桌面端检测到本机网卡指纹变化（每 5 秒检查）或系统休眠/唤醒，或 Android 前台服务停止/网络回调变化、iOS Active Scene 进入后台或 `NWPathMonitor` 路径变化 THEN System SHALL 立即中止旧连接与流并停止伪造 `ready` 租约；恢复前台与网络后按有界指数退避重新认证与建连。
6. WHEN 用户在电脑操作界面（VNC 顶栏）或设置页查看、重试探测或切换出口 THEN System SHALL 复用 `GET/PATCH /api/v0/server-settings/browser-network` 与 `POST /api/server-settings/browser-network/retry`，展示当前 `runtime.state`、`activeMachineId`、绑定 `(epoch, sourceId)` 的 IPv4/IPv6 连通性状态及全部可选来源；用户确认中断现有连接后通过 `expectedRevision` 乐观锁将所选来源置顶到 `sourceOrder[0]`，若遇版本冲突（`409`）自动刷新最新列表。
7. WHEN 处于企业空间 THEN System SHALL 对高隔离（`isolation_rank > 0`）或专用（`role = 'dedicated'`）云电脑无条件禁止使用员工宿主机作为浏览器出口；对普通企业云电脑仅在存在有效且 `allow_browser_egress = true` 的 `host_machine_grants` 记录时允许注册与路由。

### 需求 5：宿主机 Chrome Cookie 本地加密提取桥接（`FP-095`）

**用户故事：** 作为个人用户，我希望在云电脑浏览器需要复用我本机 Chrome 已登录网站时，能够由本机安全枚举并按精确站点提取解密后的未过期 Cookie，同时保证密钥不残留、明文不落服务端磁盘与日志。

#### 验收标准

1. WHEN 机器人或宿主流程调用 `RequestCookieOriginApproval` 且未提供 `origins`（或为空数组） THEN System SHALL 扫描本机 Chrome `Local State` 中的合法 Profile（仅允许 `Default` 或 `Profile <数字>`，经 `realpath`/`canonicalize` 严格校验位于 Chrome 根目录内防符号链接逃逸），返回可用 `{ origin, profileId, profileDisplayName }` 去重列表（单 Profile 上限 10,000 域名）。
2. WHEN 调用方提交待提取目标列表 THEN System SHALL 限制单次请求不超过 `32` 个精确匹配的列表内 `(profileId, origin)` 组合，严格校验域名格式（防 SQL 注入与非法字符），未命中枚举列表时拒绝并返回明确提示。
3. WHEN 本地执行 Cookie 解密 THEN System SHALL 按平台原生机制读取密钥并解密：
   - macOS：读取 Keychain `Chrome Safe Storage` 口令，PBKDF2-HMAC-SHA1（salt=`"saltysalt"`, 1003 次, 16 字节）解出 AES-128-CBC 密钥（IV 为 16 字节 `0x20`）解密 `v10`；
   - Windows：从 `Local State` 读取 `os_crypt.encrypted_key` 经 DPAPI（`CryptUnprotectData`）解出主密钥，AES-256-GCM 解密 `v10`/`v11`（遇不支持的 `v20` App-Bound Encryption 明确返回 `ChromeCookieEncryptionUnsupported`）；
   - Linux：经 Secret Service（或回退 `"peanuts"`）PBKDF2-HMAC-SHA1（1 次）解密 `v10`/`v11` AES-128-CBC；
   - 当 Chrome SQLite `meta.version >= 24` 时，SHALL 使用常量时间比较校验解密结果前 32 字节等于 `SHA-256(host_key)` 后再截取明文，并跳过已过期记录（WebKit 时间戳换算 `expires_utc / 1e6 - 11644473600`），保留 `secure`、`httpOnly`、`sameSite` 与 CHIPS `partitionKey`。
4. WHEN 解密完成、失败或请求中止 THEN System SHALL 使用内存清零（`zeroize`）立即擦除派生密钥与口令缓冲，绝不将 Cookie 明文或密钥写入服务端数据库、临时文件或任意级别日志；发生权限或格式错误时 SHALL 返回结构化错误分类（`ChromeSafeStoragePermissionError`、`ChromeCookieImportPermissionError`、`ChromeCookieEncryptionUnsupported`、`ChromeCookieImportError`）。

### 需求 6：宿主机 Shell 执行与文件互传（`FP-098`，`KEEP`）

**用户故事：** 作为需要机器人协同处理本机工程文件与命令行工具的用户（或受控企业授权员工），我希望机器人能列出我已连接且已授权的宿主机、按需执行受控本机 Shell 作业并在宿主机与云电脑之间安全互传文件（单文件上限 `256 MiB`），同时支持随时撤权并立即中止正在执行的命令与传输。

#### 验收标准

1. WHEN 机器人或虚拟电脑调用 `ListMachines`（或内部观测路由 `/api/internal/machines/observe`、偏好解析 `/api/internal/machines/preferred`） THEN System SHALL 返回当前用户/作用域下可见的已登记宿主机列表（含 `machineId`、`displayName`、`deviceKind`、在线态与已授权能力摘要如 `allowHostShell`/`allowFileTransfer`/`allowBrowserEgress`），严禁暴露设备注册凭证、凭证哈希、硬件指纹或会话 ID。
2. WHEN 机器人发起宿主机 Shell 作业（通过内部作业路由 `host/jobs` 经出站中继转发至宿主机 `/v1/shell` 与 `/v1/await-shell`） THEN System SHALL：
   - 严格校验设备在线且启用；在受控/企业模式下强制校验存在未过期、未吊销且 `allow_host_shell = true` 的有效 `host_machine_grants` 记录（缺失或为 `false` 一律返回 `403 env_host_machine_unauthorized`）；
   - 按独立作业 ID 追踪运行态、退出码、有界 `stdout`/`stderr` 截断缓冲与超时控制，支持异步等待（`await-shell`）与显式取消/终止整棵子进程树；
   - 严禁在中继断连后自动重放已发出的宿主机 Shell 命令（防重复副作用）。
3. WHEN 机器人执行 `CopyToBox`（从宿主机上传文件至虚拟电脑）或 `CopyFromBox`（从虚拟电脑下载文件至宿主机） THEN System SHALL：
   - 在受控/企业模式下强制校验有效 `host_machine_grants` 且 `allow_file_transfer = true`（否则返回 `403 env_host_machine_unauthorized`）；
   - 强制执行 **`256 MiB`（`268,435,456` 字节）单文件硬上限**，超限在元数据握手或流式写入阶段立即拒绝（`413 file_transfer_too_large`）并清理临时文件；
   - 全程采用流式落盘暂存（零整文件读入内存），校验目标路径合法性并使用 `O_NOFOLLOW` 防止符号链接穿越与目录逃逸，完成后校验字节长度与 SHA-256 一致性并自动清理暂存文件。
4. WHEN 宿主机授权（`allow_host_shell` / `allow_file_transfer`）被单条吊销、授权过期、整机禁用/删除、登录会话撤销或中继断开 THEN System SHALL 在秒级内向该机下发中止指令：立即终止所有运行中的 `host/jobs` 宿主机 Shell 进程树、切断在途 `CopyToBox`/`CopyFromBox` 数据流并清理未完成临时文件，拒绝后续轮询与新作业。

### 需求 7：空间安全边界、工具可见性隔离与跨 Spec 协同

**用户故事：** 作为个人与企业双空间架构的守护者，我希望本机能力在不同空间、不同 Agent 角色与不同设备类型之间边界清晰，既不向无权角色暴露危险工具，也不在企业空间泄漏个人控屏入口。

#### 验收标准

1. WHEN 服务端运行在企业空间 THEN System SHALL 在权威层将所有设备的 `screen` 状态固定为 `unavailable`、忽略设备心跳中的 `screen` 字段、拒绝 `/api/internal/machines/screen`、`/api/v0/machines/channel/screen-stream` 及 `/api/v0/machines/:id/screen-stream`（返回 `403 screen_space_unsupported`），且桌面端隐藏全部本机屏幕控制开关与设置。
2. WHEN 机器人构造工具目录 THEN System SHALL 仅在个人空间、存在至少一台已连接且屏幕状态为 `ready` 或 `needs_permission` 的 `desktop` 设备，且当前执行体为非 `research_readonly` 的 `computerUse` 图形化 worker 时暴露 `HostScreen` 工具；主机器人仅在存在可用本机屏幕设备时获得“可委派 `computerUse` worker 操作本机屏幕”的提示；自动化任务本身与其他子 Agent 均不可直接看到 `HostScreen`。
3. WHEN 机器人未指定 `machineId` 调用 `HostScreen` THEN System SHALL 依次按“用户最近一条消息的来源设备 `preferred` → 唯一可用在线桌面设备”路由；存在多台可用桌面设备且无来源偏好时 SHALL 返回 `409 screen_machine_ambiguous` 并列出各设备状态，绝不随机挑选；若来源设备离线或禁用，SHALL 明确报错而不静默漂移至另一台电脑。
4. WHEN 客户端或服务端记录审计日志、结构化运行日志或遥测事件 THEN System SHALL 严禁包含设备注册凭证、硬件指纹原文、截图 base64、用户输入文本、被点击控件标题、密码框内容与 Chrome Cookie 明文。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 机器人经出站中继调用一次 `HostScreen` THEN System SHALL 将中继自身开销（不含捕获与图像上传）控制在 `<= 2 × RTT + 50 ms`，连续动作（间隔小于 1 RTT）不因轮询重建增加额外往返。
2. WHEN 桌面端捕获并编码一帧 `1280` 宽 JPEG 截图 THEN System SHALL 在 `<= 100 ms` 内完成，且每帧体积硬性控制在 `<= 250 KB`；静止或仅存在时钟/光标抖动画面时，帧流推送带宽接近 `0 bps`（零 JPEG 编码）。
3. WHEN 浏览器网络出口转发高并发网页流量 THEN System SHALL 支持单通道最高 `64` 条并发流、单帧最高 `64 KiB`、流控窗口 `128 KiB` / `256 KiB` 与背压队列上限 `16 MiB`，内存占用严格有界。

### 非功能需求 2：可靠性

1. WHEN 中继连接中断、桌面端异常退出或系统休眠 THEN System SHALL 保证在途变更不自动重放、已按下的键鼠在退出/断连瞬间自动释放（`releaseAll`），且不会留下僵尸捕获任务或悬挂租约。
2. WHEN 发生设备重装、多实例并发启动或网络切换 THEN System SHALL 通过原子硬链接保护本地 `machine-id` 不被覆盖，通过数据库事务原子迁移同指纹设备的授权与路由顺序，并通过 `routeEpoch` fencing 保证网络切换零串流。
3. WHEN 发生高风险确认浮层渲染异常、关闭或超时 THEN System SHALL 遵循 Fail-Closed 原则一律判定为取消，绝不误放行高风险操作。

### 非功能需求 3：可维护性

1. WHEN 新增平台支持（如完善 Linux Wayland 捕获/输入）或二期重新开启延后能力（`FP-093`/`FP-094`） THEN System SHALL 只需实现独立 Trait 适配器或在 `capabilities` 路由表中增量注册，无需改动服务端中继、数据库表结构或工具契约。
2. WHEN 排查宿主机连接、控屏、网络出口或 Cookie 提取故障 THEN System SHALL 提供结构化、零敏感内容泄漏的原因码日志与状态诊断接口。

## 成功定义

- `FP-090`、`FP-091`、`FP-092`、`FP-095`、`FP-098` 全部 5 项 `KEEP` 能力在 macOS 与 Windows 真机及 PG17 集成测试中 100% 闭环通过，且 `FP-093`、`FP-094` 已明确记录为 `DEFER` 零歧义；
- `HostScreen` 完整链路（截图 → 坐标点击/Background 无障碍 → 像素稳定返回 → 高风险倒计时拦截 → `Esc×2`/用户接管中断 → 变化门控帧流观测）全部通过自动化单元测试、PG17 集成测试与真机验收清单；
- 宿主机硬件指纹同机去重、设备类型区分、一键清理、`HostMachineGrant` 范围校验（含 `allow_browser_egress`/`allow_host_shell`/`allow_file_transfer`）与秒级级联吊销 100% 通过 PG17 事务与并发测试；
- 桌面端（macOS/Windows/Linux）与移动端共享 Rust 引擎通过 `botseat-browser-network.v1` 协议对拍、Public-Only 拦截、epoch fencing、手动重试探测与断线 failover / 30 秒 failback 验证；
- `FP-098`（`ListMachines`、`CopyToBox`、`CopyFromBox`、`host/jobs`、`256 MiB` 上限、未授权拒斥及运行中即时撤权中止）100% 通过黑盒集成与并发撤权验收；
- Chrome Cookie 两阶段枚举与跨平台加密解密通过自动化样本测试，安全审计确认磁盘与日志零明文、零截图、零密钥泄漏。
