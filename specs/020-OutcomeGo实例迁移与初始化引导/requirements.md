# 需求文档 - OutcomeGo 实例迁移与初始化引导

状态：IN_PROGRESS

## 1. 背景与范围

本 Spec 面向正在运行原 OutcomeGo（Docker Compose + Prisma 119 表）的用户，在初始化全新 BotSeat（Native 或 Docker 模式）时，支持直接选择本机已有 OutcomeGo 实例或输入 OutcomeGo 容器所在的 SSH 主机，将已有全部业务数据、凭据配置、模型服务商、附件资产与工作区文件无损迁移至 BotSeat，并在迁移完成后保留原所有者账号密码直接登录。

本 Spec **不做**以下事项：
- 不修改原 OutcomeGo 仓库的服务端代码，不要求原 OutcomeGo 新增 HTTP 导出接口；
- 不删除或改写源端 OutcomeGo 的数据库卷、配置文件或工作区数据（源端始终保留作为回滚备份）；
- 不迁移已按安全设计明确作废的瞬态数据（活跃 `Session`、验证码 `Verification`、WhatsApp/Signal/Slack 设备棘轮凭据、macOS iMessage 免审批白名单）。

---

## 2. 功能需求

### 需求 1（REQ-020-1）：旧库导出/导入数据完整性与格式对齐修复

**用户故事**：作为正在使用 OutcomeGo 的用户，我希望迁移到 BotSeat 后，所有机器人、对话记录、附件、资料库、目标（Outcome）、例行任务、插件配置、语音/转写/网页搜索设置、模型服务商与用户资料均能完整保留且正常运行，不会出现导入失败、附件 404 或设置失效。

**验收标准**：
1. **资产引用与落盘路径修复**：
   - `legacy_v1.rs` 的资产收集同时兼容 `assetId`（OutcomeGo 实际字段）与 `sha256`，扫描 `library_entries`、`outcome_outputs`、`channel_messages.metadata.attachments`、`outcomes.attachments`、`outcome_human_receipts.asset_refs` 与 `connector_file_transfer` 中的全部资产引用；
   - 导出端能够同时从 OutcomeGo 的 `<asset_root>/<assetId>.blob`（附带 `<assetId>.json`）、平铺 `<asset_root>/<sha256>` 以及两级分片 `<asset_root>/<sha前2位>/<sha256>` 读取原始文件；
   - 导入端 `PortableArchive::import_into` 将资产写入 BotSeat `AssetStore` 期望的 `<asset_root>/<sha前2位>/<sha256>` 路径，与 `crates/botseat-server/src/assets/store.rs` 完全一致，且支持导入后 `GET /api/v0/assets/:sha256` 直接命中；
   - `botseat migrate import` 写入目标实例真实的资产目录（Native 为 `<install_dir>/data/assets`，Docker 为 `botseat_assets` 卷），而非孤立的 `imported-assets`。
2. **AI 模型服务商与默认推理配置提取**：
   - 支持从 OutcomeGo `botseat_computer_home`（`/home/box/.pi/agent/auth.json`、`models.json`、`account-credentials.json` 等）提取内置与自定义服务商的 API Key、OAuth 凭据、账号池、自定义 `baseUrl`/协议/模型列表，加密写入 BotSeat `inference_providers` 表（`credentials_enc`）；
   - 当源端存在默认模型选择时，同步写入 `system_settings(namespace = 'inference')`。
