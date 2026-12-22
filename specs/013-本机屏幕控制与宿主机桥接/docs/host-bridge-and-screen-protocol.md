# 补充文档：宿主机桥接、网络出口与本机控屏线协议参考

> 本文档是 `Spec 013` 的施工级线协议与数据契约补充参考，与 `Spec 002` 数据库单一事实源、`Spec 007` 虚拟电脑控制面及 `Spec 009` 实时语音控屏完全对齐。

---

## 1. 宿主机注册、治理与纯出站中继 HTTP 契约（`FP-091`）

### 1.1 设备管理端点（所有者会话认证）

| 方法与路径 | 请求体 / 参数 | 响应体 | 说明 |
| --- | --- | --- | --- |
| `POST /api/v0/machines/enroll` | `{ machineId: UUID, label: string(1..200), deviceKind?: "desktop"\|"mobile", hardwareFingerprint?: string(16..128) }` | `{ machineId, credential }` | 同 `hardware_fingerprint_hash` 事务去重合并，迁移 `host_machine_grants` 与 `browser_network` 引用；全禁用旧行返回 `403 machine_disabled` |
| `GET /api/v0/machines` | `?probe=true\|false` | `HostMachineView[]` | 严禁返回 `credentialHash`、`hardwareFingerprintHash`、`authSessionId`；企业空间 `screen` 恒为 `"unavailable"` |
| `PATCH /api/v0/machines/:machineId` | `{ enabled: boolean }` | `{ updated: true }` | `enabled=false` 时清除凭证、断开中继/网络/屏幕流并吊销该机全部 `HostMachineGrant` |
| `DELETE /api/v0/machines/:machineId` | — | `{ removed: true }` | 删除记录并切断全部通道 |
| `POST /api/v0/machines/cleanup` | `{ mode?: "offline"\|"duplicates", excludeMachineId?: string }` | `{ removedCount, removedMachineIds }` | 绝不删除任何在线设备或 `excludeMachineId`；`duplicates` 模式绝不删除带独立指纹的异机记录 |
| `GET /api/internal/machines/observe` | `?ownerUserId=&scopeType=&scopeId=` | `HostMachineObserveView[]` | 内部控制面认证；返回当前上下文可见宿主机在线态、能力与授权开关位（零凭证/指纹） |
| `GET /api/internal/machines/preferred` | `?botId=&channelId=` | `{ machineId, displayName } \| null` | 内部控制面认证；按用户最近消息来源与健康态解析偏好宿主机 |
| `POST /api/internal/machines/register` | `{ ownerUserId, machineId, displayName, deviceKind, hardwareFingerprintHash, transport, bridgeUrl? }` | `HostMachineRecordView` | 内部控制面认证；按 `Spec 002` 表 75 与同指纹去重事务完成受控登记 |

### 1.2 出站中继通道端点（设备凭证认证）

统一请求头：
- `Authorization: Bearer <machine_credential>`
- `x-botseat-machine-id: <machineId>`
- `x-botseat-connection-id: <connectionId>`（除 `/connect` 外必填）

| 方法与路径 | 请求体 | 响应体 | 契约要点 |
| --- | --- | --- | --- |
| `POST /api/v0/machines/channel/connect` | — | `{ connectionId: UUID }` | 踢掉同机旧连接并刷新 `last_seen_at` |
| `POST /api/v0/machines/channel/disconnect` | — | `204 No Content` | 主动断开并取消在途排队请求 |
| `POST /api/v0/machines/channel/heartbeat` | `{ label, screen?: { enabled, screenRecording, accessibility } }` | `204 No Content` | 即时上报状态变更；`screen.enabled` 变假立即触发 `onScreenRevoke` |
| `POST /api/v0/machines/channel/poll` | `{ active: string[](<=32), label, screen? }` | `{ requests: RelayRequest[](<=8), cancelled: string[] }` | 长轮询 `20 s`；活跃期 `45 s`；单机并发与暂存上限 `32`；正常完成不唤醒轮询，仅失败/取消唤醒 |
| `GET /api/v0/machines/channel/requests/:id/body` | — | 原始请求体流 | 仅允许认领一次（重复返 `409 machine_body_claimed`）；大文件上传来自暂存盘 |
| `POST /api/v0/machines/channel/requests/:id/response` | 原始响应流（头 `x-botseat-status: 200..599`） | `204 No Content` | 仅允许提交一次（重复返 `409 machine_response_claimed`），背压流式转发 |
| `POST /api/v0/machines/channel/requests/:id/failure` | — | `204 No Content` | 通知调用方失败释放等待，严禁重放 |

