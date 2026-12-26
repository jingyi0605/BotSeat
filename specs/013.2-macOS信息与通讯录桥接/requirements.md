# 需求文档 - macOS 信息与通讯录桥接（`FP-093` / `FP-094`）

状态：In Progress

## 简介

在 Spec 013 与 Spec 013.1 中，BotSeat 已建立跨平台宿主机桥接基座（`botseat-host-bridge`、`HostBridgeWorker`、Tauri 桌面端宿主机运行时与 `HostMachineGrant` 授权体系），而 macOS 信息（Messages，`FP-093`）与通讯录（Contacts，`FP-094`）桥接被暂缓为 `DEFER`。

本 Spec 目标是在不破坏既有前缀缓存、工具单一真源契约、非 macOS 宿主兼容性与权限隔离边界的前提下，以纯原生 Rust 重写 macOS Messages 与 Contacts 宿主机能力，并将 8 个工具端到端接入服务端路由、Worker Tier 3 工具目录、Activity Panel 审批体系与 Tauri 桌面端设置/卡片界面。

## 术语表

- **System**：BotSeat Rust 平台（涵盖 `botseat-core`、`botseat-db`、`botseat-host-bridge`、`botseat-server`、`botseat-worker`、`apps/desktop`）。
- **Host Bridge**：运行在用户本机桌面端内的宿主机桥接引擎，通过纯出站长轮询或受控本地 HTTP 桥接与服务端通信。
- **`chat.db`**：macOS `~/Library/Messages/chat.db` 只读 SQLite 数据库，存储会话、消息、`attributedBody` 归档体、反应（Tapback）与附件索引。
- **冻结交付物（Frozen Deliverables）**：在生成 `SendIMessage` 审批卡片之前，服务端将待发送附件字节内容落盘并计算 SHA-256 固化，防止审批后工作区修改篡改发送内容。
- **白名单规则（Allowlist）**：按宿主机维度维护的「无需确认直接发送（`sendWithoutAsking`）」全局开关及「允许免确认联系人（`messages_allowed_recipients`）」列表。

## 范围说明

### In Scope

- 只读访问 macOS `~/Library/Messages/chat.db`，兼容跨 macOS 版本的列差异，原生 Rust 解码 `attributedBody`（`typedstream` + `bplist00` + 字节扫描兜底）。
- 端到端路由并启用 8 个内置工具（Tier 3 `builtin`），并在全部打通后从 `DEFERRED_UNSUPPORTED_TOOLS` 移除：
  - `FindIMessageChats`
  - `ChatItems`
  - `SearchIMessages`
  - `IMessageActivity`
  - `FetchIMessageAttachment`
  - `CheckIMessagePermissions`
  - `FindContacts`（结果上限 200）
  - `SendIMessage`（审批卡片、冻结附件、重复确认、单联系人或全部免确认白名单）
- `validate_host_bridge_path` 放行消息与通讯录桥接路径；更新 `machine_identity` 的 `HostMachineCapabilities.extensions` 能力结构。
- Activity Panel 接入 `imessage_send` 审批类型（展示与审批/拒绝执行闭环）。
- Tauri 桌面端「信息（Messages）」设置区、macOS 权限引导弹窗、聊天内 `IMessageSendCard` 审批卡片及 Activity 视图展示。
- 非 macOS 宿主机明确返回不支持错误；`HostMachineGrant` 撤销后立即阻断访问。

### Out of Scope

- 新消息到达时自动唤醒机器人（New-Message Wake）：本 Spec 不实现，作为待决问题记录在 `design.md` §8.2。
- 修改仓库根目录或文档中的 `feature-parity-matrix.md`（仅在本 Spec 文档内给出建议提案）。
- 移动端（iOS/Android）本地 Messages/Contacts 桥接。

## 需求

### 需求 1：只读 `chat.db` 查询、跨版本 Schema 适配与 `attributedBody` 解码（`FP-093`）