3. **`system_settings` camelCase 对齐与旧密文解密重加密**：
   - `features`、`notification_preferences`、`user_time_zone`、`user_location`、`image_generation`、`tasks`、`web_search`、`web_fetch`、`computer_display`、`browser_network`、`computer_network_policy`、`automation_webhook_settings`、`library_preferences` 全部映射为 BotSeat 运行时真实读取的 `camelCase` 字段与 JSON 结构；
   - `web_tool_providers` 将 OutcomeGo 的明文 `WebToolProvider.secret` 加密为 BotSeat `StoredWebProviderEntry`（按 `"<tool>:<provider>"` 为键，含 `encryptedSecret` 与 `secretFingerprint`）；
   - `voice` 使用源端 `BOTSEAT_AUTH_SECRET` 解密 OutcomeGo 的 `SHA-256("openteam-voice-settings-v1:" + secret)` 密文（Volcengine / Deepgram / Gemini / compat STT / compat TTS），重新加密并组装为 BotSeat `StoredVoiceSettings` 结构；
   - `apns` 使用源端 `BOTSEAT_CONTROL_TOKEN` 解密 OutcomeGo 的 `enc:v1:...`（`SHA-256("botseat-apns-v1:" + token)` + AAD）并重新用 BotSeat DEK 加密存入 `system_settings(namespace = 'apns')`；
   - `transcription` 从 OutcomeGo `agent-data/transcription.json` 读取并解密（`SHA-256("openteam-transcription-v1:" + secret)`），重加密后写入 `system_settings(namespace = 'transcription')`。
4. **可空外键冲突处理与 `0002`～`0013` 表结构对齐**：
   - `ExternalChannelMapping.channelId` 为空时，自动关联对应 `bot_id` 的 `bot_dm` 频道（不存在则生成确定性 `bot_dm`）；
   - `OutcomeEvidence.criterionId` 为空时，尝试关联所属 `contract_revision_id` 的首个验收标准，无标准则跳过并记录迁移告警，不中断原子事务；
   - `AutomationWebhook.routineId` 为空时，跳过孤儿记录并记录迁移告警，不中断原子事务；
   - 修复 `TD-002-1`：跳过 `Routine.deletedAt IS NOT NULL` 的已软删例行任务，并将 `pausedAt IS NOT NULL` 映射为 `enabled = false`；
   - 自动回填 `bots.is_primary`（每位 owner 至少且至多一个活跃主机器人）、`library_entries.group_channel_id`（群聊资料映射）、`users.avatar_sha256`（由 `User.image` 资产引用转换）。

---

### 需求 2（REQ-020-2）：非数据库卷与工作区文件迁移

**用户故事**：作为 OutcomeGo 用户，我希望机器人之前在工作区生成的文件、机器人人设文件、头像、私有技能和外部插件包也能一并迁到 BotSeat。

**验收标准**：
1. 迁移支持将 OutcomeGo 源端的以下文件数据同步至 BotSeat 目标目录/卷：
   - `botseat_assets` → BotSeat 资产存储（按 `<sha前2位>/<sha256>` 落盘）；
   - `botseat_workspace` → BotSeat 工作区根目录（Native 写入 `<install_dir>/os-sandbox` 对应工作区，Docker 写入 `botseat_workspace` 卷）；
   - `botseat_agent_data` → BotSeat `agent-data` 目录（含机器人 `IDENTITY.md`、头像文件、私有技能文件、企业知识挂载及 `transcription.json`）；
   - 当目标沙箱为 `docker` 时，可选同步 `botseat_computer_home`（不含已转换的只读临时副产物）与 `botseat_voice_models`。
2. 迁移过程中若源端与目标端位于同一宿主机且共享 Docker 引擎，不破坏原有 OutcomeGo 卷。

---

### 需求 3（REQ-020-3）：本机 OutcomeGo（Docker）实例自动发现

**用户故事**：作为在同一台电脑或服务器上升级到 BotSeat 的用户，我希望初始化时能自动扫描并列出本机已安装的 OutcomeGo 实例，无需手动查找目录或数据库连接串。

**验收标准**：
1. 提供 `botseat migrate discover` 命令，自动发现本机 OutcomeGo 实例：
   - 扫描标准目录：`~/.botseat`、`~/.outcomego`、`$XDG_CONFIG_HOME/{botseat,outcomego}`、Windows `%LOCALAPPDATA%\{botSeat,BotSeat,OutcomeGo}` 及环境变量 `OUTCOMEGO_HOME` / `BOTSEAT_HOME`；
   - 扫描本机 Docker Compose 项目及包含 `botseat_postgres` 的卷（支持非默认项目名或自定义目录）；
   - 返回结构化 JSON 列表，每项包含：唯一 ID、来源类型（`local`）、目录路径、Compose 项目名、版本、运行状态（`running`/`stopped`）、可用数据卷清单、是否具备 `.env` 密钥及预估数据大小。
