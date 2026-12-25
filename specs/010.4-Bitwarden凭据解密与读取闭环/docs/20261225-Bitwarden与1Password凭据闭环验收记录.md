# Spec 010.4 Bitwarden 与 1Password 凭据解密与读取闭环验收记录

- 验收日期：2026-12-25
- 对应 Spec：`specs/010.4-Bitwarden凭据解密与读取闭环/`
- 架构选型：Bitwarden / Vaultwarden 采用纯 Rust KDF（PBKDF2-HMAC-SHA256 / Argon2id）+ HKDF-Expand + EncString（Type 0/2 + Per-Cipher Key）+ RFC 6238 TOTP（详见 `design.md` §1.3）；1Password 复刻 `OutcomeGo` 官方 `op` CLI Service Account 路径并同步提供纯 Rust 1Password Connect Server 客户端。

---

## 一、实机验收：一次性本地 Vaultwarden 1.38.0 容器 + 真实 Chromium 浏览器登录表单

### 1.1 实机环境

- 密码库服务端：一次性本地 Docker 容器 `vaultwarden/server:latest`（Vaultwarden `v1.38.0`，`I_REALLY_WANT_VOLATILE_STORAGE=true`，临时回环端口，退出时 `docker rm -f` 自动销毁）
- 数据库：一次性临时 PostgreSQL 17 容器（`scripts/test-db.sh`，退出自动销毁）
- 服务端与 Worker：真实 `botseat-daemon --role=all` 子进程（捕获完整 stdout/stderr）
- 云电脑浏览器：`botseat-computer` `:8790` HTTP 路由 + 真实无头 Chromium（`chrome-headless-shell`）原生 WebSocket CDP
- 目标登录站：本地真实 HTTP 登录页（`GET /login` 表单 + `POST /login` 校验提交的 `username`、`password`、`totp`）

### 1.2 实测结果

- 账号初始化：向真实 Vaultwarden 1.38.0 注册测试账号（PBKDF2-HMAC-SHA256 600,000 次迭代 + HKDF-Expand 保护对称密钥）、签发个人 API Key（`client_id` / `client_secret`），写入真实 Type 2 EncString 加密登录项（`cipher_id=984d2d2c-d342-4b6c-9b8d-fb1d8a1280e4`，`enc_prefix=2.Pm9vtSND0I...`）。
- 实机发现并修复的真实协议问题：Vaultwarden 1.38.0 对 `POST /identity/connect/token` 强制要求 `Bitwarden-Client-Version` 请求头（否则返回 `400 version_header_missing`）；已在 `crates/botseat-plugins/src/connectors/bitwarden.rs` 中默认注入 `Bitwarden-Client-Name: cli` 与 `Bitwarden-Client-Version: 2026.10.1`。
- 全链路闭环实测通过（`spec010_4_credentials_browser_fill_e2e`：`1 passed; 0 failed`）：
  1. `POST /api/v0/plugin-connections/:id/test` 实连 Vaultwarden 1.38.0 通过（Vaultwarden 日志：`POST /identity/connect/token => 200 OK`、`GET /api/sync => 200 OK`）。
  2. Bot 经 `CallTool("builtin", "GetCredentialProviderStatus")` 获取提供方中性统计（`connected: true`，零密钥/标题/ID）。
  3. Bot 经 `CallTool("builtin", "ListCredentials", { site })` 同步并纯 Rust 解密 Login 元数据命中目标站点。
  4. Bot 经 `CallTool("builtin", "RequestCredentialReadApproval")` 创建 PG17 审批记录与 DM 审批卡片。
  5. 主人调用 `POST /api/v0/approvals/:id/approve` 批准。
  6. Bot 经 `CallTool("builtin", "ReadCredential", { fields: ["username", "password", "totp"] })` 消费审批、实连 Vaultwarden 1.38.0（`GET /api/ciphers/984d2d2c-d342-4b6c-9b8d-fb1d8a1280e4 => 200 OK` × 3）、纯 Rust 解密 Type 2 EncString 并计算实时 6 位 RFC 6238 TOTP，明文仅写入服务端短时 `SecureFillLease`，仅向模型返回不透明引用 `$BOTSEAT_CREDENTIAL_*`。
  7. Bot 尝试将 `$BOTSEAT_CREDENTIAL_PASSWORD_*` 传入 `browser_run_code` 时被 Worker 拦截拒绝（`credential_reference_forbidden`）。
  8. Bot 调用 `browser_fill_form`（携带不透明引用与 `submit: true`），Worker 经内部鉴权端点 `/api/internal/secure-fill/resolve` 解析并校验 `targetHostname == 127.0.0.1`，`botseat-computer` 写入真实 Chromium DOM 并提交登录表单，本地登录页验证收到的 `username`、`password` 与实时 6 位 `totp` 与原始值 100% 一致。
  9. **零明文泄漏审计全部通过**：自动扫描以下 7 个面均确认**零次出现** `username`、`password`、`totp`、`BW_MASTER_PASSWORD`、`BW_CLIENT_SECRET`：
     - `botseat-daemon` 完整 stdout/stderr 日志
     - 发往 LLM 的完整请求与工具结果 Transcript
     - PG17 `channel_messages`（含 DM 审批卡片与最终回复）
     - PG17 `run_items`
     - PG17 `events`
     - PG17 `context_sessions`（含 `modelReplayLog`）
     - PG17 `approval_requests`
  10. 一次性 Vaultwarden 容器与临时 PG17 容器均已自动销毁，无残留。