**用户故事：** 作为 macOS 用户，我希望机器人能够安全、只读地检索我的 Messages 会话、消息历史、活跃度与附件，且能准确还原现代 macOS 存入 `attributedBody` 的富文本正文与 `@提及`。

#### 验收标准

1. WHEN 查询 `chat.db` 时 THEN System SHALL 始终以只读模式打开数据库，不得写入、锁表或修改用户 `chat.db`。
2. WHEN 遇到不同 macOS 版本的 `message` / `attachment` 表列差异（如缺失 `item_type`、`group_title`、`group_action_type`、`thread_originator_guid`、`reply_to_guid`、`date_edited`、`date_retracted`、`associated_message_emoji`、`uti`）THEN System SHALL 动态探测列清单并将缺失列映射为 `NULL`，不触发 SQL 报错。
3. WHEN 消息正文存储在 `attributedBody` 时 THEN System SHALL 以纯 Rust 仅数据方式解码 `typedstream`（`streamtyped`/`typedstream` v4）并提取正文、提及（`__kIMMentionConfirmedMention`）与分段（`__kIMMessagePartAttributeName`），剥离 `\u{FFFC}` 占位符；遇到 `bplist00` 归档或未知结构时依次降级至 `bplist00` 键控解码与字节扫描并标记 `fallback: true`。
4. WHEN 调用 `FindIMessageChats`、`ChatItems`、`SearchIMessages`、`IMessageActivity` 时 THEN System SHALL 按各自页上限（500 / 200 / 100）与 64,000 字符预算截断、正确折叠 2000/3000 系列 Tapback 增删、返回稳定 `nextBefore` 游标，并在拥有通讯录权限时自动填充 `people` 名称映射。
5. WHEN 调用 `FetchIMessageAttachment` 时 THEN System SHALL 校验 `(messageGuid, attachmentGuid)` 关联与真实路径严格位于 `<Messages>/Attachments/` 目录内、拒绝超过 100 MiB 或非常规文件，并将 HEIC/HEIF 自动转换为 JPEG 返回。

### 需求 2：零弹窗 macOS 权限探测与主动授权引导（`FP-093` / `FP-094`）

**用户故事：** 作为 macOS 用户，我希望系统在后台检查权限或机器人调用 `CheckIMessagePermissions` 时绝不弹出系统授权框打扰我，只在我在权限弹窗中主动点击授权时才触发系统授权或跳转系统设置。

#### 验收标准

1. WHEN 调用 `CheckIMessagePermissions` 或桌面设置页轮询权限状态 THEN System SHALL 分别探测完全磁盘访问（只读试探 `chat.db`）、自动化控制信息（只读 TCC 记录与内存观测态）与通讯录授权状态（`CNContactStore.authorizationStatusForEntityType(0)`），全过程不得弹出任何 macOS 授权对话框。
2. WHEN 用户在桌面端权限弹窗点击「允许」授权自动化或通讯录 THEN System SHALL 触发对应系统授权请求并在完成后刷新权限快照、同步心跳上报服务端；若已被系统拒绝或请求完全磁盘访问，则直接打开对应 macOS「系统设置 → 隐私与安全性」面板。

### 需求 3：macOS 通讯录查询与号码归一化（`FP-094`）

**用户故事：** 作为 macOS 用户，我希望机器人能按姓名搜索我的本机通讯录获取准确 E.164 手机号或邮箱，以便发消息前核实联系人身份。

#### 验收标准

1. WHEN 调用 `FindContacts` 且提供非空 `query` THEN System SHALL 通过 macOS Contacts 框架按姓名检索统一联系人，返回去重后的姓名、E.164 归一化电话（无法解析者归入 `unresolvedPhones`）与邮箱列表。
2. WHEN 匹配结果超过 200 条 THEN System SHALL 将返回联系人数量严格截断为 200，同时返回原始 `total` 与 `truncated: "count"` 标记。
3. WHEN 通讯录未授权 THEN System SHALL 返回明确错误，不得在消息读工具 `people` 补全路径中触发系统权限弹窗。

