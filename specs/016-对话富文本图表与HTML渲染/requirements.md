# 需求文档 - 对话富文本、图表与 HTML 渲染

状态：Draft（第 3 版，已按两轮独立复核整改）。设计见 [design.md](design.md)，任务见 [tasks.md](tasks.md)。

## 简介

当前对话已支持 Markdown 表格、Mermaid、KaTeX 与代码高亮（`apps/desktop/src/features/preview/RichMarkdown.tsx`），但存在以下缺口：

- 没有图表能力；Markdown 表格无法表达进度条、状态标签、“已用 / 预算”等业务单元格，达不到设计稿“周报摘要”的效果。
- 无法展示需要定制排版或交互的 HTML 内容。
- 普通回复在模型完成后才一次性写入消息；服务端已有回复预览（`ReplyPreviewBroker` 与 `GET /api/v0/channels/{id}/reply-preview`），但 Worker 从不发布、桌面端从不订阅，流式回复实际不可用。
- `presentation` 结构化协议只有后端，Worker 的 `SendToUser` 处理器只读 `text`，结构化调用到不了服务端；前端也不渲染。
- 真实环境中，`normalizeChatMessage` 不把消息 `metadata` 映射为交互卡片；提问、表单、外部草稿的操作被统一提交到 `/widget-response`，与服务端各卡片独立的接口不匹配（密钥已有专用接口 `submitChannelSecret`，但缺少真实消息映射与状态处理）。
- 系统提示词没有告诉模型可以输出这些富内容。

本 Spec 服务于所有使用桌面端与托管 Web 的用户。

## 术语表

- **System**：BotSeat（`botseat-worker`、`botseat-server`、`botseat-core`、`botseat-plugins`、`apps/desktop`）。
- **富代码块**：机器人正文 Markdown 中带特定语言标记的围栏代码块：`chart`、`datatable`、`html-preview`。
- **预览壳**：服务端提供的固定 HTML 页面，不含任何用户数据，自带独立安全策略，用于在 iframe 中运行 HTML 块。
- **回复预览**：机器人正在生成的回复文本的实时快照，由 `ReplyPreviewBroker` 维护。
- **presentation**：通过 `SendToUser` 以 `type: "presentation"` 写入消息 `metadata` 的结构化富内容，目前仅 Bot 私聊（`bot_dm`）支持，顶层 `version` 必须为 `1`。
- **交互卡片**：由服务端消息 `metadata.type` 标识的可操作卡片（`question`、`user-form`、`secret`、`external-draft`）。
- **降级文本**：富内容在不支持渲染的位置（外部连接器发送、通知）的可读纯文本。

## 范围说明

### In Scope

- `chart`、`datatable`、`html-preview` 三种富代码块的格式、渲染、流式显示。
- ECharts 按需加载与主题适配；HTML 块的预览壳、CDN 脚本、自适应高度、展开、源码、保存到资料空间。
- 真实流式回复：Worker 发布预览、服务端预览广播、桌面端订阅并渲染临时气泡。
- Worker `SendToUser` 结构化调用链路；`presentation` 新增 `chart`、`data_table`、`stat_tiles` 块与前端渲染。
- 交互卡片的真实映射与提交：`question`、`user-form`、`secret`、`external-draft`。
- 富内容系统提示词指引与注入条件。
- 外部连接器发送与通知文本的降级。

### Out of Scope

- Flutter 移动端渲染（后续待确认）。
- 服务端执行 Python 生成图片、图表导出、在线编辑器、React/JSX 运行时。
- ECharts 原生 `option` 透传（自定义图表用 HTML 块）。
- 地图渲染（`place_map` 本期只显示为地点卡片列表）。
- `bot-template`、`coordination-delegate`、`coordination-barrier-summary` 消息的交互化（保持现有文本显示）。
- 机器人回复自动镜像到外部 IM 的链路（当前不存在，本期不新增）；消息搜索索引（普通消息当前不写入搜索索引，本期不新增）。
- 为外部渠道生成图片。

## 需求

### 需求 1：图表块

