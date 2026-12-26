# 任务清单 - Bitwarden 与 1Password 凭据解密与读取闭环（人话版）

状态：DONE

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

---

## 阶段 1：密码库真解密与 1Password 原生插件实现

- [x] 1.1 实现 Bitwarden / Vaultwarden 纯 Rust KDF、EncString 解密、TOTP 与实时同步检索
  - 状态：DONE
  - 这一步到底做什么：升级 `crates/botseat-plugins/src/connectors/bitwarden.rs`，完整实现 PBKDF2-SHA256 / Argon2id 主密钥派生、HKDF-Expand、AES-256-CBC + HMAC-SHA256 EncString（Type 0/2）与 Per-Cipher Key 解密、RFC 6238 TOTP 生成、`/api/sync` 实时只读元数据搜索和连通性校验。
  - 做完你能看到什么：连真实 Vaultwarden 时能校验邮箱与主密码、搜出解密后的 Login 标题与 URI、读出解密后的 username / password / 6 位 TOTP。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §1.3、§2.3.1
  - 主要改哪里：
    - `crates/botseat-plugins/Cargo.toml`
    - `crates/botseat-plugins/src/connectors/bitwarden.rs`
    - `crates/botseat-plugins/src/connectors/mod.rs`
  - 这一步先不做什么：先不改服务端审批和浏览器填充。
  - 怎么算完成：
    1. PBKDF2 与 Argon2id、Type 0/2、Per-Cipher Key、MAC 校验失败与 TOTP 单测全部通过
    2. `verify_connection`、`search_login_items`、`fetch_approved_login_field` 全部真实解密且错误信息全脱敏
  - 怎么验证：
    - `cargo test -p botseat-plugins bitwarden`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.4
  - 对应设计：`design.md` §1.3、§2.3.1、§3.1

