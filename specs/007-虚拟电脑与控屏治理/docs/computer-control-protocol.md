# 补充文档：虚拟电脑控制面 8790、VNC/RFB 原子控屏与网络/ACP 协议契约

状态：Ready for Review

> 本文档是 `Spec 007` 的施工级协议查表手册，精确锁定 `botseat-computer` 控制面 `8790` 全量端点、VNC/RFB 3.8 逐帧拦截线协议、`generation` 原子租约与 `SIGKILL` 混沌验收矩阵、`botseat-box-init` 内核资源/防火墙规则以及多机/ACP/软件重放契约。

---

## 一、Computer 控制面 `8790` 全量端点契约

- 默认监听：`0.0.0.0:8790`（`BOTSEAT_COMPUTER_PORT`），最大请求体 `EXCHANGE_MAX_BYTES + 1 MiB`
- 统一鉴权（`/health/live` 与 `/health` 除外）：`Authorization: Bearer <BOTSEAT_CONTROL_TOKEN>`（常量时间比对）
- 全局隔离与代际请求头：
  - `X-BotSeat-Control-Epoch`：正整数（≥ 1），滞后返回 `409 { error: "env_control_token_epoch_stale", currentControlEpoch }`，非法返回 `400 { error: "invalid_control_token_epoch" }`
  - `X-BotSeat-Browser-Profile-Mode`：`shared` | `isolated`（默认 `shared`）
  - `X-BotSeat-Directory-Scope`：工作区相对子目录作用域（解析后必须位于 `workspaceRoot` 内）
  - `X-BotSeat-Desktop-Required`：`true` | `false`（`false` 时拒绝图形观察与屏幕拉起）

