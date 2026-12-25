# 需求文档 - 内置连接器工具补齐

状态：Active

## 简介

在与原版 `OutcomeGo`（HEAD `0f9a819b8`）对账后发现，`botseat-rs` 的内置连接器清单（`crates/botseat-plugins/src/connectors/catalog.rs`）与分发实现（`crates/botseat-plugins/src/connectors/dispatcher.rs`）存在大量未实现的工具声明，调用时返回 `plugin_tool_not_found` 或 `connector_runtime_unavailable`；同时内置事件连接器的后台轮询、Routine 唤醒和 Tier 3 插件发现链路存在断层，且已延期的 iMessage 与通讯录工具契约仍滞留在静态契约包中。

本 Spec 旨在补齐核心内置连接器的完整工具集、打通事件驱动 Routine 唤醒与 Tier 3 发现执行闭环，并确保任何已声明工具零空路由、任何延期工具不可误发现且有明确 `unsupported` 提示。

## 术语表

- **System**：BotSeat（`botseat-rs`）后端、Worker 与 `botseat-plugins` 运行时。
- **清单与分发一致性（Manifest-Dispatcher Parity）**：`catalog.rs` 中任一内置连接器声明的所有工具（含 Bot 可见工具与宿主专属工具），在 `dispatcher.rs` 均存在真实可执行实现，且参数 Schema、工具名与返回语义对齐原版 `OutcomeGo`。
- **Tier 3 动态工具目录**：遵循《机器人提示词与工具注入架构及新增工具开发规范》，插件/MCP 工具统一归入冻结 Layer 1 `<dynamic_tool_catalog>`，通过 `FindTools` + `CallTool` 按需加载与调用，绝不改写顶层 `tools`。
- **宿主专属工具（Host-Only Tools）**：以 `_host_*` 或 manifest 声明在 `events` / `messaging` / `notifications` / `device_link` / `work_tracking` 中的工具，严禁向 Bot 暴露。

## 范围说明

### In Scope

- **SiYuan Note（`siyuan`）**：完整实现原版 40 个工具（系统与笔记本 6、文档与日记 9、块操作 9、搜索/只读 SQL/标签/反链/属性 6、属性视图数据库 6、附件资源 4），完整 JSON Schema 与只读 SQL 词法守卫。
- **Home Assistant（`home-assistant`）**：完整实现原版 24 个 Bot 工具 + 1 个宿主事件轮询工具（`_host_events_poll`），包含 REST + 原生 WebSocket 客户端、三档权限策略（`read_only`/`device_control`/`admin`）、高风险域拦截与实时监听规则桥接。
- **CodexHost（`codex-host`）**：完整实现原版 26 个 Bot 工具 + 5 个宿主工具（`_host_events_poll`、`_host_work_scopes`、`_host_work_sessions`、`_host_work_questions`、`_host_work_history`），同时支持 `remote-web`（`CODEXHOST_LOGIN_LINK` / Bearer）与 `external-client`（`CODEXHOST_BASE_URL` + `chc_*`）双模式。
- **高德地图（`amap`）与 OpenStreetMap（`openstreetmap`）**：对齐原版 3 工具契约（`SearchPlaces`、`SearchNearbyPlaces`、`RoutePlaces`），覆盖 GCJ-02/WGS-84 双向坐标转换、Photon/Nominatim/Valhalla 调用与营业时间解析。
- **外部消息连接器（`wechat`、`feishu-bot`、`dingtalk-bot`）**：补齐清单声明的 `connection_status`、`list_peers`（以及飞书 `list_chats`、设备配对与宿主消息/事件/通知工具）真实分发实现，零 `plugin_tool_not_found`。
- **事件驱动连接器与 Routine 唤醒闭环**：修复 `Spec010BackgroundCoordinator` 跳过无 `MCP_URL` 内置连接器的问题、兼容原版 `{ events, cursor }` 与 `kind` 字段、修复 `AutomationQueueHandler` 忽略 `plugin_event_routine` 任务导致无法唤醒 Bot 的缺陷，并修复 Tier 3 `dynamic_plugin_namespaces` 在单插件工具数超过 20 时被 `LazyToolCatalog` 折叠丢失工具的问题。
- **无路由延期契约清理与守卫（`FP-093` / `FP-094`）**：将 8 个 iMessage 工具与 `FindContacts` 从静态契约中剔除并在 `FindTools`/`CallTool` 与服务端内部工具入口返回显式 `tool_unsupported`。

### Out of Scope

