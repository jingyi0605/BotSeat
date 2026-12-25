# 设计文档 - Signal 个人账号接入与新消息唤醒

状态：Approved

## 1. 概述

### 1.1 目标

1. 在 `botseat-plugins` 中以纯 Rust 实现常驻 `stdio` 连接器 `botseat-connector signal`（零 Bun 依赖），封装经 SHA-256 校验的上游 `AsamK/signal-cli v0.14.10` JSON-RPC 运行时，复刻个人 Signal 账号的二维码关联、本地消息收集、联系人/群组分页查询、基于 `requestId` 的幂等文本发送、小体积附件读取及移除账号删状态能力。
2. 完整复用 `Spec 010.5` 的 `PersistentConnectorSupervisor`、`SupervisedConnectorTransport`、`LongPollSupervisor`、`PluginEventPoller` 与桌面端 `DeviceLinkBlock`，以及 `Spec 010.6` 的 `ManagedRuntimeCache`，实现零 `botseat-computer` 依赖的常驻运行。
3. **新增 Signal 新消息唤醒例程架构**：通过 `signal-cli jsonRpc` 原生 `receive` 推送流 -> 过滤与规范化 -> 持久化事件出站队列（`inbound-events.json`） -> 并发 `signal_poll_events(cursor, waitSeconds)` 长轮询 -> Worker `LongPollSupervisor` + `PluginEventPoller` 游标提交与幂等去重，支持按联系人、按群组/私聊或全账号唤醒机器人。
4. 落实数据边界治理：Portable Archive 永不打包活体 Signal 状态并在导入后重置 `needs_auth`；企业离职交接（`FP-080`）永不携带个人 Signal 连接与前任 `accountKey`；全部 Bot 工具严格落在 Tier 3（`untrusted_output: true`）并保持同 Epoch 前缀缓存零漂移。

### 1.2 覆盖需求

- `requirements.md` 需求 1：桌面端二维码设备关联与账号生命周期
- `requirements.md` 需求 2：消息收集、目录查询、幂等文本发送与小附件读取
- `requirements.md` 需求 3：基于 Spec 010.5 常驻运行时的 Signal 新消息唤醒例程（新增能力）
- `requirements.md` 需求 4：运行时校验、迁移/交接隔离与 Tier 3 工具规范

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core`、`botseat-db`、`botseat-plugins`、`botseat-server`、`botseat-worker`、`botseat-daemon`），遵守单向分层依赖与 `deny.toml` 许可约束，不引入 C/SQLite 原生编译依赖（纯 Rust 原子文件持久化 + `sync_all` + `rename`）。
- 前端：直接复用既有 `apps/desktop/src/features/plugins/DeviceLinkBlock.tsx` 与 `useConnections.ts`（无需新增专用配对前端组件）。
- 数据库：PG17 沿用现有 83 表（零新增表），复用 `plugin_connections`、`routines`、`routine_revisions`、`routine_executions`、`job_queue`。
- 外部运行时：上游未修改发布版 `AsamK/signal-cli v0.14.10`（GPLv3）、Eclipse Temurin JRE `25.0.5+8`（GPLv2 + Classpath Exception）、Linux 可选 `libsignal_jni.so v0.106.1`（AGPLv3）。

---

## 2. 架构与核心设计选型

### 2.1 系统结构

```mermaid
flowchart LR
    UI["Desktop / Web UI\nDeviceLinkBlock + useConnections"]
    SRV["botseat-server (in botseat-daemon)\nconnections.rs / oauth_and_device.rs"]
    WRK["botseat-worker (in botseat-daemon)\nDbPluginToolBridge (Tier 3)\nLongPollSupervisor + PluginEventPoller"]
    PG[("PostgreSQL 17\nplugin_connections / routines / job_queue")]
    SUP["PersistentConnectorSupervisor\n(in-process shared in botseat-daemon)"]
    CON["botseat-connector signal\n并发 stdio JSON-RPC 2.0\nSignalService + SignalStore + SignalInboundEvents"]
    CLI["AsamK/signal-cli v0.14.10\njsonRpc --receive-mode=manual"]
    ST[("/data/plugin-state/signal/<accountKey>/\n0700 私有目录: supervisor.json / store.json\ninbound-events.json / account/ / config/")]

    UI -->|"/connect, /device-link/poll, /account"| SRV
    SRV <--> PG
    WRK <--> PG
    SRV -->|"SupervisedConnectorTransport"| SUP
    WRK -->|"tools/call & signal_poll_events(waitSeconds=20)"| SUP
    SUP -->|"env_clear() + BOTSEAT_RUNTIME_*"| CON
    CON -->|"stdin/stdout JSON-RPC + receive 推送"| CLI
    CON <--> ST
    CLI <--> ST
