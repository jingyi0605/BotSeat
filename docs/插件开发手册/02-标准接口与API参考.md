# 02 - 标准接口与 API 参考

本文档完整列出外部插件开发涉及的所有契约：`plugin.json` v1 清单规范、变量占位符、标准 MCP 协议细节、6 类宿主专属角色（Host-Only Roles）、跨平台运行时资产（`runtimeAssets`）以及 BotSeat 平台 HTTP 接口。

> **实时 JSON Schema**：任何已登录的 BotSeat 服务均提供 `GET /api/plugins/schema`（兼容 `/api/v0/plugins/schema`），直接返回 `PluginManifest` 的权威 JSON Schema，可用于 IDE 自动补全与 CI 校验。

---

## 一、`plugin.json` v1 清单契约

### 1.1 顶层字段

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `schemaVersion` | `number` | 是 | 固定填 `1` |
| `key` | `string` | 是 | 全局唯一插件标识，小写字母/数字/连字符/点号（长度 2–64，如 `acme-weather`） |
| `version` | `string` | 是 | 语义化版本号（如 `"1.0.0"`），用于升级差异检测与回滚 |
| `name` | `{ en, zhCn? }` | 是 | 插件显示名称，强烈建议同时填写 `en` 与 `zhCn` |
| `description` | `{ en, zhCn? }` | 是 | 插件简介，将展示在插件中心卡片与市场详情页 |
| `components` | `string[]` | 是 | 包含组件类型数组，可选值：`"mcp"`、`"skills"` |
| `iconDataUrl` | `string` | 否 | 图标（`data:image/...` 或公开 `https://` URL） |
| `personalModeOnly` | `boolean` | 否 | 若为 `true`，明确标记仅限个人空间使用（默认 `false`） |
| `author` | `{ name, url?, email? }` | 否 | 作者信息 |
| `connections` | `PluginConnectorDef[]` | 否 | MCP 连接器定义（含 `components: ["mcp"]` 时必填） |
| `skills` | `PluginSkillDef[]` | 否 | 技能定义（含 `components: ["skills"]` 时必填） |
| `setupFields` | `PluginFieldDef[]` | 否 | 插件级通用配置字段（也可定义在 `connections[*].setup.fields`） |
| `runtimeAssets` | `RuntimeAssetPin[]` | 否 | 按平台锁定的外部二进制资产（见第四节） |

### 1.2 `connections[*]` 连接器定义

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | `string` | 连接器 ID（通常为 `"main"`） |
| `transport` | `"http" \| "stdio"` | 传输协议 |
| `auth` | `"none" \| "token" \| "oauth" \| "device_link" \| "manual"` | 认证方式 |
| `endpoint` | `string` | `transport: "http"` 时必填，支持 `${FIELD_NAME}` 模板（如 `"${SERVER_URL}/mcp"`） |
| `command` | `string` | `transport: "stdio"` 时必填（如 `"node"`、`"python3"`、`"${BOTSEAT_RUNTIME_MY_CLI}"`） |
| `args` | `string[]` | 启动参数数组，支持 `${PLUGIN_ROOT}` 与 `${FIELD_NAME}` |
| `cwd` | `string` | 工作目录，支持 `${PLUGIN_ROOT}`（建议打包插件显式设为 `"${PLUGIN_ROOT}"`） |
| `env` | `Record<string, string>` | 注入子进程的环境变量映射，支持 `${PLUGIN_ROOT}` 与 `${FIELD_NAME}` |
| `persistentState` | `boolean` | 设为 `true` 时由 Worker `PersistentConnectorSupervisor` 长驻托管 |
| `setup` | `{ fields, instructions?, instructionsI18n? }` | 用户配置表单字段与引导说明 |
| `tools` | `PluginToolDef[]` | 可选静态工具元数据覆写（通常由 MCP `tools/list` 动态发现） |
| `events` / `notifications` / `messaging` / `deviceLink` / `storage` / `workTracking` | `object` | 宿主专属角色声明（见第三节） |

### 1.3 `setup.fields[*]` 表单字段与占位符规则

```json
{
  "name": "API_TOKEN",
  "label": "API Token",
  "description": "在服务商控制台生成的访问令牌",
  "placeholder": "sk-...",
  "required": true,
  "secret": true,
  "format": "string"
}
```

