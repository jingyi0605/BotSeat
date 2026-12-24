# 设计文档 - 邮件收发与钉钉工作区

状态：Active

## 1. 概述

### 1.1 目标

- 以纯 Rust 原生方式实现 IMAP/SMTP over TLS & STARTTLS 完整收发引擎，彻底消除 `email` 插件对 HTTP 网关的依赖。
- 打通「Bot `DraftExternalMessage` → 审核卡片 → 发前二次账号核验 → 原生 SMTP 投递 + IMAP 已发送存档」与「Worker 定时轮询 `poll_new_mail` → 去重事件 → `AutomationQueueHandler` → 唤醒 Bot」两条核心业务链路。
- 端到端还原 `OutcomeGo` 钉钉个人工作区（`dingtalk-workspace` / `dws`）架构：插件真实资产嵌入、Computer 侧 `DingTalkRuntime`、Server 侧 `/api/plugins/dingtalk-workspace/runtime` 与桌面端设置及设备流交互授权界面。

### 1.2 覆盖需求

- `requirements.md` 需求 1 ～ 需求 6 与非功能需求 1 ～ 3。

### 1.3 技术约束

- **后端协议依赖**（全部新增于 `Cargo.toml` / `crates/botseat-plugins/Cargo.toml`，严格满足 `deny.toml` 许可与 `rustls 0.23` + `ring` 单一 TLS 栈）：
  - `async-imap = { version = "0.12", default-features = false, features = ["runtime-tokio"] }`（`MIT OR Apache-2.0`）
  - `lettre = { version = "0.11", default-features = false, features = ["tokio1", "tokio1-rustls-tls", "smtp-transport", "builder", "hostname"] }`（`MIT`）
  - `mail-parser = { version = "0.11", features = ["full_encoding"] }`（`Apache-2.0 OR MIT`）
  - `tokio-rustls`、`rustls`、`webpki-roots`、`reqwest` 复用工作区既有版本。
