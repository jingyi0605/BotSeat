# Spec 013：本机屏幕控制与宿主机桥接

状态：Ready for Review

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程第五波的宿主机融合施工规格，全面承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 全量功能对账总表中的 **`FP-090` ～ `FP-095`、`FP-098`**，并严格对齐 [Spec 002 核心领域模型与 PG17 数据库基座（83 表单一事实源）](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 的物理表定义、[Spec 007 虚拟电脑与控屏治理](../007-虚拟电脑与控屏治理/README.md) 的网络出口与受控本机边界、[Spec 009 实时语音与级联流式控屏](../009-实时语音与级联流式控屏/README.md) 的语音控屏桥接契约，以及 [Spec 012 Tauri v2 桌面端](../012-Tauri桌面端液态玻璃与托管Web/README.md) 与 [Spec 014 跨平台移动端](../014-Flutter跨平台移动端液态玻璃/README.md) 的宿主机客户端运行环境。

本 Spec 聚焦 **5 项首期保留（`KEEP`）核心能力** 并明确登记 **2 项已裁决延后（`DEFER`）能力**：

1. **跨平台 Rust 原生本机屏幕控制闭环（`FP-090`，`KEEP`）**：
   - 在桌面端 Rust 原生宿主中实现跨平台屏幕抓取（macOS ScreenCaptureKit/CoreGraphics、Windows DXGI/WGC、Linux 可插拔后端）、1280px 缩放与 250 KB 阶梯降质 JPEG 编码；
   - 基于 128×72 真实像素亮度网格与 32×18 分块（40×40 px，阈值 `> 6`、最小面积 `>= 3` 块、防抖 `150 ms`、上限 `2 fps`）实现变化门控帧流与 `waitForStableScreen` 画面稳定性检测（默认 `80 ms` 轮询、`240 ms` 静默、`2000 ms` 超时）；
   - 实现 Drive 键鼠注入与 Background 无障碍操作（不移动真实指针、永不静默降级）、4 类高风险守卫（`payment` / `delete` / `credentials` / `send`）与倒计时确认浮层、防截屏控屏边框/状态指示浮层（适配 macOS 26 液态玻璃）、密码框/隐私区域遮挡，以及 `Esc×2` 与用户接管秒级紧急中断；
   - 严格限定仅个人空间开放（企业空间服务端权威返回 `403 screen_space_unsupported`），无缝承接 `Spec 009` 的实时语音控屏控制端点。
2. **宿主机硬件指纹稳定身份、纯出站中继与 `HostMachineGrant` 授权吊销（`FP-091`，`KEEP`）**：
   - 基于操作系统硬件标识（macOS `IOPlatformUUID`、Windows `MachineGuid`、Linux `/etc/machine-id`）派生命名空间 SHA-256 指纹与确定性 RFC 4122 v5 `machineId`，配合原子写盘共享身份文件消除重装/切换渠道产生的重复记录；
   - 服务端注册事务内自动执行同硬件指纹去重合并（迁移 `host_machine_grants` 与 `browser_network` 路由引用）、显式区分 `desktop` / `mobile` 设备类型、提供一键清理离线或重复设备接口；
   - 落地纯出站长轮询中继（零公网端口、成功完成不唤醒轮询以省 1 RTT、上传流式落盘暂存、单次变更永不重放）与本地持久化幂等回执 `NativeActionReceipts`；
   - 落地企业空间受控本机授权表 `host_machine_grants` 与 `approval_requests(kind = 'host_action')` 门禁，支持单条/单机/按员工/策略级秒级级联吊销（同时切断中继、浏览器出口、屏幕流、宿主机 Shell 作业与在途文件传输）。
3. **桌面端与移动端浏览器网络出口桥接（`FP-092`，`KEEP`）**：
   - 使用统一纯 Rust `BrowserNetworkProviderEngine` 与 `botseat-browser-network.v1` 12 字节帧头二进制多路复用协议，同时服务桌面端（macOS / Windows / Linux）与移动端（`Spec 014` Flutter + Rust Core：Android 前台服务、iOS Active Scene 前台共享）；
   - 服务端 `BrowserNetworkService` 保持 `sourceOrder`、乐观锁 `revision`、`routeEpoch` 与 epoch fencing 唯一权威，支持断线立即 failover、30 秒稳定 failback 与 `/api/server-settings/browser-network/retry` 手动重试探测，并在电脑操作界面（VNC 顶栏）支持直观看出口与手动切换；
   - 客户端强制执行本地按 `(serverUrl, deploymentId)` 隔离的用户授权、网卡变化/休眠自动重建，以及严格 Public-Only 目标策略（拦截私网/回环/IPv6 过渡段与含私网记录的混合 DNS）；企业高隔离/专用云电脑严禁扩散使用员工本机出口。
4. **宿主机 Chrome Cookie 本地加密提取桥接（`FP-095`，`KEEP`）**：
   - 通过 `RequestCookieOriginApproval` 提供两阶段“先列举再按精确 `(profileId, origin)` 提取（单次上限 32 项）”能力，严格防主机名注入与符号链接逃逸；
   - 纯 Rust 原生支持 macOS Keychain（PBKDF2-SHA1 + AES-128-CBC）、Windows DPAPI（AES-256-GCM）与 Linux Secret Service 解密，支持 Chrome DB `version >= 24` 域 SHA-256 校验、过期过滤与 CHIPS `partitionKey`，密钥内存 `zeroize` 零残留且 Cookie 明文永不落服务端磁盘与日志。
5. **宿主机 Shell 执行与文件互传（`FP-098`，`KEEP`）**：
   - 完整提供 `ListMachines`（列举可用宿主机与授权能力）、`CopyToBox`（宿主机文件传至虚拟电脑）、`CopyFromBox`（虚拟电脑文件传至宿主机）与异步宿主机作业管理 `host/jobs`（含 `/v1/shell`、`/v1/await-shell`、输出有界采集与取消终止）；
   - 文件互传严格执行 **`256 MiB` 单文件上限**、流式暂存落盘（零整文件内存缓冲）与 `O_NOFOLLOW` 防路径/符号链接逃逸；
   - 严格校验 `host_machine_grants.allow_host_shell` 与 `host_machine_grants.allow_file_transfer` 授权位，一旦吊销、过期或设备禁用立即中止在途宿主机 Shell 进程树与文件传输流。
6. **首期延后项（`DEFER`，明确记录在 Out of Scope）**：
   - **`FP-093`（macOS iMessage 白名单收发桥接 `imessage-bridge`）** 与 **`FP-094`（macOS 通讯录本地读取桥接 `contacts`）** 已由用户裁决为 **`DEFER`**（首期延后，留待二期或独立插件扩展），本 Spec 不实现其业务读写与白名单表，仅在 `host_machines.capabilities` 扩展结构中保留兼容预留位。

## 关联核心数据库表（严格引用 Spec 002 83 表单一事实源）

全部物理表名、主键、外键与列定义严格以 [Spec 002/docs/schema-and-migration.md](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 为唯一事实源：

- **表 75 `host_machines`**：`id UUID PK`, `owner_user_id TEXT NOT NULL`, `machine_id UUID UNIQUE NOT NULL`, `device_kind TEXT NOT NULL CHECK (device_kind IN ('desktop','mobile'))`, `hardware_fingerprint_hash TEXT NOT NULL`, `display_name TEXT NOT NULL`, `transport TEXT NOT NULL`, `bridge_url TEXT NULL`, `credential_hash TEXT NOT NULL`, `auth_session_id TEXT NULL REFERENCES sessions(id) ON DELETE SET NULL`, `enabled BOOL NOT NULL DEFAULT true`, `capabilities JSONB NOT NULL DEFAULT '{}'`, `last_seen_at TIMESTAMPTZ NULL`, `created_at TIMESTAMPTZ`, `updated_at TIMESTAMPTZ`；索引 `(owner_user_id, hardware_fingerprint_hash)`
- **表 76 `host_machine_grants`**：`id UUID PK`, `machine_id UUID NOT NULL REFERENCES host_machines(id) ON DELETE CASCADE`, `owner_user_id TEXT NOT NULL`, `scope_type TEXT NOT NULL`, `scope_id TEXT NOT NULL`, `allowed_capabilities TEXT[] NOT NULL DEFAULT '{}'`, `allow_browser_egress BOOL NOT NULL DEFAULT false`, `allow_host_shell BOOL NOT NULL DEFAULT false`, `allow_file_transfer BOOL NOT NULL DEFAULT false`, `expires_at TIMESTAMPTZ NULL`, `revoked_at TIMESTAMPTZ NULL`, `created_at TIMESTAMPTZ`, `updated_at TIMESTAMPTZ`
- **表 70 `approval_requests`**：统一高风险审批门禁（本 Spec 复用 `kind = 'host_action'` 承接宿主机高风险动作的远程/企业审批记录）
- **表 03 `system_settings`**：按命名空间持久化 `browser_network`（含 `deployment_id`、`mode`、`source_order`、`revision`，支持 `global` 与按 `computer_id` 分机扩展）

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 7 项核心功能需求（逐项映射 `FP-090`、`FP-091`、`FP-092`、`FP-095`、`FP-098` 及空间安全边界）、明确记录 `FP-093`/`FP-094` Out of Scope 与 3 项非功能需求
- 设计文档：[design.md](design.md) — Rust 跨平台宿主机与服务端架构、硬件指纹与去重合并、纯出站中继与 `HostMachineGrant` 吊销、浏览器网络出口共享引擎、本机屏幕抓取/差分/稳定/风控/遮挡/浮层状态机、Chrome Cookie 解密、宿主机 Shell 与 256 MiB 文件互传（`FP-098`）、错误处理、正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 分 5 阶段的人话版施工任务清单、明确边界、验证命令、非功能需求逐项追踪与 `FP-090` ～ `FP-095`、`FP-098` 全量追踪表
- 补充文档：
  - [docs/host-bridge-and-screen-protocol.md](docs/host-bridge-and-screen-protocol.md) — **宿主机注册/中继/授权/内部路由 REST 契约、`FP-098` Shell 与文件互传协议、`botseat-browser-network.v1` 12 字节帧协议、`HostScreen` 与 `botseat-screen-stream-v1` WS 协议、跨平台 Chrome Cookie 解密规格与全量错误码表**
  - [docs/README.md](docs/README.md) — 补充文档目录说明

## FP 覆盖与裁决速查表（`FP-090` ～ `FP-095`、`FP-098`）

| 对账编号 | 能力名称 | 裁决 | 对应需求 | 对应设计章节 |
| --- | --- | --- | --- | --- |
| `FP-090` | 本机屏幕控制闭环（跨平台抓取、像素差分/稳定性检测、键鼠注入、Background 无障碍、风险守卫与确认浮层、边框提示、隐私遮挡、急停与观测流） | `KEEP` | `requirements.md` 需求 1、需求 2、需求 7 | `design.md` §2.3.4–§2.3.6、§3.2.4–§3.2.5、§3.3.4–§3.3.5、§4.2.2–§4.2.3、`docs/host-bridge-and-screen-protocol.md` §4 |
| `FP-091` | 宿主机注册、硬件指纹稳定 `machineId`、同机去重合并、设备类型区分、一键清理、纯出站中继与 `HostMachineGrant` 权限授予/吊销 | `KEEP` | `requirements.md` 需求 3、需求 7 | `design.md` §2.3.1–§2.3.2、§3.2.1–§3.2.2、§3.3.1–§3.3.2、§4.1、§4.2.1、`docs/host-bridge-and-screen-protocol.md` §1–§2 |
| `FP-092` | 移动设备与宿主机浏览器网络出口注册、二进制多路复用隧道、Public-Only 策略、手动切换、重试探测与状态协同 | `KEEP` | `requirements.md` 需求 4、需求 7 | `design.md` §2.3.3、§3.2.3、§3.3.3、§4.2.4、`docs/host-bridge-and-screen-protocol.md` §3 |
| `FP-093` | macOS iMessage 白名单收发桥接（`imessage-bridge`） | `DEFER` | `requirements.md` 范围说明（Out of Scope） | `design.md` §1.3、§4.1（仅保留 `capabilities` 扩展位） |
| `FP-094` | macOS 通讯录本地读取桥接（`contacts`） | `DEFER` | `requirements.md` 范围说明（Out of Scope） | `design.md` §1.3、§4.1（仅保留 `capabilities` 扩展位） |
| `FP-095` | 宿主机 Chrome Cookie 本地加密提取桥接（`chrome-cookies`） | `KEEP` | `requirements.md` 需求 5、需求 7 | `design.md` §2.3.7、§3.2.6、§3.3.6、`docs/host-bridge-and-screen-protocol.md` §5 |
| `FP-098` | 宿主机 Shell 执行与文件互传（`ListMachines`/`CopyToBox`/`CopyFromBox`、`host/jobs`、`256 MiB` 单文件上限、`allow_host_shell`/`allow_file_transfer` 校验与即时撤权中止） | `KEEP` | `requirements.md` 需求 6、需求 7 | `design.md` §2.3.8、§3.2.7、§3.3.7、`docs/host-bridge-and-screen-protocol.md` §5a |

## 关键架构决策基线

1. **纯出站连接零公网暴露**：桌面端与移动端仅主动向服务端发起出站 HTTPS/WSS 连接，不要求宿主机开放公网入站端口；服务端中继采用单次语义，任何变更类请求绝不在断连后自动重放。
2. **Rust 跨平台单一引擎复用**：屏幕捕获/输入与系统权限隔离在薄平台 Trait（`HostScreenPlatform`）之后，像素差分、稳定性检测、风控守卫、会话状态机与浏览器网络多路复用引擎均下沉为纯 Rust 共享 Crate（`botseat-host-bridge` / `botseat-core`），桌面端（Tauri v2）与移动端（Flutter + Rust Core）共用同一套线协议与安全策略。
3. **严格遵守 Spec 002 四表收敛**：零新增冗余表，设备能力状态统一落在 `host_machines.capabilities (JSONB)`，网络出口顺序统一落在 `system_settings(namespace = 'browser_network')`，授权与审批分别落在 `host_machine_grants` 与 `approval_requests`。
4. **个人/企业硬隔离与最小权限**：本机屏幕控制仅限个人空间开放，企业空间在服务端、工具目录与客户端全链路关闭；企业受控宿主机桥接与浏览器出口受 `HostMachineGrant` 与反扩散规则约束，高隔离/专用云电脑永不复用员工本机网络出口。
5. **零敏感落盘原则**：屏幕帧仅驻留内存最新 1 帧、Chrome Cookie 明文仅走加密内存传输且密钥立即 `zeroize`、日志与遥测仅记录白名单元数据，结构上杜绝截图、密码框正文、键入文本与 Cookie 明文泄漏。