| 分组 | 方法与路径 | 核心语义与契约约束 |
| --- | --- | --- |
| **健康与遥测** | `GET /health/live` | 免鉴权存活探针，恒返回 `200 { status: "ready" }` |
| | `GET /health`、`GET /health/authenticated` | 检查工作区与推理诊断，返回 `{ status, inference, agentExecution, lifecycleMode, controlTokenEpoch }`（就绪 `200` / 降级 `503`） |
| | `GET /v1/runtime/lifecycle` | 返回 `{ lifecycleMode, currentControlEpoch, drainedAt, wipedAt, reason }` |
| | `GET /v1/system/telemetry` | 2s 短缓存，返回 `{ os, resources: { cpuPercent, memoryPercent, memoryUsedBytes, memoryTotalBytes, diskPercent, diskUsedBytes, diskTotalBytes, sampledAt } }`（内存优先读 `cgroup v2`） |
| | `GET /v1/task-capabilities` | 返回 `{ boxAvailable, desktopAvailable, defaultRuntimeEngine: "native", registeredEngines: ["native", "acp"], capabilities: ["acp_enterprise_admission", "acp_enterprise_admission_v1"] }`（向老 OutcomeGo Hub 上报时 `native` 兼容映射为 `pi`） |
| | `GET /v1/runtime/acp/health` | 返回已注册 ACP 适配器健康状态与可用性诊断 |
| **排空与擦除** | `POST /v1/runtime/drain` | `mode: "drain" \| "freeze"`, `botIds?`, `controlTokenEpoch?`, `reason?`；切入 `draining` 态，取消在途运行、停后台 Shell、释放屏幕，返回 `{ status: "drained", cancelledRunIds, pendingVerificationRunIds, releasedScreenSessions, stoppedBackgroundShells, ... }` |
| | `POST /v1/runtime/wipe-user-state` | `mode: "wipe_all" \| "bots_only" \| "wipe_bot"`, `botIds?`, `directoryScope?`, `directoryScopes?`, `clearClientCertificates?`；先停快照再逐项擦除；任一步失败返回 `500 { wiped: false, error: "env_wipe_failed", failedSteps }` |
| **回合与 Shell** | `POST /v1/turns` | 接收 `ComputerTurnRequest`，同步 `box-clock` 时区，返回 `application/x-ndjson` 事件流；连接断开自动触发 `cancel(runId, source="client_disconnected")` |
| | `POST /v1/turns/:runId/cancel` | `reason?: "user_message" \| "parent_message" \| "stop"`, `recovery?: boolean`；未派发返回 `409 run_not_dispatched` |
| | `POST /v1/bots/:botId/background-shells/stop` | 停止指定 Bot 全部后台 PTY Shell，返回 `{ stopped }` |
| | `POST /v1/bots/:botId/background-shells/stop-runs` | 停止指定 `runIds: string[]` 关联的后台 Shell，返回 `{ stopped, runIds }` |
| | `GET /v1/context-sessions/:id`、`DELETE /v1/context-sessions/:id` | 查询或清理上下文会话与压缩状态 |
| **屏幕与控屏** | `GET /v1/screens/:botId`、`DELETE /v1/screens/:botId` | 延迟确保/查询屏幕状态（槽位、`display`、`viewerPort`、`viewerPassword`、`controlSession`、`browserProfileMode`）；`DELETE` 销毁会话并发布非隔离 Profile |
| | `GET /v1/screens/:botId/frame` | 返回无缓存 `image/png` 静态桌面截图 |
| | `GET /v1/screens/:botId/stream` | 返回 15 fps `multipart/x-mixed-replace; boundary=botseat-frame` MJPEG 流（单屏最多 3 订阅者，慢端丢旧保新） |
| | `POST /v1/screens/:botId/actions` | 执行人类图形动作（`move`/`drag`/`type`/`click`/`key`/`scroll`/`open_app`/`wait`），校验 `control: { controlId, generation }` |
| | `POST /v1/screens/:botId/clipboard` | 执行 `paste`/`copy`/`cut`，校验控制权与 ≤ 4 MiB 上限，保持 X11 selection owner |
| | `POST /v1/screens/:botId/control` | 校验 `{ controlId?, generation? }` 当前是否允许输入，返回 `{ allowed: boolean }` |
| | `POST /v1/screens/:botId/takeover` | `{ cwd, active, renew?, activity?, controlId?, generation?, force? }`；原子推进 `generation` 并持久化 `computer-control.json` |
| | `POST /v1/screens/:botId/pause` | `{ cwd, paused }`；暂停或恢复 Agent 图形输入并中断在途 `xdotool` |
| **浏览器与网络** | `POST /v1/browser/clear-state`、`DELETE /v1/browser/state/:botId` | 清理全机（含 NSS 证书）或单 Bot 浏览器状态并调度快照 |
| | `GET /v1/browser-network` | 返回 `{ ready, mode, activeConnections, dns?, policy, connectivity }` |
| | `POST /v1/browser-network/egress` | 经当前租约出口探测 `ipwho.is` + 次级站点可达性（8s 超时，2 分钟缓存） |
| | `POST /v1/browser-network/quality` | 经当前租约出口探测 `speed.cloudflare.com`（3 次延迟 + 1 MiB 下行 + 256 KiB 上行，22s 超时，1 分钟缓存） |
| | `GET /v1/computer-network-policy` | 返回 `{ state: "pending"\|"applying"\|"applied"\|"error", appliedRevision, policyRevision, modelEndpointCount, error }` |
| **工作区与存储** | `PUT /v1/workspaces/:botId`、`PUT /v1/directories` | 在 `workspaceRoot` / `directoryScope` 内安全创建目录（`realpath` 二次边界校验） |
| | `GET /v1/agent-stores`、`PUT/DELETE /v1/agent-stores/:botId`、`POST /v1/agent-stores/reconcile` | 列出 Bot 存储快照（支持 `ETag`/`If-None-Match` → `304`）、初始化/删除、隔离未知目录 |
| | `GET/PUT/DELETE /v1/transcripts/:botId`、`DELETE /v1/box-store/agents/:botId` | 对话转录镜像读写与 `box-store` 指定 Bot 前缀清除 |
| **交互、MCP 与辅助** | `POST /v1/user-forms/:botId/:formId/{prepare,submit,dismiss,prefill}` | 对话表单卡片生命周期执行 |
| | `POST /v1/mcp/connections/:id/{discover,call}`、`GET/DELETE /v1/mcp/connections/:id`、`DELETE .../state`、`GET/PUT/DELETE .../exchange/*` | 容器内 stdio MCP 生命周期、工具调用与大文件流式交换 |
| | `POST /v1/infer`、`POST /v1/infer/stream`（保留 `/v1/inference/*` 兼容别名及服务商/认证管理路由）、`/v1/image-generation/*`、`/v1/dingtalk`、`/v1/web-providers/check`、`/v1/bitwarden/check` | 推理/流式多模态推理（企业态路由守卫）、生图、钉钉本地桥接兼容端点（归属 `botseat-computer` 8790 控制面）、网页服务商及 Bitwarden CLI 状态探测 |

