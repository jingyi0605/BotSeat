# 设计文档 - 对话富文本、图表与 HTML 渲染

状态：Draft（第 3 版，已按两轮独立复核整改）。需求见 [requirements.md](requirements.md)，任务见 [tasks.md](tasks.md)。

## 1. 概述

### 1.1 目标

- 以“正文富代码块 + 前端原生渲染”为主路径，任何模型无需工具调用即可输出图表、数据表和 HTML。
- 图表统一用 ECharts 渲染（只支持简化格式），颜色由设计令牌生成。
- HTML 块在固定预览壳的独立不透明源中运行，允许 HTTPS CDN，不公开任何已有资产。
- 接通真实流式回复，使富内容生成过程有占位、完成后无缝替换。
- 修复 Worker `SendToUser` 结构化调用链路与交互卡片的映射和提交。

### 1.2 覆盖需求

- `requirements.md` 需求 1–8、非功能需求 1–3。

### 1.3 技术约束

- 后端：Rust。`botseat-core` 放格式、校验、降级纯函数（不依赖网络与数据库）；`botseat-server` 放预览壳、回复预览；`botseat-worker` 放提示词、预览发布、`SendToUser` 转交；`botseat-plugins` / `botseat-worker/src/plugins` 放外部降级。
- 前端：React 19 + Vite + Tailwind v4；新增依赖 `echarts@^6.1.0`；包管理沿用 `apps/desktop/pnpm-lock.yaml`。
- 数据存储：不新增表、不需要迁移。富代码块在 `channel_messages.content`；presentation 在 `metadata`。
- 认证：业务接口沿用现有登录；预览壳是不含用户数据的静态页面，设为公开。
- 外部依赖：HTML 块可访问任意 HTTPS CDN（用户已确认）。

## 2. 架构

### 2.1 系统结构

```
模型流式输出 ──(TextDelta，限频)──► Worker ──PublishReplyPreview──► ReplyPreviewBroker（按 频道+机器人）
       │                                                                  │ long-poll /reply-preview
       │ 最终文本                                                         ▼
       ▼                                                       前端 useReplyPreview → 临时气泡
channel_messages.content ──► RichMarkdown.splitRichSegments ─┬► chart ──► ChartBlock（ECharts 懒加载）
                                                             ├► datatable ► DataTableBlock / StatTiles
                                                             ├► html-preview ► HtmlPreviewBlock ─iframe─► /api/html-shell（预览壳）
                                                             └► 未闭合 ──► RichBlockSkeleton
SendToUser(type=presentation) ─Worker 转交─► internal_tools ─► metadata.presentation ─► PresentationView
metadata.type(question|user-form|secret|external-draft) ─► normalizeChatMessage ─► ChatCards ─► 各自提交接口
连接器发送 / 通知 ─► botseat_core::chat::rich_content::render_plain_fallback
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `botseat-core/src/chat/rich_content.rs`（新增） | `ChartSpec`、`DataTableSpec`、`StatItem` 结构与校验；富代码块扫描；`render_plain_fallback` | Markdown / JSON | 结构体、降级文本 |
| `botseat-core/src/chat/presentation.rs` | 新增 `Chart`、`DataTable`、`StatTiles` 块与降级 | presentation JSON | 校验后 payload |
| `botseat-worker/src/model_provider.rs` | 通过回合预览发布器增量发布；转入工具调用时撤回；模型出错时通知；`ModelTurnOutput` 增加 `finish_reason` | 流事件 | 预览发布请求 |
| `botseat-worker/src/spec005/preview_publisher.rs`（新增） | 每回合一个发布器：合并最新快照、后台发送，不阻塞推理；提供 `retract(reason)` | 频道、机器人、回合 ID、`InternalToolsHttpClient` | `PublishReplyPreview` 调用 |
| `botseat-worker/src/spec005/daemon_executor.rs` | 创建发布器并传入 `TurnModelContext`；最终消息落库成功后撤回；`ChannelSendToUserHandler` 转交结构化调用；富内容指引注入判断 | 工具参数、回合上下文 | 转交结果、`sent_flag` |
| `botseat-worker/src/spec005/relay.rs` | 在 `execute_until_cancelled` 的取消分支撤回预览 | 取消信号 | 撤回请求 |
| `botseat-worker/src/spec005/internal_tool_bridge.rs` | `render_rich_output_guidance`；`SendToUser` 参数说明 | `InternalToolTurnContext` | 提示词片段 |
| `botseat-server/src/spec005/reply_preview.rs` | 广播器改为按 `(频道, 机器人)` 保存快照 | 增量文本 | 快照列表 |
| `botseat-server/src/html_shell.rs`（新增） | `GET /api/html-shell` 固定页面与独立安全策略 | 无 | HTML |
| `botseat-plugins/src/connectors/dispatcher.rs`、`botseat-worker/src/plugins/external_messaging.rs`、`notification_dispatcher.rs` | 发送前调用降级 | 文本 | 降级文本 |
| `apps/desktop/src/features/rich/`（新增目录） | `ChartBlock`、`DataTableBlock`、`StatTiles`、`HtmlPreviewBlock`、`RichBlockSkeleton`、`PresentationView`、`echartsRuntime.ts`、`echartsTheme.ts`、`richSpec.ts` | 解析后的格式 | React 组件 |
| `apps/desktop/src/features/chat/useReplyPreview.ts`（新增） | 预览长轮询与临时气泡状态 | 频道、功能开关 | 预览列表 |
| `apps/desktop/src/lib/api-client.ts` | `normalizeChatMessage` 映射卡片与 presentation；新增类型化卡片提交方法 | 服务端消息 | `ChatMessage`、提交结果 |

### 2.3 关键流程

#### 2.3.1 图表块渲染

1. 分段器遇到 ```` ```chart ````：围栏已闭合产出 `chart` 段；消息处于流式且未闭合产出 `pending` 段；历史消息未闭合按源码显示。
2. `ChartBlock` 用 `parseChartSpec` 解析，转换为 ECharts option（只用简化格式，无原生 `option` 透传）。
3. 进入视口后动态导入 `echartsRuntime`（独立分包），以 `renderer: "svg"` 初始化。
4. 主题：`echartsTheme.ts` 从 CSS 变量读取颜色，并把颜色显式写入每次生成的 option；外观或强调色变化时重新生成并 `setOption(option, true)`。不使用初始化主题与 `setTheme()`，只保留这一种机制。
5. `ResizeObserver` 触发 `resize()`；卸载时 `dispose()`。
6. 解析或渲染失败，错误边界捕获并显示源码与提示。

