# 设计文档 - 本机屏幕控制与宿主机桥接

状态：Ready for Review

## 1. 概述

### 1.1 目标

- 将宿主机核心协议、像素差分/稳定性检测、风控规则、硬件指纹派生、浏览器网络多路复用、Chrome Cookie 解密以及宿主机 Shell/文件互传（`FP-098`）收敛到纯 Rust 共享 Crate（`botseat-core` + `botseat-host-bridge`），让 Tauri v2 桌面端与 Flutter+Rust Core 移动端共用单一权威实现；
- 在服务端 `botseat-server` 与 `botseat-db` 完整实现纯出站中继、同硬件指纹事务级去重合并、一键清理、`HostMachineGrant` 细粒度授权（含 `allow_browser_egress`/`allow_host_shell`/`allow_file_transfer`）与秒级级联吊销、`BrowserNetworkService` 路由仲裁（含手动重试探测）以及零落盘内存帧流服务 `ScreenFrameStreamService`；
- 将平台相关的本机屏幕捕获、键鼠注入、全局急停监听、无障碍操作与隐私遮挡隔离在薄平台 Trait（`HostScreenPlatform`）中，首期完整落地 macOS 与 Windows 原生后端并预留 Linux 可插拔适配；
- 严格复用 [Spec 002 83 表单一事实源](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 的 4 张物理表（`host_machines`、`host_machine_grants`、`approval_requests`、`system_settings`），零新增冗余表或未登记列；严守个人/企业空间边界与零敏感落盘红线。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 2（`FP-090` 本机屏幕控制闭环）
- `requirements.md` 需求 3（`FP-091` 宿主机硬件指纹、中继与授权吊销）
- `requirements.md` 需求 4（`FP-092` 桌面与移动端浏览器网络出口桥接）
- `requirements.md` 需求 5（`FP-095` 宿主机 Chrome Cookie 本地加密提取桥接）
- `requirements.md` 需求 6（`FP-098` 宿主机 Shell 执行与文件互传）
- `requirements.md` 需求 7（空间安全边界、工具可见性隔离与跨 Spec 协同）
- `requirements.md` 非功能需求 1 ～ 非功能需求 3

### 1.3 技术约束

- **Workspace 架构**：
  - `crates/botseat-core`：零 IO 纯领域类型与算法（`HostScreenInput`/校验、128×72 像素差分与变化门控滤波器、高风险分类器 `assess_high_risk_action`、12 字节 `botseat-browser-network.v1` 帧编解码与 Public-Only IP/域名策略、硬件指纹哈希与 UUID v5 派生公式、错误码枚举）。
  - `crates/botseat-db`：严格对齐 `Spec 002` 的 `sqlx` PG17 仓储（`host_machines`、`host_machine_grants`、`approval_requests`、`system_settings`），负责同指纹事务去重合并与清理。
  - `crates/botseat-server`：`MachineRelay`、`MachineService`、`HostMachineGrantService`、`BrowserNetworkService` 与 `ScreenFrameStreamService`。
  - `crates/botseat-computer`：图形化 `computerUse` worker 工具门控（`HostScreen` 注册、保持尺寸图片保真 `preserveDimensions` 与 `repairImageHistory`、主机器人委派提示）及内部中继调用客户端。
  - `crates/botseat-host-bridge`（客户端共享 Rust Crate）：供 Tauri v2 桌面端（`apps/desktop/src-tauri`）与移动端（`Spec 014` `flutter_rust_bridge` / `UniFFI`）共同复用，包含 `MachineEnrollmentClient`、`BrowserNetworkProviderEngine`（Mux + Lease + Happy Eyeballs）、`NativeActionReceipts`、`ChromeCookieCollector`、`ScreenController`、`HostScreenFrameStream` 及平台 Trait `HostScreenPlatform`。
- **平台原生能力**：
  - **macOS**：`ScreenCaptureKit` / `CoreGraphics`（截屏）、`CGEvent`（驱动注入与 `.listenOnly` 全局监听）、`ApplicationServices` AXUIElement（Background 无障碍 + `AXManualAccessibility`/`AXEnhancedUserInterface`）、`IOKit`/`ioreg`（`IOPlatformUUID`）、`Security.framework`（Keychain `Chrome Safe Storage`）、`objc2-app-kit`（`NSGlassEffectView` 液态玻璃边框与确认浮层 + `NSWindowSharingNone` 防截屏）。
  - **Windows**：`DXGI Desktop Duplication` / `Windows.Graphics.Capture`（截屏）、`SendInput` 与低级键鼠监听钩子（`WH_KEYBOARD_LL`/`WH_MOUSE_LL` + `dwExtraInfo` 注入标记）、`UI Automation`（Background 无障碍）、注册表 `HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid`、DPAPI `CryptUnprotectData`（Chrome Cookie）、`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`（防截屏浮层）与 Mica/Acrylic 材质。
  - **Linux**：X11（`x11rb` / XTest / XShm）基础适配与可插拔 Trait、`/etc/machine-id` 或 `/var/lib/dbus/machine-id`、Secret Service（`dbus`）Chrome Cookie 解密。
- **数据存储与安全红线**：
  - 严禁将屏幕帧、Chrome Cookie 明文或硬件指纹原文写入数据库、临时磁盘或任何日志；
  - 密钥与口令缓冲使用 `zeroize::Zeroizing` 自动清零；
  - `FP-093`（macOS iMessage 桥接）与 `FP-094`（macOS 通讯录桥接）已裁决为 `DEFER`，不在本 Spec 实现，仅在 `host_machines.capabilities` JSONB 与 `HostCapabilitiesDispatcher` 中保留未来可扩展槽位。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    subgraph Computer["容器 2：botseat-computer"]
        Worker["computerUse Worker\n(HostScreen 工具 + 保持尺寸保真)"]
        CompNet["BrowserNetworkClient\n(role=computer, SOCKS/TUN)"]
    end

    subgraph WorkerSrv["容器 1：worker (botseat-server + PG17)"]
        PG[("PG17 (Spec 002)\nhost_machines\nhost_machine_grants\napproval_requests\nsystem_settings")]
        MS["MachineService +\nHostMachineGrantService"]
        Relay["MachineRelay\n(纯出站长轮询 + 暂存)"]
        SFS["ScreenFrameStreamService\n(内存最新1帧, WS转发)"]
        BNS["BrowserNetworkService\n(唯一路由权威 + Epoch Fencing)"]
        Voice["LiveVoiceCoordinator\n(Spec 009 实时语音控屏)"]
    end

    subgraph Desktop["桌面端 (apps/desktop/src-tauri + botseat-host-bridge)"]
        Enroll["MachineEnrollmentClient +\nHardwareIdentity"]
        Bridge["Local HostBridge +\nNativeActionReceipts"]
        SC["ScreenController +\nPixelDiff/Stability +\nRiskGuard + FrameStream"]
        UI["Tauri 原生浮层\n(防截屏边框 + 倒计时确认窗)"]
        Plat["HostScreenPlatform\n(macOS / Windows / Linux)"]
        Cookies["ChromeCookieCollector\n(Keychain / DPAPI / SecretService)"]
        DNet["DesktopBrowserNetwork\n(ConsentStore + 网卡监听)"]
    end

    subgraph Mobile["移动端 (Spec 014 Flutter + Rust Core)"]
        MNet["MobileBrowserNetwork\n(Android FGS / iOS Active Scene)"]
    end

    Worker -->|选择设备 & /v1/capabilities| MS
    Voice -->|voice-session/sync-frame/ax-list| MS
    Voice <-->|内存帧订阅| SFS
    MS --> PG
    MS --> Relay
    Relay <==>|出站 HTTPS 长轮询| Enroll
    Enroll --> Bridge
    Bridge --> SC
    Bridge --> Cookies
    SC --> UI
    SC --> Plat
    SC ==>|WSS botseat-screen-stream-v1| SFS
    CompNet <==>|WSS botseat-browser-network.v1| BNS
    DNet <==>|WSS botseat-browser-network.v1| BNS
    MNet <==>|WSS botseat-browser-network.v1| BNS
    BNS --> PG
```

### 2.2 模块职责

| 模块 | 所属 Crate / 目录 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- | --- |
| `host_screen_core` | `crates/botseat-core` | `HostScreenInput` 解析、128×72 像素差分与 `ChangeGatedFrameFilter`、高风险分类器 `assess_high_risk_action`、坐标系换算与元数据白名单日志结构 | 动作 JSON、灰度采样网格、AX 元素元数据 | 校验后动作、差分决策、高风险匹配结果、脱敏日志 |
| `browser_network_core` | `crates/botseat-core` | `botseat-browser-network.v1` 12 字节帧编解码、`OpenTarget` 校验、Public-Only IP/域名/IPv6 过渡段过滤 | 原始字节帧、目标 host/port、DNS 结果 | 结构化帧、合法公网地址列表或 `destination_blocked` |
| `machine_identity` | `crates/botseat-core` + `crates/botseat-host-bridge` | 跨平台硬件 ID 读取、命名空间 SHA-256 指纹与 UUID v5 `machineId` 派生、共享文件原子硬链接读写 | 平台硬件查询结果、数据目录路径 | `{ machineId, hardwareFingerprint, identityPath }` |
| `MachineRepo & GrantRepo` | `crates/botseat-db` | `host_machines`、`host_machine_grants`、`approval_requests`、`system_settings` PG17 异步仓储、同指纹事务去重合并与一键清理 | 注册/心跳/清理/授权命令 | 持久化实体、合并影响列表 |
| `MachineRelay & MachineService` | `crates/botseat-server` | 纯出站长轮询中继、上传流式落盘暂存、设备类型区分、智能目标机选择（`preferred`→唯一可用）、企业空间屏幕拒绝与级联撤回回调 | 出站轮询、内部调用、心跳、清理请求 | 转发响应、设备清单、`connectionId` |
| `HostMachineGrantService` | `crates/botseat-server` | 企业本机开关治理、`HostMachineGrant` 生命周期管理、作用域/能力校验、浏览器出口反扩散守卫、秒级级联吊销与脱敏审计 | 授权创建/吊销、调用校验上下文 | 授权视图、放行或 `403 env_host_machine_unauthorized` |
| `BrowserNetworkService` | `crates/botseat-server` | 唯一路由权威、乐观锁 `revision`、`sourceOrder` 持久化、route epoch fencing、断线 failover 与 30s failback、双端 WS 帧转发与诊断 | 设备/云电脑 WS 帧、设置更新 PATCH | `BrowserNetworkView`、路由下发与流转发 |
| `ScreenFrameStreamService` | `crates/botseat-server` | `botseat-screen-stream-v1` 发布者与观看者 WS 管理、CSWSH Origin 校验、10s 会话重验、单机内存最新 1 帧缓存与 1MB 背压丢帧 | 设备帧/确认/结束事件、观看者连接 | 内存最新帧、实时转发、`session_end` |
| `ScreenController & FrameStream` | `crates/botseat-host-bridge` | 单机串行执行队列、按 `botId` 帧几何管理、`waitForStableScreen`、高风险倒计时确认协调、30s 会话管理、`Esc×2`/接管急停与语音代次校验 | `HostScreenInput`、语音会话指令、用户输入事件 | `HostScreenResponse`、状态变迁、出站变化帧 |
| `HostScreenPlatform` | `apps/desktop/src-tauri/src/host_screen/` | macOS/Windows/Linux 原生截屏、懒编码、隐私遮挡涂黑、键鼠注入、全局监听、无障碍操作、原生防截屏边框浮层与倒计时确认窗 | 平台抽象动作、遮挡规则、会话状态 | 原始位图/JPEG、AX 控件树、真实用户输入事件 |
| `ChromeCookieCollector` | `crates/botseat-host-bridge` | Chrome `Local State` 解析、Profile 路径防逃逸校验、SQLite 只读查询、跨平台 Keychain/DPAPI/SecretService 解密与 `zeroize` | 枚举请求或 ≤32 条 `(profileId, origin)` | 可用域名列表或解密后未过期 Cookie 列表 |
| `HostShellAndTransfer` | `crates/botseat-host-bridge` + `crates/botseat-computer` | 宿主机 Shell 作业执行器（独立进程组、有界输出、撤权杀树）与 `256 MiB` 流式文件互传器（`ListMachines`/`CopyToBox`/`CopyFromBox`、`O_NOFOLLOW` 路径防逃逸） | `host/jobs` 命令、双向文件流、撤权取消信号 | 作业状态与有界输出、SHA-256 校验后的文件传输结果 |
| `BrowserNetworkProviderEngine` | `crates/botseat-host-bridge` | 桌面与移动端共用的出站 WS 客户端、租约 2s 续期、64 路 Mux、Happy Eyeballs 拨号、网卡/前后台切换自动 fence 重连 | 本地授权、enrollment 连接、平台网络事件 | `NetworkSharingStatus`、公网 TCP 流转发 |

### 2.3 关键流程

#### 2.3.1 硬件指纹派生、同机注册去重合并与一键清理（`FP-091`）

1. **客户端身份解析**：
   - 判断是否处于标准共享启动（存在 `appDataPath`、命令行不含 `--user-data-dir` 且 `userDataPath` 位于 `appDataPath` 内）。隔离启动直接读写 `<userDataPath>/machine-id` 且 `hardwareFingerprint = null`。
   - 标准启动读取共享路径 `<appDataPath>/BotSeat/machine-id`：若已存在合法 UUID 直接复用；否则按平台读取硬件 ID（macOS `IOPlatformUUID` / Windows `MachineGuid` / Linux `/etc/machine-id`），计算 `fingerprint = SHA-256("botseat:host-machine:fingerprint:v1:<platform>:<raw_lower>")`，再计算 `SHA-256("botseat:host-machine:id:v1:<fingerprint>")` 前 16 字节并置 RFC 4122 v5 与 variant 1 位得到确定性 `machineId`。
   - 写盘时先以 `O_CREAT | O_EXCL`（权限 `0600`）写入临时文件，再用原子硬链接发布至 `machine-id`（遇 `EEXIST` 则回读已存在文件，彻底避免并发启动竞争覆盖）。
2. **服务端注册去重事务（`POST /api/v0/machines/enroll`）**：
   - 校验用户会话与参数（UUID `machineId`、`label` 1..=200、`deviceKind in {desktop, mobile}`、可选 `hardwareFingerprint` 正则 `^[a-z0-9:_-]{16,128}$`），签发 32 字节随机 `base64url` 凭证并仅存其 SHA-256 哈希。
   - 在单个 PG 事务内查询 `host_machines` 中同 `hardware_fingerprint_hash`、同 `transport = 'relay'` 且 `machine_id != current` 的重复记录：
     - 若当前 `machine_id` 已存在且 `enabled = false`，或当前不存在但历史重复记录全部为 `enabled = false`，直接拒斥 `403 machine_disabled`；
     - `UPSERT` 当前 `host_machines` 记录；
     - 若存在重复旧记录 `duplicate_ids`：将其 `host_machine_grants.machine_id` 全部迁移至新 `machine_id`；扫描 `system_settings(namespace = 'browser_network')` JSONB 中引用了 `duplicate_ids` 的 `machine_id` 与 `source_order`（反序列化兼容 `#[serde(alias = "sourceOrder")]` / `machineId`）并原地去重替换为新 `machine_id`；最后删除 `duplicate_ids`。
   - 事务提交后，对 `[machineId, ...duplicate_ids]` 立即触发 `relay.disconnect`、`onNetworkRevoke` 与 `onScreenRevoke`，确保旧连接不残留。
3. **一键清理（`POST /api/v0/machines/cleanup`）**：
   - 构造保护集：`excludeMachineId` ∪ 当前全部在线设备（`connected == true`），任何清理模式均永不触碰保护集。
   - `mode = "offline"`：批量删除不在保护集中的所有离线记录。
   - `mode = "duplicates"`：按排序键 `(is_current, is_connected, is_enabled, has_fingerprint, last_seen_at, created_at)` 降序保留每组最优 1 条：先按相同 `hardware_fingerprint_hash` 分组去重；再对尚未标删的记录按 `device_kind + ":" + lower(trim(label))` 分组，且**严格只删除无 `hardware_fingerprint_hash` 的旧记录**（绝不误删带独立硬件指纹的其他真机）。

#### 2.3.2 纯出站中继、`HostMachineGrant` 校验与秒级级联吊销（`FP-091`）

1. **纯出站中继（零公网端口与省 RTT 优化）**：
   - 设备凭证认证头：`Authorization: Bearer <credential>`、`x-botseat-machine-id`、`x-botseat-connection-id`。
   - `/channel/connect` 签发随机 `connectionId` 并更新 `last_seen_at`；设备持续发起 `/channel/poll`（传入 `active` 列表与最新 `label`/`capabilities`，服务端 `20 s` 长轮询，每批最多下发 `8` 个请求描述符，单机排队+暂存上限 `32`，超过 `45 s` 无心跳或无浏览器网络租约续活即自动断连）。
   - **RTT 优化**：请求正常完成时不唤醒处于等待中的长轮询，使后续连续动作立即由挂起的长轮询秒级接走，节省 1 个完整 RTT；仅在请求失败、超时或调用方取消时唤醒轮询并随 `cancelled` 数组下发中止通知。
   - **流式上传与不重放**：大文件 `PUT /v1/file-transfer/:id` 在服务端先流式落盘暂存至私有临时文件以获得精确 `Content-Length` 并防止内存溢出；中继断开时所有在途请求立即以 `409 machine_disconnected` 失败，明示调用方检查结果且绝不自动重放。
   - **本地幂等回执（`NativeActionReceipts`）**：桌面端对具外部副作用的本地能力按 `(botId, callId)` 与参数 SHA-256 落盘三态回执（`running` / `completed` / `uncertain`，临时文件原子重命名，`0600`），同参已完成直接返回缓存结果，同 `callId` 异参或 `uncertain` 严格拒绝自动重复执行。
2. **受控授权校验与吊销**：
   - 个人空间：`assertRoutable` 校验 `enabled && transport == 'relay' && sessionValid`，零回归。
   - 企业空间：`HostMachineGrantService.assertAuthorized` 依次校验：① 企业策略允许宿主机访问（`BOTSEAT_ENTERPRISE_ALLOW_HOST_MACHINE` 且 Hub 策略未关闭）；② `host_machines.enabled = true`；③ `owner_user_id` 匹配当前企业员工；④ 存在有效 `host_machine_grants` 记录满足 `machine_id`、`owner_user_id`、`scope_type (task|bot)`、`scope_id`、`revoked_at IS NULL`、`expires_at IS NULL OR expires_at > NOW()` 且 `allowed_capabilities` 显式包含目标能力。高风险动作如需人工确认，创建 `approval_requests(kind = 'host_action')` 并等待所有者裁决。
   - 任一吊销触发点（单条 `revokeGrant`、整机 `revokeAllForMachine`、禁用设备 `setEnabled(false)`、员工冻结/离职 `revokeAllForOwner`、会话撤销 `revokeSession`、企业策略关闭 `setEnterpriseHostMachinePolicy(false)`）均落盘审计事件并级联调用 `relay.disconnect(id)` + `browserNetwork.revoke(id)` + `screenStream.revoke(id)` + `hostJobs.abortAllForMachine(id)`（即时终止在途宿主机 Shell 进程树与文件传输流），秒级清空全部活跃通道。

#### 2.3.3 跨平台浏览器网络出口注册、Epoch Fencing 与手动切换（`FP-092`）

1. **Provider 启动与显式同意**：
   - 桌面端（macOS/Windows/Linux）或移动端（`Spec 014` Android 前台服务 / iOS Active Scene）在完成 `enroll` 与 `/channel/connect` 后，请求 `GET /api/v0/machines/channel/browser-network-identity` 拿到 UUID 格式 `deploymentId`。
   - 检查本地 `NetworkConsentStore`（持久化键 `<normalizedServerUrl>#<deploymentId>`，串行写队列防撤回竞态）：仅当用户显式开启共享才建立出站 `WSS /api/v0/machines/channel/browser-network`（子协议 `botseat-browser-network.v1`，禁止携带 `Origin` 头）。
2. **租约与路由仲裁**：
   - Provider 发送 `Control(op="lease", nonce(43B), deploymentId, maxWindow(128KiB|256KiB))`，每 `2 s` 续期一次；服务端租约有效期 `6 s`，每 `10 s` 复验设备认证与中继连接。
   - 首次获得有效租约的设备由 `BrowserNetworkService.registerProvider` 自动加入 `system_settings(namespace = 'browser_network')` 的 `source_order`（HTTP/WS 线协议统一映射为 `sourceOrder`，插在末尾 `"server"` 之前以保留显式置顶的服务器出口；企业模式先经 `canUseAsBrowserEgress` 守卫拦截高隔离/专用云电脑与无 `allow_browser_egress` 授权设备）。
   - 服务端下发 `route { mode, machineId, revision, epoch, streamWindow, available }`，双方回送 `Control(op="applied")` 完成生效。
3. **Epoch Fencing、Public-Only 拨号与手动切换**：
   - 任何 `sourceOrder` 变更、设备断线、租约过期、网卡指纹变化（桌面每 5s 采样非回环网卡）或移动端网络切换/退后台，服务端立即生成新 UUID `routeEpoch`、清空流表并向所有 peer 广播 `Control(op="invalidate")`，彻底截断旧 epoch 流量。
   - Provider 收到 `Open(id, { host, port, epoch })`：校验 `epoch`、流数 `<= 64`，调用 `canonicalHost` 与全量 DNS 解析（超时 `5 s`），逐一校验所有解析 IP 均通过 `publicAddress`（拒绝回环/私网/链路本地/多播及 `64:ff9b::/96`、`64:ff9b:1::/48`、`2001::/23`、`2002::/16`、`3fff::/20`），再按双栈交替 Happy Eyeballs（间隔 `250 ms`、单次拨号 `3 s`、总超时 `15 s`）建立半关闭 TCP 并进入 `Ready` / `Data` / `Window` / `Fin` / `Reset` 双向流控泵送。
   - 用户在电脑操作界面（VNC 顶栏）手动选择来源并确认中断后，提交 `PATCH /api/v0/server-settings/browser-network`（`expectedRevision` + 将目标置顶的新 `sourceOrder`），服务端 CAS 更新落盘 `source_order` 后立刻 `reconcile(preferFirst=true, forceFence=true)`；支持 `POST /api/v0/server-settings/browser-network/retry`（兼容 `/api/server-settings/browser-network/retry`）触发当前出口健康重试探测与必要重建；活动设备断连时立即 failover，恢复后需连续稳定 `30 s` 方自动 failback。

#### 2.3.4 跨平台本机屏幕抓取、隐私遮挡、像素差分与稳定等待（`FP-090`）

1. **抓取、隐私遮挡与预算压缩**：
   - `HostScreenPlatform::displays()` 枚举显示器并标明系统主显示器（`primary = true`）、全局坐标边界 `bounds` 与缩放比 `scaleFactor`；计算 `displayTopologyKey` 指纹。
   - 抓取目标显示器按 `maxWidth = 1280` 等比缩放（显示器更窄时不放大）；在编码前查询用户配置的隐私遮挡窗口/应用列表（如密码管理器、自定义隐私应用），从系统窗口列表获取其在目标显示器上的可见矩形并直接在位图缓冲中涂黑遮蔽。
   - 从 4 字节/像素原始位图直接下采样生成 `128×72` 灰度样本（9,216 字节，RGB 均值与 BGRA/RGBA 字节序无关），实现懒编码句柄 `ScreenRawCapturedFrame`：静止帧在像素差分阶段直接丢弃，**零 JPEG 编码耗时**。
   - 需编码发送时执行阶梯预算压缩（硬上限 `250 KB`）：依次尝试 JPEG 质量 `70 -> 55 -> 40`；若仍超 `250 KB`，再以 `0.75x` 逐步缩宽（下限 `320 px`）并以质量 `40` 编码。
2. **变化门控帧流（`ChangeGatedFrameFilter` + `HostScreenFrameStream`）**：
   - 将当前 `128×72` 样本与上一已发送帧基线按 `32×18`（576 块，每块 4×4 采样点 / 40×40 px）比较：单点 `|curr - prev| > 6` 记为脏分块。
   - 变化判定顺序：① `changedTiles == 0` 丢弃（`unchanged`）；② `changedTiles < 3`（约 0.52%，过滤时钟与光标抖动）重置防抖并丢弃（`below_area_threshold`）；③ 持续变化时长 `< 150 ms` 丢弃（`debouncing`）；④ 距上次发送 `< 500 ms`（`2 fps` 硬上限；语音控屏活跃时 `< 1000 ms` 即 `1 fps`）丢弃（`rate_limited`）；通过后才调用懒编码器产出 JPEG 并经 `botseat-screen-stream-v1` WS 推送。
3. **画面稳定性检测（`waitForStableScreen`）**：
   - 批次动作执行完毕且最后一步不是 `wait` 或 `screenshot`（且非语音快动作）时，暂停周期帧流，以 `pollIntervalMs = 80 ms` 持续抓取原始样本对比静默基线（阈值 `> 6`、最小分块 `>= 3`）。
   - 若连续 `>= 240 ms` 无有效变化（且至少采样 2 次），立即编码返回当前最新帧并设 `stable: true`；若达到 `timeoutMs = 2000 ms` 仍未稳定（如持续视频/加载动画），返回当前帧、`stable: false` 与可读 `stabilityNote`（语音模式下自动收紧为 `60 ms / 120 ms / 400 ms`）。

#### 2.3.5 Drive/Background 执行、高风险倒计时确认、浮层与急停（`FP-090`）

1. **串行队列与坐标校验**：
   - `ScreenController` 单机串行执行所有 `HostScreen` 请求（FIFO 队列，调用方取消立即出队），按 `botId` 独立维护 `BotFrameGeometry { displayIndex, displayId, bounds, scaleFactor, frameWidth, frameHeight, topologyKey, voiceAuthEpoch?, frameSeq? }`。
   - 坐标类动作必须存在该 `botId` 的有效帧且当前显示器 `topologyKey` 未变（否则返 `screenshot_required` 或 `display_changed`）；帧像素 `(x, y)` 线性映射至全局屏幕坐标。
   - 语音控屏模式下，额外校验 `voiceAuthEpoch`、`frameSeq` 与拓扑完全一致，不匹配立刻返回 `frame_stale` 或 `screen_voice_session_revoked`。
2. **高风险守卫与倒计时确认浮层**：
   - 在每步动作执行前调用 `inspectTarget`（严禁读取输入框值，只取 `role`/`subrole`/`title`/`description`/`identifier`/`appName`/`bundleId`/`secure`）并运行 `assess_high_risk_action`：
     - 优先级 `payment` > `delete` > `credentials` > `send`；
     - 只读动作（`screenshot`/`wait`/`move`/`scroll`/`drag`/`ax_focus`）永不触发；
     - `type`/`ax_insert_text` 仅在目标为密码框/凭据字段（`AXSecureTextField`/关键词规则）时触发 `credentials`，在普通编辑器输入“发送/删除”等词不误报；
     - `click`/`ax_press` 仅对交互控件角色（`AXButton`/`AXMenuItem` 等）触发，并经 `FALSE_POSITIVE_LABEL_PATTERNS` 与 `SAFE_EXACT_TITLES` 过滤“已发送/草稿/回收站/支付记录/取消”等误报；
     - `key` 检测粘贴入密码框（`Cmd/Ctrl+V`）、非输入框内的 `Cmd+Backspace/Delete`（Finder/列表）、通讯软件内的 `Cmd/Ctrl+Enter`，以及聚焦高风险按钮时的 `Return`/`Space`。
   - 命中后弹出 Tauri 置顶非抢焦确认浮层（仅展示脱敏 `targetSummary` 与倒计时，默认 `15 s`，可配 `3..120 s`，语音模式下发送 `voice_confirmation(pending)`）；点击确认才继续执行，点击取消/关闭窗口/超时/信号中止一律 Fail-Closed 报错（`confirmation_cancelled` / `confirmation_timeout`）并终止后续批次。
3. **Background 与 Drive 隔离执行**：
   - Background 动作（`ax_press`、`ax_focus`、`ax_insert_text`、`focus_app`）通过平台无障碍接口直接定位执行，不移动真实指针；目标控件不支持时报错 `ax_unsupported` 并告知已完成步数，**绝不静默降级为 Drive**。
   - Drive 动作前置要求全局输入监听已成功安装（否则返 `input_monitor_unavailable`），注入事件全部写入专属注入标记（macOS `eventSourceUserData`、Windows `dwExtraInfo`）。
4. **控屏边框浮层与紧急中断**：
   - 进入 `active` 会话时显示防截屏边框与顶部状态条（macOS 26 原生 `NSGlassEffectView`、macOS 14/15 `NSVisualEffectView`、Windows Mica/Acrylic，开启 `NSWindowSharingNone` / `WDA_EXCLUDEFROMCAPTURE`），30 秒无新调用（非语音会话）自动退回 `idle` 并关闭监听与帧流。
   - 监听到 `1 s` 内两次真实 `Esc`（`Esc×2`）或点击停止按钮 → 立刻 `releaseAll()`、进入 `stopped`（拒绝后续调用 `user_stopped` 直到人工点击恢复或重启）；Drive 期间监听到真实点击、真实按键或累计位移 `>= 24 pt` 的真实鼠标移动 → 立刻暂停注入、`releaseAll()`、清空全部 Bot 缓存帧并返回 `user_took_over`。

#### 2.3.6 实时语音控屏联调流程（对接 `Spec 009`）

1. `Spec 009` `LiveVoiceScreen` 经 `MachineRelay` 调用 `POST /v1/screen/voice-session { action: "start", voiceSessionId }` → `ScreenController` 检查权限、安装监听、分配单调递增 `voiceAuthEpoch`、启动 `1 fps` 节流帧流并挂起 30s 空闲计时。
2. 语音大脑基于 `ScreenFrameStreamService` 内存最新帧调用 `POST /v1/screen/sync-frame` 绑定该 `botId` 的帧几何与 `frameSeq`，按需调用 `POST /v1/screen/ax-list` 获取最多 `40` 个无障碍控件（按 `y, x` 排序，密码框严格脱敏剔除 `title`/`identifier`）及活跃运行应用列表（最多 `30` 个）。
3. 语音触发 `emergency_stop` 或通话结束 `stop` 时立即撤销 `voiceAuthEpoch`、释放键鼠、停止帧流并恢复空闲管理。

#### 2.3.7 Chrome Cookie 本地加密提取流程（`FP-095`）

1. 第一阶段（枚举）：调用 `RequestCookieOriginApproval {}` → 读取 Chrome `Local State` 的 `profile.info_cache`，过滤合法 `Default` / `Profile \d+`，对 `Network/Cookies` 与 `Cookies` 执行 `canonicalize` 路径防逃逸校验，以 SQLite 只读模式查询 `SELECT DISTINCT host_key FROM cookies ORDER BY host_key LIMIT 10000`，返回 `{ kind: "listed", items }`。
2. 第二阶段（提取）：传入最多 `32` 条待提取 `(origin, profileId?)`，逐项校验主机名格式（防 SQL 注入）并确保精确命中第一阶段枚举列表；读取系统密钥（macOS Keychain `Chrome Safe Storage` / Windows DPAPI `os_crypt.encrypted_key` / Linux Secret Service）包裹在 `Zeroizing<Vec<u8>>` 中，读取 `meta.version` 与对应 `host_key` 全部未过期 Cookie，执行对应算法解密并在 `version >= 24` 做常量时间域哈希验证，保留 `secure`/`httpOnly`/`sameSite`/`partitionKey`，通过加密中继直接回传，密钥缓冲出作用域自动清零且不留磁盘/日志痕迹。

#### 2.3.8 宿主机 Shell 作业与 256 MiB 双向文件互传流程（`FP-098`）

1. **设备列举与偏好选择（`ListMachines`）**：虚拟电脑 `botseat-computer` 调用 `GET /api/internal/machines/observe`（或 `POST /v1/machines`）获取当前用户/作用域内可见的宿主机列表与已授权开关位（`allow_host_shell`、`allow_file_transfer`、`allow_browser_egress`），按需结合 `GET /api/internal/machines/preferred` 解析默认目标宿主机。
2. **宿主机 Shell 异步作业（`host/jobs`）**：
   - `botseat-computer` 发起 `POST /api/internal/machines/:machineId/host/jobs`（附带 `botId`、`scopeType`、`scopeId`、`command`、`cwd?`、`timeoutMs?`）；
   - 服务端 `HostMachineGrantService` 强制校验设备启用、在线及受控/企业模式下存在有效 `host_machine_grants` 且 `allow_host_shell = true`（未授权即返 `403 env_host_machine_unauthorized`）；
   - 经 `MachineRelay` 转发至宿主机 `/v1/shell`：宿主机在独立进程组（Unix `setsid`/`pgid`、Windows Job Object）内拉起命令，采集有界 `stdout`/`stderr` 并登记 `jobId`；调用方通过 `GET /api/internal/machines/:machineId/host/jobs/:jobId`（对应 `/v1/await-shell`）长等待或查询结果，或通过 `DELETE /api/internal/machines/:machineId/host/jobs/:jobId` 显式中止整棵进程树；
   - 中继断连不自动重放；一旦对应授权被吊销、过期或设备禁用，服务端立即下发取消信号且宿主机侧同步收到断连/取消事件后立刻向活跃进程组发送 `SIGKILL` / `TerminateJobObject` 彻底终结。
3. **双向文件互传（`CopyToBox` / `CopyFromBox`、`256 MiB` 单文件上限）**：
   - 服务端先校验 `host_machine_grants.allow_file_transfer = true`；
   - **`CopyToBox`（宿主机 → 虚拟电脑）**：宿主机校验本地源文件以 `O_RDONLY | O_NOFOLLOW` 打开（防符号链接逃逸）且字节数 `<= 256 MiB`（`268,435,456 B`，超限直接报 `413 file_transfer_too_large`），经 `/v1/file-transfer/:id` 分块流式上传至服务端私有暂存文件，再由虚拟电脑流式拉取落盘并校验 SHA-256；
   - **`CopyFromBox`（虚拟电脑 → 宿主机）**：虚拟电脑校验源文件 `<= 256 MiB`，流式推送至服务端私有暂存文件，宿主机校验目标父目录合法性且不含路径穿越/越界软链后流式写入 `.part` 临时文件并原子 `rename` 落位；
   - 传输期间如遇撤权、取消或字节超限，立即切断 TCP/HTTP 流并删除两端 `.part` 暂存文件，绝不留半截脏文件。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6

- `HardwareIdentityResolver`（`botseat-host-bridge`）：跨平台硬件指纹读取与共享 `machine-id` 原子持久化。
- `MachineRelay` & `MachineService`（`botseat-server`）：出站长轮询中继、大文件暂存、同指纹去重合并、一键清理与目标设备选择。
- `HostMachineGrantService`（`botseat-server`）：企业受控本机策略、授权范围校验、浏览器出口反扩散与秒级级联吊销。
- `BrowserNetworkService`（`botseat-server`）& `BrowserNetworkProviderEngine`（`botseat-host-bridge`）：跨平台统一多路复用隧道与路由仲裁。
- `ScreenController`、`ChangeGatedFrameFilter`、`RiskGuard`、`HostScreenFrameStream`（`botseat-host-bridge`）& `ScreenFrameStreamService`（`botseat-server`）：跨平台本机控屏与观测流闭环。
- `ChromeCookieCollector`（`botseat-host-bridge`）：跨平台 Chrome Cookie 两阶段安全枚举与加密提取。

### 3.2 数据结构

覆盖需求：1、2、3、4、5、6

#### 3.2.1 `HostMachineRecord`（严格对齐 `Spec 002` 表 75 `host_machines`）

> 物理表定义以 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 为唯一事实源，以下列名与类型 100% 对应表 75：

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `UUID PK` | 是 | 内部主键（UUID v7），供 `host_machine_grants.machine_id` 外键引用 | 主键 |
| `owner_user_id` | `TEXT NOT NULL` | 是 | 设备所有者用户 ID | 与 `hardware_fingerprint_hash` 建复合索引 |
| `machine_id` | `UUID UNIQUE NOT NULL` | 是 | 对外稳定设备标识（正常启动由硬件指纹派生 UUID v5） | 全局唯一 UUID |
| `device_kind` | `TEXT NOT NULL` | 是 | 设备类型 | `CHECK (device_kind IN ('desktop','mobile'))` |
| `hardware_fingerprint_hash` | `TEXT NOT NULL` | 是 | 命名空间单向 SHA-256 指纹（隔离模式存独立隔离标识哈希） | 索引 `(owner_user_id, hardware_fingerprint_hash)`，**绝不对外返回** |
| `display_name` | `TEXT NOT NULL` | 是 | 设备显示名称（对外 API 字段可兼容映射 `label`） | 去首尾空白非空，`<= 200` 字符 |
| `transport` | `TEXT NOT NULL` | 是 | 传输模式 | `relay`（主） \| `direct` |
| `bridge_url` | `TEXT NULL` | 否 | 仅 `direct` 模式使用的 HTTP(S) Origin | 仅协议+主机+端口，无路径/凭据 |
| `credential_hash` | `TEXT NOT NULL` | 是 | 出站注册凭证 SHA-256 哈希（禁用/吊销时轮换作废） | **绝不对外返回** |
| `auth_session_id` | `TEXT NULL REFERENCES sessions(id) ON DELETE SET NULL` | 否 | 绑定所有者登录会话 | 会话失效即吊销连接，**绝不对外返回** |
| `enabled` | `BOOL NOT NULL DEFAULT true` | 是 | 设备总启用开关 | 关闭立即断开全部通道、中止作业并吊销授权 |
| `capabilities` | `JSONB NOT NULL DEFAULT '{}'` | 是 | 能力与权限状态聚合（含 `screen: { enabled, permissions }`，并保留未来扩展位） | 企业模式对外与心跳均强制屏蔽 `screen` |
| `last_seen_at` | `TIMESTAMPTZ NULL` | 否 | 最近心跳/建连时间 | 用于离线清理排序与状态展示 |
| `created_at` / `updated_at` | `TIMESTAMPTZ` | 是 | 创建与更新时间 | UTC RFC 3339 |

#### 3.2.2 `HostMachineGrantRecord`（严格对齐 `Spec 002` 表 76 `host_machine_grants`）

> 物理表定义以 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 为唯一事实源，以下列名与类型 100% 对应表 76：

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `UUID PK` | 是 | 授权主键（UUID v7） | 主键 |
| `machine_id` | `UUID NOT NULL REFERENCES host_machines(id) ON DELETE CASCADE` | 是 | 被授权宿主机内部主键 | 同指纹合并时随事务迁移 |
| `owner_user_id` | `TEXT NOT NULL` | 是 | 授权所有者用户 ID | 企业空间必须等于当前员工 ID |
| `scope_type` | `TEXT NOT NULL` | 是 | 授权作用域类型 | 枚举：`task` \| `bot` |
| `scope_id` | `TEXT NOT NULL` | 是 | 对应任务或 Bot ID | 非空 |
| `allowed_capabilities` | `TEXT[] NOT NULL DEFAULT '{}'` | 是 | 显式允许的能力白名单 | 非空去重 |
| `allow_browser_egress` | `BOOL NOT NULL DEFAULT false` | 是 | 是否允许作为企业普通云电脑浏览器出口 | 默认 `false`；高隔离/专用云电脑恒拒绝 |
| `allow_host_shell` | `BOOL NOT NULL DEFAULT false` | 是 | 是否允许执行宿主机 Shell 作业（`FP-098`） | 默认 `false`；吊销立即杀进程树 |
| `allow_file_transfer` | `BOOL NOT NULL DEFAULT false` | 是 | 是否允许宿主机与云电脑双向文件互传（`FP-098`） | 默认 `false`；单文件上限 `256 MiB` |
| `expires_at` | `TIMESTAMPTZ NULL` | 否 | 可选过期时间 | 空表示长期有效直至吊销 |
| `revoked_at` | `TIMESTAMPTZ NULL` | 否 | 吊销时间 | 非空即立即失效并触发级联中止 |
| `created_at` / `updated_at` | `TIMESTAMPTZ` | 是 | 创建与更新时间 | UTC |

#### 3.2.3 `BrowserNetworkSettingsPayload`（存于 `Spec 002` `system_settings(namespace = 'browser_network')`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `deployment_id` | `UUID` | 是 | 部署级唯一标识，隔离客户端本地同意记录 | 自动生成并稳定持久化 |
| `mode` | `TEXT` | 是 | 路由模式 | 统一规范化为 `ranked`（兼容读 `server`/`device` 自动升级） |
| `machine_id` | `TEXT NULL` | 否 | 仅历史 `device` 模式遗留字段 | `ranked` 下恒为 `null` |
| `source_order` | `String[]` | 是 | 出口优先级列表（JSONB 落库统一 `source_order` 并加 `#[serde(alias = "sourceOrder")]` 兼容，HTTP/WS 线协议统一 `sourceOrder`） | `<= 17` 项、无重复、必须含 `"server"` |
| `revision` | `u64` | 是 | 乐观锁单调版本号 | 每次修改严格 `+1` |
| `by_computer` | `Map<ComputerId, Entry>` | 否 | 多云电脑分机配置映射 | 缺省回落 `global` |

#### 3.2.4 `HostScreenInput` 与 `HostScreenResponse`

| 模型 | 核心字段 | 约束 |
| --- | --- | --- |
| `HostScreenInput` | `action`（Drive: `screenshot`/`click`/`move`/`drag`/`type`/`key`/`scroll`/`wait`；Background: `ax_press`/`ax_focus`/`ax_insert_text`/`focus_app`）、`x`/`y`/`x2`/`y2`/`path`/`button`/`count`/`modifiers`/`holdDurationMs`/`text`/`key`/`direction`/`amount`/`durationMs`/`target (HostScreenAxTarget)`/`replace`/`app`/`bundleId`/`pid`、`then`、`machineId`、`display`、`voiceSessionId`、`voiceAuthEpoch` | 非语音 `then <= 9` 步，语音 `then <= 31` 步，`then` 禁止含 `screenshot`；`ax_*` 必须提供成对 `(x,y)` 或 `target` 控件定位；`focus_app` 至少提供 `app`/`bundleId`/`pid` 之一 |
| `HostScreenResponse` | `kind: "image"`、`data`（base64 JPEG）、`mimeType: "image/jpeg"`、`frame: { display, width, height, displays }`、`actions: string[]`、`machineId`、`label`、`stable?: boolean`、`stabilityNote?: string` | JPEG 解码体积 `<= 250 KB`；机器人运行时保持尺寸不缩放 |

#### 3.2.5 `HighRiskRuleConfig` 与 `PrivacyMaskConfig`

| 模型 | 核心字段 | 默认与约束 |
| --- | --- | --- |
| `HighRiskRuleConfig` | `enabled`、`timeoutMs`、`categories: { send, delete, payment, credentials }`、`extraKeywords`、`extraTriggerRoles`、`ignoredKeywords` | `enabled = true`，`timeoutMs` 钳位在 `3_000..=120_000`（默认 `15_000`），四类默认全开 |
| `PrivacyMaskConfig` | `enabled`、`maskedBundleIds`、`maskedProcessNames`、`maskedWindowTitlePatterns` | 默认内置主流密码管理器与系统钥匙串窗口；命中矩形在 JPEG 编码前涂黑，不改变帧尺寸与坐标映射 |

#### 3.2.6 `ChromeCookieRequest` 与 `ChromeCookieItem`

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `origins`（输入） | `Array<string \| { origin, profileId? }>` | 否 | 缺省或空数组执行枚举；非空执行提取 | 长度 `<= 32`，必须精确匹配列表内域名与合法主机名格式 |
| `cookies[]`（输出） | `{ name, value, domain, path, secure, httpOnly, expires?, sameSite?, partitionKey? }` | 是 | 解密后的未过期 Cookie | 仅在加密中继内存流转，绝不落服务端磁盘或日志 |

#### 3.2.7 `HostShellJob` 与 `HostFileTransferSpec`（`FP-098`）

| 模型 | 核心字段 | 约束 |
| --- | --- | --- |
| `HostShellJob` | `jobId (UUID)`、`machineId`、`command`、`cwd?`、`env?`、`status (running\|completed\|failed\|cancelled\|revoked)`、`exitCode?`、`stdout`、`stderr`、`truncated: bool`、`timeoutMs` | 独立进程组执行，输出有界截断（如 `256 KiB`），中继断连绝不重放，撤权立即杀进程树 |
| `HostFileTransferSpec` | `transferId (UUID)`、`direction (copy_to_box\|copy_from_box)`、`machineId`、`hostPath`、`boxPath`、`byteSize`、`sha256` | 单文件硬上限 **`256 MiB`（`268,435,456 B`）**，流式落盘暂存、`O_NOFOLLOW` 防符号链接逃逸 |

### 3.3 接口契约

（完整请求/响应样例、帧字节偏移与错误码见补充文档 [docs/host-bridge-and-screen-protocol.md](docs/host-bridge-and-screen-protocol.md)）

#### 3.3.1 宿主机注册、清单、启停、清理、内部管理与出站中继

- `POST /api/v0/machines/enroll`：所有者会话认证，接收 `{ machineId, label, deviceKind?, hardwareFingerprint? }`，执行同指纹事务合并，返回 `{ machineId, credential }`。
- `GET /api/v0/machines`、`PATCH /api/v0/machines/:machineId`、`DELETE /api/v0/machines/:machineId`、`POST /api/v0/machines/cleanup`（`{ mode: "offline"|"duplicates", excludeMachineId? }`）。
- 内部宿主机治理与观测路由（内部控制面令牌认证）：
  - `GET /api/internal/machines/observe`：列举当前上下文可见宿主机在线态、能力与授权状态（供 `ListMachines` 与诊断使用）；
  - `GET /api/internal/machines/preferred`：按用户最近消息来源与健康状态解析当前上下文偏好宿主机；
  - `POST /api/internal/machines/register`：内部受控宿主机注册/绑定端点（严格对齐 `host_machines` 表字段与去重事务）。
- 出站中继通道（设备凭证认证）：`POST /api/v0/machines/channel/{connect,disconnect,heartbeat,poll}`、`GET /api/v0/machines/channel/requests/:id/body`、`POST /api/v0/machines/channel/requests/:id/{response,failure}`。
- 桌面本机回环桥接白名单 `HOST_BRIDGE_PATHS`：`/health`、`/v1/machines`、`/v1/capabilities`、`/v1/read`、`/v1/shell`、`/v1/await-shell`、`/v1/file-transfer[/:id]`、`/v1/screen/{voice-session,sync-frame,ax-list}`。

#### 3.3.2 `HostMachineGrant` 与高风险审批接口

- `GET/POST /api/v0/host-machine-grants`、`DELETE /api/v0/host-machine-grants/:grantId`：管理受控本机授权（含 `allowBrowserEgress`、`allowHostShell`、`allowFileTransfer`）；删除即吊销并级联断开所有活跃通道、中止活跃 Shell 作业与在途文件传输。
- `approval_requests(kind = 'host_action')`：当策略要求对某类高风险宿主操作走远程所有者确认时，复用统一审批门禁创建与裁决端点（详见 `Spec 002` 与 `Spec 007`）。

#### 3.3.3 浏览器网络出口 REST 与二进制 WebSocket

- `GET /api/v0/server-settings/browser-network`、`PATCH /api/v0/server-settings/browser-network`（含 `expectedRevision`、`mode: "ranked"`、`machineId: null`、`sourceOrder`）。
- `POST /api/v0/server-settings/browser-network/retry`（兼容 `/api/server-settings/browser-network/retry`）：触发当前浏览器网络出口健康重试探测与必要的通道重建，返回最新 `BrowserNetworkView`。
- `GET /api/v0/machines/channel/browser-network-identity`：返回 `{ deploymentId }`。
- `WSS /api/v0/machines/channel/browser-network`（设备 Provider）与 `WSS /api/internal/browser-network/channel`（云电脑）：子协议 `botseat-browser-network.v1`，禁止携带 `Origin`。

#### 3.3.4 本机屏幕设备选择、桥接调用与语音控屏端点

- 内部设备选择：`GET /api/internal/machines/screen?botId&channelId&machineId`（企业空间返回 `403 screen_space_unsupported`）。
- 桥接调用：`POST /api/internal/machines/:machineId/bridge/v1/capabilities`，请求体 `{ tool: "HostScreen", botId, callId, machineId, arguments }`。
- 语音控屏控制（对接 `Spec 009`）：经中继转发至 `/v1/screen/voice-session`、`/v1/screen/sync-frame`、`/v1/screen/ax-list`。

#### 3.3.5 变化门控帧流 WebSocket 与内存最新帧读取

- 设备推流：`WSS /api/v0/machines/channel/screen-stream`（无 `Origin`、子协议 `botseat-screen-stream-v1`、设备凭证 + `x-botseat-connection-id`；最多 `16` 发布者；帧体 `<= 250 KB`）。
- 客户端观看：`WSS /api/v0/machines/:machineId/screen-stream`（同源 `Origin` 校验防 CSWSH、会话有效校验、单机最多 `5` 观看者、1MB 背压丢帧）与内部观看 `WSS /api/internal/machines/screen-stream`、内部读取 `GET /api/internal/machines/:machineId/screen-frame`。

#### 3.3.6 Chrome Cookie 提取桥接

- 经 `POST /v1/capabilities` 调用 `{ tool: "RequestCookieOriginApproval", botId, callId, arguments: { origins? } }`，返回 `{ kind: "listed", items }`、`{ kind: "collected", decision: "automatic", grants, cookies }` 或 `{ kind: "failed", stage, decision, grants, errorClass }`。

#### 3.3.7 宿主机 Shell 执行与文件互传接口（`FP-098`）

- 面向虚拟电脑与机器人的工具集：`ListMachines`、`CopyToBox`、`CopyFromBox` 及宿主机作业端点：
  - `POST /api/internal/machines/:machineId/host/jobs`（启动宿主机 Shell 作业，校验 `allow_host_shell`）；
  - `GET /api/internal/machines/:machineId/host/jobs/:jobId`（查询/长等待作业结果，转发 `/v1/await-shell`）；
  - `DELETE /api/internal/machines/:machineId/host/jobs/:jobId`（显式取消并杀进程树）；
  - `POST /api/internal/machines/:machineId/bridge/v1/file-transfer` 与 `GET|PUT /api/internal/machines/:machineId/bridge/v1/file-transfer/:transferId`（校验 `allow_file_transfer` 与 `256 MiB` 单文件上限，流式暂存传输）。

## 4. 数据与状态模型

### 4.1 数据关系（严格对齐 Spec 002 四表）

- `host_machines (1) ──< (N) host_machine_grants`：每台登记设备拥有 0 或多条作用域授权；同硬件指纹合并时，`host_machine_grants.machine_id` 与 `system_settings(namespace = 'browser_network')` JSONB 内的 `source_order` / `machine_id`（兼容读 `sourceOrder` / `machineId`）在同一事务中迁移至新主键。
- `host_machines.capabilities (JSONB)`：规范结构 `{ "screen": { "enabled": bool, "permissions": { "screenRecording": bool, "accessibility": bool } }, "extensions": {} }`，既零冗余扩展表列，又为延后的 `FP-093`/`FP-094` 等未来平台桥接保留干净扩展位。
- `approval_requests`：统一审批表，`kind = 'host_action'` 指向需要远程审批的宿主动作，状态流转 `pending -> approved|denied|expired`。
- **内存易失状态（绝不落库）**：
  - 服务端：`MachineRelay` 连接与排队表、`BrowserNetworkService` 路由 `routeEpoch` 与流表、`ScreenFrameStreamService` 单机最新 1 帧。
  - 桌面端：`ScreenController` 按 `botId` 缓存的最近帧几何、当前 `ActiveRun` 与 `voiceSessions`、`DesktopBrowserNetwork` 活跃连接。

### 4.2 状态流转

#### 4.2.1 宿主机连接与授权生命周期

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `enrolled_offline` | 已登记但未建立中继 | 首次 `enroll` 或中继断开/超时 `45 s` | 发起 `/channel/connect` 进入 `online`；禁用进入 `disabled` |
| `online` | 中继在线可路由 | `/channel/connect` 成功且持续心跳/浏览器租约续活 | `/disconnect`、心跳超时、会话失效或禁用 |
| `disabled` | 已被人工禁用 | `PATCH enabled=false` | 人工重新启用并重新登录注册（原凭证与全部 `HostMachineGrant` 已作废） |

#### 4.2.2 本机屏幕会话状态机（`ScreenController`）

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `idle` | 未处于控屏会话，浮层隐藏、监听与帧流关闭 | 初始；30 秒无新调用（非语音）；人工点恢复/终止；关闭开关/断连 | 收到 `HostScreen` 调用或 `voice-session(start)` |
| `active` | 控屏会话中，防截屏边框浮层可见、全局监听与变化帧流开启 | `HostScreen` 预检通过或语音会话启动 | 30 秒空闲回 `idle`；`Esc×2` 或停止入口进 `stopped`；终止/关闭开关/休眠/断连回 `idle` |
| `stopped` | 用户急停拦截态，拒绝全部调用（`user_stopped`） | `Esc×2` 或浮层/语音 `emergency_stop` | 用户点击“恢复”回 `idle`；桌面端重启；关闭开关/断连回 `idle` |

#### 4.2.3 高风险动作确认状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending` | 倒计时确认浮层展示中，阻塞当前步执行 | `assess_high_risk_action` 命中且未禁用确认 | 用户点击确认 → `confirmed`；取消/关窗/中止 → `cancelled`；超时 → `timeout` |
| `confirmed` | 允许执行该单步高风险动作 | 用户明确确认 | 该单步执行完毕 |
| `cancelled` / `timeout` | Fail-Closed 终态，立即中止当前批次且禁止重试 | 取消、关窗、中止、浮层异常或倒计时归零 | 终态 |

#### 4.2.4 浏览器网络出口运行时状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `server` | 当前经服务端直出 | `"server"` 为首个可用来源且云电脑已应用新 epoch | 更高优设备上线满 30s 或手动切换 |
| `ready` | 当前经选定桌面/移动 Provider 转发 | 云电脑与目标 Provider 均已 `applied` 同一 epoch | Provider 断线/退后台、租约过期、网卡变化或手动切换 |
| `applying` | 正在切换 epoch 等待 peer ACK | `sourceOrder`/`revision` 变化或 failover 触发 | peer 确认进入 `ready`/`server`，或超时（`6 s`）剔除进入 `unavailable` |
| `waiting_for_device` | 首选目标设备暂不可用且无回退 | 指定设备未就绪 | 设备上线或改选其他来源 |
| `unavailable` / `update_required` | 无可用出口或云电脑端协议未就绪 | 云电脑 peer 缺失或所有来源不可用 | 通道恢复或云电脑升级重连 |

## 5. 错误处理

### 5.1 错误类型

- **空间与权限错误**：`screen_space_unsupported`（`403`）、`env_host_machine_unauthorized`（`403`）、`machine_disabled`（`403`）、`machine_unauthorized`（`401`）、`permission_missing`、`screen_off`。
- **控屏状态与安全错误**：`screenshot_required`、`display_changed`、`user_stopped`、`user_took_over`、`input_monitor_unavailable`、`ax_unsupported`、`confirmation_cancelled`、`confirmation_timeout`、`frame_stale`、`screen_voice_session_revoked`、`screen_machine_*`、`system_suspend`、`machine_disconnected`。
- **中继与并发错误**：`machine_busy`（`429`）、`machine_poll_busy`（`409`）、`machine_request_gone`（`410`）、`machine_cleanup_invalid`（`400`）。
- **浏览器网络出口错误**：`network_unauthorized`（`403`）、`network_revision_conflict`（`409`）、`network_device_unavailable`、`network_epoch_stale`、`destination_blocked`、`dns_failed`、`connect_timeout`、`connect_failed`、`provider_capacity_exceeded`。
- **宿主机 Shell 与文件互传错误（`FP-098`）**：`host_shell_not_allowed`（`403`）、`file_transfer_not_allowed`（`403`）、`file_transfer_too_large`（`413`，超过 `256 MiB`）、`file_transfer_path_invalid`（`400`）、`host_job_not_found`（`404`）、`host_job_revoked`（`409`）。
- **Chrome Cookie 错误**：`ChromeSafeStoragePermissionError`、`ChromeCookieImportPermissionError`、`ChromeCookieEncryptionUnsupported`、`ChromeCookieImportError`。

### 5.2 错误响应格式

服务端 HTTP API 统一遵循 `Spec 001` 错误信封：

```json
{
  "error": {
    "code": "screen_space_unsupported",
    "message": "Screen control of the user's computer is not available in an enterprise space.",
    "retryable": false,
    "details": {
      "machineId": "550e8400-e29b-41d4-a716-446655440000"
    }
  }
}
```

宿主能力桥接（`/v1/capabilities`）保留面向模型可读的 `{ "error": "<reason_code>: <actionable_guidance>" }` 约定，明确指示模型“不要重试”还是“先重新截屏再决定”。

### 5.3 处理策略

1. **输入校验与防注入**：所有 `machineId`、域名、Profile ID、文件路径、帧长与动作参数在入口零宽容校验并拒绝，绝不拼接原始 SQL 或逃逸根目录。
2. **中继断连与局部失败**：批次动作中途失败或中继断连时立即停止后续步骤、报告已完成步数并强制禁止自动重放。
3. **Fail-Closed 安全兜底**：监听不可用拒进 Drive；高风险确认窗异常/超时/关闭一律判取消；企业空间缺失 `HostMachineGrant` 或遇高隔离云电脑一律拒绝；Public-Only DNS 任一解析结果为私网即整条拒绝。
4. **级联撤回与资源回收**：授权吊销、设备禁用、会话注销、系统休眠或应用退出均触发幂等清理，确保零悬挂按键、零滞留帧缓存、零泄漏套接字。

## 6. 正确性属性

### 6.1 属性 1：无授权零动作与企业空间硬隔离

*对于任何* `HostScreen` 请求或帧流连接，只要服务端处于企业空间、本机控屏开关关闭、处于 `stopped` 状态或缺少系统授权，系统都应该满足：桌面端绝不触发任何截屏或输入注入事件，企业空间权威返回 `403 screen_space_unsupported`。

**验证需求：** 需求 1、需求 2、需求 6

### 6.2 属性 2：用户永远可即时打断且零卡键

*对于任何* 正在执行的 Drive 动作批次、系统休眠或中继断连，只要发生 `Esc×2`、点击停止、真实用户输入/接管或请求取消，系统都应该满足：后续步骤立即中止、全部已按下键鼠被 `releaseAll()` 释放、旧坐标帧失效且绝不自动重放未确认动作。

**验证需求：** 需求 2、非功能需求 2

### 6.3 属性 3：硬件指纹确定性与同机去重无损性

*对于任何* 同一物理设备在标准目录下的重复安装、升级或重连序列，系统都应该满足：派生的 `machineId` 保持稳定；若存在历史重复记录，注册事务原子合并其 `host_machine_grants` 与 `browser_network` 路由引用且不留下重复在线行；一键清理绝不删除任何在线设备或带独立指纹的异机记录。

**验证需求：** 需求 3

### 6.4 属性 4：路由 Epoch Fencing 与 Public-Only 绝对约束

*对于任何* 浏览器网络出口切换、设备断连、移动端退后台或含混合私网记录的 DNS 响应，系统都应该满足：旧 `routeEpoch` 的在途流与迟到连接立即销毁不得续传；桌面与移动 Provider 绝不向私网、回环或 IPv6 过渡段发起有效 TCP 连接；企业高隔离/专用云电脑绝不使用员工宿主机出口。

**验证需求：** 需求 4、需求 6

### 6.5 属性 5：高风险确认 Fail-Closed 与防误报平衡

*对于任何* 命中 `payment`/`delete`/`credentials`/`send` 高风险分类的交互操作，未经用户在倒计时窗内明确点击确认（含取消、关窗、超时、渲染崩溃），系统都应该满足：目标动作绝不执行且不自动重试；普通文本输入框中键入非凭据内容不误触发确认弹窗。

**验证需求：** 需求 2

### 6.6 属性 6：零敏感内容落盘与零日志泄漏

*对于任何* 屏幕抓取帧、密码框无障碍探测、键鼠输入文本、Chrome Cookie 解密结果、硬件指纹原文与设备凭证，系统都应该满足：服务端磁盘与数据库零留存、结构化日志与遥测零输出、密码框正文绝不被读取、Chrome 解密密钥作用域退出立即 `zeroize` 清零。

**验证需求：** 需求 1、需求 2、需求 5、需求 7

### 6.7 属性 7：宿主机 Shell 与 256 MiB 文件互传授权硬门禁及即时撤权中止（`FP-098`）

*对于任何* `host/jobs` 宿主机 Shell 执行请求与 `CopyToBox`/`CopyFromBox` 文件互传请求，系统都应该满足：未满足 `allow_host_shell`/`allow_file_transfer` 授权位或文件大小超过 `256 MiB` 时一律拒绝；授权吊销、过期或设备禁用瞬间立即终结在途宿主机 Shell 进程树与文件传输流并清理临时文件。

**验证需求：** 需求 6（`FP-098`）

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：
  - `HostScreenInput` 全动作与 `then` 上限校验、坐标换算（含负偏移副屏、竖屏、Retina/高 DPI）；
  - `pixel_diff`（128×72 采样、32×18 分块、亮度阈值 `> 6`、最小面积 `>= 3`、150ms 防抖、2fps 限速）与 `wait_for_stable_screen` 虚拟时钟测试；
  - `risk_guard` 4 类高风险正负样本矩阵（中英文关键词、防误报白名单、快捷键上下文、密码框规则）；
  - `browser_network_core` 12 字节帧编解码、非规范帧拒斥、Public-Only IPv4/IPv6/过渡段/混合 DNS 拦截测试；
  - `machine_identity` 硬件指纹哈希、UUID v5 确定性、原子硬链接并发写盘测试。
- `botseat-host-bridge`：
  - 使用 `FakeHostScreenPlatform` 全覆盖 `ScreenController` 串行队列、帧失效、Batch 失败不重放、Background 永不降级、`Esc×2`/用户接管、隐私遮挡涂黑矩形校验、`NativeActionReceipts` 三态幂等与语音代次校验；
  - 使用合成 SQLite + 固定加密样本测试 macOS（`v10` AES-128-CBC + `version >= 24` 域校验）、Windows（DPAPI Mock + AES-256-GCM + `v20` 明确拒斥）与 Linux 解密、符号链接逃逸拦截与错误分类。

### 7.2 集成测试

- 临时 PG17 容器测试（`bash scripts/test-db.sh`）：
  - `MachineService` 同指纹注册合并（验证 `host_machine_grants` 与 `system_settings(namespace = 'browser_network')` 引用原子迁移）、设备类型过滤、`cleanup(offline|duplicates)` 保护在线与异机指纹、`screenMachine` 路由选择与企业空间 `403 screen_space_unsupported`；
  - `HostMachineGrantService` 创建、范围/能力匹配、过期拦截、高隔离云电脑反扩散禁止、单条/单机/按员工/策略级联吊销与审计记录；
  - `MachineRelay` 省 RTT 轮询不唤醒、失败/取消唤醒 `cancelled`、大文件流式落盘暂存、并发上限 `32` 与断连不重放；
  - `BrowserNetworkService` 双端（桌面/移动模拟 peer + 云电脑模拟 peer）租约续期、epoch fencing、断线立即 failover、30 秒 failback 与 `expectedRevision` 409 冲突；
  - `ScreenFrameStreamService` 发布者认证、CSWSH 跨源拦截、10 秒周期重验、1MB 慢观看者丢帧、内存最新 1 帧零落盘与撤回瞬断。

### 7.3 端到端与真机验收测试

- **macOS 真机验收**：Developer ID 签名包权限引导（屏幕录制 + 辅助功能）、多显示器（含竖屏负偏移）截图与 0 误差点击、Background 无障碍命中原生与 Electron/Chromium 窗口、`NSGlassEffectView` 防截屏控屏边框、高风险确认窗、`Esc×2`/移鼠接管、隐私窗口涂黑遮蔽、Chrome Keychain Cookie 提取、桌面网络出口切换。
- **Windows 真机验收**：DXGI/WGC 抓取与 `SendInput` 注入、UI Automation Background 动作、`WDA_EXCLUDEFROMCAPTURE` 防截屏浮层、DPAPI Chrome Cookie 提取与 `v20` 提示、Windows 浏览器网络出口切换与休眠恢复。
- **移动端联调验收（配合 `Spec 014`）**：Android Foreground Service 与 iOS Active Scene 共享同一个 Rust `BrowserNetworkProviderEngine` 完成登记、公网转发、网络切换/退后台自动下线与私网拦截。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1（`FP-090`） | `design.md` §2.3.4、§3.2.4、§3.3.5、§6.1、§6.6 | `pixel_diff`/`stability` 单测、`ScreenFrameStreamService` 集成测试、macOS/Windows 真机帧率与体积实测 |
| `requirements.md` 需求 2（`FP-090`） | `design.md` §2.3.5–§2.3.6、§3.2.5、§4.2.2–§4.2.3、§6.2、§6.5 | `ScreenController`/`risk_guard` 单测、隐私遮挡涂黑单测、语音控屏代次测试、双平台真机急停与防截屏验收 |
| `requirements.md` 需求 3（`FP-091`） | `design.md` §2.3.1–§2.3.2、§3.2.1–§3.2.2、§3.3.1–§3.3.2、§4.2.1、§6.3 | `machine_identity` 单测、PG17 `machines` & `host_machine_grants` 集成测试、`MachineRelay` 并发与 RTT 基准测试 |
| `requirements.md` 需求 4（`FP-092`） | `design.md` §2.3.3、§3.2.3、§3.3.3、§4.2.4、§6.4 | `browser_network_core` 单测、`BrowserNetworkService` 集成测试、桌面与移动端公网/私网拦截 E2E |
| `requirements.md` 需求 5（`FP-095`） | `design.md` §2.3.7、§3.2.6、§3.3.6、§6.6 | 跨平台合成加密 DB 解密单测、防路径逃逸测试、日志零明文审计、macOS/Windows 真机实测 |
| `requirements.md` 需求 6（`FP-098`） | `design.md` §2.3.8、§3.2.7、§3.3.7、§6.7、`docs/host-bridge-and-screen-protocol.md` §5a | `ListMachines`/`CopyToBox`/`CopyFromBox`/`host/jobs` 黑盒集成测试、`256 MiB` 超限拒斥测试、`allow_host_shell`/`allow_file_transfer` 校验与运行中即时撤权杀树测试 |
| `requirements.md` 需求 7（安全与边界） | `design.md` §2.3.2、§3.3.4、§6.1、§6.6 | 企业空间全链路拒绝集成测试、工具目录门控单测、日志/磁盘脱敏审计 |

## 8. 风险与待确认项

### 8.1 风险

- **Windows Chrome `v20` App-Bound Encryption 演进**：新版 Windows Chrome 逐步启用需 SYSTEM/elevated COM 服务解包的 `v20` Cookie 加密。Rust 实现严禁通过提权或规避安全边界读取 `v20`，遇 `v20` 统一明确返回 `ChromeCookieEncryptionUnsupported` 并引导用户在云电脑内直接登录。
- **macOS 与 Windows 签名与隐私授权稳定性**：macOS TCC 权限与签名 Identity 强绑定，发布版必须统一使用 Developer ID 签名与公证；Windows 低级输入钩子与 `UI Automation` 需确保在非管理员普通用户权限下稳定工作，遇 UAC 提权窗口时平滑返回受限提示而不卡死。
- **Linux Wayland 碎片化**：Wayland 桌面合成器对全局键鼠监听与无障碍限制严格，首期聚焦 macOS + Windows 完整闭环与 Linux X11 基础支持，Wayland Portal 适配作为独立可插拔后端演进。
- **多屏高分屏缩放与隐私窗口矩形对齐**：混合 DPI 显示器间跨屏拖动窗口时，操作系统窗口坐标（逻辑点 vs 物理像素）易出现偏移，需在隐私遮挡涂黑阶段加少量安全外扩边距（如 `4 px`）并在多屏真机上实测验证。

### 8.2 待确认项

- **隐私遮挡默认内置应用清单**：需在阶段 4 真机验收前最终确认默认内置遮蔽的密码管理器与敏感窗口清单（如 1Password、Bitwarden、Keychain Access、系统设置密码页），同时支持用户在设置页增删。
- **`FP-093` / `FP-094` 二期启用形态**：后续若重启 macOS iMessage 与通讯录桥接，确认是作为可选插件挂载还是内置进桌面宿主扩展模块；当前 `host_machines.capabilities` JSONB 扩展槽已预留兼容。
