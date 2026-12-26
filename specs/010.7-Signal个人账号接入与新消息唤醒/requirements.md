# 需求文档 - Signal 个人账号接入与新消息唤醒

状态：Approved

## 简介

个人 Signal 账号通过端到端加密伴生设备协议运行，无法通过 Pipedream/Composio 等托管 SaaS 集成完成二维码配对或实时新消息唤醒。`botseat-rs` 已在 `Spec 010.5` 中落地通用的进程内常驻连接器监督器（`PersistentConnectorSupervisor`）、设备配对状态机（`DeviceLinkBlock`）以及独立并发长轮询调度器（`LongPollSupervisor` + `PluginEventPoller`），并在 `Spec 010.6` 中落地了带 SHA-256 校验的托管运行时缓存（`ManagedRuntimeCache`）。

本 Spec 目标是在不复制任何原版 TypeScript 源码或文案的前提下，以纯 Rust 重写 Signal 个人账号连接器，托管上游经 SHA-256 锁定校验的 `AsamK/signal-cli v0.14.10` 运行时，完整对齐桌面端二维码关联、消息收集、联系人/群组查询、幂等发信、小附件读取与删号清状态能力，并新增原版所欠缺的“按联系人 / 按群组 / 全账号新消息实时唤醒机器人例程”能力。

## 术语表

- **System**：`botseat-rs` 合并守护进程（`botseat-daemon`，含 `botseat-server` 与 `botseat-worker`）、连接器入口（`botseat-connector signal`）及桌面客户端（`apps/desktop`）。
- **常驻连接器运行时（Persistent Connector Runtime）**：`Spec 010.5` 提供的 `PersistentConnectorSupervisor` 与 `SupervisedConnectorTransport`，按 `connectionId` 监管唯一长运行子进程并管理 `0700` 账号私有状态目录 `/data/plugin-state/signal/<accountKey>/`。
- **账户键（`accountKey` / `subscriptionAccountKey`）**：`SHA-256(connectionId)` 前 24 位小写十六进制字符，用于隔离状态目录与例程订阅绑定。
- **宿主专属工具（Host-Only Tool）**：仅允许 BotSeat 宿主子系统调用、绝不暴露给 Bot 或被 Bot 直接调用的工具，包括 `signal_status`、`start_link`、`finish_link`、`cancel_link`、`remove_account`、`signal_poll_events`。
- **幂等发送请求键（`requestId`）**：调用方生成的 8–128 位稳定标识（`[a-zA-Z0-9_-]`），在向 `signal-cli` 发出写请求前即先持久化为 `unknown` 状态，防止重复发信。

## 范围说明

### In Scope

- 纯 Rust 实现的 `botseat-connector signal` 常驻 stdio MCP 连接器，零 Bun 依赖，复用 `Spec 010.5` 的 `PersistentConnectorSupervisor`、`SupervisedConnectorTransport`、`LongPollSupervisor` 与 `DeviceLinkBlock`。
- 按需下载并 SHA-256 校验上游固定版本 `AsamK/signal-cli v0.14.10` 及其配套运行资产（Eclipse Temurin JRE `25.0.5+8`、Linux `libsignal_jni.so v0.106.1`），适用于 `darwin-arm64`（已实机验证）及 glibc Linux 宿主机，附带完整许可证与第三方声明；在默认 `alpine:3.21`（musl）无 glibc 宿主机上，必须在下载 ~198 MB 资产前快速检测并返回可操作错误码 `signal_glibc_required`（显式配置兼容 `SIGNAL_CLI_PATH` 除外）。
- 桌面端二维码设备关联闭环：启动关联生成本地 PNG 二维码（≤70 KB，不调用外部二维码服务）、后台异步等待手机批准、状态轮询收敛至 `ready`、取消与过期处理。
- 业务核心能力：
  - 普通消息本地收集（仅连接后到达的普通消息；排除阅后即焚与单次查看消息；支持编辑修订链与撤回/删除墓碑更新；按到达序倒序分页及区分大小写字面子串检索）；
  - 联系人列表与群组列表分页查询（支持按指定 ID/接收者定向查询与单页 70,000 字符响应边界）；
  - 基于唯一 `requestId` 的文本发送（严格三选一：`recipient` / `groupId` / `noteToSelf`；写前持久化 `unknown`，复用同 `requestId` 仅查询已记录状态，载荷不一致拒绝，超时或断连后结果不确定绝不自动重试）；
  - 已下载小附件读取（按 `messageId` + `attachmentId` 核验未删除归属，严格遵守 75,000 字符编码响应上限）；
  - 断开保留状态、移除账号先尝试远端注销并停止进程后彻底删除账号私有状态目录。
