# 设计文档 - 内置连接器工具补齐

状态：Active

## 1. 概述

### 1.1 目标

- 将 `botseat-plugins` 内置连接器的清单声明、JSON Schema 与协议实现完全对齐原版 `OutcomeGo`（HEAD `0f9a819b8`），彻底消灭“清单声明了但分发器未实现”的空壳工具。
- 保持单文件职责清晰，将膨胀的 `productivity.rs` 拆分为按连接器族组织的独立模块（`siyuan.rs`、`home_assistant.rs`、`codex_host.rs`、`maps.rs`），同时保留原有 `pub use` 导出与兼容性。
- 打通内置连接器的后台事件轮询（`_host_events_poll`）→ Routine 触发 → `AutomationQueueHandler` → Bot 唤醒闭环，以及 Tier 3 `FindTools` + `CallTool` 全量工具发现闭环。
- 遵循《机器人提示词与工具注入架构及新增工具开发规范》，清理无路由的延期契约（iMessage / `FindContacts`）并加上明确 `tool_unsupported` 守卫。

### 1.2 覆盖需求

- `requirements.md` 需求 1（SiYuan 40 工具）
- `requirements.md` 需求 2（Home Assistant 24+1 工具与事件桥）
- `requirements.md` 需求 3（CodexHost 26+5 工具双模式与工作追踪）
- `requirements.md` 需求 4（Amap / OpenStreetMap 3+3 工具）
- `requirements.md` 需求 5（WeChat / Feishu Bot / DingTalk Bot 工具补齐）
- `requirements.md` 需求 6（事件驱动 Routine 唤醒与 Tier 3 插件发现）
- `requirements.md` 需求 7（延期工具契约剔除与 `tool_unsupported` 守卫）

### 1.3 技术约束