- **可用变量占位符**：
  - `${PLUGIN_ROOT}`：自动替换为当前插件在 `PluginPackageCache` 中的绝对落盘目录（同时注入 `BOTSEAT_PLUGIN_ROOT` 环境变量）。
  - `${FIELD_NAME}`：按优先级解析自：用户填写的 `values` / 解密后的 `secrets` → 清单中非敏感字段（`secret: false`）的 `default` 默认值。
- **密钥红线**：名称含 `token`、`secret`、`password`、`key`、`cookie`、`credential` 等敏感字段**必须设置 `"secret": true` 且不提供 `default`**。
- **HTTP 自动认证头**：若连接配置了密钥 `token`、`API_TOKEN`、`GITHUB_TOKEN`、`access_token` 或 `oauth.access_token`，宿主调用 HTTP MCP 时会自动附加 `Authorization: Bearer <token>`（除非 `headers` 已显式指定 `Authorization`）。

### 1.4 `skills[*]` 技能定义

```json
{
  "slug": "getting-started",
  "name": "Getting started",
  "description": "说明何时以及如何调用本插件工具",
  "path": "skills/getting-started/SKILL.md"
}
```

- `path` 支持直接指向文件（如 `"skills/getting-started/SKILL.md"`）或目录（如 `"skills/getting-started"`，自动解析该目录下的 `SKILL.md`）。
- 也可直接内联 `content` 字符串；当包内存在对应文件时，宿主安装或升级会自动从包文件提取正文并同步至 `saved_skills`。

---

## 二、标准 MCP 协议契约

### 2.1 `stdio` 传输要求

- 使用 **换行分隔的 JSON-RPC 2.0（NDJSON）**：每条 JSON-RPC 消息独占一行，以 `\n` 结尾。
- **`stdout` 严禁输出任何非 JSON-RPC 内容**；所有调试日志必须写往 `stderr`。
- 必须处理以下方法：
  1. `initialize`：返回 `{ protocolVersion, capabilities: { tools: {} }, serverInfo: { name, version } }`。
  2. `notifications/initialized`：无 `id` 的通知消息，**不得**向 `stdout` 回写响应。
  3. `tools/list`：返回 `{ tools: [...], nextCursor?: "..." }`；支持游标分页（最多 100 页 / 10,000 工具）。
  4. `tools/call`：入参 `{ name, arguments }`，返回 `{ content: [{ type: "text", text: "..." }], structuredContent?: {...}, isError?: boolean }`。

### 2.2 Streamable HTTP & Legacy SSE 要求

- **Streamable HTTP (`2025-03-26`)**：
  - `POST <endpoint>` 发送 JSON-RPC 请求，携带 `Accept: application/json, text/event-stream`。
  - 服务端若返回 `Mcp-Session-Id` 响应头，宿主会自动保存并在后续所有请求中透传；若后续遇 `404` 会话过期，宿主对只读 `tools/list` 会自动重新 `initialize` 一次（绝不自动重放可能产生副作用的 `tools/call`）。
  - 响应体支持 `application/json` 或 `text/event-stream`（按请求 `id` 精确匹配响应事件，忽略进度/日志通知）。
- **Legacy SSE (`2024-11-05`) 降级**：
  - 当端点对 `POST` 返回 `400` / `404` / `405` / `501` 时，宿主自动降级建立 `GET` SSE 长连接并读取 `event: endpoint`。
  - **同源校验**：`event: endpoint` 返回的 POST 地址必须与原端点同源（scheme + host + port 一致），跨源地址会被拒绝。

### 2.3 工具注解（`annotations`）与 Bot 权限门禁映射

| MCP 工具声明 | BotSeat 默认策略 | 说明 |
| --- | --- | --- |
| `annotations.readOnlyHint: true` | **Allow（免审批直通）** | 普通对话与只读研究子代理（`research_readonly`）均可直接调用 |
| 未声明或 `readOnlyHint: false` | **Ask（弹出审批卡）** | 执行前向用户发起一次性写入审批；用户可在设置中改为 Allow/Block |
| `annotations.destructiveHint: true` | **Ask（高危破坏性警示）** | 在审批卡中突出显示破坏性操作风险 |
| `_meta: { "hostOnly": true }` 或 `_meta: { "botseat/hostOnly": true }` | **Host-Only（隐藏）** | 不进入 Bot 工具列表，拒绝 Bot 调用，仅宿主后台服务可调 |

