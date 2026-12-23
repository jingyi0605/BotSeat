# 任务清单 - 网盘插件宿主 API、权限控制与对话文件选择器（人话版）

状态：Draft（第 2 版，已按复核意见重排为「先建权限边界、再开放存储能力、全面交付 7 种连接器」的 7 阶段路线）

## 这份文档是干什么的

这份任务清单严格遵循安全优先的落地顺序：先定统一存储契约与第三方协议，再把全入口「默认拒绝」权限闭环焊死，再升级 WebDAV 参考实现、打通主人导入与聊天附件真实内容消费、做前端多选浏览器与插件权限 UI、全面交付其余 6 种内置网盘/NAS 连接器，最后做实机业务验收与独立 Agent 复核闭环。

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
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：统一存储契约与第三方 MCP 宿主协议

- [x] 1.1 在 `botseat-core` 定义网盘标准数据模型、安全路径规范化、结构化目录范围与纯函数权限评估器
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 新增 `storage` 模块，定义 `StorageRoot`、`StorageEntry`、`StorageListResult`、`StorageScope`、`StoragePermission`、`StorageBotGrant`；实现放行正常文件名的 `normalize_storage_relative_path` 以及默认拒绝、支持跨卷 `allowed_scopes` 绑定与 `research_readonly` 降级的纯函数 `evaluate_storage_bot_access`。
  - 做完你能看到什么：全工作区共享一套零网络/零数据库依赖的网盘领域模型和权限评估核心。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §3.2.2「统一浏览与传输模型」、§6.1–6.3
  - 主要改哪里：
    - `crates/botseat-core/src/storage/mod.rs`（新建）
    - `crates/botseat-core/src/lib.rs`
  - 这一步先不做什么：不写 HTTP 客户端、SQL 或前端代码。
  - 怎么算完成：
    1. `normalize_storage_relative_path` 放行 `.env`、`node_modules`、`credentials.json`、中文与冒号，拦截 `..`、空字节与控制字符；
    2. `evaluate_storage_bot_access` 单元测试覆盖默认拒绝、跨卷 `(rootId, path/folderId)` 绑定不串权、`/doc` vs `/docs` 边界、`overwrite=true` 需 `delete`、`research_readonly` 降级、`require_write_approval` 决策与所有权不一致拒绝。
  - 怎么验证：
    - `cargo test -p botseat-core storage`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2、1.4；需求 2 / 验收 2.1–2.6
  - 对应设计：`design.md` §3.2.2、§6.1–6.3

- [x] 1.2 在 `botseat-plugins` 扩展 `ConnectorStorageDef`、宿主隔离、`StorageProvider` trait 与完整 `ExternalMcpStorageAdapter`
  - 状态：DONE
  - 这一步到底做什么：在 `PluginConnectorDef` 新增 `storage: Option<ConnectorStorageDef>`（同步维护全部构造点）；将全部 `storage` 宿主工具（含 `resolveAncestorsTool`）加入 `host_gate.rs`；定义 `StorageProvider` trait 与 `StorageFileTransferSource`（流 / 预签名 URL / ≤ 4 MiB Base64）；实现覆盖浏览、搜索、缩略图、祖先解析、下载、上传、建目录、移动与删除的 `ExternalMcpStorageAdapter`；同步产出第三方 MCP 宿主协议示例文档。
  - 做完你能看到什么：内置连接器和第三方 HTTP/Stdio MCP 插件都具备完整可执行、可验证的标准宿主协议。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.1–1.3、非功能需求 1.2
    - `design.md` §3.2.1、§3.2.2、§3.3.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/manifest.rs`
    - `crates/botseat-plugins/src/host_gate.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/tests/manifest_and_gate_tests.rs`
    - `crates/botseat-server/src/plugins/lifecycle.rs`（同步 `PluginConnectorDef` 字面量）
    - `crates/botseat-plugins/src/storage/mod.rs`（新建）
    - `crates/botseat-plugins/src/storage/external_mcp.rs`（新建）
    - `crates/botseat-plugins/src/lib.rs`
    - `specs/017-网盘插件文件访问与对话选择器/docs/20261223-第三方MCP网盘宿主协议示例.md`（新建）
  - 这一步先不做什么：暂不实现具体云盘/NAS 协议客户端。
  - 怎么算完成：
    1. Manifest 校验单连接器限 1 个 `storage` 定义、必填工具非空、宿主角色不冲突；
    2. `ExternalMcpStorageAdapter` 覆盖读写删与祖先解析，Base64 回退严格限制原始 ≤ 4 MiB，下载 URL 经 `url_guard` 校验且脱敏不落日志；
    3. 协议示例文档完整可对照实现第三方插件。
  - 怎么验证：
    - `cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.3；非功能需求 1.2、3.2
  - 对应设计：`design.md` §3.2.1–3.2.2、§3.3.1

### 阶段检查

- [x] 1.3 阶段 1 检查点（核心契约与第三方协议站稳）
  - 状态：DONE
  - 这一步到底做什么：确认 `botseat-core` 与 `botseat-plugins` 契约编译、格式、clippy 与单测全部通过。
  - 做完你能看到什么：所有后续权限层、连接器与前端都建立在稳定的契约基座上。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md` 需求 1、`design.md` §3.2–3.3.1
  - 主要改哪里：阶段 1 相关文件
  - 这一步先不做什么：不提前开放未受权限保护的网盘调用。
  - 怎么算完成：
    1. `cargo fmt --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 通过；
    2. `cargo test -p botseat-core -p botseat-plugins` 全绿。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test -p botseat-core -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §3.2.1–3.2.2、§3.3.1

