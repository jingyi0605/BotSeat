# 补充文档：Spec 005 接口、工具契约与 CalDAV 回写速查手册

> 本文档作为 [design.md](../design.md) 的施工级明细附表，汇总 `FP-026` ～ `FP-037` 的全部 HTTP REST / CalDAV 端点、Agent 内部工具参数、富交互卡片载荷规则、增量事件主题及 CalDAV 回写映射表。所有 JSON 端点均以 `/api/v0/...` 为稳定外部前缀（同时兼容 `/api/...` 路由映射）。

---

## 1. HTTP REST 与 CalDAV 全量端点清单

### 1.1 Bot 生命周期、身份认知、记忆与技能（`FP-026`、`FP-027`、`FP-029`）

| 方法 | 路径 | 鉴权与守卫 | 核心行为与状态码 |
| --- | --- | --- | --- |
| `GET` / `POST` | `/api/v0/bots` | 会话 + 企业能力校验 | 列表 / 创建 Bot（`201`），强制单所有者独占 |
| `GET` / `PATCH` / `DELETE` | `/api/v0/bots/:id` | 所有者 + 纪元守卫 | 详情 / 编辑（企业空间禁传 `model` 返 `403 enterprise_model_managed_by_hub`）/ 归档删除（自动释放群任务） |
| `POST` | `/api/v0/bots/:id/archive` | 所有者守卫 | 归档 Bot 并释放未结束群任务 |
| `POST` | `/api/v0/bots/:id/stop` | 所有者守卫 | 停止 Bot 活跃运行、工作项与子代理 |
| `POST` | `/api/v0/bots/:id/retry`（兼容 `/api/bots/:id/retry`） | 所有者守卫 | 重试初始化失败的 Bot，返回 `202` |
| `GET` / `PUT` | `/api/v0/bots/:id/avatar` | 所有者守卫 | 读取（带 `nosniff` + `CSP: default-src 'none'; sandbox`）/ 更新头像 |
| `GET` | `/api/v0/bots/:id/transcript` | 所有者守卫 | 读取 Bot 运行转录摘要 |
| `GET` | `/api/v0/system/busy-bots` | 会话认证 | 查询当前存在活跃运行的 Bot 列表（供升级 `--when-idle` 等使用） |
| `GET` | `/api/v0/channel-messages/:mid/bot-template/recipe` | 频道所有者守卫 | 读取分享卡片中的 `BotRecipe`（企业空间已清洗） |
| `POST` | `/api/v0/channel-messages/:mid/bot-template` | 频道所有者守卫 | 基于分享卡安装/变更共享角色模板 |
| `GET` | `/api/v0/bots/:id/identity/revisions[/:rid]` | 所有者会话（必登录） | 列出最近 50 条身份认知修订 / 读取单条完整修订 |
| `POST` | `/api/v0/bots/:id/identity/revisions/:rid/restore` | 所有者会话（必登录） | 恢复历史身份修订（记为 `source = owner` 新修订并触发 `<instructions_update>`） |
| `GET` / `POST` / `DELETE` | `/api/v0/bots/:id/memories` | 所有者守卫 | 列表（上限 1,000）/ 新增（`owner` 来源，重复去重）/ 清空（连同全部快照删除） |
| `PATCH` / `DELETE` | `/api/v0/bots/:id/memories/:mid` | 所有者守卫 | 修改（替代语义，冲突返 `409 memory_fact_changed`）/ 单条永久删除（同步抹除所有快照中文本） |
| `GET` | `/api/v0/bots/:id/memory-snapshots[/:sid]` | 所有者守卫 | 快照列表（最多 30 常规 + 7 天内整理前）/ 详情（含当前完整活动事实供全量对比） |
| `POST` | `/api/v0/bots/:id/memory-snapshots/:sid/restore` | 所有者守卫 | 按快照恢复活动事实并记录新快照（整理前快照满 7 天不可恢复） |
| `GET` / `PATCH` | `/api/v0/bots/:id/memory-curation` | 所有者守卫 | 读取 / 更新每日整理开关与时间（`HH:MM`，按所有者时区） |
| `POST` | `/api/v0/bots/:id/memory-curation/run` | 所有者守卫 | 手动立即触发一次整理（遵循同套无变更跳过与护栏规则） |
| `GET` / `POST` | `/api/v0/plugin-skills` | 会话认证 | 列出 / 新建共享或自定义技能（`201`） |
| `PUT` / `DELETE` | `/api/v0/plugin-skills/:id` | 会话认证 | 更新 / 删除自定义技能（拒绝覆盖或删除插件只读技能） |

### 1.2 频道、私聊直出、富交互卡片、统筹群与群任务（`FP-030` ～ `FP-034`）