- 后端：Rust workspace（`botseat-core`、`botseat-plugins`、`botseat-worker`、`botseat-server`），单向分层依赖。
- 网络与协议：`reqwest`（已启用 `json`、`multipart`、`stream`、`rustls-tls`）、`tokio-tungstenite`（已纳入 workspace 依赖，引入至 `botseat-plugins` 用于 Home Assistant WebSocket 客户端）。
- 数据库：PostgreSQL 17，所有集成测试经 `bash scripts/test-db.sh` 在一次性临时容器运行，零表结构变更。
- 提示词与工具架构：严禁向顶层 `tools` 动态追加插件工具，严禁向 Layer 0/1 注入动态状态。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Catalog["catalog.rs\n内置连接器清单 + 完整 JSON Schema"]
    Dispatcher["dispatcher.rs\n统一分发 + 有状态运行实例注册表"]
    SiYuan["connectors/siyuan.rs\n40 工具 + SQL 词法守卫 + Multipart"]
    HA["connectors/home_assistant.rs\n24+1 工具 + REST/WS + EventBridge"]
    Codex["connectors/codex_host.rs\n26+5 工具 + RemoteWeb/ExternalClient"]
    Maps["connectors/maps.rs\nAmap(3) + OSM(3) + 坐标/营业时间"]
    Comm["connectors/comm.rs\nWeChat / Feishu / DingTalk 完整分发"]
    Bridge["botseat-worker::runtime_bridge\nBuiltinConnectorTransport + Tier 3 全量发现"]
    Poller["PluginEventPoller -> AutomationQueueHandler -> BotRunExecutor"]

    Catalog --> Dispatcher
    Dispatcher --> SiYuan
    Dispatcher --> HA
    Dispatcher --> Codex
    Dispatcher --> Maps
    Dispatcher --> Comm
    Bridge --> Dispatcher
    Bridge --> Poller
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-plugins/src/connectors/siyuan.rs` | SiYuan 40 工具声明、词法级只读 SQL 守卫、内核 HTTP JSON 与 Multipart 客户端 | `(tool_name, args, config)` | JSON 工具结果 / `CoreError` |
| `crates/botseat-plugins/src/connectors/home_assistant.rs` | HA 24+1 工具声明、REST+WS 客户端、三档权限与高风险域策略、进程内按连接缓存的 `HaEventBridge` | `(tool_name, args, config, conn_key)` | JSON 工具结果 / 图片块 / 事件批次 |
| `crates/botseat-plugins/src/connectors/codex_host.rs` | CodexHost 26+5 工具声明、登录链接解析、Remote Web 与 External Client 双模式客户端、`resolveThreadRef`、NDJSON 事件流与工作追踪适配 | `(tool_name, args, config)` | JSON 工具结果 / 事件批次 / 工作会话 |
| `crates/botseat-plugins/src/connectors/maps.rs` | Amap（`/v5/place/text`、`/v5/place/around`、`/v5/direction/*` + GCJ-02/WGS-84）与 OSM（Photon、Nominatim + `opening_hours` + 1req/s 限速、Valhalla） | `(tool_name, args, config)` | 标准化 WGS-84 地点与 GeoJSON 路线 |
| `crates/botseat-plugins/src/connectors/comm.rs` | WeChat / Feishu / DingTalk 真实鉴权、状态查询、`list_peers`、`list_chats`、配对与收发实现 | `(tool_name, args, config, injected_peers)` | 结构化 JSON 响应 |
| `crates/botseat-plugins/src/connectors/catalog.rs` | 统一引用各连接器模块导出的精确 `Vec<PluginToolDef>`，更新 CodexHost 可选 `CODEXHOST_LOGIN_LINK` 字段与中英文文案 | 静态定义 + locale overlay | 完整 `PluginManifest` 列表 |
| `crates/botseat-plugins/src/connectors/dispatcher.rs` | 100% 覆盖清单声明工具的分发入口与有状态连接器上下文封装 | `(plugin_key, tool_name, args, values, secrets)` | `Result<Value, CoreError>` |
| `crates/botseat-worker/src/plugins/runtime_bridge.rs` | `BuiltinConnectorTransport` 接入周期事件/工作同步；`dynamic_plugin_namespaces` 全量暴露已授权插件工具到 Tier 3 | DB 连接与凭据 | 事件轮询、工作同步与 Tier 3 命名空间 |
| `crates/botseat-worker/src/plugins/event_poller.rs` & `spec005/routines.rs` | 兼容原版事件格式，写入 `routine_executions` + `automation` 队列，`AutomationQueueHandler` 执行 `plugin_event_routine` 唤醒 Bot | 轮询事件批次 | `routine_executions` + Bot Routine 轮次 |
| `crates/botseat-core/src/tool_contracts.rs` & `loop_runner.rs` | 维护 `DEFERRED_UNSUPPORTED_TOOLS`，剔除静态资产中无路由的延期契约，并在 `FindTools`/`CallTool`/Server 拦截返回 `tool_unsupported` | 工具查询/调用请求 | 显式 `tool_unsupported` 错误 |

### 2.3 关键流程

#### 2.3.1 内置连接器事件驱动唤醒 Bot 流程

1. `Spec010BackgroundCoordinator::run_periodic_pass` 遍历所有 `Ready` 连接。
2. 若存在 HTTP `MCP_URL` 则使用 `HttpMcpClient`；否则构造 `BuiltinConnectorTransport`（携带 `connection_id`、`runtime_generation`、`values`、`secrets`），按需路由至 `dispatch_builtin_connector_tool`。
3. `PluginEventPoller::poll_connection_once` 获取 60s 租约，调用 `events.poll_tool`（如 `_host_events_poll`），解析 `{ events, cursor | nextCursor }`（事件同时兼容 `kind` / `eventType`、`text` / `payload`）。
4. 对每条匹配启用中 `event` Routine 的事件：强制覆盖 `source`/`plugin`/`account`/`connectionId`，命名空间化 `eventId`，转义 `<` 包裹在 `<plugin_event>` 块中，在同一事务中插入 `routine_executions` 记录（`status = 'queued'`）并投递 `JobQueueName::Automation`（含 `kind = "plugin_event_routine"`、`routineId`、`executionId`、`eventId`、`promptBlock`、`eventPayload`）。
5. `AutomationQueueHandler::handle` 同时消费 `"routine_execution"` 与 `"plugin_event_routine"`，获取 `automation:<routineId>` 租约，调用 `BotRunExecutor::execute_routine_turn` 真正唤醒 Bot。

#### 2.3.2 真实对话 Tier 3 插件调用流程

1. 用户连接插件（`POST /api/plugin-connections/:id/connect`）时，服务端将 `catalog.rs` 声明的完整 `PluginToolDef`（含 `inputSchema` 与 `host_only` 标记）经 `filter_bot_visible_tools` 过滤后写入 `config.tool_snapshot`。
2. `DaemonBotRunExecutor` 构建对话轮次时，调用 `DbPluginToolBridge::dynamic_plugin_namespaces`，从已就绪授权连接的全量工具（跳过 `LazyToolCatalog` 的 20 工具截断）组装 Tier 3 `PluginDynamicNamespace`，渲染到冻结 Layer 1 `<dynamic_tool_catalog>`。
3. 模型先调 `FindTools(namespace="siyuan", ...)` 获取完整参数 Schema，再经 `CallTool(namespace="siyuan", toolName="...", arguments={...})` 调用，穿透 `ToolPermissionGate`（读放行、写审批）、幂等审计记录与 `dispatch_builtin_connector_tool` 执行真实协议请求。

## 3. 组件和接口

### 3.1 SiYuan Note（40 工具）

覆盖需求：需求 1

- **系统与笔记本（6）**：`get_system_info`、`list_notebooks`、`get_notebook_conf`、`create_notebook`、`manage_notebook`、`remove_notebook`
- **文档与日记（9）**：`list_docs`、`resolve_doc_path`、`get_doc_markdown`、`create_doc`、`rename_doc`、`move_docs`、`remove_doc`、`get_daily_note`、`create_or_append_daily_note`
- **块操作（9）**：`get_block`、`get_child_blocks`、`insert_block`、`append_block`、`prepend_block`、`update_block`、`move_block`、`set_block_fold`、`delete_block`
- **搜索/SQL/标签/反链/属性（6）**：`search_blocks`、`query_sql`、`list_tags`、`get_backlinks`、`get_block_attrs`、`set_block_attrs`
- **属性视图数据库（6）**：`search_attribute_views`、`get_attribute_view`、`add_attribute_view_rows`、`set_attribute_view_cells`、`add_attribute_view_column`、`remove_attribute_view_items`
- **附件资源（4）**：`upload_asset`、`list_assets`、`rename_asset`、`remove_unused_asset`
- **SQL 守卫**：词法扫描器拒绝 `--` 与 `/* */` 注释、多语句 `;`、所有写/DDL 关键字，仅允许 `SELECT` / `WITH ... SELECT`，并保证顶层 `LIMIT <= maxRows`（默认 100，最大 500）。

### 3.2 Home Assistant（24 Bot 工具 + 1 宿主工具）

覆盖需求：需求 2、需求 6

- **只读与诊断（12）**：`ha_system_info`、`ha_search_entities`、`ha_list_topology`、`ha_get_states`、`ha_list_services`、`ha_get_history`、`ha_get_logbook`、`ha_get_statistics`、`ha_get_traces`、`ha_get_error_log`、`ha_render_template`、`ha_get_camera_snapshot`
- **控制与监听（3）**：`ha_control_device`、`ha_call_service`、`ha_watch_manage`
- **管理与仪表盘（9）**：`ha_list_automations_scripts_scenes`、`ha_get_config_item`、`ha_save_automation`、`ha_save_script`、`ha_save_scene`、`ha_manage_helper`、`ha_manage_organization`、`ha_get_dashboard`、`ha_save_dashboard`
- **宿主专属（1）**：`_host_events_poll`
- **有状态事件桥**：按 `(base_url, token_sha, watch_rules_hash)` 在进程内维护 `HaEventBridge` 实例，后台异步维持 WebSocket 连接（`/api/websocket`：`auth_required` -> `auth` -> `auth_ok` -> `subscribe_events` `state_changed` & `automation_triggered`），将命中监听规则且通过冷却窗口的事件写入环形缓冲区（上限 500 条），供 `_host_events_poll` 消费；同时支持 `ha_watch_manage` 运行时增删监听规则。
- **权限矩阵**：严格遵循 `OutcomeGo/packages/plugins/home-assistant/connector/policy.ts`（`read_only` < `device_control` < `admin`；默认阻断 `lock`/`alarm_control_panel`/`siren` 与 `device_control` 下的管理域）。

### 3.3 CodexHost（26 Bot 工具 + 5 宿主工具）

覆盖需求：需求 3、需求 6

- **Bot 可见工具（26）**：`host_list`、`host_info`、`project_list`、`harness_list`、`harness_inspect`、`delegate_start`、`thread_list`、`thread_read`、`thread_wait`、`thread_send`、`thread_answer`、`thread_cancel`、`thread_file_read`、`thread_export`、`thread_watch`、`thread_unwatch`、`thread_watches`、`events_poll`、`group_list`、`group_read`、`group_post`、`group_memory_read`、`group_memory_update`、`role_list`、`workspace_files_list`、`workspace_file_read`
- **宿主专属工具（5）**：`_host_events_poll`、`_host_work_scopes`、`_host_work_sessions`、`_host_work_questions`、`_host_work_history`
- **配置字段兼容**：在 `catalog.rs` 保留现有 `CODEXHOST_BASE_URL` / `CODEXHOST_CLIENT_TOKEN` / `TRACKED_PATH_PREFIXES` / `EXCLUDED_WORKSPACES`（改为非强制必填以便支持登录链接），并新增 `CODEXHOST_LOGIN_LINK` 字段及对应中英文 locale 词条。
- **双模式路由**：
  - `remote-web`：`#token=` 非 `chc_` 前缀或非 `chc_` Token -> `/api/peer/v1/manifest`、`/api/peer/v1/delegation`、`/api/ch/v1/rpc`、`/api/ch/v1/events`（NDJSON）、`/api/peer/v1/workspace-files/{rpc,search,download}`。
  - `external-client`：`chc_` 前缀 Token -> `/v1/*` 全部 JSON POST 端点。
