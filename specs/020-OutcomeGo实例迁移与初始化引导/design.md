# 设计文档 - OutcomeGo 实例迁移与初始化引导

状态：IN_PROGRESS

## 1. 概述

### 1.1 目标

- 彻底修复 `botseat-db` 的 OutcomeGo（v1）→ BotSeat（v2）导出/导入数据保真度与外键/路径/加密缺陷；
- 建立统一的 OutcomeGo 实例来源抽象（`LocalDocker` 与 `RemoteSsh`），用同一套协议完成本机自动发现与远端 SSH 在线拉取；
- 在 `botseat-cli`、`apps/desktop/src-tauri` 与桌面端 `SignInFlow` / 初始化向导中打通端到端迁移与原账号登录体验。

### 1.2 覆盖需求

- `requirements.md` 需求 1（REQ-020-1）：旧库导出/导入完整性、资产路径、模型服务商、settings 与旧密文修复
- `requirements.md` 需求 2（REQ-020-2）：非数据库卷与工作区文件迁移
- `requirements.md` 需求 3（REQ-020-3）：本机 OutcomeGo（Docker）实例自动发现
- `requirements.md` 需求 4（REQ-020-4）：远端 SSH 主机在线发现与拉取迁移
- `requirements.md` 需求 5（REQ-020-5）：CLI 初始化迁移编排与原账号保留
- `requirements.md` 需求 6（REQ-020-6）：桌面端初始化向导集成

- [需求 7](requirements.md)（REQ-020-7）：统一初始化与远程目标，对应 §7 与 [阶段 5](tasks.md)。

### 1.3 技术约束

- 后端/CLI：Rust 2024（`botseat-core`、`botseat-db`、`botseat-cli`），遵循单向分层依赖与 `deny.toml` 许可/漏洞约束；
- SSH 传输：复用宿主机原生 OpenSSH 客户端（macOS / Linux / Windows 10+ 均内置），零新增 C/第三方 crate 依赖；密钥/agent 认证使用 `-o BatchMode=yes`，密码认证使用 OpenSSH 原生 `SSH_ASKPASS` + `SSH_ASKPASS_REQUIRE=force`（由 `botseat` 内置一次性隐藏子命令 `--internal-ssh-askpass` 从受保护临时句柄读取口令后立即销毁，保证二进制 stdout 流不被 PTY 破坏）；
- 桌面宿主与前端：Tauri v2 + React + TypeScript，复用水晶液态玻璃组件库与 `local-deploy:progress` NDJSON 事件通道；
- 数据库测试：全部 PG17 迁移与集成测试通过 `bash scripts/test-db.sh` 一次性临时 PG17 容器运行。

---

## 2. 架构

### 2.1 系统结构

