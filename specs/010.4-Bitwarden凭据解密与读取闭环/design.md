# 设计文档 - Bitwarden 与 1Password 凭据解密与读取闭环

状态：DONE

## 1. 概述

### 1.1 目标

- 将 Bitwarden / Vaultwarden 连接器从“裸读密文”升级为**纯 Rust 全协议解密客户端**（支持真实 Bitwarden Cloud 与自托管 Vaultwarden 的 PBKDF2-SHA256 / Argon2id KDF、HKDF-Expand、EncString Type 0/2 解密、Per-Cipher Key、RFC 6238 TOTP 与实时 `/api/sync` 检索）。
- 原生实现 **1Password 插件**，同时支持官方 `op` CLI Service Account（`OP_SERVICE_ACCOUNT_TOKEN`，纯 Rust 路径定位与隔离执行，零照搬 shell 脚本）与自托管 1Password Connect Server（`OP_CONNECT_HOST` + `OP_CONNECT_TOKEN`），纳入统一的按次审批门禁与安全填充闭环。
- 完整路由 `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential` 及插件级工具（`bitwarden:*` / `1password:*`），严格遵循静态三级工具注入规范（全部 Tier 3）。
- 打通服务端 `SecureFillLease` → Worker 内部解析拦截 → `botseat-computer` 真实 DOM 表单填充与主机名校验的全链路，实现**零明文进入模型上下文、聊天记录、事件流、日志和 Transcript**。

### 1.2 覆盖需求

- `requirements.md` 需求 1（Bitwarden/Vaultwarden 纯 Rust 解密、搜索与连通性校验）
- `requirements.md` 需求 2（1Password 原生双模式读取闭环）
- `requirements.md` 需求 3（统一工具路由、按次审批门禁与前缀缓存合规）
- `requirements.md` 需求 4（零明文安全浏览器填充闭环）

### 1.3 技术约束与关键架构选型

#### 选型决策：Bitwarden 采用纯 Rust KDF + EncString 实现（而非容器内 `bw` CLI）

| 维度 | 方案 A：容器内官方 `bw` CLI | 方案 B：纯 Rust KDF + EncString（**本 Spec 选定**） |
| --- | --- | --- |
| 运行时依赖 | 依赖云电脑容器、Node.js 运行时、Python 3 包装器、`curl`/`unzip` 下载 50+ MiB 归档 | 零外部二进制依赖，直接复用工作区已有的 `ring`、`argon2`、`hkdf`、`aes`、`sha2`、`subtle`、`base64`、`reqwest` |
| 离线/无容器可用性 | 无 `computer` 容器时无法校验连接、无法搜索、无法查询凭据状态 | 服务端随时可完成连通性校验、实时 Vault 同步搜索、状态统计与获批解密 |
| 密钥落盘风险 | `bw` CLI 需写入临时目录 `data.json`（含加密 Vault 与 session），SIGKILL 下可能残留 | 主密钥、对称密钥与明文凭据纯内存驻留并在 Drop 时归零，**零落盘** |
| 性能与确定性 | 每次动作冷启动 Node CLI + config + login + unlock + sync，耗时数秒至十余秒 | 纯 Rust 单次 HTTP token + sync/cipher + 内存解密，毫秒级响应，跨平台完全一致 |
| 兼容性 | 依赖官方 CLI 版本升级 | 严格实现 Bitwarden 官方公开加密规范（PBKDF2-SHA256/Argon2id + HKDF-Expand + AES-256-CBC/HMAC-SHA256 + Per-Cipher Key + RFC 6238 TOTP），经真实 Vaultwarden 容器实测验证 |

