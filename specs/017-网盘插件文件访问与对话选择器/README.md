# Spec 017：网盘插件宿主 API、权限控制与对话文件选择器

状态：Draft（第 2 版，已按首轮 `codex` 独立复核报告全部 S1–S9、I1–I13、A1–A15 完成全面修订）

## 概述

本 Spec 全面完善 BotSeat 的对话框多源附件上传、聊天附件内容消费、标准化网盘插件宿主 API 以及机器人网盘文件访问的「默认拒绝」权限治理体系，并**全面交付 7 种主流内置网盘/NAS 连接器**（WebDAV、Google Drive、OneDrive、群晖 Synology、飞牛 fnOS、SMB、NFS）：

1. **标准化网盘插件宿主 API**：定义与具体协议解耦的 `storage` 插件能力声明、第三方 MCP 完整 JSON-RPC 协议规范与 Rust `StorageProvider` trait，内置与第三方网盘插件均可零前端改动接入。
2. **机器人文件访问「默认拒绝」双层门禁与插件内独立授权**：权限边界先于存储能力落地——无授权的机器人既无法发现也无法调用任意网盘工具（覆盖 Worker 5 条执行路径及个人/企业双 HTTP 调用入口）；插件详情页提供独立的按连接 × 按机器人权限配置界面（含结构化跨卷目录范围 `allowed_scopes` 与写删审批闭环）。
3. **对话框多源上传、标准多选文件浏览器与真实附件消费**：升级回形针为「本地文件 + 已连接网盘」弹出菜单，提供可复用的液态玻璃多选文件浏览器模态框（支持「多选文件」与「选目录」双模式），经服务端流式直灌 `AssetStore`，并补齐机器人读取已附加聊天文件内容的能力（`ReadChannelAttachment`）。
4. **7 种主流网盘/NAS 连接器全面交付**：内置 `webdav-nas`（升级 + 飞牛/群晖快捷引导）、`google-drive`、`onedrive`、`synology-nas`、`fnos-nas`、`smb-nas`、`nfs-nas`（含 OAuth 2.1 串行自动刷新与统一凭据存储）。

## 已确认的决策

- **2026-12-23（交付范围）**：用户确认本 Spec 为**全面交付**，7 种内置连接器全部纳入 Spec 017 完整交付与验收范围（按阶段渐进验证，最终全量收口）。
- **2026-12-23（截图参考边界）**：参考截图中的「Google 相册」仅作为对话框多源菜单交互形态参考，本 Spec 不单列 Google Photos 专用连接器（第三方实现 `providerKind: "photos"` 契约即可直接接入）。
- **2026-12-23（权限优先级）**：对 `storage` 类工具，以 `plugin_storage_bot_grants` 为唯一权威权限源，不与既有 Spec 010 `ToolPermissionGate` 叠加互相冲突的第二层默认 `Ask` 门禁；审批卡片勾选「不再审批」仅作用于当前 `(connection_id, bot_id)`，绝不写入全局工具 `Allow`。
- **2026-12-23（架构边界）**：所有实际网盘连接执行、OAuth 2.1 刷新与 `AssetStore` 流式读写统一收口在 `botseat-server` 的 `StorageExecutionService`，`botseat-worker` 通过既有的 `BOTSEAT_CONTROL_TOKEN` 内部接口调用，严格保持 `botseat-worker` 不依赖 `botseat-server` 的工作区单向依赖纪律。

## 首轮复核整改摘要（针对 `codex` 复核报告）