- **新增能力**：Signal 新消息实时唤醒机器人例程（支持按联系人 `actors`、按群组/私聊 `resourceIds`、两者 `AND` 组合及全账号 `allMessages: true`），经 `signal_poll_events` 长轮询、持久事件队列、游标确认提交、`(routine_id, namespaced_event_id)` 去重与 `RoutineRevision.created_at` 订阅基线过滤。
- 状态隔离边界：Portable Archive 不打包活体 Signal 状态目录且导入后自动重置为 `needs_auth` 并清理旧游标/租约；企业离职交接（`FP-080`）绝不导出/共享个人 Signal 连接或本地状态，并剥离例程中的前任 `accountKey`。
- 遵循 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`：全部 Bot 可见工具落入 Tier 3（`signal` 命名空间，标记 `untrusted_output: true`），同 Compaction Epoch 顶层 `tools` 字节级恒定。

### Out of Scope

- 不复制或打包原版 `OutcomeGo` 的 TypeScript 源码、文案或 GPLv3 Java `runtime-patch` 补丁包（运行未修改的上游 `signal-cli v0.14.10` 发布版，并在文档中如实说明 `deleteForMe` 同步删除的原生行为边界）。
- 不支持发送附件、语音/视频通话、阅后即焚/单次查看消息存档或群管理操作。
- 不修改 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`（建议条目写在 `docs/20261225-Signal功能对账矩阵变更建议.md`）。
- 对 `crates/botseat-server/src/plugins/lifecycle.rs` 仅在卸载路径保留最小范围变更：当 `list_installations()` 成功时，回收不再被其他已安装插件（含内置清单）引用的 `_runtime/managed` 运行时缓存目录。

## 需求

### 需求 1：桌面端二维码设备关联与账号生命周期

**用户故事：** 作为个人用户，我希望在桌面端插件面板扫描二维码关联我的 Signal 个人账号，并在断开时保留状态、移除账号时彻底清理本地状态。

#### 验收标准

1. WHEN 用户在桌面端触发连接或开始设备关联 THEN System SHALL 通过共享 `PersistentConnectorSupervisor` 调用 `start_link` 生成本地 PNG 二维码 Data URL（≤70 KB）并启动 `finish_link` 后台等待手机审批，桌面端 `DeviceLinkBlock` 每 2 秒轮询 `signal_status` 直至手机确认并切换为 `ready`。
2. WHEN 设备关联超时、被取消或手机拒绝 THEN System SHALL 停止等待、清理临时配对态并将连接状态置为 `disconnected` 或 `error`（脱敏提示，不含敏感配对 URI）。
3. WHEN 用户点击“断开连接” THEN System SHALL 停止受监督进程并关闭自启动，同时保留 `/data/plugin-state/signal/<accountKey>/` 中的账号与消息存储，重连无需重新扫码。
4. WHEN 用户移除账号（`DELETE /api/plugin-connections/:id/account`） THEN System SHALL 先调用 `remove_account`（尽最大努力远端注销并关闭 `signal-cli`），再彻底删除 `/data/plugin-state/signal/<accountKey>/` 及其全部文件，随后删除数据库记录。

### 需求 2：消息收集、目录查询、幂等文本发送与小附件读取

**用户故事：** 作为机器人用户，我希望机器人能够查询我关联的 Signal 联系人、群组和连接后收集的普通消息，安全幂等地发送文本消息，并读取小体积附件。

#### 验收标准

