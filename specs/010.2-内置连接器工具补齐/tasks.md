# 任务清单 - 内置连接器工具补齐（人话版）

状态：Done

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每完成一个任务立即同步更新此文档。

---

## 阶段 1：规格建档与依赖准备

- [x] 1.1 创建 Spec 010.2 文档体系并梳理全量工具差异
  - 状态：DONE
  - 这一步到底做什么：基于原版 `OutcomeGo`（HEAD `0f9a819b8`）逐一核对目标连接器的工具清单、协议与事件链路，产出完整的 `README.md`、`requirements.md`、`design.md`、`tasks.md` 与 `docs/README.md`。
  - 做完你能看到什么：`specs/010.2-内置连接器工具补齐/` 目录下四份主文档与补充目录完整就绪，所有工具数量、差异与验收标准可逐项追踪。
  - 先依赖什么：无
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `specs/000-Spec规范/Spec模板/`
  - 主要改哪里：
    - `specs/010.2-内置连接器工具补齐/README.md`
    - `specs/010.2-内置连接器工具补齐/requirements.md`
    - `specs/010.2-内置连接器工具补齐/design.md`
    - `specs/010.2-内置连接器工具补齐/tasks.md`
    - `specs/010.2-内置连接器工具补齐/docs/README.md`
  - 这一步先不做什么：不修改业务代码。
  - 怎么算完成：
    1. 四份主文档齐全且全中文。
    2. 需求、设计章节、任务与验证方式一一对应。
  - 怎么验证：人工核查文档结构与工具清单对账。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 阶段 2：核心内置连接器完整工具实现

- [x] 2.1 实现 SiYuan Note 完整 40 工具与 SQL 词法守卫
  - 状态：DONE
  - 这一步到底做什么：新建 `connectors/siyuan.rs`，实现原版全部 40 个思源笔记工具、完整 JSON Schema、词法级只读 SQL 守卫、Multipart 附件上传与默认笔记本回退，并接入 `catalog.rs` 与 `dispatcher.rs`。
  - 做完你能看到什么：`siyuan` 清单声明 40 个工具且全部真实可执行，无一空路由。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §3.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/siyuan.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`
    - `crates/botseat-plugins/src/connectors/mod.rs`
  - 这一步先不做什么：不改动 Email / Bitwarden / DingTalk Workspace。
  - 怎么算完成：
    1. 40 个工具名与参数 Schema 对齐原版。
    2. Mock HTTP 测试覆盖全部 40 个工具、SQL 拦截与 25MB 上传边界。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.4
  - 对应设计：`design.md` §3.1、§7.1

- [x] 2.2 实现 Home Assistant 24+1 工具、WebSocket 客户端与事件桥
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-plugins` 引入 workspace 已有依赖 `tokio-tungstenite`，新建 `connectors/home_assistant.rs`，实现 24 个 Bot 工具 + `_host_events_poll`、三档权限与高风险域守卫、REST+WS 索引缓存与 `HaEventBridge`，并接入 `catalog.rs` 与 `dispatcher.rs`。
  - 做完你能看到什么：`home-assistant` 清单声明 24 Bot 工具 + 1 宿主工具且全部可真实运行，WebSocket 状态事件可经 `_host_events_poll` 消费。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §3.2
  - 主要改哪里：
    - `crates/botseat-plugins/Cargo.toml`
    - `crates/botseat-plugins/src/connectors/home_assistant.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`
  - 这一步先不做什么：不修改 `botseat-worker` 轮询调度（留给阶段 3）。
  - 怎么算完成：
    1. 24+1 个工具名、Schema 与权限守卫对齐原版。
    2. Mock REST + Mock WebSocket 测试覆盖全部工具与实时状态事件拉取。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1–2.4
  - 对应设计：`design.md` §3.2、§7.1