- **工具注入红线**：严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`；`DraftExternalMessage` 从 `ToolContractRegistry::global()` 读取静态契约，归入 Tier 3 `builtin`，零动态字段注入。
- **数据库**：零新增表结构；复用 `plugin_connections`、`plugin_installations`、`saved_skills`、`routines`、`routine_executions`、`job_queue`、`channel_messages`、`approval_requests`、`plugin_invocations`。
- **前端**：React + TypeScript + Tailwind（`apps/desktop`），完整支持 `zh-CN` / `en-US` 双语。

---

## 2. 架构

### 2.1 整体架构图

```mermaid
flowchart LR
    subgraph Desktop["桌面端 apps/desktop"]
        DraftCard["external-draft 审核卡片"]
        DTUI["DingTalkWorkspacePanel + usageTips"]
    end

    subgraph Server["botseat-server"]
        ConnAPI["/api/plugin-connections/*\nconnect/test/invoke"]
        DraftAPI["/api/external-drafts\n/api/channel-messages/:id/external-draft\n内部工具 DraftExternalMessage"]
        DTRoute["/api/plugins/dingtalk-workspace/runtime"]
    end

    subgraph Worker["botseat-worker"]
        Coord["Spec010BackgroundCoordinator\n(BuiltinConnectorMcpTransport)"]
        Poller["PluginEventPoller\n(email + plugin 触发器)"]
        AutoQ["AutomationQueueHandler\n-> BotRunExecutor"]
    end

    subgraph Plugins["botseat-plugins"]
        EmailEng["connectors/email/\nsettings + auth + mailbox\n(async-imap + lettre + mail-parser)"]
        DTAssets["plugins/dingtalk-workspace/\n真实 v1.0.68 资产与脚本"]
    end

    subgraph Computer["botseat-computer"]
        DTRuntime["DingTalkRuntime\nPOST /v1/dingtalk\n(dws CLI & 凭据留在本机)"]
    end

    DraftCard <--> DraftAPI
    DTUI <--> DTRoute
    ConnAPI --> EmailEng
    DraftAPI --> EmailEng
    Coord --> Poller --> AutoQ
    Coord --> EmailEng
    DTRoute --> DTAssets
    DTRoute --> DTRuntime
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-plugins/src/connectors/email/` | 服务商探测、Endpoint 解析、DMARC/DKIM 头校验、原生 IMAP/SMTP 会话、搜索/读线程/读附件/存草稿/审核发信/轮询新邮件 | 邮箱配置 `values` + 解密 `secrets` + 工具参数 | 结构化文本/JSON 结果、新邮件事件与游标 |
| `crates/botseat-plugins/src/connectors/dispatcher.rs` | 统一分发内置 `email` 工具（含新工具名与旧别名） | `plugin_key`, `tool_name`, `args`, `values`, `secrets` | JSON 结果或脱敏 `CoreError` |
| `crates/botseat-server/src/plugins/connections.rs` | 邮箱 `connect`/`test` 真机探活、脱敏错误落库 | 连接 ID、用户鉴权 | `Ready` / `Error` 状态更新 |
| `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs` | 审核草稿创建前校验、卡片状态机、发前二次账号核验、解密凭据调用原生 SMTP | `CreateExternalDraftRequest` / 卡片动作 | 卡片元数据与投递回执 |
| `crates/botseat-server/src/spec005/internal_tools.rs` | 内部工具 `DraftExternalMessage` 路由，解析 `providerIdentifier` 并委托 `create_external_draft` | Bot 内部工具调用参数 | 审核卡片或自动发信回执 |
| `crates/botseat-worker/src/plugins/event_poller.rs` & `runtime_bridge.rs` | 通过内置连接器适配器轮询 `email` 连接、匹配 `email`/`plugin` 触发器、去重创建 `routine_executions` 并入队 `routine_execution` | 就绪连接列表、启用的事件例程 | `Automation` 队列任务与游标推进 |
| `crates/botseat-plugins/plugins/dingtalk-workspace/` | 嵌入真实 `v1.0.68` 脚本、技能、参考文档、许可证与多语言文案 | 编译期 `include_str!` | `PluginManifest` 与 `packageFiles` |
| `crates/botseat-computer/src/dingtalk.rs` | `DingTalkRuntime`：脚本解包、只读状态探测、单并发异步 `install`/`upgrade`/`authenticate`/`cancel`/`respond` | `/v1/dingtalk` 请求与 `packageFiles` | `DingTalkStatus` JSON 快照 |
| `crates/botseat-server/src/plugins/dingtalk.rs` | `GET/POST /api/plugins/dingtalk-workspace/runtime` 鉴权、参数校验、转发至目标 Computer | HTTP 请求 + 安装清单 | `DingTalkStatus` JSON |
| `apps/desktop/src/features/plugins/DingTalkWorkspacePanel.tsx` | 钉钉工作区安装/升级/授权/交互选择 UI 与 `usageTips` 快捷填入 | `DingTalkStatus` & 用户点击 | 桌面端交互状态与对话框填充 |

---

## 3. 原生邮件引擎详细设计

覆盖需求：1、2、3、4。

### 3.1 配置与服务商探测（`connectors/email/settings.rs`）

1. **`MailEndpoint` 解析**：
   - `imaps://host[:port]` → `secure = true, starttls = false`，默认端口 `993`。
   - `imap://host[:port]` → `secure = false, starttls = false`（本地桥接或测试服务器，若服务端支持 STARTTLS 可选升级，不支持则允许明文）。
   - `smtps://host[:port]` → `secure = true, starttls = false`，默认端口 `465`。
   - `smtp://host[:port]` → `secure = false, starttls = false`（本地桥接或测试服务器）。
   - 裸 `host` 或 `host:port`：端口 `993`/`465` 启用隐式 TLS；其他端口（如 `587`/`143`）启用 `STARTTLS`（必填 TLS）。
2. **自动探测顺序（`IMAP_SERVER`/`SMTP_SERVER == "auto"` 或为空）**：
   - **内置服务商表**：覆盖 Gmail / Google Workspace、iCloud、Fastmail、Yahoo、AOL、Zoho、Purelymail，并补充国内常见邮箱（QQ 邮箱、腾讯企业邮、网易 163/126、阿里企业邮）。
   - **不支持应用密码提示**：Outlook.com / Hotmail / Live / MSN（及其 MX `outlook.com`/`protection.outlook.com`）明确提示 Microsoft 仅支持 OAuth；Proton Mail 明确提示需配置 Proton Mail Bridge 地址。
   - **MX 记录查询**：通过 `MailServerLookup` trait（默认使用 `reqwest` 查询标准 DoH `cloudflare-dns.com/dns-query` 并在失败时回退 `dns.google/resolve`，单元测试可注入 mock）解析 MX 主机并回查服务商表与不支持表。
   - **Thunderbird ISPDB**：`GET https://autoconfig.thunderbird.net/v1.1/<domain>` 解析首个带 `SSL`/`STARTTLS` 的 IMAP/SMTP 条目。