---

## 阶段 2：先建立「默认拒绝」全入口权限边界与审批闭环

- [x] 2.1 新增 PG17 迁移 `0005_plugin_storage_bot_grants.sql` 与 `Spec010PluginRepo` 授权仓储
  - 状态：DONE
  - 这一步到底做什么：新建 `plugin_storage_bot_grants` 表（`allowed_scopes JSONB` + 复合主键 + 双向 `ON DELETE CASCADE` + 权限/JSON 数组检查约束）；在 `crates/botseat-db/src/repos/spec010_plugins.rs` 实现按连接/按 Bot 查询、全量替换、单机器人更新、清权（用于改地址/换账号）以及带 `bot_id` 校验的存储审批消费方法。
  - 做完你能看到什么：机器人网盘授权具备强约束、防跨卷串权、并发安全且自动清理孤儿的持久层。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3 / 验收 3.4–3.5
    - `design.md` §3.2.3、§4.1
  - 主要改哪里：
    - `crates/botseat-db/migrations/0005_plugin_storage_bot_grants.sql`（新建）
    - `crates/botseat-db/src/repos/spec010_plugins.rs`
  - 这一步先不做什么：不在 `plugin_connections.config` JSONB 冗余存授权副本。
  - 怎么算完成：
    1. 迁移可顺利应用，非法权限或非数组 `allowed_scopes` 被数据库约束拒绝；
    2. 删除 `bots` 或 `plugin_connections` 自动级联删除授权行；
    3. 审批消费强校验 `owner_user_id`、`bot_id`、`connection_id`、`tool_name`、`args_hash`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-db --all-targets`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4–3.5
  - 对应设计：`design.md` §3.2.3、§4.1

- [x] 2.2 在 `botseat-server` 实现 `StorageExecutionService` 并统一接管双 HTTP `/invoke`、内部调用与审批闭环
  - 状态：DONE
  - 这一步到底做什么：新建 `storage_service.rs` 作为所有网盘执行的唯一收口——包含有效 `ConnectorStorageDef` 解析（自动合并存量安装缺失的新 `storage` 定义）、旧 `webdav_*` 工具名映射拦截、权威运行上下文校验（`get_authoritative_run_context`）、所有权三方一致校验（`connection.ownerUserId == grant.owner_user_id == bot.owner_user_id`）、`evaluate_storage_bot_access` 鉴权、`storage_bot_write` 审批创建与批准后复核恢复执行；同时接入 `POST /api/plugin-connections/{id}/invoke`、企业 `POST /api/plugins/{plugin_key}/invoke` 及 `POST /api/internal/tools/call`（`StorageExecute`）；并在企业建连写入权威 `ownerUserId`、改配置目标地址时显式清权、在 `GET /api/plugins` 返回真实 `enterpriseLocked`。
  - 做完你能看到什么：无论从个人 HTTP、企业 HTTP 还是 Worker 内部发起网盘工具调用，全都经过同一道默认拒绝权限与审批闸门，不存在任何旁路。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 6、需求 8
    - `design.md` §2.3.2、§2.3.4、§3.3.4、§3.3.6、§4.1、§5.1–5.2
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/storage_service.rs`（新建）
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-server/src/enterprise/plugin_routes.rs`
    - `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`
    - `crates/botseat-server/src/plugins/lifecycle.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
  - 这一步先不做什么：暂不开放主人浏览/导入 HTTP 路由（留到阶段 4）。
  - 怎么算完成：
    1. 个人 `/invoke`、企业 `/invoke`、内部 `StorageExecute` 三入口对未授权、缺 `bot_id`、越权路径、旧 `webdav_*` 直调均返回 `403 storage_access_denied`（带 `error.details.reasonCode`）；
    2. 审批通过时仅当授权未撤销才执行，勾选「不再审批」仅更新该 `(connection_id, bot_id)` 的 `require_write_approval = false`；
    3. 审批关闭后（`require_write_approval = false`）不被旧默认 `Ask` 门禁二次拦截；
    4. 修改存储目标地址时自动清空该连接旧授权。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1–2.6；需求 6 / 验收 6.1、6.3、6.4；需求 8 / 验收 8.1–8.3
  - 对应设计：`design.md` §2.3.2、§2.3.4、§3.3.4、§3.3.6、§4.1

- [x] 2.3 在 `botseat-worker` 为 `DbPluginToolBridge` 绑定全部 5 条生产路径的权威身份并接入发现过滤与内部转发
  - 状态：DONE
  - 这一步到底做什么：给 `DbPluginToolBridge` 注入 `bot_id: Option<Uuid>`、`research_readonly: bool` 与内部工具调用地址/令牌，覆盖全部 3 处生产构造点对应的 5 条路径（Bot 对话、子代理、Routine、Outcome、Native Turn）及 `spec010_plugins_worker_pg.rs` 的 3 处测试构造点；在 `SubagentTurnRequest` 补充只读子代理标记传递；发现层按已授权连接集合隐藏未授权网盘并合成标准 `storage_*` 工具（同时隐藏旧 `webdav_*`）；执行层统一转发至 Server `StorageExecute`（零 `botseat-server` crate 依赖）。
  - 做完你能看到什么：Worker 运行时彻底落实「未授权不可见、无有效 `bot_id` 自动禁网盘、多账号发现与执行同源过滤、子代理继承且只读降级」。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.1–2.6
    - `design.md` §2.3.2「Worker 5 条生产执行路径与权威身份表」、§6.1
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/spec005/executor.rs`
    - `crates/botseat-worker/src/outcome/daemon_executor.rs`
    - `crates/botseat-worker/src/turn_worker.rs`
    - `crates/botseat-worker/tests/spec010_plugins_worker_pg.rs`
  - 这一步先不做什么：不改变非 `storage` 插件或零工具子代理、Outcome 规划阶段的既有行为。
  - 怎么算完成：
    1. 未授权 Bot 的 `visible_plugin_tools`/`catalog_search`/`catalog_load` 均看不到网盘工具；
    2. Routine/Outcome 缺少有效 `bot_id` 时仅禁网盘，非存储插件正常；
    3. `research_readonly` 子代理在发现层与执行层均最多保留 `list`/`read`；
    4. 多账号仅授权 1 个时不会在执行期要求在未授权账号间二选一。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --all-targets`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1–2.6
  - 对应设计：`design.md` §2.3.2、§6.1