---

## 二、自动化单元测试与临时 PG17 集成测试结果

| 测试集 | 执行命令 | 结果 | 覆盖重点 |
| --- | --- | --- | --- |
| `botseat-plugins` 密码学与 1Password 单测 | `cargo test -p botseat-plugins --lib -- bitwarden onepassword catalog` | `12 passed; 0 failed` | PBKDF2-SHA256、Argon2id、HKDF-Expand、EncString Type 0/2、MAC 篡改拒绝、RFC 6238 TOTP、1Password Connect REST、1Password `op` CLI 隔离与令牌脱敏、插件目录与中英文本地化完整性 |
| `botseat-core` 工具契约单一真源 | `TZ=UTC` / `TZ=Asia/Shanghai` `node scripts/sync-tool-contracts.mjs` + `cargo test -p botseat-core tool_contracts` | `3 passed; 0 failed`（跨时区 SHA-256 一致） | `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential` 全归 Tier 3 `builtin` |
| `botseat-computer` 浏览器工具单测 | `cargo test -p botseat-computer --lib browser` | `3 passed; 0 failed` | 浏览器 CDP 与主机名/脱敏逻辑 |
| `botseat-server` 工具路由 Parity（PG17） | `bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling` | `5 passed; 0 failed` | `IMPLEMENTED_BUILTIN_TOOLS` 全量服务端路由零 404 |
| `botseat-server` 凭据闭环（PG17） | `bash scripts/test-db.sh -p botseat-server --test spec010_4_credentials_pg` | `1 passed; 0 failed` | Bitwarden（含错误主密码拒绝、Per-Cipher Key 解密 + TOTP）+ 1Password Connect 校验/状态/检索/审批/多字段原子消费/重放 403/跨 Bot 隔离/`secure-fill/resolve` |
| `botseat-server` 存量插件回归（PG17） | `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg` | `4 passed; 0 failed`（1 ignored 在线市场） | 存量 `/api/bitwarden/*` 路由已升级为真实 EncString 密文验证，向后兼容 |
| `botseat-worker` 前缀稳定性与 Parity（PG17） | `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity` | `4 passed; 0 failed` | 加入 4 个 Tier 3 凭据工具后跨轮 `tools_sha`/`system_sha`/`prompt_cache_key` 100% 恒定 |
| `botseat-daemon` 全栈实机 E2E（PG17 + Vaultwarden 1.38.0 + Chromium） | `bash scripts/test-db.sh -p botseat-daemon --test spec010_4_credentials_browser_fill_e2e`（直连一次性 Vaultwarden 1.38.0 容器） | `1 passed; 0 failed` | 搜索 → 审批 → 真解密 → 安全 DOM 填充与表单提交 → 7 个面零明文泄漏 |