- **刻意差异说明**：`thread_export` 在 `remote-web` 模式按原版规范返回明确 `UNSUPPORTED` 错误（引导改用 `thread_read(view='messages')`）；`role_list` / `workspace_files_list` / `workspace_file_read` 在 `external-client` 模式按原版规范返回明确 `UNSUPPORTED` 错误。

### 3.4 Amap 与 OpenStreetMap（3 + 3 工具）

覆盖需求：需求 4

- 工具名对齐原版：`SearchPlaces`、`SearchNearbyPlaces`、`RoutePlaces`。
- **Amap**：
  - `SearchPlaces` -> `GET /v5/place/text`
  - `SearchNearbyPlaces` -> `GET /v5/place/around`（输入 WGS-84 转 GCJ-02，返回结果转回 WGS-84，附距离计算与排序）
  - `RoutePlaces` -> `GET /v5/direction/{walking,driving,bicycling}`（多停靠点分段求和、polyline 解析与坐标回转 WGS-84，返回标准 GeoJSON `LineString`）
- **OpenStreetMap**：
  - `SearchPlaces` -> `GET {OPENSTREETMAP_GEOCODER_URL | https://photon.komoot.io/api/}`（兼容测试覆写 `OSM_NOMINATIM_BASE` / `OPENSTREETMAP_GEOCODER_URL`）
  - `SearchNearbyPlaces` -> `GET {OPENSTREETMAP_NEARBY_URL | https://nominatim.openstreetmap.org/search}`（内置 1100ms 速率锁、`opening_hours` 解析）
  - `RoutePlaces` -> `POST {OPENSTREETMAP_ROUTER_URL | https://valhalla1.openstreetmap.de/route}`

