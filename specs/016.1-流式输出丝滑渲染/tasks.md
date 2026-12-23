# 任务清单 - 流式输出丝滑渲染（人话版）

状态：DONE

## 这份文档是干什么的

告诉接手的人：为了让机器人流式回复“丝滑”，先后改了哪些东西、每一步怎么验证、现在验收到哪一步。需求见 [requirements.md](requirements.md)，设计见 [design.md](design.md)。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- `BLOCKED` 必须写清楚卡在哪里
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：纯函数基座

- [x] 1 节奏控制与未完成 Markdown 修补
  - 状态：DONE
  - 这一步到底做什么：写两个不依赖 React 的纯函数模块。一个决定“每一帧该多显示几个字”，另一个把显示到一半的 Markdown 补成即将成为的样子。
  - 做完你能看到什么：给定任意快照序列和时间，`StreamPacer` 输出连续增长、滞后有上限、收尾不冲刺的显示前缀；`healStreamingMarkdown` 把半截粗体、链接、表头等补全，且不改动已完成的行。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2 验收 2
    - `design.md` §2「节奏控制 StreamPacer」、§3「未完成 Markdown 修补」
  - 主要改哪里：
    - `apps/desktop/src/lib/stream-pacer.ts`（新增）
    - `apps/desktop/src/lib/streaming-markdown.ts`（新增）
  - 这一步先不做什么：不接入任何组件，不改服务端合并间隔与预览协议。
  - 怎么算完成：
    1. 到达间隔 EMA 驱动指令速度，速度经 90ms 时间常数平滑；滞后不超过 700ms，最低 24 字/秒
    2. 回复结束后以不低于当前速度的恒定节奏在约 500ms 内收尾
    3. 显示位置按 `Intl.Segmenter` 字素边界对齐；列表标记、链接地址、表格分隔行、围栏行、富代码块正文跳过不计时
    4. 快照改写时回退到公共前缀
  - 怎么验证：
    - `npx vitest run src/test/smooth-streaming.test.tsx`（节奏、收尾、字素、回退、隐藏语法、修补用例表、表格与围栏/公式用例）
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.2、1.4、1.5；需求 2 / 验收 2.2；非功能需求 2.1
  - 对应设计：`design.md` §2、§3

## 阶段 2：渲染与交互

- [x] 2 稳定渲染树
  - 状态：DONE
  - 这一步到底做什么：让流式过程中已显示的内容保持同一批 DOM 节点，只有新字淡入，开始代码块时不重建上方内容。
  - 做完你能看到什么：新词/汉字以偏移量为 key 的 `span.bs-stream-word` 淡入；已完成块按内容签名记忆化；代码块按完成的行逐行高亮；KaTeX、Mermaid、Shiki 结果走 LRU 缓存，重新挂载首帧即最终样式；链接图标列表保持引用稳定。
  - 先依赖什么：1
  - 开始前先看：
    - `requirements.md` 需求 2、非功能需求 1
    - `design.md` §4「稳定渲染树」
  - 主要改哪里：
    - `apps/desktop/src/components/ui/MarkdownText.tsx`
    - `apps/desktop/src/features/preview/RichMarkdown.tsx`
  - 这一步先不做什么：不改历史消息的最终渲染结果（`animate` 关闭时不输出任何淡入节点）。
  - 怎么算完成：
    1. 追加文字时旧词节点仍是同一个 DOM 对象
    2. 围栏开始时上方段落不重新挂载
    3. 非流式渲染不含 `.bs-stream-word`
  - 怎么验证：
    - `src/test/smooth-streaming.test.tsx`「DOM 稳定性」组用例
    - `src/test/rich-streaming.test.tsx` 回归通过
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.3；需求 4 / 验收 4.3；非功能需求 1.1、1.2
  - 对应设计：`design.md` §4

- [x] 3 气泡组件与原位交接
  - 状态：DONE
  - 这一步到底做什么：把节奏控制接进聊天气泡，并让持久化消息到达时直接接管预览气泡。
  - 做完你能看到什么：`SmoothStreamContent` 逐帧显示修补后的前缀；预览与持久化消息共用 Fragment key `run:{runId}` 与行 key `run-row:{runId}`，交接时是同一个 DOM 节点，不重播入场动画，未显示完的文字继续收尾；预览气泡的分组形态和空闲时间分隔与最终消息一致。
  - 先依赖什么：1、2
  - 开始前先看：
    - `requirements.md` 需求 1 验收 1.3、需求 4
    - `design.md` §5「气泡组件与交接」
  - 主要改哪里：
    - `apps/desktop/src/features/chat/SmoothStreamContent.tsx`（新增）
    - `apps/desktop/src/features/chat/ChatView.tsx`
    - `apps/desktop/src/features/chat/transcript.ts`
  - 这一步先不做什么：不改 `useReplyPreview` 状态机与服务端 `reply-preview` 接口。
  - 怎么算完成：
    1. 首次挂载已超过 400 字或开启“减少动态效果”时直接显示全文
    2. 交接后同一节点 `data-streaming` 移除且无残留淡入节点
    3. 同一次渲染中预览与持久化消息只显示一个气泡
  - 怎么验证：
    - `src/test/smooth-streaming.test.tsx`「ChatView 交接」集成用例
    - 真实环境验收（见任务 5）
  - 对应需求：`requirements.md` 需求 1 / 验收 1.3；需求 4 / 验收 4.1、4.2、4.4
  - 对应设计：`design.md` §5

