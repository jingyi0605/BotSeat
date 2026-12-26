# 补充文档：全量功能对账总表（Feature Parity Matrix）

> 状态：Ready for Review（全量 102 项 `FP-001` ～ `FP-102` 已裁决锁定）  
> 维护规则：本表汇总现有 BotSeat 全量已上线能力，按唯一编号 `FP-001` ～ `FP-102` 逐条登记并 100% 映射到 `Spec 002` ～ `Spec 014`。  
> **零遗漏铁律**：任何现有能力要么挂靠到明确子 Spec 需求并绑定黑盒测试，要么经决策者明确标为 `DEFER`（延后/裁剪并注明原因），**绝不允许无声消失**。

---

## 处置策略说明

- **`KEEP`**：完整保留并按 Rust 轻量化架构原生实现，须通过对应黑盒对拍测试（共 88 项；含 2026-12-22 升级由平台级生态杠杆承接的 `FP-075`、2026-12-25 拆出独立原生承接的个人 WhatsApp `FP-101` 与可扩展外部插件平台 `FP-102`）。
- **`SIMPLIFY`**：保留完整外部业务能力，但在底层架构上做轻量化收敛（默认双容器 `worker` + `computer`、单静态 Rust 二进制、PG17 83 表单一字典等，共 11 项）。
- **`DEFER`**：已确认首期延后或交由外部 MCP / 二期独立扩展承接（共 3 项：`FP-076`、`FP-093`、`FP-094`）。

---

## 0. 已拍板裁决汇总（全部 12 项核心裁决已锁定）

| 编号 | 能力名称 | 所属子 Spec | 最终处置 | 决策备注 |
| --- | --- | --- | --- | --- |
| `FP-059` | 容器自装软件跨重建自动重放（`apt`/`pip`/`npm -g`） | `Spec 007` | **`SIMPLIFY`**（保留） | 保留清单记录与重建自动重放，精简实现复杂度 |
| `FP-075` | 海外/长尾 SaaS 生态接入（Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x 零代码连接器与智能 `LazyToolCatalog`，不手写单个海外长尾原生插件；不含个人 WhatsApp 扫码配对与新消息唤醒，已拆至 `FP-101`） | `Spec 010` | **`KEEP`**（平台杠杆承接） | 2026-12-22 升级由 `Spec 010` 需求 9 平台级生态杠杆统一承接，零新增表；2026-12-25 明确个人 WhatsApp 移回原生常驻连接器（`FP-101` / `Spec 010.5`） |
| `FP-076` | X 公开搜索插件（`x-search`） | `Spec 010` | **`DEFER`**（延后） | 归入二期或外部插件仓 |
| `FP-086` | `ScreenBot` 全局快捷键截屏问答与听写浮窗 | `Spec 012` | **`KEEP`**（保留） | 纳入 Tauri v2 桌面端首期能力 |
| `FP-087` | 悬浮 `BotDock` 常驻小窗与全局文件拖拽 | `Spec 012` | **`KEEP`**（保留） | 纳入 Tauri v2 桌面端首期能力，适配 macOS 26 原生液态玻璃 |
| `FP-093` | macOS iMessage 白名单收发桥接（`imessage-bridge`） | `Spec 013` | **`DEFER`**（延后） | 首期延后，作为可选插件/二期能力 |
| `FP-094` | macOS 通讯录读取桥接（`contacts`） | `Spec 013` | **`DEFER`**（延后） | 随 `FP-093` 一并首期延后 |
| `FP-095` | 宿主机 Chrome Cookie 本地提取桥接（`chrome-cookies`） | `Spec 013` | **`KEEP`**（保留） | 纳入本机桥接首期能力 |
| `FP-096` | 全新跨平台移动端客户端（iOS + Android） | **`Spec 014`** | **`KEEP`**（选型 M1，排期阶段 6） | 采用 **Flutter + Rust Core（`flutter_rust_bridge` / `UniFFI`）**；延续 Android 原包名/签名/公钥；iOS 保留通知服务扩展，Siri 延后 |
| `FP-097` | 原 OutcomeGo Hub 向前兼容层（双前缀 env/头、Ed25519 验签、Shadow Session、交接登记与新旧混合联调） | **`Spec 011`** | **`KEEP`**（锁定） | 详见 [hub-compatibility-and-evolution.md](hub-compatibility-and-evolution.md) |
| `FP-098` | 宿主机 Shell 执行与文件互传（`ListMachines`/`CopyToBox`/`CopyFromBox`、`host/jobs`、`256 MiB` 上限） | **`Spec 013`** | **`KEEP`**（复核补齐） | 补齐现有已上线宿主机桥接工具链与授权门禁 |
| `FP-099` | `T3 Code` 插件个人模式集成 | **`Spec 010`** | **`KEEP`**（用户拍板保留） | 纳入 `Spec 010` 个人模式内置连接器清单 |
| `FP-100` | 桌面端 Tailscale 管理 IPC、链接图标抓取（`link-favicons`）与“用其他应用打开”（`open-asset`） | **`Spec 012`** | **`KEEP`**（复核补齐） | 补齐现有桌面端完整本地辅助能力 |
| `FP-101` | 个人 WhatsApp 账号原生连接器与可复用常驻连接器运行时（`botseat-worker` 保持轻量 `alpine:3.21` 零预置体积、零 `botseat-computer` 云电脑依赖，按连接监督长生命周期 stdio 进程/崩溃自动重启/私有状态目录 `/data/plugin-state`、安装插件时按需下载双层 SHA-256 校验 `openclaw/wacli v0.26.0` 与最小 Debian `libc6` 加载器、长轮询事件游标去重与例程唤醒、桌面端扫码配对、18 工具 + `read_result`、按联系人/聊天群组/全账号唤醒、企业离职交接严格隔离） | **`Spec 010.5`** | **`KEEP`**（原生恢复） | Pipedream/Composio 不支持个人 WhatsApp 扫码与新消息唤醒，2026-12-25 从 `FP-075` 独立拆出由 `Spec 010.5` 原生实现 |
| `FP-102` | 可扩展外部插件平台与标准 MCP 运行时闭环（Streamable HTTP `Mcp-Session-Id`/legacy SSE 降级/`tools/list` 分页、普通与打包 `stdio` MCP 全链路执行、`package_archive` 持久化与内容寻址 `PluginPackageCache`、`${PLUGIN_ROOT}` 与 `skill.path` 同步、`.cursor-plugin`/`agent-plugin` 多格式导入与升级差异比对、`GET /api/plugins/schema`、通用 `ManagedRuntimeCache`、去硬编码 `notifications.deliverTool` 与 `messaging`、桌面端 `PluginStudio` 可运行模板及 GitHub `botseat-plugin` 社区市场发现） | **`Spec 010.6`** | **`KEEP`**（平台增强） | 2026-12-25 由 `Spec 010.6` 完整交付并通过 2 轮独立复核与 PG17 全链路验收 |

---