```
Desktop SignInFlow / MigrateWizard (React)
        │  Tauri IPC (stdin JSON, zero secret argv)
        ▼
apps/desktop/src-tauri/src/local_deploy/ (Tauri Host)
        │  spawn `botseat migrate discover` / `botseat bootstrap --json-progress` / `botseat migrate push`
        ▼
crates/botseat-cli/src/commands/migrate*.rs + bootstrap.rs
        ├── SourceTransport::LocalDocker   (本机 fs + docker CLI)
        └── SourceTransport::RemoteSsh     (OpenSSH exec + -L 端口转发 + tar 流)
                │
                ▼  (PG17 回环连接 + .env 密钥 + /home/box/.pi/agent + 卷流)
crates/botseat-db/src/archive/{mod.rs, legacy_v1.rs, legacy_crypto.rs, legacy_providers.rs}
                │
                ▼  (原子导入 + 两级资产落盘 + 工作区/agent-data 恢复)
BotSeat 目标（新建本机服务，或通过 /api/auth/setup/import 初始化已连接的个人服务）
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-db/src/archive/legacy_crypto.rs` | 解密 OutcomeGo 旧格式密文（`VoiceSettings`、`ApnsSettings`、`Transcription`）并重加密为 BotSeat AES-256-GCM 格式 | 源密文、`source_auth_secret`、`source_control_token`、`target_auth_secret` | BotSeat 密文或明文 |
| `crates/botseat-db/src/archive/legacy_providers.rs` | 解析 OutcomeGo `/home/box/.pi/agent/{auth.json,models.json,account-credentials.json}` 与 `transcription.json` | JSON 文件字节、密钥 | `inference_providers` 行与 `system_settings(inference/transcription)` 行 |
| `crates/botseat-db/src/archive/legacy_v1.rs` | 119 表 → 84 表导出转换、资产全量扫描、camelCase settings 对齐、可空外键修复、`TD-002-1` 与 `0002`～`0013` 补齐 | 源 PG17 `PgPool`、`ExportOptions` | `Portable Archive v1` 目录与导出摘要 |
| `crates/botseat-db/src/archive/mod.rs` | 资产两级分片落盘（`<sha[0..2]>/<sha256>`）、原子导入、导入后回填 `is_primary` | 归档目录、`ImportOptions` | `ImportSummary` |
| `crates/botseat-cli/src/migrate_source/` | 本机/SSH 统一发现、SSH AskPass 封装、OutcomeGo PG 临时回环桥接、Docker 卷流式提取 | `LocalSourceSpec` / `SshSourceSpec` | 发现清单、PG 回环地址、本地暂存文件与卷数据 |
| `crates/botseat-cli/src/commands/{migrate.rs,bootstrap.rs}` | `migrate discover`、`migrate pull`、`migrate push` 及 `bootstrap` 迁移模式编排 | CLI 参数 + stdin JSON | NDJSON 进度流与最终摘要 |
| `crates/botseat-server/src/auth/setup.rs` | 初始化授权、归档校验、用户表互斥与恢复 | 一次性初始化码或上传票据、归档 | 票据或迁移摘要与用户名 |
| `apps/desktop/src-tauri/src/local_deploy/mod.rs` | 暴露发现与迁移 IPC 命令、管理进度流与取消句柄 | 前端请求 | 发现结果 / 进度事件 / 执行结果 |
| `apps/desktop/src/features/settings/OutcomeGoMigrateWizard.tsx` | 初始化界面迁移向导（本机发现卡片 + SSH 表单 + 进度条 + 迁移报告） | 用户交互 | 迁移完成并跳转原账号登录 |

### 2.3 关键流程

#### 2.3.1 本机 OutcomeGo 实例发现与拉取流程

1. 扫描候选目录（`~/.botseat`、`~/.outcomego`、`$XDG_CONFIG_HOME/{botseat,outcomego}`、Windows `%LOCALAPPDATA%\{botSeat,BotSeat,OutcomeGo}`）及 `docker volume ls` 中匹配 `*_botseat_postgres` / `botseat_postgres` 的项目；
2. 对每个候选实例只读解析 `.env`（脱敏读取是否存在 `BOTSEAT_AUTH_SECRET` / `BOTSEAT_CONTROL_TOKEN` 与 PG 连接参数）、`compose.yaml`/`docker-compose.yml`、容器运行状态与卷列表；
3. 用户确认迁移后，按选项停止源端 `server`/`worker`/`computer` 容器（保留 `postgres` 且不删除任何卷）；
4. 若源端 `postgres` 容器正在运行但未暴露宿主机端口，启动一次性临时桥接容器（`--network container:<pg_container>` 或 `postgres:17-alpine` 只读挂载 `botseat_postgres` 卷）绑定到本机 `127.0.0.1:<ephemeral_port>:5432`；
5. 提取 `botseat_computer_home` 中的 `.pi/agent/{auth.json,models.json,account-credentials.json}` 与 `botseat_agent_data` 中的 `transcription.json`，连同源 `.env` 密钥一起传入 `PortableArchive::export_from_legacy_v1`；
6. 流式导出/复制 `botseat_assets`、`botseat_workspace`、`botseat_agent_data` 至暂存或目标目录，启动 BotSeat 目标 PG17，执行原子 `import_into`，将资产按 `<sha[0..2]>/<sha256>` 落盘至真实 `BOTSEAT_ASSET_DIR`，并恢复工作区与 `agent-data`；
7. 销毁临时桥接容器，保留源端目录与数据卷不变，启动 BotSeat 并验证 `/api/v0/health`，跳过 `owner-credentials setup`，返回原所有者用户名。

#### 2.3.2 远端 SSH 主机发现与在线拉取流程

