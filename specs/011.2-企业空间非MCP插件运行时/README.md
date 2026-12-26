# Spec 011.2：企业空间非 MCP 插件运行时

状态：DONE

## 概述

[Spec 011](../011-企业空间接入与原Hub兼容/README.md) 在 `FP-082` 中完成了企业空间插件中心的 Hub 策略联动（Default-Deny + Single-Flight + 断连失效）、实时 `install-check`、Pathway 3 私有 `.zip` 插件包 SHA-256 校验下载，以及 Pathway 4 内网 HTTP-MCP 的合成与真实 JSON-RPC 调用。但在 `crates/botseat-server/src/enterprise/plugin_routes.rs` 的 `POST /api/plugins/{plugin_key}/invoke` 入口中，**除存储插件与 Pathway 4 内网 HTTP-MCP 外，其余所有已准入的企业插件（内置原生连接器、Pathway 3 私有 `.zip`/stdio 插件包）均硬编码记录 `failed` 并返回 `501 plugin_runtime_unavailable`**。

与此同时，个人空间已具备完整的内置原生连接器分发（`dispatch_builtin_connector_tool`）、内容寻址插件包缓存（`PluginPackageCache` / `resolve_stdio_connector_launch_with_manifest`）、一次性 `StdioMcpClient` 与常驻 `PersistentConnectorSupervisor` 运行时。

本 Spec 作为 Spec 011 的子规格，在不破坏个人空间零开销与既有安全隔离边界的前提下，为企业空间打通：

1. **内置原生连接器调用链路**：复用 `dispatch_builtin_connector_tool` 与实例本地加密个人凭据，使 Hub 放行的内置连接器（如 `feishu-bot`、`dingtalk-bot`、`wechat`、`siyuan`、`home-assistant`、`amap`、`openstreetmap`、`email`、`codex-host`、`t3-code` 及 11 个通知通道）在企业空间可真实执行并记录调用审计。
2. **企业私有 `.zip` / stdio 插件包运行时**：复用 `StdioMcpClient`、`PersistentConnectorSupervisor` 与 `HttpMcpClient`，对 Hub 下发且经 SHA-256 校验的 `enterprise_custom` 私有插件包执行完整性核验与真实工具调用，同时继续拦截未准入的本地任意 stdio 子进程（`403 enterprise_stdio_forbidden`）。
3. **调用期实时 Hub 权限门禁与撤权停止**：每次调用前均校验 Hub 权限状态（放行 / 停用 / 撤权 / 断连 Fail-Closed），撤权指令实时停止对应常驻子进程；对确实未声明任何执行宿主的纯指令/技能包继续返回 `501 plugin_runtime_unavailable` 并记录 `failed`。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 5 项核心功能需求、3 项非功能需求与量化成功定义
- 设计文档：[design.md](design.md) — 架构路由决策树、完整性校验、凭据兼容、Worker 协同与错误处理
- 任务清单：[tasks.md](tasks.md) — 4 个阶段的可追踪任务、实机业务验收与独立复核闭环
- 补充文档：[docs/README.md](docs/README.md) — 业务验收记录索引

## 与其他 Spec 的关系

- 隶属 [Spec 011](../011-企业空间接入与原Hub兼容/README.md)（`FP-082`）：补齐 Spec 011 中留待后续挂载的非 MCP 插件执行宿主，不改动 Hub 协议契约，不引入任何 Hub 私有代码（严格遵守 [BotSeat 与 Hub 双仓协作规范](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)）。
- 复用 [Spec 010](../010-插件扩展MCP与外部消息/README.md) 与 [Spec 010.6](../010.6-插件扩展架构与外部插件兼容/README.md)：复用内置连接器分发器、stdio 启动解析、`PluginPackageCache`、`.package.json` 标记与 `PersistentConnectorSupervisor`，并完整保留 Spec 010.6 对未准入本地 stdio 子进程的 `enterprise_stdio_forbidden` 约束。
- 复用 [Spec 017](../017-文件存储与网盘统一访问框架/README.md)：保持存储类插件继续走 `StorageExecutionService` 默认拒绝通道，不绕过存储授权门禁。

## 追踪矩阵

| 需求 | 设计章节 | 任务 | 关联对账条目 |
| --- | --- | --- | --- |
| 需求 1：企业内置原生连接器运行时 | `design.md` §2.1、§2.3.1、§3.1、§3.3.2 | 1.1、2.1、2.2、3.1 | `FP-082` |
| 需求 2：企业私有 `.zip` / stdio 插件包运行时 | `design.md` §2.1、§2.3.2、§3.2、§3.3.1、§3.3.2 | 1.1、2.1、2.2、2.4、3.1 | `FP-082` |
| 需求 3：调用期 Hub 权限门禁、撤权停机与调用审计 | `design.md` §2.3.3、§4.2、§5 | 2.2、2.3、3.1 | `FP-082` |
| 需求 4：个人加密凭据兼容与个人模式零回归 | `design.md` §3.2.2、§3.3.1、§5.3 | 2.1、2.2、3.1 | `FP-082` |
| 需求 5：实机 Daemon + PG17 + Mock Hub 端到端业务验收 | `design.md` §7 | 3.1、3.2、4.1、4.2 | `FP-082` |