---

## 三、独立复核整改闭环（Round 1）

独立复核 Agent 首轮审查发现 5 项阻塞问题与 5 项非阻塞改进，均已全部整改并完成回归验证：

1. **跨轮交互审批 `run_id` 失配**：`internal_tools.rs` 中 `ReadCredential` 改为 `run_id: None`，`spec010_plugins.rs` 中 SQL 条件改为 `($9::uuid IS NULL OR run_id IS NULL OR run_id = $9)`；已新增 `run_1` 申请 → Activity Panel 批准 → `run_2` 读取回归测试并通过。
2. **`bitwarden:*` / `1password:*` 插件工具死路**：在 `daemon_executor.rs`（`ChannelSendToUserHandler::handle_tool_rich`）统一拦截 6 个凭据插件工具并透明转发至服务端 `ListCredentials` / `RequestCredentialReadApproval` / `ReadCredential`。
3. **`connect_connection` 未实测校验与 `test_connection` 空字段放行**：在 `connections.rs` 两侧对 Bitwarden 与 1Password 均执行真实 `verify_connection()`，缺少必要凭据时返回 `501` 并置 `Error`；已新增 `connect` 错密码拒绝与 `test` 缺字段 `501` 回归测试并通过。
4. **`Computer` `type` 绕过 `targetHostname` 校验**：在 `handle_secure_computer_type` 补齐 `expected_hostname` 一致性检查与活动浏览器页面 `location.hostname` 失败关闭核验。
5. **Activity Panel 批准未生成 `read_lease_digest`**：在 `activity/mod.rs` 批准 `bitwarden_read` 时生成 SHA-256 `read_lease_digest` 并同步更新 DM 卡片 `cardState`。
6. **非阻塞改进**：`bitwarden.rs` / `onepassword.rs` 增加 8 MiB HTTP 响应上限；`onepassword.rs` 尊重 `allow_local_test_http` 并兼容 `BOTSEAT_OP_CLI_DIR` 及 `/workspace/.local/share/botseat/1password-cli/2.40.0/op`。
7. **Round 2 独立复核结论**：**PASS**（无阻塞问题，所有 5 项阻塞修复、非阻塞修复、文档与实机/PG17 回归测试均已逐行核验通过）。

---

## 四、诚实记录：未实机项与已知边界

1. **真实云端 1Password.com Service Account（`ops_...`）与真实云端 Bitwarden Cloud（`vault.bitwarden.com`）**：当前环境无外部付费云端 1Password.com Service Account 令牌及线上 Bitwarden Cloud 测试账号，故未针对公网 `my.1password.com` / `vault.bitwarden.com` 执行线上回放；1Password 的 Service Account `op` CLI 路径已通过独立隔离进程 + 模拟 `op` 二进制（含认证失败令牌脱敏与 `--otp` 读取）验证，Connect Server 路径已通过真实 HTTP REST 协议集成测试验证，Bitwarden 全协议解密已通过一次性真实 Vaultwarden 1.38.0 Docker 容器实机验证。
2. **Bitwarden 组织 Collection RSA-OAEP 加密密钥（EncString Type 3/4）**：纯 Rust 实现已支持个人密码库与对称组织密钥，但未引入 RSA-OAEP 组织私钥解密；遇到 Type 3/4 密文时显式返回 `bitwarden_org_rsa_unsupported`（不静默降级）。
3. **1Password Connect Docker 容器在线实机**：本机未配置 1Password `1password-credentials.json` 凭据文件（由 1Password.com 账号导出），故 1Password Connect 使用符合官方 `/v1/vaults` / `/v1/vaults/{vaultId}/items/{itemId}` REST 规范的本地协议测试服务验证，未起真实 `1password/connect-api` 容器。