### 3.5 WeChat / Feishu Bot / DingTalk Bot

覆盖需求：需求 5

- `wechat`：补齐 `connection_status`、`list_peers`、`device_link_{start,finish,status,cancel,remove}`、`poll_messages`、`deliver_message`。
- `feishu-bot`：补齐 `connection_status`、`list_peers`、`list_chats`（新增至清单并对齐原版）、`deliver_message`、`deliver_notification`、`poll_messages`、`poll_feishu_events`，调用时获取 `tenant_access_token` 并严格校验 HTTP 状态与 `code == 0`。
- `dingtalk-bot`：补齐 `connection_status`、`list_peers`、`deliver_message`、`deliver_notification`、`poll_messages`、`poll_dingtalk_events`，调用时获取 `x-acs-dingtalk-access-token` 并严格校验 HTTP 状态、错误码及 `invalidStaffIdList` / `flowControlledStaffIdList`。
- 飞书/钉钉入站接收为已知限制（见需求 5.5），`connection_status` 如实返回 `receiving: false`。
- `list_peers` 数据源：当经 `DbPluginToolBridge` 或服务端调用时，自动查询当前 `connection_id` 对应的 `external_channel_mappings` 并注入上下文；独立 `botseat-connector` CLI 进程运行时读取配置/状态目录，统一按 `ExternalListPeersResult { peers, nextAfterPeerId }` 排序与分页返回。