## 1. 第一波：底座与运维（`Spec 002` ～ `Spec 003`）

### `Spec 002`：核心领域模型、PG17 精简库与数据迁移

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-001` | Rust Cargo Workspace 单向分层骨架与 `cargo-deny` 质量/依赖门禁 | 基础架构 | `KEEP` | `cargo clippy` + `cargo deny check` + 循环依赖检查 | `DONE` |
| `FP-002` | 纯领域类型、统一错误结构（`{code, message, retryable, details}`）与零 IO 状态机集合 | 基础架构 | `KEEP` | `botseat-core` 单测 + `proptest` 属性测试（≥90% 覆盖） | `DONE` |
| `FP-003` | PostgreSQL 17 规范化原生 Schema（原 119 个模型无损映射至 `Spec 002` 定义的 **83 张独立物理表**）与 `sqlx` 内置自动迁移 | 基础数据 | `SIMPLIFY` | 临时 PG17 容器空库建表（精确 83 表计数）+ 重复迁移幂等测试 | `DONE` |
| `FP-004` | 原生 PG `FOR UPDATE SKIP LOCKED` 持久作业队列（替代原 Node `pg-boss`）与 `LISTEN/NOTIFY` 唤醒 | 基础数据 | `SIMPLIFY` | 多并发 Worker 抢占无重复执行集成测试 | `DONE` |
| `FP-005` | 请求幂等记录（`idempotency_keys`）与高副作用工具调用防重放记录（`run_side_effects`） | 基础数据 | `KEEP` | 重复提交与超时重试幂等黑盒测试 | `DONE` |
| `FP-006` | `Portable Archive`（JSONL + SHA-256 资产清单）旧版全量无损导出/导入与备份还原 | 迁移与运维 | `KEEP` | 旧版测试库导出 → 新 Rust 实例导入逐表与 SHA-256 校验 | `DONE` |

### `Spec 003`：单静态二进制 CLI 与双容器编排

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-007` | 跨平台单静态二进制 `botseat`（支持 `--dir`、中英文双语 `--help`、标准退出码 `0`/`2`） | 基础 CLI | `SIMPLIFY` | Linux/macOS/Windows 构建产物 + 冷启动 `<20ms` 校验 | `DONE` |
| `FP-008` | `install` / `setup` / `bootstrap`（仅 stdin 读凭据 JSON + `--json-progress` 流式输出） | 基础 CLI | `KEEP` | CLI E2E（验证凭据绝不出现在进程参数与日志） | `DONE` |
| `FP-009` | `status` / `health`（纯只读 `--json`）与 `doctor`（容器/DB/队列/Computer/短推理深度探测） | 基础 CLI | `KEEP` | CLI E2E 退出码与模拟故障诊断报告验证 | `DONE` |
| `FP-010` | `update` 持久化升级作业（断线附着进度、SHA-256 与签名校验、健康失败回滚、`--when-idle`）、更新通道选择与多架构摘要锁定发布链路（`Spec 003.1`：GHCR 多架构 `worker`/`computer`/`voice-local`、摘要锁定 `compose.yaml`、匿名拉取校验、`install.sh`/`install.ps1`、统一 `SHA256SUMS` + Cosign 签名） | 基础 + 演进 | `KEEP` | 模拟升级断线重连、坏包拒装与启动失败自动回滚 E2E；`Spec 003.1` 摘要锁定渲染、安装脚本、GitHub Actions 跨平台干跑与 macOS/Linux/Windows 三端实机安装验收通过（正式 Tag 推 GHCR 与 Cosign OIDC 签名待用户批准后执行） | `DONE` |
| `FP-011` | `start` / `stop` / `restart` / `logs` / `containers` / `uninstall`（默认保数据，`--purge` 全清） | 基础 CLI | `KEEP` | 容器栈启停与卸载清理回归测试 | `DONE` |
| `FP-012` | `provider`（`list`/`login`/`logout`/`add`/`remove`，禁删激活项）、`model`（含只读 `usage`）与 `account update` | 基础 CLI | `KEEP` | CLI E2E + 改密全端会话吊销联动验证 | `DONE` |
| `FP-013` | `engine`（外部 Docker 与托管 Lima/WSL2 引擎状态/启停/升级回滚、断点续传+SHA256+Sigstore 资产下载器与无宿主机 Docker/`limactl` 自安装，详见 `Spec 003.1`）与 `resources`（内存/CPU/并发配额） | 演进能力 | `KEEP` | `engine status --json`、`resources set` 边界测试；`Spec 003.1` 断点续传/验签单测、干净 macOS（无 Docker/`limactl`）与干净 Windows 11（无 Docker Desktop，WSL2 `botseat-engine` 自安装）及 Linux 三端实机端到端验收全部通过 | `DONE` |
| `FP-014` | `proxy`（stdin JSON 配置与连通性测试）、`autostart`（开机自启）、`notifications`（APNs `.p8` 加密导入） | 基础 + 演进 | `KEEP` | 代理测试与 APNs 签名本地校验黑盒测试 | `DONE` |
| `FP-015` | 远程访问多模式：`tailscale`（私有 HTTPS 映射、绝不开 Funnel、失败回滚）与公网反向代理/自动 HTTPS 支持 | 基础运维 | `KEEP` | `tailscale status/enable/disable` 模拟与回滚测试 | `DONE` |
| `FP-016` | 升级前自动备份、磁盘空间维护、旧镜像清理（`disk-maintenance`）与摘要保真镜像源覆写（`Spec 003.1` 保留 `@sha256:` 不可变摘要） | 基础运维 | `KEEP` | 升级备份留存、退役镜像清理与摘要保真覆写单测验证 | `DONE` |

---

## 2. 第二波：核心服务与对话协同（`Spec 004` ～ `Spec 006`）

