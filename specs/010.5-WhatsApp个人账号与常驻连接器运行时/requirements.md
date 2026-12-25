# 需求文档 - WhatsApp 个人账号与常驻连接器运行时

状态：Approved

## 简介

在 `botseat-rs` 轻量化重写过程中，原版 `OutcomeGo` 的个人 WhatsApp 账号插件（`packages/plugins/whatsapp` `v1.0.13`）曾被归并至 `FP-075`（Pipedream / Composio 托管目录）。但 Pipedream / Composio 并不支持通过二维码配对个人 WhatsApp 账号，也不支持在收到新消息时实时唤醒机器人。

当前 `botseat-rs` 缺少四块基础支撑：
1. `StdioMcpClient` 每次调用拉起子进程并在结束时销毁，无法维持常驻进程供 WhatsApp 后台持续同步；
2. 清单字段 `persistentState` 虽已解析但未落地，既无受监督的长生命周期进程，也无跨容器重启与升级存活的账号私有状态目录；
3. Worker 事件轮询仅支持 HTTP 与内置传输，从未轮询 `stdio` 长轮询连接器，导致常驻连接器无法唤醒机器人例程；
4. 原 `stdio` 执行分支位于 Server/Worker 进程内且镜像策略与 `wacli`（glibc 动态链接 + `/workspace` 读写附件）不匹配。

本 Spec 旨在补齐可复用的常驻连接器运行时，并按原版语义完整恢复个人 WhatsApp 账号能力，通过真实手机 WhatsApp 账号完成端到端实机验收。

## 术语表

- **System**：`botseat-rs` 合并守护进程（`botseat-daemon`，内含 `botseat-server` + `botseat-worker`）、统一连接器二进制（`botseat-connector`）及桌面客户端（`apps/desktop`）。
- **常驻连接器运行时（Persistent Connector Runtime）**：运行在 `botseat-worker` / `botseat-daemon` 进程内的通用 `stdio` MCP 进程监督器（`botseat-plugins::PersistentConnectorSupervisor`），按 `connectionId` 维护唯一长运行进程、崩溃重启与账号私有状态目录，**不依赖 `botseat-computer`（云电脑）**。
- **账号私有状态目录（Private Account State Directory）**：按 `<BOTSEAT_PLUGIN_STATE_DIR>/<pluginKey>/<accountKey>/`（Docker 中为 `/data/plugin-state/<pluginKey>/<accountKey>/`，独立于 `/data/assets`）隔离、权限 `0700` 的持久化目录，用于存放 WhatsApp 会话密钥、本地历史库与事件出站队列。
- **账户键（`accountKey` / `subscription_account_key`）**：`SHA-256(connectionId)` 的前 24 位小写十六进制字符，用于隔离状态目录与唯一标识事件订阅账户。
- **宿主专属工具（Host-Only Tool）**：仅允许 BotSeat 宿主子系统调用、严禁暴露给 Bot 或被 Bot 强制调用的工具（包括 `whatsapp_poll_events` 与 5 个 `deviceLink` 工具）。

## 范围说明

### In Scope

- 可复用的常驻连接器运行时（每连接单一受监督长进程、崩溃自动重启、并发 JSON-RPC 2.0 多路复用、跨重启/升级持久私有状态目录、停机保留状态、删除账号彻底清除状态）。
- 明确并落地两项架构裁决：运行位置（`botseat-worker` 容器，维持轻量 `alpine:3.21`，安装 WhatsApp 插件时按需下载校验 `wacli v0.26.0` 与 3.5 MB Debian `libc6` 加载器，零镜像预置体积与零云电脑依赖）以及 Portable Archive 导入导出与企业离职交接对常驻个人账号状态的处置策略。
- Worker 长轮询事件投递链路（支持 `events.longPoll: true`、持久游标、事件 ID 命名空间与幂等去重、订阅版本时间基线过滤、按账户/聊天/发送者/全量消息匹配例程并唤醒 Bot）。
- 纯 Rust 实现的 WhatsApp 连接器（`botseat-connector whatsapp`，无 Bun 依赖），封装并双层 SHA-256 锁定 `openclaw/wacli v0.26.0`（`linux-x64` 与 `linux-arm64`），附带完整许可证与第三方声明。
- 全量 18 个原版 Bot 工具（外加 `read_result` 大结果分页）与 6 个宿主专属工具，完整复刻原版参数名、校验与语义（读消息绝不发送已读回执；不确定发送绝不自动重试；支持 100 MiB 附件发送与媒体下载）。
- 桌面端二维码扫码配对全闭环（启动配对、实时刷新旋转后的二维码、取消、重新获取、移除账号并删状态）。
- 遵循原版发送策略、既有 `FP-073` 外部草稿规则（不增加原版没有的额外审批门禁）、企业空间 `FP-082` 插件策略与 `20261224-机器人提示词与工具注入架构及新增工具开发规范.md`（全部归入 Tier 3）。

