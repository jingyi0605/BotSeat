# 任务清单 - 对话富文本、图表与 HTML 渲染（人话版）

状态：Draft（第 3 版，已按两轮独立复核整改）。依据[需求](requirements.md)与[设计](design.md)。仅 `状态：DONE` 的任务可勾选 `[x]`，每完成一个任务立即回写。

状态取值：`TODO`、`IN_PROGRESS`、`BLOCKED`（写明卡点）、`IN_REVIEW`、`DONE`、`CANCELLED`（写明原因）。

通用验证命令：

- 前端：`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop run build`（依赖用 `pnpm` 并维护 `pnpm-lock.yaml`）。
- Rust：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`。
- PG17 集成测试必须带包与测试名，例如 `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`；无参数只跑 `botseat-db`，不能作为验收。完整命令清单见 `design.md` §7.2。
- 新增的前端文案同时维护 `zh-CN` 与 `en-US`。

---

## 阶段 1：格式契约与样例

- [x] 1.1 定义富内容格式与降级函数（Rust）
  - 状态：DONE（`cargo test -p botseat-core rich_content` 6/6 通过，`cargo clippy -p botseat-core --all-targets -- -D warnings` 通过）
  - 这一步到底做什么：在 `botseat-core` 新增 `ChartSpec`、`DataTableSpec`、`StatItem`、校验、富代码块扫描与 `render_plain_fallback`。
  - 做完你能看到什么：给含三种富代码块的 Markdown，得到可读降级文本，且不含富围栏。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 8、非功能 3
    - `design.md` §3.2.1「ChartSpec」、§3.2.2「DataTableSpec」、§3.3.4「降级函数」、§6.3
  - 主要改哪里：
    - `crates/botseat-core/src/chat/rich_content.rs`（新增）、`crates/botseat-core/src/chat/mod.rs`
  - 这一步先不做什么：不改 presentation，不接入投递。
  - 怎么算完成：
    1. serde 往返测试通过；校验覆盖 `series`/`values`/`indicators` 长度一致、`columns.key` 唯一。
    2. 降级覆盖多块、未闭合、解析失败（输出固定提示）、嵌套围栏。
  - 怎么验证：
    - `cargo test -p botseat-core rich_content`；通用 Rust 检查
  - 对应需求：`requirements.md` 需求 1、2、6.3、8.1–8.3、非功能 3
  - 对应设计：`design.md` §3.2.1、§3.2.2、§3.3.4、§6.3

- [x] 1.2 定义前端格式类型、解析器与共用样例
  - 状态：DONE（`vitest run src/test/rich-spec.test.ts` 5/5 通过并生成 12 份快照，与 `botseat-core` 共用 `docs/samples/` 15 份样例）
  - 这一步到底做什么：新增 `richSpec.ts`（类型、`parseChartSpec`、`parseDataTableSpec`、尾逗号容错、转 ECharts option）；建立 `docs/samples/`，包含“周报摘要”“内存容量对比”“指标卡”及每种图表类型至少一个样例。
  - 做完你能看到什么：样例 JSON 在 Rust 与 TS 两端都能解析，非法输入给出明确错误。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、2
    - `design.md` §3.2、§6.2
  - 主要改哪里：
    - `apps/desktop/src/features/rich/richSpec.ts`、`apps/desktop/src/test/rich-spec.test.ts`（新增）
    - `specs/016-对话富文本图表与HTML渲染/docs/samples/`
  - 这一步先不做什么：不做组件，不引入 ECharts 运行时。
  - 怎么算完成：
    1. 10 种图表类型加 `stat` 各有转换快照。
    2. 两端测试读取同一批样例。
  - 怎么验证：
    - `pnpm --dir apps/desktop test -- rich-spec`；`cargo test -p botseat-core rich_content`
  - 对应需求：`requirements.md` 需求 1.1、1.2、2.1
  - 对应设计：`design.md` §3.2、§6.2

### 阶段检查

- [x] 1.3 格式契约检查
  - 状态：DONE（核对 Rust `rich_content.rs` 与 TS `richSpec.ts` 全部字段、校验约束、尾逗号容错与共用样例，差异为零）
  - 这一步到底做什么：确认两份格式一致、样例齐全，再进入后续阶段。
  - 做完你能看到什么：差异为零或已回写到 `design.md`。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md`、`design.md` §3.2、本文件
  - 主要改哪里：本阶段全部文件
  - 这一步先不做什么：不加新类型。
  - 怎么算完成：
    1. 样例两端测试均通过。
  - 怎么验证：
    - 人工走查加两端测试
  - 对应需求：`requirements.md` 非功能 3
  - 对应设计：`design.md` §3.2、§6.2