导入方式：从 `echarts/core`、`echarts/charts`、`echarts/components`、`echarts/renderers` 分别导入并 `use([...])`；注册 Bar、Line、Pie、Scatter、Radar、Funnel、Gauge 图表，Grid、Tooltip、Legend、Title、Dataset 组件，`SVGRenderer`。Radar 图表会自动注册雷达坐标组件。分包用现有函数式 `manualChunks` 匹配 `echarts` 与 `zrender`，关键是动态导入边界。

安全边界：模型提供的标签与数值一律作为文本。tooltip 使用 `renderMode: "richText"`，或在交给默认 HTML 渲染前对标签做转义；任务 3.1 用含 `<img onerror>` 的标签验证不会执行。无标题的图表自动生成文字摘要（类型、项数），作为 `aria-label`。

#### 2.3.2 HTML 块渲染（预览壳）

首轮复核指出：公开 `sha256` 预览路由会让所有 `text/html` 资产匿名可执行，因此改为固定预览壳。

1. 服务端提供 `GET /api/html-shell`，返回固定 HTML，不含用户数据，不读取资产。响应头：
   - `Content-Security-Policy: sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' https:; style-src 'unsafe-inline' https:; img-src https: data: blob:; font-src https: data:; connect-src https:; media-src https: data: blob:; frame-src 'self' data: blob:`
   - `Cache-Control: public, max-age=3600`；不设 `X-Frame-Options`。
   - 不开放 `allow-popups`、`allow-forms`、`unsafe-eval`、`allow-same-origin`；确有页面依赖再单独评估。
2. 壳页面脚本：加载后向 `window.parent` 发送 `{type:"bs-ready"}`；收到宿主的 `{type:"bs-html", html}` 后，把 HTML 写入壳内的嵌套 iframe（`srcdoc`，`sandbox="allow-scripts"`），嵌套页继承壳的策略，因此内联脚本与 CDN 脚本可运行。嵌套页注入的引导脚本通过 `postMessage` 上报高度；链接点击上报 `{type:"bs-open", url}`。壳只信任来自 `window.parent` 的消息。
3. 宿主 `HtmlPreviewBlock`：iframe `src = {baseUrl}/api/v0/html-shell`，`sandbox="allow-scripts"`（不含 `allow-same-origin`）。消息协议为两跳：
   - 内层页面 → 壳：`bs-height`、`bs-link`；壳只接受 `event.source === 内层 iframe.contentWindow` 的消息，校验类型后转发给宿主。
   - 壳 → 宿主：`bs-ready`、`bs-height`、`bs-link`；宿主只接受 `event.source === 壳 iframe.contentWindow` 的消息，校验类型，`height` 必须是有限数并夹在 80–4000px（超过 4000px 时在 iframe 内部滚动）。
   - 宿主 → 壳：收到 `bs-ready` 后发送 `bs-html`（HTML 与主题 CSS 变量）。
   - **外链**：消息来源窗口不能证明操作来自真实点击，因此宿主收到 `bs-link` 时不直接打开，而是在块底部显示一行确认条“页面请求打开 <域名>  [打开] [忽略]”，由用户在宿主自己的界面点击后才调用 `hostBridge.openExternalUrl(url)`；URL 必须是 `http`/`https`。
4. 因为内容只通过消息传递，不上传、不持久化预览副本，刷新、主题切换、重复挂载都不产生资产或引用计数。
5. 工具栏：展开（取消 480px 限高）、放大预览（`AttachmentPreviewModal` 新增 `htmlSource` 目标，用同一预览壳显示，不走下载分支）、保存到资料空间、查看源码。
6. 保存到资料空间：`uploadAsset("预览-时间.html", "text/html", bytes)` 得到资产，再按 `POST /api/v0/library/files` 现有 JSON 契约（`attachments` 与 `clientRequestId` 必填）登记；保存的是模型输出的原始 HTML。
7. 隔离验收项：预览内脚本读取 `document.cookie`、`localStorage`、`window.parent.document`、`window.__TAURI_INTERNALS__` 并尝试 `invoke` 均失败（此应用 `withGlobalTauri` 为 `false`，真正的入口是 `__TAURI_INTERNALS__`）。
8. 主应用 CSP：`tauri.conf.json` 增加 `frame-src http: https:`，随任务 4.1 的原型一并提交，以便在真实 WebView 中验证；局域网 `http` 服务地址涉及 WebView 混合内容与本地网络策略（`Info.plist` 已有本地网络例外），需在打包后的 macOS、Windows 验证。托管 Web 当前不下发 CSP（`web_static.rs`），无需改动。
9. 外链打开能力：现有 `open_provider_url`（`plugin_oauth.rs`）只接受 HTTPS，保留不变。新增 Tauri 命令 `open_external_url`（只允许 `http`/`https`，仅主窗口可调用）与 `hostBridge.openExternalUrl`；Web 端用 `window.open(url, "_blank", "noopener,noreferrer")`。