- **S1–S3（全调用入口与权威身份闭环）**：将企业插件第二入口 `POST /api/plugins/{plugin_key}/invoke` 与 `POST /api/plugin-connections/{id}/invoke` 统一纳入 `StorageExecutionService`；明确 3 处 `DbPluginToolBridge::new` 覆盖的 5 条生产路径与无有效 `bot_id` 处理；HTTP `/invoke` 通过 `get_authoritative_run_context` 校验权威 `bot_id`/`research_readonly`。
- **S4（跨卷目录授权结构化）**：废弃易串权的 `allowed_roots` + `allowed_paths` 独立数组，改为 `allowed_scopes JSONB`（`[{ rootId, folderId?, path?, label? }]`），并定义 ID 型云盘按需祖先归属解析契约与能力位 `scopedDirectoryGrant`。
- **S5（旧 `webdav_*` 统一与存量升级）**：实现内置 Manifest 能力合并升级与旧 6 个 `webdav_*` 工具名统一映射拦截，并修复 `WEBDAV_ROOT_PATH` 未生效及真实根目录探测问题。
- **S6–S7（聊天附件真实消费与跨模块收口）**：新增独立任务补齐 `ReadChannelAttachment` 受控内部工具与纯附件消息校验；将 Worker 的存储读写、资产落盘与 OAuth 刷新全部通过 Server 内部接口收口。
- **S8–S9（所有权生命周期与审批卡片闭环）**：明确 `config.ownerUserId` 权威读写、修改存储地址/换账号时显式清除旧授权；补齐 `plugin-tool-write` 前端卡片与 `/api/approvals/{id}/approve|deny` 完整闭环。
- **I1–I13 & A1–A15**：修正 `AssetStore` 与聊天 25/200 MiB 分层限额、补全第三方 MCP 协议示例、改用 HTTP `424`（`storage_auth_expired`）防止误触发前端 `401` 登出、补全 `enterpriseLocked` 真实字段、`DurableSend` 改用严格联合类型、跨卷导入返回 `(rootId, itemId, clientItemId)`、补全 7 种连接器依赖与 `deny.toml` 路线表、修正 `crates/botseat-db/src/repos/spec010_plugins.rs` 路径与 `scripts/test-db.sh` 参数、统一带日期中文 `docs/` 文件名，并按建议调整为「先建权限边界、再开放存储能力」的 7 阶段实施顺序。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 8 项功能需求、3 项非功能需求与验收标准
- 设计文档：[design.md](design.md) — 分层架构、第三方宿主协议、PG17 迁移、全入口鉴权、7 种连接器路线与测试策略
- 任务清单：[tasks.md](tasks.md) — 7 个阶段的可执行任务、依赖关系、实机验收与独立复核闭环
- 补充文档：[docs/README.md](docs/README.md) — 第三方 MCP 协议样例、验收清单与实机验收记录

## 与其他 Spec 的关系

- 依赖 [Spec 004](../004-worker合并主进程与事件流/README.md)（`AssetStore` 内容寻址流式资产存储）
- 依赖 [Spec 005](../005-Bot身份记忆群聊与日程/README.md)（对话消息发送、`/api/internal/tools/call`、Bot 资料空间自动索引）
- 依赖 [Spec 010](../010-插件扩展MCP与外部消息/README.md) 与 [Spec 010.1](../010.1-插件连接配置与桌面端可用性/README.md)（插件清单、宿主隔离、`ConnectionPanel`、OAuth 2.1、审批卡片）
- 遵守 [Spec 011](../011-企业空间接入与原Hub兼容/README.md) 与 [双仓协作规范](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)（企业策略白名单、企业 MCP 入口、机器人单所有者与离职交接隔离）
- 复用 [Spec 012](../012-Tauri桌面端液态玻璃与托管Web/README.md)（液态玻璃 `DropdownMenu`、`Modal`、`DurableSendScheduler` 与附件上限约定）
- 复用 [Spec 013](../013-本机屏幕控制与宿主机桥接/README.md)（`botseat-host-bridge` 作为 NFS 本机已挂载卷补充通道）

## 追踪矩阵

| 需求 | 设计章节 | 任务编号 |
| --- | --- | --- |
| 需求 1：标准化网盘插件宿主 API 与第三方 MCP 协议 | `design.md` §2.1–2.2、§3.2.1–3.2.2、§3.3.1–3.3.2 | 1.1、1.2、1.3 |
| 需求 2：机器人文件访问能力与「默认拒绝」双层门禁 | `design.md` §2.3.2、§3.2.3、§3.3.4–3.3.6、§4.1、§6.1–6.3 | 1.1、2.1、2.2、2.3、2.4、2.5 |
| 需求 3：插件内按连接×按机器人独立权限配置 | `design.md` §2.3.3、§3.3.5、§4.1 | 2.1、2.4、5.3、5.4 |
| 需求 4：对话框多源附件入口、流式导入与真实内容消费 | `design.md` §2.3.1、§3.3.3、§3.3.7、§4.2、§5 | 4.1、4.2、4.3、4.4、5.1 |
| 需求 5：标准多选文件浏览器模态框组件 | `design.md` §2.3.1、§3.1、§3.2.2、§4.2、§5.3 | 5.2、5.4 |
| 需求 6：写删审批卡片交互与执行恢复闭环 | `design.md` §2.3.4、§3.3.6、§6.3 | 2.3、5.3、5.4 |
| 需求 7：7 种主流内置网盘/NAS 连接器全面交付与 OAuth 续期 | `design.md` §2.2、§3.3.8、§3.4、§8.1 | 3.1、3.2、6.1、6.2、6.3、6.4、6.5 |
| 需求 8：企业空间边界、旧连接升级与向后兼容 | `design.md` §1.3、§2.3.2、§4.1、§6.4 | 2.2、2.3、3.1、3.2、5.1、6.1–6.5、7.1 |
| 非功能需求 1–3：性能边界、可靠性、脱敏审计与可维护性 | `design.md` §5.3、§7.1–7.4 | 1.2、2.3、3.1、4.1、6.1、7.1 |
| 端到端实机业务验收与独立复核闭环 | `design.md` §7 | 7.1、7.2、7.3 |