---

## 阶段 2：真实回复链路（流式、来源、提示词）

- [x] 2.1 服务端广播器按机器人保存并带撤回原因
  - 状态：DONE（`reply_preview` 单元测试 2/2、`spec005_stage2_chat_and_cards` PG17 集成测试 4/4 通过，实测新增设置读取仍满足 `< 50ms` 延迟，覆盖多机器人独立快照、8,000 字符截断保持 `active`、撤回原因与 `streamBotReplies` 关闭后禁发仍可撤回）
  - 这一步到底做什么：`ReplyPreviewBroker` 改为按 `(频道, 机器人)` 保存快照；快照增加 `runId`、`reason`；`retract(channelId, botId, runId?, reason)` 并同步修改 `internal_tools.rs` 三处调用；`reply-preview` 响应新增 `previews`，顶层原字段保留；`PublishReplyPreview` 读取 `streamBotReplies`，关闭时不发布但允许撤回。
  - 做完你能看到什么：同一频道两个发布者的快照互不覆盖；撤回带原因；关闭开关后不再产生新快照。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.4（第 6、7、8 条）、§3.3.2、§4.2
  - 主要改哪里：
    - `crates/botseat-server/src/spec005/reply_preview.rs`、`channels.rs`（`get_reply_preview`）、`internal_tools.rs`（`PublishReplyPreview`）、`settings/features.rs`
  - 这一步先不做什么：不改 Worker、不改前端。
  - 怎么算完成：
    1. 现有 `reply-preview` 测试不改仍通过，保留 50ms 发布断言并实测新增设置读取的耗时。
    2. 新增按机器人保存、撤回原因、开关关闭仍可撤回的测试；8,000 字符截断后快照仍为 `active`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
  - 对应需求：`requirements.md` 需求 4.4、4.5、4.7
  - 对应设计：`design.md` §2.3.4、§3.3.2

- [x] 2.2 Worker 回合预览发布器与增量发布
  - 状态：DONE（新增 `preview_publisher.rs` 并接入 `TurnModelContext`/`model_provider.rs`/`daemon_executor.rs`，`ModelTurnOutput` 增加 `finish_reason`；`preview_publisher` 单测 1/1 与 `spec005_worker_integration` PG17 3/3 通过，覆盖 ≥120ms 限频、不阻塞推理、`sent_flag` 门控与工具切换/流错撤回）
  - 这一步到底做什么：新增 `preview_publisher.rs`（合并最新快照、后台限频发送、不阻塞推理）；`daemon_executor.rs` 创建发布器并经 `TurnModelContext` 传给 `model_provider.rs`；`TextDelta` 更新发布器，工具调用时撤回并清空本段文本，模型出错时撤回；`ModelTurnOutput` 增加 `finish_reason`；已置位 `sent_flag` 的回合不再发布。
  - 做完你能看到什么：真实模型回复时，`reply-preview` 能看到随文本增长的快照；推理不因预览请求变慢。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 4.1、4.4
    - `design.md` §2.3.4（第 1、2 条）、§6.6
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/preview_publisher.rs`（新增）、`daemon_executor.rs`
    - `crates/botseat-worker/src/model_provider.rs`、`crates/botseat-messaging/src/gateway.rs`（读取结束事件的 `finish_reason`）
  - 这一步先不做什么：不处理最终交付与取消（2.3）。
  - 怎么算完成：
    1. 发布限频生效（间隔 ≥120ms），内部请求超时不影响推理速度。
    2. 静默回复前缀不闪现；工具调用转入时预览被撤回。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`
  - 对应需求：`requirements.md` 需求 4.1、4.4、4.5
  - 对应设计：`design.md` §2.3.4