1. 用户在初始化界面输入 SSH 主机、端口、用户名、认证方式（`agent` / `key` / `password`）及可选远端目录；
2. CLI 通过 `SshTransport` 执行单条只读探测脚本（检测 Docker 可用性、候选安装目录、Compose 项目、含 `botseat_postgres` 的卷及容器状态），返回远端实例列表；
3. 用户选中远端实例开始迁移：
   - （可选，默认开启）通过 SSH 停止远端 OutcomeGo 的 `server`/`worker`/`computer` 容器；
   - 在远端确认或启动一个仅监听远端 `127.0.0.1:<remote_pg_port>` 的临时 PG17 桥接（连接到远端 `postgres` 容器网络或挂载其 `botseat_postgres` 卷）；
   - 启动 `ssh -N -L 127.0.0.1:<local_port>:127.0.0.1:<remote_pg_port>` 隧道；
   - 读取远端 `.env`（内存驻留，不落盘）、通过 `docker run --rm -v <vol>:/src:ro alpine sh -c 'tar -cf - -C /src ...'` 经 SSH stdout 拉取 `.pi/agent/*`、`transcription.json`、`botseat_assets`、`botseat_workspace`、`botseat_agent_data`；
   - 本机 `botseat-db` 直连 `127.0.0.1:<local_port>` 执行 `export_from_legacy_v1` 并导入目标 BotSeat PG17；
   - 关闭 SSH 隧道与远端临时桥接容器（通过 `Drop` guard 保证异常也自动清理）。

---

## 3. 组件和接口

### 3.1 `ExportOptions` 扩展（`crates/botseat-db`）

覆盖需求：REQ-020-1、REQ-020-2

```rust
pub struct ExportOptions {
    pub auth_secret: Vec<u8>,
    /// Optional OutcomeGo `BOTSEAT_CONTROL_TOKEN` for decrypting legacy APNs keys.
    pub control_token: Option<Vec<u8>>,
    pub asset_root: Option<PathBuf>,
    /// Optional OutcomeGo `agent-data` root (contains `transcription.json`, agent attachments, avatars).
    pub agent_data_root: Option<PathBuf>,
    /// Optional OutcomeGo `/home/box/.pi/agent` dir (contains `auth.json`, `models.json`, `account-credentials.json`).
    pub pi_agent_dir: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub companion_volumes: Vec<CompanionVolume>,
}
```

### 3.2 旧密文解密契约（`legacy_crypto.rs`）

覆盖需求：REQ-020-1

| 源数据 | 源密钥派生 | 源密文布局 | 目标存储位置与加密 |
| --- | --- | --- | --- |
| `VoiceSettings` 各 API Key | `SHA-256("openteam-voice-settings-v1:" + BOTSEAT_AUTH_SECRET)` | `base64([iv(12)][tag(16)][ct])` | `system_settings(voice)` 各字段，BotSeat `encrypt_voice_secret` |
| `ApnsSettings.encryptedPrivateKey` | `SHA-256("botseat-apns-v1:" + BOTSEAT_CONTROL_TOKEN)` + AAD `JSON(["global", keyId, teamId, topic])` | `"enc:v1:" + base64([iv(12)][tag(16)][ct])` | `system_settings(apns)`，BotSeat `encrypt_voice_secret`（base64 AES-256-GCM） |
| `agent-data/transcription.json` `encryptedApiKey` | `SHA-256("openteam-transcription-v1:" + BOTSEAT_AUTH_SECRET)` | `base64([iv(12)][tag(16)][ct])` | `system_settings(transcription)` `StoredTranscriptionSettings.encryptedApiKey` |
| `WebToolProvider.secret` | OutcomeGo 明文 | 原始字符串 | `system_settings(web_tool_providers)` 按 `"<tool>:<provider>"` 加密存储 |
| `PluginConnection.credentials` / `ProcessSecret.value` / `AutomationWebhook.signing_secret` | OutcomeGo 明文 | JSON / 字符串 | 对应 `*_enc` `BYTEA` 列（BotSeat `encrypt_secret`） |

### 3.3 `system_settings` 运行时对齐契约

覆盖需求：REQ-020-1

