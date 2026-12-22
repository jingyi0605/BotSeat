# 任务清单 - 插件扩展体系、MCP、外发通知与外部消息（人话版）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 施工变更说明**：新增 **任务 5.5（平台级生态杠杆：Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x JSON/YAML 零代码连接器、Bot 智能选择 + 用户高级选项手动覆写的 `LazyToolCatalog`、读自动放行/写默认 `Ask` 审批矩阵）**，正式承接原 `FP-075`（零新增物理表；GraphQL 连接器记入 `docs/` 迁移后二期演进）。

## 这份文档是干什么的

这份任务清单把 `FP-071` ～ `FP-074` 与用户拍板保留项 `FP-099`（`T3 Code` 插件个人模式内置集成）拆成按依赖顺着就能干完的施工步骤（同时把已拍板延后的 `FP-075`、`FP-076` 交代清楚），让人一眼看清：

- 先做什么，后做什么，避免一边写连接器一边改底座
- 每一步到底改哪些 crate 和文件
- 做完后肉眼可见的结果是什么，怎么跑一条命令验出真伪

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻回写状态

---

## 阶段 1：清单校验、MCP-JSON 解析、宿主门禁纯内核与 PG17 仓储底座（`FP-071`、`FP-072`）

- [x] 1.1 实现 `botseat-plugins` 清单强校验、路径安全、自定义 MCP-JSON 解析与宿主专属工具隔离纯规则内核
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins` 里写纯 Rust、零外部 IO 依赖的校验与解析模块：覆盖 `plugin.json` 全量字段校验、`safe_package_path` 路径穿越与私密文件黑名单、20 MiB / 1,000 文件限额、`upstream`/`runtimeAssets` SHA-256 校验、4 类自定义 MCP-JSON 变体解析与密钥打码预览（`********`），以及 `host_gate` 宿主专属工具集合计算与过滤。
  - 做完你能看到什么：任意恶意 ZIP 路径、带明文默认密码的清单、重名环境变量、格式各异的 MCP-JSON 以及试图泄露给 Bot 的宿主工具，都能在毫秒内被纯单测和随机属性测试精准抓出来。
  - 先依赖什么：`Spec 002` 阶段 2（`botseat-core` 统一错误码与企业策略 Trait）
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3
    - `design.md` §2.3.1「清单校验与 MCP-JSON 导入」、§2.3.2「宿主专属工具隔离」、§3.2.1–3.2.2、§6.1–6.2
    - `docs/connectors-and-protocols.md` §2「宿主专属工具总表」、§4「自定义 MCP-JSON 兼容规则」
  - 主要改哪里：
    - `crates/botseat-core/src/plugins/mod.rs`
    - `crates/botseat-plugins/src/redactor.rs`
    - `crates/botseat-plugins/src/manifest.rs`
    - `crates/botseat-plugins/src/custom_mcp.rs`
    - `crates/botseat-plugins/src/host_gate.rs`
    - `crates/botseat-plugins/src/url_guard.rs`
    - `crates/botseat-plugins/tests/manifest_and_gate_tests.rs`
  - 这一步先不做什么：不写 SQL，不写 HTTP 路由，不拉起真实 MCP 进程。
  - 怎么算完成：
    1. 路径穿越、私密文件、超大包、宿主工具角色重叠、`secret` 默认值、环境变量冲突全部有负例单测覆盖；
    2. 4 类 MCP-JSON 变体解析、行列报错、冲突跳过与打码导出全绿；
    3. `proptest` 属性测试证明 `HostOnlyToolSet ∩ BotVisibleTools == ∅`。
  - 怎么验证：
    - 执行 `cargo test -p botseat-plugins --test manifest_and_gate_tests && cargo clippy -p botseat-plugins --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1（`FP-071`）、需求 2（`FP-071`）、需求 3（`FP-072`）、非功能需求 1（`< 20 ms` 清单与 MCP-JSON 校验）、非功能需求 3（密钥零明文脱敏）
  - 对应设计：`design.md` §2.3.1、§2.3.2、§3.2.1、§3.2.2、§6.1、§6.2

- [x] 1.2 实现 `Spec 002` 83 表域 7 独立表及复用表的 PG17 仓储与信封加密
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-db` 里严格按 `Spec 002` 83 表单一事实源（`002/docs/schema-and-migration.md`）的独立物理表（`59 plugin_sources`、`60 plugin_installations`、`61 plugin_drafts`、`62 plugin_connections`、`63 plugin_invocations`、`64 plugin_work_items`、`65 plugin_activities`、`66 external_messaging_bindings`、`67 external_channel_mappings`、`68 external_message_receipts`、`69 external_outbound_deliveries`、`70 approval_requests`、`71 process_secrets`，以及复用的 `05 idempotency_keys`、`33 events`、`35 outbox_deliveries`、`37 assets`）编写强类型 `sqlx` 仓储、连接凭据信封加解密（`secrets_enc`）与数据库时钟租约 CAS 更新，彻底消除草稿复用安装表与映射表哨兵行。
  - 做完你能看到什么：连上一次性临时 PG17 容器，插件安装、独立草稿、连接、加密凭据、调用 `call_id`、活动留痕、审批（含 `approval_pending`/`consumed`/`read_lease_digest`/`source_call_id`）、外部消息绑定/回执/外发（含 `uncertain` 终态）与工作项都能原子落库，并发抢租约与重复 `call_id` 不会写乱。
  - 先依赖什么：1.1、`Spec 002` 阶段 3（PG17 83 表初始迁移与加密工具）
  - 开始前先看：
    - `design.md` §4.1「数据关系（严格对齐 Spec 002 83 表单一事实源）」
    - `../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md`
  - 主要改哪里：
    - `crates/botseat-db/src/repos/spec010_plugins.rs`
    - `crates/botseat-db/src/repos/mod.rs`
    - `crates/botseat-db/src/lib.rs`
    - `crates/botseat-db/tests/plugins_pg.rs`
  - 这一步先不做什么：不写业务路由和后台轮询协程，不新增未在 `Spec 002` 83 表登记的新表。
  - 怎么算完成：
    1. 全部表名、列与唯一索引与 `Spec 002` 83 表单一事实源 100% 一致，无映射表哨兵行、无草稿混存 `plugin_installations`；
    2. 加密凭据落盘不可读明文、并发 `call_id` 唯一约束与租约 CAS 压测全绿。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-db --test plugins_pg`
  - 对应需求：`requirements.md` 需求 1 ～ 8、非功能需求 2（PG 事务与租约恢复）、非功能需求 3（密钥加密与留痕）
  - 对应设计：`design.md` §4.1