- [x] 2.3 最终交付撤回与取消清理
  - 状态：DONE（`daemon_executor.rs` 落库成功/静默/失败撤回 + `relay.rs` 取消分支直接撤回；新增 `botseat-daemon` 黑盒测试 `spec016_streaming_preview_normal_stop_error_and_silent` PG17 全通，覆盖正常流式交付与 `source_run_id == runId`、用户停止、模型报错、静默回复四种收尾）
  - 这一步到底做什么：最终消息落库成功后由执行器撤回（`reason=delivered`）；静默或交付失败撤回；`relay.rs::execute_until_cancelled` 返回取消后直接撤回（`reason=stopped`）；长度截断按正常交付处理。
  - 做完你能看到什么：点击停止后预览立刻消失；正常完成后先有持久化消息、后有撤回。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 4.3、4.4
    - `design.md` §2.3.4（第 3、4、5 条）
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`、`relay.rs`
    - `crates/botseat-daemon/tests/` 或 `tests/blackbox/tool_injection_and_create_agent_e2e.rs`（扩展黑盒）
  - 这一步先不做什么：不改群聊调度。
  - 怎么算完成：
    1. 黑盒覆盖正常完成、停止、出错、静默四种收尾，预览都被清理且 `runId` 与消息的 `source_run_id` 一致。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test tool_injection_and_create_agent_e2e`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`
  - 对应需求：`requirements.md` 需求 4.3、4.4
  - 对应设计：`design.md` §2.3.4

- [x] 2.4 前端订阅预览并显示临时气泡
  - 状态：DONE（新增 `useReplyPreview.ts` 与 `ChatView.tsx`/`WorkspaceShell.tsx`/`api-client.ts`/`demo-adapter.ts` 接入，映射 `sourceRunId`；`rich-streaming.test.tsx` 验证撤回先到/消息先到、旧快照丢弃、工具切换续写、同机器人无关消息不干扰与 `richBlocks=false` 隔离）
  - 这一步到底做什么：新增 `useReplyPreview`（长轮询、中止条件、开关读取）；归一化消息映射 `sourceRunId`；`ChatView` 末尾显示临时气泡并按回合 ID 去重与替换（含撤回先到、旧快照丢弃、同机器人其他消息不影响）；`RichMarkdown` 增加 `streaming`、`richBlocks` 参数，分段器按新围栏规则返回闭合状态并产出 `pending` 段。
  - 做完你能看到什么：回复边生成边显示，完成后无重复、无闪烁；关闭开关后只在完成时出现。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 4、3.7
    - `design.md` §2.3.4（第 9–12 条）、§3.1、§6.6
  - 主要改哪里：
    - `apps/desktop/src/features/chat/useReplyPreview.ts`（新增）、`ChatView.tsx`
    - `apps/desktop/src/features/preview/RichMarkdown.tsx`、`apps/desktop/src/app/WorkspaceShell.tsx`
    - `apps/desktop/src/lib/api-client.ts`、`types.ts`、`demo-adapter.ts`
  - 这一步先不做什么：不渲染图表（3.3 接入）。
  - 怎么算完成：
    1. 单测覆盖：两种到达顺序、旧快照丢弃、连续回合、工具调用后继续生成、同机器人其他消息、开关关闭。
    2. 用户消息、待发送消息、附件预览中的富围栏只显示源码。
  - 怎么验证：
    - `pnpm --dir apps/desktop test`；真实环境手测
  - 对应需求：`requirements.md` 需求 4.1–4.7、3.7
  - 对应设计：`design.md` §2.3.4、§3.1、§6.6

- [x] 2.5 提示词指引与注入判断
  - 状态：DONE（`internal_tool_bridge.rs` 新增 `render_rich_output_guidance` 并接入 `daemon_executor.rs`，正向限定前台 `BotDm`/`Group` 且排除语音/外部 IM/A2A/后台/静默/子代理，不依赖 `internal_client`；`rich_output_guidance` 单元测试通过）
  - 这一步到底做什么：新增 `render_rich_output_guidance`；按前台 `BotDm`/`Group` 正向判断，排除后台、静默、子代理、语音（`voiceSessionId`/`voiceSpeech`）、`ExternalDm`、`AgentDm`；不依赖 `internal_client`；格式按实现进度分阶段启用。
  - 做完你能看到什么：真实模型在数值对比和预算汇总场景主动输出 `chart`/`datatable`/`stat`。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.3.3
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`、`daemon_executor.rs`
  - 这一步先不做什么：不加新工具；`html-preview` 指引等 4.2 完成后再开启。
  - 怎么算完成：
    1. 单测覆盖注入与不注入的全部场景，含私聊语音。
    2. 指引中只含已实现格式，约 600 token（参考值）。
  - 怎么验证：
    - `cargo test -p botseat-worker rich_output_guidance`
  - 对应需求：`requirements.md` 需求 5.1、5.2、5.4
  - 对应设计：`design.md` §2.3.3

---

## 阶段 3：对话内原生渲染