3. **环境变量与配置键**：
   - `EMAIL_ADDRESS`（必填）、`EMAIL_PASSWORD`（必填，secret）、`EMAIL_USERNAME`（默认 `auto` = `EMAIL_ADDRESS`）、`IMAP_SERVER`（默认 `auto`）、`SMTP_SERVER`（默认 `auto`）、`OWNER_ADDRESSES`（默认 `none`，逗号/空格/分号分隔并去重校验邮箱格式）。

### 3.2 DMARC / DKIM 发件人核验（`connectors/email/auth.rs`）

完整对齐 `OutcomeGo/packages/plugins/email/connector/authentication.ts`：

1. 展开 RFC 5322 折叠头（`\r?\n[ \t]+` → 空格），按原文从上到下提取全部 `Authentication-Results`。
2. **仅采信最顶部第 1 条** `Authentication-Results`（由收件方邮件服务器在投递时插入，防止发件人伪造下方头）。
3. 按 `;` 分割去除首段 authserv-id 后：
   - 若存在 `dmarc=`：`dmarc=pass` 直接返回 `true`；若非 `none`/`temperror`/`neutral`（即 `fail`/`permerror` 等）直接返回 `false`。
   - 否则检查是否存在 `dkim=pass` 且 `header.d=` 或 `header.i=` 与 `From` 域名满足宽松对齐（相等或互为子域）。
4. 主人判定：`from_lower` 命中 `settings.owners` **且** `sender_authenticated(raw_headers, from_lower) == true` 时输出 `OWNER_SENDER`，否则输出 `EXTERNAL_SENDER`。

### 3.3 原生 IMAP / SMTP 核心能力（`connectors/email/mailbox.rs`）

1. **传输抽象（`ImapStream`）**：
   - 使用统一枚举封装 `Plain(TcpStream)` 与 `Tls(tokio_rustls::client::TlsStream<TcpStream>)`（实现 `AsyncRead + AsyncWrite + Unpin`），构建 `async_imap::Client`。
   - 连接超时 20 秒、读写超时 60 秒；所有错误信息统一经 `redact_text(&msg, &[&password])` 脱敏。
   - 隐式 TLS：直接 `TlsConnector::connect(server_name, tcp)`；`STARTTLS`：先明文握手并执行 `STARTTLS`，收到 OK 后原地升级为 `TlsStream`。
2. **目录解析与线程聚类**：
   - 通过 `LIST "" "*"` 识别特殊用途标记 `\All`（Gmail 等）与 `\Sent`、`\Drafts`；会话检索范围优先 `ALL`，否则 `INBOX` + `SENT`。
   - 消息标识采用 `<FOLDER>:<UID>`（如 `INBOX:42`、`SENT:7`、`ALL:9`），附件标识采用 `<FOLDER>:<UID>:<INDEX>`。
   - 线程根 ID：优先 `References` 首个 `<msg-id>` → `In-Reply-To` 首个 `<msg-id>` → 自身 `Message-ID`；`thread_id` 取线程中最旧成员的 `<FOLDER>:<UID>`。
3. **工具矩阵（Bot 可见 vs 宿主专属）**：