### 阶段检查

- [x] 1.3 阶段 1 检查点（内核与存储底座站稳）
  - 状态：DONE
  - 这一步到底做什么：确认清单校验、MCP-JSON 解析、宿主门禁和 PG17 仓储都跑通，没有表名偏差或门禁漏洞。
  - 做完你能看到什么：后续写 HTTP API、Worker 轮询和连接器时可以直接复用这套底座。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md`、`design.md` §4.1、§6.1–6.2
  - 主要改哪里：仅修本阶段暴露的问题，不加新范围
  - 怎么算完成：1. `botseat-plugins` 单测与属性测试全绿；2. `botseat-db` 临时 PG17 集成测试全绿。
  - 怎么验证：执行 `cargo test -p botseat-plugins && bash scripts/test-db.sh -p botseat-db --test plugins_pg`
  - 对应需求：`requirements.md` 需求 1 ～ 3
  - 对应设计：`design.md` §3.1、§4.1、§6.1–6.2

---

## 阶段 2：插件生命周期、MCP 传输层、自定义 MCP 导入与事件源泛化（`FP-071`、`FP-072`）

- [x] 2.1 实现统一 MCP 传输层（Remote HTTP/SSE + Computer 代理 stdio）与插件安装/源管理/导入导出 API
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-plugins` 实现 Remote Streamable HTTP/SSE 客户端与指向 `botseat-computer` 控制面的 `stdio` MCP 代理，在 `botseat-computer` 实现 `stdio` 进程托管与 `runtimeAssets` SHA-256 校验缓存；在 `botseat-server` 落地插件源同步、ZIP（≤ 20 MiB）/目录/URL 导入导出（草稿落 `plugin_drafts`）、安装/升级/回滚/卸载、多账号配置（含 `POST /api/plugin-connections/:id/configure`）与自定义 MCP-JSON 预览/导入全套 API，全写入口挂接 `EnterprisePluginPolicyHook`（未授权统一返回 `403 enterprise_plugin_not_authorized`）。
  - 做完你能看到什么：可以用接口刷新插件源、导入/导出插件包（零密钥泄露）、粘贴标准 `mcpServers` JSON 一键预览脱敏并加密落库，自动完成 `initialize` + `tools/list` 探活，且 Bot 工具快照里干干净净看不到任何宿主工具。
  - 先依赖什么：1.3、`Spec 004` 认证与路由框架、`Spec 007` Computer 8790 控制面
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3
    - `design.md` §2.3.1、§2.3.2、§3.3.1、§4.2.1
    - `docs/connectors-and-protocols.md` §3「HTTP 接口清单」、§4「自定义 MCP-JSON 规则」
  - 主要改哪里：
    - `crates/botseat-plugins/src/mcp_client.rs`（含 `stdio` `.env_clear()` 白名单隔离）
    - `crates/botseat-plugins/src/bin/botseat-connector.rs` 与 `crates/botseat-plugins/src/connectors/dispatcher.rs`（内置连接器多路复用 stdio 二进制与真实协议分发）
    - `crates/botseat-plugins/tests/security_and_connector_bin.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
    - `crates/botseat-server/src/plugins/lifecycle.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：暂不做 OAuth 回调页、设备扫码配对、草稿卡片与具体连接器业务。
  - 怎么算完成：
    1. 公开配置与导出 ZIP 零明文密钥；
    2. Bot 直接调用任意宿主专属工具返回 `403/404`，`research_readonly` 按 `readOnlyHint` 筛除写工具返回 `403`（同时明确真实权限由宿主边界与授权保障）；
    3. 相同 `call_id` 幂等返回、参数变更返回 `409 plugin_call_conflict`；
    4. 企业策略钩子拦截未授权插件统一返回 `403 enterprise_plugin_not_authorized`。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 1（`FP-071`）、需求 2（`FP-071`）、需求 3（`FP-072`）、非功能需求 2（`stdio` 进程故障隔离）、非功能需求 3（密钥零明文与 `plugin_invocations` 留痕）
  - 对应设计：`design.md` §2.3.1、§2.3.2、§3.3.1、§4.2.1、§6.2、§6.6

- [x] 2.2 实现插件事件源泛化轮询器（`PluginEventPoller`）与 Routine `plugin` 触发器联动
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-worker` 实现 `PluginEventPoller`，支持 `email`（仅 `stdio`）与 `plugin`（`http` + `stdio`）两类事件源的周期轮询（30–3600s）与 `longPoll: true`（20s 长轮询，60s 租约）；强制覆盖 `source`/`plugin`/`account` 并把事件 ID 命名空间化为 `plugin:<plugin_key>:<connection_id>:<raw_id>`；单批上限 50 条、全派发成功再存游标、远端 HTTP 30s 超时、JSON-RPC `-32601` 静默 15 分钟退避；并与 `Spec 005` Routine 引擎打通 `type = "plugin"` 触发器校验与 `<plugin_event>` 转义块注入。
  - 做完你能看到什么：任意声明了 `events` 的远程或本地插件都能稳定唤醒订阅了 `resourceIds`/`actors` 的 Routine，重复投递不重复跑，远端老版本没实现轮询工具时不刷红报错。
  - 先依赖什么：2.1、`Spec 005` Routine 触发引擎
  - 开始前先看：
    - `requirements.md` 需求 3（验收 3.3 ～ 3.5）
    - `design.md` §2.3.2
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/mod.rs`
    - `crates/botseat-worker/src/plugins/event_poller.rs`
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/runtime.rs`（注册 `spec010-plugins` 周期循环）
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs` 与 `crates/botseat-worker/src/turn_worker.rs`（接入 `PluginToolBridge` / `DbPluginToolBridge`）
    - `crates/botseat-daemon/src/main.rs`（注入 `auth_secret`）
    - `crates/botseat-worker/tests/spec010_plugins_worker_pg.rs`
  - 这一步先不做什么：不做工作项 Webhook 接收器（放阶段 4）。
  - 怎么算完成：
    1. 并发多 Worker 抢占只轮询一次、派发失败游标不推进、命名空间防伪造单测全绿；
    2. Routine `plugin` 触发器缺失 `resourceIds` 与 `actors` 时拒绝保存；唤醒提示词含转义后的 `<plugin_event>` 块与非授权声明。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 3（`FP-072`）、非功能需求 1（独立非阻塞并发轮询）、非功能需求 2（退避与租约恢复）、非功能需求 3（声明式事件源免改核心分发）
  - 对应设计：`design.md` §2.3.2、§5.3

