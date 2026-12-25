# 需求文档 - Bitwarden 与 1Password 凭据解密与读取闭环

状态：DONE

## 简介

在现有 `botseat-rs` 中，`crates/botseat-plugins/src/connectors/bitwarden.rs` 仅调用 `/api/ciphers/{id}` 并原样返回 `login.<field>`，未实现 Bitwarden/Vaultwarden 的主密钥 KDF 派生与 EncString 密文解密；清单仅声明了 `search_bitwarden_items`；`botseat-core` 工具契约中已有 `ListCredentials` 与 `GetCredentialProviderStatus`，但服务端与 Worker 均未接入路由；安全浏览器填充（`SecureFillLease`）仅在服务端生成了 handle，未打通到 `botseat-worker` 和 `botseat-computer` 的真实浏览器 DOM 填充链路；同时 `1password` 原生连接器尚未实现。

本 Spec 旨在一次性打通 Bitwarden/Vaultwarden 与 1Password 两大密码库插件的真实检索、按次审批门禁、真实解密读取、状态查询与零明文浏览器自动填充闭环，并以一次性本地 Vaultwarden 容器 + 真实浏览器表单登录完成实机验收。

## 术语表

- **System**：BotSeat Rust 全栈系统（`botseat-core`、`botseat-plugins`、`botseat-db`、`botseat-server`、`botseat-worker`、`botseat-computer`）。
- **EncString**：Bitwarden/Vaultwarden 密文编码格式，典型为 Type 2（`2.<iv_b64>|<ct_b64>|<mac_b64>`，AES-256-CBC + HMAC-SHA256）及遗留 Type 0（`0.<iv_b64>|<ct_b64>`）。
- **SecureFillLease**：服务端内存中短时保存（默认 TTL 120s，单次/任务作用域绑定）的明文凭据租约，由不透明引用 `$BOTSEAT_CREDENTIAL_<FIELD>_<HEX>` 索引，严禁向 LLM 或聊天记录返回明文。
- **Per-Read Approval Gate**：按实例、按条目、按请求字段与任务作用域绑定的主人审批门禁，记录于 PG17 `approval_requests`，审批通过后生成一次性 `read_lease_digest` 并在消费后置为 `consumed`。
- **1Password 插件**：BotSeat 原生 Rust 实现的 1Password 密码库连接器，支持 Service Account（调用本机官方 `op` CLI）与 Connect Server（纯 Rust REST API）。

## 范围说明

### In Scope

1. Bitwarden / Vaultwarden 纯 Rust KDF（PBKDF2-HMAC-SHA256 与 Argon2id）、HKDF-Expand、EncString（Type 0/2 与 Per-Cipher Key）真解密、RFC 6238 TOTP 计算、实时 `/api/sync` 只读元数据搜索及连通性真验证。
2. 1Password 原生插件（清单、双语 locale、技能 `SKILL.md` 与纯 Rust `op` CLI 路径解析，不照搬第三方 shell 脚本）及真实读取/解密闭环（支持官方 `op` CLI Service Account 模式与 1Password Connect REST API 模式）。
3. 统一只读凭据工具与按次审批读取工具的完整契约、清单与路由：
   - 内置 Tier 3 工具：`GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential`
   - `bitwarden` 插件清单与分发工具：`search_bitwarden_items`、`request_bitwarden_read_approval`、`read_bitwarden_credential`
   - `1password` 插件清单与分发工具：`search_1password_items`、`request_1password_read_approval`、`read_1password_credential`
4. 安全浏览器填充闭环：Worker 拦截 `browser_type`、`browser_fill_form` 与 `Computer`（`type`）中的 `$BOTSEAT_CREDENTIAL_*` / `$BOTSEAT_BITWARDEN_*` 引用，经内部鉴权端点解析并向 `botseat-computer` 下发真实 DOM 填充 + 主机名核验 + 全链路脱敏；严禁 `browser_run_code` 或 `Shell` 解析凭据引用。
5. 真实环境验收：一次性本地 Vaultwarden Docker 容器 + 真实浏览器登录表单 E2E 验收，以及 1Password（Connect 协议与 `op` CLI 路径）端到端测试；更新 `FP-074`。

