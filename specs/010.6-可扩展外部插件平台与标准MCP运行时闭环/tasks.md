# 任务清单 - 可扩展外部插件平台与标准 MCP 运行时闭环

状态：DONE（8/8 任务全部完成，2 轮独立复核 `PASS`，见 `docs/20261225-验收与复核记录.md`）

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：核心协议、包缓存、多格式导入与运行时资产（`botseat-plugins`）

- [x] 1.1 升级 `HttpMcpClient` 与 `StdioMcpClient` 补齐标准 MCP 协议能力
  - 状态：DONE
  - 这一步到底做什么：升级 `HttpMcpClient` 支持 `Mcp-Session-Id`、`notifications/initialized`、`404` 会话清理重试、legacy SSE 降级、`tools/list` `nextCursor` 分页与单工具 Schema 容错修复；同时让 `StdioMcpClient` 与 `PersistentConnectorSupervisor` 发送 `notifications/initialized` 并支持 `tools/list` 分页与 `cwd` 配置。
  - 做完你能看到什么：标准有状态 Streamable HTTP MCP、legacy SSE MCP 和分页 MCP 均能稳定握手、发现全量工具并正常调用。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §2.3.2、§3.1、§6.2
  - 主要改哪里：
    - `crates/botseat-plugins/src/mcp_client.rs`
    - `crates/botseat-plugins/src/supervisor.rs`
  - 这一步先不做什么：不改数据库和 HTTP 路由。
  - 怎么算完成：
    1. `HttpMcpClient` 通过有状态会话、404 恢复、SSE 降级、多页分页与畸形工具容错单元测试
    2. `StdioMcpClient` 支持 `cwd`、`notifications/initialized` 与分页拉取
  - 怎么验证：
    - `cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.2、1.3
  - 对应设计：`design.md` §2.3.2、§3.1

- [x] 1.2 实现 `PluginPackageCache`、`ManagedRuntimeCache` 与多格式插件包导入器
  - 状态：DONE
  - 这一步到底做什么：扩展 `PluginConnectorDef`（`cwd`/`env`）与 `RuntimeAssetPin`（多平台 `sources`），新增内容寻址包落盘缓存 `PluginPackageCache`、`${PLUGIN_ROOT}` / `${FIELD}` 模板替换、通用 `ManagedRuntimeCache`，以及支持 `plugin.json` / `.cursor-plugin/plugin.json` / `agent-plugin` 的 `package_import` 与 `package_changes` 差异比对。
  - 做完你能看到什么：任意合法插件包都能被校验、转成标准 `PluginManifest`、生成脱敏 ZIP、安全落盘并产出差异清单与运行时环境变量。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4
    - `design.md` §3.1、§3.2.1、§6.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/manifest.rs`
    - `crates/botseat-plugins/src/package_cache.rs`
    - `crates/botseat-plugins/src/package_import.rs`
    - `crates/botseat-plugins/src/lib.rs`
  - 这一步先不做什么：暂不接入数据库与 HTTP 接口。
  - 怎么算完成：
    1. 支持三种包格式导入并正确产出 `format` / `warnings` / `changes`
    2. `PluginPackageCache` 正确落盘并替换 `${PLUGIN_ROOT}`，不泄露密钥
    3. `ManagedRuntimeCache` 通过 `file` 与 `tar.gz` 下载/校验/防穿越测试
  - 怎么验证：
    - `cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4
  - 对应设计：`design.md` §3.1、§3.2.1、§6.1

---

## 阶段 2：数据库归档持久化与 Server / Worker 端到端闭环

- [x] 2.1 新增 `package_archive` 迁移与 `Spec010PluginRepo` 读写支持
  - 状态：DONE
  - 这一步到底做什么：新增 `0008_plugin_package_archives.sql` 为 `plugin_drafts` 和 `plugin_installations` 添加可空 `package_archive BYTEA` 列，并在 `Spec010PluginRepo` 提供按需读写归档的方法（列表接口不回传二进制大字段）。
  - 做完你能看到什么：草稿和已安装插件的完整脱敏 ZIP 归档可在 PG17 中安全持久化与读取，且兼容所有历史数据。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 2、非功能需求 2
    - `design.md` §3.2.2、§4.1
  - 主要改哪里：
    - `crates/botseat-db/migrations/0008_plugin_package_archives.sql`
    - `crates/botseat-db/src/repos/spec010_plugins.rs`
  - 这一步先不做什么：不在 `PluginDraft`/`PluginInstallation` 序列化 JSON 中暴露二进制归档。
  - 怎么算完成：
    1. 临时 PG17 迁移与归档读写测试通过
    2. 既有 `botseat-db` 全部插件测试保持通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-db --test plugins_pg`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.2
  - 对应设计：`design.md` §3.2.2、§4.1