- **`features`**：`outcomesEnabled`、`streamBotReplies`、`plannerBotId`、`reviewerBotId`、`plannerModel`、`reviewerModel`、`utilityModel`、`routineModel`、`environmentNote`、`taskPolicy`、`activityPanelSince`（全部 `camelCase`）。
- **`notification_preferences`**：`smartEnabled`、`botMessageLevel`、`pluginSubscriptions`。
- **`user_time_zone`**：`detectedTimeZone`（来自 OutcomeGo `detected`）、`overrideTimeZone`（来自 OutcomeGo `override`）。
- **`user_location`**：按 `owner_user_id` 为外层键组织 `{ "<userId>": { "sharing": { "enabled", "revision" }, "location": { "latitude", "longitude", "accuracyMeters", "capturedAt", "device" } } }`，与 `crates/botseat-server/src/settings/location.rs` 完全对齐。
- **`image_generation`**：`providerId`、`modelId`、`editProviderId`、`editModelId`、`maxCallsPerTurn`。
- **`web_search` / `web_fetch`**：`providers`、`strategy`、`cursor`。
- **`web_tool_providers`**：`{ "<tool>:<provider>": { "encryptedSecret", "secretFingerprint", "check": { "status", "message", "checkedAt" } } }`。
- **`voice`**：严格匹配 `crates/botseat-server/src/voice/settings.rs::StoredVoiceSettings`（`enabled`、`defaultProvider`、`volcengine.{baseUrl,sttUrl,ttsUrl,resourceId,ttsResourceId,encryptedApiKey}`、`deepgram.*`、`gemini.*`、`sttModel`、`ttsModel`、`voice`、`language`、`narrationModel`、`interaction`、`routing`、`compatSttKeyEnc`、`compatTtsKeyEnc`）。
- **`transcription`**：严格匹配 `StoredTranscriptionSettings`（`enabled`、`provider`、`baseUrl`、`model`、`language`、`encryptedApiKey`）。

### 3.4 AI 模型服务商提取契约（`legacy_providers.rs`）

覆盖需求：REQ-020-1

- 读取 `models.json`（`{ providers: { "<id>": { name, baseUrl, api, apiKey, models: [...] } } }`）与 `auth.json`（`{ "<id>": { type: "api_key"|"oauth", key, access, refresh, expires, ... } }`）以及 `account-credentials.json`（如存在，合并至 `accountSlots`）；
- 映射 `api` → BotSeat `api_format`（`openai-completions` / `openai-responses` / `anthropic-messages` / `google-generative-ai`），对内置服务商补全默认 `display_name`/`base_url`/`api_format`；
- 凭据对象经 `encrypt_secret(auth_secret, json_bytes)` 写入 `inference_providers.credentials_enc`，自定义服务商标记 `is_custom = true`；
- 若 `models.json` 或 Bot 配置中存在默认 `provider`/`model`，写入 `system_settings(namespace = 'inference')`（`InferenceSelectionSettings`：`providerId`、`modelId`、`reasoning`）。

### 3.5 CLI 接口契约

覆盖需求：REQ-020-3、REQ-020-4、REQ-020-5

1. **`botseat migrate discover`**
   - 本机模式：`botseat migrate discover [--dir <path>]`
   - SSH 模式：`botseat migrate discover --ssh-stdin`（从非 TTY stdin 读取 JSON：`{ host, port, username, auth: { kind: "agent"|"key"|"password", keyPath?, password?, passphrase? }, remoteDir? }`）
   - 输出 JSON：`{ schemaVersion: 1, instances: [DiscoveredOutcomeGoInstance] }`
2. **`botseat migrate pull`**
   - 从 stdin JSON 读取 `MigrationSourceSpec`（`local` 或 `ssh`），执行完整发现校验 → 拉取 → 导入至目标 BotSeat PG17 与资产/工作区目录，支持 `--json-progress`。
3. **`botseat bootstrap --json-progress` 迁移扩展**
   - `BootstrapStdinPayload` 中 `owner` 变为可选，新增可选 `migration: BootstrapMigrationInput`（`sourceKind: "local" | "ssh"`、目标实例标识、SSH 凭据、`stopSourceServices: bool`）；
   - 当 `migration` 存在时：允许省略 `owner`，在目标数据库就绪后执行迁移导入并跳过 `owner-credentials setup`，最终 `result` 事件返回 `migrated: true`、`ownerUsername`、`migrationSummary`（`tablesImported`、`totalRecords`、`assetsImported`、`providersImported`、`workspaceFilesCopied`、`warnings`、`reauthNotice`）。

4. **`botseat migrate push`**
   - 通过 stdin 读取 `{ targetUrl, setupCode?, migration }`，先获目标授权，再导出与上传。返回已连接的 `url`、`username` 和 `migrationSummary`。详见 §7。

### 3.6 Tauri IPC 接口契约