- [x] 2.3 实现 CodexHost 26+5 工具（双模式）与工作/事件适配
  - 状态：DONE
  - 这一步到底做什么：新建 `connectors/codex_host.rs`，实现原版全部 26 个 Bot 工具与 5 个 `_host_*` 宿主工具，支持 `CODEXHOST_LOGIN_LINK`（`remote-web` 模式）与 `CODEXHOST_BASE_URL`+`chc_*`（`external-client` 模式）、`resolveThreadRef`、NDJSON 事件流与 `agentIcons` 校验，并同步更新 `catalog.rs`、`dispatcher.rs` 与中英文 locale。
  - 做完你能看到什么：`codex-host` 全部 31 个工具（26 Bot + 5 宿主）均可真实执行且 5 个 `_host_*` 工具对 Bot 不可见。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §3.3
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/codex_host.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`
    - `crates/botseat-plugins/plugins/codex-host/locales/en.json`
    - `crates/botseat-plugins/plugins/codex-host/locales/zh-CN.json`
  - 这一步先不做什么：不修改 worker 后台同步逻辑（留给阶段 3）。
  - 怎么算完成：
    1. 26+5 工具名、Schema 与双模式路由对齐原版。
    2. Mock 双模式（Remote Web + External Client）测试全部通过。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1–3.4
  - 对应设计：`design.md` §3.3、§7.1

- [x] 2.4 补齐 Amap、OpenStreetMap 及 WeChat/Feishu/DingTalk 工具实现
  - 状态：DONE
  - 这一步到底做什么：新建 `connectors/maps.rs` 实现 Amap（`SearchPlaces`、`SearchNearbyPlaces`、`RoutePlaces`）与 OpenStreetMap（`SearchPlaces`、`SearchNearbyPlaces`、`RoutePlaces` + 营业时间解析）；完善 `connectors/comm.rs`、`catalog.rs` 与 `dispatcher.rs`，实现 WeChat / Feishu Bot / DingTalk Bot 声明的 `connection_status`、`list_peers`、`list_chats`、配对及消息/事件/通知分发。
  - 做完你能看到什么：地图与外部消息连接器的每一个清单工具均有真实实现，零 `plugin_tool_not_found`。
  - 先依赖什么：2.3
  - 开始前先看：
    - `requirements.md` 需求 4、需求 5
    - `design.md` §3.4、§3.5
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/maps.rs`
    - `crates/botseat-plugins/src/connectors/comm.rs`
    - `crates/botseat-plugins/src/connectors/productivity.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`
  - 这一步先不做什么：不改动 Email / Bitwarden / DingTalk Workspace。
  - 怎么算完成：
    1. Amap 3 工具、OSM 3 工具、WeChat/Feishu/DingTalk 全部清单工具均有真实分发与 Mock 测试。
    2. 全量内置连接器 Manifest-Dispatcher 一致性校验测试通过。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 4、需求 5
  - 对应设计：`design.md` §3.4、§3.5、§6.1

---

## 阶段 3：事件驱动唤醒、Tier 3 发现与延期契约守卫

- [x] 3.1 打通内置事件驱动连接器唤醒 Bot 与 Tier 3 全量插件发现
  - 状态：DONE
  - 这一步到底做什么：为 `Spec010BackgroundCoordinator` 增加内置连接器 `McpTransport` 适配器以支持无 `MCP_URL` 的 HA / CodexHost 后台事件轮询与工作同步；兼容原版 `{ events, cursor }` 与 `kind` 字段；在 `PluginEventPoller` 写入 `routine_executions` 并修复 `AutomationQueueHandler` 消费 `plugin_event_routine` 唤醒 Bot；修复 `DbPluginToolBridge::dynamic_plugin_namespaces` 暴露完整插件工具清单并在派发 `list_peers`/`connection_status` 时注入数据库绑定对端列表。
  - 做完你能看到什么：HA 或 CodexHost 推送事件经 `_host_events_poll` 自动触发 Routine 并执行 Bot 轮次；Bot 在对话中经 `FindTools` + `CallTool` 可见并可调用全部 40 个 SiYuan / 24 个 HA / 26 个 CodexHost 工具。
  - 先依赖什么：2.4
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.3、§4.1
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/plugins/event_poller.rs`
    - `crates/botseat-worker/src/spec005/routines.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
  - 这一步先不做什么：不改写顶层 `tools` 数组。
  - 怎么算完成：
    1. PG17 集成测试验证内置 HA/CodexHost 事件唤醒 Routine 执行。
    2. PG17 集成测试验证 Tier 3 `FindTools` 返回完整 SiYuan 40 工具且 `CallTool` 正常执行。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1–6.3
  - 对应设计：`design.md` §2.3、§6.2

