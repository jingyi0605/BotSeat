# Spec 010.4 Bitwarden 与 1Password 凭据解密与读取闭环验收记录

- 验收日期：2026-12-25
- 对应 Spec：`specs/010.4-Bitwarden凭据解密与读取闭环/`
- 架构选型：Bitwarden / Vaultwarden 采用纯 Rust KDF（PBKDF2-HMAC-SHA256 / Argon2id）+ HKDF-Expand + EncString（Type 0/2 + Per-Cipher Key）+ RFC 6238 TOTP（详见 `design.md` §1.3）；1Password 采用原生 Rust 客户端（`onepassword.rs`），支持隔离调用本机官方 `op` CLI（Service Account 模式，不内置第三方 shell 安装脚本）与纯 Rust 1Password Connect Server REST 客户端。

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

### 1.3 可复现运行命令说明（默认进程内 Mock 模式 vs 一次性 Docker Vaultwarden 实机模式）

- **默认自动化复现命令（无需外部容器，进程内真实 Type 2 EncString + 真实 `botseat-daemon` + 真实 Chromium CDP + 临时 PG17）**：
  ```bash
  bash scripts/test-db.sh -p botseat-daemon --test spec010_4_credentials_browser_fill_e2e
  ```
- **一次性 Docker Vaultwarden 实机复现步骤**：
  1. 启动临时无状态 Vaultwarden 容器：
     ```bash
     docker run -d --rm --name vw-e2e -p 127.0.0.1:18080:80 \
       -e I_REALLY_WANT_VOLATILE_STORAGE=true -e SIGNUPS_ALLOWED=true \
       vaultwarden/server:latest
     ```
  2. 注册测试账号、调用 `/api/accounts/api-key` 签发 `client_id` / `client_secret` 并写入一条 Type 2 EncString 加密登录项。
  3. 注入全部实机环境变量并执行 E2E 测试（完成后 `docker rm -f vw-e2e` 销毁）：
     ```bash
     BOTSEAT_LIVE_VAULTWARDEN_URL=http://127.0.0.1:18080 \
     BOTSEAT_LIVE_VAULTWARDEN_EMAIL=... \
     BOTSEAT_LIVE_VAULTWARDEN_CLIENT_ID=... \
     BOTSEAT_LIVE_VAULTWARDEN_CLIENT_SECRET=... \
     BOTSEAT_LIVE_VAULTWARDEN_MASTER_PASSWORD=... \
     BOTSEAT_LIVE_VAULTWARDEN_SECRET_USER=... \
     BOTSEAT_LIVE_VAULTWARDEN_SECRET_PASS=... \
     BOTSEAT_LIVE_VAULTWARDEN_TOTP_SEED=... \
     bash scripts/test-db.sh -p botseat-daemon --test spec010_4_credentials_browser_fill_e2e
     ```
  （注：本轮 Round-1 整改后已重新跑通默认模式 `spec010_4_credentials_browser_fill_e2e` 全链路 + 真实 Chromium 表单提交；一次性 Docker Vaultwarden `v1.38.0` 实机回放为初版实测记录，本轮未另行重跑容器实例。）

---

## 二、自动化单元测试与临时 PG17 集成测试结果