### 阶段检查

- [x] 2.3 阶段 2 检查点（插件平台主干跑通）
  - 状态：DONE
  - 这一步到底做什么：确认从“装包/导入 MCP-JSON → 探活过滤宿主工具 → 事件轮询唤醒 Routine”的主干完全站稳。
  - 做完你能看到什么：插件平台已经可以独立工作，后续所有草稿、审批、消息、连接器都长在这条主干上。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`requirements.md` 需求 1 ～ 3、`design.md` §2.3.1–2.3.2
  - 主要改哪里：仅修本阶段问题，不扩新范围
  - 怎么算完成：阶段 2 全部集成测试与 `clippy` 全绿。
  - 怎么验证：执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg && bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 1 ～ 3（`FP-071`、`FP-072`）
  - 对应设计：`design.md` §2.3.1–2.3.2、§6.1–6.2

---

## 阶段 3：外部草稿审阅、设备扫码配对、OAuth 2.1 与受控文件传输（`FP-073`）

- [x] 3.1 实现 `ExternalDraftService` 审阅卡片流、二次验真与 `connector-draft-reminder` 拦截器
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 实现 `DraftExternalMessage` 的发前 `verify`、群聊/外部单聊卡片回落至所有者 `bot_dm`、`approval_requests(kind = 'external_draft', source_call_id)` 联动、卡片 `save`/`send`/`cancel`/`refresh`/`approval` 动作、所有者白名单/关闭审阅例外分支、**人工确认与白名单自动发送统一保留的发前二次 `verify` 账号校验**、幂等 `callId` 防重放与 `180s` 超时收敛 `unknown`；同时实现邮箱 `create_draft` 成功后的 `<system_reminder>` 自动附加器。
  - 做完你能看到什么：Bot 拟好邮件后先弹出待审阅卡片，用户点“发送”才真发（命中所有者白名单例外可自动进入发送），且两种路径都在发前二次验真账号，改了账号或点取消绝不误发；Bot 绕路在邮箱里存草稿时系统自动提醒它别忘了展示草稿卡。
  - 先依赖什么：2.3、`Spec 005` 频道消息与卡片接口
  - 开始前先看：
    - `requirements.md` 需求 4（验收 4.1 ～ 4.3）
    - `design.md` §2.3.3、§4.2.3、§6.3
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-plugins/src/connectors/comm.rs`
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：不写邮件连接器本身（放阶段 5）。
  - 怎么算完成：
    1. 未审阅草稿绝不触发 `send`；所有者白名单例外、`waitForReview: true` 与两类路径发前二次 `verify` 均准确覆盖；
    2. 发送前账号切换拦截、180s 超时转 `unknown`、终态重放拦截与 `connector-draft-reminder` 注入全部通过集成测试。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 4（`FP-073`）、非功能需求 2（崩溃/超时收敛 `unknown` 零重放）、非功能需求 3（`approval_requests` 与 `plugin_invocations` 留痕）
  - 对应设计：`design.md` §2.3.3、§4.2.3、§6.3

- [x] 3.2 实现 Device Link 扫码配对状态机、OAuth 2.1（含 `manual-auth`）回调页与两阶段插件文件传输
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 补齐三块通用连接交互能力：① `DeviceLinkManager`（5 个宿主工具驱动、PNG Data URL ≤ 70 KB 校验、固定 `sessionExpiresAt` 与递增 `challengeGeneration` 轮换围栏）；② `PluginOAuthManager`（PKCE、动态注册、手动机密客户端、独立显式 `POST /api/plugin-connections/:id/manual-auth` 手工认证路由、Packaged 宿主代管 Refresh Token、严格 CSP + `nonce` + `history.replaceState` 回调 HTML 页、手工粘贴回调 URL 零授权码回显）；③ `ConnectorFileTransfers`（`prepare`/`execute` 两阶段指纹与 `assets` SHA-256 校验、上传超时收敛 `uncertain` 绝不重放）。
  - 做完你能看到什么：扫码配对不怕二维码刷新乱序或超时绕过；OAuth 回调页防点击劫持且浏览器历史不留 `code`；大文件上传断网绝不重复上传双份。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 需求 4（验收 4.4 ～ 4.6）
    - `design.md` §3.3.2、§4.2.2
    - `docs/connectors-and-protocols.md` §3「OAuth & 配对」
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/oauth_and_device.rs`
    - `crates/botseat-server/src/middleware/auth.rs`
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：不写微信/Notion 具体平台协议（放阶段 5）。
  - 怎么算完成：
    1. Device Link 挑战轮换不延长总截止时间、旧 `sessionId` 判定为 `stale`；
    2. OAuth 回调页响应头包含严格 CSP、`Cache-Control: no-store`、`Referrer-Policy: no-referrer`，非法手工回调报错不含 `code`；
    3. 文件传输 `prepare`/`execute` 指纹变更拒斥、已发上传断连返回 `uncertain` 且不重放。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 4（`FP-073`）、非功能需求 2（写上传断连收敛 `uncertain` 零重放）、非功能需求 3（OAuth 回调与报错零授权码回显）
  - 对应设计：`design.md` §3.3.2、§4.2.2、§5.3

### 阶段检查

- [x] 3.3 阶段 3 检查点（`FP-073` 全套外交互闭环验完）
  - 状态：DONE
  - 这一步到底做什么：确认草稿审阅、扫码配对、OAuth 2.1 和受控文件传输的边界和异常路径全站稳。
  - 做完你能看到什么：`FP-073` 全部能力已可端到端联调。
  - 先依赖什么：3.1、3.2
  - 开始前先看：`requirements.md` 需求 4、`design.md` §2.3.3、§4.2.2–4.2.3
  - 主要改哪里：仅修本阶段问题
  - 怎么算完成：阶段 3 集成测试全绿。
  - 怎么验证：执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 4（`FP-073`）
  - 对应设计：`design.md` §2.3.3、§4.2.2–4.2.3、§6.3

