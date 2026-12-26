# 设计文档 - 企业空间非 MCP 插件运行时

状态：DONE

## 1. 概述

### 1.1 目标

- 消除 `crates/botseat-server/src/enterprise/plugin_routes.rs` 中对非 HTTP-MCP 插件无条件返回 `501 plugin_runtime_unavailable` 的缺口。
- 以最小复杂度直接复用个人空间已验证的运行时组件（`dispatch_builtin_connector_tool`、`resolve_stdio_connector_launch_with_manifest`、`StdioMcpClient`、`HttpMcpClient`、`PersistentConnectorSupervisor`）。
- 保证调用期 Hub 权限门禁（放行 / 停用 / 撤权 / 断连 Fail-Closed）与 Pathway 3 SHA-256 完整性校验不可绕过，并让 `botseat-worker` 对 Hub 准入私有包保持一致语义。

### 1.2 覆盖需求

- `requirements.md` 需求 1：企业内置原生连接器运行时
- `requirements.md` 需求 2：企业私有 `.zip` 与 stdio 插件包运行时
- `requirements.md` 需求 3：调用期 Hub 权限门禁、撤权停机与无宿主兜底
- `requirements.md` 需求 4：个人加密凭据兼容与个人模式零回归
- `requirements.md` 需求 5：端到端实机业务验收

### 1.3 技术约束