---

## 二、VNC 一次性票据、RFB 3.8 逐帧定界与 `generation` 控制权协议

### 2.1 VNC 票据与 WebSocket 安全参数

| 参数 | 锁定值与规则 |
| --- | --- |
| 票据熵与编码 | `32` 字节加密随机数，`base64url` 编码（严格 43 字符：`^ticket\.[\w-]{43}$`） |
| 握手子协议 | 客户端发送 `Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`；服务端回传 `sec-websocket-protocol: botseat-vnc` |
| 一次性消费 | `upgrade` 阶段先从内存表原子 `delete(token)` 再执行异步鉴权，并发重放必失败（`403`） |
| 票据有效期与容量 | TTL `30_000 ms`；全局未消费票据上限 `256`（超限 `429`）；单 Bot 并发 Viewer 上限 `3`（超限 `429`） |
| Origin 规则 | HTTP Origin 严格全等匹配；透明原生 Origin（`file://`、`null`、`http://botseat-vnc.invalid`）归一化为 `null` |
| 权限复验与背压 | 每 `15_000 ms` 复验会话权限（失效发送 WS `1008` 关闭）；WS 单帧上限 `1 MiB`，输出背压上限 `4 MiB`（超限有序断开 `1013`，绝不丢弃 RFB 中间字节破坏流对齐）；上游缓冲上限 `1 MiB`，建连前队列上限 `128 KiB`，建连超时 `10_000 ms` |
| 会话/环境联动吊销 | 用户改密/登出调用 `revokeSession(sessionId)`；环境进入 `draining`/`frozen` 调用 `revokeBot(botId)`，立即关闭全部关联连接（`1008`） |

### 2.2 纯 Rust RFB 3.8 客户端逐帧边界解析表（`RfbClientMessages`）

> 解析器完全独立于 WebSocket 分片与粘包边界，缓冲超 `1_048_576` 字节或遇到任何未列出的扩展消息类型均**立即 Fail-Closed 抛出协议错误并断开连接（WS `1003`）**。

| 阶段 / 消息类型 | 字节长度公式 | 是否属于用户输入（需 `mayInput` 放行） |
| --- | --- | --- |
| `version` 阶段 | 固定 `12` 字节，必须严格等于 `RFB 003.008\n` | 否 |
| `security` 阶段 | 固定 `1` 字节，仅允许 `1`（None）或 `2`（VNC Auth，进入 `auth` 阶段） | 否 |
| `auth` 阶段 | 固定 `16` 字节（DES 挑战响应） | 否 |
| `init` 阶段 | 固定 `1` 字节（ClientInit `shared-flag`） | 否 |
| `0` SetPixelFormat | 固定 `20` 字节 | 否 |
| `2` SetEncodings | `4 + 4 * u16_be(bytes[2..4])` | 否 |
| `3` FramebufferUpdateRequest | 固定 `10` 字节（首个 `3` 标志握手完成） | 否 |
| `4` KeyEvent | 固定 `8` 字节 | **是（只读态丢弃）** |
| `5` PointerEvent | 若 `bytes[1] & 0x80 != 0` 为 `7` 字节，否则 `6` 字节 | **是（只读态丢弃）** |
| `6` ClientCutText | `8 + abs(i32_be(bytes[4..8]))` | **是（只读态丢弃）** |
| `150` EnableContinuousUpdates | 固定 `10` 字节 | 否 |
| `248` ClientFence | `9 + bytes[8]` | 否 |
| `250` xvp / 扩展控制输入 | 固定 `4` 字节 | **是（只读态丢弃）** |
| `251` SetDesktopSize | `8 + 16 * bytes[6]` | **是（只读态丢弃）** |
| `255` QEMU Extended KeyEvent | 固定 `12` 字节 | **是（只读态丢弃）** |
| 其他任意未知类型 | 拒绝（Fail-Closed `1003`） | — |