### Out of Scope

- 不支持 WhatsApp Business Cloud API 或第三方云端 Webhook 中继。
- 不为 WhatsApp 新增原版不存在的发送审批卡或外部草稿拦截（`FP-073` 邮件草稿规则保持原样）。
- 不在本次 Spec 中改造例程编辑器的专用 WhatsApp 联系人选择表单 UI（沿用既有 `UpdateRoutine` 与例程 API 契约）。
- 不实现上游 `wacli v0.26.0` 尚不支持的 Passkey 验证配对流程（检测到时如实返回清晰提示）。

## 需求

### 需求 1：可复用的常驻连接器运行时与状态生命周期

**用户故事：** 作为平台维护者，我希望 `botseat-rs` 具备一套可复用的常驻 `stdio` 连接器运行时，以便 WhatsApp 及未来有状态连接器能够在后台持续同步并在重启/崩溃后自动恢复。

#### 验收标准

1. WHEN 连接清单声明 `transport = "stdio"` 且 `persistentState = true` THEN System SHALL 在 `botseat-worker` / `botseat-daemon` 共享监督器中按 `connectionId` 维护唯一受监督的长生命周期子进程（零云电脑依赖），支持并发 JSON-RPC 2.0 请求多路复用（长轮询阻塞不得阻塞普通工具调用），并在 `spawn` 时通过 `env_clear()` 彻底隔离 `DATABASE_URL`、`BOTSEAT_AUTH_SECRET` 与 LLM 密钥。
2. WHEN 常驻连接器子进程异常崩溃退出 THEN System SHALL 在受控退避间隔后自动重启该进程，并重新挂载同一账号私有状态目录以恢复后台同步。
3. WHEN 为连接器分配状态目录 THEN System SHALL 创建权限 `0700`、不含符号链接、独立于 `BOTSEAT_ASSET_DIR` 的私有目录 `<BOTSEAT_PLUGIN_STATE_DIR>/<pluginKey>/<accountKey>/`（Docker 默认 `/data/plugin-state/...`，挂载在 `botseat_worker_data:/data` 持久卷），并在容器重启与镜像升级后保留该目录及已持久化的会话状态。
4. WHEN 用户点击“断开连接（Disconnect）” THEN System SHALL 优雅停止受监督进程并关闭自启动，但完整保留账号私有状态目录，重新连接后无需重新扫码。
5. WHEN 用户移除账号（`DELETE /api/plugin-connections/:id/account`） THEN System SHALL 先调用 `deviceLink.removeTool`（若声明）并停止受监督进程，随后彻底删除该账号的私有状态目录，不得残留会话密钥或本地历史库。
6. WHEN 容器重启后重新拉起 `botseat-daemon` THEN System SHALL 自动恢复此前处于活跃状态的常驻连接器进程，使其无需等待人工触发即继续后台同步。

### 需求 2：运行位置、Portable Archive 与企业离职交接边界

**用户故事：** 作为系统架构师与企业管理员，我希望常驻连接器的运行位置和个人账号数据边界有明确且可验证的工程保障，以便个人 WhatsApp 数据绝不会在企业离职交接或错误迁移中泄漏或损坏。

#### 验收标准

1. WHEN 部署单容器 `worker`（无 `botseat-computer`）或双容器栈（`worker` + `computer`） THEN System SHALL 统一在 `botseat-worker` 容器（轻量 `alpine:3.21`，零预置 `wacli` 体积）内通过 `PersistentConnectorSupervisor` 运行常驻 `stdio` 连接器；仅在用户安装 WhatsApp 插件时按需下载并双层 SHA-256 校验 `wacli v0.26.0` 及 musl 宿主机所需的最小 Debian `libc6` 运行时（~3.5 MB）至 `/data/plugin-state/_runtime/whatsapp/`（卸载插件时回收清理），同时严格执行 `env_clear()` 隔离数据库与模型密钥，媒体读写使用 `/data/plugin-media`（位于 `worker` 持久卷），无需部署云电脑即可使用 WhatsApp。
2. WHEN 执行企业机器人离职交接（`FP-080`：`freeze` -> `export` -> `stage-import` -> `activate` -> `finalize`） THEN System SHALL 绝不导出、迁移或共享任何个人 WhatsApp 连接配置、会话密钥、本地历史库或事件队列；交接目标用户无法调用前任用户的 WhatsApp 连接或接收其消息唤醒。
3. WHEN 对 `worker` 私有插件状态执行清理或移除账号 THEN System SHALL 停止对应受监督常驻连接器并彻底清空该账号的 `<BOTSEAT_PLUGIN_STATE_DIR>/<pluginKey>/<accountKey>/` 目录，不得误删其他用户或账号状态。
4. WHEN 执行 `Portable Archive` 导出与导入（`FP-006`） THEN System SHALL 仅导出数据库配置记录而不内嵌活体 WhatsApp `session.db`（避免双端同时在线触发 WhatsApp 会话吊销或 Signal 棘轮损坏），并在导入目标实例时自动将持久状态设备配对连接重置为 `needs_auth` 且清空旧 `device_link_state` / `event_cursor` / `poll_lease_*`。
5. WHEN 在企业空间使用 WhatsApp 插件 THEN System SHALL 严格遵守既有企业插件策略（`FP-082`）：策略禁止时，安装、连接、扫码、工具调用与后台事件长轮询全部拒绝。