- 后端：Rust 2024 Workspace（`botseat-plugins`、`botseat-server`、`botseat-worker`、`botseat-daemon`），遵守单向依赖纪律（`botseat-core` 零 IO，`server` 与 `worker` 共享 `botseat-plugins`）。
- 数据存储：PostgreSQL 17，复用既有 `plugin_installations`（含 `package_archive` 列）、`plugin_connections`（含 `secrets_enc` 列）与 `plugin_invocations`，**无需新增迁移**。
- 认证授权：沿用 Spec 011 的 Ed25519 验签/Shadow Session 与 `EnterprisePluginPolicyService`（`x-botseat-enterprise-id`、`x-botseat-member-id`、`x-hub-internal-token`）。
- 双仓边界：不引入任何 Hub 私有代码，所有测试与验收均通过测试内轻量本地 Mock Hub 完成。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    Req["POST /api/plugins/:pluginKey/invoke"] --> Policy["EnterprisePluginPolicyService.enforce_runtime_invocation\n(实时/TTL Hub 权限校验 + Fail-Closed)"]
    Policy -->|"未授权/停用/撤权"| Deny403["403 enterprise_plugin_revoked / not_authorized"]
    Policy -->|"Hub 不可达"| Deny503["503 enterprise_plugin_policy_unavailable"]
    Policy -->|"允许"| Storage{"Spec 017 存储工具?"}
    Storage -->|"是"| StorageSvc["StorageExecutionService (默认拒绝)"]
    Storage -->|"否"| EntMcp{"Pathway 4 enterprise_mcp?"}
    EntMcp -->|"是"| McpRpc["call_enterprise_mcp_jsonrpc"]
    EntMcp -->|"否"| Integrity{"Pathway 3 enterprise_custom?"}
    Integrity -->|"校验/缺盘自愈失败"| FailSha["400 plugin_package_sha256_mismatch + 记 failed"]
    Integrity -->|"通过或非私有包"| Dispatch{"运行时路由决策"}
    Dispatch -->|"1. persistentState stdio"| Sup["PersistentConnectorSupervisor\n(白名单内置 / 已核验私有包)"]
    Dispatch -->|"2. HTTP MCP endpoint"| HttpMcp["HttpMcpClient"]
    Dispatch -->|"3. 一次性 stdio command"| StdioMcp["StdioMcpClient\n(个人模式 / 已核验私有包)"]
    Dispatch -->|"4. 内置原生连接器"| Builtin["dispatch_builtin_connector_tool"]
    Dispatch -->|"5. 无执行宿主"| Unavail501["501 plugin_runtime_unavailable + 记 failed"]
    McpRpc --> Audit["plugin_invocations\ncompleted / failed"]
    Sup --> Audit
    HttpMcp --> Audit
    StdioMcp --> Audit
    Builtin --> Audit
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-plugins/src/enterprise_policy/private_package.rs` | Pathway 3 私有 `.zip` 下载、SHA-256 强校验、单层包装目录剥离、安全解压、写入 `.package.json` 标记、提供统一完整性校验函数 | Hub `.zip` 字节流、`expected_sha256`、`cache_root` | `InstalledPrivatePackage`（含 `install_path`、`manifest`、`archive_bytes`）与完整性布尔结果 |
| `crates/botseat-server/src/enterprise/plugin_routes.rs` | 企业插件安装、凭据连接、调用期 Hub 权限门禁、Pathway 3 完整性复核与全链路运行时分发及 `plugin_invocations` 审计 | HTTP 请求、`AuthContext`、`AppState` | 工具调用结果 JSON 或标准错误码 + DB 审计行 |
| `crates/botseat-server/src/enterprise/template_routes.rs` | 接收撤权指令后除撤销 DB 连接外，同步停止 `connector_supervisor` 对应常驻子进程 | `EnterprisePolicyDirective` 列表 | 缓存失效、DB 连接置 `revoked`、常驻进程终止 |
| `crates/botseat-worker/src/plugins/runtime_bridge.rs` | `DbPluginToolBridge` 在企业空间识别经 SHA-256 核验的 `enterprise_custom` 私有包并放行其 stdio/常驻运行时，继续阻断未准入本地 stdio | Bot 工具调用上下文、`Spec010PluginRepo`、`policy_hook` | 工具执行结果或 `403 enterprise_stdio_forbidden` |

### 2.3 关键流程

#### 2.3.1 企业内置原生连接器调用流程

1. 规范化 `plugin_key`，查询 `plugin_installations` 并执行 `enforce_runtime_invocation`（Hub 禁用/撤权返回 `403 enterprise_plugin_revoked`，断连返回 `503`）。
2. 解析当前用户可见的 `Ready` 连接（若请求显式携带 `connectionId` 且不匹配，返回 `404 plugin_connection_unavailable`）。
3. 解密 `secrets_enc`（双格式兼容 JSON 对象与历史裸 token 字节串），并提取连接 `values`（兼容 `config.values` 与顶层 `config` 字段）。
4. 解析内置连接器键（支持精确内置键与别名 `feishu`→`feishu-bot`、`dingtalk`→`dingtalk-bot`）；对 `wechat`/`feishu-bot`/`dingtalk-bot` 注入已观测外部 peer，对 `email` 注入 `BOTSEAT_PLUGIN_ACCOUNT_ID`。
5. 调用 `dispatch_builtin_connector_tool`，成功后写入 `plugin_invocations(status='completed')` 并返回 `transport: "builtin"`；失败后脱敏写入 `plugin_invocations(status='failed')` 并返回映射错误。

#### 2.3.2 企业私有 `.zip` / stdio 插件包安装与调用流程

1. **安装期**：`POST /api/plugins/{plugin_key}/install` 绕过本地缓存调用 Hub `install-check`；对 `enterprise_custom` 下载 `.zip`，校验精确字节 SHA-256、拦截路径穿越与符号链接、若存在单层包装目录且内含 `plugin.json` 则将 `install_path` 定位至清单所在目录、对含 `#!` 的脚本设置可执行位、写入 `.package.json`（含 `pluginKey`、`version`、`sha256`、`sourceOrigin: "enterprise_custom"`、`fileCount`），并将原始 `.zip` 持久化到 `plugin_installations.package_archive`、在 `manifest` 中写入 `"sourceOrigin": "enterprise_custom"`。
2. **调用期完整性核验**：若 `allowed_item.source_origin == "enterprise_custom"`：
   - 核验 `inst.sha256` 与 `allowed_item.package_sha256` 一致，且 `verify_extracted_package_integrity(install_path, expected_sha)` 为真。
   - 若磁盘目录缺失，优先校验 PG17 `package_archive` 的 SHA-256 与 `expected_sha` 一致后重新解压至 `<cache_root>/<plugin_key>/<expected_sha>`；若摘要已更新或归档缺失且 Hub 提供了 `packageDownloadPath`，则向 Hub 重新下载并强制校验 SHA-256，更新安装记录。
   - 任一摘要不匹配均 Fail-Closed，写入 `plugin_invocations(status='failed')` 并返回 `plugin_package_sha256_mismatch`。
