# 补充文档：BotSeat 外部协议与接口契约总览

> 本文档为 `Spec 001` 的外部接口基准，所有端点均以 `/api/v0/...` 为稳定外部前缀（同时兼容 `/api/...` 路由映射），统一错误响应为 `{ "error": { "code", "message", "retryable", "details" } }`。

---

## 1. HTTP REST API 分组契约

| 能力域 | 核心端点（前缀 `/api/v0`） | 行为契约 |
| --- | --- | --- |
| **健康、版本与更新** | `GET /health`, `GET /api/v0/health`, `GET /api/v0/system/version`, `GET/POST /api/v0/system/update`, `GET/PUT /api/v0/system/update-channel`, `POST /api/internal/system/update-agent` | 免登录健康探针；管理员查询/触发服务端更新与切换 `stable`/`beta` 更新通道 |
| **认证与引导** | `GET /api/auth/config`, `POST /api/auth/login`, `POST /api/auth/sign-out`, `GET /api/v0/client-bootstrap`, `GET /api/v0/client-runtime` | 会话登录/登出（`client-bootstrap` 携带同数据库快照 `currentEventSequence` 高水位）、空间模式与版本兼容性 |
| **Bot 管理** | `GET/POST /api/v0/bots`, `GET/PATCH/DELETE /api/v0/bots/:id`, `POST /api/v0/bots/:id/retry`, `POST /api/v0/bots/:id/stop`, `GET/PUT /api/v0/bots/:id/avatar`, `GET/POST /api/v0/bots/:id/routines` | Bot 全生命周期、初始化失败重试、停止、头像与专属例行任务；强制单所有者独占 |
| **频道与多 Bot 群聊** | `GET/POST /api/v0/channels`, `GET /api/v0/groups`, `GET /api/v0/conversations/:id`, `GET /api/v0/channels/:id/history`, `POST /api/v0/channels/:id/messages`, `POST /api/v0/channels/:id/branches/:bid/stop`, `POST /api/v0/channel-messages/:mid/{widget-response,widget-dismiss,secret,external-draft,user-form,computer-handoff}` | 频道列表与分页历史、会话查询、消息触发接力轮次、轮次中断、交互卡片/草稿/表单/控屏回执 |
| **交付目标与验收** | `GET/POST /api/v0/outcomes`, `POST /api/v0/outcomes/intake`, `GET/PATCH /api/v0/outcomes/:id`, `POST /api/v0/outcomes/:id/{plan,convert,actions,revisions,runs,cancel,acceptance,reviews,rework,reconcile}`, `POST /api/v0/outcomes/:id/revisions/:n/approve`, `POST /api/v0/outcomes/:id/reviews/adopt-prereview`, `PUT /api/v0/outcomes/:id/{due,work-items/:wid/schedule}`, `GET/POST/PATCH/DELETE /api/v0/outcomes/auto-accept-rules[/:rid]` | 完整 Outcome 合同规划、版本批准、工作项排期（不破坏已批合同）、预审采纳、最终验收、返工与自动验收规则 |
| **决策卡片与人工工作项** | `GET /api/v0/outcome-inbox`, `GET /api/v0/outcomes/:id/inbox`, `GET/POST /api/v0/decisions/:id`, `POST /api/v0/decisions/:id/{resolve,withdraw}`, `GET /api/v0/outcomes/:id/work-items`, `GET /api/v0/work-items/:wid`, `POST /api/v0/work-items/:wid/{start,pause,receipts}` | 全局/单目标决策收件箱、决策卡片呈现与裁决、人工动作卡启停与交付回执提交 |
| **例行任务与日程** | `GET/POST /api/v0/channels/:id/routines`, `GET/PATCH/DELETE /api/v0/routines/:id`, `POST /api/v0/routines/:id/{pause,resume,test}`, `POST /api/automation-hooks/:token`, `GET /api/v0/schedule`, `GET/POST /api/v0/calendar/feeds`, `/.well-known/caldav` & `/caldav/*` | 例行任务 CRUD/启停/试跑、**外部已配置自动化回调地址兼容 `/api/automation-hooks/*`**、日程汇总、iCalendar 订阅流与 CalDAV 双向同步 |
| **资料库与资产** | `GET/POST /api/v0/assets`, `GET /api/v0/assets/:sha256`, `GET/POST /api/v0/library/entries`, `GET /api/v0/library/files`, `GET/PATCH /api/v0/library/preferences`, `GET /api/v0/search` | 基于 SHA-256 内容寻址的附件上传下载、资料库笔记与全文检索 |
| **插件与连接器** | `GET /api/v0/plugins`, `POST /api/v0/plugins/{install,custom-mcp,sync}`, `GET /api/v0/plugin-connections/status`, `POST /api/v0/plugin-connections/:id/{configure,manual-auth}`, `GET /api/v0/plugin-oauth/callback`, `GET/POST /api/v0/plugin-sources`, `POST /api/v0/plugin-drafts/{archive,import,url}`, `POST /api/v0/plugin-webhooks/:id` | 插件安装、连接配置与手动认证、自定义 MCP、OAuth 回调、设备扫码配对与外部 Webhook 入站 |
| **模型与系统设置** | `GET /api/v0/inference-provider-presets`, `GET/POST/DELETE /api/v0/inference-providers`, `GET/PATCH /api/v0/server-settings/*`（含 `plugin-webhook-base-url`、`browser-network/retry` 等）, `GET /api/v0/workspace/{model-policy,token-usage,token-usage/details}` | 38 个预设与自定义 LLM 管理、语音/生图/网络/本机设备管理；企业空间隐藏模型设置，仅开放本人只读 Token 用量 |
| **实时语音与转写** | `POST /api/v0/voice/sessions`, `GET/DELETE /api/v0/voice/sessions/:id`, `POST /api/v0/transcriptions` | 实时语音会话控制与离线音频转写 |
| **企业协作与离职交接** | `/api/v0/enterprise/collab/{directory,channels,delegations,auto-accept-rules,outbox/flush}`, `/api/v0/enterprise/templates/*`, `/api/v0/enterprise/skills/*`, `/api/internal/handover/*`, `/api/internal/execution-environments/*` | 企业目录、跨员工委派、模板与技能分发、两阶段离职交接（freeze → export → stage-import → activate → finalize） |
| **内部运行与桥接控制** | `POST /api/internal/tools/call`, `POST /api/internal/shell-completions`, `POST /api/internal/automation-events`, `POST /api/internal/models/authorize-step`, `GET/POST /api/internal/machines/{register,observe,preferred}` | Computer/Worker 内部工具执行、后台 Shell 完成唤醒、自动化事件触发、模型逐步授权与宿主机观测注册 |
| **活动与推送** | `GET /api/v0/activity`, `GET /api/v0/activity/panel`, `GET /api/v0/needs-me`, `GET /api/v0/plugin-work`, `POST /api/v0/notification-devices`, `GET/PATCH /api/v0/notification-preferences`, `POST /api/v0/notification-presence`（兼容 `PUT`） | 待办/活动聚合、APNs/FCM 设备令牌注册与在线防重推状态上报 |