| 工具名 | 可见性 | 行为说明 |
| --- | --- | --- |
| `ListEmailInboxes` | Bot 只读 | 返回当前连接邮箱地址、探测来源及用于 `DraftExternalMessage` 的 `providerIdentifier` 提示 |
| `SearchEmailThreads` | Bot 只读 | 按 `query`、`inbox_email`、`from_address`、`after`、`before`、`limit`（默认 10、上限 25）、`mode`（`hybrid`/`keyword`/`semantic`）搜索并按线程汇总 |
| `ReadEmailThread` | Bot 只读 | `BODY.PEEK[]` 读取完整会话（不标已读），支持 `max_messages`（默认 20、上限 50）与 `body_max_chars`（默认 4000、上限 50000），附带 `Sender:` 横幅与附件列表 |
| `ReadEmailAttachment` | Bot 只读 | 文本类 MIME 内联返回（32 KiB 截断）；二进制 ≤ 25 MiB 落盘到 `EMAIL_ATTACHMENTS_DIR/<addr>/`（不可写时回退系统临时目录）；> 25 MiB 返回跳过说明 |
| `search_mail` / `read_mail` | 分发别名 | 兼容旧调用，内部委托 `SearchEmailThreads` / `ReadEmailThread` |
| `create_draft` | 兼容写工具 | 通过原生 IMAP `APPEND` 写入 `\Drafts` 文件夹（若显式配置 HTTP `IMAP_DRAFT_URL`/`SMTP_GATEWAY_URL` 则走兼容网关），附带 `CONNECTOR_DRAFT_REMINDER_XML` |
| `send_reviewed_email` | **Host-Only** | `action = "verify"` 校验 `from`、回复目标存在或转发上下文；`action = "send"` 通过 `lettre` 组装 RFC 5322（含 `cc`/`html`/`In-Reply-To`/`References`/`attachments`）并经原生 SMTP 投递，非 Gmail 自动 IMAP APPEND 到 `\Sent` |
| `poll_new_mail` | **Host-Only** | 基于 `INBOX` `UIDVALIDITY` + `UIDNEXT` 增量拉取新邮件，首轮/换号/UIDVALIDITY 变更只写基线；跳过自发邮件；单次上限 50 封 |

### 3.4 审核外发与 `DraftExternalMessage` 接线

1. **工具契约注册**（遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`）：
   - `crates/botseat-core/src/tool_contracts.rs`：`DraftExternalMessage` 加入 `IMPLEMENTED_BUILTIN_TOOLS`（归属 Tier 3 `builtin`，不加入 `READ_ONLY_SAFE_TOOLS`）。
   - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`：前台非子代理、非后台例程会话中通过 `push_builtin("DraftExternalMessage")` 暴露。
   - `crates/botseat-core/src/subagent/dispatch.rs` 已将 `DraftExternalMessage` 标为 `parent_only`。
2. **服务端执行路径**：
   - `crates/botseat-server/src/spec005/internal_tools.rs` 新增 `"DraftExternalMessage"` 分支：
     - 校验 `platform == "email"`，按 `providerIdentifier` 解析连接（支持连接 UUID、`plugin_key` 或 `account_label`），校验所有者与 `Ready` 状态。
     - 组装 `CreateExternalDraftRequest`（含 `from`、`to`、`cc`、`subject`、`body`、`html`/`htmlBody`、`replyToMessageId`、`forwardMessageId`、`attachments`、`waitForReview`），调用共享 `create_external_draft_core`。
   - `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`：
     - 创建前首次调用 `verify_email_draft`（校验 `from == EMAIL_ADDRESS`；原生模式下若含 `replyToMessageId` 通过 IMAP 验证原邮件存在）。
     - 发送前（无论是人工点 Send 还是白名单/免审自动发）执行**第二次账号核验**：重新加载并解密连接配置与密钥、再次校验连接状态与 `from == EMAIL_ADDRESS`、写入幂等 `plugin_invocations(call_id = "draft-send:<mid>:send")`，然后调用原生 SMTP 发送（或兼容 HTTP 网关）。

### 3.5 新邮件去重事件与例程唤醒闭环

1. **内置连接轮询接入（`runtime_bridge.rs`）**：
   - 新增 `BuiltinConnectorMcpTransport`（实现 `McpTransport` trait），在 `call_tool` 中直接调用 `dispatch_builtin_connector_tool`。
   - 在 `Spec010BackgroundCoordinator::run_periodic_pass` 中：当 `conn` 没有 HTTP MCP URL 但 `conn_def.events` 存在且 `conn.plugin_key == "email"` 时，使用 `BuiltinConnectorMcpTransport` 调用 `event_poller.poll_connection_once`，并按 `ev_def.interval_seconds`（默认 60 秒）基于内存/配置时间戳节流，避免高频重复连 IMAP。