3. **运行时分发**：从 `inst.manifest` 解析 `PluginManifest`（若为精简 JSON 私有清单则降级解析其 `connections[0]` 或顶层 `command`/`args`/`endpoint`/`persistentState`）：
   - 若声明 `persistentState = true`：经 `PersistentConnectorSupervisor`（`SupervisedConnectorTransport`）执行，**绝不将明文密钥写入 `PersistentConnectorSpec` / `supervisor.json`**。
   - 若声明 `transport = "http"` 且存在有效端点：经 `HttpMcpClient` 携带解密后的 `headers`/Bearer Token 执行。
   - 若声明 `stdio` `command`（且非 `botseat-connector`）：企业模式下仅对经核验的 `enterprise_custom` 放行（否则返回 `403 enterprise_stdio_forbidden` 并记 `failed`），经 `resolve_stdio_connector_launch_with_manifest` 解析 `${PLUGIN_ROOT}`、非密钥 `values`、解密 `secrets` 与 `BOTSEAT_RUNTIME_*` 后通过 `StdioMcpClient` 执行。
   - 若 MCP 返回 `isError = true` 或传输错误：写入 `plugin_invocations(status='failed')` 并返回脱敏错误；成功写入 `completed`。

#### 2.3.3 策略撤权与常驻子进程停止流程

1. 收到 `APP_PLUGIN_POLICY_CHANGED`、`TOOL_SUSPENDED`、`MEMBER_REVOKED`、`PLUGIN_DISABLED` 或 `PLUGIN_SUSPENDED` 指令时，`template_routes::apply_directives` 先调用 `state.enterprise.plugin_policy.invalidate_all().await`。
2. 对指定 `plugin_key`：查询该插件关联的连接列表，逐个调用 `state.connector_supervisor.stop(&conn.id.to_string(), &norm).await` 停止常驻子进程，并执行 `plugin_repo.revoke_connections_for_plugins`。
3. 对 `member_revoked`：调用 `state.connector_supervisor.stop_all().await` 并撤销全部非白名单连接。
4. 后续调用进入 `enforce_runtime_invocation` 立即被 `403 enterprise_plugin_revoked` 拦截，而 `DELETE /api/plugins/{plugin_key}` 仍始终允许清理安装与连接。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4

- `private_package.rs`：新增 `.package.json` 标记写入、单层包装目录解析、`archive_bytes` 透传，以及 `verify_extracted_package_integrity` / `is_verified_enterprise_custom_installation`。
- `plugin_routes.rs`：扩展 `ConnectPluginRequest` 支持 `values`/`secrets`；在 `post_invoke_plugin_tool` 中挂载统一的非 MCP 运行时分发器（常驻 stdio → HTTP MCP → 一次性 stdio → 内置原生连接器 → 501 无宿主兜底）。
- `template_routes.rs`：在插件撤权分支联动停止 `connector_supervisor`。
- `runtime_bridge.rs`：`DbPluginToolBridge` 与 `resolve_supervised_connector_transport` 复用 `is_verified_enterprise_custom_installation` 放行 Hub 准入私有包。

### 3.2 数据结构

覆盖需求：2、4

#### 3.2.1 `InstalledPrivatePackage`（`crates/botseat-plugins/src/enterprise_policy/private_package.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `plugin_key` | `String` | 是 | 规范化插件键 | 仅允许 `[a-z0-9_-]` |
| `sha256` | `String` | 是 | 原始 `.zip` 字节 SHA-256（小写 64 位十六进制） | 必须严格等于 Hub `packageSha256` |
| `install_path` | `String` | 是 | 解压后的插件根目录（含 `plugin.json` 与 `.package.json`） | 绝对路径，位于 `cache_root/<key>/<sha256>` 下 |
| `version` | `String` | 是 | 清单版本号 | 默认 `"1.0.0"` |
| `manifest` | `serde_json::Value` | 是 | 解析后的 `plugin.json` 对象 | 保留 `connections`、`setupFields` 等字段 |
| `extracted_files` | `Vec<String>` | 是 | ZIP 内提取的相对路径清单 | 不包含内部标记文件 `.package.json` |
| `archive_bytes` | `Vec<u8>`（`#[serde(skip)]`） | 是 | 校验通过的原始 `.zip` 字节 | 用于持久化到 `plugin_installations.package_archive` |