```

### 2.2 新增能力裁决：Signal 新消息唤醒架构设计

在确定 Signal 新消息唤醒方案前，对比了两种候选方案：

| 维度 | 方案 A：独立本地 Webhook 或定时轮询 `list_messages` | 方案 B：复用 `signal-cli jsonRpc` 原生 `receive` 推送 + 持久出站队列 + `Spec 010.5` `events.longPoll`（采用） |
| --- | --- | --- |
| 延迟与实时性 | 定时轮询存在 30–60 秒延迟；`signal-cli` 无原生 HMAC Webhook | `signal-cli jsonRpc` 经 `subscribeReceive` 实时在 stdout 推送 `method = "receive"`，毫秒级唤醒 `signal_poll_events` |
| 攻击面与复杂度 | 需额外监听本地端口或引入轮询状态机 | 零监听端口、零额外进程，与 `SignalStore::capture` 同源消费同一条已认证信封流 |
| 与 `Spec 010.5` 一致性 | 需另建调度逻辑 | 100% 复用 `LongPollSupervisor`、`PluginEventPoller`、DB 租约、`event_cursor`、`(routine_id, namespaced_event_id)` 去重与 `RoutineRevision.created_at` 水印 |
| 崩溃与重投可靠性 | 内存队列崩溃丢消息 | 写入 `0600` 原子持久化 `<state_dir>/inbound-events.json`（单调 `lastSeq`，确认游标后才清理），重启后至少一次投递 + DB 去重幂等 |

**最终选型（方案 B）的精确事件语义与过滤规则：**

1. **事件来源与入队条件（严格防误唤醒）**：
   - 仅当 `SignalStore::capture(params)` 收到一条**新到达的他人普通消息**时才向 `SignalInboundEvents` 写入事件：
     - 信封归属必须匹配当前绑定账号（`account.aci` 或 `account.number`）；
     - **排除**本人发出的同步消息（`envelope.syncMessage.sentMessage`）以及本人发出的 Note-to-Self 普通消息（`sender == account.aci`，含 `notifySelf: true`）：均仍写入 `SignalStore` 供 `list_messages` 查阅，但**绝不**产生 `message.received` 唤醒事件以防止自循环；
     - **顺序与可重放性**：所有 `receive` 信封经单一 FIFO 有序通道串行处理；先基于候选副本 `stage_capture` 并先写入 `SignalInboundEvents`（持久化先于内存变更），再将 `store.json` 经 `spawn_blocking` 原子提交；若出站队列写入失败，记录脱敏告警且不提交 `store.json`，保证重放可完整恢复；`close()` 时先排空待处理入站队列再关闭；
     - **损坏备份与过期游标自愈**：若 `inbound-events.json` 损坏则自动备份为 `inbound-events.json.corrupt-<ts>` 后开启新纪元；若 PG 持有高于本地 `last_seq` 的旧游标（`after_seq > last_seq`），绝不删除新入队条目，直接从 `0` 投递并返回新游标（依赖 PG 去重键保证幂等）。
     - **排除**编辑消息（`editMessage`）、撤回/管理员删除（`remoteDelete` / `adminDelete` / `deleteForMe`）、回执/输入状态/表情反应/动态/头像/贴纸、配置变更事件（`isExpirationUpdate` / `isEndSession` / `isProfileKeyUpdate`）；
     - **排除**阅后即焚（`expiresInSeconds > 0`）与单次查看（`viewOnce == true`）消息；
     - 必须包含非空正文或至少一个有效附件（无正文但有附件时合成 `[attachment]` 或 `[attachment: <filename>]` 预览文本，统一截断至 2,000 字符）；
     - 若相同 `(chat, sender, timestamp)` 对应的消息 ID 已在 `SignalStore` 中出现过（重复信封），不重复入队。
2. **规范化事件结构（与 `list_messages` / `list_contacts` / `list_groups` 字段对齐）**：
   - `id`：`SHA-256(JSON.stringify([chat, sender, timestamp]))`（64 位小写 hex，与 `SignalStore` 消息 ID 完全一致）
   - `kind`：`"message.received"`
   - `resourceId`：规范化 `chat`——私聊为 `"contact:<canonical_sender>"`，群聊为 `"group:<groupId>"`
   - `actor`：规范化发送者标识 `<canonical_sender>`（优先 ACI UUID，缺失时回退 E.164 号码；本人号码规范化为自身 ACI）
   - `actorAliases`：当信封同时携带 ACI 与 E.164 手机号时附加另一侧已验证标识，使 `actors` 同时支持按 ACI 或按手机号精确匹配
   - `messageId`：同 `id`
   - `text`：截断至 2,000 字符的正文或附件占位文本
   - `occurredAt`：由消息毫秒时间戳转换的 RFC3339 UTC 时间
   - `receivedAt`：本地收到信封时的 RFC3339 UTC 时间（供 Worker 执行 `receivedAt < RoutineRevision.created_at` 旧积压过滤）
3. **触发器范围与匹配语义（`botseat-core/src/plugin_triggers.rs`）**：
   - 触发器类型：`type = "plugin"`, `plugin = "signal"`, `events = ["message.received"]`, `accountKey = "<24位hex>"`（来自 Bot 可见工具 `connection_status.subscriptionAccountKey`）。
   - 三种合法范围（与 WhatsApp 保持一致的最小惊奇原则）：
     - **按群组或私聊会话**：设置 `resourceIds`（每项须为合法 Signal 会话 ID：`group:<id>` 或 `contact:<id>`）；
     - **按联系人发送者**：设置 `actors`（每项可为 ACI、E.164 手机号或 `contact:<id>`，匹配时统一去除可选 `contact:` 前缀后与 `ev.actor` 精确比对）；当同时设置 `resourceIds` 与 `actors` 时采用 **`AND`** 语义（例如“只监听某联系人在某群里的消息”）；多规则并集使用 `{ "type": "group", "listeners": [...] }`；
     - **全账号收件消息**：设置 `allMessages: true` 且 `resourceIds` 与 `actors` 必须均为空。
   - **严格隔离**：`ev.plugin_key == "signal"` 时，触发器必须显式声明 `plugin == "signal"` 且 `accountKey` 精确相等；`PluginEventPoller` 在 `ownerUserId` 缺失时默认 fail-closed，绝不跨用户或跨账号唤醒。
4. **长轮询、游标与去重闭环**：
   - 清单声明 `events: { source: "plugin", pollTool: "signal_poll_events", longPoll: true }`；
   - `LongPollSupervisor` 为每个 `Ready` 的 Signal 连接维持独立可取消协程，阻塞调用 `signal_poll_events({ cursor, waitSeconds: 20 })`（`PersistentConnectorSupervisor` 与 `botseat-connector signal` 均支持并发 JSON-RPC 多路复用，20 秒等待绝不阻塞其他工具）；
   - `signal_poll_events` 收到整数 `cursor` 时先确认并删除出站队列中 `seq <= cursor` 的已消费条目；有新条目立即返回（最多 50 条）与新 `cursor`，无新条目则阻塞等待 `tokio::sync::Notify` 或 `waitSeconds` 到期；
   - `PluginEventPoller` 仅在批次内所有匹配例程事务入队完成后才将新 `cursor` 写入 `plugin_connections.config.event_cursor`；若中途失败或崩溃重投，`routine_executions(dedupe_key)` 与 `job_queue(dedupe_key)` 确保同一 `(routine_id, plugin:signal:<connectionId>:<event_id>)` 绝不重复执行。

### 2.3 运行时资产与许可治理

1. **按需下载与 SHA-256 锁定**：
   - 在内置 `signal` 清单的 `runtime_assets` 中固定锁定：
     - `SIGNAL_CLI`：`AsamK/signal-cli v0.14.10`（`signal-cli-0.14.10.tar.gz`，126,454,438 bytes，SHA-256 `706a57d9faae7525cf732936efdabf210146e3c83f9e8ae7e4e62f5946121c33`，支持 `linux-x64` / `linux-arm64` / `darwin-arm64`）
     - `JAVA`：Eclipse Temurin JRE `25.0.5+8`（按 `linux-x64` / `linux-arm64` / `darwin-arm64` 各自锁定精确 URL、字节数与 SHA-256）
     - `LIBSIGNAL`（`optional: true`）：`exquo/signal-libs-build` `libsignal_jni.so v0.106.1`（`linux-x64` / `linux-arm64` 各自锁定精确 URL、字节数与 SHA-256；macOS 直接使用 `signal-cli` JAR 内置 `libsignal_jni.dylib`）
   - 复用 `Spec 010.6` 的 `ManagedRuntimeCache` 在 `<BOTSEAT_PLUGIN_STATE_DIR>/_runtime/managed/` 下载、校验、防路径穿越解压并缓存，启动子进程时注入 `BOTSEAT_RUNTIME_SIGNAL_CLI`、`BOTSEAT_RUNTIME_JAVA`、`BOTSEAT_RUNTIME_LIBSIGNAL`；
   - 同时支持 `SIGNAL_CLI_PATH`（绝对路径）覆盖，供单元测试、临时 PG17 集成测试或自定义环境使用；若通过 `restore_persisted()` 独立拉起而未预注入环境变量，连接器自动调用 `ManagedRuntimeCache` 解析缓存资产。
   - **运行平台与默认 `alpine:3.21` 容器边界（显式快速失败）**：
     - 上游 `OpenJDK25U-jre_*_linux_hotspot` 与 `exquo/signal-libs-build` `libsignal_jni.so` 均为 glibc 动态链接产物，**不能在默认的 `alpine:3.21`（musl）`botseat-worker` 容器中开箱运行**；
     - 在 Server `resolve_plugin_runtime_env`、Worker `resolve_worker_plugin_runtime_env` 及连接器 `resolve_signal_launch_spec` 均在下载 ~198 MB 资产**之前**调用 `ensure_signal_host_compatible` 检测系统 glibc 动态链接器（`/lib64/ld-linux-x86-64.so.2` 等）；若为无 glibc 的 musl 容器且未设置自定义 `SIGNAL_CLI_PATH`，立即返回结构化错误码 `signal_glibc_required` 并向前端/状态透出清晰指引（提示运行在 glibc Linux、macOS `darwin-arm64` 或配置兼容 `SIGNAL_CLI_PATH`）；
     - 目前实机下载与启动已在 `darwin-arm64` 完成验证；glibc Linux（`linux-x64` / `linux-arm64`）尚未在真实 Linux 宿主机实测。
   - **缓存性能与回收**：`ManagedRuntimeCache` 增加进程内 `(len, mtime)` 校验记忆（避免每次轮询/调用重复哈希 ~10–30 MB 二进制）及单飞下载锁（合并并发冷下载）；卸载插件时清理不再被其他已安装插件引用的 `_runtime/managed/<hash>` 缓存目录。
2. **许可证与第三方声明**：
   - 在 `crates/botseat-plugins/plugins/signal/` 随包附带 `NOTICE.md`、`THIRD-PARTY-NOTICES.md`、`release.json`、`skills/signal/SKILL.md` 及 `locales/{en,zh-CN}.json`，并同步打入 `docker/worker.Dockerfile` 的 `/usr/share/botseat/licenses/signal/`。

### 2.4 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/plugin_triggers.rs` | 扩展 Signal 触发器校验、匹配（`resourceIds`/`actors`/`allMessages`/`accountKey`）与企业离职交接脱敏 | `trigger_config`、`PluginEventMatchInput` | 校验结果、匹配布尔值、脱敏触发器 |
| `crates/botseat-plugins/src/connectors/signal/` | 纯 Rust Signal 连接器：`release.rs`、`rpc.rs`、`store.rs`、`directory.rs`、`inbound_events.rs`、`service.rs`、`tools.rs`、`server.rs` | stdio JSON-RPC、环境变量、`signal-cli` 推送流 | JSON-RPC 响应、PNG QR、`signal_poll_events` 批次 |
| `crates/botseat-plugins/src/connectors/{catalog,locales}.rs` | 注册内置 `signal` 插件清单、运行时资产、本地化文案、技能与第三方声明 | 静态配置与资源 | `PluginManifest` 与包文件集 |
| `crates/botseat-plugins/src/{supervisor,mcp_client,permission_gate}.rs` | 为 `signal` 开放企业白名单常驻连接器（仍受 `FP-082` 约束）、150 秒冷启动初始化超时与默认发送行为（保留 `HostOnlyToolSet`、`research_readonly` 及用户显式 `Ask`/`Block` 覆盖） | 连接配置与调用请求 | 受监督连接与权限决策 |
| `crates/botseat-server/src/plugins/{mod,oauth_and_device,connections,lifecycle}.rs` | 驱动 Signal 设备关联（`start_link` 返回 QR 后立即触发异步 `finish_link`，供桌面端 2 秒 `poll` 自动收敛至 `ready`）、连接失败状态持久化、断连/删号失败兜底停止与状态清理、`SIGNAL_CLI_PATH` 逃生通道透传，以及卸载时安全回收未被引用的 `_runtime/managed` 缓存 | HTTP API 请求 | `deviceLink` 状态、连接状态与本地缓存回收 |
| `crates/botseat-worker/src/plugins/event_poller.rs` | 支持 `signal` 整数游标、缺失 `ownerUserId` 静默拒绝与 `RoutineRevision.created_at` 积压水印过滤 | `signal_poll_events` 批次 | `plugin_event_routine` 作业与游标提交 |
| `crates/botseat-db/src/archive/mod.rs` & `spec011_handover.rs` | Portable Archive 导入重置 `signal` 为 `needs_auth`；企业交接剥离 `signal` 例程 `accountKey` 并保证零状态迁移 | 归档目录 / 交接请求 | 清理后的导入行 / 脱敏交接包 |
| `crates/botseat-daemon/src/main.rs` & `botseat-connector.rs` | 分发 `connector signal` 子命令至 `run_signal_stdio_server` | CLI 参数 | 常驻 stdio MCP 服务 |