### `Spec 004`：`worker` 合并主进程、鉴权、事件流与活动面板

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-017` | 单一 `worker` 容器架构（合并 Server + Worker + Migrate + 个人模式内嵌 PG17 / 企业模式零启动 PG17 + PID 1 优雅停机） | 核心架构 | `SIMPLIFY` | 个人/企业双模式启停、`SIGTERM` 零脏停与镜像/内存压测 | `DONE` |
| `FP-018` | 所有者认证（`required`/`disabled`、Cookie/Bearer 会话、Argon2、登录/登出、改密全端吊销）与内部控制面密钥鉴权 | 基础安全 | `KEEP` | 认证全链路 E2E（覆盖原 `test:auth:e2e`） | `DONE` |
| `FP-019` | `/api/v0/health` 与 `/api/v0/system/version`、客户端引导 `/api/v0/client-bootstrap` & `/client-runtime` | 基础服务 | `KEEP` | 容器健康混沌测试（覆盖原 `test:health:chaos`） | `DONE` |
| `FP-020` | 强有序增量事件流：SSE `/api/v0/events` + 长轮询 `/api/v0/events/poll`（单批 64 条）与 `snapshot.required` 断层恢复 | 基础通信 | `KEEP` | 并发写入、断网重连与过期/超前游标恢复黑盒测试 | `DONE` |
| `FP-021` | SHA-256 内容寻址附件资产存储（上传、去重、下载、保留清理）与全局搜索 `/api/v0/search` | 基础服务 | `KEEP` | 附件校验去重与全文检索黑盒测试 | `DONE` |
| `FP-022` | 移动推送（APNs/FCM 设备令牌登记）、通知偏好设置与在线活跃感知防重推（`notification-presence`） | 基础通知 | `KEEP` | 桌面在线抑制推送与离线触发投递集成测试 | `DONE` |
| `FP-023` | Bot 活动状态面板（`/api/v0/activity`、`/activity/panel`、`/needs-me`、`/plugin-work`）与摘要 | 演进能力 | `KEEP` | 多 Bot 并发运行下活动聚合与增量筛选黑盒测试 | `DONE` |
| `FP-024` | 对话发送后即时终止（`/channels/:id/branches/:bid/stop`、运行中断与状态收敛） | 演进能力 | `KEEP` | 流式回复与工具执行中途停止并校验 `channel.round.stopped` | `DONE` |
| `FP-025` | 系统基础设置聚合（用户时区 `user-time-zone`、位置共享 `user-location`、特性开关 `feature-settings`、侧边栏排序） | 基础服务 | `KEEP` | 设置读写与跨端同步黑盒测试 | `DONE` |

### `Spec 005`：Bot 身份记忆、群聊接力、统筹群与日程

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-026` | Bot 生命周期管理（创建/编辑/归档/删除、头像与配色、角色指令、模板分享与安装卡 `bot-template/recipe`、单所有者独占） | 基础核心 | `KEEP` | Bot CRUD、独占守卫与模板实例化黑盒测试 | `DONE` |
| `FP-027` | Bot 身份认知与分层独立记忆（`agent`/`user` 作用域、`profile`/`log`/`note` 层级、`personal_private`/`business_approved` 可见性、修订、周期整理租约） | 基础 + 演进 | `KEEP` | 记忆增删改查、可见性隔离与并发整理互斥测试 | `DONE` |
| `FP-028` | 长对话上下文自动压缩与归档（`compaction`：Token 估算、压缩历史与离线归档） | 基础核心 | `KEEP` | 超长会话触发自动压缩且历史可回溯黑盒测试 | `DONE` |
| `FP-029` | 共享技能库与 Bot 私有技能（`SavedSkill` 跨 Bot 共享、重复去重与插件技能目录） | 基础核心 | `KEEP` | 技能创建、跨 Bot 可见与插件技能注入测试 | `DONE` |
| `FP-030` | 私聊文本直出优化与基础聊天能力（分页历史、已读回执、未读计数、回复引用预览 `reply-preview`、静默回复 `silent-reply`） | 基础 + 演进 | `KEEP` | 私聊往返、未读状态与回复引用黑盒测试 | `DONE` |
| `FP-031` | 对话富交互基础卡片：提问卡片生命周期（`question-lifecycle` / `widget-response` / `widget-dismiss`）、用户表单卡片（`user-forms` + `prefill`）、敏感凭据安全输入卡（`process-secrets`） | 基础交互 | `KEEP` | 各类卡片状态流转、表单回执与密钥不进明文断言测试 | `DONE` |
| `FP-032` | 富媒体与地图地点卡片（`rich-response-components` / `place-references`：评分媒体、OpenStreetMap/高德/Google 地图引用） | 基础交互 | `KEEP` | 结构化卡片解析、渲染契约与异常降级测试 | `DONE` |
| `FP-033` | 多 Bot 群聊接力引擎（`ChannelRound` / `ChannelDelivery`、`@提及` 路由、`bot_run_leases` 防并发写乱）与 Bot 间点对点协作（`agent_dm` / A2A Exchange） | 基础核心 | `KEEP` | 多 Bot 接力顺序、同 Bot 并发锁与 A2A 交换记录测试 | `DONE` |
| `FP-034` | 统筹群模式（`coordinated` 群目标 `GroupGoal` 阶段推进）与群任务看板（`GroupTask` 父子任务树与状态流转） | 演进能力 | `KEEP` | 统筹阶段推进与群任务 CRUD/事件同步黑盒测试 | `DONE` |
| `FP-035` | 子代理派发、并发追踪与崩溃恢复（`subagent-dispatch`、`Subagent` 生命周期与状态事件） | 基础核心 | `KEEP` | 子代理并发运行、手动停止与重启恢复测试 | `DONE` |
| `FP-036` | 例行任务引擎（`cron` 感知用户时区、`interval`、`event` 触发、修订记录、执行历史、`pause`/`resume`/`test`）与 Automation Webhooks | 基础核心 | `KEEP` | Cron/Interval/Webhook 触发与暂停试跑集成测试 | `DONE` |
| `FP-037` | 日程视图（`/api/v0/schedule`）、iCalendar 订阅流（`/calendar/feed/*`）与 CalDAV 日历双向同步（`/.well-known/caldav`、`/caldav/*`、同步账号管理） | 演进能力 | `KEEP` | iCal 生成、CalDAV PROPFIND/PUT 双向读写集成测试 | `DONE` |