#### 3.2.2 `ConnectPluginRequest`（`crates/botseat-server/src/enterprise/plugin_routes.rs`）

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `account_label` | `String` | 否 | 连接账号标签 | 默认 `"default"` |
| `config` | `serde_json::Value` | 否 | 非敏感连接配置（可含 `values`） | 服务端覆盖 `ownerUserId` |
| `values` | `Option<serde_json::Value>` | 否 | 快捷非敏感配置字段 | 若为对象则合并写入 `config.values` |
| `secrets` | `Option<serde_json::Value>` | 否 | 结构化敏感凭据键值（含 `env`、`headers` 或连接器密钥） | 加密存储于 `secrets_enc`，绝不回显 |
| `access_token` | `Option<String>` | 否 | 兼容 Pathway 4 与单 token 场景的个人访问令牌 | 合并写入加密凭据对象的 `accessToken`/`token` |

### 3.3 接口契约

覆盖需求：1、2、3、4

#### 3.3.1 `POST /api/plugins/{plugin_key}/connections`

- 类型：HTTP
- 路径：`POST /api/plugins/{plugin_key}/connections`
- 输入：`ConnectPluginRequest` JSON + `AuthContext`
- 输出：`201 Created`，`{ "connection": PluginConnection }`（不含明文密钥）
- 校验：企业模式下先执行 `enforce_runtime_invocation`；服务端强制覆写 `config.ownerUserId = auth.user_id`
- 错误：`403 enterprise_plugin_revoked` / `enterprise_plugin_not_authorized`、`503 enterprise_plugin_policy_unavailable`

#### 3.3.2 `POST /api/plugins/{plugin_key}/invoke`

- 类型：HTTP
- 路径：`POST /api/plugins/{plugin_key}/invoke`
- 输入：`InvokePluginToolRequest`（`toolName`、`arguments`、`connectionId`、`botId`、`runId`、`callId`、`researchReadonly`）
- 输出：`200 OK`
  ```json
  {
    "callId": "call-...",
    "pluginKey": "corp-stdio-tool",
    "transport": "builtin | stdio | stdio_persistent | mcp_http | enterprise_mcp_http",
    "result": {}
  }
  ```
- 校验：始终先执行 Hub 权限校验；显式 `connectionId` 必须存在且属于当前用户并处于 `ready` 状态；`enterprise_custom` 必须通过 SHA-256 完整性校验；非准入企业 stdio 子进程返回 `403 enterprise_stdio_forbidden`。
- 错误：`400 plugin_package_sha256_mismatch`、`403 enterprise_plugin_revoked` / `enterprise_plugin_not_authorized` / `enterprise_stdio_forbidden`、`404 plugin_connection_unavailable` / `plugin_tool_not_found`、`409 enterprise_plugin_disabled`、`501 plugin_runtime_unavailable` / `connector_runtime_unavailable`、`503 enterprise_plugin_policy_unavailable` / `plugin_tool_error`。

## 4. 数据与状态模型

### 4.1 数据关系

- `plugin_installations`（按 `plugin_key` 唯一）：保存 `version`、`manifest`、`install_path`、`sha256` 与 `package_archive`（仅私有包写入）。
- `plugin_connections`（按 `plugin_key` + `account_label`）：保存个人非敏感 `config`（含 `ownerUserId` 与 `values`）与加密 `secrets_enc`。
- `plugin_invocations`（按 `call_id` 唯一）：记录每次工具调用的 `connection_id`、`bot_id`、`run_id`、`tool_name`、`status`（`completed` / `failed`）、`error` 与 `completed_at`。