### 2.4.1 与 010.8 Slack 的合并注意

本分支（`spec/010.7-signal`）在初版实现及第 1/2 轮复核整改中涉及以下共享文件，合并 `Spec 010.8`（Slack）或其他并行插件分支时请重点关注这些冲突面：

- `crates/botseat-core/src/plugin_triggers.rs`（Signal 触发器校验、`actor_aliases` 匹配、离职交接脱敏）
- `crates/botseat-db/src/archive/mod.rs`（Portable Archive 导入重置 Signal 连接状态与游标）
- `crates/botseat-plugins/src/connectors/{mod,catalog,locales}.rs`（内置插件目录与本地化注册）
- `crates/botseat-plugins/src/bin/botseat-connector.rs` 与 `crates/botseat-daemon/src/main.rs`（`connector signal` 子命令分发）
- `crates/botseat-plugins/src/{mcp_client,permission_gate}.rs`（企业常驻白名单、150 秒冷启动超时与默认发送权限）
- `crates/botseat-plugins/src/supervisor.rs`（`remove_state` 断开态临时拉起远端注销与 15 秒一致超时）
- `crates/botseat-server/src/plugins/mod.rs`（`resolve_plugin_runtime_env` / `resolve_plugin_runtime_env_for_connection`）
- `crates/botseat-server/src/plugins/connections.rs`（`connect_connection` 失败写库、`disconnect_connection` 与 `delete_connection_account` 失败兜底停进程/清状态）
- `crates/botseat-server/src/plugins/lifecycle.rs`（`cleanup_persistent_plugin_on_uninstall` 卸载回收 `_runtime/managed`）
- `crates/botseat-worker/src/plugins/event_poller.rs`（`actor_aliases` 透传与 Signal 整数游标）
- `crates/botseat-worker/src/plugins/runtime_bridge.rs`（`resolve_worker_plugin_runtime_env` 与 `DbPluginToolBridge` `FP-082` 命名空间过滤）