**结论**：采用 **纯 Rust KDF + EncString** 是更轻量、更安全且与 `botseat-rs` 架构高度一致的方案。对于 1Password，由于 1Password Service Account（`ops_...`）使用 1Password 私有加密会话协议，因此采用纯 Rust 隔离调用本机官方 `op` CLI（受控只读子命令白名单与参数防注入检查，不照搬第三方 shell 安装脚本）作为 Service Account 模式，同时补充纯 Rust 1Password Connect Server REST 客户端，覆盖官方云端 Service Account 与自托管 Connect 两种真实场景。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart LR
    Bot["LLM / Bot (Tier 3 CallTool)"]
    Worker["botseat-worker\nNativeAgentLoop + SecureFillInterceptor"]
    Server["botseat-server\nInternalTools + ApprovalGate + SecureFillLease"]
    Plugins["botseat-plugins\nBitwardenVaultClient (Pure Rust Crypto)\nOnePasswordClient (op CLI / Connect)"]
    Vault["Bitwarden / Vaultwarden\n或 1Password"]
    Computer["botseat-computer\nBrowserToolExecutor (CDP DOM Fill + Redactor)"]

    Bot -- "ListCredentials / RequestCredentialReadApproval / ReadCredential" --> Worker
    Worker -- "POST /api/internal/tools/call" --> Server
    Server --> Plugins
    Plugins <--> Vault
    Server -- "仅返回 $BOTSEAT_CREDENTIAL_* 不透明引用" --> Worker
    Worker -- "仅记录不透明引用到 transcript/run_items" --> Bot
    Bot -- "browser_fill_form / browser_type ($BOTSEAT_CREDENTIAL_*)" --> Worker
    Worker -- "POST /api/internal/secure-fill/resolve (仅内存)" --> Server
    Worker -- "POST /v1/browser/call (含 targetHostname 校验)" --> Computer
    Computer -- "脱敏结果 { ok, filled }" --> Worker
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-plugins/src/connectors/bitwarden.rs` | Bitwarden/Vaultwarden OAuth API Key 认证、PBKDF2/Argon2id + HKDF-Expand、EncString（Type 0/2）与 Per-Cipher Key 解密、RFC 6238 TOTP、`/api/sync` 只读搜索与连通性校验 | `BitwardenVaultConfig`、`item_id`、`field` 或搜索条件 | 非敏感 `BitwardenLoginItemMeta` 列表或单字段明文 `BitwardenFetchedCredential` |
| `crates/botseat-plugins/src/connectors/onepassword.rs` | 1Password 双模式客户端（官方 `op` CLI Service Account 只读受控子进程 + Connect Server REST API）、连通性校验、Login 检索与字段/TOTP 读取 | `OnePasswordConfig`、`vault_id`、`item_id`、`field` | 非敏感 `OnePasswordLoginItemMeta` 列表或单字段明文 `OnePasswordFetchedCredential` |
| `crates/botseat-plugins/src/connectors/catalog.rs` & `locales.rs` & `plugins/1password/` | 注册 `1password` 与补全 `bitwarden` 清单工具、中英文 locale 与技能文档（`op` CLI 由纯 Rust 路径定位器发现，不随仓库附带安装脚本） | 静态清单与资源 | `PluginManifest` 与内置工具描述 |
| `crates/botseat-core/assets/tool_contracts.json` & `tool_contracts.rs` | 维护 `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential` 契约与 `IMPLEMENTED_BUILTIN_TOOLS` / `READ_ONLY_SAFE_TOOLS` | 静态 JSON 真源（经 `scripts/check-tool-contracts.mjs` 校验） | 确定性单源 `ToolContractRegistry` |
| `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs` & `spec005/internal_tools.rs` | 统一凭据状态查询、跨提供方只读检索、按次审批创建（含 DM 卡片）、原子消费审批、真解密并签发 `SecureFillLease`、以及 `/api/internal/secure-fill/resolve` 与 `/api/internal/secure-fill/purge` 内部端点；在停止/取消（`cancel_run`/`stop_channel_branch`/`stop_channel_round`/`stop_bot`/`stop_subagents_recursive`）、连接变更与插件卸载时主动清空租约（若 Worker 进程发生 `SIGKILL`/OOM 硬崩溃，残余租约仍受 120s TTL 上限约束） | 内部工具调用 / HTTP API | 非敏感元数据、审批 ID、不透明引用 `$BOTSEAT_CREDENTIAL_*`、或仅内部可见的瞬时解析值 |
| `crates/botseat-worker/src/spec005/daemon_executor.rs` & `internal_tool_bridge.rs` | 将 4 个凭据工具挂入 Tier 3 `builtin`；在 `handle_tool_rich` 中拦截 `browser_type`/`browser_fill_form`/`Computer` 中的 `$BOTSEAT_CREDENTIAL_*` 引用，调用内部解析端点并把明文直接转发给 `sandbox.browser_call`，双层脱敏返回值，严禁 `browser_run_code`/`Shell` 使用引用 | 含不透明引用的工具参数 | 脱敏后的浏览器工具执行结果 |
| `crates/botseat-computer/src/browser/tools.rs` | 升级 `browser_fill_form` 与 `browser_type` 为真实 DOM 定位+值写入+事件派发+可选提交，支持 `__expectedHostname` 主机名强校验与结果/错误明文脱敏 | `BrowserToolRequest` | `{ ok, data }`（零明文） |

### 2.3 关键流程

#### 2.3.1 Bitwarden / Vaultwarden 解密流程

1. 调用 `POST /identity/connect/token`（`grant_type=client_credentials`, `scope=api`, `client_id`, `client_secret`, `deviceType=21`, `deviceIdentifier`, `deviceName=botseat`），读取 `access_token`、`Key`、`Kdf`、`KdfIterations`、`KdfMemory`、`KdfParallelism`。若响应未携带 KDF 参数，回退调用 `POST /identity/accounts/prelogin`。
2. 在 `tokio::task::spawn_blocking` 中以 `email_lower = email.trim().to_ascii_lowercase()` 为盐执行 KDF：
   - `Kdf == 0`：`PBKDF2-HMAC-SHA256(master_password, email_lower, iterations) -> 32B master_key`
   - `Kdf == 1`：`Argon2id(master_password, SHA256(email_lower), memory_mb*1024 KiB, iterations, parallelism) -> 32B master_key`
3. 使用 `HKDF-Expand(PRK = master_key, info = b"enc")` 与 `info = b"mac"` 得到 64 字节 `stretched_key = (enc_key[32], mac_key[32])`。
4. 使用 `stretched_key` 解密 `Key`（或 `/api/sync` 中的 `profile.key`）得到 64 字节用户对称密钥 `(user_enc_key, user_mac_key)`。
5. 读取 `GET /api/sync`（用于搜索与连通性校验，同时校验 `profile.email` 忽略大小写匹配 `BW_EMAIL`）或 `GET /api/ciphers/{id}`（用于获批单字段读取）。
6. 若目标 Cipher 携带 `key` 字段，先用用户对称密钥解密 `cipher.key` 得到条目级 64 字节对称密钥；再用该密钥解密 `name`、`login.uris[].uri`、`login.username`、`login.password`、`login.totp`。
7. 若请求字段为 `totp`，解析 `otpauth://totp/...`、Steam URI 或纯 Base32 密钥并按 RFC 6238 计算当前时刻验证码。