### 4.2 状态流转

| 调用结果 | `plugin_invocations.status` | HTTP 状态码 | 说明 |
| --- | --- | --- | --- |
| Hub 权限拦截（撤权/禁用/未授权/断连） | 不写入或按门禁提前拦截 | `403` / `409` / `503` | 阻断在任何运行时启动之前 |
| 私有包 SHA-256 校验失败 | `failed` | `400` | `plugin_package_sha256_mismatch` |
| 非准入企业 stdio 拦截 | `failed` | `403` | `enterprise_stdio_forbidden` |
| 内置连接器 / stdio / HTTP MCP 执行成功 | `completed` | `200` | 返回真实结果与 `transport` 标识 |
| 内置连接器 / stdio / HTTP MCP 执行失败或 `isError=true` | `failed` | `400` / `403` / `404` / `501` / `503` | 记录脱敏后错误信息 |
| 无可执行宿主（如纯说明/技能私有包） | `failed` | `501` | `plugin_runtime_unavailable` |

## 5. 错误处理

### 5.1 错误类型

- `enterprise_plugin_revoked`（403）：已安装插件被 Hub 停用或移出白名单。
- `enterprise_plugin_policy_unavailable`（503）：Hub 策略不可达或 5xx，Fail-Closed。
- `plugin_package_sha256_mismatch`（400）：私有 `.zip` 下载包或本地缓存摘要与 Hub 权威摘要不一致。
- `enterprise_stdio_forbidden`（403）：企业空间尝试运行未经 Hub `enterprise_custom` 准入与白名单允许的本地 stdio 命令。
- `plugin_runtime_unavailable`（501）：插件未挂载任何内置/stdio/HTTP MCP 执行宿主。
- `plugin_tool_error`（503）：MCP 工具返回 `isError = true` 或子进程执行异常。

### 5.2 错误响应格式

沿用 `botseat-server` 统一 `ApiError` JSON 格式：

```json
{
  "error": {
    "code": "enterprise_plugin_revoked",
    "message": "Plugin 'corp-stdio-tool' has been revoked by enterprise policy",
    "retryable": false
  }
}
```

### 5.3 处理策略

1. 敏感凭据脱敏：在将连接器/子进程错误写入 `plugin_invocations.error` 或返回客户端前，使用 `redact_text` 对当前连接所有解密密钥值进行脱敏替换。
2. `secrets_enc` 兼容：读取时先尝试 JSON 对象反序列化；若非 JSON 对象且为非空 UTF-8 字符串，兼容视作个人 `accessToken`/`token`。
3. 零持久化明文密钥：常驻连接器构造 `PersistentConnectorSpec` 时严格传入空密钥对象 `&json!({})`，不在 `supervisor.json` 中落盘明文密钥。

## 6. 正确性属性

### 6.1 属性 1：Hub 权限门禁先于一切执行

*对于任何* 企业空间调用请求，系统都必须在启动任何内置连接器请求、下载刷新或 stdio 子进程之前完成 Hub 权限评估；若策略为停用、撤权或不可用，则子进程启动次数与上游调用次数均为 0。

**验证需求：** `requirements.md` 需求 3（验收 3.1–3.3）

### 6.2 属性 2：私有包执行摘要强一致

*对于任何* 企业 `enterprise_custom` 私有插件包调用，磁盘执行目录 `.package.json` 中的 `sha256` 必须与 Hub 策略中的权威 `packageSha256` 完全一致；任何摘要篡改或不一致都必须 Fail-Closed 拒绝执行并记录 `failed`。

**验证需求：** `requirements.md` 需求 2（验收 2.1–2.2）

### 6.3 属性 3：调用审计无伪造成功

*对于任何* 进入执行阶段的调用，`plugin_invocations` 必须准确反映真实结果（成功记 `completed`，失败/无宿主/摘要不匹配记 `failed`），不得返回虚假成功。

**验证需求：** `requirements.md` 需求 1（验收 1.2–1.3）、需求 2（验收 2.3–2.5）、需求 3（验收 3.5）

## 7. 测试策略

### 7.1 单元测试