| 测试集 | 执行命令 | 结果 | 覆盖重点 |
| --- | --- | --- | --- |
| `botseat-plugins` 密码学、1Password 与分发单测 | `~/.cache/botseat-agents/build.sh cargo test -p botseat-plugins --lib -- bitwarden onepassword catalog dispatcher` | `15 passed; 0 failed` | 独立黄金向量（Python PBKDF2-SHA256、Node Argon2id、RFC 5869 HKDF-Expand、OpenSSL AES-256-CBC EncString Type 0/2）、MAC 篡改拒绝、RFC 6238 TOTP、1Password Connect REST、隔离 `op` CLI 与 `-` 参数注入拦截、密钥结构体 `Debug` 脱敏与 `Drop` 清零、`get_cfg_raw` 保留密码空白、目录与本地化完整性 |
| `botseat-core` 子代理门禁单测 | `~/.cache/botseat-agents/build.sh cargo test -p botseat-core --lib subagent` | `1 passed; 0 failed` | 非 `computerUse` 子代理禁用全部 4 个凭据工具 |
| `botseat-computer` 浏览器安全填充单测 | `~/.cache/botseat-agents/build.sh cargo test -p botseat-computer --lib browser` | `10 passed; 0 failed`（含 `browser::tools::tests` 7 项） | `__secretFill` 缺主机名失败关闭、主机名归一化与失配拒绝、凭据引用标记识别、表单/焦点脚本生成、原始/Debug/JSON/URL/Base64/HTML 多编码脱敏与 `fields[].value` 兜底采集、`browser_type` 焦点失败关闭 |
| `botseat-worker` 凭据与 `computerUse` 子代理单测 | `~/.cache/botseat-agents/build.sh cargo test -p botseat-worker --lib -- computer_use_subagent credential_redaction credential_plugin_tool_name secure_fill_purge_guard call_tool_bare_mcp_name` | `6 passed; 0 failed` | `computerUse` 子代理 Tier 3 凭据/浏览器/桌面/插件工具白名单与 `<dynamic_tool_catalog>`（不改动顶层 `tools`）、非 `computerUse` 子代理与零工具子代理隔离、`CallTool` 裸插件名规范化白名单校验、`SecureFillPurgeGuard::drop` 与 `purge_now` 清理、Base64/HTML 脱敏、`bitwarden:`/`1password:` 过滤 |
| `botseat-server` 工具路由 Parity（PG17） | `~/.cache/botseat-agents/build.sh bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling` | `5 passed; 0 failed` | `IMPLEMENTED_BUILTIN_TOOLS` 全量服务端路由零 404 |
| `botseat-server` 凭据闭环与安全回归（PG17） | `~/.cache/botseat-agents/build.sh bash scripts/test-db.sh -p botseat-server --test spec010_4_credentials_pg` | `2 passed; 0 failed` | Bitwarden/1Password 全流程、单次消费 `SecureFillLease` 默认值与 `owner_user_id`/`bot_id`/`run_id` 作用域绑定、`/api/internal/secure-fill/purge`、Activity Panel 撤销与过期卡片同步、企业 Hub 指令（`plugin_disabled`/`member_revoked`）与企业 `DELETE /api/plugins/connections/{id}` 租约清理及审批卡片吊销、`cancel_run`/`stop_channel_branch`/`stop_channel_round`/`stop_subagents_recursive`/`StopSubagent` 严格按 `run_id` 吊销审批与卡片、`expire_overdue_approvals` 卡片同步、断开/重配置/删除/卸载吊销、`vaultId` 绑定、空 `targetHostname` 拒绝、1Password `test` 错配切 `Error`、`executor`/例程拦截 |
| `botseat-server` 存量插件回归（PG17） | `~/.cache/botseat-agents/build.sh bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg` | `4 passed; 0 failed`（1 ignored 在线市场） | 存量 `/api/bitwarden/*` 路由向后兼容 |
| `botseat-worker` 前缀稳定性与 Parity（PG17） | `~/.cache/botseat-agents/build.sh bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity` | `4 passed; 0 failed` | Tier 3 凭据工具跨轮 `tools_sha`/`system_sha`/`prompt_cache_key` 100% 恒定 |
| `botseat-daemon` 全栈浏览器填充 E2E（PG17 + Chromium） | `~/.cache/botseat-agents/build.sh bash scripts/test-db.sh -p botseat-daemon --test spec010_4_credentials_browser_fill_e2e` | `1 passed; 0 failed` | 默认进程内加密 Vault + 真实 `botseat-daemon` + 真实 Chromium 表单填充提交 + 单次消费租约 + 7 个面零明文泄漏 |

---

## 三、独立复核整改闭环（含功能复核 Round 1 全量整改）

### 3.1 初轮结构复核整改

首轮结构复核发现的跨轮审批 `run_id`、插件工具转发、`connect/test` 实连校验、`Computer type` 主机名校验与 Activity Panel `read_lease_digest` 问题均已闭环。

### 3.2 独立功能复核 Round 1 整改（2026-12-25）

针对独立功能复核 Round 1 提出的全部阻塞、主要、次要与合规意见，已逐项完成代码修复与自动化回归：