2. **通用事件轮询器升级（`event_poller.rs`）**：
   - 游标持久化支持任意 JSON `Value`（字符串或 `{mailbox, uidValidity, uidNext}` 对象），回写至 `plugin_connections.config["event_cursor"]`。
   - 新增 `EmailEventTriggerConfig` 解析与匹配（`type == "email"`）：
     - `inbox`（必填，大小写不敏感匹配事件 `channel` / 连接 `EMAIL_ADDRESS`）；
     - `from`（可选数组，非空时要求 `actor` 命中）；
     - `requireAuthPass`（可选布尔，默认 `true`；为 `true` 时要求 `authenticatedUser == true`）。
   - `email` 源使用 `<email_received>` 包裹文本（转义 `<` 并附不可信数据提示）；`plugin` 源继续使用 `<plugin_event>`。
   - **修复任务入队与唤醒断层**：
     - 匹配到例程后，在事务内先通过 `dedupe_key = "routine:<routine_id>:<namespaced_event_id>"` 做幂等防重（仅当成功入队 `job_queue` 时才插入 `routine_executions` 记录，或先查重后同事务插入 `routine_executions` 与 `job_queue`）。
     - `job_queue` 载荷统一使用 `"kind": "routine_execution"`、`"routineId"`、`"executionId"`、`"eventPayload": { "eventId", "source", "promptBlock", ... }`，确保 `AutomationQueueHandler` 真实执行 `execute_routine_turn` 唤醒 Bot。
   - `botseat-server/src/spec005/routines.rs` 与 `internal_tools.rs` 校验 `UpdateRoutine` 保存 `type = "email"` 触发器（保持与 `schedule_kind = 'event'` 兼容）。

---

## 4. 钉钉工作区（`dingtalk-workspace` / `dws`）详细设计

覆盖需求：5。

### 4.1 上游资产与清单嵌入

- 将 `OutcomeGo/packages/plugins/dingtalk-workspace` 的真实资产同步至 `crates/botseat-plugins/plugins/dingtalk-workspace/`：
  - `20261115-上游资产清单.json`、`LICENSE`、`NOTICE`、`locales/zh-CN.json`
  - `skills/dingtalk-setup/SKILL.md` 及 7 个脚本（`ensure-dws.sh`、`dws.sh`、`dws-status.sh`、`dws-upgrade.sh`、`dws-logout.sh`、`dws-auth-export.sh`、`dws-auth-import.sh`）
  - `skills/dingtalk-workspace/SKILL.md` 及 3 份参考文档（`20261115-待办操作.md`、`20261115-消息操作.md`、`20261115-文档操作.md`）
- 同步 `OutcomeGo/packages/plugins/email/skills/email-mailbox/SKILL.md` 到 `crates/botseat-plugins/plugins/email/skills/email-mailbox/SKILL.md`。
- 在 `PluginManifest` 中增加可选字段（向后兼容 `#[serde(default, skip_serializing_if = "Vec::is_empty")]`）：
  - `usage_tips: Vec<PluginUsageTip>`（含 `title`、`prompt` 及中英文 i18n）
  - `installation_steps: Vec<String>`
- 提供 `builtin_plugin_package_files(plugin_key: &str) -> BTreeMap<String, String>`（编译期 `include_str!`），供 Server `/api/plugins/dingtalk-workspace/runtime` 与 `/api/plugins/{key}/package` 读取完整脚本文件集合。
- 更新 `catalog.rs` 中 `dingtalk-workspace` 的 `version = "1.1.0"`、四平台 `v1.0.68` 真实 `runtime_assets`（官方 GitHub Release URL + 真实 SHA-256）、两个完整技能和 8 条 `usage_tips`。

### 4.2 Bot Computer 侧 `DingTalkRuntime`（`crates/botseat-computer/src/dingtalk.rs`）

完整对标 `OutcomeGo/apps/computer/src/dingtalk.ts`：