#### 2.3.2 端到端零明文浏览器登录流程

1. Bot 经 `CallTool("builtin", "ListCredentials", { site: "login.example.com" })` 搜索所有已连接 Bitwarden 与 1Password 实例，获取非敏感候选项（`provider`, `connectionId`, `itemId`, `vaultId?`, `title`, `uris`）。
2. Bot 经 `CallTool("builtin", "RequestCredentialReadApproval", { connectionId, itemId, vaultId?, itemTitle, targetHostname, fields: ["username", "password"] })` 发起审批；服务端写入 PG17 `approval_requests` 并在主人 DM 频道发出审批卡片。
3. 主人点击批准（`POST /api/approvals/:id/approve`），服务端生成 `read_lease_digest` 并置状态为 `approved`。
4. Bot 经 `CallTool("builtin", "ReadCredential", { connectionId, itemId, vaultId?, field: "password", approvalId? })`（或批量 `fields: ["username", "password"]`）请求读取；服务端原子校验并消费审批字段，调用 `BitwardenVaultClient` 或 `OnePasswordClient` 获取真实解密明文，存入 `SecureFillLease` 并返回不透明引用 `$BOTSEAT_CREDENTIAL_USERNAME_<hex>` / `$BOTSEAT_CREDENTIAL_PASSWORD_<hex>`。
5. Bot 经 `CallTool("browser", "browser_fill_form", { fields: [{ selector: "#username", value: "$BOTSEAT_CREDENTIAL_USERNAME_..." }, { selector: "#password", value: "$BOTSEAT_CREDENTIAL_PASSWORD_..." }] })`（或 `browser_type`）执行表单填充。
6. Worker 的 `ChannelSendToUserHandler::handle_tool_rich` 在转发给 `sandbox.browser_call` 前：
   - 保持记录到 `messages`、`modelReplayLog`、`run_items` 与 `event_log` 中的参数为原始不透明引用；
   - 通过 `POST /api/internal/secure-fill/resolve`（携带 `botId` 与引用列表）获取瞬时明文与 `expectedHostname`；
   - 将解析后的明文和 `__expectedHostname` 发送给 `botseat-computer` 的 `/v1/browser/call`；
   - `botseat-computer` 验证页面 `location.hostname` 匹配后执行真实 DOM 填充并剥离敏感信息；
   - Worker 再次用明文集合对返回文本执行 `redact_text`，然后才返回给 `NativeAgentLoop`。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `crates/botseat-plugins/src/connectors/bitwarden.rs`：纯 Rust Bitwarden 加密、KDF、EncString、TOTP 与 Vault API 客户端。