- **Email（`email`）** 原生 IMAP/SMTP 协议改造（独立 Spec）。
- **DingTalk Workspace（`dingtalk-workspace` / `dws`）** 独立实现（独立 Spec）。
- **Bitwarden（`bitwarden`）** EncString KDF 解密与浏览器安全填充（独立 Spec）。

## 需求

### 需求 1：SiYuan Note 完整 40 工具对齐

**用户故事：** 作为使用思源笔记的用户，我希望 Bot 能够完整读写笔记本、文档、日记、块、属性视图数据库、反链/标签/只读 SQL 与附件资源，以便在真实对话中管理我的知识库。

#### 验收标准

1. WHEN 查看 `siyuan` 内置清单 THEN System SHALL 声明与原版 `OutcomeGo` 一致的 40 个工具名、风险分级（Read/Write/Destructive）与完整 `inputSchema`。
2. WHEN 调用任意 SiYuan 工具 THEN System SHALL 通过 `Authorization: Token <SIYUAN_API_TOKEN>` 请求对应思源内核 HTTP API（含 `upload_asset` 的 `multipart/form-data` 上传与 25 MB 上限校验），并正确校验思源 `{ code, msg, data }` 响应信封与脱敏 Token。
3. WHEN 调用 `query_sql` THEN System SHALL 通过词法级只读 SQL 守卫拒绝写/DDL 关键字、注释（`--`、`/* */`）与多语句，并强制追加或收紧顶层 `LIMIT` 至 `maxRows`（默认 100，上限 500）。
4. WHEN 省略 `notebook` 参数调用 `create_doc` / `resolve_doc_path` / `get_daily_note` / `create_or_append_daily_note` THEN System SHALL 自动回退到 `SIYUAN_DEFAULT_NOTEBOOK`，缺失时返回明确参数校验错误。

### 需求 2：Home Assistant 完整 REST + WebSocket 工具与事件桥接

**用户故事：** 作为 Home Assistant 用户，我希望 Bot 能够搜索实体、查看拓扑/历史/日志/统计/追踪/错误日志/模板与摄像头截图、在权限档位保护下控制设备或管理自动化/仪表盘，并在设备状态变化时实时唤醒 Routine。

#### 验收标准

1. WHEN 查看 `home-assistant` 内置清单 THEN System SHALL 声明与原版一致的 24 个 Bot 可见工具与 1 个宿主专属工具 `_host_events_poll`，并附带完整 `inputSchema`。
2. WHEN 执行 `ha_control_device` / `ha_call_service` 或管理员写工具 THEN System SHALL 严格执行 `HA_ACCESS_PROFILE`（`read_only` / `device_control` / `admin`）与 `HA_ALLOWED_HIGH_RISK_DOMAINS`（默认阻断 `lock`、`alarm_control_panel`、`siren` 以及 `device_control` 下的高危系统域）。
3. WHEN 调用需要 WebSocket 的工具（`ha_list_topology`、`ha_search_entities` 注册表索引、`ha_get_statistics`、`ha_get_traces`、`ha_get_error_log`、`ha_manage_helper`、`ha_manage_organization`、`ha_get_dashboard`、`ha_save_dashboard`）THEN System SHALL 通过原生 WebSocket（`/api/websocket`）完成鉴权并执行对应指令，其中 `ha_get_error_log` 在 WebSocket 不支持时回退至 REST `/api/error_log`。
4. WHEN 配置 `HA_WATCH_RULES` 或调用 `ha_watch_manage` 添加规则后设备状态变化或自动化触发 THEN System SHALL 通过 WebSocket 订阅捕获事件、应用去抖冷却，并在 `_host_events_poll` 返回标准插件事件批次。

### 需求 3：CodexHost 双模式完整工具集与工作追踪

**用户故事：** 作为 CodexHost 用户，我希望 Bot 能够发现主机、项目、Harness 与自定义角色，启动/阅读/等待/引导/回答/取消委派线程、读取工作区文件、在群聊房间协作并同步活动会话与实时事件。

#### 验收标准