- [x] 2.4 实现服务端机器人权限配置接口 `GET/PUT/PATCH /api/plugin-connections/{id}/storage/bot-access`
  - 状态：DONE
  - 这一步到底做什么：在 `storage_routes.rs` 实现读取、全量替换（`PUT`）与单机器人增量更新（`PATCH .../{botId}`）接口，校验连接所有者、企业策略、目标 `botId` 归属当前用户且 `active`、`allowedScopes` 合法性与连接是否支持 `scopedDirectoryGrant`。
  - 做完你能看到什么：权限管理后端 API 完备，支持单机器人增量更新避免并发覆盖。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.3–3.4、需求 8 / 验收 8.1
    - `design.md` §3.3.5
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/storage_routes.rs`（新建）
    - `crates/botseat-server/src/plugins/mod.rs`
  - 这一步先不做什么：暂不实现 `roots`/`entries`/`import` 浏览导入接口（留到阶段 4）。
  - 怎么算完成：
    1. 非 `storage` 连接返回 `400 storage_not_supported`；
    2. 他人 Bot 或停用 Bot 被拒绝；
    3. 授予 `read` 自动包含 `list`，空权限删除该机器人行；
    4. `PUT` 全量替换与 `PATCH` 单机器人增量行为均经集成测试验证。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.3–3.4；需求 8 / 验收 8.1
  - 对应设计：`design.md` §3.3.5

### 阶段检查

- [x] 2.5 阶段 2 检查点（默认拒绝权限闭环站稳）
  - 状态：DONE
  - 这一步到底做什么：全量验证阶段 1–2 的权限表、双 HTTP 入口、Worker 5 条路径与审批消费逻辑全部通过临时 PG17 集成测试。
  - 做完你能看到什么：在对外开放任何网盘浏览或导入之前，权限防线已全部闭合。
  - 先依赖什么：2.1、2.2、2.3、2.4
  - 开始前先看：`requirements.md` 需求 2、需求 3、需求 6、需求 8
  - 主要改哪里：阶段 2 相关文件
  - 这一步先不做什么：不提前写前端。
  - 怎么算完成：
    1. `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings` 通过；
    2. 全量 PG17 集成测试覆盖 `botseat-db`、`botseat-server`、`botseat-worker` 全绿。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test -p botseat-core -p botseat-plugins && bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 6、需求 8
  - 对应设计：`design.md` §2.3.2、§2.3.4、§6.1–6.3

---

## 阶段 3：完成 `webdav-nas` 完整参考实现（含飞牛/群晖 WebDAV 预设）

- [x] 3.1 升级 `webdav-nas` 为首个完整 `StorageProvider` 参考实现并修复连接探测与 `WEBDAV_ROOT_PATH`
  - 状态：DONE
  - 这一步到底做什么：引入宽松许可 `quick-xml`（MIT）实现命名空间感知 `PROPFIND` XML 解析（覆盖群晖/飞牛/Nextcloud/Apache 响应格式与中文 URL 编码）；在 `WebDavClient` 中改用 `normalize_storage_relative_path`、真正生效 `WEBDAV_ROOT_PATH` 逻辑根、补齐流式 `GET`、`PUT`/`MKCOL`/`MOVE`/`DELETE`；升级 `connections.rs` 使 `webdav-nas` 的 `connect`/`test` 执行真实根目录 `PROPFIND` 探测；在 `catalog.rs` 补全 `ConnectorStorageDef` 与飞牛/群晖 WebDAV 配置引导，同步 `dispatcher.rs`。
  - 做完你能看到什么：第一个真实可用的 NAS/WebDAV 存储连接器跑通浏览、流式读写、目录白名单与存量凭据免重配升级。
  - 先依赖什么：2.5
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.4、需求 7 / 验收 7.2、需求 8 / 验收 8.3
    - `design.md` §3.4、§8.1
  - 主要改哪里：
    - `crates/botseat-plugins/Cargo.toml`
    - `crates/botseat-plugins/src/connectors/productivity.rs`
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/storage/webdav.rs`（新建）
    - `crates/botseat-server/src/plugins/connections.rs`
  - 这一步先不做什么：暂不实现其他 6 种内置连接器（阶段 6 统一交付）。
  - 怎么算完成：
    1. `cargo deny check` 通过；
    2. 真实 Mock WebDAV 集成测试覆盖多 XML 方言、中文路径、`.env`/含冒号文件名、`WEBDAV_ROOT_PATH`、错误凭据拒绝与存量安装自动升级。
  - 怎么验证：
    - `cargo deny check && cargo test -p botseat-plugins webdav && bash scripts/test-db.sh -p botseat-server -p botseat-worker --all-targets`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.4；需求 7 / 验收 7.2；需求 8 / 验收 8.3
  - 对应设计：`design.md` §3.4、§8.1