---

## 2. 实时增量事件流与 WebSocket 通道

### 2.1 增量事件流（强有序游标日志）
- **SSE**：`GET /api/v0/events?after=<sequence>`
- **长轮询兜底**：`GET /api/v0/events/poll?after=<sequence>&waitMs=<0..25000>`（单批最多 64 条）
- **断层恢复**：游标过期或超前时返回 `topic = "snapshot.required"`，客户端执行全量快照对齐并重置游标。
- **事件主题单一权威总表**：区分内部领域事件（服务端对客户端 SSE/Poll 自动过滤内部 `outcome.*` 调试事件）与公开客户端事件（Outcome 对外沿用 `goal.updated` / `goal.progress.updated` / `goal.status.changed`，统筹群目标使用独立命名空间 `group_goal.*`，并包含 `channel.message.created`、`bot.created`、`todo.updated`、`routine.*`、`plugin_work.changed`、`snapshot.required` 等全量 118 项主题，完整总表见 [Spec 004 docs/api-contracts.md](../../004-worker合并主进程与事件流/docs/api-contracts.md)）。

### 2.2 WebSocket 专用通道
- **虚拟电脑 VNC 代理**：`GET /api/v0/bots/:botId/screen/vnc`（必须使用一次性 Ticket，严禁在 URL 传递会话 Token 或 VNC 密码）
- **实时语音全双工流**：`GET /api/v0/voice/sessions/:sessionId/stream`（Opus 音频帧、VAD、实时字幕与流式控屏指令）
- **宿主机浏览器网络隧道**：`GET /api/v0/machines/channel/browser-network`（设备侧）↔ `/api/internal/browser-network/channel`（Computer 侧）
- **本机屏幕观测流**：`GET /api/v0/machines/channel/screen-stream`（设备推帧）↔ `GET /api/v0/machines/:machineId/screen-stream`（客户端订阅）