### 需求 3：长轮询事件投递、去重与新消息唤醒例程

**用户故事：** 作为机器人用户，我希望 WhatsApp 收到符合我指定范围的新消息时，能够低延迟唤醒对应例程，且不会因为重启、历史同步或重复通知而误触发。

#### 验收标准

1. WHEN 连接器清单声明 `events.longPoll = true` 且连接状态为 `ready` THEN Worker SHALL 为该连接维护独立的长轮询协程（单次等待最多 20 秒、请求超时 30 秒、数据库租约互斥），在不阻塞其他连接的前提下实时接收事件批次。
2. WHEN WhatsApp 实时收到他人发送的新消息且已由 `wacli` 持久化 THEN 连接器 SHALL 通过仅监听 `127.0.0.1` 的 HMAC-SHA256 签名 Webhook 接收消息，过滤历史同步/补拉、本人发送（`FromMe != false`）、编辑、撤回、反应与投票事件，以 `SHA-256([Chat, ID])` 生成稳定事件 ID 写入私有持久化队列，并唤醒正在等待的 `whatsapp_poll_events` 长轮询。
3. WHEN Worker 成功派发批次内全部匹配例程后 THEN System SHALL 提交新游标至 `plugin_connections.config.event_cursor`；若派发失败或进程重启，游标不推进，重投时依赖 `(routine_id, namespaced_event_id)` 唯一去重键保证幂等。
4. WHEN 例程订阅 WhatsApp 新消息事件 THEN System SHALL 支持三种精确范围：
   - 按指定私聊或群聊 JID（`resourceIds`）；
   - 按指定联系人发送者 JID（`actors`，同时设置 `resourceIds` 与 `actors` 时为 `AND` 关系）；
   - 明确开启单账户全部收件消息（`allMessages: true`，且 `resourceIds` 与 `actors` 均为空）；
   且均必须绑定目标账户 `accountKey` 与 `events: ["message.received"]`，严格隔离其他 WhatsApp 账户与其他用户。
5. WHEN 例程新建或更新订阅且队列中已存在更早到达的 WhatsApp 事件 THEN System SHALL 不把早于当前订阅版本 `RoutineRevision.created_at` 的旧消息触发为新执行。
6. WHEN 事件内容注入 Bot 提示词 THEN System SHALL 将其包裹在 `<plugin_event>` 中并转义 `<` 与附带不可信外部数据声明，明确其不授予发送或账号操作权限。

### 需求 4：WhatsApp 连接器功能对等与桌面端二维码配对

**用户故事：** 作为个人用户，我希望在桌面端扫码绑定我的个人 WhatsApp 账号，并让机器人像原版一样搜索、阅读、下载附件、发送文本与文件以及管理会话。

#### 验收标准

1. WHEN 用户在桌面端插件面板点击连接或开始二维码配对 THEN System SHALL 驱动 `whatsapp_start_link` 与 `whatsapp_link_status` 在 `DeviceLinkBlock` 中实时展示本地生成的 PNG 二维码（无外部二维码服务），自动同步 WhatsApp 20 秒二维码轮换并在固定 10 分钟配对期限内收敛至 `ready`、取消或超时过期。
2. WHEN 账号已配对且处于 `ready` 状态 THEN Bot 通过 Tier 3 `FindTools` + `CallTool` SHALL 可发现并调用与原版名称及语义完全一致的全部 18 个工具（只读模式下隐藏 6 个发信/写会话工具，保留 `download_media`）以及大结果分页工具 `read_result`：
   - 只读与诊断：`connection_status`、`list_chats`、`get_chat`、`search_contacts`、`get_contact`、`list_messages`、`search_messages`、`get_message`、`message_context`、`history_coverage`、`read_result`
   - 媒体与同步维护：`download_media`、`restart_sync`
   - 发送与管理（非只读模式）：`send_text`、`send_file`（≤100 MiB，路径严格限定在 `WHATSAPP_MEDIA_ROOT` 默认 `/data/plugin-media` 且排除私有会话目录）、`react_to_message`、`edit_message`、`update_chat`、`backfill_history`