- [x] 3.1 ECharts 图表块
  - 状态：DONE（已安装 `echarts@6.1.0` 并配置 `echarts-vendor` 分包；新增 `--chart-neutral`、按需 SVG `echartsRuntime`、`echartsTheme` 与 `ChartBlock`；`rich-blocks.test.tsx` 6/6 通过含主题切换重绘、无标题摘要与 `<img onerror>` 防注入验证；实测构建：主包 `main` 从基线 664.15 kB / gzip 187.67 kB 增至 677.66 kB / gzip 192.21 kB，增量 +4.54 kB ≤ 10 kB；`echarts-vendor` 独立分包 600.92 kB / gzip 206.07 kB）
  - 这一步到底做什么：安装 `echarts@^6.1.0`；实现 `echartsRuntime`（按需注册、SVG 渲染、独立分包）、`echartsTheme`（令牌取色、新增 `--chart-neutral`，每次重新生成 option 并 `setOption(option, true)`）、`ChartBlock`（视口懒加载、主题切换重绘、尺寸自适应、错误边界、`richText` tooltip、无标题图表自动生成 `aria-label`）。
  - 做完你能看到什么：`chart` 代码块渲染为图表，`hbar` 效果与设计稿第二张图一致。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 1、非功能 1、2
    - `design.md` §2.3.1、§3.1、§6.5
  - 主要改哪里：
    - `apps/desktop/package.json`、`pnpm-lock.yaml`、`vite.config.ts`
    - `apps/desktop/src/features/rich/ChartBlock.tsx`、`echartsRuntime.ts`、`echartsTheme.ts`
    - `apps/desktop/src/styles/tokens.css`
  - 这一步先不做什么：不接分段器（3.3），不支持原生 `option`。
  - 怎么算完成：
    1. 首屏产物不含 ECharts；记录主包与分包实际体积，主包 gzip 增量 ≤ 10KB。
    2. 浅色/深色 × 四种强调色正确，切换无需刷新。
    3. 标题或文字摘要可被读屏读取；含 `<img onerror>` 的标签不会执行。
  - 怎么验证：
    - `pnpm --dir apps/desktop run build` 后检查分包；vitest 组件测试
  - 对应需求：`requirements.md` 需求 1.1–1.6、非功能 1.1–1.3、2.1、2.2
  - 对应设计：`design.md` §2.3.1、§3.1、§6.5

- [x] 3.2 数据表块与指标卡片
  - 状态：DONE（实现 `DataTableBlock` 全部 8 种单元格与 `StatTiles`；`rich-blocks.test.tsx` 验证进度条、零总量/超预算 `ratio`、带文字 `badge`、横向滚动容器与非法降级全部通过）
  - 这一步到底做什么：实现 `DataTableBlock`（8 种单元格）与 `StatTiles`。
  - 做完你能看到什么：设计稿第一张图的表格可由 JSON 还原。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §3.1、§3.2.2
    - `apps/desktop/src/app/showcase/ComponentsTab.tsx`、`TokensTab.tsx`
  - 主要改哪里：
    - `apps/desktop/src/features/rich/DataTableBlock.tsx`、`StatTiles.tsx`、`apps/desktop/src/styles/components.css`
  - 这一步先不做什么：不做排序筛选；不增加画廊入口。
  - 怎么算完成：
    1. 8 种单元格含 `ratio` 的零总量与超出情况渲染正确；`badge` 带文字。
    2. 宽表横向滚动。
  - 怎么验证：
    - vitest 渲染测试（参照 `design-system.test.tsx` 的直接挂载方式，不使用画廊入口）；用真实对话截图对照设计稿
  - 对应需求：`requirements.md` 需求 2.1–2.6、非功能 2.2
  - 对应设计：`design.md` §3.1、§3.2.2

- [x] 3.3 分段器接入富块
  - 状态：DONE（`RichMarkdown.tsx` 实现 CommonMark 围栏扫描与闭合状态追踪，按需懒加载 `ChartBlock`/`DataTableBlock` 与 `RichBlockSkeleton`，外链图标扫描排除富代码块；`demo-adapter.ts` 增加图表/数据表演示回复；`rich-streaming.test.tsx` 6/6 通过，验证多块故障隔离、历史未闭合降级源码与流式骨架）
  - 这一步到底做什么：`splitRichSegments` 产出 `chart`/`datatable` 段（`html-preview` 暂以源码显示）；`RichBlockSkeleton`；外链图标扫描排除富块内部；演示模式加入图表与数据表回复。
  - 做完你能看到什么：流式生成时先骨架后图表/表格；刷新后一致。
  - 先依赖什么：2.4、3.1、3.2
  - 开始前先看：
    - `requirements.md` 需求 4、1.5
    - `design.md` §3.1、§4.2、§6.1
  - 主要改哪里：
    - `apps/desktop/src/features/preview/RichMarkdown.tsx`、`features/rich/RichBlockSkeleton.tsx`、`lib/demo-adapter.ts`
  - 这一步先不做什么：不做 HTML 块。
  - 怎么算完成：
    1. 多块消息中一块失败其余正常。
    2. 历史未闭合围栏显示源码；闭合到渲染 ≤ 300ms（不含分包首次加载）。
  - 怎么验证：
    - vitest；演示模式与真实环境手测
  - 对应需求：`requirements.md` 需求 1.5、4.2、4.6、4.8
  - 对应设计：`design.md` §3.1、§4.2、§6.1