### 2.5 关键流程

#### 2.5.1 桌面端二维码设备关联（复用 `DeviceLinkBlock`）

1. 用户在桌面端安装 `signal` 插件并点击“连接”或“开始配对”。
2. `botseat-server` 经 `SupervisedConnectorTransport` 拉起 `botseat-connector signal`（同时由 `ManagedRuntimeCache` 按需确保 `SIGNAL_CLI` / `JAVA` / `LIBSIGNAL` 已下载并 SHA-256 校验）。
3. `botseat-server` 调用 `start_link`：`SignalService` 向 `signal-cli` 发送 `startLink`，校验返回 `sgnl://linkdevice?...` URI，在本地通过 `pairing_png_data_url` 渲染 PNG Data URL（≤70 KB），返回 `{ sessionId, expiresAt, sessionExpiresAt, challengeGeneration: 1, qrCodeDataUrl }`。
4. `botseat-server` 随即调用 `finish_link({ sessionId })`：`SignalService::begin_finish_link` 启动后台 90 秒异步任务调用 `signal-cli` `finishLink({ deviceLinkUri, deviceName: "BotSeat Signal" })` 并立即返回 `{ pending: true }`。
5. 桌面端 `DeviceLinkBlock` 展示二维码，`useConnections.ts` 每 2 秒调用 `device-link/poll { action: "poll", sessionId }`；`signal_status` 在等待期间返回 `{ linked: false, linking: true, sessionId, challenge: { generation: 1, qrCodeDataUrl, expiresAt } }`，保持二维码展示。
6. 手机扫描并批准后，`finishLink` 返回，`SignalService::load_account` 绑定账号 ACI 并执行 `subscribeReceive`；下一次轮询得到 `linked: true`，`botseat-server` 刷新 Bot 可见工具快照、将连接置为 `Ready` 并广播 `PLUGIN_CONNECTION_READY`。