---

## 阶段 4：Bitwarden 按次审批、外部消息服务框架与工作项同步去重（`FP-074` 基础设施）

- [x] 4.1 实现 Bitwarden / Vaultwarden 多实例校验与按次读取审批门禁（`BitwardenApprovalGate`）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 与 `botseat-computer` 实现 Bitwarden 多实例配置（5 个受保护字段、`BW_SERVER_URL` 纯 HTTPS origin 强校验、实测登录解锁同步通过才标 `ready`）、跨已连接实例只读 `SearchBitwardenItems`（零明文）、`RequestBitwardenReadApproval`（写 `approval_requests(kind = 'bitwarden_read', status = 'approval_pending', source_call_id)` 与聊天审批卡片）以及 `ReadBitwardenCredential` 服务端硬拦截（未审批/拒绝/过期/跨实例/跨项必拒，批准校验 `read_lease_digest` 放行后仅进入 Computer 私有 wrapper 与浏览器安全填充短 TTL 路径，消费后写 `status = 'consumed'` 与 `consumed_at`）。
  - 做完你能看到什么：模型怎么绕指令都偷读不到密码，必须先弹出带来源实例名的审批卡等主人点同意，且密码明文绝不出现在普通 Shell、聊天记录、日志和模型上下文里。
  - 先依赖什么：2.3、`Spec 007` 浏览器安全填充路径
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.3.4、§3.2.4、§4.2.5、§6.4
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/bitwarden.rs`（真实 Bitwarden/Vaultwarden HTTP API 客户端）
    - `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`
    - `crates/botseat-db/src/repos/spec010_plugins.rs`
    - `crates/botseat-plugins/src/url_guard.rs`（含真实 DNS 解析校验）
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：不做 Vault 写操作，不支持跳过 TLS 证书校验。
  - 当前边界与后续联调项（`R-1`）：当前支持返回明文字段的 Vault 管理 API（`/identity/connect/token` + `/api/ciphers/{id}`）及完整的服务端按次审批 / `read_lease_digest` / `bot_id`/`run_id` 强绑定与服务端短期安全填充租约存储（HTTP 响应与日志零明文）；Bitwarden `EncString` 主密码 KDF 客户端解密与 `botseat-computer` 浏览器安全填充消费端登记为后续联调任务。
  - 怎么算完成：
    1. 未审批、已拒绝、已过期、换实例、换 item 的读取全部返回 `403`；
    2. 非 HTTPS / 带路径的 `BW_SERVER_URL` 在保存阶段即拒绝；
    3. 批准后可读且全链路日志与错误输出零明文凭据。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 5（`FP-074`）、非功能需求 3（凭据加密隔离与零明文入模型/日志）
  - 对应设计：`design.md` §2.3.4、§3.2.4、§4.2.5、§6.4

- [x] 4.2 实现 Provider 无关外部消息服务框架（入站去重、媒体交换、外发租约与每日续期提醒）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` / `botseat-worker` / `botseat-computer` 基于 `Spec 002` 独立表实现完整的 Provider 无关外部消息服务：绑定管理 API（`/messaging`，落 `66 external_messaging_bindings`）、`ExternalInboundPoller`（60s PG 租约、25s 长轮询、仅准入 `direct` + `isAccountOwner`、单事务写 `68 external_message_receipts` 唯一约束 `(connection_id, provider_message_id)` 去重与异哈希冲突拒斥、20 次/30 分钟死信）、受控 Exchange 媒体流式校验与 `37 assets` 登记、`ExternalDeliveryService`（落 `69 external_outbound_deliveries`，120s 租约 + 10s 心跳、60s 调用超时、`uncertain` 永不重发）以及 `ExternalReminderService`（按用户时区每日提醒与 36h 内简短续期回复识别）。
  - 做完你能看到什么：任何实现 `messaging` 契约的聊天连接器（微信/飞书/钉钉）只要挂上来，立刻拥有不重不漏的入站、安全的媒体中转、不双发的外发保护和 24h 窗口防断连提醒。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.3.5、§3.2.3、§4.2.4、§6.5
  - 主要改哪里：
    - `crates/botseat-plugins/src/external_messaging.rs`
    - `crates/botseat-db/src/repos/spec010_plugins.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-worker/src/plugins/external_messaging.rs`
    - `crates/botseat-worker/tests/spec010_plugins_worker_pg.rs`
  - 这一步先不做什么：不写微信/飞书/钉钉具体平台协议（放阶段 5）。
  - 怎么算完成：
    1. 并发重复入站恰好写 1 条消息与 1 次唤醒；同 ID 异哈希报冲突；
    2. Exchange 越权文件名/符号链接/摘要不符全部拦截；坏附件降级占位不丢正文；
    3. 外发超时与进程崩溃租约恢复进入 `uncertain` 后永不重发；
    4. 续期提醒每日至多一次，收到 `1`/`好`/`ok` 仅续窗口不唤醒 Bot。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 6（`FP-074`）、非功能需求 1（独立非阻塞长轮询与 `< 100 ms` 扫描）、非功能需求 2（PG 租约恢复、指数退避与 `uncertain` 零重发）
  - 对应设计：`design.md` §2.3.5、§3.2.3、§4.2.4、§6.5