覆盖需求：REQ-020-6、REQ-020-7

- `local_migrate_discover_local(custom_dir?: string)` → `DiscoverOutcomeGoResponse`
- `local_migrate_discover_ssh(req: SshDiscoverRequest)` → `DiscoverOutcomeGoResponse`
- `local_migrate_start(req: LocalMigrateStartRequest)` → `CliCommandOutcome`（复用 `local-deploy:progress` 事件流与 `local_deploy_cancel`）

---

## 4. 数据与状态模型

### 4.1 资产路径统一规则

- **源端探测优先级**（`export_assets_from_entries`）：
  1. `<asset_root>/<sha256>.blob`（OutcomeGo 标准格式）
  2. `<asset_root>/<sha[0..2]>/<sha256>`（BotSeat v2 标准格式）
  3. `<asset_root>/<storage_path>`
  4. `<asset_root>/<sha256>`（旧平铺格式）
  5. 若提供 `agent_data_root`，回退检查 `<agent_data_root>/attachments/<sha256>` 及 agent 附件路径
- **目标端落盘格式**（`PortableArchive::import_into`）：
  - 统一写入 `<asset_root>/<sha[0..2]>/<sha256>`，同时保持 `assets.storage_path = "<sha[0..2]>/<sha256>"` 与 `botseat-server/src/assets/store.rs` 100% 一致。

### 4.2 迁移阶段状态机（NDJSON `stage`）

| 阶段 | 含义 | 失败策略 |
| --- | --- | --- |
| `detect` | 检测宿主环境、端口、引擎与迁移源有效性 | 直接返回可读错误，不改任何文件 |
| `source_prepare` | 校验源实例、（可选）暂停源端写入并建立 PG17 桥接/SSH 隧道 | 清理临时隧道与容器，提示手动恢复已停止的服务 |
| `export_db` | 导出 119 表 JSONL、解密重加密配置、提取模型服务商与资产清单 | 清理暂存目录与桥接 |
| `pull_files` | 拉取资产、工作区与 `agent-data` 文件（含 SHA-256 校验） | 清理暂存目录与桥接 |
| `engine` / `configure` / `database` | 准备目标 BotSeat 运行时（Native 或 Docker）与全新 PG17 | 按原有回滚逻辑恢复配置 |
| `import_db` | 单事务原子导入 PG17 并回填 `is_primary` 等字段 | PG17 事务回滚，零脏数据 |
| `restore_files` | 资产两级落盘、恢复工作区与 `agent-data` | 仅清理本次新建的文件与目录 |
| `start` / `health` | 启动 BotSeat 并等待 `/api/v0/health` 就绪 | 提交前按原流程回滚，已提交迁移则保留目标配置并提示重试启动 |

---

## 5. 错误处理

### 5.1 错误类型与可读反馈

- `ssh_auth_failed`：SSH 认证失败（密钥被拒或密码错误），提示核对用户名/密钥/密码；
- `ssh_unreachable`：无法连接 SSH 主机或超时；
- `source_not_found`：未在指定本机/远端路径发现有效的 OutcomeGo 实例（缺少 `botseat_postgres` 或 `.env`）；
- `docker_unavailable_on_source`：源端宿主机未安装或当前用户无权访问 Docker；
- `source_secret_missing`：源端 `.env` 缺少 `BOTSEAT_AUTH_SECRET`（无法解密旧密文）；
- `migration_import_failed`：目标 PG17 原子导入失败（已自动回滚，源端无损）。

### 5.2 脱敏约束

- SSH 密码、私钥口令、`BOTSEAT_AUTH_SECRET`、`BOTSEAT_CONTROL_TOKEN`、`DATABASE_URL` 全部注册到 `SensitiveRedactor`，任何 stdout/stderr、NDJSON 事件、日志文件与 Tauri 错误响应均不得出现明文。

---

## 6. 验证策略