### Out of Scope

- Bitwarden/1Password 密码库写操作（新建、修改、删除、共享、导出条目）。
- 交互式 SSO、Passkey、CAPTCHA 与硬件安全密钥自动绕过。
- 桌面端新增独立密码库管理页面（沿用现有插件配置页与审批卡片协议）。
- **Outcome 作用域跨轮凭据授权（Outcome-scoped credential grants）**：当前坚持按单次请求与当前轮次（`taskScopeId` / `run_id`）绑定审批与单次消费 `SecureFillLease`（轮次结束/取消自动调用 `/api/internal/secure-fill/purge` 清理，已落盘轮次级清理闭环），不开放跨轮持久 Outcome 级授权以控制暴露面。
- **Bitwarden 邮箱别名自动消歧（Email alias disambiguation）**：当前按连接显式配置的 `BW_EMAIL` 与同步返回的 `profile.email` 校验，不做隐式别名推断；多账号用户通过多个独立插件连接区分。
- **细粒度网络失败分类枚举（`tls_untrusted`、`interactive_auth_required`、`server_unreachable`）**：当前返回统一脱敏错误码（`bitwarden_auth_failed`、`bitwarden_sync_failed`、`onepassword_auth_failed`、`onepassword_cli_unavailable` 等），细分网络诊断类型留待插件连接诊断统一演进。
- **1Password `op` CLI 首次使用自动下载安装脚本（first-use install）**：遵守“禁止照搬原仓库代码/脚本”原则，不打包或分发 shell 安装脚本；Service Account 模式通过纯 Rust 定位器查找本机 `PATH`、`BOTSEAT_OP_CLI_PATH`、`BOTSEAT_OP_CLI_DIR` 或本地受管目录下的 `op` 二进制，无本地 CLI 时推荐使用免外部二进制的纯 Rust 1Password Connect Server 模式。

## 需求

### 需求 1：Bitwarden / Vaultwarden 纯 Rust 真实解密、同步搜索与连通性校验

**用户故事：** 作为 BotSeat 用户，我希望配置真实的 Bitwarden Cloud 或自托管 Vaultwarden 实例后，系统能真正校验账号密码、解密登录项元数据与获批凭据（含 TOTP），而不是把 EncString 密文原样返回。

#### 验收标准

1. WHEN 用户保存或测试 Bitwarden 连接配置 THEN System SHALL 通过 `/identity/connect/token`（API Key `client_credentials`）与 `/api/sync` 核对 `BW_EMAIL`、使用服务端返回的 KDF 参数（PBKDF2-HMAC-SHA256 或 Argon2id）派生主密钥并经 HKDF-Expand 解密用户对称密钥；任一步骤失败（无效密钥、错误主密码、邮箱不匹配、网络不可达）SHALL 返回明确脱敏错误码且不标记为 `ready`。
2. WHEN 执行 Bitwarden 搜索（`Search` / `ListCredentials` / `search_bitwarden_items`）THEN System SHALL 从真实 Vault 同步解密仅 Login 类型（`type == 1` 且未删除）条目的 `title` 与 `uris`，按精确 URI/主机名或标题过滤并返回非敏感元数据，绝不返回 `username`、`password`、`totp` 或原始密文。
3. WHEN 读取获批的 Login 字段（`username`、`password`、`totp`）THEN System SHALL 使用用户对称密钥与可选 `cipher.key` 解密 EncString（支持 Type 2 HMAC-SHA256+AES-256-CBC 与 Type 0 AES-256-CBC）；对于 `totp` 字段 SHALL 依据 RFC 6238 计算当前有效一次性验证码（兼容 `otpauth://` 与原始 Base32 密钥）；严禁在生产路径跳过密文解密。
4. WHEN 任何上游网络错误、认证失败或解析失败发生 THEN System SHALL 对 `clientSecret`、`masterPassword`、`access_token` 及明文凭据执行统一脱敏，不泄露至错误响应或日志。