#### 2.5.2 幂等文本发送（绝不自动重试不确定结果）

1. Bot 通过 Tier 3 `CallTool("signal", "send_message", { requestId, recipient | groupId | noteToSelf, message })` 发起发送。
2. `SignalService::send` 校验参数并计算 `fingerprint = SHA-256(canonical_payload)`。
3. 查询 `SignalStore::previous_send(requestId, fingerprint)`：
   - 若已存在且指纹一致 -> 直接返回 `{ existing: true, state, result }`（`state` 为 `"sent"` 或 `"unknown"`），绝不再次发送；
   - 若已存在但指纹不同 -> 拒绝并返回冲突错误。
4. 若不存在，在发送 RPC **之前**调用 `SignalStore::begin_send` 将 `(requestId, fingerprint, state="unknown", result=null)` 原子写入并 `fsync` 落盘。
5. 向 `signal-cli` 发起单次 `send` RPC（超时 30 秒，绝不重试）：
   - 成功返回 -> `SignalStore::finish_send` 原子更新为 `state="sent", result=<rpc_result>` 并返回 `{ existing: false, state: "sent", result }`；
   - 超时或子进程断连 -> 返回包含“发送结果不确定，请使用同一 requestId 检查”的明确错误，`store.json` 保留 `state="unknown"`；后续检查同一 `requestId` 明确得到 `{ existing: true, state: "unknown", result: null }`。

---

## 3. 组件和接口

### 3.1 工具契约清单（Tier 3 + Host-Only 严格分离）