### 需求 4：`SendIMessage` 审批卡片、冻结交付物、重复确认与白名单（`FP-093`）

**用户故事：** 作为 macOS 用户，我希望机器人在发送短信/iMessage 前先向我出示清晰的审批卡片（含收件人、内容、冻结附件与来源 Mac），支持单次发送、将某收件人加入免确认白名单、或开启全局免确认，并防止同一消息被重复发送。

#### 验收标准

1. WHEN 机器人调用 `SendIMessage` THEN System SHALL 校验参数（`to` 为 E.164 或邮箱，或 `chatId` 为合法会话 GUID，二者互斥；正文与附件至少其一；附件 1–10 个且总计 ≤ 25 MiB），并在创建审批卡片前将附件字节冻结落盘并记录 SHA-256。
2. WHEN 来源会话为群聊（`group`）或外部私聊（`external_dm`）THEN System SHALL 将审批卡片投递到机器人的所有者私聊频道（`bot_dm`），并在工具回执中标明 `in_dm: true`。
3. WHEN 同一运行上下文重复提交相同 `SendIMessage` 请求 THEN System SHALL 返回重复确认标记（`duplicate: true`）并复用既有卡片，绝不重复创建或二次发送。
4. WHEN 目标收件人不在白名单且未开启「无需询问直接发送」THEN System SHALL 生成 `pending` 审批卡片与 `approval_requests(kind = 'imessage_send')` 记录；用户可通过卡片执行 `send`、`allow`（仅限单人 `to` 发送）、`cancel` 或 `refresh`。
5. WHEN 用户已开启全局「无需询问直接发送」或已将单人 `to` 收件人加入该 Mac 的白名单 THEN System SHALL 跳过手动点击直接执行发送，并在宿主机使用 `NativeActionReceipts` 按 `callId` 保证幂等、绝不重复发送。
6. WHEN 发送因 Mac 离线、信息开关关闭或缺少 macOS 权限未真正发出 THEN System SHALL 将卡片回退为 `pending` 并展示可操作提示；若已提交但结果不确定（如中断/超时），则结算为 `unknown` 状态并禁止自动重发。
7. WHEN 用户在桌面设置切换「使用信息（Use Messages）」开关 THEN System SHALL 清空该 Mac 的全局免确认与已允许收件人列表，确保重新开启后不会沿用旧白名单。

### 需求 5：工具契约单一真源、桥接路径白名单、非 macOS 提示与 `HostMachineGrant` 撤销（`FP-093` / `FP-094`）

**用户故事：** 作为平台维护者与企业/个人用户，我希望新增的 8 个工具严格遵循前缀缓存与单一真源规范，非 macOS 宿主机给出明确不支持提示，且撤销宿主机授权后立刻中止访问。

#### 验收标准

1. WHEN 工具接入完成 THEN System SHALL 在 `crates/botseat-core/assets/tool_contracts.json` 收录 8 个工具契约，将其纳入 `IMPLEMENTED_BUILTIN_TOOLS` 与 Worker Tier 3 `builtin` 命名空间，并从 `DEFERRED_UNSUPPORTED_TOOLS` 中移除；同 Epoch 跨轮 `tools_sha` 与 `system_sha` 保持 100% 稳定。
2. WHEN `validate_host_bridge_path` 校验宿主机桥接路径 THEN System SHALL 允许消息与通讯录桥接路径，同时继续拒绝未列入白名单的任意路径；`HostMachineCapabilities.extensions` 完整透传并持久化 `messages` 能力与权限快照。
3. WHEN 目标宿主机为非 macOS 平台（Linux / Windows）THEN System SHALL 明确返回不支持错误（`messages_platform_unsupported`），不伪造成功也不静默失败。
4. WHEN 某台宿主机的 `HostMachineGrant` 被撤销（`revoked_at IS NOT NULL`）或过期 THEN System SHALL 立即拒绝后续全部 Messages / Contacts 工具调用并返回 `403 env_host_machine_unauthorized`。