### 2.3 `generation` 原子租约持久化与防误释放规则

- 持久化路径：`~/.botseat/computer-control.json`（权限 `0600`），写入流程：`write(tmp)` → `fsync(tmp)` → `rename(tmp, target)` → `fsync(parent_dir)`。
- 租约时长与活跃规则：
  - 现代设备模式（带 `controlId`）：持久所有权，不随网络抖动自动过期；释放必须匹配 `(controlId, generation)` 或显式 `force = true` 抢占；任意有效切换使 `generation` 严格 `+1`。
  - 兼容心跳模式（无 `controlId`）：`TAKEOVER_TTL_MS = 45_000 ms`，无用户操作空闲释放阈值 `HUMAN_IDLE_RELEASE_MS = 5 * 60_000 ms`（仅心跳绝不能复活已过期或已释放租约，且无法释放现代 `controlId` 持有的租约）。
- 屏幕槽位分配常量：`MAX_SCREENS = 100`，`DISPLAY = 100 + slot`，`RFB_PORT = 5900 + slot`，`VIEWER_PORT = 6200 + slot`，`BROWSER_DEBUG_PORT = 9300 + slot`，VNC 密码为 6 随机字节 `base64url`（8 字符，完整保留 48 位熵）。

---

## 三、协议级控屏与真实 `SIGKILL` 混沌验收矩阵（分级门禁）

支持环境变量 `CONTROL_CHAOS_SEED`（32 位正整数）实现确定性复现。为避免过重随机压测拖慢日常研发反馈，将测试清晰分为**日常验收门禁**与**发布前回归测试（`--ignored`）**两档：

| 序号 | 混沌实验场景 | 日常验收门禁（CI 必跑） | 发布前回归测试（Release 门禁） | 硬性验收不变量 |
| --- | --- | --- | --- | --- |
| **C-1** | RFB 字节流分片与粘包（`rfb-framing-chaos`） | 确定性小规模分片/粘包用例（4 种子 × 40 帧 + 全消息边界） | 128 组种子 × 每组 80 条随机混合帧（1～80 字节随机切片） | 拼接输出字节 100% 等于原输入；`input` 标记与消息类型逐帧 100% 一致；未知扩展 100% Fail-Closed |
| **C-2** | 多设备并发接管、滞后释放、断网观察与重启（`seeded-control-chaos`） | 确定性核心并发序列（2 种子 × 40 步） | 30 组种子 × 150 步随机操作 | 每步 `controlSession` 与模型状态 100% 一致；任意时刻最多 1 个设备 `viewerMayInput == true` |
| **C-3** | 真实进程 `SIGKILL` 崩溃原子恢复（`process-kill-chaos`） | 确定性单次双边界恢复（`before-persist` 与 `after-persist-before-ack` 各 1 次真实 `SIGKILL`） | 连续 20 轮双边界真实 `SIGKILL`（40 次强杀） | 落盘前强杀必完整保留原持有者与原 `generation`；落盘后强杀重启必稳定收敛至新持有者，且旧持有者延迟释放请求 100% 被忽略 |
| **C-4** | 异步鉴权延迟期客户端断连 | 必跑 | 必跑 | 上游收到 `KeyEvent(4)` 计数严格为 `0`；重连后的新会话输入正常生效 |
| **C-5** | 异步鉴权延迟期控制权代次转移 | 必跑 | 必跑 | 旧 Viewer 的 `FramebufferUpdateRequest(3)` 正常通过保持画面存活，所有 `KeyEvent(4)` 计数为 `0`；新 `generation = 2` Viewer 输入正常生效 |
| **C-6** | 鉴权网络分区与恢复 | 必跑 | 必跑 | 代理立即关闭旧连接（上游零按键渗透）；恢复后新连接可正常获取并发送输入 |

---

## 四、`botseat-box-init` `nsdelegate` 兼容 cgroup v2 与 `table inet botseat_network` 规则契约

### 4.1 私有 `cgroup v2` 目录拓扑（兼容 Linux `nsdelegate`）