1. WHEN 连接处于 `ready` 且 `signal-cli` 通过 `subscribeReceive` 推送消息 THEN System SHALL 将连接后到达的普通消息（含编辑修订链与删除墓碑）持久化到 `0600` 本地存储，严格排除阅后即焚（`expiresInSeconds > 0`）与单次查看（`viewOnce`）内容，并在 `list_messages` 中按到达顺序倒序分页返回，支持精确 `chat` 过滤、区分大小写字面 `query` 子串过滤与 `before` 游标。
2. WHEN Bot 调用 `list_contacts` 或 `list_groups` THEN System SHALL 调用 `signal-cli` 返回确定性排序的分页结果（`offset`、`limit` 1..=100、可选 `recipients`/`groupIds` 定向查询），并严格限制单页 JSON 体积 ≤70,000 字符。
3. WHEN Bot 调用 `send_message` THEN System SHALL 校验 `requestId`（8..=128 字符 `[a-zA-Z0-9_-]`）、严格三选一目标（`recipient` / `groupId` / `noteToSelf`）及 1..=16,000 字符非空文本；在向 `signal-cli` 写入 RPC 前先原子落盘 `state = "unknown"`；若同 `requestId` 再次提交且载荷一致，直接返回已记录状态而不重发；若载荷不一致则报错拒绝；若 RPC 超时或进程崩溃，状态保持 `unknown` 且绝不自动重试。
4. WHEN Bot 调用 `read_attachment` THEN System SHALL 先校验 `(messageId, attachmentId)` 属于当前账号且消息未被删除、附件未被撤回，再经 `signal-cli` `getAttachment` 读取并在返回前二次校验与检查总编码长度 ≤75,000 字符。
5. WHEN 任一工具尝试绑定与既有存储 ACI 不同的 Signal 账号 THEN System SHALL 拒绝绑定并要求使用新的账号目录，防止跨账号混存。

### 需求 3：基于 Spec 010.5 常驻运行时的 Signal 新消息唤醒例程（新增能力）

**用户故事：** 作为机器人用户，我希望当指定 Signal 联系人、指定 Signal 群组/私聊或当前 Signal 账号收到他人发来的新消息时，自动低延迟唤醒我的机器人例程，且绝不因重启、旧积压或自己发出的消息而误唤醒。

#### 验收标准

1. WHEN Signal 账号处于 `ready` 并实时收到他人发来的普通新消息（非本人同步发出消息、非编辑、非删除、非阅后即焚/单次查看） THEN 连接器 SHALL 生成稳定事件 ID（`SHA-256([chat, sender, timestamp])`），原子写入持久出站队列 `<state_dir>/inbound-events.json`（上限 5,000 条、保留 24 小时、文本截断 2,000 字符）并立即唤醒正在阻塞等待的 `signal_poll_events(cursor, waitSeconds)`。
2. WHEN Worker `LongPollSupervisor` 轮询 `signal_poll_events` THEN `PluginEventPoller` SHALL 强制覆写 `source = "plugin"`、`plugin = "signal"`、`accountKey = SHA-256(connectionId)[..24]`，生成命名空间事件 ID `plugin:signal:<connectionId>:<event_id>`，并在所有匹配例程成功入队后才提交新整数 `event_cursor`。
3. WHEN 例程配置 Signal 触发器 THEN System SHALL 校验必须提供合法 24 位十六进制 `accountKey` 与 `events: ["message.received"]`，并支持三种范围：
   - 按群组或私聊会话（`resourceIds`：`group:<id>` 或 `contact:<id>`）；
   - 按联系人发送者（`actors`：ACI / 手机号 / `contact:<id>`，与 `resourceIds` 同时配置时采用 `AND` 语义）；
   - 全账号收件消息（`allMessages: true` 且 `resourceIds` 与 `actors` 均为空）；
   且严格隔离其他用户与其他 Signal 账号。
4. WHEN 例程新建或更新订阅，且队列中存在到达时间早于当前 `RoutineRevision.created_at` 的历史事件 THEN System SHALL 忽略这些早于订阅建立时间的事件，不触发历史回溯唤醒。
5. WHEN 游标尚未提交发生崩溃或重投 THEN 数据库 `routine_executions(dedupe_key)` 与 `job_queue(dedupe_key)` SHALL 保证同一 `(routine_id, namespaced_event_id)` 至多唤醒一次。

### 需求 4：运行时校验、迁移/交接隔离与 Tier 3 工具规范

**用户故事：** 作为平台架构师与企业管理员，我希望 Signal 运行时资产经过严格 SHA-256 校验，个人账号状态不会随 Portable Archive 或企业离职交接外泄，且所有新工具严格遵守 Tier 3 前缀缓存规范。