### 阶段检查

- [x] 3.2 阶段 3 检查点（WebDAV 端到端协议与权限联动验证）
  - 状态：DONE
  - 这一步到底做什么：在临时 PG17 + 本地 Mock WebDAV 环境下验证「存量连接免重配升级 -> 默认拒绝 -> 授权只读与路径白名单 -> 越权目录拦截 -> 写删审批闭环」完整后端链路。
  - 做完你能看到什么：参考实现与权限网关完全咬合，可作为后续 6 种连接器与前端的标准样板。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md` 需求 2、需求 7 / 验收 7.2、需求 8 / 验收 8.3
  - 主要改哪里：阶段 3 相关测试文件
  - 这一步先不做什么：不提前写前端组件。
  - 怎么算完成：
    1. 全部 Rust 检查、deny 检查与三 crate PG17 集成测试通过。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check && bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets`
  - 对应需求：`requirements.md` 需求 2、需求 7 / 验收 7.2、需求 8 / 验收 8.3
  - 对应设计：`design.md` §3.4、§7.2

---

## 阶段 4：打通主人浏览导入、纯附件发送与机器人读取聊天附件真实内容

- [x] 4.1 实现主人浏览、缩略图代理、流式导入路由与 `/api/plugins/composer` 扩展
  - 状态：DONE
  - 这一步到底做什么：在 `storage_routes.rs` 补齐 `roots`、`entries`、`thumbnail` 与 `import`（支持 `clientItemId` + `(rootId, itemId)` 映射、默认并发 3、聊天层独立 25 MiB/200 MiB 流式计数限额、去重保留本次选中文件名、上游鉴权失效返回 HTTP `424`）；在 `lifecycle.rs` 扩展 `GET /api/plugins/composer` 返回 `storageConnections`。
  - 做完你能看到什么：后端已完整支撑对话框多源网盘菜单与多选流式导入。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.1–4.2、非功能需求 1.2、2.1
    - `design.md` §2.3.1、§3.3.2、§3.3.3、§5.1、§5.3
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/storage_routes.rs`
    - `crates/botseat-server/src/plugins/lifecycle.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
  - 这一步先不做什么：暂不写前端模态框 UI。
  - 怎么算完成：
    1. 批量导入支持部分成功/部分失败明细返回，超 25 MiB（普通）/ 200 MiB（视频）中止并清理临时文件；
    2. 跨卷同名文件可通过 `(clientItemId, rootId, itemId)` 精确对应，且去重不覆盖本次显示名；
    3. 缩略图响应携带严格安全头。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1–4.2；非功能需求 1.2、2.1
  - 对应设计：`design.md` §2.3.1、§3.3.2–3.3.3、§5.1

- [x] 4.2 支持纯附件消息发送并实现机器人受控读取聊天附件工具 `ReadChannelAttachment`
  - 状态：DONE
  - 这一步到底做什么：更新 `spec005/channels.rs` 允许 `content` 为空但 `metadata.attachments` 包含至少 1 个已存在有效 `sha256` 的消息发送（拒绝空数组或伪造 SHA-256，兼容旧客户端文件名占位）；在 `spec005/internal_tools.rs` 与 `botseat-worker/src/spec005/internal_tool_bridge.rs` 新增受控工具 `ReadChannelAttachment`（严格绑定当前 `channel_id` 消息附件或该 `bot_id` 的 `library_entries`，支持文本/代码、PDF/DOCX/XLSX 文本提取、图片视觉预览，不依赖网盘自主授权）。
  - 做完你能看到什么：无论用户手动上传本地文件还是从网盘附加文件（哪怕不打字直接发），机器人都能真正读懂文件内容并准确作答，同时不能越权读取其他频道或网盘未附加文件。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.7、需求 4 / 验收 4.4–4.5
    - `design.md` §2.3.1、§3.3.7、§6.4
  - 主要改哪里：
    - `crates/botseat-server/src/spec005/channels.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
    - `crates/botseat-server/Cargo.toml`（如引入宽松许可 PDF/Office 文本提取依赖，须通过 `cargo deny check`）
  - 这一步先不做什么：不在 `ReadChannelAttachment` 中绕过频道/Bot 归属校验读取任意全局 SHA-256。
  - 怎么算完成：
    1. 纯附件合法消息落库成功，空附件数组或不存在 SHA-256 返回 `400`；
    2. `ReadChannelAttachment` 可读取当前对话附加的 TXT/MD/PDF/DOCX/XLSX/图片，尝试读取其他频道或他人资产返回 `403`/`404`；
    3. 未获网盘授权的机器人可读取主人手动附加的网盘文件，但仍无法调用网盘工具。
  - 怎么验证：
    - `cargo deny check && bash scripts/test-db.sh -p botseat-server -p botseat-worker --all-targets`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.7；需求 4 / 验收 4.4–4.5
  - 对应设计：`design.md` §2.3.1、§3.3.7、§6.4

- [x] 4.3 扩展前端 API 客户端、能力标准化与 `DurableSendScheduler` 严格联合类型
  - 状态：DONE
  - 这一步到底做什么：在 `types.ts`、`api-client.ts` 中接入 `getPluginsComposer`、网盘 `roots`/`entries`/`thumbnail`/`import`/`bot-access` 与审批 `approveApprovalRequest`/`denyApprovalRequest` 接口；扩展 `normalizeConnectorSummary` 透传 `storage` 能力与 `enterpriseLocked`；调整 `sendChannelMessage` 允许保留真实空正文发送纯附件；重构 `DurableSendScheduler` 与 `IncomingAttachmentFile` 为 `local | preuploaded` 严格联合类型（不伪造空字符串 `stagingId`）。
  - 做完你能看到什么：前端 API 与发送队列层彻底打通本地+网盘混合附件、离线恢复与审批提交。
  - 先依赖什么：4.2
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.3–4.4、需求 6 / 验收 6.2
    - `design.md` §3.3.2、§4.2、§5.3
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/stores/durable-send.ts`
    - `apps/desktop/src/test/phase-3.test.tsx`
    - `apps/desktop/src/test/storage-durable-send.test.ts`（新建）
  - 这一步先不做什么：暂不修改 `ChatView` 或 `ConnectionPanel` 界面。
  - 怎么算完成：
    1. 混合附件（本地 + 预上传）入队、离线重试、重启恢复、取消清理均不误调 Tauri UUID `durableSendDiscardStaged`；
    2. HTTP `424 storage_auth_expired` 绝不触发 `onUnauthorized` 清理会话。
  - 怎么验证：
    - `cd apps/desktop && pnpm typecheck && pnpm test src/test/phase-3.test.tsx src/test/storage-durable-send.test.ts`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.3–4.4；需求 6 / 验收 6.2；非功能需求 2.3
  - 对应设计：`design.md` §4.2、§5.3