- `crates/botseat-plugins/src/connectors/onepassword.rs`：1Password Service Account（`op` CLI）与 Connect Server 双模式客户端。
- `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`：统一凭据审批、消费、解密与 `SecureFillLease` 管理及内部解析端点。
- `crates/botseat-server/src/spec005/internal_tools.rs`：路由 `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential`。
- `crates/botseat-worker/src/spec005/daemon_executor.rs`：安全引用拦截解析、防泄漏（拒绝 `browser_run_code`/`Shell`）与输出脱敏。
- `crates/botseat-computer/src/browser/tools.rs`：真实 DOM `browser_fill_form` / `browser_type`、主机名守卫与明文脱敏。

### 3.2 数据结构

覆盖需求：1、2、3、4

#### 3.2.1 `SecureFillLease`（服务端内存）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `reference` | `String` | 是 | 不透明引用，如 `$BOTSEAT_CREDENTIAL_PASSWORD_<16hex>` | 仅含字段名与随机十六进制 |
| `handle` | `String` | 是 | 兼容旧接口的 `secureFillHandle`（`bwfill_...` / `opfill_...`） | 同步索引到同一租约 |
| `owner_user_id` | `String` | 是 | 所属主人 ID | 解析时必须匹配 |
| `bot_id` | `Option<Uuid>` | 否 | 绑定 Bot ID | 存在时解析必须匹配 |
| `connection_id` | `Uuid` | 是 | 来源连接 ID | 审计归属 |
| `provider` | `String` | 是 | `"bitwarden"` 或 `"1password"` | 固定枚举 |
| `item_id` | `String` | 是 | 来源条目 ID | 非空 |
| `target_hostname` | `String` | 是 | 获批的目标主机名 | 浏览器填充时校验 |
| `field` | `String` | 是 | `username` / `password` / `totp` | 白名单 |
| `value` | `String` | 是 | 解密后的瞬时明文 | 永不写入日志/DB/HTTP 外部响应 |
| `expires_at` | `DateTime<Utc>` | 是 | 过期时间（默认 120s） | 过期即清理并拒绝解析 |

#### 3.2.2 `CredentialProviderSummary`（`GetCredentialProviderStatus` 返回）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `provider` | `String` | 是 | `"bitwarden"` 或 `"1password"` | 提供方中性计数 |
| `connected` | `bool` | 是 | 是否存在 `ready` 实例 | — |
| `readyCount` | `usize` | 是 | `ready` 实例数量 | — |
| `errorCount` | `usize` | 是 | `error` 实例数量 | — |
| `needsAuthCount` | `usize` | 是 | 待授权/未就绪实例数量 | — |
| `savedItemCount` | `Option<usize>` | 否 | 可用 Login 条目计数（仅计数，无标题/ID） | 绝不含敏感元数据 |