1. WHEN 查看 `codex-host` 内置清单 THEN System SHALL 声明与原版一致的 26 个 Bot 可见工具与 5 个宿主专属工具（`_host_events_poll`、`_host_work_scopes`、`_host_work_sessions`、`_host_work_questions`、`_host_work_history`），且 5 个 `_host_*` 工具绝不暴露给 Bot。
2. WHEN 配置 `CODEXHOST_LOGIN_LINK`（含 `#token=...`）或 `CODEXHOST_BASE_URL` + `CODEXHOST_CLIENT_TOKEN` THEN System SHALL 自动识别 `remote-web` 或 `external-client`（`chc_` 前缀）模式并路由至对应端点（`/api/peer/v1/*` + `/api/ch/v1/*` 或 `/v1/*`）。
3. WHEN 传入 `codex://threads/<id>`、`thread://<id>?hostId=...` 或原始线程 ID THEN System SHALL 按原版 `resolveThreadRef` 规则解析并校验冲突的 `hostId`。
4. WHEN 后台同步工作会话（`_host_work_sessions`）THEN System SHALL 保留动态 `agentIcons` 校验（过滤非法非 Data URL/非安全图标），并遵守 `TRACKED_PATH_PREFIXES` 与 `EXCLUDED_WORKSPACES` 过滤。

### 需求 4：Amap 与 OpenStreetMap 地点检索及路线规划对齐

**用户故事：** 作为出行规划用户，我希望 Bot 在高德地图和 OpenStreetMap 上均可完成地点检索、周边检索与真实多点路线规划，并返回统一 WGS-84 坐标与路线几何。

#### 验收标准

1. WHEN 查看 `amap` 与 `openstreetmap` 清单 THEN System SHALL 均声明与原版一致的 3 个只读工具：`SearchPlaces`、`SearchNearbyPlaces`、`RoutePlaces`（含完整 `inputSchema`）。
2. WHEN 调用 `amap` 工具 THEN System SHALL 强制校验 `acceptAmapTerms` 与 `AMAP_API_KEY`，在适配层自动执行 WGS-84 ↔ GCJ-02 转换，请求 `/v5/place/text`、`/v5/place/around` 与 `/v5/direction/{walking,driving,bicycling}` 并输出 WGS-84 坐标与路线几何。
3. WHEN 调用 `openstreetmap` 工具 THEN System SHALL 免 Key 分别请求 Photon（`SearchPlaces`）、Nominatim（`SearchNearbyPlaces`，含 1 req/s 节流与 `opening_hours` 解析）与 Valhalla（`RoutePlaces`）并返回标准地点与路线结果。

### 需求 5：微信、飞书机器人、钉钉机器人工具补齐

**用户故事：** 作为配置了微信/飞书/钉钉机器人的用户，我希望清单中声明的 `connection_status`、`list_peers` 等工具均可真实执行，不再返回 `plugin_tool_not_found`。

#### 验收标准

1. WHEN 调用 `wechat`、`feishu-bot`、`dingtalk-bot` 的 `connection_status` 与 `list_peers` THEN System SHALL 返回结构化连接状态与已绑定/观测到的对端列表（支持 `afterPeerId` 与 `limit` 分页，自动汇总数据库 `external_channel_mappings` 与本地状态），不再返回 `plugin_tool_not_found`。
2. WHEN 调用 `feishu-bot` 的 `list_chats`（或在 `wechat` 调用 `device_link_*`、在三者调用 `deliver_message` / `deliver_notification` / `poll_*`）THEN System SHALL 均有对应真实分发实现，且飞书/钉钉发送消息使用真实访问令牌（`tenant_access_token` / `x-acs-dingtalk-access-token`）鉴权。
3. WHEN 遍历全部目标内置连接器清单的所有声明工具 THEN System SHALL 保证 100% 存在分发分支（无 `plugin_tool_not_found`）。
4. WHEN 返回 `list_peers` 或为 `deliver_notification` 选择收件对端 THEN System SHALL 只陈述数据库实际知道的事实：对端仅有 id 与最近入站时间，`displayName` 回退为 id，`isAccountOwner` 仅在配置了 `WECHAT_OWNER_PEER_ID` / `FEISHU_OWNER_OPEN_ID` / `DINGTALK_OWNER_STAFF_ID` 时为真，微信 `canReply` 按 23 小时回复窗口计算；通知优先发给已声明的主人对端，否则发给最近活跃对端，读取数据库失败时向上报错而不是返回空列表。
5. **已知限制（不属于本 Spec，已显式声明而非伪装）**：飞书、钉钉机器人的**入站**消息与事件接收（原版的长连接/Stream）本 Spec 不实现，其 `poll_messages` / `poll_feishu_events` / `poll_dingtalk_events` 返回空批次，`connection_status` 明确返回 `receiving: false` 与 `credentialsVerified: false`，仅出站投递可用；后续另立 Spec。

### 需求 6：事件驱动 Routine 唤醒与 Tier 3 插件工具发现闭环