- **数据结构**：
  - `DingTalkStatus`：`computer`（`"bot"`）、`installed`、`version`、`connection`（`"connected" | "disconnected" | "unknown"`）、`latestVersion`、`updateAvailable`、`updateCheck`（`"current" | "available" | "unavailable"`）、`account?: { userName, corpName }`、`error?`、`updateError?`、`operation?`。
  - `DingTalkOperation`：`id`、`kind`（`"install" | "upgrade" | "authenticate"`）、`status`（`"running" | "succeeded" | "failed" | "cancelled"`）、`authorization?: { url, userCode, stage: "device" | "pat" }`、`prompt?: { id, kind: "scope" | "domains", options: [{ value, label, selected }] }`、`organizationAccess?: { code: "cli_access_required", documentationUrl }`、`error?`。
  - `DingTalkActionInput`：`action`（`"install" | "upgrade" | "authenticate" | "cancel" | "respond"`）、`operationId?`、`promptId?`、`values?`。
- **关键行为**：
  - `scripts(packageFiles)`：校验每个相对路径无 `..` / 绝对路径，写入 `<workspace_root>/dingtalk-packages/`，对 `.sh` 脚本设置 `0755` 权限。
  - `status(packageFiles, force)`：5 秒缓存；顺序运行 `ensure-dws.sh --check`、`dws.sh --version`、`dws-status.sh`、`dws.sh upgrade --check --format json`（显式清除 `DWS_NO_UPDATE_CHECK`）。
  - `action(input, packageFiles)`：
    - `install` / `upgrade` / `authenticate`：先抢占运行中 `operation`，启动后台 tokio task 执行对应脚本（超时：授权 26 分钟、安装/升级 8 分钟）；完成后刷新状态并校验结果。
    - `authenticate` 流式解析 stdout/stderr（去 ANSI 转义）：
      - `authorization_from_output`：仅接受 `https://login.dingtalk.com/oauth2/device/verify.htm`、`https://login.dingtalk.io/oauth2/device/verify.htm` 或 `https://open-dev.dingtalk.com/fe/old` 且带 `[A-Z0-9]{4}-[A-Z0-9]{4}` 验证码的官方 URL。
      - `prompt_from_output`：解析 `Enter a number between X and Y:` 与选项列表，`Confirm selection` 判定 `domains` 多选，否则 `scope` 单选。
      - `respond`：校验 `operationId`/`promptId`/选项合法性，按增量切换序列写入子进程 `stdin`（`domains` 最后追加 `"0\n"` 确认）。
      - `cancel`：发送 SIGKILL 终止子进程（及进程组），置状态 `cancelled`。
      - `is_dingtalk_cli_access_denied`：命中组织未授权提示时附加 `organizationAccess`。
      - `failure_message`：脱敏 URL 与 `access_token`/`refresh_token`/`bearer`/`appsecret` 后截断至 1000 字符。
- **路由替换**：`crates/botseat-computer/src/routes/mod.rs` 将 `POST /v1/dingtalk` 从 `post_dingtalk_compat` 替换为调用 `state.dingtalk_runtime`。

### 4.3 Server 路由（`crates/botseat-server/src/plugins/dingtalk.rs`）

- 挂载 `GET /api/plugins/dingtalk-workspace/runtime` 与 `POST /api/plugins/dingtalk-workspace/runtime`（通过统一路由前缀自动同时暴露 `/api/v0/plugins/dingtalk-workspace/runtime`）。
- 流程：
  1. 校验企业策略 `state.plugins.check_policy(&auth, Some("dingtalk-workspace"), PluginPolicyAction::InvokeTool)`。
  2. 查询 `plugin_installations` 确认 `dingtalk-workspace` 状态为 `installed`，否则返回 `409 dingtalk_not_enabled`。
  3. 获取该插件的 `packageFiles`（优先取安装清单/内置嵌入文件），校验含 `skills/dingtalk-setup/scripts/dws.sh`，否则返回 `409 dingtalk_package_missing`。
  4. POST 请求严格校验 `DingTalkActionInput`（字段白名单、动作枚举、`operationId`/`promptId` ≤ 100、`values` ≤ 50 且每项 `^\d{1,3}$`），非法返回 `400 dingtalk_action_invalid`。
  5. 解析当前部署的 Bot Computer 地址与控制令牌，转发 `POST <computer>/v1/dingtalk`（120 秒超时），映射 `503 dingtalk_computer_unavailable` 与 `409/503 dingtalk_runtime_error`。

### 4.4 桌面端设置 UI（`apps/desktop/src/`）