### 阶段检查

- [x] 4.4 阶段 4 检查点（导入与真实附件内容消费站稳）
  - 状态：DONE
  - 这一步到底做什么：验证服务端导入、纯附件消息、`ReadChannelAttachment` 与前端发送队列层全部通过测试。
  - 做完你能看到什么：前后端数据主干全面贯通，可以专注交付高体验 UI。
  - 先依赖什么：4.1、4.2、4.3
  - 开始前先看：`requirements.md` 需求 4、`design.md` §2.3.1、§4.2
  - 主要改哪里：阶段 4 相关文件
  - 这一步先不做什么：不提前接入云盘 OAuth 连接器。
  - 怎么算完成：
    1. 后端三 crate PG17 测试与前端队列单测全绿。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets && (cd apps/desktop && pnpm typecheck && pnpm test src/test/phase-3.test.tsx src/test/storage-durable-send.test.ts)`
  - 对应需求：`requirements.md` 需求 4
  - 对应设计：`design.md` §2.3.1、§3.3.3、§3.3.7、§4.2

---

## 阶段 5：对话框多源菜单、标准多选文件浏览器、插件授权 UI 与审批卡片

- [x] 5.1 升级 `ChatView` 回形针多源菜单、`WorkspaceShell` 跳转联动与 `ChatCards` 审批卡片
  - 状态：DONE
  - 这一步到底做什么：将 `ChatView` 回形针升级为液态玻璃 `DropdownMenu`（本地文件 + 已就绪网盘连接列表 + 「管理网盘插件…」）；在 `WorkspaceShell.tsx` 接通跳转 `PluginsView(initialView="category:storage")` 并在关闭后刷新 `composer` 网盘列表；更新待发附件芯片按 `byteSize` 展示并区分来源；在 `ChatCards.tsx` 补齐 `plugin-tool-write` 审批卡片渲染与批准/不再审批/拒绝按钮提交。
  - 做完你能看到什么：对话框具备完整的多源附件入口与网盘写删审批交互闭环。
  - 先依赖什么：4.4
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.1、需求 6 / 验收 6.2、需求 8 / 验收 8.4
    - `design.md` §2.3.1、§2.3.4
  - 主要改哪里：
    - `apps/desktop/src/features/chat/ChatView.tsx`
    - `apps/desktop/src/features/chat/ChatCards.tsx`
    - `apps/desktop/src/app/WorkspaceShell.tsx`
    - `apps/desktop/src/i18n/`
    - `apps/desktop/src/test/features-2-2.test.tsx`
    - `apps/desktop/src/test/presentation-and-cards.test.tsx`
  - 这一步先不做什么：不在 `ChatView` 内联文件浏览器弹窗本体。
  - 怎么算完成：
    1. 无网盘时保留本地上传与引导；多账号清晰展示 `accountLabel`；
    2. 审批卡片三种操作完整调用后端并更新卡片状态。
  - 怎么验证：
    - `cd apps/desktop && pnpm test src/test/features-2-2.test.tsx src/test/presentation-and-cards.test.tsx`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1；需求 6 / 验收 6.2；需求 8 / 验收 8.4
  - 对应设计：`design.md` §2.3.1、§2.3.4

- [x] 5.2 实现可复用标准多选文件浏览器模态框 `RemoteFilePickerModal`（文件多选 + 选目录双模式）
  - 状态：DONE
  - 这一步到底做什么：基于 `Modal` 实现 `RemoteFilePickerModal` 与 `useStorageBrowser`，支持 `mode="files"`（跨目录/跨卷多选、已选清单展开/剔除、超额/超限禁用提示、在线文档 `exportFormats` 切换、导入中/取消/部分失败重试、断线与 `424` 重授权引导，以及按能力渐进启用搜索/排序/网格/缩略图/`Shift+Click`）与 `mode="folders"`（输出 `StorageScope[]`），并挂载到 `ChatView`。
  - 做完你能看到什么：所有网盘共享一套体验一致、液态玻璃风格的多选文件浏览器与目录选择器。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md` 需求 5 / 验收 5.1–5.6
    - `design.md` §2.3.1、§3.1、§4.2、§5.3
  - 主要改哪里：
    - `apps/desktop/src/features/storage/RemoteFilePickerModal.tsx`（新建）
    - `apps/desktop/src/features/storage/useStorageBrowser.ts`（新建）
    - `apps/desktop/src/features/chat/ChatView.tsx`
    - `apps/desktop/src/i18n/`
    - `apps/desktop/src/test/remote-file-picker.test.tsx`（新建）
  - 这一步先不做什么：不实现网盘内重命名、删除或在线编辑。
  - 怎么算完成：
    1. 跨卷/跨目录多选键按 `(connectionId, rootId, itemId)` 准确无冲突；
    2. `mode="folders"` 正确返回 `StorageScope[]`；
    3. `424 storage_auth_expired` 引导重授权且不登出。
  - 怎么验证：
    - `cd apps/desktop && pnpm test src/test/remote-file-picker.test.tsx`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1–5.6
  - 对应设计：`design.md` §2.3.1、§3.1、§4.2