> 备选方案：优先验证嵌套 `srcdoc`；若在 WKWebView 或 WebView2 中不继承壳策略，改用 `document.open/write` 把 HTML 写入壳文档本身（此时模型脚本与桥接脚本同窗口，可以伪造 `bs-link`，所以外链仍必须经宿主确认条）。验证通过一种即可选定，不必实现两套。两种都失败时任务 4.1 标记 `BLOCKED`，不得以“显示源码”视为 HTML 功能验收通过。
>
> **任务 4.1 原型选型结论（2026-12-23）**：已选定主方案**嵌套 `srcdoc` + 两跳消息协议**。在真实 Chromium（Blink，对应浏览器与 WebView2 内核）与真实 macOS `WKWebView` 上均通过全部原型检查项（内联脚本、HTTPS CDN Chart.js、两跳高度上报、外链 `window.open`/`<a>` 拦截且零弹窗、`document.cookie`/`localStorage`/`window.parent.document`/`__TAURI_INTERNALS__` 隔离、断网静默渲染静态内容、局域网 `http` 跨源地址、壳加载失败探测）；同时发现 `WKWebView` 在未绘制/后台窗口下 `requestAnimationFrame` 不触发，已改用 `setTimeout(..., 16)` 节流并在 `DOMContentLoaded`/`load` 立即上报高度。打包后的 Windows WebView2 实机复测在 4.2/8.1 跟进。

#### 2.3.3 提示词注入

1. `daemon_executor.rs` 组装 `system_parts` 时调用 `render_rich_output_guidance(&internal_ctx, voice)`。
2. 采用前台正向判断：`channel_kind` 为 `BotDm` 或 `Group`，且 `!is_background_automation()`、`!is_silent_digest`、`!is_subagent`、无 `voiceSessionId`、无 `voiceSpeech`；`ExternalDm`、`AgentDm` 不注入。
3. 指引不依赖 `internal_client.is_some()`（正文富代码块不需要内部工具）。
4. 内容按已实现格式分阶段启用：阶段 3 完成后含 `chart`、`datatable`；阶段 4 完成后加入 `html-preview`。说明预算约 600 token，作为参考而非硬限制。

#### 2.3.4 真实流式回复

现状：Worker 的 `TextDelta` 只累积到 `assistant_text`（`model_provider.rs`）；模型运行时只持有通用 HTTP 客户端，没有频道、内部工具客户端或回合上下文；内部工具客户端由 `daemon_executor.rs` 创建后移入 `ChannelSendToUserHandler`；最终消息在 `run_turn()` 返回后才落库；用户停止时 `relay.rs::execute_until_cancelled` 会直接丢弃回合 Future；`PublishReplyPreview` 只在测试中被调用；桌面端没有订阅。

1. **回合预览发布器**：`daemon_executor.rs` 为每个回合创建 `PreviewPublisher`（新增 `preview_publisher.rs`），持有 `InternalToolsHttpClient`、频道 ID、机器人 ID、回合 ID（`run_id`），经 `TurnModelContext` 传给模型层。发布器只保存“最新全文”，由后台任务限频（至少间隔 120ms）发送最新快照，推理循环永不等待内部请求（内部客户端默认超时 30 秒）。
2. **模型层职责**：`TextDelta` 到达时更新发布器；出现工具调用时撤回并清空本段文本（`reason=tool`）；模型流出错时撤回（`reason=error`）。`ModelTurnOutput` 增加 `finish_reason`；因长度截断结束的回复按正常交付处理。已成功执行过 `SendToUser`（`sent_flag` 已置位）的回合不再发布预览。
3. **执行器职责**：最终消息落库成功后撤回（`reason=delivered`）；静默回复或交付失败时撤回（`reason=silent` / `error`）。
4. **取消**：`execute_until_cancelled` 返回 `Ok(None)`（回合 Future 已被丢弃）时，由 `relay.rs` 的取消分支直接撤回（`reason=stopped`），不依赖被丢弃的 Future 做异步清理。
5. **关联键**：预览标识 `assistantId = run_id`；快照增加 `runId`、`reason`。持久化的最终直接回复已带 `source_run_id`（客户端归一化时映射为 `sourceRunId`）。
6. **广播器**：`ReplyPreviewBroker` 由“每频道一个快照”改为按 `(频道, 机器人)` 保存；修订号仍按频道递增；`retract(channelId, botId, runId?, reason)`，同步修改 `internal_tools.rs` 中三处撤回调用；响应新增 `previews` 数组，顶层原字段等于最近更新的快照；保留现有测试中的静默前缀、50ms 发布、`no-store` 断言（`client_id` 由 `text:<assistantId>` 的格式保持不变，`assistantId` 取值改为 `run_id`）。
7. **开关**：服务端 `PublishReplyPreview` 读取 `streamBotReplies`（`IdentityRepo.get_setting(SettingsNamespace::Features)`，默认 `true`）；关闭时不发布新快照，但仍允许撤回已有快照；客户端在打开频道与收到设置变更后重新读取开关。
8. **截断**：`truncate_reply_preview` 只保留前 8,000 字符，快照仍为 `active`，不会撤回；超出部分的富代码块若未闭合显示骨架，最终由持久化消息替换。
9. **订阅**：`useReplyPreview(channelId, enabled)` 循环长轮询 `reply-preview?after=<rev>&timeout_ms=25000`；频道切换、卸载、开关关闭、页面隐藏时中止。
10. **替换规则（无重复、无闪烁）**：
    - 临时气泡以 `runId` 为键。
    - 历史中出现 `sourceRunId == runId` 的持久化消息时，原位替换临时气泡。
    - 撤回 `reason=delivered` 先到时，保留气泡并主动刷新历史，匹配后替换；5 秒内未匹配则移除。
    - 撤回 `reason` 为 `stopped`、`error`、`silent`、`tool` 时立即移除。
    - 客户端记录已完成的 `runId`；修订号更旧的快照或已完成 `runId` 的快照一律丢弃，不得重新激活气泡。
    - 同一机器人的其他消息（卡片等）不影响气泡。