2. 当本机同时存在运行中的 OutcomeGo 容器（占用 8787 端口或同名卷）时，发现接口明确标识运行状态并在迁移阶段安全处理，而不是直接因端口占用或 `LegacyVolumeDetected` 报错卡死。

---

### 需求 4（REQ-020-4）：远端 SSH 主机在线发现与拉取迁移

**用户故事**：作为将 OutcomeGo 部署在远端 Linux 服务器或 NAS 上的用户，我希望在 BotSeat 初始化界面直接输入该容器所在主机的 SSH 信息，在线发现远端 OutcomeGo 实例并将全部数据直接拉取迁移到新的 BotSeat 实例。

**验收标准**：
1. 支持通过 SSH 连接远端宿主机并执行只读发现（`botseat migrate discover --ssh ...`）：
   - 输入项：SSH 主机地址（IP/域名）、端口（默认 `22`）、用户名、认证方式（`key` 私钥文件 / `agent` 默认 SSH 密钥与 ssh-agent / `password` SSH 密码）、可选远端安装目录；
   - 密码与私钥口令仅通过 stdin JSON 传递，禁止通过命令行参数暴露，日志中严格脱敏。
2. 通过 SSH 在线拉取迁移（免改动远端 OutcomeGo、免上传二进制、免公网开放 5432 端口）：
   - 通过 SSH 本地端口转发（`-L 127.0.0.1:<local_port>:127.0.0.1:<remote_port>`）将远端 OutcomeGo PostgreSQL 临时桥接到本机回环端口，由本机 `botseat-db` 直接执行 `REPEATABLE READ` 事务导出；
   - 通过 SSH 读取远端 `.env` 密钥（驻留内存）并流式拉取 `botseat_computer_home`（模型配置）、`botseat_assets`、`botseat_agent_data`、`botseat_workspace` 卷数据；
   - 源端默认在拉取前优雅停止 `server`/`worker`/`computer` 容器以保证一致性（保留 `postgres` 容器且绝不删除任何源端数据），同时支持通过选项保持不停机只读快照。

---

### 需求 5（REQ-020-5）：CLI 初始化迁移编排与原账号保留

**用户故事**：作为通过 CLI 或桌面端初始化 BotSeat 的用户，我希望一条引导命令即可完成“部署 BotSeat + 从所选 OutcomeGo 实例拉取迁移 + 保留原账号登录”。

**验收标准**：
1. `botseat bootstrap` 扩展支持从 OutcomeGo 实例迁移模式（stdin JSON 新增可选 `migration` 字段）：
   - 当指定 `migration`（`local` 实例或 `ssh` 远端实例）时，不再要求填写新建所有者密码，跳过 `owner-credentials setup` 阶段，直接保留迁移导入的原所有者账号与密码哈希；
   - 按统一 NDJSON 事件流输出迁移阶段（`detect` → `source_prepare` → `export_db` → `pull_files` → `engine`/`database` → `import_db` → `restore_files` → `start` → `health` → `verify`），支持取消回滚与脱敏日志；
   - 迁移结果返回完整摘要：迁移表数、记录数、资产数、提取的模型服务商数、迁移后的所有者用户名、以及需用户重新授权的外部通道提示（如 WhatsApp/Signal/Slack）。
2. 提供独立可复用的 `botseat migrate pull` 命令，便于离线脚本、纯命令行用户与自动化测试直接验证本机/SSH 拉取迁移闭环。

---

### 需求 6（REQ-020-6）：桌面端初始化向导集成（Tauri + React）