- [x] 4.3 实现插件工作项活动同步（`PluginWorkSyncer`）、Webhook 基址与验签、`plugin_work.changed` 事件与外发通知分发引擎
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-worker` 和 `botseat-server` 实现两套通用引擎：① `PluginWorkSyncer` + `PluginWebhookReceiver` + `GET/PUT /api/server-settings/plugin-webhook-base-url`（声明式 `workTracking` 拉取、7 态归约、`plugin_activities` 留痕、≤ 64 KiB & `±300s` HMAC-SHA256 验签、`idempotency_keys(scope, key)` 24h 去重、按 `plugin_invocations` 判 Bot 归属折叠、交接/确认窗口、动态图标 Base64 Data URL 校验、`/plugin-work/:workId/acknowledge`，并在状态变化时向 `events` 发出且供前端消费 **`plugin_work.changed`** 公开事件）；② `PluginNotificationDispatcher` + 订阅管理（基于 `35 outbox_deliveries`，4 类通知渲染、`final_only` 结算挂起、单订阅并发 1、60s 合并、同平台对话已送达抑制防双发、24h 指数退避重试与断连即时清队）。
  - 做完你能看到什么：外部编码会话（DSH-WEB/CodexHost）实时同步到活动面板与「需要我」（由 `plugin_work.changed` 驱动即时刷新）且不和 Bot 自己任务打架；11 类外发通知渠道共用一套可靠的推送和防刷屏引擎。
  - 先依赖什么：4.2、`Spec 004` 活动面板事件与推送基础
  - 开始前先看：
    - `requirements.md` 需求 7、需求 8（验收 8.2）
    - `design.md` §2.3.6、§3.2.5、§3.3.3
  - 主要改哪里：
    - `crates/botseat-plugins/src/work_tracking.rs`
    - `crates/botseat-plugins/src/notifications.rs`
    - `crates/botseat-server/src/plugins/webhooks_and_catalog.rs`
    - `crates/botseat-worker/src/plugins/work_sync.rs`
    - `crates/botseat-worker/src/plugins/notification_dispatcher.rs`
    - `crates/botseat-worker/tests/spec010_plugins_worker_pg.rs`
  - 这一步先不做什么：不写具体外部平台通知连接器（放阶段 5）。
  - 怎么算完成：
    1. 错签名、过期时间戳（>300s）、超 64 KiB 请求体全部拒斥；重复 Webhook 只处理一次；
    2. Bot 发起会话按本地调用记录折叠，外部处理后自动清除过期态，且 `plugin_work.changed` 公开事件准确发出并可被工作区消费；
    3. 通知同平台已发对话抑制生效，单订阅并发严格为 1，断开连接或停用订阅立即结束未发项。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 7、需求 8（`FP-074`）、非功能需求 1（`< 100 ms` 扫描与单订阅并发 1）、非功能需求 2（24h 指数退避）、非功能需求 3（声明式扩展与 `plugin_activities` 留痕）
  - 对应设计：`design.md` §2.3.6、§3.2.5、§3.3.3

### 阶段检查

- [x] 4.4 阶段 4 检查点（全部插件基础设施与安全门禁就绪）
  - 状态：DONE
  - 这一步到底做什么：把 Bitwarden 审批、外部消息框架、工作项同步与外发通知分发放在临时 PG17 上整跑一遍，确认无表锁冲突和状态机缺口。
  - 做完你能看到什么：宿主侧核心机制全部封板，接下来只需按清单接入 14 类具体连接器。
  - 先依赖什么：4.1、4.2、4.3
  - 开始前先看：`requirements.md` 需求 5 ～ 7、`design.md` §6.4–6.5
  - 主要改哪里：仅修本阶段问题
  - 怎么算完成：阶段 4 三组 PG17 集成测试全部通过。
  - 怎么验证：执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 5 ～ 7（`FP-074`）
  - 对应设计：`design.md` §2.3.4–2.3.6、§6.4–6.5

---

## 阶段 5：14 类核心原生连接器、`T3 Code` 个人模式集成（`FP-099`）与全套外发通知渠道落地（`FP-074`、`FP-099`）

- [x] 5.1 交付消息与通讯类核心连接器（#1 微信 iLink、#2 飞书 Bot/通知、#3 钉钉 Bot/通知/个人工作区、#4 Email）
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins/connectors/`（及配套 `plugin.json`、`skills/`、中文翻译）实现 4 大高频通讯类连接器：① 微信 iLink（二维码配对、落盘队列 500 条 / 1 GiB 背压、AES-128-ECB 媒体加解密、仅 `https://*.weixin.qq.com` 禁重定向、1800 字分片与 60s/20 条限速、本地 iLink Simulator）；② 飞书 Bot 长连接配对单聊与强加签群通知；③ 钉钉 Stream 模式 Bot、强加签群通知与 `dingtalk-workspace`（固定 `dws` 版本 SHA-256 校验与受控读写技能）；④ Email（IMAP/SMTP、`poll_new_mail`、`send_reviewed_email`、DMARC 所有者核验）。
  - 做完你能看到什么：微信、飞书、钉钉、邮箱四大高频入口全接通离线 Mock / Simulator 端到端链路，零明文凭据外泄。
  - 先依赖什么：4.4
  - 开始前先看：
    - `requirements.md` 需求 8（验收 8.1 #1–#4）
    - `docs/connectors-and-protocols.md` §1 序号 1 ～ 4
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/comm.rs`
    - `crates/botseat-plugins/tests/comm_connectors.rs`
  - 这一步先不做什么：不做非所有者外部单聊准入，不接入延后的 WhatsApp/Signal（`FP-075`）。
  - 当前边界与后续联调项（`R-2`）：Email 连接器当前为 `SMTP_GATEWAY_URL` / `IMAP_DRAFT_URL` HTTP 网关形态（经 `validate_ssrf_safe_url` 校验、DMARC/所有者核验及草稿审阅二次验真门禁）；原生 `lettre` SMTP / IMAP 协议直连登记为后续迭代项。
  - 怎么算完成：
    1. 全部包定义通过 `validate_plugin_catalog`；
    2. 微信 Simulator、Mock 飞书/钉钉与 Mock IMAP/SMTP 离线端到端测试全绿。
  - 怎么验证：
    - 执行 `cargo test -p botseat-plugins --test comm_connectors`
  - 对应需求：`requirements.md` 需求 8（`FP-074`）
  - 对应设计：`design.md` §2.3.3、§2.3.5、`docs/connectors-and-protocols.md` §1

- [x] 5.2 交付知识库、代码、智能家居、编码宿主（含 `T3 Code` 个人模式内置 `FP-099`）与地图连接器（#5 Bitwarden ～ #13 高德/OSM + #15 `T3 Code`）
  - 状态：DONE
  - 这一步到底做什么：实现其余 9 类核心连接器及用户拍板保留的个人模式内置 `T3 Code`（`FP-099`）插件包定义与测试：① Bitwarden 插件包与只读技能；② Notion Remote MCP + 上游工作流 SHA-256 清单；③ GitHub Remote MCP；④ NAS/WebDAV（RFC 4918 读写与 `destructive` 标注）；⑤ 思源笔记（笔记本/文档/日记/块/只读 SQL 防写拦截/属性视图/附件与 5 破坏性工具）；⑥ HomeAssistant（直连 REST + WebSocket 与 `_host_events_poll` 长轮询）；⑦ DSH-WEB（Remote MCP + `POST .../dsh-pair` 局域网一键配对 + `workTracking`）；⑧ CodexHost（18 Bot 工具 + 5 `_host_*` 工具 + `agentIconsPath`）；⑨ 高德（条款勾选 + 坐标转换）与 OSM 地图（免 Key）；⑩ **`T3 Code`（`t3-code`，`FP-099`）** 按原有 `plugin.json` 能力规范纳入个人模式内置插件目录（连接配置、工具发现与调用回归、企业模式默认由 `Spec 011` 阻断返回 `403 enterprise_plugin_not_authorized` 除非 Hub 显式放行）。
  - 做完你能看到什么：知识库、代码仓、NAS 文件、智能家居、外部编码代理（含 `T3 Code` 个人模式内置）与国内外地图全部注册到内置插件市场，并可通过离线 Mock 服务验证全工具 Schema 与安全护栏。
  - 先依赖什么：4.4
  - 开始前先看：
    - `requirements.md` 需求 8（验收 8.1 #5–#13 & #15、验收 8.3、8.4）
    - `docs/connectors-and-protocols.md` §1 序号 5 ～ 13 & 15
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/productivity.rs`
    - `crates/botseat-server/src/plugins/connections.rs`（DSH-WEB 一键配对 `post_dsh_pair`）
    - `crates/botseat-plugins/tests/productivity_and_dev_connectors.rs`
    - `crates/botseat-plugins/tests/t3_code_personal_mode.rs`
  - 这一步先不做什么：不内置 Google 全家桶/Linear/Slack/Granola/1Password/Plaid/Ramp（`FP-075` `DEFER`）及 X 搜索（`FP-076` `DEFER`）。
  - 怎么算完成：
    1. 思源只读 SQL 拒绝 `INSERT`/`UPDATE`/`DELETE`/`DROP`/多语句；WebDAV/思源破坏性工具均带 `destructive` 风险标注；
    2. 自建地址协议边界（公网 HTTPS / 局域网 HTTP）测试全过；DSH-WEB 一键配对与 CodexHost 5 个 `_host_*` 隐藏测试全过；
    3. `T3 Code`（`FP-099`）个人模式连接配置、工具发现、工具调用与企业模式默认阻断（`403 enterprise_plugin_not_authorized`）单测全过；
    4. 全部清单通过全目录校验且中英文翻译无缺失。
  - 怎么验证：
    - 执行 `cargo test -p botseat-plugins --test productivity_and_dev_connectors --test t3_code_personal_mode`
  - 对应需求：`requirements.md` 需求 8（`FP-074`、`FP-099`）、非功能需求 3（声明式清单扩展与密钥零明文）
  - 对应设计：`design.md` §3.3.2、`docs/connectors-and-protocols.md` §1