- **Bot 可见工具（6 个，全部归入 Tier 3 `signal` 命名空间，标记 `untrusted_output: true`）**：
  1. `connection_status`（`readOnlyHint: true`）：查询当前 Signal 账号连接态、是否已关联、运行版本、`accountKey` / `subscriptionAccountKey`、`incomingMessageEvents: true` 及已关联账号信息（`aci` / `number`），供 Bot 诊断状态及配置唤醒例程。
  2. `list_contacts`（`readOnlyHint: true`）：分页列出已知联系人，参数 `{ offset?, limit?, recipients? }`，返回 `{ contacts, offset, nextOffset, total }`。
  3. `list_groups`（`readOnlyHint: true`）：分页列出已知群组，参数 `{ offset?, limit?, groupIds? }`，返回 `{ groups, offset, nextOffset, total }`。
  4. `list_messages`（`readOnlyHint: true`）：按到达倒序读取本地收集的普通消息，参数 `{ chat?, query?, before?, limit? }`，返回 `{ messages, nextCursor, historyScope }`。
  5. `send_message`（`readOnlyHint: false`, `idempotentHint: false`）：幂等发送文本消息，参数 `{ requestId, recipient?, groupId?, noteToSelf?, message }`，返回 `{ existing, state, result }`。
  6. `read_attachment`（`readOnlyHint: true`）：读取已收集普通消息中的小体积附件，参数 `{ messageId, attachmentId }`，编码后总响应严格 ≤75,000 字符。
- **宿主专属工具（6 个，`_meta: { "hostOnly": true, "botseat/hostOnly": true }`，由 `HostOnlyToolSet` 严格隔离，Bot 绝对不可见/不可调用）**：
  1. `signal_status`（`deviceLink.statusTool`）
  2. `start_link`（`deviceLink.startTool`）
  3. `finish_link`（`deviceLink.finishTool`）
  4. `cancel_link`（`deviceLink.cancelTool`）
  5. `remove_account`（`deviceLink.removeTool`）
  6. `signal_poll_events`（`events.pollTool`）

### 3.2 数据结构

#### 3.2.1 本地持久存储 `<state_dir>/store.json`（权限 `0600`）

| 字段 | 类型 | 说明 | 约束 |
| --- | --- | --- | --- |
| `version` | `u32` | 存储格式版本（`1`） | 固定 `1` |
| `identity` | `Option<SignalIdentity>` | 绑定账号 `{ aci, number }` | 单一 ACI 绑定，禁止跨账号混用 |
| `nextSequence` | `u64` | 单调递增消息到达序号 | 永不回退 |
| `messages` | `Vec<StoredMessage>` | 已收集消息与墓碑 | `deleted=true` 时清空 `body`/`attachments` |
| `revisions` | `BTreeMap<String, i64>` | `(chat, sender, ts) -> original_ts` 编辑修订映射 | 合并多次编辑至首条消息 |
| `observations` | `BTreeSet<String>` | 本地已观察到达消息锚点 | 对话删除仅按已观察锚点截断 |
| `attachmentRedactions` | `BTreeSet<String>` | 已撤回附件的消息键集合 | 阻止被删附件回流 |
| `sends` | `BTreeMap<String, SendLedgerEntry>` | `requestId -> { fingerprint, state, result }` | 写前落盘 `unknown`，防重复发信 |

#### 3.2.2 持久事件出站队列 `<state_dir>/inbound-events.json`（权限 `0600`）

| 字段 | 类型 | 说明 | 约束 |
| --- | --- | --- | --- |
| `lastSeq` | `u64` | 单调递增事件序号 | 跨重启永不归零 |
| `entries[].seq` | `u64` | 事件游标 | 严格递增 |
| `entries[].eventId` | `String` | `SHA-256([chat, sender, timestamp])` | 队列内去重 |
| `entries[].receivedMs` | `i64` | 接收毫秒时间戳 | 保留 24h，队列上限 5,000 |
| `entries[].body` | `IncomingSignalEvent` | `{ id, kind, resourceId, actor, messageId, text, occurredAt, receivedAt }` | `text` ≤ 2,000 字符 |

#### 3.2.3 Signal 例程触发器（`routines.trigger_config`）

```json
{
  "type": "plugin",
  "plugin": "signal",
  "accountKey": "<24位小写hex>",
  "events": ["message.received"],
  "resourceIds": ["group:abc123=="],
  "actors": ["11111111-2222-3333-4444-555555555555"],
  "allMessages": false
}
```

---

## 4. 数据与状态模型

### 4.1 私有状态与迁移/交接隔离

- 运行态私有目录：`<BOTSEAT_PLUGIN_STATE_DIR>/signal/<accountKey>/`（Docker 中 `/data/plugin-state/signal/<accountKey>/`，权限 `0700`，平级独立于 `/data/assets`）：
  - `supervisor.json`（无密钥，控制开机自恢复）
  - `store.json`（`0600`，账号绑定、消息与幂等发送账本）
  - `inbound-events.json`（`0600`，新消息唤醒队列）
  - `account/`（`0700`，`signal-cli --data-dir` 账号密钥与棘轮状态）
  - `config/`（`0700`，`XDG_CONFIG_HOME`）