**用户故事：** 作为用户，我希望机器人在比较数值、展示趋势或占比时直接给出图表。

#### 验收标准

1. WHEN 机器人消息含闭合且合法的 `chart` 代码块 THEN System SHALL 渲染图表，支持 `bar`、`hbar`、`line`、`area`、`pie`、`donut`、`scatter`、`radar`、`funnel`、`gauge`、`stat`。
2. WHEN 数据项或序列标记 `highlight: true` THEN System SHALL 用强调色突出，其余使用中性色；数据项级别优先于序列级别。
3. WHEN 外观（浅色/深色）或强调色变化 THEN System SHALL 无需刷新即用新配色重绘。
4. WHEN 悬停数据点 THEN System SHALL 显示数值提示；WHEN 容器宽度变化 THEN System SHALL 自适应。
5. WHEN JSON 无效、缺必填字段或渲染异常 THEN System SHALL 显示源码并提示“图表数据无法解析”，不影响同消息其他内容。
6. WHEN 需要自定义图表（超出已支持类型）THEN 机器人 SHALL 使用 HTML 块；System SHALL 不接受 ECharts 原生 `option`。

### 需求 2：数据表块与指标卡片

**用户故事：** 作为用户，我希望业务表格带有进度条、状态标签、金额和占比，一眼判断状态。

#### 验收标准

1. WHEN 消息含合法 `datatable` 代码块 THEN System SHALL 渲染表格，支持单元格类型 `text`、`number`、`currency`、`percent`、`progress`、`ratio`、`badge`、`delta`。
2. WHEN 单元格为 `badge` THEN System SHALL 按 `tone`（`neutral`、`success`、`warning`、`danger`、`info`）着色，状态同时显示文字，不只靠颜色。
3. WHEN 单元格为 `ratio` THEN System SHALL 显示“已用 / 总量”；总量为 0 时只显示已用；已用大于总量时已用用危险色。
4. WHEN 图表块 `type` 为 `stat` THEN System SHALL 渲染一行指标卡片。
5. WHEN 表格超出消息宽度 THEN System SHALL 横向滚动。
6. WHEN 数据表无效 THEN System SHALL 按需求 1.5 降级。

### 需求 3：HTML 富内容块

**用户故事：** 作为用户，我希望机器人在需要定制排版或交互时输出可运行的小页面。

#### 验收标准