### `Spec 006`：Outcome 交付验收闭环、决策收件箱与资料空间

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-038` | Outcome 统一模型（`standard`/`tracked`/`scheduled_once`/`todo`/`explore_idea`/`note`）、意图接单（`/outcomes/intake`）与类型转换（`/convert`） | 演进核心 | `KEEP` | 全类型创建、接单与类型转换状态机黑盒测试 | `DONE` |
| `FP-039` | Agent 驱动规划线程（`planner`/`reviewer`）、合同修订与版本冻结（`revisions/:n/approve`）及独立排期/截止日（`/due`、`/schedule` 不破合同） | 演进核心 | `KEEP` | 合同多版本演进、冻结保护与排期修改黑盒测试 | `DONE` |
| `FP-040` | 决策卡片与收件箱闭环（`/outcome-inbox`、`/outcomes/:id/inbox`、`decisions/:id/{resolve,withdraw}`、工作项挂起与自动唤醒） | 演进核心 | `KEEP` | 决策触发→挂起→裁决唤醒→重复裁决拒斥全链路测试 | `DONE` |
| `FP-041` | 现实人工任务与知识资料闭环（`OutcomeHumanActionCard`、`/work-items/:wid/{start,pause,receipts}`、知识库检索 `/knowledge/{search,read}`） | 演进核心 | `KEEP` | 人工动作卡启停、回执提交与知识引用黑盒测试 | `DONE` |
| `FP-042` | 5 级可信度交付依据（`deterministic_check` > `human_confirmed` > `external_record` > `agent_report` > `ai_prereview`）、预审采纳（`adopt-prereview`）、最终验收（`acceptance`）、打回返工（`rework`）与自动验收规则（`auto-accept-rules`） | 演进核心 | `KEEP` | 分级证据评审、所有者越权拒绝、返工与自动验收测试 | `DONE` |
| `FP-043` | Outcome 运行时恢复、对账与指标（`/recovery`、`/reconcile`、`/metrics`、`/attention`、`/brief`、`/results-summary`、工作线程转录 `/transcript`） | 演进核心 | `KEEP` | 异常中断后对账恢复与指标查询黑盒测试 | `DONE` |
| `FP-044` | 任务全景视图、Outcome 任务看板与自动登记（`TodoItem` / `ActivityDigest` / 群聊内嵌 Outcome 进度卡） | 演进核心 | `KEEP` | 任务全景聚合与状态联动黑盒测试 | `DONE` |
| `FP-045` | 资料空间与全量资料聚合（`/api/v0/library/{entries,files,preferences}`、频道资料视图、与 Outcome 附件/交付物/回执联动、回收站软删） | 演进核心 | `KEEP` | 跨源资料聚合、检索、关联与软删恢复黑盒测试 | `DONE` |

---

## 3. 第三波：虚拟电脑与多模态执行（`Spec 007` ～ `Spec 009`）

### `Spec 007`：虚拟电脑、`botseat-box-init`、控屏与多云电脑

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-046` | 单一 `computer` 容器自举：Rust PID 1 `botseat-box-init`（卷权限初始化、私有 `cgroup v2` 75% 宿主机内存封顶与子组隔离、禁用 swap、降权），彻底消除 `computer-memory-init` 与 4 个 `*-init` 容器 | 核心架构 | `SIMPLIFY` | Linux 容器内存上限/swap=0 验证与重启不死循环测试 | `DONE` |
| `FP-047` | Computer 控制面 8790 全端点（`/health/*`、`/v1/runtime/{lifecycle,drain,wipe-user-state}`、`/v1/system/telemetry`、`/v1/task-capabilities`、`/v1/workspaces/*`、`/v1/directories`） | 基础核心 | `KEEP` | 8790 控制面契约与优雅排空/清理黑盒测试 | `DONE` |
| `FP-048` | 原生 Rust Agent 工具循环（动态工具目录、参数修复、输出预算截断、不可信结果隔离包装、中断进度续接、结束轮次保持） | 基础核心 | `SIMPLIFY` | 多轮工具调用、输出限流与中断续接黑盒测试 | `DONE` |
| `FP-049` | 后台长运行 Shell（PTY）、`AwaitShell`（Tier 3 `sandbox` 命名空间，支持超时/多行正则/非阻塞查询/休眠）与精确一次静默完成唤醒（`background-shells` + `quiet-revival`，推送与远程/专属电脑 `BackgroundShellMonitor` 轮询双通道 + PG17 永久幂等 + 停止/分支停止/重启持久化回执防重，见 `Spec 007.1`）及文件读写/Office 表格处理（`calamine`/`rust_xlsxwriter`） | 基础核心 | `SIMPLIFY` | `AwaitShell` 端到端、未等待精确一次唤醒、停止/分支停止/重启零重复与前缀缓存稳定 PG17 + 双真实进程黑盒测试及 Excel 读写黑盒测试（真实外网大模型人工对话与真实第三方 BYO 云账号待实测） | `DONE` |
| `FP-050` | 原生 WebSocket CDP 浏览器自动化（替代重型 Node 驱动）：多标签页、页面快照/点击/输入、下载/上传、Browser Profile 权威持久化与优雅关机保存登录态 | 基础核心 | `SIMPLIFY` | 浏览器导航/下载/崩溃恢复与重启保留 Cookie 测试 | `DONE` |
| `FP-051` | 虚拟电脑 VNC 一次性票据代理（URL 零令牌零密码）、默认只读 RFB 逐帧拦截与 `generation` 原子控制权互斥接管（含 `computer-handoff` 人工登录接管卡） | 基础核心 | `KEEP` | 协议级屏幕接管混沌测试（随机 RFB 分片 + 延迟断连 + 代次切换 + 真实 `SIGKILL` 连续 20 轮零失败） | `DONE` |
| `FP-052` | 虚拟电脑显示参数（分辨率/DPI `display-settings`）、容器时区同步（`box-clock`）、剪贴板与屏幕截图/帧流 | 基础核心 | `KEEP` | 分辨率切换、截图与剪贴板读写黑盒测试 | `DONE` |
| `FP-053` | 虚拟电脑网络出口治理与防火墙策略（`computer-network-policy`：默认隔离、放宽需验证与所有者审批、局域网访问策略） | 演进能力 | `KEEP` | Linux 容器网络拦截与审批放行黑盒测试（覆盖原 `test-computer-network-linux`） | `DONE` |
| `FP-054` | 宿主机浏览器网络出口隧道（已交付并验证：`BrowserTunnelClient` 12 字节帧多路复用/高优先级可靠控制帧/Epoch Fencing/启动及断链 Fail-Closed + 本地 SOCKS5 `:18791` + Chromium `--proxy-server` + `egress`/`quality` 探测 + `SO_MARK=0x4f54` Linux 编译校验 + PG17 与 `Spec 013` `BrowserNetworkProviderEngine` 端到端闭环；未交付/已知边界：`botseat0` TUN + `tun2socks` 任意 CLI 透明劫持归入后续迭代，Linux 容器内核实机隧道联动待 `verify-spec007-linux.sh` 实机复测） | 演进能力 | `KEEP` | Linux 浏览器隧道与混沌断连恢复测试（覆盖原 `test-browser-network-linux`） | `DONE` |
| `FP-055` | 文件暂存与同步（`box-store-sync`、`agent-store`、`transcript-mirror`）及磁盘压力监控告警（`disk-pressure`） | 基础核心 | `KEEP` | 大文件暂存 GC 与低磁盘告警测试 | `DONE` |
| `FP-056` | 多云电脑管理与 Bot 执行环境分配（`default_shared` / `dedicated_isolated` / `ephemeral_per_task` / `headless_only`、生命周期状态机与定制镜像基线；BYO 驱动已实测 `none`/`docker` 真实 `:8790` + 远端 `AgentHomeStore` 归档闭环，远端归档传输当前仅 `docker` 实现；`local-vm` 仅通过 mock CLI 契约测试未在 macOS 26 实机实测；`wuying`/`e2b`/`daytona`/`boat` 为统一 REST 契约接口骨架，仅通过本地 mock 契约测试未对接真实厂商生产 API） | 演进能力 | `KEEP` | 多 Computer 注册、路由分配与排空切换测试 | `DONE` |
| `FP-057` | 多 Agent 运行时与 ACP（Agent Client Protocol）接入（`/v1/runtime/acp/health` 与工具桥接） | 演进能力 | `KEEP` | ACP 健康探测与外部 Agent 工具桥接集成测试 | `DONE` |
| `FP-058` | 慢工具语音旁白触发与流式语音推流辅助（`voice-narration` / `voice-stream`） | 演进能力 | `KEEP` | 慢工具耗时触发旁白事件集成测试 | `DONE` |
| `FP-059` | 容器内用户/Bot 自装软件跨重建自动重放（`apt`/`pip`/`npm -g` 持久化记录与启动重放，精简实现） | 基础核心 | `SIMPLIFY` | 重建 `computer` 容器后已记录软件包自动恢复测试 | `DONE` |