3. WHEN Bot 调用任何读取工具（`list_chats`、`list_messages`、`search_messages`、`get_message`、`message_context`、`download_media` 等） THEN System SHALL 使用 `--read-only` 模式查询本地库且绝不发送已读回执（仅在显式调用 `update_chat(action="mark-read", receipts=true)` 时才发回执）。
4. WHEN Bot 调用 `send_text`、`send_file`、`react_to_message` 或 `edit_message` 遇到超时或连接中断导致结果不确定 THEN System SHALL 绝不自动重试，而是返回明确的不确定错误提示。
5. WHEN Bot 调用发送工具 THEN System SHALL 遵循原版发送行为与既有 `FP-073` 规则，不额外叠加原版不存在的发送审批弹窗；同时保持 `HostOnlyToolSet` 绝对隔离（6 个宿主工具绝不暴露给 Bot，强制调用返回 403/404）与 `research_readonly` 子代理写工具拦截。
6. WHEN 部署或运行 WhatsApp 连接器 THEN System SHALL 固定锁定 `openclaw/wacli v0.26.0` 的 `linux-x64` 与 `linux-arm64` SHA-256 校验值，执行前强制校验二进制完整性，并在仓库与镜像中完整保留上游 MIT `LICENSE`、`NOTICE.md` 及 `THIRD-PARTY-NOTICES.txt`。
7. WHEN 新增全部 WhatsApp 工具接入机器人 THEN System SHALL 严格遵守 `20261224-机器人提示词与工具注入架构及新增工具开发规范.md`：全部归入 Tier 3 插件命名空间，同 Compaction Epoch 顶层 `tools` 字节级零漂移，输出标记 `untrusted_output: true`。

## 非功能需求

### 非功能需求 1：性能

1. WHEN WhatsApp 收到一条实时消息 THEN System SHALL 在后台 `wacli` 触发本地 Webhook 后 2 秒内唤醒长轮询并完成例程作业入队，不依赖 30 秒以上的定时轮询。
2. WHEN `whatsapp_poll_events` 处于 20 秒长轮询等待期 THEN 同连接的 `list_chats`、`send_text`、`connection_status` 等工具调用 SHALL 在无阻塞状态下立即响应。

### 非功能需求 2：可靠性

1. WHEN `botseat-connector whatsapp` 或 `wacli` 异常退出 THEN Linux `PR_SET_PDEATHSIG` 绑定 SHALL 防止孤儿 `wacli` 进程滞留持有 `LOCK` 文件锁，监督器自动重启并恢复同步。
2. WHEN 本地事件队列持续积压 THEN 私有持久化队列 SHALL 强制 5,000 条上限与 24 小时过期清理，单条消息正文截断至 2,000 字符，且诊断日志绝不打印消息正文、QR 秘密或 Webhook 签名密钥。

### 非功能需求 3：可维护性

1. WHEN 未来新增其他 `transport: stdio` + `persistentState: true` 连接器 THEN 开发者 SHALL 直接复用 `botseat-plugins` 的 `PersistentConnectorSupervisor` 与 `SupervisedConnectorTransport`，无需重复实现进程监管、状态目录管理或长轮询桥接。
2. WHEN 排查连接或同步故障 THEN `connection_status` 与 `PersistentConnectorSupervisor::status` SHALL 提供脱敏后的状态机诊断事件与退出码，便于快速定位问题。

## 成功定义

- 全部单元测试、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 与临时 PG17 集成测试全部通过。
- 使用真实手机 WhatsApp 账号完成全部 6 项实机端到端验收并落盘验收记录：
  1. 桌面端扫码配对成功；
  2. 历史消息同步完成，Bot 可检索并阅读会话；
  3. Bot 成功发送文本与文件；
  4. 订阅单一联系人的例程在该联系人发来新消息时自动唤醒 Bot；
  5. 重启容器后会话保持，无需重新扫码；
  6. 移除账号后其私有状态目录被彻底删除。
- 通过独立 Agent 复核（最多 2 轮）且 `feature-parity-matrix.md`（`FP-075` 修订 + `FP-101` 新增）及 `tasks.md` 状态全部回写完毕。
