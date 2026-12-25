# Spec 010.4 - Bitwarden 与 1Password 凭据解密与读取闭环

状态：DONE

## 概览

本 Spec 补齐 BotSeat（`botseat-rs`）密码库凭据管理与安全填充的完整闭环，覆盖：

1. **Bitwarden / Vaultwarden 真解密与同步闭环**：以纯 Rust 实现 PBKDF2-HMAC-SHA256 / Argon2id 主密钥派生、HKDF-Expand 密钥延展、EncString（Type 0 / Type 2 AES-256-CBC + HMAC-SHA256）解密、Per-Cipher Key 解密与 RFC 6238 TOTP 生成，支持真实 Bitwarden Cloud 与自托管 Vaultwarden 的连通性校验、只读元数据检索与获批字段真解密。
2. **1Password 原生双模式读取解密闭环**：在 `botseat-plugins` 内原生实现 `1password` 插件清单、技能文档与双语资源（不内置原仓库 shell 脚本），支持官方 `op` CLI Service Account（`OP_SERVICE_ACCOUNT_TOKEN`，经纯 Rust 路径解析器定位本机已安装或 `BOTSEAT_OP_CLI_PATH` 指定的 `op` 二进制）与自托管 1Password Connect（`OP_CONNECT_HOST` + `OP_CONNECT_TOKEN`）两种模式的连通性校验、只读 Login 检索、按次审批读取（含 username / password / TOTP）与安全填充。
3. **统一凭据工具路由与静态三级注入合规**：路由 `ListCredentials`、`GetCredentialProviderStatus`、`RequestCredentialReadApproval`、`ReadCredential` 及插件工具（`bitwarden:*` / `1password:*`），全部归入 Tier 3，严格遵守 `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`。
4. **安全浏览器填充（Secure Browser-Fill）闭环**：获批读取后仅向模型返回不透明引用（`$BOTSEAT_CREDENTIAL_<FIELD>_<HEX>`），明文仅驻留于服务端短时 `SecureFillLease`；Worker 在调用 `browser_type` / `browser_fill_form` / `Computer` 前通过内部鉴权通道解析并校验目标主机名，由 `botseat-computer` 写入真实 DOM 并全链路脱敏，确保明文永不进入对话上下文、事件流、日志或 Transcript。

## 文档索引

- [requirements.md](requirements.md)：完整功能需求、安全边界、非功能需求与验收标准
- [design.md](design.md)：架构选型（纯 Rust KDF/EncString vs `bw` CLI 决策说明）、1Password 双模式设计、数据结构、接口契约与零明文浏览器填充链路
- [tasks.md](tasks.md)：分阶段可执行任务清单与验证状态
- [docs/README.md](docs/README.md)：验收记录与补充材料目录