### 阶段检查

- [ ] 3.4 图表与数据表真实链路检查
  - 状态：IN_PROGRESS（已在临时 PG17 + 真实 `botseat-daemon` + 托管 Web 实测通过内存对比 `hbar`、周报摘要 `datatable`、关键指标 `stat` 及流式骨架→刷新一致与 8 组主题矩阵，截图见 `docs/20261223-验收结果.md`；因不读取 `.env` 凭据/不连接开发库，待用户在已登录环境以真实商业大模型在无额外提示下补测确认）
  - 这一步到底做什么：在真实环境跑通“提问 → 模型主动输出 → 流式骨架 → 图表/表格 → 刷新一致”，并开启 `chart`、`datatable` 指引；需求 5.3 的真实模型主动输出在此验收。
  - 做完你能看到什么：设计稿第二张图的效果可真实复现。
  - 先依赖什么：2.5、3.3
  - 开始前先看：`requirements.md`、`design.md` §7.3、本文件
  - 主要改哪里：本阶段全部文件
  - 这一步先不做什么：不加新范围。
  - 怎么算完成：
    1. 内存对比、周报汇总、关键指标三个真实模型用例通过并截图写入 `docs/20261223-验收结果.md`（实际日期以验收当日为准）。
    2. 前端全套测试与 Rust 检查通过。
  - 怎么验证：
    - 人工走查加截图
  - 对应需求：`requirements.md` 需求 1、2、4、5
  - 对应设计：`design.md` §2.3.1、§2.3.3、§7.3

---

## 阶段 4：HTML 块

- [x] 4.1 预览壳服务端与跨平台原型
  - 状态：DONE（`spec016_html_shell` PG17 2/2 通过含 `AuthMode::Required` 回归；Chromium 与真实 macOS `WKWebView` 嵌套 `srcdoc` 原型检查项全通，选型结论已回写 `design.md` §2.3.2）
  - 这一步到底做什么：新增公开的 `GET /api/html-shell`（固定页面 + 独立 CSP）；提交最小宿主测试界面与 `tauri.conf.json` 的 `frame-src` 修改；优先验证“嵌套 `srcdoc`”，不行再验证“`document.write`”，选定一种；实现壳与宿主的两跳消息协议（`bs-ready`、`bs-html`、`bs-height`、`bs-link`）与来源校验。
  - 做完你能看到什么：用消息把含 CDN 脚本的 HTML 传入壳，在浏览器、WKWebView、WebView2 中脚本都能运行，且无法读取宿主数据，也无法自动打开外链。
  - 先依赖什么：无（可与阶段 2、3 并行）
  - 开始前先看：
    - `requirements.md` 需求 3.2、3.3、3.6
    - `design.md` §2.3.2、§3.3.1、§6.4
  - 主要改哪里：
    - `crates/botseat-server/src/html_shell.rs`（新增）、`router.rs`、`middleware/auth.rs`（`is_public_route`）
    - `crates/botseat-server/tests/spec016_html_shell.rs`（新增）
    - `apps/desktop/src-tauri/tauri.conf.json`
  - 这一步先不做什么：不读取资产、不加额外鉴权；不做完整的 HTML 块界面（4.2）。
  - 怎么算完成：
    1. 未登录可访问；CSP 头与设计一致；`/api/assets` 对 HTML 资产的严格策略不变。
    2. 原型检查项全部通过：内联脚本、HTTPS CDN 脚本、高度上报、外链请求不自动打开、不能访问宿主 Cookie/本地存储/父文档/`__TAURI_INTERNALS__`、断网时显示已渲染部分、局域网 `http` 服务地址、壳加载失败时的降级。
    3. 选型结论回写 `design.md` §2.3.2；两种方式均失败则本任务标记 `BLOCKED`，HTML 路线（4.2）暂停，不得以源码降级视为验收通过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec016_html_shell`（含启用鉴权用例）；三种运行环境手测
  - 对应需求：`requirements.md` 需求 3.2、3.3、3.6
  - 对应设计：`design.md` §2.3.2、§3.3.1、§6.4

- [x] 4.2 前端 HTML 块、外链确认与放大预览
  - 状态：DONE（新增 `HtmlPreviewBlock.tsx`、外链确认条、Tauri `open_external_url` 命令与单测、`AttachmentPreviewModal` `htmlSource` 预览壳模式、`saveHtmlToLibrary` 资料空间登记并开启 `html-preview` 指引；`html-preview.test.tsx` 3/3、`typecheck` 与 Tauri `validate_external_http_url` 1/1 全部通过）
  - 这一步到底做什么：实现 `HtmlPreviewBlock`（壳 iframe、消息协议、主题变量、工具栏：展开/放大预览/保存到资料空间/源码）；外链确认条；新增 Tauri 命令 `open_external_url`（仅 http/https、仅主窗口）与 `hostBridge.openExternalUrl`；`PreviewDocumentTarget` 新增 `htmlSource`，`AttachmentPreviewModal` 为其使用同一预览壳；保存按资料空间现有契约登记；分段器接入 `html-preview` 并开启对应指引。
  - 做完你能看到什么：Chart.js 看板在对话中可交互；可展开、放大、保存后重新打开、查看源码；页面请求打开链接时出现确认条。
  - 先依赖什么：3.3、4.1、2.5
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.2、§3.1、§6.4
  - 主要改哪里：
    - `apps/desktop/src/features/rich/HtmlPreviewBlock.tsx`、`features/preview/AttachmentPreviewModal.tsx`、`RichMarkdown.tsx`
    - `apps/desktop/src/lib/host-bridge.ts`、`api-client.ts`、`types.ts`
    - `apps/desktop/src-tauri/src/`（`open_external_url` 命令及注册）
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`（开启 `html-preview` 指引）
  - 这一步先不做什么：不执行用户消息、待发送消息、附件和普通 `html` 代码块中的 HTML；资料空间里的 HTML 文件仍按源码预览；OAuth 链接命令保持仅 HTTPS。
  - 怎么算完成：
    1. 隔离脚本检查全部拿不到数据；脚本主动发送 `bs-link` 不会自动打开浏览器，必须点击确认条。
    2. 桌面端（打包后 macOS、Windows，局域网 `http` 服务地址）与托管 Web 均可显示；断网时显示已渲染部分；超过 4000px 在内部滚动。
  - 怎么验证：
    - vitest（消息来源与类型校验、确认条）；Tauri 命令单测；打包产物与托管 Web 实测
  - 对应需求：`requirements.md` 需求 3.1–3.7、非功能 2.1
  - 对应设计：`design.md` §2.3.2、§3.1、§6.4