---

## 三、宿主专属角色（Host-Only Roles）API

在 `connections[*]` 中声明以下字段即可接入 BotSeat 宿主级平台能力。所有角色声明的工具名称都会自动归入 `HostOnlyToolSet`，不会暴露给 Bot。

### 3.1 事件轮询与例程唤醒（`events`）

```json
"events": {
  "pollTool": "poll_events",
  "intervalSeconds": 60,
  "longPoll": false,
  "waitSeconds": 20,
  "source": "plugin"
}
```

- **调用入参**：`{ "cursor": "<string|null>", "waitSeconds": 20, "limit": 50 }`
- **期望返回**（`structuredContent` 或 `content[0].text` 为 JSON）：
  ```json
  {
    "events": [
      {
        "id": "evt-001",
        "eventType": "issue.created",
        "text": "新建工单 #42：修复登录超时",
        "actor": "alice",
        "resourceId": "issue-42",
        "occurredAt": "2026-12-25T10:00:00Z"
      }
    ],
    "nextCursor": "cursor-2"
  }
  ```

### 3.2 外发通知通道（`notifications`）

```json
"notifications": {
  "deliverTool": "deliver_notification",
  "maxTextChars": 4000,
  "supportsPriority": false
}
```

- **调用入参**：
  ```json
  {
    "deliveryId": "<uuid>",
    "category": "action | bot_message | routine | test",
    "title": "通知标题",
    "body": "通知正文",
    "occurredAt": "2026-12-25T10:00:00Z",
    "notification": {
      "category": "test",
      "title": "通知标题",
      "body": "通知正文",
      "occurredAt": "2026-12-25T10:00:00Z"
    }
  }
  ```
- **期望返回**：
  ```json
  {
    "status": "sent",
    "providerMessageId": "msg-123"
  }
  ```
  失败时返回 `{ "status": "failed", "retryable": true, "retryAfterSeconds": 30, "message": "rate limited" }`。

### 3.3 外部消息双向对话（`messaging`）

```json
"messaging": {
  "platform": "my-chat",
  "inbound": { "pollTool": "poll_messages" },
  "outbound": { "deliverTool": "send_message" }
}
```

- 入站 `pollTool` 接收 `{ "cursor": "<string|null>" }`，返回 `{ "messages": [ExternalMessageEnvelope...] }`（支持 `structuredContent` 或 JSON 文本）。
- 出站 `deliverTool` 由 Worker 投递服务按 24 小时幂等键与退避策略调用。

### 3.4 设备扫码配对（`deviceLink`）

需与 `"persistentState": true` 搭配使用：

```json
"deviceLink": {
  "startTool": "start_link",
  "statusTool": "link_status",
  "finishTool": "finish_link",
  "cancelTool": "cancel_link",
  "removeTool": "unlink_device"
}
```

- `statusTool` 返回 `{ "linked": true | false, "phase": "ready" | "syncing", "sessionId": "..." }`。
- `startTool` 返回 `{ "sessionId": "...", "qrCodeDataUrl": "data:image/png;base64,...", "expiresAt": 1798192000000 }`。

### 3.5 统一网盘/存储（`storage`）

声明 `storage` 后，插件将接入 BotSeat 统一文件选择器与按 Bot 默认拒绝目录授权体系（`StorageBotGrant`）：

```json
"storage": {
  "listRootsTool": "list_roots",
  "listEntriesTool": "list_entries",
  "statEntryTool": "stat_entry",
  "fetchFileTool": "fetch_file",
  "uploadFileTool": "upload_file",
  "mkdirTool": "mkdir",
  "moveEntryTool": "move_entry",
  "deleteEntryTool": "delete_entry",
  "searchEntriesTool": "search_entries"
}
```

### 3.6 任务追踪与签名 Webhook（`workTracking`）

```json
"workTracking": {
  "scopeTool": "list_scopes",
  "listTool": "list_sessions",
  "createdByTool": "create_session",
  "webhookSupported": true
}
```

- 外部系统可向 `POST /api/plugin-webhooks/:connectionId` 推送事件（使用连接密钥 HMAC-SHA256 签名，宿主提供 24 小时幂等防重）。

---

## 四、跨平台运行时资产（`runtimeAssets`）