- [x] 2.2 打通 Server 生命周期、包落盘、非持久化 `stdio` 探测、Schema 导出与通用通知测试
  - 状态：DONE
  - 这一步到底做什么：更新 `lifecycle.rs` / `connections.rs` / `mod.rs`，在草稿导入与安装时持久化并落盘 `package_archive`、自动从 `skill.path` 同步 `SKILL.md`、完整导出附带文件、返回 `format`/`warnings`/`files`/`changes`、新增 `GET /api/plugins/schema`、让 `connect`/`test` 真实探测普通 `stdio` MCP（含 `${PLUGIN_ROOT}` 与 `runtimeAssets`），并让 `test_notification_subscription` 支持通用 `notifications.deliverTool`。
  - 做完你能看到什么：Server 端完整打通外部插件的草稿导入、安装落盘、连接探测、工具调用、通知测试与脱敏导出。
  - 先依赖什么：1.1、1.2、2.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3、需求 4
    - `design.md` §2.3.1、§3.3
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/lifecycle.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
  - 这一步先不做什么：不修改前端界面。
  - 怎么算完成：
    1. 上传含可执行脚本和 `SKILL.md` 的 ZIP 后能安装落盘、连接探测成功并完整导出
    2. `GET /api/plugins/schema` 返回有效 JSON Schema
    3. 外部插件 `notifications.deliverTool` 测试发送成功
  - 怎么验证：
    - `cargo test -p botseat-server --no-run` 及阶段 3 的 PG17 端到端测试
  - 对应需求：`requirements.md` 需求 1、2、3、4
  - 对应设计：`design.md` §2.3.1、§3.3

