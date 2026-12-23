# 016.1 流式输出丝滑渲染设计

状态：Draft

[需求](requirements.md) · [任务](tasks.md)

## 1 概述

数据链路沿用 Spec 016：Worker 合并增量（≥120ms）→ `ReplyPreviewBroker` → 桌面端 `useReplyPreview` 长轮询得到完整快照。本设计只在“快照 → 屏幕”之间插入四层：节奏控制（§2）、未完成 Markdown 修补（§3）、稳定渲染树（§4）、气泡组件与交接（§5），并替换滚动跟随（§6），视觉细节见 §7。

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `apps/desktop/src/lib/stream-pacer.ts` | 逐帧节奏控制、字素边界、不可见语法跳过 | 快照文本、时间 | 显示前缀长度 |
| `apps/desktop/src/lib/streaming-markdown.ts` | 修补显示前缀末尾的未完成 Markdown | 显示前缀 | 可渲染 Markdown |
| `apps/desktop/src/components/ui/MarkdownText.tsx` | 词级淡入节点、块级记忆化、尾部标记 | Markdown、`animate`、`streamTail` | React 树 |
| `apps/desktop/src/features/preview/RichMarkdown.tsx` | 统一分段结构、代码逐行高亮、渲染缓存 | Markdown、`streaming` | React 树 |
| `apps/desktop/src/features/chat/SmoothStreamContent.tsx` | 节奏 Hook 与流式气泡内容组件 | 文本、`live` | 气泡内容 |
| `apps/desktop/src/features/chat/useStickToBottom.ts` | 贴底缓动跟随与上滑脱离 | 滚动容器、内容容器 | 滚动控制 |
| `apps/desktop/src/features/chat/ChatView.tsx` | 预览与持久化消息共用行、分组对齐 | 预览、历史消息 | 会话行 |

## 2 节奏控制 StreamPacer（需求 1，任务 1）

- 快照为全量文本：`update(text, now)` 记录到达时间，以 EMA（α=0.3，限幅 40–1000ms）估计到达间隔 `interval`。
- 指令速度在每次到达时计算：`commanded = backlog / clamp(interval × 1.25, 60, 700)`，使下一批到达时上一批恰好显示完，并留 25% 抖动缓冲；稳态速度等于输入速率，滞后约 1.25 个间隔。
- 每帧 `tick(now)`：实际速度以时间常数 90ms 平滑逼近指令速度（批次间无速度台阶，起步自然缓入）；下限为 `backlog / 700ms` 与 24 字符/秒，保证滞后有界、短尾不爬行；单帧时间上限 250ms，空闲后首帧按 16ms 计算。
- 结束（`setLive(false)`）：指令速度改为 `max(当前速度 × 1.5, backlog / 500ms)` 的恒定值，既不突冲也不指数拖尾。
- 改写：新文本不以显示前缀开头时回退到公共前缀（按字素边界向下对齐）。
- 边界：`revealBoundary` 先跳过不可见语法，再用 `Intl.Segmenter` 对齐到字素边界（无该 API 时按代理对、ZWJ、变体选择符、肤色修饰符等规则回退）。不可见语法包括行首列表/标题/引用/表格竖线标记、链接地址 `](…)`（显示位置恰好停在 `]` 与 `(` 之间时同样跳过）、表格分隔行（上一行含 `|`，且本行含 `|` 或 `---`，避免误伤列表项 `-`）、围栏开闭行；`chart`、`datatable`、`html-preview` 未闭合时显示骨架，其正文直接跳到闭合围栏之后，保证闭合围栏到达即渲染。

## 3 未完成 Markdown 修补（需求 2，任务 1）

`healStreamingMarkdown` 仅处理末尾未完成的行，已完成行不改写，持久化消息不经过此函数：