- `apps/desktop/src/lib/types.ts`：新增 `DingTalkStatus`、`DingTalkOperation`、`DingTalkActionInput`、`PluginUsageTip`（并扩展 `PluginCatalogEntry` 含 `usageTips`）。
- `apps/desktop/src/lib/api-client.ts` & `demo-adapter.ts`：新增 `getDingTalkWorkspaceRuntime()` 与 `postDingTalkWorkspaceRuntime(input)`。
- `apps/desktop/src/features/plugins/DingTalkWorkspacePanel.tsx`：复刻 `OutcomeGo` 交互流程与全部状态文案（支持 `zh-CN` / `en-US`）。
- `apps/desktop/src/features/workspace/PluginsView.tsx`：
  - 当 `plugin.key === "dingtalk-workspace"` 且已安装、未被企业锁定时挂载 `DingTalkWorkspacePanel`；
  - 当插件包含 `usageTips` 时渲染「使用示例 / Usage tips」区块，点击示例关闭弹窗并将提示词填入主 Bot 输入框（不自动发送）。

---

## 5. 错误处理与安全边界

- 邮箱连接失败、鉴权失败、发信失败与轮询失败一律脱敏 `EMAIL_PASSWORD`；连接密码错误时 `connect` 返回错误并更新连接状态为 `error`。
- 外部发件人邮件与未验证邮件事件一律带不可信数据警告标记；`requireAuthPass` 默认为 `true`。
- 钉钉 `dws` 凭据和执行严格留在 Bot Computer；Server 仅做管理转发，不存储或打印任何 DWS Token；`authorization_from_output` 仅投影官方域名验证链接。
- 仅保留 Spec 要求的必要校验，不新增多余拦截门禁。

---

## 6. 测试与验收策略

1. **Rust 单元测试与仿真器集成测试（`botseat-plugins`）**：
   - `settings`：各主流服务商自动识别、MX/ISPDB 回退、Outlook/Proton 拒绝提示、Endpoint 隐式 TLS/STARTTLS/明文解析、主人地址解析。
   - `auth`：多条 `Authentication-Results` 仅信顶层、DMARC pass/fail/none + DKIM 宽松对齐与非对齐拒绝。
   - **本地真实 TCP/TLS IMAP + SMTP 仿真服务器 E2E**：验证 `verify`、`ListEmailInboxes`、`SearchEmailThreads`、`ReadEmailThread`（验证不修改 `\Seen`）、`ReadEmailAttachment`（文本 32 KiB 截断 + 二进制落盘 + 超限跳过）、`create_draft`（IMAP APPEND `\Drafts` + reminder）、`send_reviewed_email`（verify + send + 非 Gmail APPEND `\Sent`）、`poll_new_mail`（首轮基线、增量事件、自发跳过、UIDVALIDITY 重置）。
   - `dingtalk`（`botseat-computer`）：`authorization_from_output`、`prompt_from_output`、`update_status_from_output`、`is_dingtalk_cli_access_denied`、`failure_message` 脱敏、mock 脚本驱动 `DingTalkRuntime` 完整 status/install/authenticate/respond/cancel 状态机。
2. **PG17 集成测试（`bash scripts/test-db.sh`）**：
   - `botseat-server`：邮箱连接配置/探活/审核草稿创建与发前二次校验、`DraftExternalMessage` 内部工具调用、`/api/plugins/dingtalk-workspace/runtime` GET/POST 转发与错误处理、`spec004_2_tools_and_scheduling` Parity 守卫。
   - `botseat-worker`：`Spec010BackgroundCoordinator` 轮询内置 `email` 连接 → `PluginEventPoller` 去重匹配 `email` 触发器 → `AutomationQueueHandler` 真实调用 `BotRunExecutor` 唤醒 Bot；`spec004_2_prefix_and_parity` 前缀稳定性验证。
3. **前端测试**：`npx tsc --noEmit` + `DingTalkWorkspacePanel` 与 `PluginsView` Vitest 单测。
4. **实机业务验收**：
   - 真实邮箱：配置连接 → 检索/阅读/附件 → 审核卡片发信 → 新邮件到达触发例程唤醒 Bot。
   - 真实钉钉工作区：启用插件 → 桌面端安装 DWS → 扫码/设备码授权 → 状态显示已连接与账号 → 真实只读查询待办/文档。
   - 在用户提供账号前于验收记录标记 `BLOCKED`，用户提供后立即执行并补充实测证据。