| 方法 | 路径 | 鉴权与守卫 | 核心行为与状态码 |
| --- | --- | --- | --- |
| `GET` / `POST` | `/api/v0/channels` | 会话 + 成员所有者校验 | 频道快照列表 / 创建群聊（`201`；`relay ≤ 6`，`coordinated ≤ 24`） |
| `GET` | `/api/v0/groups?includeHidden=1` | 会话认证 | 列出群聊（含 `groupMode`、`coordinatorBotId`、`wakePolicy`） |
| `GET` / `DELETE` | `/api/v0/channels/:id` | 频道所有者守卫 | 频道详情（含消息、轮次、运行）/ 删除群聊（级联删群任务与 Goal） |
| `GET` | `/api/v0/conversations/:id`（兼容 `/api/conversations/:id`） | 所有者 + 企业能力守卫 | 按 `conversationId` 读取单聊聚合快照（`bot`, `messages`, `runs`, `runItems`, `subagents`）；不存在返 `404 conversation_not_found` |
| `POST` | `/api/v0/conversations/:id/messages`（兼容 `/api/conversations/:id/messages`） | 所有者 + 企业能力守卫 | 按 `conversationId` 发送单聊消息，返回 `202` |
| `GET` | `/api/v0/channels/:id/history?before=&limit=100` | 频道所有者守卫 | 按游标分页读取频道历史消息 |
| `GET` | `/api/v0/channel-messages/:mid/context?before=&after=` | 频道所有者守卫 | 搜索跳转或引用定位的前后消息窗口 |
| `GET` | `/api/v0/channels/:id/reply-preview?after=<rev>` | 频道所有者守卫 | 私聊文本直出长轮询预览（`Cache-Control: no-store`，最大 8,000 字符） |
| `GET` | `/api/v0/channels/:id/branches?archived=&before=` | 频道所有者守卫 | 列出频道线程分支 |
| `POST` | `/api/v0/channels/:id/branches/:bid/stop` | 频道所有者守卫 | 停止指定分支的活跃运行 |
| `POST` | `/api/v0/channels/:id/messages` | 频道所有者守卫 | 发送普通消息（`202`；锁内幂等复检 + 自动结算同作用域提问卡为 `moved-on`） |
| `GET` | `/api/v0/channels/:id/message-deliveries/:clientId` | 频道所有者守卫 | 查询指定 `clientId` 消息的可靠交付状态 |
| `POST` | `/api/v0/channels/:id/read` | 频道所有者守卫 | 更新 `channel_read_states` 已读序号 |
| `POST` | `/api/v0/channels/:id/round/stop` | 频道所有者守卫 | 停止当前群聊轮次（可选 `expectedRunIds`），发布 `channel.round.stopped` |
| `PATCH` | `/api/v0/channels/:id/{name,profile,notification-mute,hidden}` | 频道所有者守卫 | 重命名 / 修改资料 / 静音通知 / 隐藏侧边栏（隐藏不停例行任务） |
| `GET` / `PUT` | `/api/v0/channels/:id/avatar` | 频道所有者守卫 | 读取（带安全响应头）/ 设置群头像 |
| `PUT` | `/api/v0/channels/:id/members` | 频道所有者守卫 | 更新群成员（校验上限；移出管理员须改派或拒绝；移出成员同事务释放其群任务） |
| `PATCH` | `/api/v0/channels/:id/coordination` | 频道所有者守卫 | 更新统筹群模式、管理员、`wakePolicy` 及 Goal 标题/标准/状态 |
| `GET` | `/api/v0/channels/:id/tasks?includeClosed=` | 频道所有者守卫 | 读取群任务看板（含 `tasks`、`counts`、`goal`） |
| `PATCH` | `/api/v0/channels/:id/tasks/:number` | 频道所有者守卫 | 所有者释放（`release`）或取消（`cancel`）群任务（强制校验 `expectedRevision`） |
| `POST` | `/api/v0/channel-messages/:mid/reaction` | 频道所有者守卫 | 添加/切换消息回应（`202`） |
| `POST` | `/api/v0/channel-messages/:mid/widget-response` | 频道所有者守卫 | 提交提问卡结构化回答（`202`；已结算则原样返权威卡不唤醒） |
| `POST` | `/api/v0/channel-messages/:mid/widget-dismiss` | 频道所有者守卫 | 显式跳过提问卡（`dismissed`，不唤醒 Bot） |
| `POST` | `/api/v0/channel-messages/:mid/user-form[/prefill]` | 频道所有者守卫 | 提交用户表单直填或预填探测（输入值零落库、零回传模型） |
| `POST` | `/api/v0/channel-messages/:mid/secret` | 频道所有者守卫 | 提交敏感凭据（`202`；合法环境变量名校验 + 长期命名复合主键 `(owner_key, name)` AEAD 加密存 `71 process_secrets`） |

### 1.3 例行任务、Webhook、日程、ICS 订阅与 CalDAV（`FP-036`、`FP-037`）