- [x] 4 滚动跟随与视觉
  - 状态：DONE
  - 这一步到底做什么：贴底时用缓动跟随内容增长，用户上滑立即停止跟随；补齐淡入、呼吸光标等视觉样式。
  - 做完你能看到什么：`useStickToBottom` 以 ResizeObserver + rAF 缓动（时间常数 70ms）跟随，超过一屏直接跳转；滚轮或上滑脱离，回到底部 80px 内恢复；内容缩短导致的浏览器修正不算上滑。新字 320ms 渐显，块级内容轻微上浮淡入，最后一个字后有呼吸光标。
  - 先依赖什么：3
  - 开始前先看：
    - `requirements.md` 需求 2 验收 2.4、需求 3
    - `design.md` §6「滚动跟随」、§7「视觉」
  - 主要改哪里：
    - `apps/desktop/src/features/chat/useStickToBottom.ts`（新增）
    - `apps/desktop/src/features/chat/ChatView.tsx`
    - `apps/desktop/src/styles/chat-transcript.css`
  - 这一步先不做什么：不改消息列表虚拟化与历史分页逻辑。
  - 怎么算完成：
    1. 发送消息与切换会话直接定位到底部
    2. 上滑后不被拉回，滚回底部恢复跟随
    3. `prefers-reduced-motion` 下关闭全部流式动画
  - 怎么验证：
    - 真实环境逐帧采集滚动位置（见任务 5）
  - 对应需求：`requirements.md` 需求 2 / 验收 2.4；需求 3；非功能需求 2.2
  - 对应设计：`design.md` §6、§7

## 阶段 3：验收

- [x] 5 自动化与真实环境验收
  - 状态：DONE
  - 这一步到底做什么：跑通单测、类型检查，并在本机真实服务与真实模型下逐帧采集流式过程。
  - 做完你能看到什么：下方「验收结果」中的数据。
  - 先依赖什么：1–4
  - 开始前先看：
    - `requirements.md` 成功定义
    - `design.md` §8「验证」
  - 主要改哪里：
    - `apps/desktop/src/test/smooth-streaming.test.tsx`（新增，31 个用例）
  - 这一步先不做什么：不修复与本 Spec 无关的既有失败用例。
  - 怎么算完成：
    1. 新增用例全部通过，`tsc --noEmit` 通过
    2. 真实回复中单帧增量远小于网络批次（中位数约为模型吞吐 ÷ 60），帧时间约 16.7ms，交接为同一 DOM 节点
  - 怎么验证：
    - `cd apps/desktop && npx tsc --noEmit && npx vitest run`
    - Vite 开发服务（:5175，代理本机 `botseat-daemon --role all` :8985）+ Playwright 逐帧采集
  - 对应需求：`requirements.md` 全部需求与成功定义
  - 对应设计：`design.md` §8

- [x] 6 独立 Agent 复核
  - 状态：DONE
  - 这一步到底做什么：按项目规则委派独立 Agent 复核实现与 Spec 一致性，最多 2 轮复核与整改。
  - 做完你能看到什么：复核结论与整改记录写入下方「复核记录」。
  - 先依赖什么：5
  - 开始前先看：
    - `AGENTS.md`「独立 Agent 复核闭环」
  - 主要改哪里：按复核意见整改的相关文件
  - 这一步先不做什么：不扩展新需求。
  - 怎么算完成：
    1. 复核提出的阻断/重要问题已整改并复验
    2. 复核结论为可验收
  - 怎么验证：
    - 复核报告 + 整改后重跑任务 5 的自动化验证
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 验收结果

### 自动化