11. **群聊**：现有群聊调度按 `ordinal` 逐个机器人顺序执行（`relay.rs`），本 Spec 不改变调度；按机器人保存快照是为了让同频道多个发布者互不覆盖，并在顺序回合之间正确切换。
12. 渲染：临时气泡经 `RichMarkdown` 且 `streaming=true`；闭合围栏的块立即渲染，未闭合的块显示骨架。

#### 2.3.5 外部连接器与通知降级

- 普通机器人回复当前不会自动发到外部 IM（`spec005_chat.rs` 的普通回复只写消息、未读通知和事件），普通消息也不写入搜索索引（索引只由 `automation.rs` 写入），本期不覆盖这两处。
- 覆盖实际存在的出站文本，发送或裁剪长度之前先降级：
  - 内置渠道文本发送：`connectors/dispatcher.rs`（微信、飞书、钉钉）。
  - 插件通知：`connectors/dispatcher.rs::deliver_notification`、`connectors/notify_shared.rs::deliver_outbound_notification`（在共享入口一处降级，先降级再按平台长度裁剪）。
  - 外部消息投递：`worker/plugins/external_messaging.rs::send_once`。
  - Worker 通知正文：`worker/plugins/notification_dispatcher.rs`。
  - 移动推送正文：`worker/push/dispatcher.rs`。
  - 直接 MCP 工具调用路径（`runtime_bridge.rs`、`server/plugins/connections.rs`）：仅对已识别的消息发送工具的文本字段降级，不修改任意 MCP 参数。
- 将来若接通“回复镜像到外部 IM”，必须经过同一函数。

#### 2.3.6 `SendToUser` 结构化调用链路

1. `ChannelSendToUserHandler`（`daemon_executor.rs`）只对 `type` 属于 `presentation`、`question`、`secret` 的调用转交服务端内部工具接口；其他情况（无 `type`、`type:"text"`、其他值）仍走现有文本路径（兼容 `text`/`message`/`content` 与语音分片）。用户表单继续使用独立的 `RequestUserForm`。
2. 转交时 Worker 补入稳定的 `arguments.clientId`（与文本路径同样由调用 ID 派生），服务端按 `client_id` 去重。
3. 仅当服务端返回已交付的消息（响应含 `message` 且不是 `suppressed`）才设置 `sent_flag`；HTTP 成功但被抑制、未配置内部客户端、服务端拒绝时都不置位，保证最终回复仍会正常发送。
4. `loop_runner.rs` 的 `SendToUser` 工具定义改为：`text`、`type`、`presentation`、`prompt`、`options`、`multiSelect`、`name` 等属性并存，说明各 `type` 需要的属性，不再把 `text` 设为必填。
5. 服务端错误按现有格式返回，Worker 已将 400 映射为 `invalid_tool_args`，模型可据此修正后重试。

#### 2.3.7 交互卡片映射与提交

`normalizeChatMessage` 按真实 `metadata.type` 映射：

| `metadata.type` | 数据字段 | 前端卡片 | 提交接口 |
| --- | --- | --- | --- |
| `question` | `widget.prompt/options/multiSelect/respondedValue/widgetDismissalReason` | `question` | 回答 `POST /channel-messages/{mid}/widget-response` `{value}`；忽略 `POST …/widget-dismiss` |
| `user-form` | `userForm`（`title/instruction/reason/fields[]/submitAfterFill`）、`userFormReceipt`、`userFormSubmittedAt` | `user_form` | `POST …/user-form` `{values, driverReceipt?}`；预填 `POST …/user-form/prefill` |
| `secret` | `secretRequest.name/prompt`、`secretReceipt` | `secret_input` | `POST …/secret` `{name, value, botId?, protected}` |
| `external-draft` | `draft`、`cardState`、`approvalId`、`connectionId` | `external_draft` | `POST …/external-draft` `{action: save|send|cancel|refresh|approval, draft?}` |
| `presentation` | `presentation` | 渲染 `PresentationView` | 无 |
| `bot-template`、`coordination-*` | 各自字段 | 不映射 | 保持文本 |
| 其他 / 未知 | 任意 | 不映射 | 保持文本 |