### 需求 2：1Password 原生双模式读取解密闭环

**用户故事：** 作为 1Password 用户，我希望在 BotSeat 中配置 1Password 插件（Service Account 或自托管 Connect），让 Bot 在相同审批与安全填充门禁下搜索并读取我的 1Password 登录项与 TOTP。

#### 验收标准

1. WHEN 查询内置插件目录或本地化资源 THEN System SHALL 提供 `1password` 内置插件清单、中英文文案及原创技能文档 `SKILL.md`（不内置外部 shell 脚本，由纯 Rust 解析本机 `op` 二进制路径），归类至 `security` 分类。
2. WHEN 配置 `OP_SERVICE_ACCOUNT_TOKEN`（Service Account 模式）或 `OP_CONNECT_HOST` + `OP_CONNECT_TOKEN`（Connect 模式）并执行连通性测试 THEN System SHALL 真实校验令牌与保管库可读性（`op whoami` + `op vault list` 或 Connect `GET /v1/vaults`），仅实测通过才进入 `ready`。
3. WHEN 通过 `ListCredentials` 或 `1password` 工具搜索登录项 THEN System SHALL 仅返回 Login 类条目的非敏感元数据（`provider: "1password"`、`connectionId`、`accountLabel`、`vaultId`、`itemId`、`title`、`uris`），绝不泄露明文或令牌。
4. WHEN Bot 请求读取 1Password 条目字段（`username`、`password`、`totp`）THEN System SHALL 强制经过与 Bitwarden 一致的按次主人审批门禁，审批通过后经 `op` CLI（受限只读子命令白名单 + 隔离环境）或 Connect REST API 获取真实解密值与 TOTP，并仅写入服务端短时 `SecureFillLease` 返回不透明引用。

### 需求 3：统一凭据状态查询、检索与按次读审批门禁路由

**用户故事：** 作为 Bot（或用户），我希望通过标准的 `GetCredentialProviderStatus`、`ListCredentials` 及受控审批/读取工具完成状态查询、登录项搜索、申请授权与获批读取，且保持前缀缓存稳定性。

#### 验收标准

1. WHEN Bot 调用 `GetCredentialProviderStatus` THEN System SHALL 返回跨 Bitwarden 与 1Password 的提供方中性计数与健康状态（已连接实例数、异常/待授权数、可用登录项统计、是否需关注），绝不返回任何明文、条目标题、站点、条目 ID、保管库 ID 或令牌。
2. WHEN Bot 调用 `ListCredentials` THEN System SHALL 跨主人所有 `ready` 的 Bitwarden 与 1Password 连接执行只读检索，返回合并后的非敏感候选列表及 `requiresUserChoice` 标记；多候选时要求主人明确选择。
3. WHEN Bot 未经审批、使用错误 `botId`/`connectionId`/`itemId`/`field`、审批已过期/被拒绝/已被消费而尝试读取凭据 THEN System SHALL 一律返回 `403` 拒绝访问，不触发上游解密。
4. WHEN `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential` 加入 `IMPLEMENTED_BUILTIN_TOOLS` THEN System SHALL 全部归入 Tier 3 `builtin` 命名空间（不修改 Layer 0 顶层 `tools`），通过 `spec004_2` 服务端路由 Parity 与跨轮前缀稳定性 PG17 回归测试。

### 需求 4：零明文安全浏览器填充（Secure Browser-Fill）闭环

**用户故事：** 作为安全敏感的用户，我希望 Bot 在获批后能够将我的用户名、密码和验证码填入云电脑浏览器表单，但明文凭据绝不出现在模型上下文、聊天记录、运行事件、日志或 Transcript 中。

