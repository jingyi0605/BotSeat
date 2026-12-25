# Spec 010.6 - 可扩展外部插件平台与标准 MCP 运行时闭环

状态：Completed

## 概述

本 Spec 对照 `OutcomeGo` 成熟的外部插件打包与运行闭环，并结合 `botseat-rs` 既有的 Worker 常驻连接器监管、逐工具读写审批门禁、OpenAPI 3.x / 托管目录与统一网盘权限体系，系统补齐 `botseat-rs` 面向外部开发者的标准插件开发与运行能力：

1. **标准 MCP 协议完整兼容与全传输执行闭环**：升级 `HttpMcpClient`（支持 Streamable HTTP `Mcp-Session-Id`、`notifications/initialized` 握手、`404` 会话重建、legacy SSE 降级、`tools/list` `nextCursor` 分页与单工具 Schema 容错修复），并在 Server 探测与 Worker Bot 工具桥接中打通普通 `stdio` 自定义/打包 MCP 的完整执行链路。
2. **插件包完整资产持久化与内容寻址落盘**：在 `plugin_drafts` 与 `plugin_installations` 中持久化脱敏 ZIP 包资产，提供内容寻址 `PluginPackageCache`（落盘至 `<plugin_state_root>/_packages/<sha256>/`），支持 `${PLUGIN_ROOT}` 与 `${FIELD_NAME}` 占位符解析、通过 `skill.path` 读取包内 `SKILL.md`，以及保留全部包内文件的导出与回滚。
3. **多格式插件包兼容与变更审阅**：支持导入原生 BotSeat `plugin.json`、`.cursor-plugin/plugin.json` 及通用 `agent-plugin` 包，提供 `package_changes` 升级差异比对与标准 Manifest JSON Schema 导出端点。
4. **通用运行时资产与宿主能力去硬编码**：实现跨插件通用的 `ManagedRuntimeCache`（按平台下载、SHA-256 校验、安全解压并注入 `BOTSEAT_RUNTIME_<NAME>`），使 `notifications.deliverTool` 与外部消息入站/出站均按 Manifest 声明驱动（支持 HTTP/Stdio/常驻连接器），不再仅限内置硬编码通道。
5. **开发者工坊闭环与外部开发文档**：升级桌面端 `PluginStudio`（提供开箱可运行 `connector/server.mjs` 的 `packaged-mcp` / `hybrid` 模板、导入格式与警告/文件清单展示），并补充外部插件开发与标准接口规范文档。

## 文档索引

- [requirements.md](requirements.md)：需求规格与验收标准
- [design.md](design.md)：架构设计、数据模型、接口契约与测试策略
- [tasks.md](tasks.md)：分阶段实现与验收任务清单
- [docs/README.md](docs/README.md)：验收记录与独立复核记录索引

## 关联映射

- 总功能对账矩阵：`specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`（新增 `FP-102`，增强 `FP-071` / `FP-072` / `FP-074` / `FP-075` / `FP-101`）
- 关联规范：
  - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
  - `docs/开发规范/20261225-外部插件开发与标准接口规范.md`（本 Spec 产出）