| 方法 | 路径 | 鉴权与守卫 | 核心行为与状态码 |
| --- | --- | --- | --- |
| `GET` / `POST` | `/api/v0/bots/:id/routines` | Bot 所有者守卫 | 列出 / 创建 Bot 例行任务（`201`；企业禁 `model` 覆写返 `403 enterprise_model_managed_by_hub`） |
| `GET` / `POST` | `/api/v0/channels/:id/routines` | 频道所有者守卫 | 列出 / 创建群例行任务（`201`；企业禁 `model` 覆写返 `403 enterprise_model_managed_by_hub`） |
| `GET` / `PATCH` / `DELETE` | `/api/v0/routines/:id` | 例行任务所有者守卫 | 详情 / 编辑 / 删除（带 `expectedRevision` 乐观锁；企业禁 `model` 覆写返 `403 enterprise_model_managed_by_hub`） |
| `POST` | `/api/v0/routines/:id/{pause,resume,test}` | 例行任务所有者守卫 | 暂停 / 恢复 / 立即试跑（`test` 返 `202`） |
| `GET` | `/api/v0/routines/:id/{executions,webhook}` | 例行任务所有者守卫 | 执行历史（默认 `limit=20`）/ 专属通用 Webhook URL 与 Bearer Key（绝不进聊天正文） |
| `POST` | `/api/v0/automation-hooks/:id`（**兼容 `/api/automation-hooks/:id` 及 `/api/automation-hooks/*`**） | Webhook 签名 / 常量时间 Bearer Token | **外部已配置回调地址必须完全兼容**：依次匹配原生 `automation_webhooks` 绑定与环境配置绑定，验签/鉴权后仅派发至所属单条或归属 Routine（未匹配返 `404`） |
| `GET` / `POST` / `DELETE` | `/api/v0/server-settings/automation-webhooks[/:id]` | 所有者会话 | 管理第三方/通用 Automation Webhook（另含 `POST .../:id/connect`） |
| `GET` / `PATCH` / `POST` | `/api/v0/server-settings/automation-webhook-public-url[/check]` | 所有者会话 | 读取 / 立即更新 / 探测公网 Webhook 回调地址（缺省回退 `BOTSEAT_PUBLIC_URL`） |
| `GET` | `/api/v0/schedule` | 所有者会话 | 统一日程 `TimeItem` 聚合查询（支持 `from`/`to`/`kinds`/`botId`/`outcomeId`/`mine`/`includeOverdue`） |
| `GET` | `/api/v0/schedule/external[/calendars]` | 所有者会话 | 外部日历只读列表与事件叠加（必带有效 UUID `connectionId`） |
| `GET` / `POST` / `DELETE` | `/api/v0/calendar/feeds[/:id]` | 所有者会话 | 只读 ICS 订阅管理（另含 `POST .../:id/rotate` 返 `201`） |
| `GET` | `/calendar/feed/<43字符令牌>.ics` | URL 令牌哈希 | 免登录只读 ICS 订阅流（`no-store`、`no-referrer`、限流 `429`） |
| `GET` | `/api/v0/calendar/capabilities` | 所有者会话 | 返回 `{ feeds, syncAccounts, writeBackKinds }` 供客户端降级探测 |
| `GET` / `POST` / `PATCH` / `DELETE` | `/api/v0/calendar/sync-accounts[/:id]` | 所有者会话 | CalDAV 同步账号 CRUD（上限 20；另含 `POST .../:id/rotate` 返 `201`，密码仅返回一次） |
| `GET` / `PROPFIND` | `/.well-known/caldav` | 公开发现 | `301` 重定向至 `/caldav/` |
| `OPTIONS` / `PROPFIND` / `REPORT` / `GET` / `HEAD` / `PUT` / `DELETE` | `/caldav/{,principals/:id/,calendars/:id/,calendars/:id/{events,tasks}/[<name>.ics]}` | 强制 HTTP Basic（等耗时 + 三维限流） | 标准 CalDAV 发现、增量同步（ETag/CTag）与按映射表回写；跨账号访问返 `404` |

---

## 2. 全量 Bot 内部工具与运行时工具总表

> 本节作为全仓 Agent 工具目录的权威总表，覆盖全部 **56 个核心服务端内部工具**（含各委托领域内部工具，总计 96 项经 `POST /api/internal/tools/call` 派发的服务端内部工具）以及全部 **运行时工具**（在 `computer` 容器或授权宿主机侧执行），逐条标注归属 Spec、权限边界与对应接口或 `DEFER`。

### 2.1 服务端内部工具总表（经 `POST /api/internal/tools/call` 统一鉴权与上下文校验）