**用户故事**：作为桌面端用户，我希望在选定待初始化的个人服务后看到“迁移已有数据”，自动发现本机实例或输入远端 SSH 主机，一键完成迁移并直接用原账号密码登录。

**验收标准**：
1. **Tauri 宿主层 IPC**（`apps/desktop/src-tauri/src/local_deploy/`）：
   - 新增 `local_migrate_discover_local`、`local_migrate_discover_ssh`、`local_migrate_start` 命令；
   - 严格通过非 TTY stdin 向 `botseat` CLI 传递 SSH 凭据，实时解析 NDJSON 进度推送 `local-deploy:progress` 事件，并支持复用现有 `local_deploy_cancel` 中止迁移；
   - 严禁在日志或前端错误消息中泄露 SSH 密码、私钥或 `BOTSEAT_AUTH_SECRET`。
2. **桌面端初始化界面**（`SignInFlow.tsx` & `LocalDeployWizard.tsx` / 专用迁移步骤组件）：
   - 在选择本机部署或探测到支持迁移的未初始化个人服务后提供“全新创建 / 迁移已有数据”，欢迎页和普通登录页不显示迁移；
   - 支持两种来源切换：
     - **本机实例**：进入后自动扫描并展示已发现的 OutcomeGo 实例卡片（路径、版本、运行状态、体积），支持手动补充自定义目录与刷新；
     - **远端 SSH 主机**：提供主机、端口、用户名、认证方式（默认密钥/指定密钥文件/密码）、可选远端路径表单，点击“连接并扫描”后展示远端发现的 OutcomeGo 实例供勾选；
   - 新建本机服务时支持选择目标 BotSeat 运行模式（默认本地原生 `native` + `os-sandbox`，或高级展开选择 `docker` / 端口 / 安装目录）与“迁移时暂停源端写入”开关（默认开启）；
   - 迁移进行中展示分阶段进度条与实时日志；完成后展示迁移统计与注意事项（如 WhatsApp/Signal/Slack 需重新扫码/授权），点击“前往登录”自动填充目标服务地址与原用户名进入登录页。
3. **双语国际化（zh-CN / en）**：所有新增 UI 文案、错误提示与状态徽章均完整覆盖中英文。

### 需求 7（REQ-020-7）：统一初始化与远程目标

1. 桌面端先确定目标。新部署默认全新创建，迁移时保留原账号，无需新建管理员。已有服务只显示探测确认的目标地址，禁止调整其部署参数。来源可为桌面本机 Docker 或 SSH 主机，四种来源与目标组合均复用原发现、选项与结果页。
2. 只有未初始化且启用认证的个人服务可签发初始化码。管理员在目标机本地获取，远程全新创建或迁移必须验证一次性码。已初始化、企业、过期、重放、并发重复初始化均不得改写账号或文件。旧服务未声明能力时保留原引导。
3. 迁移前先授权目标，再暂停源端并导出。客户端通过 HTTPS（回环可用 HTTP）上传临时归档，SSH 凭据与源端认证密钥不发往目标。目标按自身密钥和存储路径恢复，返回摘要。失败不得回退为本地部署，成功后使用原账号登录同一目标。
4. 修改来源连接参数后必须重新扫描。迁移前复核所选实例的项目名和目录，找不到时停止。暂停失败必须报错，显示已停服务，明确告知用户需要手动恢复。关闭暂停时不得主动停止源端数据库。
5. 工作区和机器人数据须校验摘要。文件冲突不能覆盖已有内容，恢复失败须回滚数据库及此次创建的文件和目录。
6. 导入已提交但服务未启动时，保留含原账号的安装清单、配置与认证密钥，允许直接重试启动。成功和失败页面均须显示已停止的源服务及手动恢复提示。
7. 参见 [设计 §7](design.md#7-统一初始化与远程目标) 与 [任务阶段 5](tasks.md#阶段-5统一初始化与远程目标)。以中英文界面回归、一次性 PG17 初始化竞争与迁移登录、真实来源和目标验证验收。