- `src/test/smooth-streaming.test.tsx`：31/31 通过（含第 1 轮复核整改补充的回归用例）。
- `npx tsc --noEmit`：通过。
- 桌面端全量 `vitest`：与本 Spec 相关的用例全部通过。其余失败均为工作区内其他未提交改动或既有问题，与本 Spec 无关：
  - `features-2-3`、`phase-3`：`features/plugins/AuthBlock.tsx` 硬编码中文。
  - `auth-and-events` 两项：画廊入口与空间切换中的“设置”按钮断言。
  - `features-2-2`：插件中心“已安装”按钮断言（`PluginsView.tsx` 未提交改动）。

### 真实环境第 1 轮（本机服务 + 真实模型，示例：含标题与表格的手冲咖啡说明）

| 指标 | 结果 |
| --- | --- |
| 网络快照 | 13 次，间隔 119–372ms，每批 7–95 字 |
| 流式帧数 | 144 帧，其中 119 帧有增长 |
| 单帧增量 | 中位数 5 字，P95 9 字，最大 22 字 |
| 帧时间 | 中位数 16.7ms，仅 2 帧超过 50ms（最大 66.6ms） |
| 滚动跟随 | 单帧最大位移 15px；距底部中位数 15px，P95 52px，最大 72px |
| 交接 | 同一 DOM 节点变为持久化消息，`data-streaming` 移除，残留淡入节点 0 个 |

截图确认：表格在流式中途即以表格形态出现，交接前后版面一致。

另一轮代码类回复在修复收尾冲刺前末帧最大 60 字/帧，改为恒定速度收尾后消除。

### 真实环境第 2 轮（复核整改后，示例：约 30 行 Python 快速排序代码）

| 指标 | 结果 |
| --- | --- |
| 网络快照 | 10 次，间隔 162–291ms，单批最多约 306 字；模型吞吐约 530 字/秒 |
| 流式帧数 | 104 帧，其中 83 帧有增长 |
| 单帧增量 | 中位数 10 字，P95 18 字，最大 33 字（与吞吐 ÷ 60 ≈ 9 字一致，远小于网络批次） |
| 帧时间 | 中位数与 P95 均为 16.7ms，最大 16.8ms，无超过 50ms 的帧 |
| 代码高亮 | 流式期间已高亮行数逐步增长（3 → 32 行），正在输入的行保持纯文本；结束后 32 行全部高亮、纯文本尾部 0 个 |
| 滚动跟随 | 距底部中位数 40px，P95 78px，最大 127px（代码行增长更快） |
| 交接 | 同一 DOM 节点变为持久化消息，`data-streaming` 移除，残留淡入节点 0 个 |

### 观察到的无关问题

- 本机服务 `/api/v0/events` 与 `/api/v0/channels/{id}/activity` 返回 500，界面出现“正在自动重连”提示，与本 Spec 无关。

## 复核记录

- 第 1 轮：无阻断问题；1 条重要、3 条一般、若干建议。已全部整改并补回归用例：
  - 重要：同一 run 持久化多条消息（如先发一段文字或问题卡，再发最终回复）时，会出现重复的 `run:{runId}` key。整改：只让该 run 最新的一条普通机器人回复接管预览行，问题卡、桌面任务和 `presentation` 消息不参与接管（`ChatView.tsx` `streamedRunByMessageId`）。新增「siblings」交接用例；已确认旧逻辑下该用例会报重复 key 并失败。
  - 一般：链接图标去尾部 token 的正则 `/\S*$/` 对无空格长行为二次复杂度。整改：改为线性扫描 `withoutTrailingToken`。
  - 一般：上一行含 `|` 时，列表项 `-` 被误当作表格分隔行跳过。整改：不含 `|` 的候选行必须含 `---`。新增用例。
  - 一般：修补时把已闭合的 `[1]` 剥成 `1`、把 `5*3` 当作斜体。整改：只处理仍未闭合的 `[`；`*` 前一个字符为字母或数字时不视为斜体开始。新增用例。同时让节奏控制在显示位置正好停在 `]` 与 `(` 之间时也跳过链接地址，避免链接方括号闪现。
  - 建议（已采纳）：流式代码块按代码长度节流重新高亮（`100ms + 长度/10`，上限 1s，尾随定时器保证最新前缀必被高亮），流式中间前缀不写入 LRU 缓存。
  - 建议（未采纳）：`skipHiddenSyntax` 每帧从头扫描与签名 `JSON.stringify`，在几千字范围内耗时可忽略，真实环境第 2 轮无掉帧，暂不改。
- 第 2 轮：第 1 轮 4 条整改均确认正确，未引入新缺陷，无阻断或重要问题；唯一意见为本文件用例数过时（24 → 31），已更正。结论：可以验收。
- 复核中确认的既有行为（非本 Spec 引入，不影响验收）：同一 run 的问题卡或先行文字先落库时，`useReplyPreview` 按 `sourceRunId` 判定回合已完成并隐藏预览，最终回复落库前不再显示流式内容。