#### 验收标准

1. WHEN 下载或启动上游 `signal-cli v0.14.10`（及配套 Temurin JRE `25.0.5+8`、Linux `libsignal_jni.so v0.106.1`） THEN System SHALL 在 musl Linux 且缺少系统 glibc 动态链接器（且未设置 `SIGNAL_CLI_PATH`）时于下载前直接返回 `signal_glibc_required`；在受支持的 `darwin-arm64` 或 glibc Linux 上按固定 HTTPS URL、字节数与 SHA-256 校验完整性（带进程内结果记忆与单飞下载合并），拒绝运行篡改文件，并在插件目录与 `worker` 镜像 `/usr/share/botseat/licenses/signal/` 保留完整许可证与第三方声明，卸载插件时回收 `_runtime/managed` 对应缓存。
2. WHEN 执行 `Portable Archive` 导出与导入 THEN `/data/plugin-state/signal/**` 位于 `/data/assets` 之外绝不被打包；导入 `plugin_connections` 中的 `signal` 连接时自动重置 `status = 'needs_auth'`、清空 `device_link_state` / `poll_lease_*` 并移除 `config.event_cursor`。
3. WHEN 执行企业离职交接（`FP-080`） THEN 交接包绝不包含个人 Signal 连接或私有状态目录，并剥离暂停例程中的 `accountKey` 且标记 `requiresRebind: true`；在企业空间同时受 `FP-082` 企业插件策略管控。
4. WHEN Signal 工具接入机器人对话 THEN 全部 6 个 Bot 可见工具（`connection_status`、`list_contacts`、`list_groups`、`list_messages`、`send_message`、`read_attachment`）均通过 `DbPluginToolBridge` 落入 Tier 3 `signal` 命名空间并标记 `untrusted_output: true`；6 个宿主工具被 `HostOnlyToolSet` 严格隔离（`HostOnlyToolSet ∩ BotVisibleTools == ∅`）；同 Compaction Epoch 顶层 `tools` 字节级零漂移。

## 非功能需求

### 非功能需求 1：性能与并发

1. WHEN `signal_poll_events` 处于最长 20 秒长轮询阻塞等待 THEN 同连接的 `list_messages`、`list_contacts`、`send_message`、`signal_status` SHALL 并发独立执行且不被长轮询阻塞。
2. WHEN `signal-cli` 推送一条实时消息 THEN 本地入队并唤醒 `signal_poll_events` SHALL 在 1 秒内完成。

### 非功能需求 2：可靠性与隐私保护

1. WHEN `botseat-connector signal` 异常退出 THEN `PersistentConnectorSupervisor` SHALL 自动退避重启并挂载同一 `0700` 状态目录，且 Linux `PR_SET_PDEATHSIG` 与进程组清理防止孤儿 `signal-cli` JVM 残留占用数据锁。
2. WHEN `signal-cli` 输出 stderr 诊断信息或发生错误 THEN 连接器 SHALL 丢弃或脱敏诊断流，绝不把消息正文、联系人隐私或 `sgnl://linkdevice?...` 秘密写入 MCP 日志或错误消息。

### 非功能需求 3：可维护性

1. WHEN 维护或扩展常驻个人账号连接器 THEN Signal SHALL 直接复用 `Spec 010.5` 的 `PersistentConnectorSupervisor`、`LongPollSupervisor`、`PluginEventPoller`、`DeviceLinkBlock` 与 `Spec 010.6` 的 `ManagedRuntimeCache`，不引入第二套平行进程管理或事件派发框架。

## 成功定义

- `botseat-core`、`botseat-plugins`、`botseat-db`、`botseat-server`、`botseat-worker` 全部新增单元测试与临时 PG17 集成测试通过；
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 及 `spec004_2` 前缀稳定性与路由 Parity 回归通过；
- 下载并 SHA-256 校验真实上游 `signal-cli v0.14.10` + Temurin JRE 运行时，实测运行真实 `signal-cli jsonRpc` 完成版本探测与 `startLink` 二维码生成；
- 凡因缺少真实手机 Signal 账号而无法实机扫码/真机收发的端到端项，在验收记录中如实标记 `BLOCKED` 并明确列出未验证项，绝不伪造成功。