### 3.3 接口契约

覆盖需求：1、2、3、4

#### 3.3.1 内部工具 `GetCredentialProviderStatus`（Tier 3 `builtin`）

- 类型：`POST /api/internal/tools/call`（`toolName = "GetCredentialProviderStatus"`）
- 输入：`{}`
- 输出：`{ ok, connected, providers: [...], totalReadyInstances, totalSavedItems, needsAttention }`
- 校验：仅返回当前 Bot 主人名下的连接统计；零密钥、零标题、零站点、零 ID。

#### 3.3.2 内部工具 `ListCredentials`（Tier 3 `builtin`）

- 类型：`POST /api/internal/tools/call`（`toolName = "ListCredentials"`）
- 输入：`{ site?: string, query?: string, provider?: "bitwarden" | "1password" }`
- 输出：`{ ok, items: [{ provider, connectionId, accountLabel, itemId, vaultId?, title, uris, hostnames }], requiresUserChoice, providerErrors? }`
- 校验：只搜索 Login 类型条目，返回前显式剥离任何凭据字段。

#### 3.3.3 内部工具 `RequestCredentialReadApproval`（Tier 3 `builtin`）

- 类型：`POST /api/internal/tools/call`（`toolName = "RequestCredentialReadApproval"`）
- 输入：`{ connectionId, itemId, vaultId?, itemTitle, targetHostname, fields: ["username"|"password"|"totp"], taskScopeId?, ttlSeconds? }`
- 输出：`{ ok, approvalId, status: "approval_pending", provider, accountLabel, itemTitle, targetHostname, fields, expiresAt }`
- 校验：校验连接归属与 `ready` 状态；在 PG17 创建 `approval_requests` 并向主人 DM 频道投递审批卡片。

#### 3.3.4 内部工具 `ReadCredential`（Tier 3 `builtin`）

- 类型：`POST /api/internal/tools/call`（`toolName = "ReadCredential"`）
- 输入：`{ connectionId, itemId, vaultId?, field?: "username"|"password"|"totp", fields?: [...], approvalId?, taskScopeId? }`
- 输出：`{ ok, deliveredToSecureFill: true, provider, connectionId, itemId, targetHostname, field?, browserReference?, secureFillHandle?, references?: { [field]: { browserReference, secureFillHandle } }, expiresInSeconds: 120, vaultVerified: true }`
- 校验：强制校验 PG17 中已批准、未过期、归属匹配（`owner_user_id` + `bot_id` + `connectionId` + `itemId`）且对应字段尚未消费的审批记录，原子标记字段已消费（全部字段消费完则置 `status = 'consumed'`）。

#### 3.3.5 内部端点 `POST /api/internal/secure-fill/resolve`

- 类型：受控内部 HTTP（仅 Worker 携带 `control_token` 调用，非公网接口）
- 输入：`{ botId: Uuid, references: string[], consume?: bool }`
- 输出：`{ ok: true, resolved: { [ref]: { value, field, targetHostname, provider } } }`
- 校验：严格校验 `control_token`、租约未过期且 `bot_id` 匹配；不记录任何明文日志。

#### 3.3.6 兼容 HTTP API 与插件工具

- 保留并增强 `POST /api/bitwarden/search`、`POST /api/bitwarden/request-approval`、`POST /api/bitwarden/read`（继续要求 `readLeaseDigest` 与单次消费，升级为真解密并同时返回 `browserReference` 与 `secureFillHandle`）。
- 同步提供 `POST /api/credentials/search`、`POST /api/credentials/request-approval`、`POST /api/credentials/read` 支持 Bitwarden 与 1Password。
- `bitwarden` 与 `1password` 插件清单声明对应搜索/审批/读取工具并在 `dispatcher.rs` / `runtime_bridge.rs` 中接入统一逻辑。

## 4. 数据与状态模型

### 4.1 数据关系