- [x] 5.3 交付全套单向外发通知渠道（#14 Bark / Gotify / Ntfy / PushPlus / ServerChan / SMTP / Telegram / Discord / WeCom）
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins/src/connectors/notify_shared.rs` 抽出一套共享的 Webhook 通知投递层（URL/局域网校验、脱敏、限流、状态码与 `retryable` 分类），并声明式装配 9 个独立外发通知插件包（加上 5.1 的飞书/钉钉群通知共 11 个渠道）；SMTP 复用统一限流器与结果结构；Telegram 支持可选 `http`/`https`/`socks5` 代理；ntfy/Gotify/Bark 为 `action` 类别提权；Discord 限 2,000 字符；PushPlus/ServerChan 安装步骤明示第三方转发。
  - 做完你能看到什么：11 个外发通知渠道共用一套零重复代码的投递器，配置项全加密、报错不漏 URL/Token，且一个 Bot 工具都不暴露。
  - 先依赖什么：4.3
  - 开始前先看：
    - `requirements.md` 需求 8（验收 8.1 #14、8.2、8.3）
    - `docs/connectors-and-protocols.md` §1 序号 14
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/notify_shared.rs`
    - `crates/botseat-plugins/tests/notification_connectors.rs`
  - 这一步先不做什么：不做任何渠道的双向入站或按钮审批回调。
  - 怎么算完成：
    1. 全部 11 个通知插件清单通过目录校验且 Bot 可见工具数为 0；
    2. 离线 Mock 测试覆盖正常送达、429 限流（`retryAfterSeconds`）、无效签名/密钥不可重试、自建公网明文 HTTP 拒斥与零密钥回显。
  - 怎么验证：
    - 执行 `cargo test -p botseat-plugins --test notification_connectors`
  - 对应需求：`requirements.md` 需求 8（`FP-074`）、非功能需求 2（429 退避与限流）、非功能需求 3（声明式扩展免改核心代码与零明文密钥）
  - 对应设计：`design.md` §2.3.6、`docs/connectors-and-protocols.md` §1