### 1.3 桌面端回环桥接白名单（`HOST_BRIDGE_PATHS`）

仅允许以下路径与 `GET`/`POST`/`PUT` 通过中继与桌面回环桥接：
- `GET /health`（免令牌健康检查）
- `POST /v1/machines`
- `POST /v1/capabilities`（承接 `HostScreen` 与 `RequestCookieOriginApproval`）
- `POST /v1/read`、`POST /v1/shell`、`POST /v1/await-shell`
- `POST /v1/file-transfer`、`GET|PUT /v1/file-transfer/:uuid`
- `POST /v1/screen/voice-session`、`POST /v1/screen/sync-frame`、`POST /v1/screen/ax-list`

### 1.4 硬件指纹与确定性 `machineId` 派生公式

```text
raw_normalized = trim(platform_hardware_id).to_lowercase()
  macOS   : IOPlatformUUID (IOKit / ioreg -rd1 -c IOPlatformExpertDevice)
  Windows : HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid
  Linux   : /etc/machine-id -> fallback /var/lib/dbus/machine-id

hardwareFingerprint = hex(SHA-256("botseat:host-machine:fingerprint:v1:" + platform + ":" + raw_normalized))

uuid_bytes[0..16]   = SHA-256("botseat:host-machine:id:v1:" + hardwareFingerprint)[0..16]
uuid_bytes[6]       = (uuid_bytes[6] & 0x0f) | 0x50   // RFC 4122 Version 5
uuid_bytes[8]       = (uuid_bytes[8] & 0x3f) | 0x80   // RFC 4122 Variant 1
machineId           = format_uuid(uuid_bytes)
```

---

## 2. `HostMachineGrant` 与审批门禁契约（`FP-091`）

### 2.1 授权管理 API

| 方法与路径 | 请求体 / 参数 | 响应体 | 校验与副作用 |
| --- | --- | --- | --- |
| `POST /api/v0/host-machine-grants` | `{ machineId, ownerUserId?, scopeType: "task"\|"bot", scopeId, allowedCapabilities: string[], allowBrowserEgress?: bool, allowHostShell?: bool, allowFileTransfer?: bool, expiresAt?: RFC3339\|null }` | `HostMachineGrantView` | `allowedCapabilities` 非空；企业策略关闭或 `ownerUserId` 越权返 `403 env_host_machine_unauthorized`；写入审计事件 `env.host_machine_grant_created` |
| `GET /api/v0/host-machine-grants` | `?machineId=&includeRevoked=false` | `HostMachineGrantView[]` | 企业空间强制按当前员工 `ownerUserId` 过滤 |
| `DELETE /api/v0/host-machine-grants/:grantId` | — | `HostMachineGrantView` | 置 `revoked_at = NOW()`、写审计 `env.host_machine_grant_revoked`，并立即级联断开该机中继、浏览器出口、屏幕流，同时中止活跃 `host/jobs` Shell 进程树与在途文件传输 |

### 2.2 统一审批表集成（`approval_requests`）

当企业或高风险策略要求对特定宿主机操作执行远程确认时，插入 `Spec 002` `approval_requests`：
- `kind = 'host_action'`
- `status`: `pending -> approved | denied | expired`
- `request_payload (JSONB)`: `{ "machineId": "...", "scopeType": "task|bot", "scopeId": "...", "capability": "...", "targetSummary": "<脱敏摘要>" }`（绝不含敏感明文）
- `decision_payload (JSONB)`: `{ "decision": "approve|deny", "comment": "..." }`

---

## 3. 浏览器网络出口协议（`FP-092`，`botseat-browser-network.v1`）

### 3.1 12 字节大端二进制帧头

