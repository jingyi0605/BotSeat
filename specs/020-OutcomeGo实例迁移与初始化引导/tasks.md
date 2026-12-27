# 任务文档 - OutcomeGo 实例迁移与初始化引导

状态：IN_PROGRESS

## 阶段 1：`botseat-db` 旧库导出/导入完整性与格式修复

- [x] 1.1 新增 OutcomeGo 旧密文解密器与模型服务商/转写配置提取器
  - 状态：DONE
  - 这一步到底做什么：实现 OutcomeGo `VoiceSettings`、`ApnsSettings`、`transcription.json` 的旧密文解密重加密，以及 `/home/box/.pi/agent/{auth.json,models.json,account-credentials.json}` 到 `inference_providers` 与 `system_settings(inference)` 的转换。
  - 做完你能看到什么：BotSeat 能够无损解密并转换 OutcomeGo 的语音、APNs、转写与全部 AI 模型服务商配置。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §3.1、§3.2、§3.4
  - 主要改哪里：
    - `crates/botseat-db/src/archive/legacy_crypto.rs`
    - `crates/botseat-db/src/archive/legacy_providers.rs`
    - `crates/botseat-db/src/archive/mod.rs`
  - 这一步先不做什么：暂不改 CLI 或前端。
  - 怎么算完成：
    1. 单元向量测试验证与 OutcomeGo Node `aes-256-gcm` 实现字节级兼容；
    2. `auth.json` + `models.json` + `account-credentials.json` + `transcription.json` 解析与加密落库均有单测通过。
  - 怎么验证：
    - `cargo test -p botseat-db legacy_crypto`
    - `cargo test -p botseat-db legacy_providers`
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §3.1、§3.2、§3.4

- [x] 1.2 修复 `legacy_v1.rs` 与 `archive/mod.rs` 的资产路径、`system_settings` camelCase、可空外键、`TD-002-1` 与 `0002`～`0013` 回填
  - 状态：DONE
  - 这一步到底做什么：修复 `AssetRef.assetId` 采集与全表附件扫描、`<assetId>.blob` 读取、`<sha[0..2]>/<sha256>` 落盘、17 张 settings 表 camelCase 对齐与密钥重加密、3 处可空外键处理、例行任务软删/暂停修复，以及 `bots.is_primary` / `library_entries.group_channel_id` / `users.avatar_sha256` 回填。
  - 做完你能看到什么：真实 OutcomeGo PG17 数据库与 `.blob` 资产可无报错完整导入 BotSeat PG17，且 BotSeat 各仓储与 `AssetStore` 直接可读。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §3.3、§4.1
  - 主要改哪里：
    - `crates/botseat-db/src/archive/legacy_v1.rs`
    - `crates/botseat-db/src/archive/mod.rs`
    - `crates/botseat-db/tests/`（补充真实 OutcomeGo 形态 PG17 端到端集成测试）
  - 这一步先不做什么：不修改数据库迁移 SQL。
  - 怎么算完成：
    1. `AssetStore::blob_path` 与 `import_into` 落盘路径完全一致；
    2. `bash scripts/test-db.sh -p botseat-db` 全绿，覆盖真实 OutcomeGo 加密向量、可空外键、`TD-002-1` 与 `0002`～`0013` 回填。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 1、需求 2
  - 对应设计：`design.md` §3.1、§3.2、§3.3、§4.1

---

## 阶段 2：`botseat-cli` 本机/SSH 发现、在线拉取与初始化迁移编排