#### 验收标准

1. WHEN `ReadCredential` / `ReadBitwardenCredential` / `POST /api/bitwarden/read` 获批执行成功 THEN System SHALL 将明文存入服务端短时 `SecureFillLease`（绑定 `owner_user_id`、`bot_id`、`target_hostname`、`field` 与 TTL），仅向调用方返回不透明引用 `$BOTSEAT_CREDENTIAL_<FIELD>_<HEX>` 与 `secureFillHandle`。
2. WHEN Bot 将该不透明引用原样传入 `browser_type.text`、`browser_fill_form.fields[].value` 或 `Computer` 的 `type` 动作 THEN `botseat-worker` SHALL 仅向 `botseat-server` 内部鉴权端点解析该引用，向 `botseat-computer` 下发真实 DOM 填充，并校验目标页面 `location.hostname` 与已批准 `target_hostname` 一致。
3. WHEN `botseat-computer` 执行 `browser_fill_form` 或 `browser_type` THEN System SHALL 真实写入页面 `<input>`/`<textarea>` DOM 值并触发 `input` / `change` 事件（支持 `selector`/`name`/`id`/`type`/`label` 定位与可选 `submit`），且返回值和错误中彻底剥离/脱敏任何明文凭据。
4. WHEN 凭据引用已过期、不存在、属于其他 Bot 或被尝试用于 `browser_run_code` / `Shell` THEN System SHALL 失败关闭（拒绝执行），绝不将引用字面量或明文输入页面或子进程。
5. WHEN 完整搜索 → 审批 → 读取 → 表单填充流程结束 THEN 检查 `channel_messages`、`run_items`、`event_log`、对话 Transcript、`modelReplayLog` 与服务端/Worker/Computer 日志 SHALL 均不包含任何明文密码或 TOTP 值。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 执行单次 PBKDF2（600,000 次迭代）或 Argon2id 主密钥派生 THEN System SHALL 在独立阻塞线程池（`tokio::task::spawn_blocking`）执行，避免阻塞 Tokio 异步工作线程。
2. WHEN 同一连接在有效 TTL 内执行搜索或状态探测 THEN System SHALL 控制单次网络超时（≤15s）并限制响应体积（≤8 MiB）。

### 非功能需求 2：可靠性

1. WHEN 1Password CLI 发生瞬时连接重置/超时（非认证错误或限流）THEN System SHALL 等待 2 秒自动重试一次，再次失败时返回结构化脱敏错误。
2. WHEN `approval_requests` 审批记录过期 THEN System SHALL 基于数据库时钟原子判定过期并拒绝消费，防止并发重放。

### 非功能需求 3：可维护性

1. WHEN Bitwarden 与 1Password 走审批、读取与安全填充流程 THEN System SHALL 复用统一的 `CredentialVaultProvider` 抽象、审批门禁与 `SecureFillLease` 机制，避免重复状态机。
2. WHEN 新增工具契约 THEN System SHALL 严格经 `scripts/sync-tool-contracts.mjs` 与 `ToolContractRegistry::global()` 维护单一真源。

## 成功定义

- 纯 Rust Bitwarden KDF（PBKDF2 + Argon2id）与 EncString（Type 0/2 + Per-Cipher Key + TOTP）单元测试全部通过。
- 1Password 插件清单、技能、脚本、Connect 模式与 `op` CLI 模式测试全部通过。
- PG17 集成测试（`scripts/test-db.sh`）覆盖 `GetCredentialProviderStatus`、`ListCredentials`、按次审批门禁、Parity 与前缀稳定性全通过。
- 一次性本地 Vaultwarden 容器 + 真实浏览器表单登录 E2E 实机验收通过，且验证日志、事件、数据库消息与 Transcript 零明文泄漏。
- 独立 Agent 复核（≤2 轮）通过，`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check` 零警告通过，并更新 `FP-074`。