#### A. Bot 资料、团队管理、频道、消息与富交互（`Spec 005`，18 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `UpdateProfile` | `Spec 005` | 主 Bot（子代理禁）；`identity`/`identity_append` 仅前台私聊（`origin=user && bot_dm`）可写 | `POST /api/internal/tools/call` → `setIdentity` / `bots` |
| `UpdateAvatar` | `Spec 005` | 主 Bot（子代理禁）；仅允许读取本 Bot 目录内图片 | `POST /api/internal/tools/call` → `PUT /api/v0/bots/:id/avatar` |
| `CreateAgent` | `Spec 005` | 主 Bot（子代理与后台自动化禁）；仅设名称与 1–2 句简介 | `POST /api/internal/tools/call` → `administration.createAgent` |
| `UpdateAgent` | `Spec 005` | 主 Bot（子代理与后台自动化禁）；禁改他人 `identity`/记忆 | `POST /api/internal/tools/call` → `administration.updateAgent` |
| `CreateChannel` | `Spec 005` | 主 Bot（子代理与后台自动化禁）；校验所有者名下成员上限 | `POST /api/internal/tools/call` → `administration.createChannel` |
| `UpdateChannel` | `Spec 005` | 主 Bot（子代理与后台自动化禁）；改群名/成员 | `POST /api/internal/tools/call` → `administration.updateChannel` |
| `DisconnectChannel` | `Spec 005` | 主 Bot（子代理禁）；退出/断开指定频道绑定 | `POST /api/internal/tools/call` → `state-tools` |
| `ListSections` | `Spec 005` | 主 Bot 与只读研究回合可用 | `POST /api/internal/tools/call` → `agentData.listSections` |
| `SendToUser`（含直出 `SendRichMessageToUser`） | `Spec 005` | 主 Bot（子代理禁）；`presentation` 仅限 `bot_dm` 且须过坐标/HTTPS 校验 | `POST /api/internal/tools/call` → `channel_messages` / `externalDelivery` |
| `SendToAgent` | `Spec 005` | 主 Bot（子代理禁）；仅限同所有者 `agent_dm` | `POST /api/internal/tools/call` → `agent_dm` A2A 交换 |
| `ReactToMessage` | `Spec 005` | 主 Bot（子代理禁）；对当前频道消息添加/更新表情回应 | `POST /api/internal/tools/call` → `channel.message.reaction` |
| `TodoWrite` | `Spec 005` | 主 Bot 与可执行子代理；操作 Bot 自用 `09 bot_todo_items` | `POST /api/internal/tools/call` → `TodoService` (`bot_todo_items`) |
| `RequestUserForm` | `Spec 005` | 主 Bot（子代理/后台禁）；1–8 字段校验，禁支付卡号/CVV | `POST /api/internal/tools/call` → `POST /api/v0/channel-messages/:mid/user-form` |
| `RecordUserFormRemap` | `Spec 005` | 仅主 Bot（子代理禁）；仅记录定位器映射，严禁含用户输入值 | `POST /api/internal/tools/call` → `RichMessageService` |
| `CreateBotShareJson` | `Spec 005` | 仅主 Bot 私聊；企业空间自动清洗 25 个敏感与模型字段 | `POST /api/internal/tools/call` → `POST /api/v0/channel-messages/:mid/bot-template` |
| `PublishReplyPreview` | `Spec 005` | 仅运行控制层（前台 `bot_dm` 且 `streamBotReplies=true`） | `POST /api/internal/tools/call` → `GET /api/v0/channels/:id/reply-preview` |
| `AcknowledgeCardOutcomes` | `Spec 005` | 仅运行控制层（含后台回合）；确认卡片已消费回执 | `POST /api/internal/tools/call` → `channel_messages.metadata` |
| `GetUserLocation` | `Spec 004` | 主 Bot；受 `BOTSEAT_LOCATION_ENABLED=1` 与所有者共享开关门控 | `POST /api/internal/tools/call` → `GET /api/v0/location` |