- [x] 5.5 实现平台级生态杠杆（Pipedream Connect + Composio 双轨、OpenAPI 3.x、智能 `LazyToolCatalog` 与读写审批矩阵）（`FP-075`，2026-12-22 新增）
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `crates/botseat-plugins/src/managed_catalog/` 实现纯 Rust `PipedreamConnector`（REST 目录/OAuth + 复用 `McpTransportRouter` 直连 `remote.mcp.pipedream.net/v3`）与 `ComposioConnector`（个人 Connect MCP + 部署级目录）；
    2. 在 `crates/botseat-plugins/src/openapi/` 实现纯 Rust OpenAPI 3.x（JSON/YAML）解析器（`$ref` 防环、≤2 MiB、自动派生 `readOnlyHint`）与防 SSRF 受控 HTTP 执行器；
    3. 在 `crates/botseat-plugins/src/lazy_catalog.rs` 实现智能 `LazyToolCatalog`（超阈值默认 20 自动切换 `catalog_search`/`catalog_load`/`catalog_execute`、Bot/运行时基于近期频次与上下文自动选择直出槽位，并支持高级选项按工具手动覆写 `Pin`/`Lazy`/`Auto`）；
    4. 实现统一 `ToolPermissionGate`：读工具默认 `Allow` 自动放行、写工具默认 `Ask` 审批（落库 `approval_requests` 并支持卡片一键切 `Allow`/`Block`），邮件/消息类继续沿用外部草稿卡；全部入口接 `EnterprisePluginPolicyHook`。
  - 做完你能看到什么：不手写任何一个海外 SaaS 胶水代码，就能通过 Pipedream/Composio 一键解锁数千个欧美 SaaS 工具，或贴一份 OpenAPI JSON 秒接任意内部系统；工具再多也不会撑爆模型上下文，高频工具自动浮出直出、用户也可在高级设置微调，且写操作默认审批防误改生产数据。
  - 先依赖什么：2.1、3.1、5.4
  - 开始前先看：
    - `docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md` §2（决议 4）
    - 本 Spec `requirements.md` 需求 9 与 `design.md` §2.3.7
  - 主要改哪里：
    - `crates/botseat-plugins/src/managed_catalog/{mod.rs,pipedream.rs,composio.rs}`
    - `crates/botseat-plugins/src/openapi/{mod.rs,parser.rs,executor.rs}`
    - `crates/botseat-plugins/src/lazy_catalog.rs`
    - `crates/botseat-plugins/src/permission_gate.rs`
    - `crates/botseat-server/src/plugins/webhooks_and_catalog.rs`
    - `crates/botseat-plugins/tests/platform_leverage_and_lazy_catalog.rs`
  - 这一步先不做什么：不做 GraphQL 连接器与公共 MCP 联邦目录搜索（已归入 `docs/` 整体迁移后二期演进）。
  - 怎么算完成：
    1. Pipedream（Mock REST + Remote MCP v3）与 Composio 双轨授权与工具调用测试全绿；
    2. OpenAPI 3.x（JSON/YAML）解析、循环 `$ref` 保护、SSRF 私网拦截与 `GET`/`POST` 自动读写分类测试全绿；
    3. `LazyToolCatalog` 超阈值折叠、自动频次/上下文选槽、手动 `Pin`/`Lazy` 覆写与单批 100 KB 预算测试全绿；
    4. 读自动放行、写默认 `Ask` 审批（含切换 `Allow`/`Block`）与企业策略拦截测试全绿。
  - 怎么验证：
    - 执行 `cargo test -p botseat-plugins --test platform_leverage_and_lazy_catalog --test security_and_connector_bin`
    - 执行 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 9（`FP-075` 承接）
  - 对应设计：`design.md` §2.3.7

### 阶段检查