- [x] 5.3 在 `ConnectionPanel` 嵌入独立的 `StorageAccessBlock` 机器人权限管理区
  - 状态：DONE
  - 这一步到底做什么：在 `PluginsView` 将 `bots` 传入 `ConnectionPanel`，新增 `StorageAccessBlock.tsx`（仅在连接器具备 `storage` 能力时渲染），展示「默认拒绝」提示、逐机器人快捷档位 + 原子权限勾选 + 「写删需主人审批」开关 + 调用 `RemoteFilePickerModal(mode="folders")` 点选跨卷 `allowedScopes`（不支持 `scopedDirectoryGrant` 时置灰说明），调用 `PATCH`/`PUT` 保存并即时生效，企业锁定态呈只读。
  - 做完你能看到什么：用户在插件中心每个网盘连接卡片下即可精细管理允许哪些机器人访问、有什么权限以及可访问哪些目录。
  - 先依赖什么：2.4、5.2
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.1–3.4、需求 8 / 验收 8.1
    - `design.md` §2.3.3、§3.3.5
  - 主要改哪里：
    - `apps/desktop/src/features/plugins/StorageAccessBlock.tsx`（新建）
    - `apps/desktop/src/features/plugins/ConnectionPanel.tsx`
    - `apps/desktop/src/features/workspace/PluginsView.tsx`
    - `apps/desktop/src/i18n/`
    - `apps/desktop/src/test/plugin-connections.test.tsx`
  - 这一步先不做什么：不在非网盘插件卡片展示该区块。
  - 怎么算完成：
    1. 默认全部机器人显示无权限；
    2. 支持通过 `RemoteFilePickerModal(mode="folders")` 配置多卷 `allowedScopes`；
    3. 企业 `enterpriseLocked` 连接呈现只读态。
  - 怎么验证：
    - `cd apps/desktop && pnpm test src/test/plugin-connections.test.tsx`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1–3.4；需求 8 / 验收 8.1
  - 对应设计：`design.md` §2.3.3

### 阶段检查

- [x] 5.4 阶段 5 检查点（完整前端闭环与一期主干验证）
  - 状态：DONE
  - 这一步到底做什么：验证前端类型检查、生产构建与全量单测，并结合 WebDAV 跑通从配置 -> 授权 -> 浏览器多选 -> 附件问答 -> 写删审批的完整端到端链路。
  - 做完你能看到什么：标准化底座、前端体验与权限闭环已完全成型，随后只需复用同一底座接入剩余 6 种连接器。
  - 先依赖什么：5.1、5.2、5.3
  - 开始前先看：`requirements.md` 需求 1–6
  - 主要改哪里：阶段 5 相关文件
  - 这一步先不做什么：不提前混合阶段 6 新协议实现。
  - 怎么算完成：
    1. `cd apps/desktop && pnpm typecheck && pnpm build && pnpm test` 全部通过；
    2. 后端全量测试通过。
  - 怎么验证：
    - `cd apps/desktop && pnpm typecheck && pnpm build && pnpm test`
  - 对应需求：`requirements.md` 需求 3、需求 4、需求 5、需求 6
  - 对应设计：`design.md` §2.3.1–2.3.4

---

## 阶段 6：OAuth 2.1 串行续期与其余 6 种内置网盘/NAS 连接器全面交付

- [x] 6.1 统一 OAuth 2.1 凭据结构并实现按 `connection_id` 串行自动刷新器
  - 状态：DONE
  - 这一步到底做什么：改造 `oauth_and_device.rs`，在 OAuth 交换完成时持久化 `config.oauthMeta`（`tokenEndpoint`/`clientId`/`scope`）并统一写入加密凭据 `{ oauth: { accessToken, refreshToken, expiresAt } }`（向后兼容旧手工与交换格式、保留未轮换 `refresh_token`）；在 `PluginServerState` 实现按 `connection_id` 加锁的 `ensure_fresh_oauth_access_token`（终态错误置 `NeedsAuth` 并返回 HTTP `424 storage_auth_expired`，普通网络/5xx/429 不改连接状态）；同时处理 OAuth 重新授权切换账号主体时清空旧 `plugin_storage_bot_grants`。
  - 做完你能看到什么：Google Drive 与 OneDrive 拥有并发安全、长期稳定、绝不误触发 BotSeat 登出的 OAuth 基础设施。
  - 先依赖什么：2.5
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.1、非功能需求 2.2–2.3
    - `design.md` §3.3.8、§4.1、§5.3
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/oauth_and_device.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
    - `crates/botseat-server/src/plugins/storage_service.rs`
  - 这一步先不做什么：不改动 OAuth 回调页面既有严格 CSP 策略。
  - 怎么算完成：
    1. 并发 5 个请求遇过期令牌仅向上游发 1 次刷新请求；
    2. 终态 `invalid_grant` 返回 HTTP `424 storage_auth_expired`，普通 `503` 不改 `Ready` 状态；
    3. 重新授权切换账号时自动清空旧授权。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.1；非功能需求 2.2–2.3
  - 对应设计：`design.md` §3.3.8、§4.1