#### B. 记忆、转录、进度、技能、例行任务与密钥（`Spec 005`，12 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `RecallMemory` | `Spec 005` | 主 Bot 与研究回合（子代理禁写）；群聊禁读 `user` 记忆 | `POST /api/internal/tools/call` → `10 memory_facts` |
| `UpdateMemory` | `Spec 005` | 主 Bot（子代理禁）；整理回合禁 `forget`/`replace`，写入 ≤10 条 | `POST /api/internal/tools/call` → `withMemoryChange` (`10`/`11`/`12`) |
| `RetireMemory` | `Spec 005` | 主 Bot（子代理禁）；禁退役 `user` 与整理回合 `origin=owner` | `POST /api/internal/tools/call` → `withMemoryChange` |
| `ListMemory` | `Spec 005` | 主 Bot（子代理禁）；分页 `limit≤50`，单回合上限 1,000 条 | `POST /api/internal/tools/call` → `10 memory_facts` |
| `UpdateSkill` | `Spec 005` | 主 Bot（子代理禁）；禁覆盖插件只读技能 | `POST /api/internal/tools/call` → `14 saved_skills` |
| `UpdateRoutine` | `Spec 005` | 主 Bot（子代理禁）；企业空间禁覆写模型（`enterprise_model_managed_by_hub`） | `POST /api/internal/tools/call` → `52 routines` / `53 routine_revisions` |
| `ReadTranscript` | `Spec 005` | 主 Bot 与研究回合；自动化回合受可见转录隔离限制 | `POST /api/internal/tools/call` → `GET /api/v0/bots/:id/transcript` |
| `ReadAgentActivity` | `Spec 004` / `005` | 主 Bot 与研究回合（不暴露所有者专属面板路由） | `POST /api/internal/tools/call` → `readAgentActivity` |
| `ReadProcessSecrets` | `Spec 005` | 仅当前运行 Bot 注入受控环境变量，结果严禁落入消息/日志 | `POST /api/internal/tools/call` → `71 process_secrets` |
| `ReportTaskProgress` | `Spec 004` / `005` | 运行中主 Bot/后台任务上报步骤进展 | `POST /api/internal/tools/call` → `26 runs` / `request.progress` |
| `ReportRequestProgress` | `Spec 004` / `005` | 长请求进度心跳与下次检查时间登记 | `POST /api/internal/tools/call` → `26 runs.request_progress` |
| `WakeParent` | `Spec 005` | 仅后台自动化/整理回合（记忆整理每轮最多 1 次） | `POST /api/internal/tools/call` → `29 automation_results` |

#### C. 群任务看板、统筹群与子代理编排（`Spec 005`，14 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `CheckGroupTaskWork` | `Spec 005` | 仅群聊运行控制门禁；校验是否已认领当前群任务 | `POST /api/internal/tools/call` → `GroupTaskTools.assertWorkClaim` |
| `ListGroupTasks` / `CreateGroupTask` / `ClaimGroupTask` / `UpdateGroupTask`（4 项） | `Spec 005` | 仅群聊（`kind=group`，单聊/子代理/自动化不可见）；禁传 `channelId` | `POST /api/internal/tools/call` → `23 group_tasks` / `24 group_task_requests` |
| `DelegateGroupWork` / `SetGroupGoal` / `ReviewGroupStage` / `UpdateGroupMemory`（4 项） | `Spec 005` | **仅统筹群管理员 Bot**；普通成员工具面不可见且调用必拒 | `POST /api/internal/tools/call` → `22 group_goals` / `23 group_tasks` / `channels.metadata` |
| `ReportGroupWork` | `Spec 005` | 仅统筹群成员/管理员；全子任务终态原子唤醒管理员 1 次 | `POST /api/internal/tools/call` → `GroupCoordinationTools` |
| `Task` / `CheckSubagent` / `MessageSubagent` / `StopSubagent`（4 项） | `Spec 005` | 仅主 Bot（子代理禁二次扇出）；规范化 5 类子代理并裁剪工具 | `POST /api/internal/tools/call` → `32 subagents` |

#### D. 虚拟电脑协助/网络策略与语音（`Spec 007` / `009`，4 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `request_box_help` | `Spec 007` | 主 Bot（子代理禁）；在浏览器/桌面需人工介入（验证码、2FA）时发协助卡 | `POST /api/internal/tools/call` → `channel_messages` 协助卡片 |
| `UpdateComputerNetworkPolicy` | `Spec 007` | 主 Bot；发起主机域名出网放行审批，需所有者确认生效 | `POST /api/internal/tools/call` → `70 approval_requests` |
| `VoiceSpeak` / `VoiceNarration`（2 项） | `Spec 009` | 仅活跃实时语音会话控制层；推送语音合成片段 | `POST /api/internal/tools/call` → `72 voice_sessions` / `73 voice_turns` |

#### E. 插件市场、MCP 管理、外发草稿与 Bitwarden 审批（`Spec 010`，22 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `RefreshToolCatalog` / `SearchPlugins` / `GetPlugin` / `GetMcpServerStatus`（4 项） | `Spec 010` | 主 Bot 与研究回合；`SearchPlugins`/`GetPlugin`/`GetMcpServerStatus` 子代理禁止 | `POST /api/internal/tools/call` → `59 plugin_sources` / `60 plugin_installations` / `62 plugin_connections` |
| `InstallPlugin` / `UninstallPlugin` / `AddMcpServer` / `UninstallMcpServer` / `AuthenticateMcpServer` / `RestartMcpServers` / `RenameMcpAccount` / `RemoveMcpAccount` / `SetMcpInstructions`（9 项） | `Spec 010` | **仅主 Bot**（子代理与只读研究回合严禁）；受企业准入策略门控 | `POST /api/internal/tools/call` → `PluginService.requestAction` |
| `PluginCall` | `Spec 010` | 主 Bot 与授权子代理（`subagentUsesParentConnectors`）；记录调用审计 | `POST /api/internal/tools/call` → `63 plugin_invocations` |
| `PrepareConnectorTransfer` / `ExecuteConnectorTransfer`（2 项） | `Spec 010` | 仅受控文件传输桥接（`UploadFile`/`DownloadFile` 后端协议） | `POST /api/internal/tools/call` → `37 assets` / `PluginService.fileTransfers` |
| `DraftExternalMessage` | `Spec 010` | 主 Bot（子代理禁）；生成外部消息审批草稿，不直接外发 | `POST /api/internal/tools/call` → `70 approval_requests` (`external_draft`) |
| `SearchBitwardenItems` / `RequestBitwardenReadApproval` / `ReadBitwardenCredential` / `ConsumeBitwardenReadLease` / `ConsumeBitwardenSearchLease`（5 项） | `Spec 010` | 需已就绪 `bitwarden` 连接；读密文强制所有者审批租约且单次消费 | `POST /api/internal/tools/call` → `70 approval_requests` (`bitwarden_read`) |