- **Portable Archive（`FP-006`）**：仅导出数据库元数据与 `/data/assets`，永不打包 `/data/plugin-state/signal/**`；导入 `plugin_connections` 时凡 `plugin_key == "signal"` 或 `config.persistentState == true` 均重置 `status = 'needs_auth'`、清空 `device_link_state` / `poll_lease_*` 并剥离 `config.event_cursor`。
- **企业离职交接（`FP-080`）**：`Spec011HandoverRepo::export_bot_bundle` 绝不导出 `plugin_connections` 或私有状态目录；暂停例程中凡 `plugin == "signal"` 的触发器一律剥离 `accountKey` 并标记 `requiresRebind: true`。

### 4.2 连接状态流转

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `disconnected` | 已创建/已断开（保留本地状态） | 新建、断开或取消关联 | 发起关联/重连、删除账号 |
| `needs_auth` | 正在扫码关联或导入后待重绑 | `start_link`、Portable Archive 导入、设备被吊销 | 手机批准且 `subscribeReceive` 成功 -> `ready`；超时/取消 -> `disconnected` |
| `ready` | 已关联并持续接收消息与长轮询唤醒 | `signal_status` 返回 `linked: true` | 断开、远端吊销、删除账号 |
| `error` | 运行时缺失/异常或设备吊销报错 | `signal-cli` 启动失败、关联异常 | 修复后重连或重新关联 |

---

## 5. 错误处理

- **不确定发信保护**：`send_message` 超时或 `signal-cli` 崩溃时，返回固定脱敏错误，保留 `state = "unknown"`，绝不自动重试。
- **75,000 字符响应上限**：任何工具序列化 JSON 超过 75,000 字符时返回明确报错（目录分页默认单页 ≤70,000 字符留足余量）。
- **敏感信息零泄漏**：`PersistentConnectorSupervisor` 使用 `env_clear()` 隔离宿主密钥；`SignalRpc` 丢弃 `signal-cli` stderr 且错误消息仅包含 RPC 错误码，不回显消息正文、`sgnl://` URI 或本地密钥。
- **运行时完整性失败**：`ManagedRuntimeCache` SHA-256 或大小不匹配时拒绝启动并清理暂存目录。

---

## 6. 正确性属性

### 6.1 属性 1：发送幂等性与不确定结果零重试

*对于任何* 给定 `requestId`，`begin_send` 在 RPC 写入前即落盘 `unknown`；同一 `(requestId, payload)` 重复调用绝不触发第二次 `signal-cli send`；载荷变化必报错；超时/断连后账本恒保留 `unknown`。

**验证需求：** 需求 2.3

### 6.2 属性 2：普通消息收集与隐私排除

*对于任何* 阅后即焚（`expiresInSeconds > 0`）或单次查看（`viewOnce`）信封，本地存储绝不保存其正文或附件，并对已有同 ID 消息执行墓碑清除；本人同步发出的消息绝不产生 `message.received` 唤醒事件。

**验证需求：** 需求 2.1、需求 3.1

### 6.3 属性 3：唤醒隔离、时间水印与幂等去重

*对于任何* Signal 唤醒事件，仅唤醒同一 `ownerUserId` 且 `accountKey` 精确匹配的启用例程；到达时间早于 `RoutineRevision.created_at` 的事件永不触发；游标未提交重投时 `(routine_id, namespaced_event_id)` 保证至多唤醒一次。

**验证需求：** 需求 3.2、3.3、3.4、3.5

### 6.4 属性 4：宿主工具零泄露与 Tier 3 前缀恒定

*对于任何* Bot 工具发现或调用，`HostOnlyToolSet ∩ BotVisibleTools == ∅`；6 个 Bot 可见工具全部位于 Tier 3 `signal` 命名空间且 `untrusted_output == true`，同 Compaction Epoch 顶层 `tools` 字节级恒定。

**验证需求：** 需求 4.4

### 6.5 属性 5：迁移与离职交接零状态外泄

*对于任何* Portable Archive 导入，Signal 连接重置为 `needs_auth` 且不含旧游标/配对态；*对于任何* 企业离职交接导出包，绝不含个人 Signal 连接、状态文件或前任 `accountKey`。

**验证需求：** 需求 4.2、4.3