- [x] 2.1 实现统一 OutcomeGo 来源抽象（本机 Docker 自动发现 + 远端 SSH 发现/隧道/流式拉取）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-cli` 中新增 `migrate_source` 模块，实现本机 OutcomeGo 实例发现、OpenSSH（密钥/agent/AskPass 密码）远端发现、远端/本机 PG17 临时回环桥接与 Docker 卷流式拉取。
  - 做完你能看到什么：`botseat migrate discover` 可列出本机或远端 SSH 主机上的 OutcomeGo 实例；内部拉取器可安全桥接 PG17 并拉取模型配置与卷文件。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4
    - `design.md` §2.1、§2.3、§3.5、§5
  - 主要改哪里：
    - `crates/botseat-cli/src/migrate_source/`（`mod.rs`、`local.rs`、`ssh.rs`、`pull.rs`）
    - `crates/botseat-cli/src/args.rs`
    - `crates/botseat-cli/src/main.rs`（支持 `--internal-ssh-askpass`）
    - `crates/botseat-cli/src/commands/migrate.rs`
  - 这一步先不做什么：暂不改桌面端前端。
  - 怎么算完成：
    1. `botseat migrate discover` 本机与 `--ssh-stdin` 模式可用并输出结构化 JSON；
    2. `botseat migrate pull` 可从本机或 SSH 源完成全量导出、导入与工作区/资产/agent-data 恢复；
    3. 所有凭据严格走 stdin 并注册至 `SensitiveRedactor`。
  - 怎么验证：
    - `cargo test -p botseat-cli`
    - `bash scripts/test-db.sh -p botseat-cli --test migrate_pg17`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4
  - 对应设计：`design.md` §2.1、§2.3、§3.5、§5

- [x] 2.2 扩展 `botseat bootstrap` 迁移模式（跳过新建账号、原账号保留、NDJSON 进度流）
  - 状态：DONE
  - 这一步到底做什么：扩展 `BootstrapStdinPayload` 支持可选 `migration` 配置，接入 `migrate_source` 拉取与原子导入流程，原生/Docker 两种目标模式均将资产写入真实 `BOTSEAT_ASSET_DIR` 并恢复工作区，保留原所有者账号。
  - 做完你能看到什么：一条 `botseat bootstrap --json-progress` 命令即可完成从 OutcomeGo 实例到全新 BotSeat 的完整初始化与迁移。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §3.5、§4.2
  - 主要改哪里：
    - `crates/botseat-cli/src/commands/bootstrap.rs`
    - `crates/botseat-cli/src/commands/migrate.rs`
  - 这一步先不做什么：不破坏无 `migration` 字段的既有 `bootstrap` 行为与测试。
  - 怎么算完成：
    1. 原有 `bootstrap` 全部测试继续通过；
    2. 新增迁移模式测试验证跳过 `owner-credentials setup`、发射完整 NDJSON 阶段、脱敏凭据并返回迁移摘要。
  - 怎么验证：
    - `cargo test -p botseat-cli`
  - 对应需求：`requirements.md` 需求 5
  - 对应设计：`design.md` §3.5、§4.2

---

## 阶段 3：Tauri 宿主层与桌面端初始化迁移向导

- [x] 3.1 Tauri 宿主层新增 OutcomeGo 发现与迁移 IPC 命令
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop/src-tauri/src/local_deploy/mod.rs` 与 `lib.rs` 中新增 `local_migrate_discover_local`、`local_migrate_discover_ssh`、`local_migrate_start` 命令，复用进度事件通道、取消机制与密钥脱敏器。
  - 做完你能看到什么：桌面端前端可通过类型安全 IPC 发现本机/远端 OutcomeGo 实例并一键触发迁移。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §3.6、§5.2
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/local_deploy/mod.rs`
    - `apps/desktop/src-tauri/src/lib.rs`
  - 这一步先不做什么：不破坏现有 `local_deploy_*` 命令。
  - 怎么算完成：
    1. 新增 IPC 命令编译并通过 Rust 单元测试（含 SSH 凭据脱敏与 stdin 序列化测试）。
  - 怎么验证：
    - `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §3.6、§5.2

- [x] 3.2 桌面端初始化界面接入“从已有 OutcomeGo 实例迁移”向导与中英文 i18n
  - 状态：DONE
  - 这一步到底做什么：在 `host-bridge.ts` 封装迁移 IPC，在 `SignInFlow.tsx` 初始化步骤与新建 `OutcomeGoMigrateWizard.tsx` 中提供本机实例自动发现卡片、远端 SSH 主机表单（支持默认密钥/密钥文件/密码）、目标模式配置、迁移进度条与结果报告，并补齐中英文文案。
  - 做完你能看到什么：首次启动桌面端时可直接选择“从已有 OutcomeGo 实例迁移”，支持本机自动发现与 SSH 在线拉取，完成后点击“前往登录”用原账号密码直接登录。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.1、§3.6、§4.2
  - 主要改哪里：
    - `apps/desktop/src/lib/host-bridge.ts`
    - `apps/desktop/src/i18n/messages.ts`（及对应语言文件）
    - `apps/desktop/src/features/settings/OutcomeGoMigrateWizard.tsx`
    - `apps/desktop/src/app/SignInFlow.tsx`
    - `apps/desktop/src/features/settings/__tests__/OutcomeGoMigrateWizard.test.tsx`
  - 这一步先不做什么：不修改其他无关页面。
  - 怎么算完成：
    1. 前端 TypeScript 检查、构建与 Vitest 单测全部通过；
    2. 中英文文案完整无缺失键。
  - 怎么验证：
    - `cd apps/desktop && pnpm typecheck && pnpm test`（或对应 npm/vitest 脚本）
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.1、§3.6

---