---

## 3. 虚拟电脑运行时控制面（默认端口 `8790`）

- **健康探针**：`GET /health/live`、`GET /health`、`GET /health/authenticated`
- **生命周期与资源**：`/v1/runtime/lifecycle`、`POST /v1/runtime/drain`、`POST /v1/runtime/wipe-user-state`、`GET /v1/system/telemetry`、`GET /v1/task-capabilities`
- **推理、生图与兼容网关**：`POST /v1/infer`、`POST /v1/infer/stream`（流式多模态推理）、`/v1/inference/*`（兼容别名）、`/v1/image-generation/*`、`/v1/dingtalk`（钉钉本地桥接兼容）
- **浏览器与网络策略**：`POST /v1/browser/clear-state`、`/v1/browser-network/{egress,quality}`、`/v1/computer-network-policy`
- **工作区与存储**：`/v1/agent-stores`、`/v1/workspaces/*`、`/v1/directories`、`/v1/bitwarden/check`、`/v1/web-providers/check`

---

## 4. CLI 子命令契约（`botseat` 单静态二进制）

全局参数：`--dir <path>`、`--help/-h`、`--version/-v`（内置中英文双语输出）。

| 子命令 | 关键参数与行为 | 退出码契约 |
| --- | --- | --- |
| `install` / `setup` | `install [--version <v>] [--advanced] [--no-setup]`；`setup [--advanced]` | 安装并校验发布资产签名，引导初始化连接与账户 |
| `bootstrap` | `bootstrap --json-progress [--engine auto\|external\|managed] [--api-port <p>] [--version <v>] [--accept-low-memory]` | 无交互部署，**仅从 stdin 读取所有者凭据 JSON**，stdout 逐行输出 JSON 进度 |
| `status` / `health` | `status [--json]` | **纯只读**；文本模式就绪返回 `0`、未就绪返回 `2`；`--json` 成功输出快照返回 `0` |
| `doctor` | `doctor [--project-name <n>]` | 深度探测容器、PG、Worker、Computer、存储权限并执行短推理校验；失败退出 `2`，仅告警退出 `0` |
| `update` | `update [--version <v>] [--force] [--allow-downgrade] [--allow-prerelease] [--when-idle] [--json-progress]` | 持久化升级作业，支持断线重连附着、健康验证与失败自动回滚；`--when-idle` 有活跃任务无副作用退出 |
| `provider` | `provider <list\|login\|logout\|add\|remove>` | 管理 OAuth/API Key 与自定义端点（支持 `openai-completions`/`openai-responses`/`anthropic-messages`/`google-generative-ai`），禁删激活服务商 |
| `model` | `model [list [provider] \| use <provider> <model> [--thinking <level>] \| usage [--json]]` | 交互编辑器或命令行切换模型；`usage` 仅输出个人只读 Token 用量 |
| `account` | `account update [--username <name>] [--password]` | 更新所有者凭据并吊销全部客户端会话 |
| `start` / `stop` / `restart` / `logs` / `containers` | 服务启停、单服务重启、实时日志流与资源占用查看 | 标准容器栈生命周期控制 |
| `engine` / `resources` / `proxy` / `autostart` / `tailscale` / `notifications` / `uninstall` | 托管/外部引擎治理、资源配额调整、stdin 代理配置、开机自启、Tailscale 私有 HTTPS（严禁开启 Funnel）、APNs 凭据加密导入、保留数据卸载或 `--purge` 彻底清理 | 全部支持脚本化 `--json` / `--yes` 与失败回滚 |