- [x] 2.3 打通 Worker Bot 工具调用 `stdio` 闭环与通用通知/消息分发
  - 状态：DONE
  - 这一步到底做什么：在 Worker `DbPluginToolBridge::execute_resolved_tool` 接入普通 `stdio` MCP 执行（解析 `${PLUGIN_ROOT}`、`cwd`、加密 `secrets.env`、`values` 与 `runtimeAssets`，并保留企业空间 `enterprise_stdio_forbidden` 检查）；在 `PluginNotificationDispatcher` 接入按 Manifest `notifications.deliverTool` 通用投递；在 `LiveConnectorOutboundTransport` 与入站轮询中接入 `PersistentConnectorSupervisor` 与 `StdioMcpClient`。
  - 做完你能看到什么：Bot 对话可直接调用外部普通 `stdio` MCP 工具，后台通知与外部消息也可由外部打包插件通用驱动。
  - 先依赖什么：1.1、1.2、2.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 4
    - `design.md` §2.2、§3.3.3、§6.3
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/plugins/notification_dispatcher.rs`
  - 这一步先不做什么：不改动 Tier 1/2 顶层工具注入逻辑。
  - 怎么算完成：
    1. Worker Bot 路径能成功执行外部普通 `stdio` MCP 工具并经过审批门禁
    2. Worker `PluginNotificationDispatcher` 能通过外部插件 `deliverTool` 完成投递并正确处理重试/失败
  - 怎么验证：
    - 阶段 3 的 PG17 端到端集成测试
  - 对应需求：`requirements.md` 需求 1 / 验收 1.4，需求 4 / 验收 4.2、4.3
  - 对应设计：`design.md` §2.2、§3.3.3、§6.3

---

## 阶段 3：桌面端开发工坊升级、外部开发文档、端到端测试与独立复核

- [x] 3.1 升级桌面端 `PluginStudio` 模板与导入元数据展示并补充前端测试
  - 状态：DONE
  - 这一步到底做什么：升级 `PluginStudio.tsx` 与 `api-client.ts`，让 `packaged-mcp` / `hybrid` 模板自动包含可运行的 `connector/server.mjs` 与 `${PLUGIN_ROOT}` 参数，展示 `format`、`files`、`warnings` 与 `changes`，并补充 Vitest 单测。
  - 做完你能看到什么：在桌面端“开发插件”页一键创建打包 MCP 插件即可直接安装、连接并运行示例工具，导入 `.cursor-plugin` 包时可清楚看到识别格式、文件列表与警告。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §3.3.2
  - 主要改哪里：
    - `apps/desktop/src/features/plugins/PluginStudio.tsx`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/i18n/messages.ts`（如有对应词条文件）
  - 这一步先不做什么：不重构插件中心整体导航布局。
  - 怎么算完成：
    1. `createPluginTemplateFiles` 生成带可执行 `connector/server.mjs` 的完整包
    2. UI 展示 `format` / `warnings` / `files` / `changes`
    3. 前端类型检查与 Vitest 单测全部通过
  - 怎么验证：
    - `cd apps/desktop && pnpm typecheck && pnpm test`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1、5.2
  - 对应设计：`design.md` §3.3.2

- [x] 3.2 编写外部插件开发规范文档并完成全链路 PG17 集成测试与质量检查
  - 状态：DONE
  - 这一步到底做什么：新增 `docs/开发规范/20261225-外部插件开发与标准接口规范.md`，编写覆盖 Spec 010.6 全部需求的 PG17 端到端集成测试（Server + Worker），并运行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 及完整测试集。
  - 做完你能看到什么：开发者有完整中文规范文档可查，所有端到端真实业务链路与编译/静态检查全部绿灯。
  - 先依赖什么：2.2、2.3、3.1
  - 开始前先看：
    - `requirements.md` 全部需求
    - `design.md` §7
  - 主要改哪里：
    - `docs/开发规范/20261225-外部插件开发与标准接口规范.md`
    - `crates/botseat-server/tests/spec010_6_extensible_plugins_pg.rs`
    - `crates/botseat-worker/tests/spec010_6_plugins_worker_pg.rs`
  - 这一步先不做什么：不在没有真实测试通过前宣布完成。
  - 怎么算完成：
    1. 外部插件开发规范文档落盘且内容与代码契约完全一致
    2. 新增与既有 PG17 集成测试全部通过
    3. `cargo fmt --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 通过
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings`
    - `bash scripts/test-db.sh -p botseat-server --test spec010_6_extensible_plugins_pg`
    - `bash scripts/test-db.sh -p botseat-worker --test spec010_6_plugins_worker_pg`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7

- [x] 3.3 独立 Agent 复核闭环与最终验收归档
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 对照 Spec 010.6 需求与代码执行严格审查，整改确认的问题并复验，记录复核结果至 `docs/` 并回写 Spec 状态。
  - 做完你能看到什么：经过独立复核验证的 Spec 010.6 完整交付闭环。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
  - 主要改哪里：
    - `specs/010.6-可扩展外部插件平台与标准MCP运行时闭环/docs/`
    - 复核发现需整改的相关源码文件
  - 这一步先不做什么：严禁跳过独立复核自行宣布完成。
  - 怎么算完成：
    1. 独立复核 Agent 输出明确结论且关键问题清零
    2. 全部相关测试与检查复验通过
    3. `tasks.md` 与 `README.md` 状态同步更新
  - 怎么验证：
    - 独立 Agent 复核报告 + 复验测试输出
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