- 现有 `location_card`、`computer_handoff` 在服务端没有固定 `metadata.type` 生产者，保留组件仅供演示，不做真实映射。
- 只对机器人发送者的消息启用交互；用户消息即使携带同名 `metadata` 也不映射。
- **提问**：支持单选、多选（`multiSelect`，提交数组）与无选项自由文本回答；提交体统一为 `{value}`；忽略无请求体。
- **表单提交语义**：只发送 `{values}`（不带 `driverReceipt`）时，服务端生成 `pending_host_fill` 回执、不保存原始填写值，并且之后不可重复提交（再次提交返回 409）。因此界面展示真实回执文案“已提交，等待宿主填充”，不显示“已填写成功”；网络或参数错误可重试，已有回执或 409 时先刷新真实状态而不是重试。真正的宿主驱动填充和 `driverReceipt` 不在本期。敏感字段值不落库、不进入事件与模型上下文，界面提交后也不回显。
- **外部草稿语义**：编辑后发送先 `save`（必须带完整 `draft`：`from`、`to: string[]`、`subject`、`body`）并确认成功，再 `send`；`send` 与 `approval` 走同一发送分支，读取已保存草稿并忽略请求中新传的 `draft`，按钮文案须表达“批准并发送”；根据响应的 `cardState` 判断业务结果（`sent`、`failed`、`unknown`、`sending` 等）；`sending`、`unknown` 只提供“刷新状态”，禁止重发；`sent`、`dismissed` 为终态；删除前端没有服务端契约的“永久批准”（`approved_always`）操作。外部草稿卡片的真实验收通过 `POST /api/external-drafts` 创建，不要求真实模型主动发起草稿。
- `ChatInteractiveCard` 类型按真实字段扩展：`user_form` 字段增加 `id`、`type`、`required`、`secret`、`options`；`external_draft` 增加 `approvalId`、`cardState`、`draft`。
- `api-client.ts` 删除通用的 `submitCardAction`，新增 `answerQuestion`、`dismissQuestion`、`submitUserForm`、`actOnExternalDraft`；密钥沿用已正确实现的 `submitChannelSecret`（`/secret`，请求体 `name/value/botId?/protected`）；`demo-adapter.ts` 同步实现。
- `ChatView` 在 presentation 渲染成功时不再显示已保存的降级 `content`。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、6、7

