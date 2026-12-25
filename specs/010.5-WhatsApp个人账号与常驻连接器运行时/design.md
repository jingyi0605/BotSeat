# 设计文档 - WhatsApp 个人账号与常驻连接器运行时

状态：Approved

## 1. 概述

### 1.1 目标

1. 在 `botseat-plugins` 中构建通用的常驻 `stdio` 连接器运行时（`PersistentConnectorSupervisor` + `SupervisedConnectorTransport`），由 `botseat-daemon`（合并 `botseat-server` + `botseat-worker`）共享单实例托管，实现单连接唯一长运行进程监管、崩溃退避重启、并发 JSON-RPC 2.0 多路复用及 `0700` 账号私有状态目录管理，**零 `botseat-computer`（云电脑）依赖**。
2. 明确并固化两大架构裁决：运行位置选择 **`botseat-worker` 容器（保持轻量 `alpine:3.21`，零预置体积，安装 WhatsApp 插件时按需下载双层 SHA-256 校验的 `wacli v0.26.0` + 3.5 MB Debian `libc6` 加载器）**，确保无需部署云电脑也不增加未使用该插件用户的镜像体积；`Portable Archive` 不嵌入活体会话密钥（`/data/plugin-state` 独立于 `/data/assets`）并在导入后重置配对状态；企业离职交接（`FP-080`）严格隔离并永不迁移个人账号状态。
3. 在 `botseat-plugins` 中以纯 Rust 实现 `botseat-connector whatsapp`，零 Bun 依赖封装 `openclaw/wacli v0.26.0`（双架构 SHA-256 校验与完整许可声明），完整还原原版 18 个 Bot 工具、`read_result` 分页、6 个宿主工具、本地 PNG 二维码生成、HMAC loopback Webhook 与持久事件队列。
4. 打通 `botseat-server`（连接/配对/调用/断开/删除账号）与 `botseat-worker`（Tier 3 插件工具桥接与 `events.longPoll` 独立长轮询事件派发），支持按联系人、按聊天/群组及单账号全量新消息唤醒例程。

### 1.2 覆盖需求