- [x] 6.2 实现内置云盘连接器：`google-drive` 与 `onedrive`
  - 状态：DONE
  - 这一步到底做什么：实现 `GoogleDriveStorageProvider`（Drive v3：My Drive/Shared Drives/Shared with me 多根、`pageToken` 分页、搜索、缩略图、`parents` 祖先解析、Docs/Sheets/Slides `exportFormats` 导出与流式读写）与 `OneDriveStorageProvider`（Graph v1.0：多驱动器、`@odata.nextLink` 分页、搜索、缩略图、`parentReference` 祖先解析、`@microsoft.graph.downloadUrl` 流式读写）；注册到 `catalog.rs` `storage` 分类与前端图标表。
  - 做完你能看到什么：Google Drive 和 OneDrive 开箱即用接入对话框多选文件浏览器与按机器人权限控制。
  - 先依赖什么：5.4、6.1
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.3
    - `design.md` §3.4、§8.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/storage/google_drive.rs`（新建）
    - `crates/botseat-plugins/src/storage/onedrive.rs`（新建）
    - `crates/botseat-plugins/src/storage/mod.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `apps/desktop/src/features/plugins/pluginIcons.ts`
  - 这一步先不做什么：不硬编码私有 OAuth 密钥，允许用户配置自有 Client ID。
  - 怎么算完成：
    1. Mock Drive v3 与 Mock Graph API 完整通过浏览、分页、搜索、缩略图、在线文档导出、祖先归属校验与流式读写测试；
    2. 前端无需新增任何特判代码即可浏览、导入与配置权限。
  - 怎么验证：
    - `cargo test -p botseat-plugins google_drive && cargo test -p botseat-plugins onedrive && bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.3
  - 对应设计：`design.md` §3.4

- [x] 6.3 实现内置 NAS 专用连接器：`synology-nas` 与 `fnos-nas`
  - 状态：DONE
  - 这一步到底做什么：实现 `SynologyStorageProvider`（DSM FileStation WebAPI：`SYNO.API.Auth` 会话与可选 OTP、`SYNO.FileStation.List` 共享文件夹多根与分页、搜索、缩略图、流式下载/上传/建目录/移动/删除）与 `FnosStorageProvider`（飞牛 fnOS 专用简化连接器，支持共享根目录配置、连接探测与流式读写），注册到 `catalog.rs` `storage` 分类与前端图标表。
  - 做完你能看到什么：群晖和飞牛用户可直接在插件中心选择专属插件卡片完成内网连接与授权。
  - 先依赖什么：5.4
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.4
    - `design.md` §3.4
  - 主要改哪里：
    - `crates/botseat-plugins/src/storage/synology.rs`（新建）
    - `crates/botseat-plugins/src/storage/fnos.rs`（新建）
    - `crates/botseat-plugins/src/storage/mod.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `apps/desktop/src/features/plugins/pluginIcons.ts`
  - 这一步先不做什么：不耦合未公开且无文档保障的私有固件内部接口。
  - 怎么算完成：
    1. Mock FileStation 与 fnOS 测试覆盖共享枚举、路径白名单、缩略图与流式读写；
    2. 内网地址放行正常，所有会话 SID/密码严格脱敏。
  - 怎么验证：
    - `cargo test -p botseat-plugins synology && cargo test -p botseat-plugins fnos && bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.4
  - 对应设计：`design.md` §3.4

- [x] 6.4 实现局域网文件协议连接器：`smb-nas` 与 `nfs-nas`（含 Host Bridge 挂载卷通道）
  - 状态：DONE
  - 这一步到底做什么：筛选并引入通过 `cargo deny check` 的 crates.io 宽松许可纯 Rust SMB2/3 客户端实现 `SmbStorageProvider`（枚举共享卷、浏览目录、流式读写）；实现 `NfsStorageProvider` 双通道——① 宽松许可用户态 NFSv3 客户端直连局域网导出，② 在 `botseat-core/src/host_bridge` 与 `botseat-host-bridge` 扩展受控本机已挂载目录浏览/流式读写协议，解决非特权 Docker 与 NFSv4 场景；注册到 `catalog.rs` 与前端图标表。
  - 做完你能看到什么：局域网 SMB/NFS 共享目录完整接入统一网盘体系，且全套依赖严格合规。
  - 先依赖什么：5.4
  - 开始前先看：
    - `requirements.md` 需求 7 / 验收 7.5、需求 8 / 验收 8.1
    - `design.md` §1.3、§3.4、§8.1
  - 主要改哪里：
    - `crates/botseat-plugins/Cargo.toml`
    - `crates/botseat-plugins/src/storage/smb.rs`（新建）
    - `crates/botseat-plugins/src/storage/nfs.rs`（新建）
    - `crates/botseat-plugins/src/storage/mod.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-core/src/host_bridge/`（扩展受控挂载浏览契约）
    - `crates/botseat-host-bridge/src/`（实现本机授权挂载目录浏览与流式读取）
    - `apps/desktop/src/features/plugins/pluginIcons.ts`
  - 这一步先不做什么：不在非特权容器内调用需要 root 权限的系统 `mount` 命令。
  - 怎么算完成：
    1. `cargo deny check` 通过，零违规许可；
    2. 一次性 Samba 容器测试通过 SMB 共享枚举、目录浏览、权限白名单与流式读写；
    3. NFS 用户态通道与 Host Bridge 通道均通过集成测试，且在企业空间严格受策略钩子管控。
  - 怎么验证：
    - `cargo deny check && cargo test -p botseat-plugins smb && cargo test -p botseat-plugins nfs && bash scripts/test-db.sh -p botseat-server --all-targets`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.5；需求 8 / 验收 8.1
  - 对应设计：`design.md` §3.4、§8.1

### 阶段检查

- [x] 6.5 阶段 6 检查点（7 种连接器全量工程验证）
  - 状态：DONE
  - 这一步到底做什么：确认 7 种内置连接器 + 第三方 MCP 适配器全部编译、deny 审计、格式化、clippy、全量 PG17 与前端构建测试通过。
  - 做完你能看到什么：全部代码与自动化测试达到全面交付标准，进入实机验收。
  - 先依赖什么：6.1、6.2、6.3、6.4
  - 开始前先看：`requirements.md` 全部需求
  - 主要改哪里：全工作区
  - 这一步先不做什么：不跳过任何连接器检查。
  - 怎么算完成：
    1. Rust 全量 fmt/clippy/deny/core+plugins 单测 + 三 crate PG17 集成测试全绿；
    2. 桌面端 `pnpm typecheck && pnpm build && pnpm test` 全绿。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check && cargo test -p botseat-core -p botseat-plugins && bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets && (cd apps/desktop && pnpm typecheck && pnpm build && pnpm test)`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §3.4、§7.1–7.2