> 根上限 `/sys/fs/cgroup/memory.max` 与 `memory.swap.max` 由 `Spec 003` CLI 写入 Compose `mem_limit`/`memswap_limit`（按宿主机 75% 内存计算且禁 swap）；`botseat-box-init` PID 1 **只读校验**根上限为有限值（非 `max` 且 ≥ 64 MiB），仅创建并限制已委派的 `supervisor` 与 `desktops` 子组。拉起桌面子进程前由父进程预建 `<botId>` 子组并准备 `cgroup.procs` FD，子进程 `pre_exec` 仅执行最小 async-signal-safe `write(fd, "0\n")`。

```text
/sys/fs/cgroup/
├── memory.max                  # 只读校验有限值（由 Compose mem_limit 设为 <= 75% 宿主机 RAM，>= 64MiB）
├── memory.swap.max             # 只读（由 Compose memswap_limit == mem_limit 禁 swap）
├── cgroup.subtree_control      # +memory
├── supervisor/
│   └── cgroup.procs            # PID 1 (botseat-box-init) + botseat-computer + 运维进程
└── desktops/
    ├── cgroup.subtree_control  # +memory
    └── <botId>/                # 父进程预建，子进程 pre_exec async-signal-safe 迁入
        ├── memory.max          # 按槽位预算限额
        └── cgroup.procs
```

### 4.2 容器网络策略路由优先级与 `nftables` 链职责

> 网络安装采用**分阶段安装 + 失败回滚，全验证通过才写入 `/run/botseat-network-ready` 发布就绪**（不宣称跨 nftables/TUN/路由/sysctl 单次原子事务）。当容器内 `box` 用户具备 `NOPASSWD: ALL` 时，下列容器内网络拦截属于**防误用与工程隔离，而非对抗恶意 root 的安全边界**。

| 路由优先级 / 链 | 匹配条件 | 动作与目的 |
| --- | --- | --- |
| `ip rule pref 94` | `to <connected_prefix>`（容器直连网段，排除 `botseat0` 与链路本地） | `lookup main`（防止 `rp_filter` 丢弃宿主机 ARP 导致 20s 邻居停滞） |
| `ip rule pref 95` | `to <management_ip> ipproto tcp dport <server_port>` | `lookup main`（保证管理面与 Server 通信直通） |
| `ip rule pref 96` / `97` | `ipproto tcp sport 8790` / `sport 6200-6299` | `lookup main`（确保未标记入站 SYN-ACK 初始路由不死锁） |
| `ip rule pref 98` | 允许的私有网段（`lan` 模式全 RFC1918/ULA/LL；`allowlist` 模式规则 + 私有模型 IP + HostProxy/Bridge） | `lookup main` |
| `ip rule pref 100` / `101` | `fwmark 0x4f54/0xffff` | `pref 100 lookup main`；`pref 101 prohibit` |
| `ip rule pref 110` | 其余全部应用出站流量 | `lookup 18791`（启用有效出口时走 `default dev botseat0 metric 10`，失效时命中兜底 `unreachable default metric 42760` 绝不泄漏） |
| `nft chain transport` | `route output prio -150` | 清除发往私有地址的继承 mark，仅对回包、管理面、`lan_private`、`host_bridge`、`policy` 及 `manual_policy` 规则打标 `0x4f54` |
| `nft chain dns` | `nat output prio -110` | 未打标 `0x4f54` 的 UDP/TCP 53 流量重定向至 `:5353`（本地 DoH 代理） |
| `nft chain enforce` | `filter output prio 0 (policy drop)` | 放行 `lo`、`:5353`、已打标 `0x4f54`、管理面及 `oifname "botseat0" tcp`；其余私有地址与未授权出口 `reject admin-prohibited` |
| `nft chain rpf` | `filter prerouting prio -150` | `iifname "eth0" meta mark set 0x4f54`（配合 `src_valid_mark=1` 无视 Docker 重置 `rp_filter`） |
| `nft chain forwarding` | `filter forward prio 0 (policy drop)` | 仅放行 `established,related` 与入站 `eth0` 至 `8790` / `6200-6299` |

---