1. **单元测试与 PG17 集成测试（`bash scripts/test-db.sh`）**：
   - 构造贴近真实 OutcomeGo 的 PG17 夹具（含 Better Auth scrypt 用户、带 `assetId` 的 `LibraryEntry`/`OutcomeOutput`/`ChannelMessage` 附件、`.blob` 磁盘文件、OutcomeGo 真实加密的 `VoiceSettings`/`ApnsSettings`/`transcription.json`、明文 `WebToolProvider`、`auth.json`+`models.json`、可空外键 `ExternalChannelMapping`/`OutcomeEvidence`/`AutomationWebhook`、软删与暂停 `Routine`、多 Bot 无 `is_primary`）；
   - 验证 `export_from_legacy_v1` → `import_into` 后，用 BotSeat 真实 `IdentityRepo`、`ModelSettingsRepo`、`InferenceProviderRepo`、`VoiceRepo`、`AssetStore`、`verify_and_maybe_upgrade_password` 直接读取与校验，确保 100% 业务链路可用。
2. **CLI 与 SSH 真实集成测试**：
   - 本机发现 + 本地桥接拉取测试；
   - SSH 传输（AskPass、命令执行、端口转发与参数转义）测试；
   - `botseat bootstrap` 迁移模式 NDJSON 事件流与跳过新建账号测试。
3. **桌面端前端与 Tauri 验证**：
   - `cargo test`（含 `apps/desktop/src-tauri`）、`pnpm/npm` 前端类型检查与 Vitest 单测（覆盖本机发现卡片、SSH 表单、迁移进度与完成跳登录）。
4. **全量工程门禁与独立 Agent 复核**：
   - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`；
   - 独立复核 Agent 全量走查（最多 2 轮整改闭环）。

## 7. 统一初始化与远程目标

对应 [需求 6、7](requirements.md) 与 [任务 5.1～5.4](tasks.md)。

- `SignInFlow` 在本机部署与可初始化的个人服务中复用初始化选择，默认全新创建。目标绑定已探测地址，切换地址清空授权信息。迁移时隐藏新账号表单，已有服务不显示安装参数。旧版服务未声明 `setupVersion: 1` 时保持原行为。
- 在目标主机执行 `curl -X POST http://127.0.0.1:8787/api/auth/setup/code`（按实际端口调整，容器内执行）。仅直接回环、无浏览器来源请求可签发，15 分钟内有效，重新签发使前码失效。远程创建管理员通过 `POST /api/auth/setup` 的 `setupCode` 授权，本机创建保持兼容。
- 桌面通过 stdin 将目标、初始化码和来源交给 `botseat migrate push`。CLI 在暂停源端前调用 `POST /api/auth/setup/prepare`，使用初始化码换取一次上传票据（有效期 1 小时）。CLI 用票据作为临时归档密钥，复用本机或 SSH 导出，通过 `POST /api/auth/setup/import` 上传 tar，禁止重定向。上传不传源端密钥、数据库地址或 SSH 凭据。
- 目标只接收普通文件及目录，校验路径、清单与内容摘要。持有与首位管理员创建相同的用户表锁，再检查目标为空。恢复资产、工作区和机器人文件，成功后提交数据库并返回原用户名；错误回滚，不覆盖目标已有文件。工作区须可写，容器使用只读挂载时应在迁移前调整挂载或取消复制工作区。远程路径不写本机安装记录。
- 每次扫描绑定当前连接参数，切换来源或修改连接信息后废弃旧结果。CLI 重新发现并严格匹配来源。优先使用已发布的 PostgreSQL 端口或 SSH 可达的容器地址。无法直连时仅允许在开启暂停后停止运行中的数据库并使用临时桥接。列举、停止失败均中止，停掉的源服务须手动重启。
- 工作区与机器人文件分别使用 `workspace_digest` 和 `companion_volumes[agent-data].sha256` 记录目录树摘要。上传后先验证，再以 `RestoredFiles` 独占创建目标文件，事务提交前失败按逆序清理新增目录。新建 Docker 目标先检查卷为空，使用禁止覆盖的模式解包。通过 `DockerRestore` 保留本次暂存文件的清理清单，解包出错或事务未提交时删除清单内的文件，按倒序移除空目录。进入导入阶段后不再提供取消，服务端独立执行最终提交，避免连接断开中断提交。
- 本机部署先准备运行时，将迁移账号写入安装清单后再提交。提交后启动失败或取消时，保留密钥、配置与安装记录，通过 `botseat --dir "<安装目录>" start` 重试启动，无需重做迁移。进度流以 `source_stopped` 报告停掉的源服务（含桥接时停掉的 PostgreSQL），成功和失败页面均保留手动恢复提示。
- 回归覆盖旧服务器、企业、已初始化服务、错误码与重放、归档损坏、目标冲突、旧账号登录和源端凭据隔离。