- `requirements.md` 需求 1：常驻连接器运行时与状态生命周期
- `requirements.md` 需求 2：运行位置、Portable Archive 与企业离职交接边界
- `requirements.md` 需求 3：长轮询事件投递、去重与新消息唤醒例程
- `requirements.md` 需求 4：WhatsApp 连接器功能对等与桌面端二维码配对

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core`、`botseat-db`、`botseat-plugins`、`botseat-server`、`botseat-worker`、`botseat-daemon`），严格维持单向分层依赖。
- 前端：复用 `apps/desktop/src/features/plugins/DeviceLinkBlock.tsx`、`SetupForm.tsx`、`ConnectionPanel.tsx` 与 `useConnections.ts`（新增布尔开关控件、配对同步中状态指引与悬浮连接测试 Toast）。
- 数据存储：PG17 沿用现有 83 表（零新增表），`plugin_connections` 复用 `config`（`event_cursor`、`runtime_generation`、`values`、`tool_snapshot`）、`device_link_state`、`poll_lease_owner`、`poll_lease_expires_at`；账号私有状态落盘于 `worker` 持久卷 `/data/plugin-state`（与 `/data/assets` 平级分离，避免被 Portable Archive 误打包）。
- 外部依赖：上游 `openclaw/wacli v0.26.0`（commit `535a8b969cc83c3aad57f66be77e8fd4a7fcaaa3`），支持 `linux-x64` 与 `linux-arm64`。

---

## 2. 架构与核心裁决

### 2.1 架构裁决一：常驻连接器运行时部署在 `botseat-worker` 容器（保持 `alpine:3.21` + 插件安装期按需拉取依赖）

经对比“托管在 `computer` 容器”、“切换 `worker` 为 `debian:bookworm-slim`（+230–330 MB）”与“保持 `worker` 轻量 `alpine:3.21` 并在安装 WhatsApp 插件时按需拉取依赖”三种方案后，**明确裁决采用 `botseat-worker` 轻量 `alpine:3.21` + 安装期按需拉取运行时方案**，理由如下：

| 维度 | `computer` 容器（弃用） | `worker` / `debian` 预置（弃用） | `worker` / `alpine:3.21` + 按需安装（采用） |
| --- | --- | --- | --- |
| 是否强制依赖云电脑 | 强依赖 `botseat-computer` | 零云电脑依赖 | **零云电脑依赖**，单容器 `worker` 即可运行 |
| 对未使用插件用户的镜像体积影响 | +45 MB (`computer`) | +230–330 MB (`worker`) | **≈ 0 MB**（`worker` 维持 `alpine:3.21`，不预置 `wacli` 且复用 `botseat-daemon connector` 子命令，零重复二进制） |
| `wacli v0.26.0` glibc 兼容 | 原生 glibc | 原生 glibc | 仅在用户点击安装 WhatsApp 插件时，按需下载并 SHA-256 校验 `wacli v0.26.0`（28 MB）与最小 Debian Bookworm `libc6` 加载器（~2.3–2.7 MB 下载 / 3.5 MB 解压）至 `/data/plugin-state/_runtime/whatsapp/`，经 `<ld-linux> --library-path <glibc_dir> <wacli>` 原生执行；卸载插件时自动清理回收 |
| 密钥隔离 | 跨容器隔离 | `env_clear()` 进程隔离 | `PersistentConnectorSupervisor` 启动子进程前强制 `env_clear()`，严禁透传 `DATABASE_URL`、`BOTSEAT_AUTH_SECRET`、`BOTSEAT_CONTROL_TOKEN` 或 LLM API Key |
| 跨重启/升级持久化 | 需额外挂载 `computer` 卷 | 复用 `botseat_worker_data:/data` | 直接复用 `botseat_worker_data:/data` 持久卷中的 `/data/plugin-state`（`0700`，独立于 `/data/assets`）与 `/data/plugin-media`；重启容器免重下、免重扫 |

> **其他内置插件的 `computer` 依赖排查结论**：41 个内置插件中，除本次已迁出至 `worker` 的 `whatsapp` 外，仅 `dingtalk-workspace`（因 Bot 需在沙箱 Shell 中运行钉钉 `dws` CLI）强依赖 `botseat-computer`；其余 39 个插件（Email、WeChat、Feishu、DingTalk Bot、SiYuan、Home Assistant、CodexHost、存储、通知、Pipedream/Composio 等）均在 `worker` 内独立运行。

### 2.2 架构裁决二：Portable Archive 与企业离职交接的状态治理

1. **企业离职交接（`FP-080` / `Spec 011`）——个人账号数据绝对不跨交接迁移**：
   - `Spec011HandoverRepo::export_bot_bundle` 严格采用白名单导出（仅包含 Bot 资料、业务指令、已保存技能、当前 epoch 的 `business_approved` 记忆与强制暂停的例程），**绝不导出** `plugin_connections`、`secrets_enc`、`external_messaging_bindings` 或 `worker` 上的 `/data/plugin-state/**`。
   - 对导出到交接包中的已暂停例程，若其 `trigger_config` 指向个人 WhatsApp 账户（`plugin == "whatsapp"`），在导出时强制移除前任 `accountKey`（置空并标记 `requiresRebind: true`），确保前任账号标识不泄漏且接手员工必须重新绑定自己的账号后才能启用。
   - 运行时双重隔离：`DbPluginToolBridge` 与 `PluginEventPoller` 严格校验 `ownerUserId`，接手员工既无法调用前任 WhatsApp 连接，也无法接收前任连接的新消息唤醒。
2. **Portable Archive 导出与导入（`FP-006` / `Spec 002`）**：
   - 导出阶段：`PortableArchive::export_from_v2` 正常导出 83 张 PG17 表与 `asset_root`（`/data/assets`）；由于常驻连接器状态存放在平级的 `/data/plugin-state` 目录（位于 `asset_root` 之外），**绝不会将活体 WhatsApp `session.db`（Signal 棘轮密钥与伴生设备注册态）打包进 Portable Archive**。原因在于：若旧实例与导入后的新实例同时在线，WhatsApp 服务端会立即触发 `stream_replaced` / `logged_out` 并破坏 Signal 密钥状态，且运行期 SQLite WAL 冷拷贝存在损坏风险。
   - 导入阶段：`PortableArchive::import_into` 在导入 `plugin_connections` 表时，凡 `plugin_key == "whatsapp"` 或 `config.persistentState == true` 且带设备配对语义的记录，统一重置 `status = 'needs_auth'`、`device_link_state = NULL`、`poll_lease_owner = NULL`、`poll_lease_expires_at = NULL`，并剥离 `config.event_cursor`；目标实例保留用户的账号名称、只读/上限配置与例程定义，提示用户在新主机重新扫码绑定即可恢复。
   - 同主机重启/升级（非迁移）：依赖 Docker 持久卷 `botseat_worker_data:/data`，不经过 Portable Archive，WhatsApp 会话与历史库原样保留且 `botseat-daemon` 启动时自动恢复同步，无需重新扫码。

### 2.3 系统结构

```mermaid
flowchart LR
    UI["Desktop / Web UI\nDeviceLinkBlock + SetupForm(Switch) + Toast"]
    SRV["botseat-server (in botseat-daemon)\nconnections.rs / oauth_and_device.rs"]
    WRK["botseat-worker (in botseat-daemon)\nDbPluginToolBridge (Tier 3)\nLongPollSupervisor + PluginEventPoller"]
    PG[("PostgreSQL 17\nplugin_connections / routines / job_queue")]
    SUP["PersistentConnectorSupervisor\n(in-process shared in botseat-daemon)"]
    CON["botseat-connector whatsapp\nJSON-RPC 2.0 多路复用\nWhatsAppAccount + InboundOutbox"]
    WAC["openclaw/wacli v0.26.0\nauth / sync --follow / CLI"]
    ST[("/data/plugin-state/whatsapp/<accountKey>/\n0700 私有目录 + supervisor.json")]
    MED[("/data/plugin-media/whatsapp/<accountKey>/\n媒体下载与 ≤100MiB 发送附件")]

    UI -->|"/device-link/poll, /connect, /account"| SRV
    SRV <--> PG
    WRK <--> PG
    SRV -->|"SupervisedConnectorTransport (in-process)"| SUP
    WRK -->|"tools/call & longPoll (waitSeconds=20)"| SUP
    SUP -->|"env_clear() + stdio JSON-RPC 2.0"| CON
    CON -->|"PR_SET_PDEATHSIG + --store"| WAC
    WAC -->|"127.0.0.1 HMAC Webhook"| CON
    CON <--> ST
    WAC <--> ST
    WAC <--> MED
```

### 2.4 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core/src/plugin_triggers.rs` | 共享插件事件触发器校验与匹配（支持 WhatsApp 单账户 `accountKey`、`resourceIds`/`actors` AND 语义、`allMessages`、JID 正则与 `account_key` 计算） | `trigger_config`、规范化事件 | 校验结果、匹配布尔值 |
| `crates/botseat-plugins/src/supervisor.rs` | 可复用 `PersistentConnectorSupervisor` + `SupervisedConnectorTransport`：按 `connectionId` 监管唯一 stdio 长进程、`env_clear()` 密钥隔离、并发 JSON-RPC 2.0 多路复用、崩溃退避重启、开机自恢复、`0700` 私有目录与安全清理 | `PersistentConnectorSpec`、工具调用 | 工具列表、调用结果、状态、清理回执 |
| `crates/botseat-plugins/src/connectors/whatsapp/` | 纯 Rust WhatsApp 连接器：`release.rs`（双架构 SHA-256 锁定）、`qr_png.rs`（本地 PNG QR）、`process.rs`（`wacli` 封装与路径围栏）、`inbound_events.rs`（loopback HMAC Webhook + 持久化出站队列）、`account.rs`（状态机与 `phase: syncing`）、`tools.rs`（18+1+6 工具）、`server.rs`（并发 stdio JSON-RPC 服务） | stdio JSON-RPC 请求、环境变量、`wacli` 事件流 | JSON-RPC 响应、PNG QR、`whatsapp_poll_events` 批次 |
| `crates/botseat-server/src/plugins/{connections,oauth_and_device}.rs` | 连接、扫码配对（start/poll/rotate/finish/cancel 及 `syncing` 阶段）、断开保状态、删账号清状态、工具调用直连共享 `PersistentConnectorSupervisor`；强化 `FP-082` 策略门控 | HTTP API 请求 | 连接状态、实时旋转 QR、工具结果 |
| `crates/botseat-worker/src/plugins/{runtime_bridge,event_poller}.rs` | 扩展 `DbPluginToolBridge` 直连共享 `PersistentConnectorSupervisor` 与 Tier 3 只读裁剪；新增 `LongPollSupervisor` 为 `events.longPoll` 连接维护独立长轮询协程；升级 `PluginEventPoller` 支持整数游标、`structuredContent`、`accountKey` 强制覆写与 `RoutineRevision.created_at` 旧消息过滤 | 就绪连接、例程订阅 | `plugin_event_routine` 作业、游标推进 |
| `crates/botseat-daemon/src/main.rs` & `docker/worker.Dockerfile` | 启动时初始化全局唯一 `PersistentConnectorSupervisor` 并 `restore_persisted()`，停机时 `stop_all()`，提供 `botseat-daemon connector <plugin>` 隔离入口；`worker.Dockerfile` 保持轻量 `alpine:3.21`（零预置 `wacli` 体积，仅保留许可声明与 `/data/plugin-state` 持久目录） | 环境变量与容器镜像 | 零云电脑依赖、零基础镜像膨胀的单容器常驻运行时 |
| `crates/botseat-db/src/archive/mod.rs` & `spec011_handover.rs` | Portable Archive 导入时重置持久配对连接为 `needs_auth`；企业交接导出剥离个人 WhatsApp `accountKey` 并保证零连接/状态泄漏 | 归档目录 / 交接请求 | 清理后的导入行 / 脱敏交接包 |

### 2.5 关键流程

#### 2.5.1 桌面端扫码配对与后台同步启动

1. 用户在桌面端安装 `whatsapp` 插件并点击开始配对（`POST /api/v0/plugin-connections/:id/device-link/poll { action: "start" }`）或点击连接（`POST /connect`）。
2. `botseat-server` 校验所有权与 `FP-082` 企业插件策略，经共享 `SupervisedConnectorTransport` 调用 `botseat-daemon` 内 `PersistentConnectorSupervisor` 执行 `whatsapp_start_link`。
3. `PersistentConnectorSupervisor` 创建 `/data/plugin-state/whatsapp/<accountKey>/`（`0700`），写入无密钥 `supervisor.json`，以 `env_clear()` 拉起常驻进程 `botseat-connector whatsapp` 并执行 MCP `initialize`。
4. `WhatsAppAccount::start_link()` 若发现已登录且同步就绪直接返回就绪；否则启动 `wacli --events auth --idle-exit 3s`，等待首个 `qr_code` 事件并在本地渲染 PNG Data URL（`≤70,000` 字节），返回 `{ sessionId, qrCodeDataUrl, expiresAt, sessionExpiresAt, challengeGeneration }`。
5. 桌面端 `useConnections.ts` 每 2 秒轮询 `device-link/poll { action: "poll", sessionId }`；扫码完成后 `whatsapp_link_status` 返回 `phase: "syncing"`（并在 `auth -> sync` 切换窗口保持 `recovering: true`，杜绝误报过期），前端展示“手机已完成关联，正在同步初始消息…”指引，待 `wacli sync --follow` 打开 `.send.sock` 后自动切换为 `ready` 并触发 `PLUGIN_CONNECTION_READY`。

#### 2.5.2 实时新消息唤醒例程

1. `wacli sync --follow` 启动时附带 `--webhook http://127.0.0.1:<ephemeral>/incoming --webhook-allow-private --webhook-events message --webhook-secret <32B-hex>`。
2. 新消息持久化后，`wacli` 发送签名 Webhook；`WhatsAppInboundEvents` 以常量时间验证 HMAC-SHA256，剔除非收件/历史/自身/编辑/撤回/反应事件，计算 `event_id = SHA-256(JSON.stringify([Chat, ID]))`，原子落盘 `inbound-events.json`（保留 24 小时、上限 5,000 条）并 `notify_waiters()`。
3. Worker 的 `LongPollSupervisor` 正在该连接协程中阻塞调用 `whatsapp_poll_events(cursor, waitSeconds=20)`，瞬间收到批次（最多 50 条）。
4. `PluginEventPoller` 强制覆写 `source = "plugin"`、`plugin = "whatsapp"`、`accountKey = SHA-256(connectionId)[..24]`，生成全局唯一 `namespaced_id = plugin:whatsapp:<connectionId>:<event_id>`；对属主用户的启用事件例程逐条检查 `received_at >= latest_revision.created_at` 及触发条件匹配，事务内写入 `routine_executions`（`ON CONFLICT (dedupe_key) DO NOTHING`）与 `job_queue`（`Automation` 队列）。
5. 批次全部匹配例程派发成功后才推进 `plugin_connections.config.event_cursor`；下次轮询携带新整数 `cursor` 时，连接器删除 `seq <= cursor` 的已确认出站项。

#### 2.5.3 容器重启与账号移除

- **容器重启/镜像升级**：`botseat-daemon` 启动时扫描 `/data/plugin-state/*/*/supervisor.json`（仅 `autoStart == true`），自动拉起 `botseat-connector whatsapp`，`WhatsAppAccount::initialize()` 查 `wacli auth status` 为 `authenticated == true` 后直接启动 `wacli sync --follow`，无需重新扫码。
- **断开连接（Disconnect）**：`botseat-server` 调用 `transport.stop()`，停止进程并将 `supervisor.json` 置 `autoStart = false`，保留 `session.db` 与 `wacli.db`。
- **移除账号（Delete Account）**：`botseat-server` 调用 `transport.remove_state(Some("whatsapp_remove_account"))`，先优雅关闭 `wacli` 与连接器进程，再彻底删除 `/data/plugin-state/whatsapp/<accountKey>/`，随后删除数据库 `plugin_connections` 行。

---

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `botseat-plugins::supervisor::PersistentConnectorSupervisor`：运行在 `botseat-daemon`（`worker` 容器）内的通用常驻 stdio 进程监管与多路复用网关。
- `botseat-plugins::supervisor::SupervisedConnectorTransport`：直连共享 `PersistentConnectorSupervisor` 的进程内 `McpTransport`。
- `botseat-plugins::connectors::whatsapp`：纯 Rust WhatsApp MCP 连接器实现（集成进 `botseat-connector` 二进制）。
- `botseat-core::plugin_triggers`：跨 Server/Worker 共享的事件触发器解析、校验与匹配纯逻辑。
- `botseat-worker::plugins::LongPollSupervisor`：基于连接清单 `events.longPoll` 的独立并发长轮询调度器。

### 3.2 数据结构

#### 3.2.1 `PersistentConnectorSpec`（`PersistentConnectorSupervisor` 启动载荷）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `connectionId` | `String` (UUID) | 是 | 插件连接唯一 ID | 合法 UUID，用于推导 `accountKey` |
| `pluginKey` | `String` | 是 | 插件标识（如 `whatsapp`） | 仅 `[a-z0-9.-]`，无路径穿越 |
| `command` | `String` | 是 | 可执行命令（如 `botseat-connector`） | 非空；白名单/路径解析后执行 |
| `args` | `Vec<String>` | 否 | 启动参数（如 `["whatsapp"]`） | 无控制字符 |
| `env` | `BTreeMap<String, String>` | 否 | 作用域环境变量（如 `WHATSAPP_READ_ONLY`、`WHATSAPP_MAX_MESSAGES`） | 不得覆盖宿主保留变量 |
| `runtimeGeneration` | `u64` | 否 | 运行时代次 | 变更时触发优雅重启 |
| `mediaRoot` | `Option<String>` | 否 | 媒体根目录 | 默认 `/data/plugin-media`，须绝对路径 |

#### 3.2.2 持久化事件队列条目（`inbound-events.json`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `lastSeq` | `u64` | 是 | 历史最大序号（跨重启单调递增） | 永不回退归零 |
| `entries[].seq` | `u64` | 是 | 当前事件游标 | 严格递增 |
| `entries[].eventId` | `String` | 是 | `SHA-256(JSON.stringify([Chat, ID]))` | 队列内去重唯一 |
| `entries[].receivedMs` | `i64` | 是 | 接收毫秒时间戳 | 保留 24 小时，队列上限 5,000 |
| `entries[].body` | `IncomingEvent` | 是 | 规范化收件事件 | `text` ≤ 2,000 字符，不含二进制媒体 |

#### 3.2.3 WhatsApp 例程触发器（`routines.trigger_config`）

```json
{
  "type": "plugin",
  "plugin": "whatsapp",
  "accountKey": "<24位小写hex>",
  "events": ["message.received"],
  "resourceIds": ["1234567890@s.whatsapp.net"],
  "actors": ["1234567890@s.whatsapp.net"],
  "allMessages": false
}
```

- `resourceIds`（聊天/群组 JID）与 `actors`（联系人直连 JID）可择一或同时配置（同时存在为 `AND`）；
- 监听全账号收件消息时设 `allMessages: true` 且 `resourceIds` 与 `actors` 必须均为空；
- 支持以 `{ "type": "group", "listeners": [...] }` 或数组组合多条规则（`OR`）。

### 3.3 接口契约

#### 3.3.1 `PersistentConnectorSupervisor` 进程内接口（`botseat-plugins::supervisor`）

- `PersistentConnectorSupervisor::init_global(state_root, media_root)` / `global()`：在 `botseat-daemon` 启动时初始化全局唯一实例并自动 `restore_persisted()`
- `list_tools(&spec, timeout_ms)`：确保进程运行并执行 `tools/list`
- `invoke(&spec, tool_name, arguments, timeout_ms)`：并发多路复用执行 `tools/call`（20 秒长轮询与普通工具互不阻塞）
- `status(connection_id, plugin_key)`：查询运行态、PID、重启次数、私有目录是否存在与最近错误
- `stop(connection_id, plugin_key)`：停止进程并置 `autoStart = false`，保留私有目录
- `remove_state(connection_id, plugin_key, remove_tool, spec)`：先调 `removeTool`、停进程再永久删除私有目录

#### 3.3.2 WhatsApp MCP 工具清单（与原版完全对齐）

- **Bot 可见只读与诊断（11 个）**：`connection_status`、`list_chats`、`get_chat`、`search_contacts`、`get_contact`、`list_messages`、`search_messages`、`get_message`、`message_context`、`history_coverage`、`read_result`
- **Bot 可见媒体与同步维护（2 个）**：`download_media`（写本地文件，只读模式仍保留）、`restart_sync`
- **Bot 可见发送与会话写操作（6 个，只读模式隐藏）**：`send_text`、`send_file`（≤100 MiB）、`react_to_message`、`edit_message`、`update_chat`、`backfill_history`
- **宿主专属（6 个，`_meta["botseat/hostOnly"] = true` + 清单声明，Bot 绝对不可见/不可调）**：`whatsapp_start_link`、`whatsapp_finish_link`、`whatsapp_link_status`、`whatsapp_cancel_link`、`whatsapp_remove_account`、`whatsapp_poll_events`

#### 3.3.3 `ToolPermissionGate` 行为

- 遵循原版与 `FP-073`：`whatsapp` 的发送工具默认不触发额外审批卡或邮件草稿拦截（在 `ToolPermissionMode::Default` 下返回 `Allow`），同时完整保留：
  1. `EnterprisePluginPolicyHook`（`FP-082` 企业禁用拦截）；
  2. `HostOnlyToolSet`（6 个宿主工具硬隔离）；
  3. `research_readonly` 子代理写工具拦截；
  4. 用户显式配置的 `Ask`/`Block` 覆盖及 `WHATSAPP_READ_ONLY=true` 只读开关。

---

## 4. 数据与状态模型

### 4.1 数据关系

- `plugin_connections`（PG17）作为权威元数据：保存 `id`、`plugin_key = "whatsapp"`、`account_label`、`status`、`config`（`ownerUserId`、`values`、`tool_snapshot`、`runtime_generation`、`event_cursor`、`persistentState: true`）、`device_link_state`、`poll_lease_owner`、`poll_lease_expires_at`。
- `/data/plugin-state/whatsapp/<accountKey>/`（`worker` 持久卷 `botseat_worker_data`，独立于 `/data/assets`）保存私有运行态：`supervisor.json`、`session.db`、`wacli.db`、`LOCK`、`.send.sock`、`inbound-events.json`。
- `routines` / `routine_revisions` / `routine_executions`（PG17）保存事件订阅、版本建立时间水印与执行去重记录。

### 4.2 状态流转

| 连接状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `disconnected` | 已创建/已断开（保留本地状态） | 新建连接、用户断开或取消配对 | 点击连接/扫码配对、删除账号 |
| `needs_auth` | 正在扫码配对或会话失效待重绑 | 调用 `whatsapp_start_link`、远程登出或 Portable Archive 导入 | 配对且 `.send.sock` 就绪 -> `ready`；超时/取消 -> `disconnected` |
| `ready` | 已配对且后台 `sync --follow` 运行 | `whatsapp_link_status` 返回 `linked: true` | 用户断开、账号被远程踢出（`logged_out`）、删除账号 |
| `error` | 宿主机/电脑不可达或终态异常 | 电脑不可达、存储达到上限、客户端 405 等 | 修复后重新连接或重启同步 |

---

## 5. 错误处理

### 5.1 错误类型

- `wacli` 二进制校验失败：SHA-256 或字节数不匹配时拒绝执行，绝不运行未校验缓存。
- 不确定发送（超时/连接断开）：返回明确错误提示，绝不自动重试 `send_text`/`send_file`/`react_to_message`/`edit_message`。
- 附件路径越界：拒绝非绝对路径、位于 `WHATSAPP_MEDIA_ROOT`（默认 `/data/plugin-media`）之外、指向私有状态目录或大于 100 MiB 的文件。
- 已知上游错误脱敏映射：Passkey/确认需求、客户端过期（405）、存储上限/磁盘满、临时限制、进程锁冲突、QR 超时、网络/WebSocket 错误均转为固定用户可读提示，不透传原始上游隐私字段。
- 长轮询异常：`-32601` 进入 15 分钟静默退避；网络/超时不推进游标，按退避重试并由去重键兜底。

### 5.2 环境变量与日志脱敏

- `PersistentConnectorSupervisor` 启动子进程时执行 `env_clear()`，仅注入白名单基础变量与连接作用域参数；
- 诊断环形缓冲仅记录事件名、时间戳与安全错误码，严禁写入 QR 字符串、消息正文或 Webhook 密钥。

---

## 6. 正确性属性

### 6.1 属性 1：宿主工具零泄露

*对于任何* Bot 工具发现或调用请求，`HostOnlyToolSet ∩ BotVisibleTools == ∅`，且强制调用 6 个宿主工具必定被拒（`deviceLink` 返回 `403 plugin_host_tool_unsupported`，`whatsapp_poll_events` 返回 `404 plugin_tool_not_found`）。

**验证需求：** 需求 3、需求 4.5

### 6.2 属性 2：事件投递至少一次 + 例程幂等去重 + 订阅时间水印

*对于任何* 写入持久队列且游标未提交的事件，重启或失败重试后必能重新取回相同 `event_id`；`routine_executions(dedupe_key)` 与 `job_queue(dedupe_key)` 确保同一 `(routine_id, namespaced_event_id)` 仅唤醒一次；`received_at < latest_revision.created_at` 的历史积压事件永不唤醒新订阅。

**验证需求：** 需求 3.2、3.3、3.5

### 6.3 属性 3：只读不发回执 & 不确定写不重试

*对于任何* 读工具调用，底层必须带 `--read-only` 且不触发 `mark-read`；*对于任何* 写工具超时期满，连接器与宿主均不发起第二次发送。

**验证需求：** 需求 4.3、4.4

### 6.4 属性 4：跨用户、跨账户与离职交接严格隔离

*对于任何* 企业离职交接导出包，不得包含任何 `plugin_connections` 凭据、私有状态目录文件或前任 WhatsApp `accountKey`；*对于任何* WhatsApp 新消息事件，仅唤醒同一 `ownerUserId` 且 `accountKey` 精确匹配的启用例程。

**验证需求：** 需求 2.2、需求 3.4

### 6.5 属性 5：Tier 3 与前缀缓存零漂移

*对于任何* 启用 WhatsApp 连接的对话轮次，所有 WhatsApp 工具均落在 Tier 3 `<dynamic_tool_catalog>`（标记 `untrusted_output: true`），同 Compaction Epoch 内顶层 `tools` 列表与 `system` 前缀保持字节级恒定。

**验证需求：** 需求 4.7

---

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：WhatsApp/通用插件触发器校验与匹配（私聊 JID、群聊 JID、联系人 `actors`、`resourceIds + actors` AND、`allMessages`、跨账户隔离、非法组合拒绝）。
- `botseat-plugins`：`PersistentConnectorSupervisor` 单进程监督、并发多路复用（长轮询不阻塞普通调用）、崩溃自动重启、开机自动恢复、断开保留状态与删除账号彻底清除私有目录；`wacli` 双架构 `release.json` SHA-256、`.deb` `ar` 解析与坏包拒跑校验；本地 PNG QR 生成与 70 KB 上限校验；`incoming_event` 过滤与 HMAC 验签；`WhatsAppInboundEvents` 持久队列落盘、重启恢复、游标确认清理、5,000 上限与长轮询即时唤醒；`attachment_path` / `download_path` 边界与 100 MiB 上限；`WhatsAppAccount` 状态机（配对、QR 旋转、不自动重试写、只读模式、`reset_revoked_session`）；`HostOnlyToolSet` 与 `ToolPermissionGate` 行为。

### 7.2 集成测试（PG17 临时容器）

- `botseat-db`：`PortableArchive` 导出/导入重置 WhatsApp `status = 'needs_auth'` 并清理游标与配对态；`Spec011HandoverRepo` 离职交接不携带个人 WhatsApp 连接与账号标识。
- `botseat-server`：安装 `whatsapp` -> 扫码配对（start/poll/rotate/ready）-> 工具调用 -> 断开保状态重连 -> 删除账号清状态；企业策略（`FP-082`）禁用拦截；宿主工具调用拦截。
- `botseat-worker`：`LongPollSupervisor` + `PluginEventPoller` 对接进程内 `PersistentConnectorSupervisor`（零 `botseat-computer` 依赖），验证新消息实时唤醒匹配联系人例程、跨账户/跨用户隔离、订阅时间水印过滤旧消息、重启/重投去重与 Tier 3 前缀稳定性回归（`spec004_2_prefix_and_parity`）。

### 7.3 端到端实机验收（真实手机 WhatsApp 账号）

1. 桌面端扫码配对；
2. 后台历史同步完成，Bot 搜索并阅读聊天记录；
3. Bot 发送文本与文件附件；
4. 订阅单一联系人的例程在该联系人发新消息时自动唤醒 Bot；
5. 重启容器后无需重新扫码即保持会话；
6. 移除账号后私有状态目录彻底删除。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2.1、§2.4、§3.2.1、§3.3.1 | `botseat-plugins::supervisor` 单测 + 重启/删除实机验收 |
| 需求 2 | §2.1、§2.2、§4.1 | `PortableArchive` / `Spec011Handover` / `FP-082` PG17 测试 |
| 需求 3 | §2.5.2、§3.2.2、§3.2.3、§6.2 | `plugin_triggers` 单测 + `WhatsAppInboundEvents` 单测 + Worker 长轮询 PG17 集成测试 + 真机联系人唤醒 |
| 需求 4 | §2.5.1、§3.3.2、§3.3.3、§6.1、§6.3、§6.5 | WhatsApp 连接器单测 + Server 配对/工具 PG17 测试 + `spec004_2` 回归 + 真机全链路验收 |

---

## 8. 风险与待确认项

### 8.1 风险

- WhatsApp 伴生设备配对可能受手机网络环境或上游协议变更（405/Passkey）影响；实机测试阶段需观察真实 `connection_status` 诊断事件。
- 实机验收所在环境需确保 `worker` 容器（`alpine:3.21`）挂载了 `/data` 持久卷且能访问 GitHub Release / Debian 镜像源（首次安装拉取 `wacli` 与 `libc6`）及 WhatsApp 服务端（支持代理透传）。

### 8.2 待确认项

- 实机验收时需向用户获取用于扫码测试的真实手机 WhatsApp 账号及确认允许重启的目标容器栈。
