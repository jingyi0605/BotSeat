# 需求文档 - 邮件收发与钉钉工作区

状态：Active

## 简介

在 `Spec 010` 完成插件基础设施后，`FP-074` 仍有两项关键原生连接能力未与 `OutcomeGo`（`0f9a819b8`）对齐：

1. **邮箱插件（`email`）**：当前仅支持通过 `SMTP_GATEWAY_URL` 转发 HTTP 请求，缺少原生 IMAP/SMTP over TLS 客户端、收件箱线程检索、会话与附件读取、连接登录探活、Bot 侧 `DraftExternalMessage` 内部工具接线，以及新邮件轮询到 `AutomationQueueHandler` 唤醒 Bot 的闭环（当前内置邮箱连接既未被轮询，`plugin_event_routine` 队列任务也会被消费者静默忽略）。
2. **钉钉个人工作区（`dingtalk-workspace`）**：当前仅有占位清单与 `botseat-computer` 的 echo 占位路由，缺少真实 `v1.0.68` 上游资产与脚本、Computer 端 `DingTalkRuntime`、Server 端 `/api/plugins/dingtalk-workspace/runtime` 路由以及桌面端设置与交互式设备流授权面板。

本 Spec 旨在一次性打通这两条端到端真实业务链路，使 Bot 与主人无需借助任何外部 HTTP 代理即可稳定使用原生邮箱和钉钉个人工作区。

## 术语表

- **System**：BotSeat（`botseat-rs`）完整系统，包含 `botseat-core`、`botseat-plugins`、`botseat-server`、`botseat-worker`、`botseat-computer` 与桌面端 `apps/desktop`。
- **Owner（主人）**：当前空间的登录用户，也是邮箱连接和 Bot 的唯一所有者。
- **DMARC/DKIM 发件人核验**：仅读取邮件最顶部一条 `Authentication-Results` 头的校验逻辑；`dmarc=pass` 判定通过，无明确 DMARC 裁决或为 `none`/`temperror`/`neutral` 时接受与 `From` 域宽松对齐的 `dkim=pass`。
- **审核外发（Reviewed Send）**：Bot 通过内置 `DraftExternalMessage` 工具创建 `external-draft` 审核卡片，主人在单聊审阅确认（或命中主人白名单/免审策略）后，服务端执行发前二次账号校验并经 `send_reviewed_email` 发信的流程。
- **DWS**：钉钉官方 `dingtalk-workspace-cli`（锁定版本 `v1.0.68`），运行在 Bot Computer 上，凭据与登录态归属所在 Computer。

## 范围说明

### In Scope

- `email` 插件清单与本地化、`email-mailbox` 技能同步、Bot 可见只读邮件工具（`ListEmailInboxes`、`SearchEmailThreads`、`ReadEmailThread`、`ReadEmailAttachment`）及兼容别名（`search_mail`、`read_mail`、`create_draft`）。
- 纯 Rust 原生 IMAP/SMTP over TLS & STARTTLS（及本地明文桥接 `imap://`/`smtp://`）协议实现、服务商自动探测、线程聚合、MIME 解析与附件提取、非 Gmail 自动 IMAP APPEND 到已发送文件夹。
- 邮箱连接 `connect`/`test` 真实 IMAP 登录探活与密码脱敏错误处理。
- 完整保留主人 DMARC/DKIM 检查与审核外发流程（含内置 `DraftExternalMessage` 工具 Tier 3 接线、创建前校验、发送前二次账号核验、幂等 `callId` 与 180 秒 `unknown` 收敛）。
- 新邮件轮询（`poll_new_mail`）在 Worker 中驱动内置 `email` 连接，基于 `UIDVALIDITY + UIDNEXT` 去重且防历史风暴、跳过自发邮件防环路，匹配 `email` 例程触发器并真实唤醒 Bot 执行例程。
- `dingtalk-workspace` 插件完整清单、真实 `v1.0.68` 上游资产与双技能（`dingtalk-setup`、`dingtalk-workspace`）、8 条使用示例（`usageTips`）。
- `botseat-computer` 真实 `DingTalkRuntime`（`POST /v1/dingtalk`）、`botseat-server` `GET/POST /api/plugins/dingtalk-workspace/runtime`（含 `/api/v0/` 别名）、桌面端 `DingTalkWorkspacePanel` 设置与交互授权 UI。
- 同步更新 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 中的 `FP-074`。