- `ChartBlock`、`echartsRuntime.ts`、`echartsTheme.ts`：见 §2.3.1；新增令牌 `--chart-neutral`（浅色/深色各一组），其余取自 `--accent`、`--text-primary`、`--text-secondary`、`--border-hairline`、`--bg-surface-card`、`--status-*`。
- `DataTableBlock`：表头、对齐、横向滚动、各单元格渲染器；`badge` 复用 `components/ui/Badge.tsx`。
- `StatTiles`：指标卡片行。
- `HtmlPreviewBlock`：见 §2.3.2。
- `RichBlockSkeleton`：按类型显示“正在生成图表 / 表格 / 页面…”。
- `PresentationView`：按块顺序渲染；`place_map` 显示为地点卡片列表，`ranked_media_list` 显示为排名列表。
- 来源开关：`RichMarkdown` 增加 `richBlocks`（默认 `false`）与 `streaming` 参数。`ChatView` 仅对机器人消息与回复预览传 `richBlocks=true`；用户消息、待发送消息、附件预览、`AttachmentPreviewModal` 的 Markdown 使用默认值，富代码块显示为普通源码。外链图标扫描排除富代码块内部的 URL。
- 分段器围栏规则：识别 ``` 与 ~~~、任意长度围栏；闭合需同符号且长度不小于开围栏；内部示例围栏不提前闭合；围栏闭合状态由分段器显式返回。

### 3.2 数据结构

覆盖需求：1、2、6。Rust（`rich_content.rs`，serde `camelCase`）与 TS（`richSpec.ts`）各一份，字段完全一致；样例放 `docs/samples/`，两端测试共用。

#### 3.2.1 `ChartSpec`（`chart` 代码块）

通用字段：

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `version` | `number` | 否 | 缺省 1 |
| `type` | `string` | 是 | `bar`、`hbar`、`line`、`area`、`pie`、`donut`、`scatter`、`radar`、`funnel`、`gauge`、`stat` |
| `title`、`subtitle` | `string` | 否 | 标题与副标题（也作为无障碍文字摘要） |
| `unit` | `string` | 否 | 数值单位 |
| `height` | `number` | 否 | 像素，缺省按类型计算；展示策略夹在 160–640 之间 |

按类型的数据字段：

| 类型 | 字段 |
| --- | --- |
| `bar`、`hbar`、`pie`、`donut`、`funnel` 单序列 | `data: [{label, value, highlight?, note?}]` |
| `bar`、`line`、`area` 多序列 | `categories: string[]`；`series: [{name, values: number[], highlight?, highlightIndexes?: number[]}]`；`stack?: boolean`；每个序列的 `values.length` 必须等于 `categories.length`；`highlightIndexes` 指定序列内被强调的数据点 |
| `scatter` | `points: [{x, y, label?, group?, highlight?}]`；可选 `xLabel`、`yLabel` |
| `radar` | `indicators: [{name, max}]`；`series: [{name, values: number[], highlight?}]`，每个序列的 `values.length` 必须等于 `indicators.length` |
| `gauge` | `value: number`；`min`（缺省 0）；`max`（缺省 100）；可选 `label` |
| `stat` | `items: [{label, value: string\|number, unit?, delta?: number\|string, deltaTone?: "auto"\|"positive"\|"negative"\|"neutral", note?}]`；`auto` 按 `delta` 正负着色 |

约定：

- `highlight` 优先级：数据点（`data[].highlight` 或 `highlightIndexes`）> 序列；没有任何 `highlight` 时使用分类色板；有则其余项用 `--chart-neutral`。
- `hbar` 默认样式对应设计稿第二张图：每项一行，标签在左、数值在右，条形圆角；高度随项数增长，不受 640px 限制。
- 协议硬约束只有：JSON 合法、必填字段齐全、各序列 `values` 长度与 `categories`/`indicators` 一致。尾逗号容错由 Rust 与 TS 两端的解析器各自实现并共用同一批样例测试，保证结果一致。条目数量等其他规模限制仅作为提示词建议（图表 ≤ 30 项，指标卡 ≤ 8 项）。

#### 3.2.2 `DataTableSpec`（`datatable` 代码块）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `version` | `number` | 否 | 缺省 1 |
| `title` | `string` | 否 | 表标题 |
| `columns` | `Column[]` | 是 | `{key, label, type?, align?, unit?, currency?}`；`key` 唯一 |
| `rows` | `object[]` | 是 | 键对应 `columns.key` |
| `footnote` | `string` | 否 | 表注 |

单元格类型：

| `type` | 值 | 渲染 |
| --- | --- | --- |
| `text`（缺省） | `string` | 文本 |
| `number` | `number` | 千分位，右对齐，等宽数字 |
| `currency` | `number` | 按列 `currency`（缺省 `CNY`）格式化 |
| `percent` | `number`（0–100） | `92%` |
| `progress` | `number` 或 `{value, tone?}` | 进度条加百分比；`tone` 缺省按 ≥80 success、≥50 accent、其他 warning |
| `ratio` | `[used, total]` | 非货币数量和货币均可（货币由列的 `currency` 决定）；`total` 为 0 只显示 `used`；`used > total` 时 `used` 用危险色 |
| `badge` | `string` 或 `{text, tone}` | 状态标签，带文字 |
| `delta` | `number` | 带正负号与颜色 |

规模：硬约束只有“列 `key` 唯一、行字段合法”；列数、行数的建议值（≤ 12 列、≤ 50 行，超出时改附件）写在提示词中，不在协议里拒绝。

#### 3.2.3 `presentation` 新增块

```json
{ "type": "chart", "spec": { /* ChartSpec */ } }
{ "type": "data_table", "spec": { /* DataTableSpec */ } }
{ "type": "stat_tiles", "items": [ /* StatItem，同 stat 的 items */ ] }
```

顶层 `version` 必须为 `1`，新块不再单独带版本；`MAX_PRESENTATION_BLOCKS`（20）与 `bot_dm` 限制保持不变。

频道与来源矩阵：

| 场景 | 正文富代码块 | 结构化 presentation |
| --- | --- | --- |
| Bot 私聊（`bot_dm`） | 支持 | 支持 |
| 群聊 | 支持 | 沿用现有限制（不支持） |
| 机器人间私聊（`agent_dm`） | 不注入指引 | 沿用现有限制 |
| 外部 IM（`external_dm`） | 不注入指引 | 沿用现有限制 |
| 语音、后台任务、子代理 | 不注入指引 | 沿用现有规则 |

#### 3.2.4 前端 `ChatMessage` 扩展

- `presentation?: PresentationPayload`（`metadata.type === "presentation"`）。
- `card?: ChatInteractiveCard`：按 §2.3.7 映射，类型按真实字段扩展。

### 3.3 接口契约

覆盖需求：3、4、6、7

#### 3.3.1 预览壳

- 类型：HTTP；路径：`GET /api/html-shell`，客户端经 `/api/v0/html-shell` 访问（现有改写）。
- 鉴权：加入公开路由。页面静态，不含用户数据，不读取任何资产。
- 响应：`Content-Type: text/html; charset=utf-8`，CSP 见 §2.3.2，`X-Content-Type-Options: nosniff`。
- 错误：无业务错误。

#### 3.3.2 回复预览

- `PublishReplyPreview`（内部工具，已存在）：入参 `{assistantId, text}`（`assistantId` 取回合 `run_id`）或 `{assistantId, retract: true, reason}`；返回 `{ok, heldBack, preview}`；功能开关关闭时发布返回 `heldBack=true`，撤回仍然生效。
- `GET /api/v0/channels/{id}/reply-preview?after=<rev>&timeout_ms=`（已存在）：响应新增 `previews` 数组；顶层原字段保留。

#### 3.3.3 `SendToUser` 与 presentation

- `POST /api/internal/tools/call`，`toolName: "SendToUser"`，`arguments.type = "presentation"`，`arguments.presentation = {...}`。
- `resolve_and_validate_presentation` 对新块校验：`series`/`values`/`indicators` 长度一致、`columns.key` 唯一。
- 错误沿用 `{error:{code,message,retryable,details?}}`；字段位置放入 `details` 或消息文本。

#### 3.3.4 降级函数

- `botseat_core::chat::rich_content::render_plain_fallback(markdown: &str) -> String`：纯函数，规则见需求 8；`presentation_fallback_text` 对新块复用块级函数。

#### 3.3.5 卡片提交

见 §2.3.7 表格，接口均为已存在的服务端路由，本期只改客户端调用方式。

## 4. 数据与状态模型

### 4.1 数据关系

- 富代码块是消息 `content` 的一部分，无独立 ID。
- HTML 预览不产生任何持久化对象；保存到资料空间时才创建资产与资料条目。
- presentation 在 `metadata`；`content` 为降级文本。
- 回复预览是内存快照，进程重启后丢失，不影响持久化消息。

### 4.2 状态流转

富代码块前端渲染状态：

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `pending` | 生成中骨架 | 流式且围栏未闭合 | 围栏闭合 |
| `loading` | 等待 ECharts 加载或预览壳就绪 | 围栏闭合 | 渲染完成或失败 |
| `ready` | 正常显示 | 渲染成功 | 主题变化时重绘仍为 `ready` |
| `error` | 源码降级 | 解析失败、渲染异常 | 无 |

历史消息中的未闭合围栏直接进入 `error`（显示源码）。

回复预览状态：`inactive` → `active`（收到增量）→ `retracted` 或被持久化消息替换 → `inactive`。

## 5. 错误处理

### 5.1 错误类型

- 前端局部错误状态（不引入新错误码）：富块解析失败、渲染异常。
- `presentation_invalid`、`presentation_channel_unsupported`：服务端 presentation 校验（沿用现有）。
- `invalid_tool_args`：Worker 将 400 映射给模型（沿用现有）。

### 5.2 错误响应格式

沿用 `botseat-core/src/error.rs` 的格式：

```json
{
  "error": {
    "code": "presentation_invalid",
    "message": "chart block 2: series[0].values length 3 does not match categories length 4",
    "retryable": false,
    "details": { "field": "blocks[2].spec.series[0].values" }
  }
}
```

### 5.3 处理策略

1. 输入验证错误：前端块内降级；服务端 presentation 返回错误给模型，可修正后重试。
2. 外部依赖错误：ECharts 分包加载失败时显示源码；CDN 资源失败时显示已渲染部分。
3. 卡片提交失败：卡片内显示错误，允许重试。
4. 流式异常：撤回预览，等待持久化消息。

## 6. 正确性属性

### 6.1 属性 1：块级隔离

*对于任何* 含多个富代码块的消息，任一块失败时其余块与文本仍正常显示。

**验证需求：** 1.5、2.6、非功能 2.1

### 6.2 属性 2：前后端格式一致

*对于任何* 合法样例 JSON，Rust 反序列化再序列化后，前端解析器都接受且语义一致。

**验证需求：** 6.3、非功能 3.1

### 6.3 属性 3：降级无富围栏

*对于任何* 含合法或非法富代码块的文本，`render_plain_fallback` 的输出都不含富代码块围栏。

**验证需求：** 8.1–8.3

### 6.4 属性 4：HTML 隔离且不泄露

*对于任何* HTML 块，其脚本都拿不到主应用的 Cookie、本地存储、父文档和宿主 IPC；预览壳不读取任何资产；用户消息与普通代码块中的 HTML 不执行。

**验证需求：** 3.3、3.7

### 6.5 属性 5：首屏不加载 ECharts

*对于任何* 不含图表的会话，网络请求不含 `echarts-vendor` 分包。

**验证需求：** 非功能 1.1

### 6.6 属性 6：流式无重复

*对于任何* 一次机器人回复，客户端同时显示的临时气泡与持久化消息不超过一个。

**验证需求：** 4.3、4.7

### 6.7 属性 7：结构化调用单次投递

*对于任何* `SendToUser` 结构化调用，成功后只产生一条持久化消息，最终回复不重复发送。

**验证需求：** 6.1

## 7. 测试策略

### 7.1 单元测试

- Rust：`rich_content.rs` 提取、校验、降级（多块、未闭合、嵌套围栏、解析失败）；presentation 新块；`render_rich_output_guidance` 各频道与语音判断；`ReplyPreviewBroker` 按机器人保存；`ChannelSendToUserHandler` 转交与 `sent_flag`。
- 前端（vitest）：分段器围栏规则与 `pending` 判定、`richBlocks=false` 时只显示源码；`parseChartSpec` 转换快照；`DataTableBlock` 单元格；`normalizeChatMessage` 对四种卡片与 presentation 的映射；卡片提交方法的请求形状；`useReplyPreview` 的替换与去重；预览壳消息协议（来源与类型校验）。

### 7.2 集成测试（临时 PG17）

- `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`：扩展新 presentation 块、`SendToUser` 结构化、卡片接口、广播器按机器人保存与撤回原因。
- `bash scripts/test-db.sh -p botseat-server --test spec016_html_shell`（新增）：预览壳公开可访问、CSP 头正确、不读取资产；普通 HTML 资产经 `/api/assets` 仍受原严格策略；含启用鉴权的用例（现有套件默认关闭鉴权）。
- `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`：外部草稿 `save`/`send`/`approval` 与 `cardState` 回归。
- `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`：预览发布器、取消清理、结构化调用转交与 `sent_flag`。
- `bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`：通知降级。
- `bash scripts/test-db.sh -p botseat-daemon --test tool_injection_and_create_agent_e2e`（扩展）：真实 daemon 黑盒，覆盖增量发布、停止清理、结构化参数、单次交付与持久化历史。
- `cargo test -p botseat-plugins --test comm_connectors`：协议客户端测试，另在 `dispatcher.rs` 增加入口测试，证明降级发生在投递之前。
- 无参数的 `bash scripts/test-db.sh` 只跑 `botseat-db`，不能作为验收命令。

### 7.3 端到端测试（真实环境）

- 桌面端 + 真实模型：内存对比（`hbar`）、周报汇总（`datatable` 含 progress、ratio、badge）、关键指标（`stat`），均无额外提示；逐字生成过程中显示骨架，完成后无重复。
- 关闭 `streamBotReplies` 后只在完成时一次性出现。
- 群聊两个机器人同时回复，各自独立预览。
- 要求用 Chart.js 做可切换的看板：CDN 加载、自适应高度、放大预览、保存到资料空间后重新打开、断网时显示已渲染部分；隔离脚本验证。
- 触发提问、表单、密钥、外部草稿：真实环境可显示、可提交、刷新后一致。
- 真实模型调用 `SendToUser` 的 presentation：历史中只有一条结构化消息，最终回复不重复。
- 点击停止：预览气泡立即消失，无残留“生成中”。
- 群聊顺序回复：每个机器人的预览依次出现并被各自的最终消息替换。
- 表单提交显示“已提交，等待宿主填充”，重复提交先刷新状态；外部草稿经 `POST /api/external-drafts` 创建后验证保存、发送、`unknown` 刷新与终态。
- 浅色/深色 × 四种强调色；托管 Web 重复图表、表格、HTML 与历史加载。
- 连接器与通知收到降级文本。
- 打包后的 macOS 与 Windows 桌面端验证 `frame-src` 与局域网 `http` 服务地址。

### 7.4 验证映射

| 需求 | 设计章节 | 任务 | 验证方式 |
| --- | --- | --- | --- |
| 需求 1 图表块 | §2.3.1、§3.1、§3.2.1 | 1.1、1.2、1.3、3.1 | vitest 快照；主题截图；端到端 |
| 需求 2 数据表与指标卡 | §3.1、§3.2.2 | 1.1、1.2、1.3、3.2 | vitest；端到端周报用例 |
| 需求 3 HTML 块 | §2.3.2、§3.3.1 | 4.1、4.2 | `spec016_html_shell`；隔离脚本；外链确认；托管 Web、桌面实测 |
| 需求 4 流式 | §2.3.4、§3.3.2、§4.2 | 2.1、2.2、2.3、2.4、3.3 | broker、Worker、daemon 黑盒测试；vitest；端到端 |
| 需求 5 主动使用 | §2.3.3 | 2.5、3.4 | Rust 单测；真实模型端到端（3.4） |
| 需求 6 presentation | §2.3.6、§3.2.3、§3.3.3 | 5.1、5.2、8.1 | PG17 集成；daemon 黑盒；真实模型单次交付 |
| 需求 7 交互卡片 | §2.3.7、§3.3.5 | 6.1、6.2、8.1 | vitest；PG17；端到端 |
| 需求 8 外部降级 | §2.3.5、§3.3.4 | 1.1、7.1 | Rust 单测；入口测试；连接器测试 |
| 非功能 1 性能 | §2.3.1、§6.5 | 3.1、8.1 | 构建分包与体积记录；多图表滚动手测 |
| 非功能 2 可靠与可访问 | §4.2、§6.1 | 3.1、3.2、8.1 | vitest；键盘与读屏走查；`zh-CN`、`en-US` 文案齐全 |
| 非功能 3 可维护 | §3.2、§5.2 | 1.1、1.2、1.3 | 样例两端共用 |
| 阶段检查 | — | 1.3、3.4 | 对应阶段验收，见 `tasks.md` |

## 8. 风险与待确认项

### 8.1 风险

- 模型输出 JSON 质量：长表可能截断或带尾逗号。对策：解析前做尾逗号容错；提示词建议数据表不超过 50 行。
- 预览壳嵌套 `srcdoc` 在 WKWebView 或 WebView2 的 CSP 行为需要实测（任务 4.1），有备选方案（§2.3.2）；两种都失败则 HTML 路线 `BLOCKED`，其余功能不受影响。
- 流式取消与交付涉及 `daemon_executor.rs`、`relay.rs`、`model_provider.rs` 三处，已拆成任务 2.2、2.3 分别验收。
- 表单真实宿主填充（`driverReceipt`）不在本期，界面如实显示“等待宿主填充”。
- 桌面端对局域网 `http` 服务地址的 iframe 加载受 WebView 混合内容与系统网络策略影响，需要在打包产物上验证。
- 提示词增加约 600 token，按渠道控制。
- 回复预览按 `(频道, 机器人)` 改造会影响现有长轮询响应形状，用兼容字段保持旧测试通过。
- 流式发布每回合增加内部 HTTP 调用，限频控制。
- CDN 不可用时页面部分失效，降级为源码可查看。
- ECharts 体积以构建实测为准，不预设数值。

### 8.2 待确认项

- Flutter 移动端是否跟进及渲染方案。
- 企业空间是否需要禁止 HTML 块访问外部 CDN（目前与个人空间一致）。
- 是否把“回复镜像到外部 IM”和“消息搜索索引”作为后续独立 Spec。