### 3.6 延期工具契约守卫（`FP-093` / `FP-094`）

覆盖需求：需求 7

- 在 `botseat-core::tool_contracts` 定义常量 `DEFERRED_UNSUPPORTED_TOOLS`：
  `ChatItems`、`CheckIMessagePermissions`、`FetchIMessageAttachment`、`FindContacts`、`FindIMessageChats`、`IMessageActivity`、`ReadIMessages`、`SearchIMessages`、`SendIMessage`。
- 更新 `scripts/sync-tool-contracts.mjs` 跳过上述已延期契约并重新生成 `crates/botseat-core/assets/tool_contracts.json`（保留 107 项有效契约，校验跨时区 SHA-256 一致）。
- 在 `DynamicToolCatalog::handle_find_tools`、`NativeAgentLoop::dispatch_tool_readonly_or_standard` 与 `botseat-server/src/spec005/internal_tools.rs` 显式拦截 `DEFERRED_UNSUPPORTED_TOOLS`，返回 `CoreError::unavailable("tool_unsupported", ...)` / `{ ok: false, unsupported: true, code: "tool_unsupported", ... }`。

## 4. 数据与状态模型

### 4.1 持久化与运行时状态

- 不新增或修改 PostgreSQL 17 数据库表结构（保持 83 表规范）。
- `plugin_connections.config.tool_snapshot` 在 `connect_connection` 时自动刷新为当前清单全部 Bot 可见工具及其完整 `inputSchema`。
- 进程内轻量化状态缓存（用于 HA WebSocket `HaEventBridge` 实时事件缓冲与冷却去抖）使用 `Mutex` + `BTreeMap` 按连接指纹隔离，并在配置/令牌变更时自动重建。

## 5. 错误处理

### 5.1 统一错误映射

- 参数校验失败：`CoreError::validation("invalid_args" | "siyuan_sql_forbidden" | "amap_terms_not_accepted", ...)`
- 权限/策略拦截：`CoreError::forbidden("ha_policy_denied" | "ha_guardrail_blocked" | "codexhost_forbidden", ...)`
- 明确不支持能力：`CoreError::unavailable("tool_unsupported" | "connector_tool_unsupported", ...)`
- 上游认证失败：`CoreError::unauthorized("siyuan_auth_error" | "ha_unauthorized" | "codexhost_unauthorized", ...)`
- 上游网络/超时/服务异常：`CoreError::unavailable("*_api_error", 脱敏后的消息)`

## 6. 正确性属性

### 6.1 属性 1：清单与分发 100% 闭环

*对于任何* 目标内置连接器（`siyuan`、`home-assistant`、`codex-host`、`amap`、`openstreetmap`、`wechat`、`feishu-bot`、`dingtalk-bot`）在 `catalog.rs` 声明的每一个工具，调用 `dispatch_builtin_connector_tool` 都绝不会返回 `plugin_tool_not_found`。