- [x] 3.2 清理已延期 iMessage / FindContacts 契约并增加 `tool_unsupported` 守卫
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core::tool_contracts` 定义 `DEFERRED_UNSUPPORTED_TOOLS`，更新 `scripts/sync-tool-contracts.mjs` 剔除 8 个 iMessage 工具与 `FindContacts` 并重新生成 `tool_contracts.json`（做跨时区 SHA-256 确定性校验）；在 `FindTools`、`CallTool` 与服务端内部工具路由拦截延期工具并返回显式 `tool_unsupported`。
  - 做完你能看到什么：Bot 无法通过 `FindTools` 发现 iMessage / `FindContacts`，且显式尝试调用时获得清晰 `tool_unsupported` 错误；前缀缓存稳定性测试全绿。
  - 先依赖什么：3.1
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `requirements.md` 需求 7
    - `design.md` §3.6
  - 主要改哪里：
    - `scripts/sync-tool-contracts.mjs`
    - `crates/botseat-core/assets/tool_contracts.json`
    - `crates/botseat-core/src/tool_contracts.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不实现 macOS iMessage / Contacts 桥接功能。
  - 怎么算完成：
    1. `TZ=UTC` 与 `TZ=Asia/Shanghai` 运行同步脚本产出字节一致的 `tool_contracts.json`。
    2. `spec004_2_tools_and_scheduling` 与 `spec004_2_prefix_and_parity` PG17 回归测试全部通过。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling && bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 7 / 验收 7.1–7.3
  - 对应设计：`design.md` §3.6、§6.3

---

## 阶段 4：工程门禁、独立复核、实机验收与矩阵回写

- [x] 4.1 通过全部工程门禁并完成独立 Agent 复核闭环（最多 2 轮）
  - 状态：DONE
  - 这一步到底做什么：执行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check` 及全套相关单元与 PG17 集成测试，并委派独立 Agent 按 Spec 010.2 进行复核与整改。
  - 做完你能看到什么：代码格式、静态检查、依赖安全与自动化回归全绿，且完成独立复核结论记录。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 非功能需求 2
    - `design.md` §7
  - 主要改哪里：按复核意见定点修复
  - 这一步先不做什么：不伪造真实环境验收结果。
  - 怎么算完成：
    1. fmt/clippy/deny/unit/PG17 测试 100% 通过。
    2. 独立 Agent 复核闭环通过（≤ 2 轮）。
  - 怎么验证：实际命令输出 + 独立复核 Agent 报告。
  - 对应需求：`requirements.md` 非功能需求 1、2
  - 对应设计：`design.md` §7.1、§7.2

- [x] 4.2 真实实例对话验收、验收记录落盘与 FP-074 更新
  - 状态：DONE
  - 完成说明：已获用户授权只读提取本机 `OutcomeGo` 调试库中处于 `ready` 状态的连接配置，完成真实 SiYuan `v3.9.0`、真实 Home Assistant（REST+WebSocket+`_host_events_poll`）、真实 CodexHost（`remote-web`）、真实 Amap（并修复 v5 `show_fields=cost,polyline` 线上缺陷）与真实 OpenStreetMap 的端到端 Bot 对话实机验收；未提供真实凭据/受保护的写操作项（WeChat/Feishu/DingTalk 真实账号、CodexHost `external-client`、实机写/控设备操作）已如实标注 `BLOCKED`/未实机。
  - 这一步到底做什么：向用户获取真实 SiYuan、Home Assistant、CodexHost 端点与凭据，在真实对话中让 Bot 经 `FindTools` + `CallTool` 调用各连接器工具族（同时验证免 Key OSM）；无法提供凭据的部分如实记为 `BLOCKED`；撰写验收记录文档并更新 `FP-074`。
  - 做完你能看到什么：`specs/010.2-内置连接器工具补齐/docs/` 下有带日期的完整验收记录，`feature-parity-matrix.md` 中 `FP-074` 准确反映当前完成与阻塞状态。
  - 先依赖什么：4.1
  - 开始前先看：
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
    - `requirements.md` 成功定义
  - 主要改哪里：
    - `specs/010.2-内置连接器工具补齐/docs/20261225-内置连接器工具补齐验收记录.md`
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
    - `specs/010.2-内置连接器工具补齐/tasks.md`
  - 这一步先不做什么：不凭空编造未实际连接过的外部实例测试结果。
  - 怎么算完成：
    1. 每一项真实验收均有实际命令/对话输出或明确 `BLOCKED` 原因。
    2. `FP-074` 与 `tasks.md` 状态同步更新完毕。
  - 怎么验证：核对验收记录与 git diff。
  - 对应需求：`requirements.md` 全部需求与成功定义
  - 对应设计：`design.md` §7.3