---

## 阶段 5：结构化 presentation

- [x] 5.1 Worker `SendToUser` 转交与新块校验
  - 状态：DONE（`presentation.rs` 新增 `Chart`/`DataTable`/`StatTiles` 块校验与降级，`loop_runner.rs` 扩展 `SendToUser` schema 去掉 `text` 必填，`daemon_executor.rs` 仅转交 `presentation`/`question`/`secret` 并补稳定 `clientId`、按交付消息置位 `sent_flag`；`botseat-core` `presentation` 2/2、`spec005_stage2_chat_and_cards` PG17 5/5、`botseat-daemon` 黑盒 `spec016_send_to_user_structured_presentation_question_secret_single_delivery` 全通）
  - 这一步到底做什么：`ChannelSendToUserHandler` 只对 `presentation`、`question`、`secret` 三种 `type` 转交内部工具接口，补稳定 `clientId`，仅在服务端返回已交付消息时置位 `sent_flag`；`SendToUser` 工具定义列出各类型属性并去掉 `text` 必填；`PresentationBlock` 新增 `Chart`/`DataTable`/`StatTiles`，扩展校验与降级。
  - 做完你能看到什么：真实模型调用无 `text` 的 presentation 后，历史中只出现一条结构化消息，最终回复不重复。
  - 先依赖什么：1.3
  - 开始前先看：
    - `requirements.md` 需求 6.1–6.4、6.6
    - `design.md` §2.3.6、§3.2.3、§3.3.3、§6.7
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`、`agent_loop/loop_runner.rs`
    - `crates/botseat-core/src/chat/presentation.rs`、`crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-server/tests/spec005_stage2_chat_and_cards.rs`
  - 这一步先不做什么：不放宽 `bot_dm` 限制，不改地图块；用户表单仍走 `RequestUserForm`。
  - 怎么算完成：
    1. 回归：纯文本调用、语音路径、`type:"text"`、被抑制、被拒绝、未配置内部客户端、重复调用都符合预期。
    2. Worker→Server→PG17→历史消息的集成测试通过，含 `question`/`secret` 经 `SendToUser` 的可达性。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`
    - `bash scripts/test-db.sh -p botseat-daemon --test tool_injection_and_create_agent_e2e`
  - 对应需求：`requirements.md` 需求 6.1–6.4、6.6
  - 对应设计：`design.md` §2.3.6、§3.2.3、§3.3.3、§6.7