#### F. Outcome 交付管理与目标线程工具（`Spec 006`，24 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `CreateOutcome` / `UpdateOutcome` / `QueryOutcomes` / `GetOutcome` / `ActOnOutcome` / `PlanOutcome`（6 项） | `Spec 006` | 仅用户前台主 Bot 对话且 `outcomesEnabled=true`（子代理与后台禁） | `POST /api/internal/tools/call` → `38 outcomes` (`OutcomeChatTools`) |
| `TrackOutcome` / `CloseOutcome` / `CreateTodo` / `SuggestTodo`（4 项，常规对话兼容） | `Spec 006` | 仅用户前台主 Bot 对话；`CreateTodo` 强校验所有者消息授权（防伪造返回 `403 todo_authorization_required`），`SuggestTodo` 建为 `suggested` | `POST /api/internal/tools/call` → `38 outcomes` (`kind=tracked|todo`) / `50 outcome_auto_accept_rules` |
| `ClassifyOutcome` / `SavePlanAdvice` / `SaveOutcomeContract` / `SavePlan` / `SubmitPrereview` / `ReviewTaskResult` / `AcceptOutcome` / `RequestOutcomeRework` / `CancelOutcome` / `ListOutcomes`（10 项） | `Spec 006` | **仅 `origin=outcome_thread`**（规划/评审专用目标线程） | `POST /api/internal/tools/call` → `39`～`48` Outcome 线程表 (`OutcomeThreadTools`) |
| `RequestOutcomeDecision` / `RequestHumanAction` / `ReportOutcomeProgress` / `DeferWorkItem`（4 项） | `Spec 006` | **仅 `origin=outcome` 且绑定 `outcome_work_item_id`** 的子线程 | `POST /api/internal/tools/call` → `43`/`44`/`49` Outcome 执行表 |

#### G. 企业模板与企业技能工具（`Spec 011`，5 项）

| 工具名 | 归属 Spec | 权限边界 | 对应接口 / 内部服务 |
| --- | --- | --- | --- |
| `SearchEnterpriseTemplates` / `GetEnterpriseTemplate`（2 项，只读） | `Spec 011` | **仅企业空间**（个人空间完全隐藏且双门禁拒绝）；研究回合只读可用 | `POST /api/internal/tools/call` → Hub 模板目录只读查询 |
| `InstallEnterpriseTemplate` / `InstallEnterpriseSkill` / `InvokeEnterpriseTemplate`（3 项） | `Spec 011` | **仅企业空间主 Bot**；每次实时校验 Hub 合规与吊销状态 | `POST /api/internal/tools/call` → `83 enterprise_assets` / Hub 合规网关 |

#### H. 延后能力（`DEFER`，macOS Messages 专有工具）

| 工具名 | 归属 Spec | 权限边界 | 状态与说明 |
| --- | --- | --- | --- |
| `SendIMessage` | `DEFER` | 仅授权 macOS 宿主机且命中白名单收件人（子代理禁） | **`DEFER`**（Rust 重写首期延后；后续按需接入 macOS Messages 桥接） |

---

### 2.2 运行时工具总表（`computer` 容器 / 授权宿主机本地执行）