- [x] 1.2 实现原生 Rust 1Password 插件与双模式读取解密闭环
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins/plugins/1password/` 维护原创技能文档 `SKILL.md` 与中英文 locale（不照搬原仓库 shell 脚本），实现 `onepassword.rs` 原生 Rust 客户端（支持纯 Rust 路径定位的官方 `op` CLI Service Account 与 1Password Connect Server REST API，含参数防注入与脱敏 `Debug`/Drop 清零），并注册到插件目录、locales 与分发器。
  - 做完你能看到什么：插件目录出现 `1password`（`security` 分类），支持校验、只读检索 Login 条目与读取 username / password / TOTP。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §2.2、§3.1
  - 主要改哪里：
    - `crates/botseat-plugins/plugins/1password/**`
    - `crates/botseat-plugins/src/connectors/onepassword.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/locales.rs`
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`
    - `crates/botseat-plugins/src/connectors/mod.rs`
  - 这一步先不做什么：先不改浏览器填充。
  - 怎么算完成：
    1. `validate_builtin_catalog()` 通过，`1password` 与 `bitwarden` 清单声明完整工具集
    2. 1Password Connect 与 `op` CLI（含错误透传与瞬时重试）单测全部通过
  - 怎么验证：
    - `cargo test -p botseat-plugins onepassword catalog`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1–2.4
  - 对应设计：`design.md` §2.2、§3.1

---

## 阶段 2：工具契约、服务端审批路由与零明文浏览器填充

- [x] 2.1 更新工具契约单一真源与 `botseat-core` 注册表（Tier 3 合规）
  - 状态：DONE
  - 这一步到底做什么：在 `scripts/sync-tool-contracts.mjs` 与 `crates/botseat-core/assets/tool_contracts.json` 维护 `GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`、`ReadCredential` 契约，在 `crates/botseat-core/src/tool_contracts.rs` 登记至 `IMPLEMENTED_BUILTIN_TOOLS` 与只读列表（全部 Tier 3）。
  - 做完你能看到什么：`ToolContractRegistry::global()` 确定性加载上述 4 个 Tier 3 工具，不改动 Layer 0 顶层 `tools`。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `requirements.md` 需求 3
    - `design.md` §3.3
  - 主要改哪里：
    - `scripts/sync-tool-contracts.mjs`
    - `crates/botseat-core/assets/tool_contracts.json`
    - `crates/botseat-core/src/tool_contracts.rs`
  - 这一步先不做什么：不把凭据工具塞进 Tier 1 或 Tier 2。
  - 怎么算完成：
    1. 不同 `TZ` 运行同步脚本产物确定性一致，无动态日期与废弃工具名
    2. `cargo test -p botseat-core tool_contracts` 通过
  - 怎么验证：
    - `cargo test -p botseat-core tool_contracts`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4
  - 对应设计：`design.md` §2.2、§3.3

- [x] 2.2 贯通服务端连接校验、凭据工具路由、按次审批门禁与 `SecureFillLease` 解析端点
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 与 `botseat-db` 中实现 Bitwarden 与 1Password 真实连接校验、`GetCredentialProviderStatus`、`ListCredentials`、`RequestCredentialReadApproval`（含 DM 审批卡片）、`ReadCredential`（支持单字段与多字段按次消费审批并写入 `SecureFillLease`），升级 `/api/bitwarden/*` 与新增 `/api/credentials/*` 及内部 `POST /api/internal/secure-fill/resolve`。
  - 做完你能看到什么：所有凭据内部工具零 404；未审批/越权/过期/重放均返回 `403`；审批通过后返回 `$BOTSEAT_CREDENTIAL_*` 不透明引用且外部响应零明文。
  - 先依赖什么：1.1、1.2、2.1
  - 开始前先看：
    - `requirements.md` 需求 1、2、3、4
    - `design.md` §3.2、§3.3、§4.1、§4.2
  - 主要改哪里：
    - `crates/botseat-db/src/repos/spec010_plugins.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：暂不修改桌面端独立设置页布局。
  - 怎么算完成：
    1. `spec004_2_tools_and_scheduling` Parity 测试全绿
    2. `spec010_plugins_server_pg` 与 `spec010_4_credentials_pg` 全绿
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling --test spec010_plugins_server_pg --test spec010_4_credentials_pg`
  - 对应需求：`requirements.md` 需求 1–4
  - 对应设计：`design.md` §3.2、§3.3、§4.2

- [x] 2.3 打通 Worker 与 `botseat-computer` 零明文安全浏览器填充闭环
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-worker` 中将 4 个凭据工具接入 Tier 3 `builtin` 计划；在 `daemon_executor.rs` / `loop_runner.rs` 拦截 `browser_type`、`browser_fill_form` 与 `Computer` 的 `$BOTSEAT_CREDENTIAL_*` / `$BOTSEAT_BITWARDEN_*` 引用并经内部端点解析后下发给 `botseat-computer`，拒绝 `browser_run_code`/`Shell` 使用引用并双层脱敏；在 `botseat-computer/src/browser/tools.rs` 升级 `browser_fill_form` 与 `browser_type` 实现真实 DOM 写入、事件派发、主机名强校验与脱敏。
  - 做完你能看到什么：Bot 拿到不透明引用后调用 `browser_fill_form` / `browser_type`，浏览器真实输入框填入解密后的用户名和密码并提交，而 `run_items`、Transcript、`modelReplayLog` 和日志中全程只有不透明引用、零明文。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.2、§6.1
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-computer/src/browser/tools.rs`
  - 这一步先不做什么：不在 `botseat-computer` 持久化任何明文凭据。
  - 怎么算完成：
    1. `spec004_2_prefix_and_parity` 与 `botseat-computer` 浏览器工具单测全绿
    2. 联合集成测试验证真实 DOM 写入、错误主机名拒绝、过期引用失败关闭与零明文泄漏
  - 怎么验证：
    - `cargo test -p botseat-computer browser`
    - `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 3、4
  - 对应设计：`design.md` §2.3.2、§3.1、§6.1

---

## 阶段 3：实机验收、独立复核与交付

- [x] 3.1 一次性本地 Vaultwarden 容器 + 真实浏览器表单登录实机 E2E 验收与 1Password 闭环验收
  - 状态：DONE
  - 这一步到底做什么：启动一次性本地 Vaultwarden Docker 容器与真实浏览器登录表单测试页，跑通 Bot 搜索 → 请求审批 → 主人审批 → 真解密读取 → 浏览器自动填充并登录成功的全链路，并自动化扫描全部日志、PG17 事件/消息/运行项与 Transcript 确认零明文泄漏；同步完成 1Password Connect 与 `op` CLI 闭环验收，销毁一次性容器并落盘验收记录。
  - 做完你能看到什么：`docs/20261225-Bitwarden与1Password凭据闭环验收记录.md` 完整记录真实命令、真实响应、零明文断言结果及诚实的未实机项边界。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §7.3
  - 主要改哪里：
    - `specs/010.4-Bitwarden凭据解密与读取闭环/docs/20261225-Bitwarden与1Password凭据闭环验收记录.md`
    - `crates/botseat-server/tests/spec010_4_credentials_pg.rs`
    - `tests/blackbox/spec010_4_credentials_browser_fill_e2e.rs`
  - 这一步先不做什么：不把测试连到 `.env` 开发库，不遗留临时 Docker 容器。
  - 怎么算完成：
    1. 真实 Vaultwarden 容器实机登录表单测试通过且零明文泄漏
    2. 所有临时容器销毁干净
  - 怎么验证：
    - 实际执行 Vaultwarden E2E 与 `scripts/test-db.sh` 回归测试并核对输出
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.2、§7.3

- [x] 3.2 独立 Agent 复核（≤2 轮）、工程门禁、更新 FP-074 与最终检查
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 审查全部变更与 Spec 010.4 追踪一致性，修复所有实锤问题（最多 2 轮）；通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`；更新 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 的 `FP-074` 与所有 Spec 状态，最后按规范中文提交。
  - 做完你能看到什么：全仓门禁全绿、独立复核结论落盘、`FP-074` 如实反映现状、清晰干净的中文 Git 提交历史。
  - 先依赖什么：3.1
  - 开始前先看：
    - `AGENTS.md`
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 主要改哪里：
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
    - `specs/010.4-Bitwarden凭据解密与读取闭环/*`
  - 这一步先不做什么：不暂存或修改与本 Spec 无关的未提交工作区文件。
  - 怎么算完成：
    1. 独立 Agent 复核通过
    2. `fmt` / `clippy` / `deny` / PG17 回归测试全部通过
    3. 所有已完成的任务状态回写为 `DONE` 并勾选 `[x]`
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 补充记录：2026-12-26 独立复核跟进收口

- 已完成并验证（分支 `spec/010.4-followup`）：企业 Hub 指令与企业连接删除的 `SecureFillLease` 清理及凭据审批/卡片原子吊销（MAJOR 1–2）、运行/分支/群轮次/子代理停止及 `StopSubagent` 严格按 `run_id` 吊销审批与卡片（MAJOR 3 & MINOR 1）、`computerUse` 子代理 Tier 3 浏览器/桌面/凭据/插件工具白名单与 `<dynamic_tool_catalog>` 及裸名 `CallTool` 解析闭环（MAJOR 4）、过期审批卡片同步与 SSE `wakeup.notify()`（MINOR 3–4），并补齐对应 Worker 单测与 PG17 集成测试（MINOR 2 & 5）。
- 诚实边界：真实公网 Bitwarden Cloud / 1Password.com Service Account / 1Password Connect 容器及本轮 Vaultwarden Docker 容器重放未在本跟进批次执行（详见 `docs/20261225-Bitwarden与1Password凭据闭环验收记录.md` §4）。