当插件依赖特定平台二进制（例如 CLI 工具）时，**不要把几十 MB 的二进制塞进 ZIP 包**，而是在 `plugin.json` 中通过 `runtimeAssets` 声明 HTTPS 下载源与 SHA-256 校验值：

```json
"runtimeAssets": [
  {
    "name": "my-cli",
    "version": "1.2.0",
    "optional": false,
    "sources": {
      "linux-x64": {
        "url": "https://github.com/you/my-cli/releases/download/v1.2.0/my-cli-linux-x64.tar.gz",
        "sha256": "<64位小写hex>",
        "maxBytes": 16777216,
        "maxExtractedBytes": 67108864,
        "format": "tar.gz",
        "path": "bin/my-cli",
        "executable": true
      },
      "darwin-arm64": {
        "url": "https://github.com/you/my-cli/releases/download/v1.2.0/my-cli-darwin-arm64.tar.gz",
        "sha256": "<64位小写hex>",
        "maxBytes": 16777216,
        "format": "tar.gz",
        "path": "bin/my-cli",
        "executable": true
      }
    }
  }
]
```

- 支持的平台键：`linux-x64`、`linux-arm64`、`darwin-arm64`、`darwin-x64`、`win32-x64`。
- 支持的格式：`raw`（单文件）、`tar.gz`、`zip`。
- 启动连接器前，`ManagedRuntimeCache` 会流式限额下载、校验 SHA-256、安全解压并注入环境变量 `BOTSEAT_RUNTIME_<UPPER_SNAKE_NAME>`（例如上例为 `BOTSEAT_RUNTIME_MY_CLI`），你可直接用于 `command` 或脚本中。

---

## 五、平台 HTTP 管理与市场 API 一览

所有接口同时支持 `/api/...` 与 `/api/v0/...` 前缀（需已登录会话 Cookie 或 Bearer Token）：

| 类别 | 方法与路径 | 说明 |
| --- | --- | --- |
| **Schema** | `GET /api/plugins/schema` | 获取 `PluginManifest` 标准 JSON Schema |
| **草稿开发** | `POST /api/plugin-drafts/import` | 导入文件字典 `{ files: { "plugin.json": "...", ... } }` |
| | `POST /api/plugin-drafts/archive` | 上传原始 `.zip` 包创建草稿（返回 `format`、`files`、`warnings`、`changes`） |
| | `POST /api/plugin-drafts/url` | 从公开 HTTPS URL 拉取 `.zip` 或 `plugin.json` 创建草稿 |
| | `PUT /api/plugin-drafts/:id` | 校验并保存修改后的 `manifest`（完整保留附属文件） |
| | `POST /api/plugin-drafts/:id/install` | 安装草稿（内容寻址落盘、同步 Skills、升级刷新连接） |
| | `GET /api/plugin-drafts/:id/export` | 导出脱敏 ZIP 分发包 |
| **已安装管理** | `GET /api/plugins` | 列出内置与已安装插件及工具状态 |
| | `GET /api/plugins/:key/export` | 导出已安装插件的完整脱敏 ZIP 包 |
| | `POST /api/plugins/:key/rollback` | 回滚到上一版本（恢复归档文件、Skills 与连接配置） |
| **连接与调试** | `PUT /api/plugin-connections/:id/configuration` | 保存普通 `values` 与加密 `secrets`（`{ mode: "replace" \| "clear", value }`） |
| | `POST /api/plugin-connections/:id/connect` | 建立连接、执行 MCP 握手与分页 `tools/list` 探测 |
| | `POST /api/plugin-connections/:id/test` | 执行连通性测试 |
| | `POST /api/plugin-connections/:id/invoke` | 调试调用工具（含审批门禁与 `callId` 幂等） |
| | `POST /api/plugin-connections/:id/notifications/test` | 测试外发通知 `notifications.deliverTool` |
| **在线市场** | `GET /api/plugins/online-directory?q=&cursor=&limit=` | 联合检索 GitHub 社区（`botseat-plugin`）、MCP Registry、魔搭社区与托管应用 |
| | `GET /api/plugins/online-directory/app?id=github:<owner>/<repo>` | 懒加载解析社区仓库的 `plugin.json`、配置项与 ZIP 下载地址 |
| | `POST /api/plugins/online-directory/install` | 一键下载、校验并安装市场应用或 GitHub 社区插件包 |
| | `GET /api/plugins/online-directory/stats` | 获取各市场数据源应用计数 |