1. **BLOCKER 1（`SecureFillLease` 单次消费与作用域绑定）**：Worker 两侧（`handle_secure_browser_fill` / `handle_secure_computer_type`）与服务端 `ResolveSecureFillRequest` 默认值统一改为 `consume = true`；`post_internal_secure_fill_resolve` 查询解析 Bot 的权威 `owner_user_id` 并强校验 `lease.owner_user_id == bot.owner_user_id`（未知 Bot 返 `403`，即使 `lease.bot_id == None` 也不得跨所有者读取）、校验 `bot_id` 与 `run_id`；新增 `POST /api/internal/secure-fill/purge` 并在轮次结束/报错与连接断开/删除/重配置时清空租约（取消与 panic 路径在下方 Round 2 进一步闭环）。
2. **BLOCKER 2（云电脑明文防泄漏与多编码脱敏）**：`screen/actions.rs` 的 `type` 动作改为通过 stdin（`xdotool type --clearmodifiers --delay 12 --file -`）传参，彻底消除 `/proc/<pid>/cmdline` 明文；Unicode `xclip` 粘贴后立即清空 X11 `clipboard`/`primary`；错误字符串绝不格式化 `args` 或输入文本；`daemon_executor.rs` 与 `browser/tools.rs` 的脱敏器升级覆盖原文、Rust `Debug` 转义、JSON 转义及大小写/`+` URL 编码。
3. **MAJOR 3（审批撤销、连接变更吊销、`vaultId` 与 `targetHostname` 强校验）**：`deny_request` 与 Activity Panel `reject` 支持所有者撤销已批准但未消费的 `bitwarden_read` 审批（清空 `read_lease_digest` 并清理对应租约）；连接断开/删除/重配置自动吊销待批与已批未消费凭据审批并清空租约；消费时严格以审批行内 `vaultId` 为准且拒绝请求传参篡改；审批申请/读取拒绝空或不可解析 `targetHostname`，`browser/tools.rs` 在 `__secretFill = true` 且缺主机名时失败关闭。
4. **MAJOR 4（密钥结构体脱敏 `Debug`、去 `Serialize` 与 `Drop` 清零）**：`BitwardenVaultConfig`、`BitwardenFetchedCredential`、`AuthenticatedVaultSession`、`BitwardenVaultClient`、`OnePasswordConfig`、`OnePasswordFetchedCredential`、`OnePasswordBackend`、`SecureFillLease`、`ResolvedSecureFill`、`ResolvedSecureFillEntry` 全部实现手工脱敏 `Debug` 与 `Drop` 挥发清零（`zeroize_string`），并移除敏感配置结构体的 `Serialize` 派生。
5. **MAJOR 5（子代理与例程门禁对齐）**：在 `botseat-core::subagent::dispatch` 将 4 个凭据工具从所有非 `computerUse` 子代理（含 `executor`/`knowledgeWork`）屏蔽；在 `internal_tool_bridge.rs` 对无人值守例程/自动化计划隐藏全部 4 个凭据工具；在服务端 `internal_tools.rs` 对 `GetCredentialProviderStatus` 与 `ListCredentials` 补齐与审批/读取一致的子代理及例程拦截。
6. **MAJOR 6（文档与单测诚实性）**：在 `browser/tools.rs` 新增 6 项真实单元测试；修正 `tasks.md` 错误路径为 `tests/blackbox/spec010_4_credentials_browser_fill_e2e.rs`；在本记录补齐可复现的默认模式与一次性 Docker Vaultwarden 启动命令及诚实范围说明。
7. **MINOR 7 & MINOR 8**：`1password` `test_connection` 凭据缺失时同步置 `Error`；`onepassword.rs` 拒绝 `-` 开头或含控制字符的 `item_id`/`vault_id`；`dispatcher.rs` 新增 `get_cfg_raw` 保留 `BW_MASTER_PASSWORD` 首尾空白；`browser_type` 焦点定位失败时失败关闭；`bitwarden.rs` 补充 Python/Node/OpenSSL 独立计算的 PBKDF2/Argon2id/HKDF/EncString Type 0 & 2 黄金向量单测；`list_credentials_core` 在无历史 `vault_index` 时将配置错误如实写入 `providerErrors`。
8. **MINOR 9 & EXTRA（禁止照搬原仓库代码）**：删除照搬的 `ensure-cli.sh` 与 `op.sh` 脚本并从 `catalog.rs` 与全部 Spec 010.4 文档中移除相关引用，改由 `onepassword.rs` 纯 Rust 路径定位器查找本机 `op` 二进制；在 `requirements.md` 的 Out of Scope 明确列出并说明原因：Outcome 级跨轮凭据授权、Bitwarden 邮箱别名消歧、细分传输失败分类枚举（`tls_untrusted` 等）与 1Password CLI 首次自动安装脚本（轮次级租约清理已在 BLOCKER 1 实现）。