### 需求 6：Activity Panel `imessage_send` 审批类型闭环

**用户故事：** 作为用户，我希望在 Activity Panel 中也能看到待审批的 `imessage_send` 短信/iMessage 请求，并能直接批准发送或拒绝取消。

#### 验收标准

1. WHEN 存在待处理的 `SendIMessage` 审批卡片 THEN System SHALL 在 Activity Panel Bot 详情的 `approvals` 列表中投影 `kind = "imessage_send"` 项（含脱敏后的收件人、来源 Mac 与正文预览）。
2. WHEN 用户在 Activity Panel 对 `imessage_send` 审批点击「批准」或「拒绝」THEN System SHALL 复用 `MessagesSendService` 真实触发发送或取消丢弃，并同步更新聊天卡片与 `approval_requests` 状态。

### 需求 7：桌面端设置界面、权限弹窗与审批卡片

**用户故事：** 作为桌面端用户，我希望在「设置 → 你的电脑」中直观管理本机 Messages 开关、macOS 权限、免确认发送开关和已允许收件人列表，并在聊天流中直接操作 `IMessageSendCard`。

#### 验收标准

1. WHEN 用户在 macOS 桌面端打开「设置 → 你的电脑」THEN System SHALL 展示真实的 Messages 设置区（不再显示未实现占位提示）：支持切换「使用信息」、查看并打开「macOS 权限」弹窗、切换「无需询问直接发送」、展开查看并移除「已允许收件人」。
2. WHEN 聊天消息包含 `metadata.type === "imessage-send"` THEN System SHALL 渲染 `IMessageSendCard`，展示收件人姓名/句柄（或群聊）、消息气泡、附件列表、来源计算机以及 `发送` / `始终允许 <姓名>`（仅 `allowable === true` 时显示）/ `丢弃` 按钮，并在 `sending` / `sent` / `dismissed` / `failed` / `unknown` 状态间准确切换。

## 非功能需求

### 非功能需求 1：隐私与只读安全

1. WHEN 读取 `chat.db` 或 TCC 数据库时 THEN System SHALL 仅使用只读查询，禁止任何写操作，禁止在日志中打印用户消息明文、联系人列表或附件字节。
2. WHEN 开展实机验收时 THEN System SHALL 仅访问测试所需最小信息，不主动触发系统权限弹窗或向无关真实联系人发送消息。

### 非功能需求 2：确定性与前缀缓存稳定性

1. WHEN 装配模型提示词与工具契约时 THEN System SHALL 保持 `BTreeMap`/有序序列化，不向 Layer 0/1 注入动态时间或主机在线状态，确保 `spec004_2_prefix_and_parity` 与服务端路由 Parity 守卫全部通过。

### 非功能需求 3：分层依赖与工程质量

1. WHEN 编译整个 Workspace 时 THEN `botseat-core` SHALL 保持零 IO、零数据库、零平台 API 依赖，平台相关调用仅存在于 `botseat-host-bridge` 与 `apps/desktop/src-tauri`；所有代码须通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、临时 PG17 集成测试与前端类型/单测检查。

## 成功定义

- 8 个工具从 `DEFERRED_UNSUPPORTED_TOOLS` 移除并实现端到端路由与 PG17 / 宿主桥接测试覆盖。
- `attributedBody` 解码、跨版本 `chat.db` 适配、`FindContacts` 200 上限、`SendIMessage` 审批/冻结交付物/重复确认/白名单、`HostMachineGrant` 撤销与非 macOS 错误路径均有自动化测试验证。
- 实机 macOS 验收记录完整沉淀于 `specs/013.2-macOS信息与通讯录桥接/docs/20261225-实机端到端验收记录.md`，明确列出 PASS、BLOCKED 与未验证项，准备移交独立 Agent 复核。