### Out of Scope

- Microsoft Outlook.com / Microsoft 365 OAuth 邮件接入（沿用原版策略，自动识别并返回明确不支持应用密码的提示）。
- 钉钉企业应用 Bot Stream 协议改造（`dingtalk-bot` 保持现有行为不受影响）。
- 除 `email` 与 `dingtalk-workspace` 外的其他通知/存储连接器重构。

## 需求

### 需求 1：原生 IMAP / SMTP 邮箱连接与服务商探测

**用户故事：** 作为 Bot 主人，我希望只需输入邮箱地址和应用密码即可安全连接支持 IMAP/SMTP 的邮箱，而无需搭建额外的 HTTP 邮件网关。

#### 验收标准

1. WHEN 用户将 `IMAP_SERVER` 或 `SMTP_SERVER` 设为 `auto`（或留空）时 THEN System SHALL 按「内置已知服务商表 → 域名 MX 记录 → Thunderbird ISPDB」顺序自动识别 IMAP/SMTP 主机与端口，并对 Outlook.com/Microsoft 365 与 Proton Mail 返回明确可操作提示。
2. WHEN 用户填写自定义服务器地址（`host`、`host:port`、`imaps://`、`imap://`、`smtps://`、`smtp://`）时 THEN System SHALL 正确推导隐式 TLS（993/465）、STARTTLS（587/143）或本地桥接明文模式。
3. WHEN 用户点击连接（`POST /api/plugin-connections/{id}/connect`）或测试邮箱连接时 THEN System SHALL 发起真实 IMAP 登录与 `INBOX` 状态探活；密码错误或不可达时标记错误态且错误信息中绝不泄露 `EMAIL_PASSWORD`。
4. WHEN 兼容已有测试配置了 HTTP `SMTP_GATEWAY_URL` 时 THEN System SHALL 保留 HTTP 网关回退路径，不破坏既有测试与行为。

### 需求 2：邮件检索、线程阅读、附件处理与 DMARC 主人校验

**用户故事：** 作为 Bot，我希望能安全地列出已连接邮箱、检索对话线程、阅读完整邮件与附件，并准确区分来自主人还是外部的邮件。

#### 验收标准

1. WHEN Bot 调用邮箱连接器工具时 THEN System SHALL 暴露只读工具 `ListEmailInboxes`、`SearchEmailThreads`、`ReadEmailThread`、`ReadEmailAttachment`（且对 `search_mail`/`read_mail`/`create_draft` 保持分发兼容），同时严格通过 `host_only` 隐藏 `send_reviewed_email` 与 `poll_new_mail`。
2. WHEN Bot 调用 `SearchEmailThreads` 时 THEN System SHALL 在 `ALL`（存在 `\All` 特殊文件夹时）或 `INBOX` + `SENT` 范围内检索，支持 `query`、`inbox_email`、`from_address`、`after`、`before`、`limit`（默认 10、上限 25）与 `mode`（`hybrid`/`keyword`/`semantic`），按线程聚合返回最新活跃与最佳匹配结果。
3. WHEN Bot 调用 `ReadEmailThread` 时 THEN System SHALL 使用 `BODY.PEEK[]`（不将未读邮件标为已读）按时间正序解析线程内每封邮件，提取正文（无纯文本时剥离 HTML 标签）、附件清单（含内联图片 `attachment_id`）及 `Sender:` 信任横幅。
4. WHEN 收到邮件的 `From` 地址位于 `OWNER_ADDRESSES` 中且最顶部 `Authentication-Results` 通过 DMARC 校验（或无明确 DMARC 裁决时通过宽松对齐 DKIM 校验）时 THEN System SHALL 标记为 `Sender: your owner, authenticated from their account address.`；否则一律标记为外部发件人。
5. WHEN Bot 调用 `ReadEmailAttachment` 时 THEN System SHALL 对文本类附件（`text/*`、`json`、`xml`、`csv`、`ics`、`yaml` 等）内联返回最多 32 KiB 文本；对 ≤ 25 MiB 的二进制附件落盘至安全附件目录并返回路径；对 > 25 MiB 附件明确返回已跳过提示。