1. 按与 `splitRichSegments` 一致的 CommonMark 规则扫描围栏与 `$$`/`\[` 公式块：处于未闭合围栏中时，仅移除正在输入的开启行或闭合行；处于公式块中时不做修补。
2. 末行只有块标记（`#`、`-`、`1.`、`>`、`|`、`` ` ``、`--`、`- [ ]` 等）时暂不显示。
3. 行内修补：半截链接显示为标签（地址已是 http(s)/mailto 前缀时保留为链接），仍未闭合的 `[` 去掉方括号（已闭合的 `[1]` 保持原样）；按嵌套顺序闭合 `**`、`~~`、`*`、`` ` ``，单个 `*` 前一个字符为字母或数字（如 `5*3`）时不视为斜体开始，标记后尚无内容时直接移除标记；表格行只修补最后一个单元格。
4. 表格：表头开始输入即补出分隔行（列数取表头，已输入的对齐单元格保留），分隔行输入中时替换为完整分隔行。

## 4 稳定渲染树（需求 2、非功能 1，任务 2）

- `MarkdownText` 新增 `animate`：纯文本按“空白 / 单个 CJK 字符 / 其他连续非空白”切分，非空白片段渲染为以行内偏移为 key 的 `span.bs-stream-word`，新挂载时淡入，已存在节点保持不变；行内代码、代码块、表格、分割线、任务框挂载时整体淡入。
- 块渲染抽出为 `MarkdownBlockView`，以块结构签名做 `memo` 比较；`MarkdownText` 本身 `memo`。`streamTail` 在根节点写入 `data-stream-tail` 供光标定位。
- `RichMarkdown` 普通文本与富内容统一走分段渲染（同一包裹结构与 key），围栏中途出现不再重建上方文本；`renderInlineMath` 稳定引用；流式时最后一个 Markdown 段为尾部。
- Shiki：流式中只高亮最后一个换行之前的完整行，剩余行以纯文本 `pre` 接在下方；重新高亮按代码长度节流（间隔 `100ms + 长度/10`，上限 1s，尾随定时器保证最新前缀必被高亮）；高亮结果乱序返回时不回退到更短前缀。KaTeX、Mermaid、Shiki（仅最终代码，流式中间前缀不入缓存）结果进入 200 项 LRU 缓存，重新挂载首帧直接使用；未闭合块级公式以 `pending` 显示源码；流式中 Mermaid 局部解析失败保留上一张有效图。
- 链接图标：流式时线性扫描去掉末尾可能未输入完的 URL，URL 列表按内容稳定引用，避免逐帧重复请求。

## 5 气泡组件与交接（需求 1、2、4，任务 3）

- `useSmoothStreamText(text, live)`：组件内持有 `StreamPacer`，文本或 `live` 变化时更新并用 `requestAnimationFrame` 驱动，仅在显示前缀变化时重渲染；无 rAF 或“减少动态效果”时直接返回全文；首次挂载超过 400 字符直接显示。
- `SmoothStreamContent`：`streaming = live || 未追平`，流式中渲染修补后的显示前缀并设置 `data-streaming`、`aria-busy`，追平最终文本后改为渲染原文（`streaming=false`，淡入节点退为纯文本）。
- `ChatView`：记录本频道显示过的预览回合 `streamedRuns`。时间线、待发送消息与预览合并为同一个子数组；预览行与其持久化消息使用相同的 `Fragment` key `run:{runId}` 与行 key `run-row:{runId}`；同一 run 可能持久化多条消息（问题卡、先行文字等），只由该 run 最新的一条普通机器人回复（排除问题卡、桌面任务、`presentation`）接管，保证 key 唯一，持久化消息经同一 `SmoothStreamContent` 渲染（`live=false`），React 复用同一实例与 DOM。预览在 `live=!awaitingDelivery`；持久化消息出现的同一次渲染中按 `sourceRunId` 过滤掉对应预览。接管的消息不设置入场动画；预览首次挂载使用入场动画。
- 分组对齐：首个预览与最后一条主消息按 `continuesMessageGroup`（与 `messageGroupPosition` 相同规则）判断是否衔接，衔接时预览为 `last`、上一条消息延伸为 `first/middle`；按 `shouldShowIdleGapTimestamp` 为预览补出空闲时间分隔；群聊使用与持久化消息一致的 `kind: "group"` 头像名称。

## 6 滚动跟随 useStickToBottom（需求 3，任务 4）

- 以 `ResizeObserver` 观察滚动容器与内容容器（逐帧显示不触发会话重渲染，必须靠尺寸变化驱动）。
- 贴底时每帧按 `gap × (1 − e^(−dt/70ms))`（至少 1px）推进；距离超过一屏直接跳转；“减少动态效果”时直接定位。
- 脱离与恢复：滚轮上滑立即脱离；滚动事件中位置减小且距底部 >1px 判定为用户上滑（浏览器因内容缩短修正后距底部为 0，不误判）；向下滚动到 80px 内恢复贴底。程序滚动只会增大位置，不触发脱离。
- 发送消息与切换会话时在布局阶段直接跳到底部；其余内容变化调用 `follow()`。

## 7 视觉（需求 2，任务 4）

- `.bs-stream-word`：320ms、`cubic-bezier(0.33, 1, 0.68, 1)` 透明度淡入，前三分之一时间即达约 70%，快模型下半透明尾巴也很短。
- `.bs-stream-fade` 与流式内容的非文本直接子块：320ms 淡入并上移 4px。
- 呼吸光标：`[data-stream-tail]` 末段落、标题、列表末项、引用末段落的 `::after`，空内容时为独立 `.bs-stream-caret`。
- 全局“减少动态效果”规则将动画压缩为 1ms，并由 §5、§6 关闭逐帧显示与缓动滚动。

## 8 验证（任务 5）

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2、§5 | `smooth-streaming.test.tsx` 节奏模拟（单调、单帧增量、滞后、收尾、字素、改写、不可见语法）；真实模型逐帧采样 |
| 需求 2 | §3、§4、§7 | 修补用例表、表格与围栏用例；DOM 节点复用与围栏中途出现不重建的组件测试；真实环境截图 |
| 需求 3 | §6 | 真实环境逐帧记录 `scrollTop` 步长与距底距离 |
| 需求 4 | §5 | ChatView 交接组件测试（同一 DOM 节点、无残留淡入节点）；真实环境交接节点检查 |
| 非功能 1 | §4 | 真实环境帧时间统计 |
| 非功能 2 | §1、§4 | `tsc --noEmit`、全量 Vitest（含无中文硬编码与跨特性引用检查） |

## 9 风险

- 淡入使最新几个字短暂半透明，光标位于其后，模型极快时光标与清晰文字之间会有少量间隔；已用缓出曲线缩短。
- 持久化正文与预览差异较大（如预览被 8000 字截断）时，接管后从公共前缀继续显示，属预期行为。