### 3.3 独立功能复核 Round 2（PASS WITH FIXES）收口整改（2026-12-26）

针对 Round 2 复核提出的 4 项 Major 与 7 项 Minor 意见，全部完成代码修复与自动化回归：

1. **取消/停止/Panic 租约即时清理（MAJOR 1 & MINOR 5）**：在服务端 `cancel_run`、`stop_channel_branch`、`stop_channel_round`、`stop_bot` 与 `stop_subagents_recursive` 写入取消栅栏后立即调用 `state.plugins.purge_run_leases(...)`；Worker 侧在 `relay.rs` 全部 3 个 `Ok(None)` 取消分支显式调用 `executor.purge_run_secure_fill(...)`，并在 `daemon_executor.rs` 通过 `SecureFillPurgeGuard` Drop 守卫覆盖 Future 被取消或 panic unwind 场景；同时修正 `purge_run_leases(bot_id, Some(rid))` 仅清理匹配 `Some(rid)` 的租约（保留同 Bot 上无关的 `run_id = None` HTTP 租约，仅 `None` 通配全量清理）。若 Worker 进程发生 `SIGKILL`/OOM 硬崩溃，残余租约受 120s TTL 上限约束。
2. **插件卸载与 DM 审批卡片同步撤销（MAJOR 2 & MAJOR 3）**：`revoke_credential_approvals_for_connection` 与 `Spec010PluginRepo::uninstall_plugin` 改用单条 SQL CTE（`RETURNING message_id`）原子更新 `approval_requests` 与 `channel_messages.metadata.cardState = "rejected"`；`cleanup_persistent_plugin_on_uninstall`（及 `UninstallPlugin` 内部工具）在删行前逐连接清理 `SecureFillLease` 并吊销未消费凭据审批。
3. **`computerUse` 子代理与后台插件工具门禁（MAJOR 4、MINOR 6 & MINOR 7）**：`internal_tool_bridge.rs` 在 `SubagentType::ComputerUse` 分支经 Tier 3 `builtin` 惰性命名空间暴露 4 个凭据工具（保持顶层 `tools` 不可变），其余子代理与例程/后台自动化全部屏蔽；服务端 `internal_tools.rs` 4 个分支统一采用 `normalize_subagent_type(...) != SubagentType::ComputerUse` 与 `is_background_automation_origin(...)`（涵盖 `curation`/`voice_digest_silent`）；`DbPluginToolBridge` 新增 `with_exclude_credential_plugins(true)` 并在 `daemon_executor.rs` 过滤 `bitwarden:*`/`1password:*` 插件工具（覆盖非 `computerUse` 子代理与全部例程，含无 Bot 例程）。
4. **多编码脱敏、X11 健壮性与密钥清零（MINOR 8、MINOR 9 & MINOR 10）**：`browser/tools.rs` 与 `daemon_executor.rs` 新增标准/URL 安全（含/无填充）Base64 与 HTML 实体（`&amp;`/`&lt;`/`&gt;`/`&quot;`/`&#39;`/`&#x27;`/`&apos;`）脱敏变体；`collect_secret_values` 在 `__secretFill = true` 时即使未传 `__secretValues` 也采集 `fields[].value`；`screen/actions.rs` 在 `ctrl+v` 前校验 `xclip` 退出码并在失败时清空剪贴板，且 `xdotool` stdin 写入失败时回收子进程；`bitwarden.rs` 在 `derive_master_key` 后清零本地 `master_password` 副本并在 `generate_totp_code` 后清零原始 TOTP 种子。
5. **文档一致性修正（MINOR 11）**：移除 `requirements.md` 与 `design.md` 残留的 1Password 安装脚本表述，并如实记录取消/panic 清理机制与硬崩溃 120s TTL 上限。

### 3.4 独立复核跟进收口整改（2026-12-26）

针对独立复核确认 Round 1–2 后遗留的 4 项 Major 与 5 项 Minor 意见，全部完成修复与自动化回归：