- 复用 PG17 既有表 `plugin_connections`（`plugin_key IN ('bitwarden', '1password')`，加密密钥存 `secrets_enc`）与 `approval_requests`（`kind = 'bitwarden_read'`，`request_payload.provider` 区分 `"bitwarden"` / `"1password"`，`decision_payload.consumedFields` 记录已消费字段集合）。
- 不引入新的破坏性表结构变更，与现有迁移完全兼容。

### 4.2 状态流转

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `approval_pending` | 等待主人审批 | 调用 `RequestCredentialReadApproval` / `POST /api/bitwarden/request-approval` | 主人批准（→ `approved`）、拒绝（→ `denied`）或超时（→ `expired`） |
| `approved` | 主人已批准并生成 `read_lease_digest` | 主人调用 `POST /api/approvals/:id/approve` | 获批字段全部消费（→ `consumed`）或超时（→ `expired`） |
| `consumed` | 所有获批字段已一次性消费 | `ReadCredential` / `POST /api/bitwarden/read` 消费最后一个未读字段 | 终态，任何重放返回 `403` |
| `denied` / `expired` | 审批被拒或已过期 | 主人拒绝或 `expires_at <= now()` | 终态，读取返回 `403` |

## 5. 错误处理

### 5.1 错误类型

- `bitwarden_vault_unconfigured` / `onepassword_vault_unconfigured`（501）：连接缺少必要配置或密钥。
- `bitwarden_auth_failed` / `bitwarden_decrypt_failed` / `bitwarden_email_mismatch`：认证、主密码解密或邮箱校验失败。
- `onepassword_cli_unavailable` / `onepassword_auth_failed` / `onepassword_rate_limited`：1Password CLI 或 Connect 异常。
- `bitwarden_approval_required` / `credential_approval_required` / `bitwarden_approval_expired`（403）：未获批、越权、过期或重复消费。
- `credential_reference_expired` / `credential_reference_forbidden` / `credential_hostname_mismatch`（403/400）：浏览器填充引用失效、在禁止工具（`browser_run_code`/`Shell`）中使用、或页面主机名与获批目标不匹配。

### 5.2 处理策略

1. 所有上游错误文本在返回和记录日志前均经过 `redact_text` 脱敏。
2. 1Password CLI 遇到瞬时传输错误（`connection reset` / `broken pipe` / `timeout`）自动等待 2s 重试 1 次；认证错误与 429 限流永不重试。
3. 凭据引用在任何异常情况下均失败关闭，绝不降级为明文透传或字面量输入页面。

## 6. 正确性属性

### 6.1 属性 1：零明文泄漏不变量

*对于任何* 凭据搜索、审批、读取、浏览器填充及异常失败路径，明文用户名/密码/TOTP 与 Vault 主密码/API 密钥/Service Account 令牌均不得出现在 HTTP 外部响应、LLM 工具结果、`channel_messages`、`run_items`、`event_log`、`modelReplayLog` 或日志输出中。

**验证需求：** 需求 1、2、3、4

### 6.2 属性 2：单次审批与作用域绑定不变量

*对于任何* `ReadCredential` / `ReadBitwardenCredential` 调用，仅当 PG17 中存在匹配的 `approved` 且未过期、且 `(owner_user_id, bot_id, connection_id, item_id, field)` 完全一致的审批记录时才允许解密，且同一审批的同一字段最多消费一次。

**验证需求：** 需求 3

### 6.3 属性 3：前缀缓存稳定性不变量

*对于任何* 同一 Compaction Epoch 内的连续多轮对话，加入 `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential` 后，顶层 `tools` SHA-256、Layer 0/1 `system` SHA-256 与 `prompt_cache_key` 保持 100% 字节级恒定。

**验证需求：** 需求 3

## 7. 测试策略

### 7.1 单元测试