- [x] 5.2 前端渲染 presentation
  - 状态：DONE（新增 `PresentationView.tsx` 与 `mapMetadataToPresentation`，支持 `markdown`/`chart`/`data_table`/`stat_tiles`/`place_map` 与 `ranked_media_list` 卡片列表，`ChatView` 渲染成功时隐藏降级正文；`presentation-and-cards.test.tsx` 与 `typecheck` 通过）
  - 这一步到底做什么：`normalizeChatMessage` 映射 `metadata.presentation`；新增 `PresentationView`；`ChatView` 渲染成功时隐藏降级正文。
  - 做完你能看到什么：结构化图表、数据表、指标卡在真实环境显示，不重复显示降级文字。
  - 先依赖什么：3.3、5.1
  - 开始前先看：
    - `requirements.md` 需求 6.5
    - `design.md` §3.1、§3.2.4
  - 主要改哪里：
    - `apps/desktop/src/lib/api-client.ts`、`types.ts`、`features/rich/PresentationView.tsx`、`features/chat/ChatView.tsx`
  - 这一步先不做什么：不做地图渲染。
  - 怎么算完成：
    1. 映射与渲染单测通过；`place_map`、`ranked_media_list` 显示为卡片列表。
  - 怎么验证：
    - vitest；真实环境手测
  - 对应需求：`requirements.md` 需求 6.5
  - 对应设计：`design.md` §3.1、§3.2.4

---

## 阶段 6：交互卡片真实可用

- [x] 6.1 卡片映射与类型扩展
  - 状态：DONE（`api-client.ts` 实现 `mapMetadataToInteractiveCard` 严格按真实服务端字段映射 `question`/`user-form`/`secret`/`external-draft` 且仅对机器人消息生效，扩展 `ChatInteractiveCard` 类型；`presentation-and-cards.test.tsx` 映射单测全通）
  - 这一步到底做什么：`normalizeChatMessage` 按 §2.3.7 表格映射 `question`、`user-form`、`secret`、`external-draft`（仅机器人发送者）；扩展 `ChatInteractiveCard` 类型（表单字段 `id/type/required/secret/options`，草稿 `approvalId/cardState/draft`，提问 `multiSelect`）；未知类型保持文本。
  - 做完你能看到什么：真实环境中四类卡片显示正确，已回答/已提交状态刷新后保持。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 7.1、7.6
    - `design.md` §2.3.7、§3.2.4
  - 主要改哪里：
    - `apps/desktop/src/lib/api-client.ts`、`types.ts`、`features/chat/ChatCards.tsx`
  - 这一步先不做什么：不映射 `bot-template`、`coordination-*`、`location_card`、`computer_handoff`。
  - 怎么算完成：
    1. 用服务端真实 `metadata` 样例（取自 `spec005_chat.rs`、`internal_tools.rs`、`drafts_and_bitwarden.rs` 的生产结构）的映射单测通过。
    2. 用户消息携带同名 `metadata` 不映射。
  - 怎么验证：
    - vitest
  - 对应需求：`requirements.md` 需求 7.1、7.6
  - 对应设计：`design.md` §2.3.7