---

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：Signal 触发器校验（`resourceIds` 群组/私聊、`actors` 联系人、`resourceIds + actors` AND、`allMessages`、非法组合拒绝、跨账号/跨插件隔离、企业交接脱敏）。
- `botseat-plugins`：
  - `SignalStore`：普通消息收集、编辑修订链合并、撤回/管理员删除墓碑、阅后即焚/单次查看排除、分页与区分大小写子串查询、单账号 ACI 绑定拒绝跨账号混用、幂等 `send` 账本（`unknown` 写前落盘、同载荷复用、异载荷冲突、崩溃/重启持久化）。
  - `directoryPage`：排序稳定性、边界校验、70,000 字符自适应分页与单条超限报错。
  - `SignalInboundEvents`：他人新消息入队、本人同步消息/编辑/删除/阅后即焚过滤、持久落盘与重启恢复、整数游标确认清理、5,000 上限、长轮询即时唤醒。
  - `SignalService` & `SignalRpc`（使用本地 mock 可执行脚本）：`start_link` PNG QR 生成、`finish_link` 异步完成与状态收敛、`cancel_link`、`list_contacts`、`list_groups`、`list_messages`、`send_message` 幂等与超时不重试、`read_attachment` 校验与 75,000 字符上限、`remove_account`、`signal_poll_events` 并发不阻塞、`HostOnlyToolSet` 隔离。

### 7.2 集成测试（PG17 临时容器，经 `bash scripts/test-db.sh`）

- `botseat-server`：Signal 安装 -> QR 设备关联（`start` 自动触发 `finish` -> `poll` 展示二维码 -> 批准后转 `ready`）-> Bot 调用 `list_contacts`/`list_groups`/`list_messages`/`send_message`/`read_attachment` -> 宿主工具拦截（403/404）-> 断开保留状态 -> 移除账号彻底删除状态目录 -> `FP-082` 企业策略禁用拦截。
- `botseat-worker`：`LongPollSupervisor` + `PluginEventPoller` 对接进程内 `PersistentConnectorSupervisor`，验证按联系人、按群组、按 `AND`、按全账号（`allMessages`）唤醒例程、跨账号/跨用户隔离、订阅时间水印过滤、游标提交与崩溃重投幂等去重、Tier 3 `DbPluginToolBridge`（`untrusted_output: true`）、Portable Archive 导入重置 `needs_auth`、企业离职交接剥离 `accountKey`、以及 `spec004_2` 前缀稳定性与路由 Parity 回归。

### 7.3 真实运行时验证与真机验收边界

- 在本机（`darwin-arm64`）通过 `ManagedRuntimeCache` 下载并 SHA-256 校验真实上游 `signal-cli v0.14.10` + Eclipse Temurin JRE `25.0.5+8`，拉起真实 `botseat-connector signal` + `signal-cli jsonRpc`，实测 `signal_status`（验证真实 `runtimeVersion == "0.14.10"`）与 `start_link`（验证真实 `sgnl://linkdevice?...` 渲染为本地 PNG QR）与 `cancel_link`。
- 需要真实手机 Signal 账号扫码审批、真机收发消息、真机新消息唤醒与真机下载附件的验收项，若当前环境无真实测试手机 Signal 账号，在验收记录中如实标记为 `BLOCKED`，清晰说明未验证范围。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2.5.1、§4.2 | `SignalService` 单测 + `botseat-server` PG17 集成测试 + 真实 `signal-cli` `start_link` 实测（真机扫码标 `BLOCKED`） |
| 需求 2 | §2.5.2、§3.1、§3.2.1 | `SignalStore`/`directory`/`SignalService` 单测 + `botseat-server` PG17 集成测试 |
| 需求 3 | §2.2、§3.2.2、§3.2.3、§6.3 | `plugin_triggers` 单测 + `SignalInboundEvents` 单测 + `botseat-worker` PG17 长轮询唤醒集成测试 |
| 需求 4 | §2.3、§4.1、§6.4、§6.5 | `ManagedRuntimeCache` 真实校验 + Archive/Handover PG17 测试 + `spec004_2` Parity 与前缀回归 |

---

## 8. 风险与待确认项

### 8.1 风险

- 本机环境未配置可用于实机测试的真实手机 Signal 账号，涉及真机扫码授权、真实 Signal 网络投递与真机新消息推送的端到端项将标记 `BLOCKED`，待提供真实测试账号后补测。
- 上游未修改版 `signal-cli v0.14.10` 原生支持 `remoteDelete` 与 `adminDelete`，但不主动投射 `syncMessage.deleteForMe`；已在需求与设计文档中明确记录。
- 默认 `alpine:3.21`（musl）`botseat-worker` 容器不含 glibc 动态链接器，因此 Signal 的固定 Temurin JRE + `libsignal_jni.so` 不会在默认 Alpine 容器中开箱运行；系统已在下载前检测并返回 `signal_glibc_required` 明确指引，实际运行需 macOS `darwin-arm64`（已验证）、glibc Linux 宿主机或自定义兼容 `SIGNAL_CLI_PATH`。

### 8.2 待确认项

- 独立复核完成后，由维护者合并 `docs/20261225-Signal功能对账矩阵变更建议.md` 中的建议行至 `feature-parity-matrix.md`。