```text
 0               1               2               3
+---------------+---------------+---------------+---------------+
|  version = 1  |  type (0..7)  |         reserved = 0          |
+---------------+---------------+---------------+---------------+
|                       stream_id (u32 BE)                      |
+---------------+---------------+---------------+---------------+
|                      payload_len (u32 BE)                     |
+---------------+---------------+---------------+---------------+
|                    payload (payload_len B)                    |
+---------------------------------------------------------------+
```

帧类型与校验不变量：
- `0 = Control`：`stream_id` 必须为 `0`，payload 为 UTF-8 JSON（`<= 4096 B`），频率上限 `32 msg/s`，`sequence` 必须严格递增；
- `1 = Open`：`stream_id > 0`，payload 为 `{ "host": string(<=253), "port": 1..65535, "epoch": string(<=100) }`；
- `2 = Ready`：`stream_id > 0`，TCP 建连成功通知；
- `3 = Error`：`stream_id > 0`，payload 为 `{ "code": string }`（仅安全错误码，无敏感堆栈/IP）；
- `4 = Data`：`stream_id > 0`，payload 最大 `64 KiB`（`65536 B`），受双方流窗口 `credit` 约束；
- `5 = Window`：`stream_id > 0`，`payload_len` 必须为 `4`（`u32 BE` 增量窗口信用）；
- `6 = Fin`：`stream_id > 0`，`payload_len` 必须为 `0`（半关闭）；
- `7 = Reset`：`stream_id > 0`，异常终止流并销毁套接字。

核心常量：
- `NETWORK_PROTOCOL = "botseat-browser-network.v1"`
- `LEASE_MS = 6_000`、`RENEW_MS = 2_000`、`FAILBACK_MS = 30_000`、`RECONNECT_MAX_MS = 4_000`
- `MAX_STREAMS = 64`、`WINDOW = 128 KiB`、`MAX_WINDOW = 256 KiB`、`MAX_DATA = 64 KiB`、`MAX_QUEUE = 16 MiB`
- 拨号超时：DNS `5 s`、单地址 TCP `3 s`、Happy Eyeballs 错峰 `250 ms`、总拨号超时 `15 s`、最多尝试前 `8` 个解析地址。

### 3.2 Control JSON 操作

- Provider / Computer → Server：`{ "op": "lease", "sequence": n, "nonce": "<43B>", "deploymentId": "<UUID>", "maxWindow": 131072|262144 }`
- Server → Peer：`{ "op": "route", "sequence": n, "deploymentId": "<UUID>", "mode": "server"|"device", "machineId": "<UUID>|null", "revision": r, "sourceOrder": [...], "epoch": "<UUID>", "streamWindow": 131072|262144, "available": bool }`
- Peer → Server：`{ "op": "applied", "sequence": n, "epoch": "<UUID>" }`
- Server → All Peers：`{ "op": "invalidate", "sequence": n }`（每次切换/断连/fence 必发）

### 3.3 Public-Only 目标策略黑名单