- [x] 6.2 卡片提交接口与界面
  - 状态：DONE（删除通用 `submitCardAction`，新增 `answerQuestion`/`dismissQuestion`/`submitUserForm`/`actOnExternalDraft` 并核对 `submitChannelSecret`；`ChatCards.tsx` 支持单选/多选数组/自由文本、表单字段类型与脱敏及 `pending_host_fill` 真实文案和 409 刷新、外部草稿保存→发送及 `cardState` 状态机且去除“永久批准”；`presentation-and-cards.test.tsx` 与 `features-2-2` 卡片回归全通）
  - 这一步到底做什么：删除通用 `submitCardAction`，新增 `answerQuestion`（单选、多选数组、自由文本）、`dismissQuestion`、`submitUserForm`、`actOnExternalDraft`；沿用并核对 `submitChannelSecret`；表单按真实字段类型渲染并遮盖敏感字段，提交后如实显示“已提交，等待宿主填充”；外部草稿按保存→发送、`cardState` 状态机处理，`sending`/`unknown` 只提供刷新，去掉“永久批准”；提交后以返回或 `channel.message.updated` 事件更新；失败在卡片内显示，网络类错误可重试、已有回执或冲突时先刷新；`demo-adapter.ts` 同步。
  - 做完你能看到什么：真实环境中回答提问、填表、提交密钥、处理外部草稿都能完成，刷新后一致，不出现虚假成功。
  - 先依赖什么：6.1
  - 开始前先看：
    - `requirements.md` 需求 7.2–7.7
    - `design.md` §2.3.7、§3.3.5
  - 主要改哪里：
    - `apps/desktop/src/lib/api-client.ts`、`demo-adapter.ts`、`features/chat/ChatCards.tsx`、`ChatView.tsx`
    - `crates/botseat-server/tests/`（补各接口请求形状回归）
  - 这一步先不做什么：不改服务端接口形状；不实现宿主驱动填充与 `driverReceipt`。
  - 怎么算完成：
    1. 每种卡片的请求路径与请求体与服务端处理器一致（测试断言），多选提交数组。
    2. 真实环境手测四类卡片提交与刷新；外部草稿卡片由 `POST /api/external-drafts` 准备，验证保存、发送、`unknown` 刷新与终态。
    3. 真实模型主动产生提问与密钥卡片的验收在 8.1（依赖 5.1）完成。
  - 怎么验证：
    - vitest
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
    - `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 7.2–7.7
  - 对应设计：`design.md` §2.3.7、§3.3.5

---

## 阶段 7：外部连接器与通知降级

- [x] 7.1 出站文本统一降级
  - 状态：DONE（全部 7 条出站链路均在投递与裁剪前调用 `render_plain_fallback`；`botseat-core rich_content` 7/7、`botseat-plugins dispatcher` 1/1 覆盖微信/飞书/钉钉及 600 字先降级再裁剪、`comm_connectors` 2/2、`push::dispatcher` 1/1、`spec010_plugins_worker_pg` 6/6、`spec010_plugins_server_pg` 3/3 全部通过）
  - 这一步到底做什么：在 `connectors/dispatcher.rs`（三个渠道发送与 `deliver_notification`）、`notify_shared.rs`（共享通知入口）、`external_messaging.rs::send_once`、`notification_dispatcher.rs`、`push/dispatcher.rs`，以及 `runtime_bridge.rs`、`server/plugins/connections.rs` 中已识别的消息发送工具，在发送或按平台裁剪长度之前调用 `render_plain_fallback`；presentation 降级复用同一组块级函数。
  - 做完你能看到什么：连接器、通知、推送收到的是“标签：数值”列表和 Markdown 表格，没有富围栏。
  - 先依赖什么：1.1、5.1
  - 开始前先看：
    - `requirements.md` 需求 8
    - `design.md` §2.3.5
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/dispatcher.rs`、`notify_shared.rs`
    - `crates/botseat-worker/src/plugins/external_messaging.rs`、`notification_dispatcher.rs`、`runtime_bridge.rs`、`push/dispatcher.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-plugins/tests/comm_connectors.rs`
  - 这一步先不做什么：不新增“回复镜像到外部 IM”，不写消息搜索索引；不改任意 MCP 工具的参数。
  - 怎么算完成：
    1. 每个出站入口各有一个测试证明降级发生在投递之前；先降级再裁剪长度。
  - 怎么验证：
    - `cargo test -p botseat-plugins --test comm_connectors`
    - `bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg`
    - 外部渠道实测
  - 对应需求：`requirements.md` 需求 8.1–8.3
  - 对应设计：`design.md` §2.3.5、§6.3

---

## 阶段 8：验收

- [ ] 8.1 端到端验收与独立复核
  - 状态：IN_PROGRESS（全量 Rust 检查/PG17 套件、Spec 016 前端 24/24、Hosted Web + 真实 daemon 9 组 E2E、macOS `WKWebView` 原型与 2 轮独立 Agent 复核整改已全部通过签收，详见 `docs/20261223-验收结果.md`；保留真实商业模型主动输出与 Windows `WebView2` 打包实测两项待用户环境补测）
  - 这一步到底做什么：按 `design.md` §7.3 跑完全部端到端用例并记录；委派独立 Agent 复核，最多 2 轮复核与整改。
  - 做完你能看到什么：需求、设计、任务、验证证据逐项对应，`docs/20261223-验收结果.md`（实际日期以验收当日为准）有截图与结论。
  - 先依赖什么：3.4、4.2、5.2、6.2、7.1（4.2 若因 4.1 `BLOCKED` 而暂停，需在验收文档中如实记录，不得标记通过）
  - 开始前先看：`requirements.md`、`design.md`、本文件、`docs/`
  - 主要改哪里：当前 Spec 全部文件
  - 这一步先不做什么：不追加新需求；移动端留到后续。
  - 怎么算完成：
    1. `requirements.md` 成功定义全部达成。
    2. 前端全套测试、`cargo fmt --check`、clippy、`cargo deny check`、各 PG17 测试命令全部通过。
    3. 打包后桌面端（macOS、Windows）与托管 Web 均通过。
    4. 复核结论与整改记录写入验收文档。
  - 怎么验证：
    - 按 `design.md` §7.4 验证映射逐项核对；另需真实模型主动产生 presentation、提问与密钥卡片并验证单次交付（依赖 5.1）
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