1. WHEN 机器人消息含闭合的 `html-preview` 代码块 THEN System SHALL 在预览壳 iframe 中以限高方式运行。
2. WHEN HTML 引用 HTTPS CDN 的脚本、样式、字体、图片 THEN System SHALL 允许加载；WHEN 网络不可用 THEN System SHALL 显示已渲染部分，并可切换查看源码。
3. WHEN HTML 中的脚本运行 THEN System SHALL 保证其拿不到应用的登录凭证、本地存储、Cookie，且无法调用宿主 IPC（独立不透明源）。
4. WHEN 页面高度变化 THEN System SHALL 自动调整高度，默认最大 480px，超出提供“展开”；展开后高度上限 4000px，超过时在预览内部滚动。
5. WHEN 用户点击“放大预览” THEN System SHALL 在现有预览弹窗中以更大尺寸运行；WHEN 点击“保存到资料空间” THEN System SHALL 将原始 HTML 保存为 `.html` 文件，之后可在资料空间重新打开或下载；WHEN 点击“查看源码” THEN System SHALL 显示可复制的源码。
6. WHEN 预览页面请求打开外部链接 THEN System SHALL 不自动打开，而是在宿主界面显示确认条，用户点击“打开”后才打开，且只允许 http/https 地址；桌面端 SHALL 通过支持 http/https 的外链能力打开（原 OAuth 链接命令保持仅 HTTPS）。
7. WHEN 用户消息、待发送消息、代码附件预览或普通 ```` ```html ```` 代码块出现 THEN System SHALL 仅显示源码，不执行。

### 需求 4：真实流式回复

**用户故事：** 作为用户，我希望机器人回复边生成边显示，富内容生成过程中有明确的占位。

#### 验收标准

1. WHEN `streamBotReplies` 为开启（默认值为开启）且机器人正在生成直接文本回复 THEN System SHALL 在客户端显示临时气泡并随文本增长更新，更新间隔不超过 300ms。
2. WHEN 回复文本含未闭合的富代码块 THEN System SHALL 在该位置显示对应类型的占位骨架，不显示半截 JSON 或 HTML。
3. WHEN 回复完成 THEN System SHALL 以回合 ID 关联临时气泡与持久化消息并原位替换，不出现重复气泡或明显闪烁；撤回通知先于消息到达时，System SHALL 保留气泡并主动刷新历史。
4. WHEN 回复被用户停止、出错、静默、转入工具调用或已通过 `SendToUser` 交付 THEN System SHALL 撤回预览并停止发布，不残留“生成中”状态；WHEN 回复因长度被截断 THEN System SHALL 按正常交付处理。
5. WHEN `streamBotReplies` 关闭 THEN System SHALL 不发布也不显示预览，消息完成后一次性出现。
6. WHEN 重新打开会话或刷新 THEN System SHALL 从持久化内容渲染，与生成完成时一致；历史中未闭合的富代码块显示源码。
7. WHEN 同一频道存在多个机器人的预览 THEN System SHALL 各自独立显示、互不覆盖；群聊调度顺序（按成员顺序依次回复）保持不变。
8. WHEN 闭合围栏到达客户端 THEN System SHALL 在 300ms 内开始渲染该块（不含 ECharts 首次加载）。

### 需求 5：机器人主动使用富内容

**用户故事：** 作为用户，我希望不用特别要求，机器人也会在合适场景主动使用图表和表格。

#### 验收标准

1. WHEN 机器人在 Bot 私聊或群聊中前台回复 THEN System SHALL 注入富内容指引（使用时机、三种格式与最小示例、“图表前后附文字结论”）。
2. WHEN 回复属于外部 IM 私聊（`external_dm`）、机器人间私聊（`agent_dm`）、语音轮次（存在 `voiceSessionId` 或 `voiceSpeech`）、静默摘要、子代理或后台自动化 THEN System SHALL 不注入。
3. WHEN 用户提出“对比几台设备内存”“汇总各工作流预算”“看当前关键指标”等问题 THEN 机器人 SHALL 在真实模型下主动输出 `chart` / `datatable` / `stat`。
4. WHEN 注入指引 THEN System SHALL 仅声明已实现的格式。

### 需求 6：结构化 presentation

**用户故事：** 作为机器人开发者，我希望通过 `SendToUser` 发送结构化富内容，并保证真实调用链路可达。

#### 验收标准

1. WHEN 模型调用 `SendToUser` 且 `type` 为 `presentation`、`question` 或 `secret` THEN Worker SHALL 带稳定的调用标识转交服务端内部工具接口处理，而不是只读取 `text`；仅当服务端返回已交付的消息时才标记已投递，最终回复不重复发送；被抑制、被拒绝或无法转交时最终回复照常发送。
2. WHEN 调用只含 `text` THEN System SHALL 保持现有行为（含语音）。
3. WHEN presentation 含 `chart`、`data_table`、`stat_tiles` 块 THEN System SHALL 校验并保存，块内字段与富代码块一致。
4. WHEN 频道不是 `bot_dm` THEN System SHALL 沿用现有 `presentation_channel_unsupported` 行为；顶层 `version` 必须为 `1`。
5. WHEN 客户端收到 presentation 消息 THEN System SHALL 按块顺序渲染（`markdown`、`chart`、`data_table`、`stat_tiles`、`place_map` 与 `ranked_media_list` 的卡片列表），并隐藏已保存的降级正文以避免重复。
6. WHEN 需要降级 THEN System SHALL 用 `presentation_fallback_text` 生成文本：图表为“标签：数值”列表，数据表为 Markdown 表格。

### 需求 7：交互卡片真实可用

**用户故事：** 作为用户，我希望机器人发来的提问、表单、密钥请求和外部草稿在真实环境中能显示并完成操作。

#### 验收标准

1. WHEN 消息 `metadata.type` 为 `question`、`user-form`、`secret`、`external-draft` THEN System SHALL 按各自真实字段映射为卡片，未知类型保持文本显示。
2. WHEN 用户回答或忽略提问 THEN System SHALL 分别调用 `widget-response`（`{value}`，支持单选、多选数组与无选项的自由文本）和 `widget-dismiss`。
3. WHEN 用户提交表单 THEN System SHALL 调用 `user-form`（`{values}`），字段按真实 `fields[].type`、`required`、`secret`、`options` 渲染；敏感字段不回显；WHEN 服务端返回待宿主填充回执 THEN System SHALL 显示“已提交，等待宿主填充”而不是“已填写成功”，且已有回执或返回冲突时先刷新状态而不是重试。
4. WHEN 用户提交密钥 THEN System SHALL 调用 `secret`（`{name, value, botId?, protected}`），完成后只显示脱敏回执。
5. WHEN 用户对外部草稿保存、发送、取消、刷新或批准 THEN System SHALL 调用 `external-draft`（`{action, draft?}`）：编辑后发送先保存完整草稿再发送；“批准”的文案表达为“批准并发送”；按响应的 `cardState` 展示 `sending`、`sent`、`failed`、`unknown`；`sending` 与 `unknown` 只提供刷新、不允许重发；不提供没有服务端契约的“永久批准”。
6. WHEN 提交成功 THEN System SHALL 以服务端返回或 `channel.message.updated` 事件更新卡片状态；WHEN 刷新页面 THEN 卡片状态 SHALL 与提交后一致。
7. WHEN 提交失败 THEN System SHALL 在卡片上显示错误并允许重试。

### 需求 8：外部连接器与通知降级

**用户故事：** 作为通过外部渠道接收机器人消息的用户，我希望收到的是可读文本，而不是 JSON。

#### 验收标准

1. WHEN 连接器发送、插件通知、外部消息投递、Worker 通知或移动推送的正文含富代码块 THEN System SHALL 将 `chart` 转为“标题 + 标签：数值”列表，`datatable` 转为 Markdown 表格，`html-preview` 转为“[HTML 内容，请在 BotSeat 中查看]”。
2. WHEN 某个富代码块无法解析 THEN System SHALL 输出“[内容无法解析，请在 BotSeat 中查看]”，客户端仍保留源码。
3. WHEN 降级 THEN 输出 SHALL 不含 `chart`、`datatable`、`html-preview` 围栏。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 应用首屏加载 THEN System SHALL 不加载 ECharts；首个图表出现时按需加载独立分包。
2. WHEN 对话中有 20 个以上图表 THEN System SHALL 仅初始化进入视口的图表。
3. WHEN 新增依赖 THEN System SHALL 在构建后记录主包与 `echarts-vendor` 分包的实际体积，并与改动前主包比较，主包 gzip 增量不超过 10KB。

### 非功能需求 2：可靠性与可访问性

1. WHEN 任一富内容渲染异常 THEN System SHALL 限制在该块内并显示源码。
2. WHEN 渲染图表与进度 THEN 图表 SHALL 有标题或文字摘要，进度条显示数值，工具栏可键盘操作。

### 非功能需求 3：可维护性

1. WHEN 新增图表类型或单元格类型 THEN 只需修改 Rust 与 TS 格式定义各一处及对应渲染组件。
2. WHEN 排查问题 THEN 错误 SHALL 沿用现有 `{error:{code,message,retryable,details}}` 格式。

## 成功定义

- 设计稿“周报摘要”表格与“内存容量对比”条形图，能由真实模型在不额外提示下生成并正确显示。
- 真实模型回复边生成边显示，富内容生成过程中显示骨架，完成后无重复或闪烁。
- 真实环境中提问、表单、密钥、外部草稿卡片可显示、可提交、刷新后状态一致。
- 浅色/深色与四种强调色下配色正确；托管 Web 与桌面端均通过验收。
- 前端测试、`cargo fmt --check`、clippy、`cargo deny check`、相关临时 PG17 测试通过，并完成最多 2 轮独立 Agent 复核。
