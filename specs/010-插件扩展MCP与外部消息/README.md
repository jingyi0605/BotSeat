# Spec 010：插件扩展体系、MCP、外发通知与外部消息

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 架构修订变更记录**
> 依据 [20261222-Rakazo能力集成决策与后续演进路线图](../../docs/development/20261222-Rakazo能力集成决策与后续演进路线图.md)，本 Spec 新增 **需求 9（平台级生态杠杆）** 以零新增表方式（复用表 `59～63`）正式承接原 `DEFER` 的 `FP-075`：
> 1. **Pipedream Connect + Composio 双轨托管目录**：Pipedream 走 REST 授权 + 直接复用现有 Remote MCP 客户端连 `https://remote.mcp.pipedream.net/v3`（零 Node SDK）；Composio 支持个人自带 `https://connect.composio.dev/mcp` 与部署级 `COMPOSIO_API_KEY` 目录；
> 2. **OpenAPI 3.x（JSON / YAML）零代码连接器**：纯 Rust 解析并自动生成受控 HTTP 工具（GraphQL 留待整体迁移后二期演进）；
> 3. **智能 `LazyToolCatalog`**：超阈值（默认 20）自动折叠为 `catalog_search` / `catalog_load` / `catalog_execute`，**默认由机器人智能动态选择直出/延迟工具，用户可在高级选项手动覆写 `Pin`/`Lazy`/`Auto`**；
> 4. **读写分层审批**：读工具默认 `Allow` 自动放行，写工具默认 `Ask` 审批（可按工具切 `Allow`/`Block`），邮件/外部消息继续沿用外部草稿审阅卡片。

## 概述

本 Spec 是 BotSeat Rust 轻量化重写工程（第四波）的**插件扩展生态与外部连接施工级规格**，全面承接 [Spec 001 总体规划](../001-BotSeat-Rust轻量化重写总体规划/README.md) 对账总表中的 **`FP-071` ～ `FP-076`** 与 **`FP-099`**，并严格基于 [Spec 002 核心领域模型与 PG17 数据库基座（83 表单一事实源）](../002-核心领域模型与PG17数据库基座/docs/schema-and-migration.md) 锁定的独立物理表进行工程落地：

- **域 7 独立核心表（编号 `59` ～ `71`）**：`plugin_sources`、`plugin_installations`（仅存已安装态）、`plugin_drafts`（独立草稿表）、`plugin_connections`、`plugin_invocations`（含 `call_id TEXT UNIQUE`）、`plugin_work_items`、`plugin_activities`、`external_messaging_bindings`（独立连接级绑定与租约表，彻底消除哨兵行）、`external_channel_mappings`、`external_message_receipts`（唯一约束 `(connection_id, provider_message_id)`）、`external_outbound_deliveries`（含 `sending`/`uncertain` 与租约列，`uncertain` 永不重发）、`approval_requests`（含 `approval_pending`/`consumed`/`consumed_at`/`read_lease_digest`/`source_call_id`）、`process_secrets`
- **跨城复用表**：`idempotency_keys(scope, key)`（Webhook 去重与接口幂等）、`outbox_deliveries`（单向外发通知队列）、`assets`（SHA-256 内容寻址媒体与文件传输存储）、`events`（广播 `plugin_work.changed` 等公开事件）、`channels` / `channel_messages`（`external_dm` 外部会话与草稿卡片承载）、`saved_skills`（插件技能同步）、`system_settings`（含 `plugin-webhook-base-url` 与通知订阅配置）

### 对账条目覆盖与裁剪边界（`FP-071` ～ `FP-076`、`FP-099`）

| 编号 | 能力主题 | 最终处置 | 本 Spec 落位 |
| --- | --- | --- | --- |
| `FP-071` | 插件包清单校验（路径穿越防护、SHA-256 校验）、插件源/市场同步、压缩包/URL 导入与自定义 MCP-JSON 输入 | **`KEEP`** | 需求 1、需求 2；设计 §2.3.1、§3.2.1–3.2.2；任务阶段 1–2 |
| `FP-072` | 宿主专属工具强隔离门禁（`events.pollTool` / `drafts.tool` / `notifications.deliverTool` / `messaging.*` / `deviceLink.*` 严禁暴露给 Bot）与插件事件源泛化（触发 Routine） | **`KEEP`** | 需求 3；设计 §2.3.2、§3.1、§6.2；任务阶段 2 |
| `FP-073` | 外部发送草稿审阅与提醒（`external-draft` + `connector-draft-reminder`）、设备扫码配对（`device-link`）、OAuth 回调页/手工认证与插件文件传输 | **`KEEP`** | 需求 4；设计 §2.3.3、§4.2.2–4.2.3、§6.3；任务阶段 3 |
| `FP-074` | 外部消息服务框架、插件工作项活动同步（含 `plugin_work.changed` 公开事件）与 14 类核心原生连接器（微信 iLink、飞书、钉钉、Email、Bitwarden 按次审批、Notion、GitHub、NAS/WebDAV、思源笔记、HomeAssistant、DSH-WEB、CodexHost、高德/OSM 地图、全套外发通知） | **`KEEP`** | 需求 5–8；设计 §2.3.4–2.3.6、§4.2.4–4.2.5、§6.4–6.5；任务阶段 4–5 |
| `FP-099` | `T3 Code` 插件个人模式集成（按原有 `plugin.json` 能力个人模式内置支持；企业模式受 `Spec 011` 默认阻断策略管控，除非 Hub 显式放行） | **`KEEP`** | 需求 8（验收 8.1 #15、8.4）；设计 §1.1、§2.2、§7.3；任务阶段 5（5.2）与阶段 6（6.1） |
| `FP-075` | 海外/长尾 SaaS 生态接入（原 1Password / Linear / Slack / Google 全家桶等原生插件） | **`KEEP`（2026-12-22 升级为平台杠杆承接）** | 需求 9；设计 §2.3.7、§3.1；任务 5.5、6.1（**仍不手写单个原生插件**，改由 Pipedream Connect + Composio 双轨托管目录、OpenAPI 3.x 零代码连接器与智能 `LazyToolCatalog` 统一承接） |
| `FP-076` | X 公开搜索插件（`x-search`） | **`DEFER`** | 列入 Out of Scope；归入二期或外部插件仓，首期通过通用 MCP / 网页工具替代 |

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 8 项核心功能需求（完整覆盖 `FP-071` ～ `FP-074` 与 `FP-099`，明确界定 `FP-075`/`FP-076` 延后边界）、3 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — Rust `crates/botseat-plugins` 与服务端/Worker 模块边界、清单与安全门禁引擎、PG17 83 表精确映射、状态机、错误处理、正确性属性与验证映射
- 任务清单：[tasks.md](tasks.md) — 人话版分阶段施工任务清单（含 `FP-071` ～ `FP-076`、`FP-099` 逐项追踪矩阵、非功能需求追踪、依赖、边界与验收命令）
- 补充文档：
  - [docs/connectors-and-protocols.md](docs/connectors-and-protocols.md) — 14 类核心连接器 + `T3 Code`（`FP-099` 个人模式内置）接入契约矩阵、完整 HTTP/Webhook/OAuth 接口清单、MCP-JSON 解析兼容规则、错误码全表与 `FP-075`/`FP-076` 通用 MCP 替代指引
  - [docs/README.md](docs/README.md) — 补充文档目录说明