- `botseat-plugins`：PBKDF2-SHA256 与 Argon2id 主密钥派生、HKDF-Expand、EncString Type 0/2 加密与解密、MAC 篡改拒绝、Per-Cipher Key 解密、RFC 6238 TOTP（Base32 / `otpauth://` / SHA1/256/512）、1Password Connect REST 与 `op` CLI 模拟二进制测试（含错误传播与瞬时重试）。
- `botseat-core`：`ToolContractRegistry` 确定性、Tier 3 归属与 `IMPLEMENTED_BUILTIN_TOOLS` 一致性。
- `botseat-computer`：`browser_fill_form` / `browser_type` 真实 DOM 脚本生成、主机名校验与输出脱敏。

### 7.2 集成测试（临时 PG17：`scripts/test-db.sh`）

- `botseat-server`：
  - `spec004_2_tools_and_scheduling`（服务端路由 Parity，零 404）。
  - `spec010_plugins_server_pg`（更新为真实 EncString 密文测试，验证兼容性）。
  - 新增 `spec010_4_credentials_pg.rs`：覆盖 Bitwarden（加密 Mock Vaultwarden）+ 1Password（Connect Mock + `op` CLI fixture）的连通性校验、`GetCredentialProviderStatus`、`ListCredentials`、按次审批门禁、字段级一次性消费、跨 Bot 隔离与 `/api/internal/secure-fill/resolve`。
- `botseat-worker`：
  - `spec004_2_prefix_and_parity`（前缀稳定性与工具计划一致性）。
  - 新增 Worker + `botseat-computer` + `botseat-server` 联合测试：验证 Bot 调用 `ListCredentials` → `RequestCredentialReadApproval` → 审批 → `ReadCredential` → `browser_fill_form` 完成真实表单写入，并校验 `run_items`、`event_log`、`channel_messages`、`modelReplayLog` 零明文泄漏。

### 7.3 端到端实机验收

- 启动一次性本地 **Vaultwarden** Docker 容器（`vaultwarden/server:latest`），通过真实 Vaultwarden 注册测试账号、生成个人 API Key、写入经标准加密的 Login 条目（含用户名、密码与 TOTP）。
- 启动真实 `botseat-server` + `botseat-worker` + `botseat-computer`（含真实 headless Chromium）与本地 HTTP 登录测试页。
- 运行完整链路：连接配置并真校验 → Bot 搜索 → 发起审批 → 主人审批 → 获批读取（真解密 + TOTP）→ 浏览器自动填充并提交登录表单 → 断言登录页收到正确凭据且登录成功，同时断言全部日志、PG17 表（`channel_messages`/`run_items`/`event_log`/`context_sessions`）与 Transcript 中**零明文出现**。
- 测试完成后清理并销毁一次性 Vaultwarden 与 PG17 容器，验收证据落盘至 `docs/20261225-Bitwarden与1Password凭据闭环验收记录.md`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §1.3、§2.3.1、§3.1 | `botseat-plugins` 单测 + 一次性真实 Vaultwarden 容器 E2E |
| `requirements.md` 需求 2 | `design.md` §2.2、§3.1、§3.3 | `botseat-plugins` 单测 + `spec010_4_credentials_pg` 集成测试 |
| `requirements.md` 需求 3 | `design.md` §3.2、§3.3、§4.2 | `spec004_2_tools_and_scheduling` + `spec004_2_prefix_and_parity` + `spec010_4_credentials_pg` |
| `requirements.md` 需求 4 | `design.md` §2.3.2、§3.2.1、§3.3.5 | Worker + Computer + Chromium 真实登录表单 E2E + 零明文泄漏断言 |

## 8. 风险与待确认项

### 8.1 风险

- **真实 1Password.com 云端 Service Account 实机测试**：若本地无付费 1Password.com Service Account 令牌，云端 `my.1password.com` 实机回放将诚实标注为未实机，以官方 `op` CLI 模拟回放 + 1Password Connect 真实 HTTP 协议端到端验收覆盖解密与读取全链路。
- **Bitwarden 组织 Collection RSA-OAEP 密钥**：若条目归属组织且采用 RSA-2048 OAEP 加密组织密钥，在未引入重型 RSA 依赖前需返回明确错误码 `bitwarden_org_rsa_unsupported` 并记录为已知边界（个人库与对称组织密钥完全支持）。