- `crates/botseat-plugins/src/enterprise_policy/private_package.rs`：`.package.json` 标记生成、包装目录剥离、SHA-256 完整性核验与篡改拦截、`is_verified_enterprise_custom_installation` 判定。
- `crates/botseat-server/src/enterprise/plugin_routes.rs`：密钥双格式解密、内置连接器键规范化、精简私有清单连接器提取。

### 7.2 集成测试（临时 PG17）

- `crates/botseat-server/tests/spec011_2_enterprise_non_mcp_runtime_pg.rs`（经 `bash scripts/test-db.sh` 执行）：
  - 企业内置原生连接器（如 `siyuan` / `dingtalk-notify` / `feishu-bot`）安装、连接、真实调用与 `plugin_invocations = completed` 核验，及错误时记 `failed`。
  - 企业 Pathway 3 私有 `.zip` 一次性 stdio 与常驻 stdio（`persistentState: true`）插件包下载、SHA-256 校验、真实调用与 `completed` 核验；篡改摘要包被 `plugin_package_sha256_mismatch` 拒绝；撤权指令停止常驻进程并阻断后续调用（`403 enterprise_plugin_revoked`）；Hub 断连返回 `503`；未准入本地 stdio 仍返回 `403 enterprise_stdio_forbidden`；纯说明私有包仍返回 `501 plugin_runtime_unavailable` + `failed`。
  - 个人模式内置连接器与 stdio 插件零 Hub 调用回归验证。
- 回归执行既有测试集：`spec011_enterprise_e2e`、`spec010_6_extensible_plugins_pg`、`spec010_6_plugins_worker_pg`。

### 7.3 端到端业务验收

- 在一次性临时 PostgreSQL 17 容器上启动真实 `botseat-daemon` 二进制并对接本地 Mock Hub HTTP 服务，通过真实 HTTP 客户端端到端回放内置连接器、私有 stdio 包、摘要校验失败、撤权阻断与撤权后卸载全流程，结果记录至 `docs/20261226-企业空间非MCP插件运行时业务验收记录.md`。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.3.1、§3.3.2 | `spec011_2_enterprise_non_mcp_runtime_pg` + 实机 Daemon 验收 |
| `requirements.md` 需求 2 | `design.md` §2.3.2、§3.2.1 | `private_package` 单测 + `spec011_2_enterprise_non_mcp_runtime_pg` + `spec010_6_*` 回归 + 实机 Daemon 验收 |
| `requirements.md` 需求 3 | `design.md` §2.3.3、§4.2、§5 | `spec011_2_enterprise_non_mcp_runtime_pg` + `spec011_enterprise_e2e` + 实机 Daemon 验收 |
| `requirements.md` 需求 4 | `design.md` §3.2.2、§3.3.1、§5.3 | `plugin_routes` 单测 + `spec011_2_enterprise_non_mcp_runtime_pg` |
| `requirements.md` 需求 5 | `design.md` §7.3 | 实机 `botseat-daemon` 业务验收记录 + 独立 Agent 复核 |

## 8. 风险与待确认项

### 8.1 风险

- **Spec 010.6 企业 stdio 门禁回归风险**：若放宽 `enterprise_stdio_forbidden` 范围过大，会导致既有 `spec010_6_plugins_worker_pg` 与 `spec010_6_extensible_plugins_pg` 失败。缓解措施：仅对同时满足 `manifest.sourceOrigin == "enterprise_custom"` 且 `.package.json` 摘要核验通过的 Hub 私有包放行，其余本地 stdio 一律保持 `403 enterprise_stdio_forbidden`。
- **现有 `spec011_enterprise_e2e` 兼容性风险**：既有黑盒测试使用纯说明 `corp-private-zip`（不含 `connections`）断言 `501 plugin_runtime_unavailable` + `failed`。缓解措施：无任何内置/stdio/HTTP MCP 宿主的包继续落入 501 兜底分支。

### 8.2 待确认项

- 无阻塞待确认项；后续若 Hub 为 `enterprise_custom` 引入独立运行态密钥注入协议，可在现有 `ConnectPluginRequest.secrets` 基础上平滑扩展。