### `Spec 008`：LLM 多服务商网关、生图、网页工具与用量统计

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-060` | 四大 LLM 协议原生流式适配（OpenAI Chat、OpenAI Responses、Anthropic Messages、Google Gemini）：文本/思考链/多模态图像输入/工具调用/429 降级重试 | 基础核心 | `KEEP` | 4 大协议 Mock 流式对拍与错误分类降级测试 | `DONE` |
| `FP-061` | 38 个国内外与本地模型声明式服务商预设（含 DeepSeek/智谱/通义/月之暗面/火山/混元/Ollama/LMStudio 等）及自定义服务商 CRUD + 连通性测试 | 基础 + 演进 | `KEEP` | 预设加载与自定义服务商新增/测试/删除黑盒测试 | `DONE` |
| `FP-062` | 多服务商 OAuth 浏览器登录与多账号池/订阅认证（`provider-connections`、`account-pool`） | 基础 + 演进 | `KEEP` | OAuth 流程、Token 刷新与失效降级测试 | `DONE` |
| `FP-063` | 网页搜索与网页抓取多提供商调度（`web-providers`：Bing/Brave/Exa/Firecrawl/Perplexity/Parallel 等配置、探测与自动回退） | 演进能力 | `KEEP` | 多提供商优先级调度、配额/超时回退黑盒测试 | `DONE` |
| `FP-064` | 机器人生图能力（`/v1/image-generation/*`、OpenAI/OpenRouter 适配、垫图输入与大小限制） | 演进能力 | `KEEP` | 生图配置测试与多图输入产出附件验证 | `DONE` |
| `FP-065` | 离线语音备忘录转写（`/api/v0/transcriptions`、自定义转写服务与模型检查；`Spec 009` 需求 6.2 扩展三态统一语音转写委托，接管后 `PUT /server-settings/transcription` 返回 `409 voice_transcription_managed`） | 基础能力 | `KEEP` | 音频文件上传转写、统一委托三态与模型探测黑盒测试 | `DONE` |
| `FP-066` | 个人空间多维度模型 Token 用量统计（按 Bot/时间/模型统计 `model_usage_records`） | 演进能力 | `KEEP` | 推理调用准确入账与多维聚合查询测试 | `DONE` |

### `Spec 009`：实时语音对话、本地语音与级联流式控屏

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-067` | 单聊实时语音对话会话（`POST /api/v0/voice/sessions` + WS 原生 `libopus` 全双工音频流、Energy VAD 与纯 Rust `tract-onnx` Silero VAD v5、打断 `barge-in`、开场应答/多句问候、边写边读与慢工具旁白、桌面端极简语音层与听写快捷键） | 演进能力 | `KEEP` | WebSocket 模拟 Opus 音频流、3 路并发抖动 `<15ms`、打断与会话回收无泄漏测试 | `DONE` |
| `FP-068` | 多语音引擎适配（Volcengine / Deepgram / Gemini Live / OpenAI 兼容协议）与可选本地语音容器 `voice-local`（Python + `sherpa-onnx` 正式例外、`catalog.json` 官方模型地址、流式 2× 磁盘/60s 停滞校验、租约与 `InferenceSlotGate` 限流） | 演进能力 | `KEEP` | 引擎切换、健康探测、本地推理/流式下载与模型管理接口测试 | `DONE` |
| `FP-069` | 群聊实时语音对话（多 Bot 轮次协调、`coordinated` 协作群选人、按 Bot 音色安全回退播报、发言权切换、字幕归属、生产执行器注入与 HTTP 回调边写边读推流） | 演进能力 | `KEEP` | 群聊多参与者语音会话轮次仲裁与边写边读补播集成测试 | `DONE` |
| `FP-070` | 实时语音控屏与“普通实时语音 + 默认 LLM”级联流式控屏（无图 AX 降级、逐行流式指令、路由协商与失败原因提示） | 演进能力 | `KEEP` | 流式多模态推理 `/v1/infer/stream` 与级联控屏闭环测试 | `DONE` |

---

## 4. 第四波：外部生态与企业双仓（`Spec 010` ～ `Spec 011`）

### `Spec 010`：插件扩展体系、MCP、外发通知与外部消息

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-071` | 插件包清单校验（路径穿越防护、SHA-256 资产校验）、插件源/市场同步、压缩包/URL 导入与自定义 MCP-JSON 输入 | 基础 + 演进 | `KEEP` | 恶意路径包拒装、MCP-JSON 解析与安装卸载测试 | `DONE` |
| `FP-072` | 宿主专属工具强隔离门禁（`events.pollTool`/`drafts.tool`/`notifications.deliverTool`/`messaging.*`/`deviceLink.*` 严禁暴露给 Bot）与插件事件源泛化（触发 Routine） | 基础 + 演进 | `KEEP` | 安全黑盒测试：Bot 工具列表零泄露、强制调用必拒 | `DONE` |
| `FP-073` | 外部发送草稿审阅与提醒（`external-draft` + `connector-draft-reminder`，含所有者白名单例外及发送前二次账号验证）、设备扫码配对（`device-link`）、OAuth 回调页与插件文件传输 | 基础能力 | `KEEP` | 非白名单未审阅绝不外发、发前二次账号核验、草稿确认发送与过期提醒测试 | `DONE` |
| `FP-074` | 外部消息服务框架与核心原生连接器：微信 iLink、飞书 Bot/通知、钉钉 Bot、钉钉个人工作区（`Spec 010.3`：`dingtalk-workspace` `v1.0.68` 四平台真实资产与双技能、`botseat-computer` 真实 `DingTalkRuntime`、`GET/POST /api/plugins/dingtalk-workspace/runtime` 与桌面端 `DingTalkWorkspacePanel` / `usageTips`）、Email（`Spec 010.3`：纯 Rust 原生 IMAP/SMTP over TLS/STARTTLS 收发、线程检索、不标已读全文阅读、附件文本截断/落盘、主人 DMARC/DKIM 校验、`DraftExternalMessage` 审核发信与发前二次账号核验、新邮件去重事件触发例程唤醒 Bot，同时兼容 `SMTP_GATEWAY_URL`）、Bitwarden/Vaultwarden 与 1Password 凭据解密读取与零明文安全填充闭环（`Spec 010.4`：纯 Rust PBKDF2-SHA256/Argon2id + HKDF-Expand + EncString Type 0/2 + Per-Cipher Key 真解密与 RFC 6238 TOTP，复刻 1Password 插件支持官方 `op` CLI Service Account 与 Connect REST 双模式，统一 Tier 3 工具 `GetCredentialProviderStatus`/`ListCredentials`/`RequestCredentialReadApproval`/`ReadCredential` 与插件工具转发、跨轮与 Activity Panel 按次读审批门禁、服务端短时 `SecureFillLease` + Worker/Computer 真实 DOM 安全填充与主机名强校验）、Notion、GitHub、NAS/WebDAV、思源笔记（`Spec 010.2`：与原版对齐的 40 个工具 + 词法级只读 SQL 守卫）、HomeAssistant（`Spec 010.2`：24 个 Bot 工具 + `_host_events_poll`，三档权限、高风险域守卫、WebSocket 事件桥与持久化的运行时监视规则）、DSH-WEB（含会话去重）、CodexHost（`Spec 010.2`：26 个 Bot 工具 + 5 个 `_host_*`，Remote Web 与 External Client 双模式）、高德/OSM 地图（`Spec 010.2`：`SearchPlaces`/`SearchNearbyPlaces`/`RoutePlaces`）、微信/飞书/钉钉 `list_peers`/`connection_status`（飞书、钉钉入站接收为已声明的已知限制）、HA/CodexHost 内置事件经 `_host_events_poll` 唤醒 Routine、已延期的 iMessage/`FindContacts` 契约显式返回 `tool_unsupported`、全套外发通知（Bark/Gotify/Ntfy/PushPlus/ServerChan/SMTP/Telegram/Discord/WeCom） | 基础 + 演进 | `KEEP` | 核心连接器契约测试、原生 IMAP/SMTP 与 PG17 新邮件例程唤醒 E2E、钉钉工作区无 `computer` 容器宿主运行时与前端组件测试全通过；`Spec 010.4` 实机与集成验收已于 2026-12-25 全部通过（一次性本地真实 Vaultwarden `v1.38.0` Docker 容器 + 真实 `botseat-daemon` + `botseat-computer` + 真实 Chromium 登录表单填充提交 + 7 个面零明文泄漏审计全通过，含 `Bitwarden-Client-Version` 协议头实测修复、跨轮与 Activity Panel 审批、1Password Connect + 隔离 `op` CLI 读取测试与 `Spec 004.2` Parity/前缀稳定性回归；真实云端 `my.1password.com` Service Account、公网 `vault.bitwarden.com` 及 Bitwarden 组织 RSA-OAEP Type 3/4 密钥如实标注为未实机/已知边界，详见 `specs/010.4-Bitwarden凭据解密与读取闭环/docs/20261225-Bitwarden与1Password凭据闭环验收记录.md`）；`Spec 010.3` 全量实机验收已于 2026-12-25 全部通过（真实 Gmail IMAP 连接/检索/不标已读阅读/GB2312 中文与二进制附件落盘/DMARC·DKIM 认证/真实新邮件例程唤醒 Bot + 真实 `DraftExternalMessage` 经原生 SMTP 465 TLSv1.3 外发投递与回读确认，以及无 `computer` 容器的真实钉钉工作区安装/SHA-256 校验/设备流扫码授权/待办·通讯录·日程只读查询，详见 `Spec 010.3` 验收记录）；`Spec 010.2`：清单-分发一致性、SiYuan/HA/CodexHost/地图/外部消息 Mock 协议 E2E、HA 与 CodexHost PG17 事件唤醒及跨用户隔离 E2E、Tier 3 发现/多模态相机快照与延期工具守卫、2 轮独立复核全通过；已完成真实 SiYuan `v3.9.0`、真实 Home Assistant（REST+WS+`_host_events_poll`）、真实 CodexHost（`remote-web`）、真实 Amap（修复 v5 `show_fields=cost,polyline` 后全通）与真实 OpenStreetMap 的端到端 Bot 对话实机验收；真实环境写/删/控设备（保护真机）、WeChat/Feishu/DingTalk 真实账号与 CodexHost `external-client` 模式实机验收标注 `BLOCKED`/未实机（见 `Spec 010.2` 验收记录 `20261225-内置连接器工具补齐验收记录.md`） | `IN_PROGRESS` |
| `FP-075` | 海外/长尾 SaaS 生态接入（Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x 零代码连接器与智能 `LazyToolCatalog` 平台杠杆承接，不手写单个原生插件；不含个人 WhatsApp 账号，详见 `FP-101`） | 平台生态杠杆 | `KEEP` | Pipedream/Composio 双轨、OpenAPI 3.x 解析与 SSRF 防护、智能 `LazyToolCatalog` 与读写审批测试 | `DONE` |
| `FP-101` | 个人 WhatsApp 账号原生接入与可复用常驻连接器运行时（`Spec 010.5`：`botseat-worker`（保持轻量 `alpine:3.21`，零预置体积）内嵌 `PersistentConnectorSupervisor` 托管单连接长生命周期 stdio 进程监督与崩溃自动重启、零 `botseat-computer` 云电脑依赖、跨重启/升级 `0700` 账号私有状态目录 `/data/plugin-state`、安装插件时按需下载双层 SHA-256 校验的 `openclaw/wacli v0.26.0` 与最小 Debian `libc6` 加载器并附许可声明、`events.longPoll` 长轮询游标与去重唤醒、桌面端二维码扫码配对、全量 18 工具 + `read_result`、读取不发已读回执、不确定发送绝不自动重试、按联系人/聊天群组/单账号全量新消息唤醒，离职交接严格不携带个人账号状态、Portable Archive 导入重置配对态） | 演进能力 | `KEEP` | 常驻监督器与 WhatsApp 单测、Portable Archive/离职交接/企业策略/长轮询唤醒 PG17 集成测试、真实手机 WhatsApp 账号 6 项端到端实机验收 | `IN_PROGRESS` |
| `FP-102` | 可扩展外部插件平台与标准 MCP 运行时闭环（`Spec 010.6`：`HttpMcpClient` Streamable HTTP `Mcp-Session-Id` + `notifications/initialized` + `404` 会话恢复 + 同源校验 legacy SSE 降级 + `tools/list` 分页容错；Server/Worker 普通与打包 `stdio` MCP 全链路执行并保留企业 `403 enterprise_stdio_forbidden`；`0008` 迁移持久化脱敏 `package_archive`/`previous_package_archive`、内容寻址 `PluginPackageCache`、`${PLUGIN_ROOT}`/`${FIELD}` 模板与默认值替换、`skill.path` 同步及完整升级回滚；`.cursor-plugin`/`agent-plugin` 多格式导入、升级差异比对与 `GET /api/plugins/schema`；通用 `ManagedRuntimeCache`、去硬编码 `notifications.deliverTool` 与 `messaging`、桌面端 `PluginStudio` 可运行 `connector/server.mjs` 模板及 GitHub `botseat-plugin` 社区目录发现） | 平台生态杠杆 | `KEEP` | `botseat-plugins` 92/92 单测与集成测、PG17 `plugins_pg` / `spec010_6_extensible_plugins_pg` / `spec010_6_plugins_worker_pg` 端到端测试、桌面端 `tsc` 与 14 项 Vitest 单测及 2 轮独立复核全部 `PASS`（详见 `specs/010.6-可扩展外部插件平台与标准MCP运行时闭环/docs/20261225-验收与复核记录.md`） | `DONE` |
| `FP-076` | X 公开搜索插件（`x-search`） | 演进插件 | `DEFER` | 归入二期或外部插件仓 | `DEFER` |
| `FP-099` | `T3 Code` 插件个人模式集成（按原有 `plugin.json` 能力接入） | 演进插件 | `KEEP` | 个人模式 `T3 Code` 连接、工具调用与单元测试回归 | `DONE` |

### `Spec 011`：企业空间接入、跨员工委派、模板与离职交接

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-077` | 个人/企业分服连接与多端身份隔离（地址页“连接到企业”接 Hub；断连暂停受影响任务、绝不自动回退个人服务器；切回个人不带走企业任务/凭据/费用） | 企业双仓 | `KEEP` | 企业 E2E（模拟 Hub 断连、切服状态清理校验） | `DONE` |
| `FP-078` | 企业统一模型治理与只读 Token 用量（全端隐藏全部模型配置入口，禁止自定义模型，语音/生图/后台任务全走 Hub 网关，仅展示本人只读 Token 用量） | 企业双仓 | `KEEP` | 企业空间调用模型修改接口返回 403、只读用量脱敏校验 | `DONE` |
| `FP-079` | 企业目录、企业频道绑定、跨员工 Outcome 委派与自动接单规则（转派保留原始发起人范围、出站协作脱敏器）；桌面端企业协作界面（`Spec 011.1`：企业协作中心的委派收发/验收/转派、同事目录、企业频道、自动接单规则，仅企业空间显示） | 企业双仓 | `KEEP` | 跨员工委派、自动接单、脱敏不传私聊/记忆校验；`Spec 011.1` 桌面端：8 个面板的 82 个前端组件/单元测试与 PG17 黑盒形状校验通过；**真实 Hub 双账号委派往返标记 `BLOCKED`（未取得测试 Hub，未验证）**；已知缺口：服务端仅处理 `delegation.received`，发送方出站记录不会被 Hub 事件推进，跨实例真实往返可能无法走到验收（详见 `Spec 011.1` 验收记录 §3.5） | `IN_PROGRESS` |
| `FP-080` | 机器人所有权数据隔离与离职交接两阶段协议（`freeze` → `export` → `stage-import` → `activate` → `finalize` / `rollback`；递增 `ownershipEpoch`；旧会话失效；不含个人 Bot/私聊/`personal_private`/原 Outcome 验收权）；桌面端接收人交接状态面板（`Spec 011.1`：`staged`/`activated`/`cancelled`/`rolled_back` 阶段、生效后打开私聊、最小交接清单续接，新增 `GET /api/enterprise/handover/incoming`） | 企业双仓 | `KEEP` | 离职交接全流程 + 回滚 + 旧凭据与越权验收拦截测试；`Spec 011.1` 桌面端：PG17 黑盒验证接收方可见、来源员工不可见、不暴露包摘要，前端组件测试通过；**真实 Hub 触发的交接联调标记 `BLOCKED`（未验证）** | `IN_PROGRESS` |
| `FP-081` | 角色模板、Outcome 工作流模板提交审核与企业技能/知识资产闭环（`TemplateProvenance` 策略校验、企业技能安装、知识文件挂载）；桌面端模板中心、模板提交向导（白名单门禁）、我的提交、知识文件与企业技能安装/卸载（`Spec 011.1`，新增 `POST /api/enterprise/templates/{id}/preflight` 必经预检） | 企业双仓 | `KEEP` | 模板导入、策略撤销拦截与企业知识作用域校验；`Spec 011.1` 桌面端：预检无副作用 PG17 黑盒与前端组件测试通过；**真实 Hub 模板实例化与技能安装标记 `BLOCKED`（未验证）** | `IN_PROGRESS` |
| `FP-082` | 企业版插件中心 Hub 权限联动、运行时拦截、企业私有插件包下载与内网 HTTP-MCP 集成；企业空间非 MCP 插件运行时（`Spec 011.2`：内置原生连接器与 Pathway 3 私有 `.zip`/stdio/常驻插件包执行、SHA-256 完整性复核与撤权停机） | 企业双仓 | `KEEP` | Hub 策略禁用插件实时生效、内网 MCP 连通及 `Spec 011.2` 实机 Daemon + PG17 + Mock Hub 非 MCP 插件运行时全链路验收通过 | `DONE` |
| `FP-097` | 原 OutcomeGo Hub 双向协议向前兼容层（`OUTCOMEGO_*` / `x-outcomego-*` 双前缀、双发模式与旧 TS 跨代交接；2026-12-22 正式取消免实现，仅保留新代单前缀 `BOTSEAT_*` / `x-botseat-hub-*`） | 企业双仓 | `CANCELLED` | 2026-12-22 决议废止旧 Hub 过渡兼容，单前缀回归由 `FP-077` 覆盖 | `CANCELLED` |

---

## 5. 第五波：桌面、Web 与本机融合（`Spec 012` ～ `Spec 013`）

### `Spec 012`：Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-083` | Tauri v2 轻量原生宿主与 **macOS 26 原生 `NSGlassEffectView` 液态玻璃**（仅作用于侧边栏/标题栏/窗体框架与独立浮窗 `NSPanel`，页内胶囊与弹窗采用 CSS 毛玻璃；macOS 14/15 自动降级 `NSVisualEffectView`；Windows Mica/Acrylic；Developer ID 签名 + 公证 DMG） | 新架构核心 | `SIMPLIFY` | 阶段 1（壳体、液态玻璃 `GlassHost`、Electron 数据迁移）已完成；阶段 6.3 正式签名公证 CI 首跑与多平台真机视觉/体量验收进行中（见 `Spec 012` `tasks.md`） | `IN_PROGRESS` |
| `FP-084` | 核心业务完整界面：个人/企业双入口登录、聊天与多 Bot 群聊、Outcome 规划/看板/决策收件箱、例行任务、资料空间、插件与设置、VNC 接管视图、实时语音面板、中英文完整 i18n | 基础 + 演进 | `SIMPLIFY` | 阶段 2（含 2 轮独立复核与 `Spec 012.1` 补齐）已完成；跨 Spec 真实 `worker`/`computer` 全旅程实机走查待最终检查点 6.4 归档 | `IN_PROGRESS` |
| `FP-085` | 全格式富媒体与附件预览（流式 Markdown、KaTeX 公式、Mermaid 图表、Shiki 代码高亮、PDF 缩放、Excel 表格、图片与音频）及离线耐用发送队列（`durable-send-journal`） | 基础核心 | `KEEP` | 阶段 3（按需分包预览器 + Rust 双槽原子耐用发送队列 + 2 轮独立复核）已完成；真机 PDF 渲染与真实 `botseat-server` 强杀重启补发 E2E 待 6.4 补齐 | `IN_PROGRESS` |
| `FP-086` | `ScreenBot` 全局快捷键截屏问答与语音听写浮窗 | 基础能力 | `KEEP` | 阶段 4.1 代码与 2 轮独立复核已完成；macOS 26 / Windows 11 真机全局快捷键与听写走查待 6.4 补齐 | `IN_PROGRESS` |
| `FP-087` | 悬浮 `BotDock` 常驻小窗与全局文件拖拽投放（适配 macOS 26 原生液态玻璃） | 基础能力 | `KEEP` | 阶段 4.2 代码与 2 轮独立复核已完成；macOS 照片 `NSFilePromiseReceiver` 与双端真机拖拽走查待 6.4 补齐 | `IN_PROGRESS` |
| `FP-088` | 桌面端一键本地部署与托盘服务管理（拉起本地 `botseat` CLI/托管引擎、断点续传下载与摘要/签名校验、系统代理同步、OAuth 深度链接回调、桌面端自动更新） | 演进能力 | `KEEP` | 阶段 5.1–5.3 代码与 2 轮独立复核有条件通过；待收口跨 Spec 项（发布公钥/签名清单对齐、服务端 `oauthCallbackMode=desktop`、更新签名密钥 CI 注入）与真机部署/托盘实测 | `IN_PROGRESS` |
| `FP-089` | 服务端托管 Web 端与免地址登录（同一套前端产物由 `worker` 容器托管，自动识别访问服务空间、适配移动浏览器 `dvh` 与安全区） | 演进能力 | `KEEP` | 阶段 6.1–6.2 代码、2 轮独立复核及真实 `botseat-daemon` + PG17 + Chromium `1366×860`/`375×812` 11/11 E2E 已通过；物理 iOS Safari / Android Chrome 真机走查待 6.4 补齐 | `IN_PROGRESS` |
| `FP-100` | 桌面端 Tailscale 管理 IPC、链接图标抓取（`link-favicons`）与“用其他应用打开”（`open-asset`） | 基础能力 | `KEEP` | 阶段 5.4 代码与 2 轮独立复核已完成；双端真机打开本地文档与外部 Docker Tailscale 实测待 6.4 补齐 | `IN_PROGRESS` |

### `Spec 013`：本机屏幕控制与宿主机桥接

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-090` | 本机屏幕控制闭环（共享纯 Rust 引擎、服务端帧流与 `Spec 013.1` Tauri v2 桌面端 macOS/Windows 原生实现、防截屏边框浮窗、倒计时确认窗与真实对话 `HostScreen` 工具均已落地，macOS 与 Windows 11 交互式桌面实机全量通过） | 演进能力 | `KEEP` | macOS 原生抓屏/TCC/AX/窗口枚举、Windows 11（`10.255.0.85` 交互式 RDP Session 2）GDI `BitBlt`/`SendInput`/`WH_KEYBOARD_LL`/`WH_MOUSE_LL`/`WDA_EXCLUDEFROMCAPTURE` 与全链路 PG17 E2E 全部验收通过（见 `Spec 013.1` 验收记录） | `DONE` |
| `FP-091` | 宿主机注册、硬件指纹稳定 `machineId`（防重装重复记录）、Tauri v2 桌面端自动注册/心跳/出站长轮询、手动连接电脑桥接地址（`POST /api/v0/machines` + 设置页表单）、设备类型区分、一键清理离线重复设备与 `HostMachineGrant` 权限授予/吊销 | 基础 + 演进 | `KEEP` | 同机重注册去重、Tauri 桌面自动注册与手动桥接直连、授权范围校验与实时吊销黑盒测试（`Spec 013` + `Spec 013.1`） | `DONE` |
| `FP-092` | 移动设备与宿主机浏览器网络出口注册及状态协同（Tauri v2 桌面端 `BrowserNetworkProviderEngine` + `NetworkConsentStore` + 5 秒网卡监听 + 设置页“共享此电脑的网络连接”开关已实装；移动端归 `Spec 014`） | 演进能力 | `KEEP` | 桌面端开关 UI 单测 + `botseat-browser-network.v1` 12 字节帧隧道 PG17 端到端验收（`Spec 013` + `Spec 013.1`） | `DONE` |
| `FP-093` | macOS iMessage 白名单收发桥接（`imessage-bridge`） | 基础桥接 | `DEFER` | 首期延后，作为二期/可选插件能力 | `DEFER` |
| `FP-094` | macOS 通讯录本地读取桥接（`contacts`） | 基础桥接 | `DEFER` | 随 `FP-093` 一并首期延后 | `DEFER` |
| `FP-095` | 宿主机 Chrome Cookie 本地提取桥接（`chrome-cookies` + Tauri v2 桌面端 `DesktopCookieKeyProvider` + 真实对话 `RequestCookieOriginApproval` 审批门禁与内存零落盘） | 基础桥接 | `KEEP` | 宿主机授权读取、审批门禁、加密解密、`zeroize` 与 DB 零明文泄漏 PG17 黑盒测试（Windows DPAPI 真机归 `Spec 013.1` 任务 `5.3` `BLOCKED`） | `DONE` |
| `FP-098` | 宿主机 Shell 执行与文件互传（`ListMachines`、`Shell(machineId)`、`AwaitShell`、`CopyToBox`、`CopyFromBox`、`host/jobs`、`256 MiB` 单文件上限与 `HostMachineGrant` 吊销即时杀进程树） | 基础桥接 | `KEEP` | 真实对话宿主机命令执行、256 MiB 上下传边界与授权吊销即时杀死真实 OS 进程树 PG17 黑盒测试（`Spec 013` + `Spec 013.1`） | `DONE` |

---

## 6. 第六波：全新跨平台移动端（`Spec 014`）

### `Spec 014`：跨平台移动端客户端（iOS & Android，iOS 液态玻璃风格）

| 编号 | 能力名称与外部范围 | 类别 | 处置 | 黑盒验收方式 | 实现状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-096` | 全新跨平台 iOS & Android 客户端（**Flutter + Rust Core via `flutter_rust_bridge` / `UniFFI`**）：功能完整参考现有 Android 客户端（个人/企业双入口登录、聊天与多 Bot 群聊、全功能 Outcome/决策收件箱、例行任务、资料库、插件管理、实时语音/Opus、云电脑 VNC 视图、APNs/FCM 推送、系统分享入口、移动网络出口、触觉反馈、签名更新与中英文 i18n），双端视觉统一采用 120fps iOS 26 液态玻璃（Liquid Glass）风格 | 移动核心 | `KEEP` | 阶段 0 原型定稿与阶段 1 Rust Core FFI/服务端控屏兼容端点/桌面联调已完成（1.4/1.6 实机覆盖升级受缺实体手机 `BLOCKED`）；阶段 2 液态玻璃与阶段 3/4.1/5.3 Flutter 业务界面及组件单测开发中；实时语音（4.2）、VNC 控屏 UI（4.3）、移动网络共享（5.1）、APNs/FCM 推送与系统分享（5.2）及双端真机走查待完成 | `IN_PROGRESS` |