## 阶段 4：全量验证、实机验收与独立 Agent 复核闭环

- [x] 4.1 全量工程门禁、PG17 集成与端到端业务链路验收
  - 状态：DONE
  - 这一步到底做什么：执行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、`bash scripts/test-db.sh` 迁移集成测试、真实模拟 OutcomeGo 实例/归档端到端验收以及桌面端构建与单测。
  - 做完你能看到什么：所有自动化检查与真实端到端迁移链路 100% 通过。
  - 先依赖什么：1.2、2.2、3.2
  - 开始前先看：
    - `requirements.md` 全部需求
    - `design.md` §6
  - 主要改哪里：按验证结果修复发现的问题。
  - 这一步先不做什么：不扩大需求范围。
  - 怎么算完成：
    1. 全部 Rust/PG17/Tauri/Frontend 门禁与测试通过；
    2. 真实端到端测试验证：旧密码可登录并升级、附件可按两级路径读取、模型服务商与语音/APNs/转写密钥可正常解密、例行任务与主机器人状态正确。
  - 怎么验证：
    - `cargo fmt --check`
    - `cargo clippy --workspace --all-targets -- -D warnings`
    - `cargo deny check`
    - `bash scripts/test-db.sh -p botseat-db`
    - `bash scripts/test-db.sh -p botseat-cli --test migrate_pg17`
    - 桌面端测试命令
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §6

- [x] 4.2 独立 Agent 复核闭环与 Spec 状态收尾
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 对 Spec 020 全部变更进行代码与需求逐项审查（最多 2 轮复核与整改），确认无遗漏后更新 Spec 与任务文档状态。
  - 做完你能看到什么：独立复核通过，全部任务状态为 `DONE`。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
  - 主要改哪里：按复核意见整改并更新 `tasks.md` / `README.md` / `design.md`。
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 独立复核无阻塞项；
    2. 全部任务勾选 `[x]` 且标记 `状态：DONE`。
  - 怎么验证：
    - 独立 Agent 复核报告与复测日志。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

## 阶段 5：统一初始化与远程目标

对应 [需求 6、7](requirements.md) 和 [设计 §7](design.md#7-统一初始化与远程目标)。

- [x] 5.1 服务端一次性授权、空库互斥与归档恢复
  - 状态：DONE
  - 验证：一次性 PG17 上验证授权、重放、并发、文件恢复、旧账号登录和拒绝覆盖。
- [x] 5.2 CLI 与桌面宿主传输
  - 状态：DONE
  - 验证：两类来源共用导出，验证目标预检、票据、进度与本机安装隔离。
- [x] 5.3 双语桌面初始化向导
  - 状态：DONE
  - 验证：欢迎页、部署、远程创建、迁移登录、旧服务和企业回归。
- [ ] 5.4 真实业务验收与独立复核
  - 状态：IN_PROGRESS
  - 验证：临时 PG17 与桌面业务链路、四种组合、工程检查及最多两轮独立复核。
  - 首轮复核整改：扫描结果失效与来源复核、暂停失败处理、本机与远程事务内恢复、目录回滚、同一目标并发初始化、附属文件摘要校验。
  - 实测：`BOTSEAT_TEST_SETUP_CLI="$PWD/target/debug/botseat" bash scripts/test-db.sh -p botseat-server --test auth_integration -- --include-ignored`。使用一次性 Docker PG17 源与目标，在默认本机来源及设置 `BOTSEAT_TEST_SOURCE_SSH_PORT`、`BOTSEAT_TEST_SOURCE_SSH_KEY` 的隔离回环 SSH 来源上分别执行 `migrate pull` 与 `migrate push`，验证冲突回滚、重试、工作区内容及远程原密码登录。桌面交互与宿主命令另行测试。
  - 第二轮复核整改：修复 Docker 卷解包和提交失败后的清理、导入已提交后启动失败的配置保留、源端 PostgreSQL 停止提示。两轮复核均已执行，第二轮提出的整改项已复测，尚未获得独立验收通过结论。
  - 复测：`cargo test -p botseat-cli --lib docker_publication -- --ignored` 在临时卷中验证部分解包失败、提交前回滚、重试和已有文件保护。上述 PG17 测试另以不可执行的临时守护进程文件模拟启动失败，验证本机与 SSH 来源均保留安装清单、原用户名、配置、工作区及可重试启动路径。
  - 桌面端 6 组 95 项测试、Tauri 本机部署 11 项测试、TypeScript 类型检查、Rust 格式、Clippy、依赖检查与相关 CLI、PG17 回归通过。未在打包桌面应用内完成真实跨机点选验收，保留本项待验收。