| 工具名 | 类型 | 归属 Spec | 权限边界 | 对应接口 / 执行机制 |
| --- | --- | --- | --- | --- |
| `UploadFile` | 运行时工具 | `Spec 010` / `007` | 主 Bot 与非 `computerUse` 受限子代理；当前仅支持已连接 Google Drive | 经 `PrepareConnectorTransfer` / `ExecuteConnectorTransfer` 上传 `/workspace` 文件 |
| `DownloadFile` | 运行时工具 | `Spec 010` / `007` | 主 Bot 与非 `computerUse` 受限子代理；按 `fileId` 拉取至工作区 | 经 `PrepareConnectorTransfer` / `ExecuteConnectorTransfer` 下载 |
| `CopyToBox` | 运行时工具 | `Spec 007` | 需已授权宿主机 `allow_file_transfer=true`（`computerUse` 子代理禁） | 经宿主机桥接 + `/api/internal/machines/preferred` 拷贝文件进沙箱 |
| `CopyFromBox` | 运行时工具 | `Spec 007` | 需已授权宿主机 `allow_file_transfer=true`（`computerUse` 子代理禁） | 经宿主机桥接将沙箱文件拷出至授权宿主机 |
| `ListMachines` | 运行时工具 | `Spec 007` | 主 Bot 与受控子代理；只读列举当前所有者可用宿主机与能力 | 经 `GET /api/internal/machines` / `GET /api/internal/machines/preferred` |
| `Shell` / `AwaitShell` | 运行时工具 | `Spec 007` | 沙箱内 `box` 权限（宿主机执行需 `allow_host_shell=true`）；后台完成回调 `POST /api/internal/shell-completions` | `computer` 8790 `NativeToolExecutor` / `botseat-shell-jobs` |
| `Read` | 运行时工具 | `Spec 007` | 沙箱工作区与授权宿主机文件只读（拦截压缩包/音视频二进制） | `computer` 8790 `NativeToolExecutor` |
| `Computer` / `Screenshot` | 运行时工具 | `Spec 007` | 沙箱桌面 X11/VNC 控制与截屏（按 `desktops/<botId>` cgroup 隔离） | `computer` 8790 桌面控制器 |
| `HostScreen` | 运行时工具 | `Spec 007` | 仅开启控屏授权的 macOS 宿主机（敏感错误脱敏） | 经 `GET /api/internal/machines/screen` + 宿主机控屏通道 |
| `browser_*`（18 项：`browser_navigate`, `browser_navigate_back`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_fill_form`, `browser_select_option`, `browser_press_key`, `browser_hover`, `browser_drag`, `browser_file_upload`, `browser_handle_dialog`, `browser_tabs`, `browser_wait_for`, `browser_take_screenshot`, `browser_console_messages`, `browser_find`, `browser_run_code`） | 运行时工具 | `Spec 007` | 沙箱持久化浏览器 CDP 会话（受 `computer_network_policy` 域名放行约束） | `computer` 8790 浏览器控制器 |
| `RemapUserFormTargets` | 运行时工具 | `Spec 005` / `007` | 仅主 Bot（`computerUse` 与媒体子代理禁）；仅重映射 `{ fieldId, target }` 严禁含值 | `computer` 8790 转发 `RecordUserFormRemap` |
| `RequestCookieOriginApproval` | 运行时工具 | `Spec 007` | 需已授权宿主机浏览器 Cookie 导入权限；Cookie 值绝不进入对话上下文 | `computer` 8790 → 宿主机桥接 |
| `WebSearch` / `WebFetch` / `GenerateImage` | 运行时工具 | `Spec 008` | `computerUse` 子代理禁直接 `WebSearch`/`WebFetch`；企业模式走 `/api/internal/web-tools/{search,fetch}` Hub 网关 | `computer` 8790 → `Spec 008` 网页工具/生图网关 |
| `GetDynamicTools` / `CallDynamicTool` | 运行时工具 | `Spec 007` / `010` | 按动态命名空间（一厂工具 + 已就绪 MCP 连接）受控发现与调用 | `computer` 8790 `DynamicToolGateway` |
| `GetCredentialProviderStatus` / `ListCredentials` | 运行时工具 | `Spec 010` | 只读查询凭据提供方状态与元数据（严禁返回明文口令） | `computer` 8790 → `PluginService` / Bitwarden 桥接 |
| `ChatItems` | 运行时工具 | `Spec 005` | 只读检视当前对话结构化条目 | `computer` 8790 会话视图工具 |
| `CheckIMessagePermissions` / `FindContacts` / `FindIMessageChats` / `IMessageActivity` / `SearchIMessages` / `FetchIMessageAttachment`（6 项） | 运行时工具 | `DEFER` | 仅授权 macOS 宿主机 Messages 桥接 | **`DEFER`**（随 `SendIMessage` 一并延后） |

---

## 3. CalDAV 权威回写映射表与时间反转规范

### 3.1 回写映射表（唯一事实源，总闸为 `TimeItem.editable`）

| 条目 ID 模式 | 所属集合 | 复用业务写入入口 | 改时间 / 时长 | 改标题（`SUMMARY`） | 删除（`DELETE`） | 完成（`VTODO COMPLETED`） |
| --- | --- | --- | --- | --- | --- | --- |
| `goal_due:<id>` | `events` | `setOutcomeDue` | 可改 `dueAt` | 忽略（省 ETag） | 清除截止日（不取消目标） | 不适用 |
| `work_item:<id>` | `events` | `setWorkItemSchedule` | 可改 `scheduledAt` + `estimateMinutes(1..=10080)`（仅 `queued` 且无活跃运行） | 忽略（省 ETag） | 拒绝（`403`） | 忽略（省 ETag） |
| `work_item:<id>:due` | `events` | — | 忽略（`editable = false`） | 忽略 | 拒绝（`403`） | 忽略 |
| `human_task:<id>` / `:due` | `events` | `setWorkItemSchedule` | 可改 `scheduledAt`/`estimateMinutes`/`dueAt`（仅未提交态） | 忽略（省 ETag） | 拒绝（`403`） | 忽略 |
| `todo:<id>` / `todo:<id>:due` | `events` & `tasks` | `updateTodo` / `cancelTodo` / `completeTodo` | 可改 `scheduledAt` / `dueAt` | 可改 | 取消整个待办（可恢复） | 仅 `tasks` 集合执行完成（已完改回未完忽略） |
| `scheduled_once:<id>` | `events` | `updateOutcome` / `cancelOutcome` | 可改 `scheduledAt`（须晚于当前） | 可改 | 取消未开始单次安排 | 忽略 |
| `work_item:*:actual`、`follow_up:*`、`routine_run:*`、`note:*` | `events` | — | 忽略（省 ETag） | 忽略（省 ETag） | 拒绝（`403`） | 忽略 |
| `group_task:*`、`external_event:*` | 不暴露 | — | 永不出现在 ICS/CalDAV | — | — | — |

### 3.2 iCalendar 时间与字段互逆映射

- **带 `Z`（UTC）**：直接解析为 UTC `DateTime<Utc>`；
- **带 `TZID=<IANA>`**：按 `chrono-tz` 换算 UTC；无法识别的 `TZID` 返回 `403`；
- **无时区浮动时间**：按所有者时区（`system_settings["user_time_zone"]`）换算；
- **全天 `VALUE=DATE`**：`*:due` / `goal_due` 映射为所有者时区本地午夜 `dueAt`（与正向投影 `deadline()` 互逆，零跨日漂移）；`todo` / `scheduled_once` / `work_item` 改为全天时存本地午夜并省略响应 `ETag`；
- **新建（`UID` 不存在）**：仅在账号勾选 `todo` 且不含 `RRULE`/`RDATE`/`EXDATE`/`RECURRENCE-ID`/`ATTENDEE`/`ORGANIZER` 时创建所有者待办（`201`，省略 `ETag`），沿用客户端 `UID` 且重放幂等。

---

## 4. 增量事件主题总表（Spec 005 产出）

| 事件主题（`events.topic`） | 触发场景 | 关键载荷约束 |
| --- | --- | --- |
| `bot.created` / `bot.updated` / `bot.archived` / `bot.ready` / `bot.state.updated` | Bot 创建、初始化完成、编辑、归档或状态变更 | 含 `botId`、`status`、`ownershipEpoch` |
| `memory.changed` / `memory.curation.changed` | 任意入口实际变更 Bot 活动记忆、快照恢复、清空或整理计划更新 | 含 `botId`、`source`、`snapshotId?`（不含被永久删除的敏感原文） |
| `todo.updated` | Bot 通过 `TodoWrite` 更新 `bot_todo_items` 清单 | 含 `botId` 与当前清单摘要 |
| `channel.message.created` / `channel.delivery.completed` | 消息落库 / 群聊单成员投递完成 | 含 `channelId`、`messageId` / `roundId`、`deliveryId`、`botId`、`status` |
| `channel.round.stopped` | 群聊轮次或分支手动停止 | 含 `channelId`、`roundId?`、`branchId?`、`stoppedRunIds` |
| `channel.coordination.updated` / `channel.group_tasks.changed` | 统筹群配置变更 / 群任务创建、认领、更新、释放/取消或成员移出释放 | 含 `channelId`、`taskNumber?`、`revision?` |
| **`group_goal.updated` / `group_goal.progress.updated`** | 统筹群 Goal 设置、阶段验收或状态变更（**独立命名空间，严禁与 Outcome `goal.*` 冲突**） | 含 `channelId`、`goalId`、`status`、`revision` |
| `routine.created` / `routine.updated` / `routine.deleted` / `routine.paused` / `routine.resumed` / `routine.execution.*` | 例行任务 CRUD、启停与执行状态流转 | 含 `routineId`、`executionId?`、`status?` |
| `subagent.created` / `subagent.completed` / `subagent.failed` / `subagent.stopped` | 子代理派发、正常结束、失败、崩溃收口或手动停止 | 含 `subagentId`、`parentBotId`、`parentChannelId`、`status` |
| `outcome.schedule.changed`（对外投影 `goal.schedule.changed`） | CalDAV 双向回写变更日程或待办时间/删除/完成 | `source = "calendar_sync"`，含 `accountName`、`itemId`、旧值与新值（无密码与请求体）；内部 `outcome.*` 由 `Spec 004` 事件流过滤并对外投影为 `goal.schedule.changed` |