- [x] 5.4 阶段 5 检查点（14 类连接器、`T3 Code` 个人模式集成与 11 类外发通知全目录验收）
  - 状态：DONE
  - 这一步到底做什么：全量运行内置插件目录生成器校验与全部连接器离线契约测试（含 `FP-099` `T3 Code` 个人模式回归），核对中英文文案和图标资源无遗漏。
  - 做完你能看到什么：14 类核心连接器与个人模式内置 `T3 Code` 齐装满员，全部遵守同一套安全与协议规范。
  - 先依赖什么：5.1、5.2、5.3
  - 开始前先看：`docs/connectors-and-protocols.md` §1
  - 主要改哪里：仅修本阶段发现的缺漏
  - 怎么算完成：`validate_plugin_catalog` 全绿，14 类连接器与 `T3 Code` 个人模式契约测试 100% 通过。
  - 怎么验证：执行 `cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 8（`FP-074`、`FP-099`）
  - 对应设计：`docs/connectors-and-protocols.md` §1

---

## 阶段 6：全链路安全黑盒验收、`T3 Code` 回归、通用 MCP 替代验证与最终封板

- [x] 6.1 运行 `Spec 010` 安全黑盒回归、`FP-099` 验证与通用 MCP 替代链路验收（覆盖 `FP-071` ～ `FP-076`、`FP-099`）
  - 状态：DONE
  - 这一步到底做什么：编写并执行语言无关/端到端黑盒验收套件，逐条对拍：恶意 ZIP 路径穿越拒装、宿主专属工具越权调用零穿透、外部草稿未审阅拒发与白名单发前二次验真、Bitwarden 未审批/过期必拒与零明文入日志、外部消息入站去重与 `uncertain` 零重发、Webhook 伪造签名拒斥与 `plugin_work.changed` 公开事件广播、企业策略禁用统一返回 `403 enterprise_plugin_not_authorized`；验证个人模式 `T3 Code`（`FP-099`）连接与工具调用端到端通过；同时针对已 `DEFER` 的 `FP-075` / `FP-076`，用自定义 MCP-JSON 导入 1 个公开免 Key Remote MCP 与 1 个本地 `stdio` 样例 MCP，证明通用替代链路开箱可用。
  - 做完你能看到什么：拿到一份可重复跑的自动化黑盒验收绿灯报告，安全底线、`FP-099` 保留项与延后替代方案全部有实测证据。
  - 先依赖什么：5.4
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §6「正确性属性」、§7「测试策略」
    - `docs/connectors-and-protocols.md` §1、§6「`FP-075`/`FP-076` 替代边界」
  - 主要改哪里：
    - `tests/blackbox/spec010_plugins_security_and_mcp.rs`
  - 这一步先不做什么：不新增任何 `FP-075`/`FP-076` 原生插件代码。
  - 怎么算完成：
    1. 6 条正确性属性黑盒用例 100% 通过；
    2. 个人模式 `T3 Code`（`FP-099`）端到端连接与工具调用回归通过；
    3. 通用 MCP-JSON 远程与本地 `stdio` 样例实连跑通 `initialize` + `tools/list` + 只读调用。
  - 怎么验证：
    - 执行 `bash scripts/test-db.sh -p botseat-daemon --test spec010_plugins_security_and_mcp`
  - 对应需求：`requirements.md` 全部功能需求（`FP-071` ～ `FP-076`、`FP-099`）与非功能需求 1 ～ 3
  - 对应设计：`design.md` §6、§7

### 最终检查

- [x] 6.2 最终检查点（`Spec 010` 交付封板）
  - 状态：DONE（第 2 轮独立复核 `864ae194-0aac-4372-926d-bf3244415dd1` 裁决 `Conditional Go`〔0 P0〕，放行项 `R-3` Bot 审批卡与留痕、`R-4` 多账号消歧、`P2-1` 原子 `jsonb_set` 及 `R-1`/`R-2`/`P2-7` 诚实边界登记已全部闭环，合入 `main` 全量联合回归通过）
  - 这一步到底做什么：逐项核对需求、设计、83 表映射、任务与验证证据，确认 `FP-071` ～ `FP-076`、`FP-099` 与非功能需求 1 ～ 3 无遗漏、延期项和替代边界已写死、全仓 `clippy` 与 `cargo deny` 均无违规。
  - 做完你能看到什么：接手施工或复核的人无需再翻历史代码，直接按本 Spec 即可无歧义交付。
  - 先依赖什么：6.1
  - 开始前先看：`README.md`、`requirements.md`、`design.md`、`tasks.md`、`docs/connectors-and-protocols.md`
  - 主要改哪里：仅同步本 Spec 文档状态与已知风险记录，不追加新需求
  - 已知边界与后续联调登记（`R-1` / `R-2` / `P2-7`）：
    1. `R-1`（Bitwarden）：当前已完成 Vault 管理 API 实连 + 按次审批/租约摘要/`bot_id` 强校验与服务端安全填充租约（HTTP 零明文）；`EncString` 主密码 KDF 客户端解密与 `botseat-computer` 浏览器安全填充消费端登记为后续联调项；
    2. `R-2`（Email）：当前为经 SSRF 校验与草稿审阅门禁保护的 `SMTP_GATEWAY_URL` / `IMAP_DRAFT_URL` HTTP 网关形态；原生 `lettre` SMTP / IMAP 协议直连登记为后续迭代项；
    3. `P2-7`（个人模式 `stdio`）：个人模式当前采用 `env_clear()` 白名单隔离单机直跑，企业模式严格禁用服务端 `stdio`（`403 enterprise_stdio_forbidden`）；`botseat-computer` 沙箱代理隔离登记为后续增强形态。
  - 怎么算完成：
    1. 下表 `FP-071` ～ `FP-076`、`FP-099` 全部追踪闭合，非功能需求 1 ～ 3 全部有对应任务与验证；
    2. `cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo deny check` 通过。
  - 怎么验证：按下方 FP 追踪总表逐条勾核
  - 对应需求：`requirements.md` 全部功能需求（需求 1 ～ 8）与非功能需求 1 ～ 3
  - 对应设计：`design.md` 全文

---

## `FP-071` ～ `FP-076`、`FP-099` 逐项追踪总表

| 编号 | 能力主题 | 裁决处置 | 对应需求 | 对应设计章节 | 对应施工任务 | 验收方式 |
| --- | --- | --- | --- | --- | --- | --- |
| `FP-071` | 插件包清单校验（路径穿越/SHA-256）、插件源/市场同步、压缩包/URL 导入与自定义 MCP-JSON 输入 | **`KEEP`** | 需求 1、需求 2 | §2.3.1、§3.2.1–3.2.2、§3.3.1、§6.1、§6.6 | 1.1、1.2、2.1、6.1 | 恶意包拒装单测 + MCP-JSON 变体/脱敏单测 + PG17 安装/草稿回滚测试 |
| `FP-072` | 宿主专属工具强隔离门禁（`events`/`drafts`/`notifications`/`messaging`/`deviceLink`）与插件事件源泛化 | **`KEEP`** | 需求 3 | §2.3.2、§3.1、§6.2、`docs §2` | 1.1、2.1、2.2、6.1 | `proptest` 零泄露属性测试 + Bot 越权调用拒斥 + 事件轮询 PG17 集成测试 |
| `FP-073` | 外部草稿审阅与提醒（`external-draft` + `connector-draft-reminder`）、设备扫码配对、OAuth 回调页/`manual-auth` 与插件文件传输 | **`KEEP`** | 需求 4 | §2.3.3、§3.3.2–3.3.3、§4.2.2–4.2.3、§6.3 | 3.1、3.2、6.1 | 未审阅绝不外发 + 白名单发前二次验真 + 挑战轮换/OAuth CSP + 两阶段文件传输集成测试 |
| `FP-074` | Bitwarden 按次审批、外部消息服务框架、工作项活动同步去重（`plugin_work.changed`）、14 类核心连接器与全套外发通知渠道 | **`KEEP`** | 需求 5、需求 6、需求 7、需求 8 | §2.3.4–2.3.6、§3.2.3–3.2.5、§4.1–4.2、§6.4–6.5、`docs §1` | 4.1、4.2、4.3、5.1、5.2、5.3、6.1 | Bitwarden 未审批必拒 + 外部消息去重/`uncertain` 零重发 + Webhook 验签折叠与 `plugin_work.changed` + 14 类连接器与 11 类通知契约测试 |
| `FP-099` | `T3 Code` 插件个人模式内置集成（按原有 `plugin.json` 能力接入；企业模式默认受 `Spec 011` 策略阻断） | **`KEEP`**（用户拍板保留） | 需求 8（验收 8.1 #15、8.4） | §1.1、§2.2、§7.3–7.4、`docs §1` | 5.2、5.4、6.1 | 个人模式 `T3 Code` 连接、工具发现/调用单测与端到端回归 + 企业模式默认阻断测试 |
| `FP-075` | 海外/长尾 SaaS 生态接入（通过平台杠杆承接，不手写单个原生插件） | **`KEEP`（2026-12-22 平台杠杆承接）** | 需求 9 | §2.3.7、§3.1 | 5.5、6.1 | Pipedream + Composio 双轨 Mock/实连 + OpenAPI 3.x 解析与 SSRF 防护 + 智能 `LazyToolCatalog` + 写操作默认 `Ask` 审批集成测试 |
| `FP-076` | X 公开搜索插件（`x-search`） | **`DEFER`** | Out of Scope | §1.1、`docs §6` | 6.1（验证通用 MCP 替代链路） | 归入二期/外部插件仓；首期由通用 MCP 与 `Spec 008` 网页工具替代 |