### 需求 3：审核外发与二次账号核验（`DraftExternalMessage` + 原生 SMTP）

**用户故事：** 作为 Bot 主人，我希望 Bot 发出的每封外部邮件都经过可编辑审核卡片（或我明确配置的白名单例外），并在真正发送前再次核验账号身份。

#### 验收标准

1. WHEN Bot 在前台会话需要发信或回复邮件时 THEN System SHALL 通过 Tier 3 内置工具 `DraftExternalMessage`（遵循 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`，从 `ToolContractRegistry::global()` 读取单一真源）发起创建草稿卡片请求，并在创建前完成首次路由与发件账号校验（`from` 必须匹配连接账号地址，回复时校验 `replyToMessageId` 存在）。
2. WHEN 主人确认发送草稿卡片或命中免审/白名单例外自动发送时 THEN System SHALL 在真正调用发信前执行**第二次账号核验**，解密连接凭据后通过原生 SMTP（隐式 TLS / STARTTLS / 本地桥接）组装并投递 RFC 5322 邮件（支持 `to`、`cc`、`subject`、`body`、`html`、`In-Reply-To`/`References`、`forwardMessageId`、`attachments`），并在非 Gmail 服务器上自动将发件副本 APPEND 至 `\Sent` 文件夹。
3. WHEN 草稿发送发生超时、重试或重复点击时 THEN System SHALL 通过 `draft-send:<message_id>:send` 幂等键和 180 秒 `sending -> unknown` 收敛机制保证绝不重复发信。
4. WHEN Bot 通过连接器调用 `create_draft` 时 THEN System SHALL 经 IMAP 将草稿存入邮箱 `\Drafts` 文件夹（或显式 HTTP 网关）并附加 `CONNECTOR_DRAFT_REMINDER_XML`。

### 需求 4：新邮件去重事件与例程自动唤醒

**用户故事：** 作为 Bot 主人，我希望配置了邮箱触发器的例程在收到新邮件后自动去重触发并唤醒对应 Bot，而不会因历史邮件、重复轮询或自发邮件引发风暴。

#### 验收标准

1. WHEN Worker 执行周期性 `Spec010BackgroundCoordinator` 扫描时 THEN System SHALL 支持对原生内置 `email` 连接调用 `poll_new_mail`（遵守 60 秒间隔与 DB 时钟租约互斥），不要求配置 HTTP MCP URL。
2. WHEN 邮箱首次轮询、更换邮箱账号或 `UIDVALIDITY` 发生变化时 THEN System SHALL 仅记录当前 `{mailbox, uidValidity, uidNext}` 基线游标而不触发任何历史邮件事件；当收到发件人等于邮箱自身地址的邮件时直接跳过以防邮件死循环。
3. WHEN 轮询发现新邮件时 THEN System SHALL 生成不可伪造的命名空间事件 ID `plugin:email:<connection_id>:<address>:<uidValidity>:<uid>`，用 `<email_received>`（转义 `<` 并带不可信外部数据声明）包裹事件文本，匹配所有已启用的 `email` 触发器例程（校验 `inbox`、可选 `from` 列表与默认 `requireAuthPass = true`）。
4. WHEN 事件命中例程时 THEN System SHALL 借助 `routine:<routine_id>:<event_id>` 幂等去重创建 `routine_executions` 记录并入队 `JobQueueName::Automation`（`kind = "routine_execution"`），由 `AutomationQueueHandler` 真实调用 `BotRunExecutor` 唤醒目标 Bot；且仅在全部分发成功后推进 `event_cursor`。

### 需求 5：钉钉个人工作区（`dingtalk-workspace` / `dws`）全栈实现

**用户故事：** 作为 Bot 主人，我希望在插件市场启用钉钉工作区后，能一键在 Bot Computer 上安装/升级固定版本 `dws`、在界面中完成浏览器扫码与权限范围授权，并让 Bot 直接通过技能操作我的钉钉待办、消息、钉盘和文档。

#### 验收标准

1. WHEN 系统加载内置插件目录或安装 `dingtalk-workspace` 时 THEN System SHALL 提供完整 `v1.1.0` 清单、真实 `v1.0.68` 四平台 SHA-256 资产清单、`dingtalk-setup`（含全部 7 个 shell 脚本）与 `dingtalk-workspace`（含 3 份参考文档）两个技能并同步至 `saved_skills`，以及 8 条中英文 `usageTips`。
2. WHEN Server 收到 `GET` 或 `POST /api/plugins/dingtalk-workspace/runtime`（含 `/api/v0/` 别名）时 THEN System SHALL 校验插件已安装、企业策略放行与动作入参合法性（`install | upgrade | authenticate | cancel | respond`），携带包脚本文件转发至目标 Bot Computer `POST /v1/dingtalk`，并将不可达/运行错误映射为结构化 API 错误。
3. WHEN Bot Computer 收到 `POST /v1/dingtalk` 时 THEN System SHALL 由真实 `DingTalkRuntime` 解包脚本并执行状态检查（安装态、版本号、`auth status --readonly`、在线升级检查）或异步操作（单操作并发锁、ANSI 清理、设备流/PAT 授权 URL 与 `XXXX-XXXX` 验证码提取、交互式 `scope`/`domains` 菜单解析与 stdin 回写、取消进程组终止、组织未开通 CLI 权限识别及凭据脱敏）。
4. WHEN 用户在桌面端打开已安装的「钉钉工作区」插件详情页时 THEN System SHALL 渲染 `DingTalkWorkspacePanel`（连接状态、版本与最新稳定版、已登录账号、安装/升级/授权/重连/刷新/取消按钮、运行期 2 秒轮询与窗口聚焦刷新、自动打开授权页与可复制验证码、单选 scope / 多选 domains 交互表单、组织未开通 CLI 指引横幅）及可点击填入主 Bot 对话框（不自动发送）的 `usageTips` 列表。

### 需求 6：特性矩阵回写、质量门禁与诚实实机验收

**用户故事：** 作为工程负责人，我希望所有代码改动都经过严格自动化校验、独立 Agent 复核和真实环境业务验收，绝不出现伪造成功。

#### 验收标准

1. WHEN 代码实现完成时 THEN System SHALL 通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、临时容器 PG17 集成测试（`bash scripts/test-db.sh`）、`spec004_2` 工具 Parity 与前缀稳定性测试，以及前端 `tsc --noEmit` 和 `vitest`。
2. WHEN 所有自动化测试通过后 THEN System SHALL 接受独立 Agent 复核（最多 2 轮复核与整改），并同步更新 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 的 `FP-074`。
3. WHEN 进入实机业务验收阶段时 THEN System SHALL 使用用户提供的真实邮箱与真实钉钉工作区逐项实测并落盘验收记录；若用户尚未提供账号，则在验收记录与最终汇报中明确标注实机项为 `BLOCKED` 与具体未验证内容。

## 非功能需求

### 非功能需求 1：性能与资源控制

1. 每次 IMAP/SMTP 操作采用短连接与显式超时（连接 20 秒、读写 60 秒），不在进程内堆积僵尸长连接。
2. 邮件搜索候选集上限 200 封、单次新邮件轮询事件上限 50 条、文本附件返回上限 32 KiB、二进制附件落盘上限 25 MiB。
3. DWS 状态检查在 5 秒内命中缓存（非 `force` 且无运行中操作），异步命令输出缓冲区上限 512 KiB。

### 非功能需求 2：安全与隔离

1. 严禁在日志、错误响应或聊天输出中泄露 `EMAIL_PASSWORD`、DWS Access/Refresh Token、AppSecret 或授权 URL 中的敏感凭据。
2. `send_reviewed_email`、`poll_new_mail` 保持 `host_only = true`，绝不出现在 Bot 可见工具清单中。
3. 新增内置工具 `DraftExternalMessage` 严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`，归入 Tier 3，不改变同 Epoch 顶层 `tools` 字节指纹，不对子代理或后台例程开放。

### 非功能需求 3：向后兼容

1. 保留 `botseat-plugins` 中 `EmailConnectorClient`、`EmailDraftPayload`、`CONNECTOR_DRAFT_REMINDER_XML` 及 HTTP `SMTP_GATEWAY_URL` 兼容路径，不破坏既有单测与集成测试。
2. `botseat-core` 保持纯领域零 IO 依赖；所有协议依赖仅新增于 `botseat-plugins`。