- 域名：拒绝空串、`> 253` 字符、含 `%` 区域标识、控制字符/URL 字符（`/@?#%\`）、`localhost`、`*.localhost`、`*.local`、纯数字/十六进制/八进制伪装 IP。
- IP 地址：仅允许公网 `unicast`；IPv6 额外拒绝全部过渡/转换段：`64:ff9b::/96`（NAT64）、`64:ff9b:1::/48`、`2001::/23`（Teredo/IETF 协议保留）、`2002::/16`（6to4）、`3fff::/20`（文档段）。
- DNS 混合结果：调用系统解析器获取全部 A/AAAA 记录，**任一**记录未通过 `publicAddress` 校验即整条拒绝 `destination_blocked`。

### 3.4 设置与身份端点

- `GET /api/v0/machines/channel/browser-network-identity` → `{ deploymentId: UUID }`
- `GET /api/v0/server-settings/browser-network` → `BrowserNetworkView`
- `PATCH /api/v0/server-settings/browser-network` → 请求 `{ expectedRevision, mode: "ranked", machineId: null, sourceOrder }`，冲突返 `409 network_revision_conflict`
- `POST /api/v0/server-settings/browser-network/retry`（兼容 `/api/server-settings/browser-network/retry`）→ 主动触发当前浏览器网络出口健康探测与通道重建，返回最新 `BrowserNetworkView`

---

## 4. 本机屏幕控制与观测帧流协议（`FP-090`）

### 4.1 内部路由与语音控屏端点

| 方法与路径 | 认证 | 输入 | 输出 |
| --- | --- | --- | --- |
| `GET /api/internal/machines/screen?botId=&channelId=&machineId=` | 内部控制面令牌 | 查询参数 | `{ machineId, label }` 或 `403 screen_space_unsupported` / `409 screen_machine_*` |
| `POST /v1/screen/voice-session`（经中继） | 内部→中继→桌面 | `{ voiceSessionId, action: "start"\|"stop"\|"emergency_stop", voiceAuthEpoch? }` | `{ ok: true, state: "idle"\|"active"\|"stopped", authEpoch? }` |
| `POST /v1/screen/sync-frame`（经中继） | 内部→中继→桌面 | `{ botId, frameSeq, display, width, height, voiceSessionId?, voiceAuthEpoch? }` | `{ ok: true, frame: { display, width, height, displays } }`（错配返 `409 frame_stale`） |
| `POST /v1/screen/ax-list`（经中继） | 内部→中继→桌面 | `{ app?, bundleId?, pid?, maxItems?(<=40), voiceSessionId?, voiceAuthEpoch? }` | `{ appName?, bundleId?, pid?, frame, items[<=40], runningApps?[<=30] }`（`secure: true` 控件剔除 `title`/`identifier`） |
| `GET /api/internal/machines/:machineId/screen-frame` | 内部控制面令牌 | 路径参数 | 内存最新 `HostScreenLatestFrame` 或 `404 screen_frame_unavailable` |

### 4.2 变更门控帧流 WebSocket（`botseat-screen-stream-v1`）

- **设备推流**：`WSS /api/v0/machines/channel/screen-stream`（`Sec-WebSocket-Protocol: botseat-screen-stream-v1`，禁止 `Origin`，校验设备凭证 + `x-botseat-connection-id` + `screenEnabled != false`，上限 `16` 发布者）。
- **观看订阅**：`WSS /api/v0/machines/:machineId/screen-stream`（校验会话 + 同源 `Origin`，允许无 `Origin` 与桌面宿主源，拒绝 `"null"` 与跨站；单机上限 `5` 观看者；缓冲 `> 1 MB` 丢弃旧帧）。
- **设备→服务端 JSON 消息类型**：
  1. `frame`：`{ type: "frame", seq, capturedAt, display, width(<=8192), height(<=8192), displays, mimeType: "image/jpeg", data(base64), byteLength(<=256000), changedTiles, totalTiles(576) }`
  2. `session_end`：`{ type: "session_end", reason?: "idle"|"user_took_over"|"user_stopped"|"screen_off"|"system_suspend"|"revoked"|"disposed" }`
  3. `voice_confirmation`：`{ type: "voice_confirmation", voiceSessionId, callId, category, status: "pending"|"resolved" }`

### 4.3 像素差分与稳定检测核心参数基线

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| 灰度采样网格 | `128 × 72`（9,216 点） | 通道 0..2 均值，BGRA/RGBA 无关 |
| 分块网格 | `32 × 18`（576 块） | 1280×720 下每块 `40 × 40 px`（4×4 采样点） |
| 亮度差阈值 | `> 6` | 单采样点绝对差超过 6 标记该分块变化 |
| 最小变化分块 | `>= 3`（~0.52%） | 过滤菜单栏时钟、闪烁光标等 1–2 块局部抖动 |
| 变化防抖窗口 | `150 ms` | 过滤单帧瞬态闪烁 |
| 推流硬限速 | `500 ms`（`<= 2 fps`）；语音 `1000 ms`（`<= 1 fps`） | 静止帧零 JPEG 编码开销 |
| 稳定等待参数 | 常规 `poll=80ms / quiet=240ms / timeout=2000ms`；语音 `60 / 120 / 400 ms` | 超时返回 `stable: false` 与 `stabilityNote` |
| JPEG 体积预算 | `<= 250 KB`（`256,000 B`） | 质量阶梯 `70 -> 55 -> 40`，仍超限按 `0.75x` 缩宽（下限 `320 px`） |

---

## 5. 跨平台 Chrome Cookie 本地加密提取规格（`FP-095`）

### 5.1 工具契约（`RequestCookieOriginApproval`）

- 枚举请求：`{ tool: "RequestCookieOriginApproval", botId, callId, arguments: {} }`
  - 响应：`{ kind: "listed", items: [{ origin, profileId, profileDisplayName }] }`
- 提取请求：`{ tool: "RequestCookieOriginApproval", botId, callId, arguments: { origins: Array<string | { origin, profileId? }> } }`（`1..=32` 项）
  - 响应：`{ kind: "collected", decision: "automatic", grants: [...], cookies: [{ name, value, domain, path, secure, httpOnly, expires?, sameSite?, partitionKey? }] }`
  - 失败：`{ kind: "failed", stage: "enumerate"|"collect", decision, grants, errorClass }`

### 5.2 各平台解密规格

| 平台 | Chrome 默认根目录 | 密钥获取方式 | 密文前缀与算法 | DB `version >= 24` 处理 |
| --- | --- | --- | --- | --- |
| **macOS** | `~/Library/Application Support/Google/Chrome` | Keychain `Chrome Safe Storage`（account `Chrome`）→ PBKDF2-HMAC-SHA1(`"saltysalt"`, 1003 次, 16B) | `v10` → AES-128-CBC（IV = 16 × `0x20`） | 常量时间验证明文前 32B == `SHA-256(host_key)` 后截取 `[32..]` |
| **Windows** | `%LOCALAPPDATA%\Google\Chrome\User Data` | `Local State` `os_crypt.encrypted_key`（Base64 去 `"DPAPI"` 5B 前缀）→ `CryptUnprotectData` | `v10`/`v11` → AES-256-GCM（12B nonce + cipher + 16B tag）；遇 `v20` 返回 `ChromeCookieEncryptionUnsupported` | 同上，校验前 32B 域哈希 |
| **Linux** | `~/.config/google-chrome` | Secret Service `Chrome Safe Storage`（缺失回退 `"peanuts"`）→ PBKDF2-HMAC-SHA1(`"saltysalt"`, 1 次, 16B) | `v10`/`v11` → AES-128-CBC（IV = 16 × `0x20`） | 同上，校验前 32B 域哈希 |

安全强制项：
1. Profile ID 严格匹配 `^(?:Default|Profile \d+)$`，目标 Cookies 文件经 `canonicalize` 确认严格位于根目录内；
2. 域名校验 `^\.?[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$` 或 `^\[[a-f0-9:]+\]$`，SQL 使用绑定参数查询；
3. 过期时间换算：`unix_sec = expires_utc / 1_000_000 - 11_644_473_600`，跳过 `has_expires && unix_sec <= now`；
4. 所有密钥与口令缓冲必须使用 `zeroize::Zeroizing`，解密失败或中止自动归零。

---

## 5a. 宿主机 Shell 执行与 256 MiB 双向文件互传协议（`FP-098`）

### 5a.1 内部作业与文件传输端点（内部控制面令牌认证）

| 方法与路径 | 工具 / 角色 | 请求体 / 参数 | 响应体 | 授权与安全约束 |
| --- | --- | --- | --- | --- |
| `GET /api/internal/machines/observe` / `POST /v1/machines` | `ListMachines` | `?ownerUserId=&scopeType=&scopeId=` | `{ machines: [{ machineId, displayName, deviceKind, online, allowHostShell, allowFileTransfer, allowBrowserEgress }] }` | 仅返回当前用户/作用域可见设备，零凭证/指纹暴露 |
| `POST /api/internal/machines/:machineId/host/jobs` | `host/jobs`（转发 `/v1/shell`） | `{ botId, scopeType, scopeId, command, cwd?, env?, timeoutMs? }` | `{ jobId, status: "running" }` | 强制校验 `host_machine_grants.allow_host_shell = true`；独立进程组运行；断连绝不重放 |
| `GET /api/internal/machines/:machineId/host/jobs/:jobId` | `host/jobs`（转发 `/v1/await-shell`） | `?waitMs=0..25000` | `{ jobId, status, exitCode?, stdout, stderr, truncated }` | 输出有界截断；授权吊销时返回 `status: "revoked"` |
| `DELETE /api/internal/machines/:machineId/host/jobs/:jobId` | `host/jobs` 中止 | — | `{ cancelled: true }` | 立即向宿主机进程组发 `SIGKILL` / `TerminateJobObject` 终结整棵子进程树 |
| `POST /api/internal/machines/:machineId/bridge/v1/file-transfer` | `CopyToBox` / `CopyFromBox` 握手 | `{ direction: "copy_to_box"\|"copy_from_box", hostPath, boxPath, byteSize, sha256? }` | `{ transferId, maxBytes: 268435456 }` | 强制校验 `host_machine_grants.allow_file_transfer = true`；`byteSize > 268,435,456`（`256 MiB`）立返 `413 file_transfer_too_large` |
| `PUT /api/internal/machines/:machineId/bridge/v1/file-transfer/:transferId` | 传输数据流写入 | 原始字节流（`<= 256 MiB`） | `{ byteSize, sha256 }` | 全程流式落盘暂存，宿主机 `O_NOFOLLOW` 防符号链接穿越，撤权立即断流并删除 `.part` |
| `GET /api/internal/machines/:machineId/bridge/v1/file-transfer/:transferId` | 传输数据流读取 | — | 原始字节流（带 `x-botseat-sha256`） | 流式读取完成并校验后自动清理暂存文件 |

---

## 6. PG17 表结构对齐检查（严格引用 `Spec 002` 83 表单一事实源）

> 全部物理表结构以 [Spec 002/docs/schema-and-migration.md](../../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 为唯一权威事实源。

| 表名与编号（`Spec 002`） | 本 Spec 使用字段与索引（精确对齐 83 表） | 备注 |
| --- | --- | --- |
| 表 75 `host_machines` | `id UUID PK`, `owner_user_id TEXT NOT NULL`, `machine_id UUID UNIQUE NOT NULL`, `device_kind TEXT NOT NULL`, `hardware_fingerprint_hash TEXT NOT NULL`, `display_name TEXT NOT NULL`, `transport TEXT NOT NULL`, `bridge_url TEXT NULL`, `credential_hash TEXT NOT NULL`, `auth_session_id TEXT NULL REFERENCES sessions(id) ON DELETE SET NULL`, `enabled BOOL NOT NULL DEFAULT true`, `capabilities JSONB NOT NULL DEFAULT '{}'`, `last_seen_at TIMESTAMPTZ NULL`, `created_at TIMESTAMPTZ`, `updated_at TIMESTAMPTZ`；索引 `(owner_user_id, hardware_fingerprint_hash)` | 不新增 `messages_allowed_recipients` 表（`FP-093` 已 `DEFER`）；对外 API 映射 `display_name` 且永不返回 `credential_hash`/`hardware_fingerprint_hash`/`auth_session_id` |
| 表 76 `host_machine_grants` | `id UUID PK`, `machine_id UUID NOT NULL REFERENCES host_machines(id) ON DELETE CASCADE`, `owner_user_id TEXT NOT NULL`, `scope_type TEXT NOT NULL`, `scope_id TEXT NOT NULL`, `allowed_capabilities TEXT[] NOT NULL DEFAULT '{}'`, `allow_browser_egress BOOL NOT NULL DEFAULT false`, `allow_host_shell BOOL NOT NULL DEFAULT false`, `allow_file_transfer BOOL NOT NULL DEFAULT false`, `expires_at TIMESTAMPTZ NULL`, `revoked_at TIMESTAMPTZ NULL`, `created_at TIMESTAMPTZ`, `updated_at TIMESTAMPTZ` | 同指纹合并时事务迁移 `machine_id`；`allow_host_shell`/`allow_file_transfer` 驱动 `FP-098` 授权与即时撤权中止 |
| 表 70 `approval_requests` | `id`, `kind = 'host_action'`, `owner_user_id`, `bot_id`, `run_id`, `status`, `request_payload`, `decision_payload`, `expires_at`, `decided_at`, `created_at`, `updated_at` | 复用统一高风险审批表 |
| 表 03 `system_settings` | `namespace = 'browser_network'`, `value (JSONB)`, `version`, `updated_at` | 同指纹合并时事务更新 JSONB 中的 `source_order`/`machine_id`（反序列化兼容 `#[serde(alias = "sourceOrder")]`，HTTP/WS 线协议统一 `sourceOrder`） |

---

## 7. 统一错误码总表

| 错误码 | HTTP / WS 状态 | 语义与处理指引 |
| --- | --- | --- |
| `machine_identity_invalid` | `400` | `machineId`、`label`、`deviceKind` 或 `hardwareFingerprint` 格式非法 |
| `machine_disabled` | `403` | 设备已被禁用，需所有者重新启用后才可注册重连 |
| `machine_unauthorized` | `401` | 设备凭证、连接 ID 或绑定登录会话已失效 |
| `machine_disconnected` | `409` | 中继断连，操作可能已部分执行，禁止自动重放 |
| `machine_busy` | `429` | 单机排队与上传暂存数达到上限 `32` |
| `machine_cleanup_invalid` | `400` | 清理模式不是 `offline` 或 `duplicates` |
| `env_host_machine_unauthorized` | `403` | 企业策略关闭本机能力、缺少有效 `HostMachineGrant` 或跨员工越权 |
| `host_machine_grant_not_found` | `404` | 指定授权记录不存在 |
| `screen_space_unsupported` | `403` | 企业空间不开放本机屏幕控制，客户端与模型均不得重试 |
| `screen_off` | `409` | 本机控屏开关未开启 |
| `permission_missing` | `400/502` | 缺少屏幕录制或无障碍权限，已引导本机授权 |
| `screenshot_required` | `400/502` | 当前 Bot 尚无有效帧或刚发生用户接管，须先截屏 |
| `display_changed` | `400/502` | 显示器分辨率/拓扑变化，须重新截屏 |
| `user_stopped` | `409/502` | 用户 `Esc×2` 或点击停止，人工恢复前拒绝一切控屏 |
| `user_took_over` | `409/502` | 用户移鼠/点击/按键接管，已停手并失效旧帧 |
| `input_monitor_unavailable` | `502` | 无法安装全局监听，拒绝 Drive 模式（截图仍可用） |
| `ax_unsupported` | `400/502` | 目标控件不支持无障碍操作，永不静默降级为 Drive |
| `confirmation_cancelled` / `confirmation_timeout` | `409/502` | 高风险动作被用户取消或倒计时超时，禁止自动重试 |
| `frame_stale` / `screen_voice_session_revoked` | `409` | 语音控屏帧序号、拓扑或语音授权代次已失效 |
| `screen_machine_{unknown,disabled,offline,unsupported,off,ambiguous}` | `404/409` | 目标电脑选择失败并附带全部设备状态清单 |
| `network_unauthorized` / `network_revision_conflict` | `403/409` | 浏览器网络通道拒绝或乐观锁版本冲突 |
| `destination_blocked` / `dns_failed` / `connect_timeout` / `connect_failed` | Stream Error | Public-Only 策略拒绝或公网连接失败，仅结束当前流 |
| `host_shell_not_allowed` / `file_transfer_not_allowed` | `403` | 缺少有效的 `allow_host_shell` / `allow_file_transfer` 授权位（`FP-098`） |
| `file_transfer_too_large` / `file_transfer_path_invalid` | `413` / `400` | 单文件超过 `256 MiB` 上限，或路径非法/命中符号链接逃逸拦截 |
| `host_job_not_found` / `host_job_revoked` | `404` / `409` | 宿主机 Shell 作业不存在，或因撤权/禁用已立即终止进程树 |
| `ChromeSafeStoragePermissionError` / `ChromeCookieImportPermissionError` / `ChromeCookieEncryptionUnsupported` / `ChromeCookieImportError` | Capability Result | Chrome Cookie 提取阶段与加密兼容性结构化分类 |