**用户故事：** 作为依赖事件自动化的用户，我希望 Home Assistant 状态变化或 CodexHost 线程事件能够经后台轮询自动触发匹配的 Routine 并唤醒 Bot 执行，同时 Bot 在真实对话中能通过 `FindTools` + `CallTool` 发现并调用全部已连接插件工具。

#### 验收标准

1. WHEN `Spec010BackgroundCoordinator::run_periodic_pass` 运行 THEN System SHALL 同时轮询基于 HTTP MCP 与内置连接器（无 `MCP_URL` 的 `home-assistant`、`codex-host` 等）的 `events.pollTool` 与 `work_tracking.list_tool`。
2. WHEN `PluginEventPoller` 收到原版格式事件批次（含 `cursor` 或 `nextCursor`、`kind` 或 `eventType`、`text`）且匹配启用中的 `event` 类型 Routine THEN System SHALL 创建 `routine_executions` 记录并投递任务至 `automation` 队列，由 `AutomationQueueHandler` 实际调用 `BotRunExecutor::execute_routine_turn` 唤醒 Bot 并注入转义后的 `<plugin_event>` 块。
3. WHEN `DbPluginToolBridge::dynamic_plugin_namespaces` 构建 Tier 3 插件目录 THEN System SHALL 完整暴露已连接授权插件的全部 Bot 可见工具（例如 SiYuan 40 个、HA 24 个、CodexHost 26 个），不被 `LazyToolCatalog` 默认 20 工具折叠阈值截断，且绝不改写顶层 `tools` 数组。

### 需求 7：延期工具契约（iMessage 与 FindContacts）零泄露与显式不支持守卫

**用户故事：** 作为平台维护者，我希望已明确延期的 macOS iMessage（8 个工具）和通讯录（`FindContacts`）不会被 Bot 通过 `FindTools` 误发现，且若模型凭记忆尝试通过 `CallTool` 调用时得到明确的 `unsupported` 反馈而非误导性的沙箱/404 错误。

#### 验收标准

1. WHEN 重新生成 `crates/botseat-core/assets/tool_contracts.json`（通过 `scripts/sync-tool-contracts.mjs`）THEN System SHALL 剔除已延期的 iMessage 工具与 `FindContacts`，保持跨时区 SHA-256 确定性与零 `DiscoverTools` 残留。
2. WHEN Bot 调用 `FindTools`（搜索、列目录或精确查询）请求任意已延期 iMessage 工具或 `FindContacts` THEN System SHALL 不在目录中返回它们，且精确查询返回明确的 `unsupported` 原因。
3. WHEN Bot 尝试通过 `CallTool` 或服务端内部工具路由调用任意已延期 iMessage 工具或 `FindContacts` THEN System SHALL 直接返回明确错误码 `tool_unsupported` 与说明，不落入沙箱句柄缺失或 `404`。

## 非功能需求

### 非功能需求 1：安全与密钥隔离

1. WHEN 任何连接器发生网络错误、认证失败或上游异常 THEN System SHALL 严格脱敏所有 API Token、Access Token、Login Link `#token=` 与 API Key，绝不写入日志或工具返回文本。
2. WHEN 渲染与冻结提示词前缀 THEN System SHALL 严格遵守《机器人提示词与工具注入架构及新增工具开发规范》，保持同 Epoch 顶层 `tools` 与 Layer 0/1 100% 字节级稳定。

### 非功能需求 2：工程门禁与测试覆盖

1. WHEN 代码变更完成 THEN System SHALL 通过 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`，以及经 `bash scripts/test-db.sh` 执行的临时 PG17 集成测试。

## 成功定义

- 清单与分发器一致性测试覆盖全部目标连接器，100% 声明工具真实可执行。
- SiYuan（40 工具）、Home Assistant（24+1 工具）、CodexHost（26+5 工具）、Amap（3 工具）、OpenStreetMap（3 工具）、WeChat/Feishu/DingTalk 全部通过自动化单元测试与 Mock 协议 E2E 测试。
- HA 与 CodexHost `_host_events_poll` → `PluginEventPoller` → `AutomationQueueHandler` → `BotRunExecutor` 完整 PG17 唤醒链路回归测试通过。
- 8 个 iMessage 工具与 `FindContacts` 无法经 `FindTools` 发现且调用返回显式 `tool_unsupported`，前缀缓存稳定性回归测试通过。
- 在真实 SiYuan、Home Assistant、CodexHost 实例上完成 Bot 真实对话验收（无法提供凭据的实例在验收记录中如实标记 `BLOCKED`），并更新 `FP-074`。