1. **企业 Hub 指令吊销联动（MAJOR 1）**：`Spec011PluginRepo::revoke_connections_for_plugins_returning_ids` 与 `revoke_connections_not_in_allowlist_returning_ids` 改用单条原子 SQL CTE，在将受影响连接置为 `revoked` 的同时吊销其待批/已批未消费凭据审批并将 DM 审批卡 `cardState` 置为 `"rejected"`；`enterprise/template_routes.rs` 按返回连接 ID 逐一调用 `state.plugins.purge_connection_leases`。
2. **企业连接删除对齐（MAJOR 2）**：`DELETE /api/plugins/connections/{id}`（`enterprise/plugin_routes.rs`）对齐个人侧删除路径，删行前清理 `SecureFillLease`、吊销凭据审批与 DM 卡片，并在状态变更时调用 `state.wakeup.notify()`。
3. **停止/取消链路按 `run_id` 吊销审批与卡片（MAJOR 3 & MINOR 1）**：新增 `Spec010PluginRepo::revoke_credential_approvals_for_runs_in_tx`（严格限定 `run_id = ANY($3)`，不触碰其他运行或 `run_id IS NULL` 记录），并接入 `cancel_run`、`stop_channel_branch`、`stop_bot`、`stop_channel_round`、`stop_subagents_recursive` 同一停止事务内；内部工具 `StopSubagent` 同步补齐 `purge_run_leases(parent_bot_id, Some(child_run_id))` 与审批/卡片吊销。
4. **`computerUse` 子代理 Tier 3 端到端闭环（MAJOR 4）**：`DynamicToolCatalog` 新增 `all_eligible_tool_names`，`execute_subagent_turn` 复用与主代理一致的 `PluginToolBridge::dynamic_plugin_namespaces` 与 `render_dynamic_tool_catalog_with_caps` 将 `<dynamic_tool_catalog>` 渲染进静态 `system_prompt` 并把 Tier 3 浏览器/桌面/沙箱/凭据/插件工具纳入子代理 `allowed_tools`（顶层 `tools` 保持不可变、零手写 Schema、零轮中 `system` 消息）；`loop_runner.rs` 在 `allowed_set` 校验前先解析 MCP 裸工具名的规范 ID（`namespace:tool` / `namespace@account:tool`），确保 `CallTool("bitwarden", "search_bitwarden_items", ...)` 端到端可用且非 `computerUse` 子代理仍被 `tool_not_allowed` 拦截。
5. **过期卡片同步、SSE 唤醒与测试补齐（MINOR 2–5）**：`expire_overdue_approvals` 与 `activity/mod.rs` 过期分支同步清空 `read_lease_digest` 并置终端 `cardState`（外发草稿为 `"dismissed"`，凭据与插件写审批为 `"rejected"`，与桌面端现有卡片状态词表完全一致）；`deny_approval_request` 及个人连接重配置/删除补齐 `state.wakeup.notify()`；新增 `SecureFillPurgeGuard::drop`、`computerUse` 子代理白名单/裸名 `CallTool` 单测及覆盖 MAJOR 1–3 / MINOR 1–3 的 PG17 集成测试 `spec010_4_enterprise_revocation_stop_paths_and_expiration_card_sync`；如实修正本验收记录计数（`botseat-computer` 为 `10 passed`，`botseat-daemon` 全栈 E2E 与真实云端/Docker Vaultwarden 实例本轮跟进整改未重新执行，保留原实测日期与边界说明）。

---

## 四、诚实记录：未实机项与已知边界

1. **真实云端 1Password.com Service Account（`ops_...`）与真实云端 Bitwarden Cloud（`vault.bitwarden.com`）**：当前环境无外部付费云端 1Password.com Service Account 令牌及线上 Bitwarden Cloud 测试账号，故未针对公网 `my.1password.com` / `vault.bitwarden.com` 执行线上回放；1Password 的 Service Account `op` CLI 路径已通过独立隔离进程 + 模拟 `op` 二进制（含认证失败令牌脱敏与 `--otp` 读取）验证，Connect Server 路径已通过真实 HTTP REST 协议集成测试验证，Bitwarden 全协议解密已通过一次性真实 Vaultwarden 1.38.0 Docker 容器实机验证。
2. **Bitwarden 组织 Collection RSA-OAEP 加密密钥（EncString Type 3/4）**：纯 Rust 实现已支持个人密码库与对称组织密钥，但未引入 RSA-OAEP 组织私钥解密；遇到 Type 3/4 密文时显式返回 `bitwarden_org_rsa_unsupported`（不静默降级）。
3. **1Password Connect Docker 容器在线实机**：本机未配置 1Password `1password-credentials.json` 凭据文件（由 1Password.com 账号导出），故 1Password Connect 使用符合官方 `/v1/vaults` / `/v1/vaults/{vaultId}/items/{itemId}` REST 规范的本地协议测试服务验证，未起真实 `1password/connect-api` 容器。