## 五、ACP 事件扩展、定制镜像基线与 `FP-059` 重放清单契约

### 5.1 ACP 回合事件与环境变量隔离契约

- **强制清洗的环境变量**：全部 `OPENAI_*`、`ANTHROPIC_*`、`GOOGLE_*`、`GEMINI_*`、`OPENROUTER_*`、`GITHUB_*`、`GH_*`、`CODEX_*`、`PI_*`、`NPM_CONFIG_*`、`CLAUDE_*`、`CURSOR_*`、`AWS_*`、`AZURE_*`、`DATABASE_URL`、`BOTSEAT_CONTROL_TOKEN`、`BOTSEAT_AGENT_DATA_ROOT`、`BOTSEAT_HUB_INSTANCE_TOKEN`、`SSH_AUTH_SOCK`、`XDG_CONFIG_DIRS`、`XDG_DATA_DIRS`。
- **注入的隔离变量**：独立临时 `HOME` / `XDG_CONFIG_HOME` / `XDG_CACHE_HOME` / `XDG_DATA_HOME` / `TMPDIR`，标识变量 `BOTSEAT_ACP_{RUN_ID,BOT_ID,COMPUTER_ID,ADAPTER_ID,SPACE_MODE}`；企业态仅额外注入 `BOTSEAT_ACP_MODEL_SOURCE=hub_managed`、`BOTSEAT_ACP_DISABLE_PERSONAL_LOGIN=1`、`BOTSEAT_HUB_GATEWAY_URL` 与短期 `BOTSEAT_ACP_ROUTE_HANDLE`。
- **扩展事件载荷**：
  - `usage.reported`：`{ invocationId, runId, botId, ownershipEpoch, runtimeEngine: "acp", adapterId, usageStatus: "known"|"unknown"|"not_applicable", inputTokens?, outputTokens?, cachedInputTokens?, reasoningTokens?, reportedAt }`
  - `side_effect.recorded`：`{ actionId, runId, botId, computerId, actionType, classification: "read_only"|"local_write"|"external_side_effect", targetSummary, state: "pending_verify"|"confirmed" }`
  - `turn.completed` 暂停扩展：`{ pauseReasonCode?: "paused_budget"|"paused_needs_verification", externalSideEffectState?: "none"|"pending_verify"|"confirmed", pendingSideEffects?: [...] }`

### 5.2 衍生定制镜像校验基线（`FP-056`）

企业或社区基于 `FROM botseat-computer:<version>` 定制镜像时必须通过 5 项硬性校验：
1. 不得覆盖或篡改 `/usr/lib/botseat/` 下的 `botseat-box-init`、`botseat-computer` 与系统二进制；
2. 镜像构建阶段禁止向 `/usr/local` 写入文件（运行时由持久化卷挂载覆盖）；
3. 必须保持容器 `ENTRYPOINT` 指向 `botseat-box-init`；
4. `apt-get install` 完成后必须重新导出 `/usr/share/botseat/apt-baseline` 与 `/usr/share/botseat/apt-sources-baseline`；
5. 必须刷新 `/usr/lib/botseat/build-id` 为新构建唯一标识，以便触发依赖版本校验与历史失败包重试。

### 5.3 容器自装软件持久化目录布局（`FP-059` 精简保留）

```text
/usr/local/var/lib/botseat/
├── image.json              # { "build": "<build-id>", "python": "3.12", "node": "22" }
├── replay.json             # 最近一次后台重放状态（running/done、restored、failed、pending、languages）
├── replay.log              # 重放标准输出日志
└── apt/
    ├── packages.json       # { "packages": { "<name>": { version?, origin?, deb?, local?, failed? } }, "forgotten": [...] }
    ├── snapshot.json       # 上一次 apt/dpkg 运行前后手装包快照
    ├── archives/           # 缓存 .deb（总上限 1 GiB，按下载时间 LRU 淘汰）
    ├── local/              # 手装本地 .deb 副本（不计入 1 GiB 淘汰上限）
    ├── lists/              # Bot 正常 apt-get 使用的列表目录
    ├── replay-lists/       # 重放专用独立列表目录（防锁冲突）
    └── sources/            # Bot 新增的 apt 源与密钥备份
```