**验证需求：** 需求 1–5

### 6.2 属性 2：宿主工具零泄露

*对于任何* 连接器，`filter_bot_visible_tools` 与 `DbPluginToolBridge::dynamic_plugin_namespaces` 输出的 Bot 可见工具集合绝不包含任何 `_host_*` 或 manifest 宿主工具。

**验证需求：** 需求 2、需求 3、需求 6

### 6.3 属性 3：前缀缓存稳定性不变

*对于任何* 启用了多个大型内置连接器的对话，同一 Compaction Epoch 内顶层 `tools` 数组的 SHA-256 与冻结 Layer 1 保持 100% 字节恒定，且 `DEFERRED_UNSUPPORTED_TOOLS` 永不出现在 `<dynamic_tool_catalog>` 或 `FindTools` 搜索结果中。

**验证需求：** 需求 6、需求 7

## 7. 测试策略

### 7.1 单元测试与 Mock 协议 E2E（`crates/botseat-plugins/tests/`）

- 全量清单-分发一致性断言测试（覆盖全部目标连接器每一个声明工具）。
- SiYuan 40 工具 Mock HTTP + SQL 词法守卫 + Multipart 上传测试。
- Home Assistant 24+1 工具 Mock HTTP + Mock WebSocket（`axum::extract::ws`）+ 3 档策略 + `HaEventBridge` 实时事件推送与冷却去抖测试。
- CodexHost 26+5 工具 Mock `remote-web`（含 NDJSON `/api/ch/v1/events` 与 `workspace-files`）及 `external-client` 双模式测试。
- Amap（3 工具 + GCJ-02/WGS-84）与 OpenStreetMap（3 工具 + `opening_hours`）Mock 协议测试。
- WeChat / Feishu / DingTalk 全部声明工具 Mock 测试。

### 7.2 PG17 集成测试（`bash scripts/test-db.sh`）

- `botseat-worker`：`Spec010BackgroundCoordinator` 轮询内置 HA / CodexHost `_host_events_poll` → `PluginEventPoller` → `AutomationQueueHandler` → `BotRunExecutor` 唤醒 Bot 端到端 PG17 测试；Tier 3 `FindTools` + `CallTool` 发现并调用 SiYuan 40 工具测试；`DEFERRED_UNSUPPORTED_TOOLS` 拦截与前缀稳定性回归测试（`spec004_2_prefix_and_parity`）。
- `botseat-server`：服务端内部工具路由 Parity 回归测试（`spec004_2_tools_and_scheduling`）与连接测试/调用测试。

### 7.3 真实环境端到端验收

- 使用真实 SiYuan、Home Assistant、CodexHost 实例（由用户提供端点与凭据）配置连接并在真实对话中让 Bot 经 `FindTools` + `CallTool` 调用各连接器工具族；同时验证免 Key 的真实 OpenStreetMap 调用。
- 若某实例无法提供端点或凭据，在验收记录中如实标记 `BLOCKED`，绝不伪造通过。

## 8. 风险与待确认项

### 8.1 风险

- **已有连接快照过期**：升级前已连接并保存旧版 `tool_snapshot`（例如旧版 SiYuan 11 工具）的数据库记录，在重新连接（`POST /api/plugin-connections/:id/connect`）或 `DbPluginToolBridge` 加载内置连接器工具时需自动同步最新清单，避免旧快照遮蔽新工具。缓解措施：在 `DbPluginToolBridge::load_catalog_and_gate` 对内置无 `MCP_URL` 连接优先以最新 `catalog.rs` 声明作为权威工具源（与 `connect_connection` 保持一致）。
- **外部服务网络依赖**：真实 SiYuan / Home Assistant / CodexHost 实例的可达性与凭据取决于用户环境。

### 8.2 待确认项

- 真实 SiYuan、Home Assistant、CodexHost 实例的端点地址与访问令牌（将在自动化测试与代码复核完成后向用户索取以开展真实对话验收）。