---

## 阶段 7：端到端实机业务验收与独立 Agent 复核闭环

- [x] 7.1 真实环境全链路业务验收（覆盖上传、随机正文问答、默认拒绝、权限控制、审批卡片与 7 种连接器）
  - 状态：DONE
  - 这一步到底做什么：按项目「业务验收优先」原则，产出带日期中文命名的验收清单并逐项在真实运行环境执行端到端验收，记录实机证据（截图/日志/耗时/审计脱敏检查/旧连接升级验证），外部账号或硬件缺失的项如实标 `PENDING` 与前置条件。
  - 做完你能看到什么：经实机验证的完整业务交付报告。
  - 先依赖什么：6.5
  - 开始前先看：
    - `requirements.md` 全部需求、非功能需求 1–3 与成功定义
    - `design.md` §7.3、§7.4
  - 主要改哪里：
    - `specs/017-网盘插件文件访问与对话选择器/docs/20261223-端到端业务验收清单.md`（新建）
    - `specs/017-网盘插件文件访问与对话选择器/docs/20261223-实机验收与复核记录.md`（新建）
  - 这一步先不做什么：严禁以单测替代实机验证或伪造外部账号验收通过。
  - 怎么算完成：
    1. 回形针本地上传 + 网盘多选附加 + 纯附件发送 + 预览 + 资料空间索引 + 机器人准确复述附件内随机测试句子全部实机通过；
    2. 机器人默认拒绝（未授权不可见且调不动）+ 插件内配置只读/跨卷目录白名单/越权拦截 + 写删审批卡片批准恢复与拒绝中止全部实机通过；
    3. 7 种连接器逐一记录实机或一次性容器验证结果；非功能耗时、流式内存与脱敏日志记录齐全；非存储插件与企业策略零回归。
  - 怎么验证：
    - 按 `docs/20261223-端到端业务验收清单.md` 逐项回放并归档至 `docs/20261223-实机验收与复核记录.md`。
  - 对应需求：`requirements.md` 全部需求与非功能需求
  - 对应设计：`design.md` §7.3、§7.4

- [x] 7.2 委派独立 Agent 进行实现复核并完成整改（最多 2 轮闭环）
  - 状态：DONE
  - 这一步到底做什么：遵循项目规则，委派独立复核 Agent 对照 `requirements.md`、`design.md`、实际代码、测试与实机验收记录进行复核，完成整改与全量回归验证（最多 2 轮）。
  - 做完你能看到什么：经过独立视角审计与整改的高可靠交付成果。
  - 先依赖什么：7.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`、`docs/20261223-实机验收与复核记录.md`
  - 主要改哪里：按复核意见定点整改的相关文件
  - 这一步先不做什么：不新增超出本 Spec 范围的无关需求。
  - 怎么算完成：
    1. 完成独立 Agent 复核并归档结论；
    2. 所有严重与重要问题整改完毕且全量工程检查全绿。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check && cargo test -p botseat-core -p botseat-plugins && bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker --all-targets && (cd apps/desktop && pnpm typecheck && pnpm build && pnpm test)`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

- [x] 7.3 最终检查点与 Spec 状态收口
  - 状态：DONE
  - 这一步到底做什么：核对需求、设计、任务、验收记录与复核结论逐项对齐，回写所有已完成任务为 `状态：DONE` 与 `[x]`，确认未包含任何私有 Hub 内容或调试密钥。
  - 做完你能看到什么：Spec 017 完整闭环、文档与代码完全一致。
  - 先依赖什么：7.2
  - 开始前先看：`README.md`、`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：`specs/017-网盘插件文件访问与对话选择器/` 下文档
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 全部已完成任务已回写 `状态：DONE` 与 `[x]`；
    2. `spec_check.py` 检查 0 error；
    3. 实机验收与独立复核结论已归档至 `docs/`。
  - 怎么验证：
    - `python3 -I /Volumes/MacData/Users/jackson/.gemini/config/skills/spec-review/scripts/spec_check.py specs/017-网盘插件文件访问与对话选择器 --repo .`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
