# 设计文档 - 资料库笔记 Markdown 编辑与智能协同

状态：Approved

## 1. 概述

### 1.1 目标

- 将桌面端与移动端目标页上的“笔记”入口统一收敛到资料库（Library），避免双入口割裂。
- 在资料库内提供原生 Markdown 笔记编辑/预览体验，直接读取和保存完整笔记内容。
- 打通基于笔记内容的三大智能协同动作：`@机器人` 直达 DM 问答处理、一键生成关联待办（保留原笔记，支持即时/复选框与 AI 提取）、以及笔记与目标的双向关联。

### 1.2 覆盖需求

- `requirements.md` 需求 1（目标页移除笔记入口，统一收敛资料库）
- `requirements.md` 需求 2（资料库笔记 Markdown 编辑与渲染预览）
- `requirements.md` 需求 3（基于笔记 `@机器人` 问答处理并跳转 DM）
- `requirements.md` 需求 4（基于笔记一键生成待办：即时/复选框 + AI 提取）
- `requirements.md` 需求 5（笔记与目标双向关联管理）

### 1.3 技术约束

- 后端：Rust Workspace（`botseat-core` / `botseat-db` / `botseat-server`），Axum HTTP 路由，SQLx + PostgreSQL 17；不新增无必要的数据表，完全复用现有 `outcomes`、`library_entries`、`channels`、`messages` 表结构。
- 前端（Desktop）：React 19 + TypeScript + Vite + Radix UI + **Tiptap v3**（`@tiptap/react`、`@tiptap/markdown`、`@tiptap/starter-kit`、`@tiptap/extension-list`、`@tiptap/extension-table`、`@tiptap/extensions`，MIT 许可），按需 `React.lazy` 独立拆包，保持与既有 `library.css` / `goals.css` 视觉体系一致。
- 移动端（Mobile）：Flutter + `OutcomesStore` + `LiveBackendService` + **Fleather 1.28 + Parchment 1.27**（`ParchmentMarkdownCodec`，MIT 许可）+ 已有 `LibraryTab` / `GoalsTab`。
- 认证授权：沿用现有 `AuthContext` 与 `require_library_entry_owner` / `require_outcome_owner` 校验，不引入多余安全门禁。

## 2. 架构

### 2.1 系统结构

```text
Desktop (LibraryWorkspace + LibraryNoteEditor) / Mobile (LibraryTab + NoteEditorSheet)
        │
        ├── GET    /api/v0/library/entries/{eid}           → 读取水合后的条目详情（笔记含完整 Markdown 正文）
        ├── PATCH  /api/v0/outcomes/{outcomeId}            → 保存笔记标题/Markdown正文/标签/syncToMemory（乐观锁）
        ├── POST   /api/v0/library/entries/{eid}/mention-bot → @机器人，携带笔记内容发往目标 Bot DM 并唤醒回复
        ├── POST   /api/v0/library/entries/{eid}/todos     → 一键生成关联子待办（direct / ai，保留原笔记完整）
        ├── POST   /api/v0/library/entries/{eid}/links     → 关联已有目标（已有接口）
        ├── DELETE /api/v0/library/entries/{eid}/links/{oid} → 解除手动关联（已有接口）
        └── GET    /api/v0/library/entries?outcomeId=...&scope=notes → 目标详情反查关联笔记（已有接口）
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-server/src/library/routes.rs` | 单条资料库详情水合（含 `noteContent`）、`@机器人` DM 投递、一键生成待办（即时与 AI 提取） | HTTP 请求 + `AuthContext` | 水合 JSON / DM 通道信息 / 生成的待办列表 |
| `crates/botseat-server/src/outcome/brief.rs` | 暴露 `OutcomeBriefService::infer_text` 复用既有 `BriefInference` | `owner`, `bot_id`, `instructions`, `source` | 模型结构化 JSON 文本（无模型时返回 `None`） |
| `crates/botseat-db/src/repos/library.rs` & `memory_sync.rs` | 笔记保存时同步更新 `library_entries.title` / `search_snippet` / `custom_tags` 与 `memory_facts` | `Outcome` 事务变更 | 更新后的 `LibraryEntry` |
| `apps/desktop/src/features/outcomes/*` | 移除目标页 `goalNotes` 子 Tab；在 `GoalDetail` 中展示并跳转关联笔记 | `OutcomeRecord` + `WorkspaceApi` | 收敛后的目标工作区 UI |
| `apps/desktop/src/features/workspace/library/*` | 笔记 Markdown 编辑器弹窗/面板、工具栏、分栏预览、`@Bot` 补全栏、一键待办生成与目标关联管理 | `LibraryEntryView` + `BotSummary[]` + `WorkspaceApi` | 完整资料库笔记工作流 |
| `apps/mobile/lib/features/outcomes/*` | 移除 `GoalsSegment.notes`；资料库笔记支持 Markdown 查看/编辑、`@Bot` 跳转 DM、一键生成待办与关联目标 | `OutcomesStore` + `LiveBackendService` | 移动端一致体验 |

### 2.3 关键流程

#### 2.3.1 资料库打开与编辑 Markdown 笔记

1. 用户在资料库点击任意 `kind = "note"` 条目（或新建笔记后自动打开）。
2. 前端打开 `LibraryNoteEditor` 并请求 `GET /api/v0/library/entries/{eid}`，拿到完整 `noteContent`（来自 `outcomes.metadata->>'description'`）、`outcomeRevision`、`syncToMemory`、`linkedOutcomes` 与子待办摘要。
3. 用户默认在所见即所得（WYSIWYG）编辑器（桌面端 Tiptap v3 / 移动端 Fleather）中直接输入或粘贴 Markdown 语法，实时渲染标题、粗体、斜体、无序/有序列表、可勾选 `- [ ]` 复选框任务清单、表格、代码块、引用和链接；需要精确查看或编辑原始语法时可一键切换“Markdown 源码”模式，双向无损回环。
4. 点击保存（或 `Cmd/Ctrl + S`）调用 `PATCH /api/v0/outcomes/{outcomeId}`（带 `expectedRevision`、`title`、`description`、`tags`、`syncToMemory`），后端原子更新 `outcomes`、`library_entries` 和 `memory_facts`，前端刷新条目状态与列表。

#### 2.3.2 笔记内 `@机器人` 问答与处理

1. 用户在笔记编辑器底部的 `@机器人` 输入栏输入 `@`（或点击 `@提及机器人` 快捷按钮），前端展示过滤后的活跃机器人下拉菜单。
2. 用户选定目标机器人并输入指令（例如“帮我总结行动项并补充风险分析”），若编辑器中存在选中文本可一键勾选“仅针对选中片段”。
3. 若当前笔记有未保存修改，前端先静默保存最新草稿（或在提交时附带最新内容提示），再调用 `POST /api/v0/library/entries/{eid}/mention-bot`。
4. 后端校验权限与目标机器人状态，读取笔记标题与正文，拼接结构化上下文消息（带 `metadata.sourceNoteId` / `metadata.sourceLibraryEntryId` / `metadata.noteTitle`），写入目标机器人主 DM 频道并 `wakeup.notify()`。
5. 前端收到 `{ channelId, messageId, targetBotId }` 后关闭笔记编辑器并直接跳转到该机器人 DM 会话。

#### 2.3.3 一键生成待办（即时 / 复选框 / AI 提取）

1. **即时/复选框生成（`mode = "direct"`）**：
   - 前端实时解析 Markdown 正文中的未勾选复选框（`- [ ] ...` / `* [ ] ...`）。
   - 若存在未勾选复选框，一键按钮提示“从 N 个复选框生成待办”；同时提供“将当前笔记生成单条待办”。
   - 提交 `POST /api/v0/library/entries/{eid}/todos`（`mode: "direct"`，`items: [...]`），后端在单事务中创建 `kind = 'todo'`、`status = 'open'`、`parentOutcomeId = note.outcomeId` 的子记录，原笔记保持 `kind = 'note'` 与 `status = 'active'` 不变。
2. **AI 智能提取（`mode = "ai"`）**：
   - 用户点击“AI 提取待办”，前端调用 `POST /api/v0/library/entries/{eid}/todos`（`mode: "ai"`，`dryRun: true` 先预览草案，或 `dryRun: false` 直接落库）。
   - 后端调用 `state.outcome_briefs.infer_text(...)` 按严格 JSON Schema 提取可执行待办（标题 <= 120 字、简述 <= 300 字、紧急度 `low|normal|high`，上限 10 条）。
   - 若无模型配置或推理失败，回退至确定性 Markdown 复选框/行动列表解析（返回 `extractionSource: "heuristic_fallback"`，若无可提取项则以笔记标题给出一项草案或提示），用户确认后调用 `mode: "direct"`（或直接 `dryRun: false`）落库。

#### 2.3.4 笔记与目标双向关联

1. 笔记编辑器侧栏/头部展示已关联的**目标**（`linkedOutcomes` 中 `relation === "manual"` 或目标类 `child`）与已生成的**待办**（`kind === "todo"`）。
2. 点击“关联目标”打开增强版 `LibraryLinkDialog`（默认排除 `note` 类型与笔记自身，聚焦目标），支持搜索、添加与移除关联。
3. 目标详情弹窗（`GoalDetail`）通过 `api.listLibraryEntries({ outcomeId: item.id, scope: "notes", limit: 20 })` 加载并展示关联笔记；点击某条关联笔记可直接切换到资料库并打开对应笔记编辑器。

## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5

- **Backend**:
  - `crates/botseat-server/src/library/mod.rs` & `routes.rs`：新增 `GET /api/library/entries/{eid}`、`POST /api/library/entries/{eid}/mention-bot`、`POST /api/library/entries/{eid}/todos`。
  - `crates/botseat-server/src/outcome/brief.rs`：新增 `OutcomeBriefService::infer_text`。
  - `crates/botseat-db/src/repos/library.rs` & `crates/botseat-db/src/repos/outcome/memory_sync.rs`：笔记更新时同步 `custom_tags` 与清空时的 `search_snippet`。
- **Desktop**:
  - `apps/desktop/src/features/outcomes/goal-model.ts` & `OutcomesView.tsx`：移除 `goalNotes` 子 Tab；支持 `onOpenLibraryNote` 回调从目标详情打开资料库笔记。
  - `apps/desktop/src/features/outcomes/GoalDetail.tsx`：展示关联笔记区并支持点击跳转资料库笔记编辑器。
  - `apps/desktop/src/features/workspace/library/TiptapMarkdownEditor.tsx`（新增）：基于 Tiptap v3 + `@tiptap/markdown` 的所见即所得 Markdown 编辑器（默认按需 `React.lazy` 独立拆包加载，支持 GFM 复选框任务清单、表格、选区回传给 `@机器人`、只读模式与完整工具栏状态）。
  - `apps/desktop/src/features/workspace/library/LibraryNoteEditor.tsx`（新增）：全功能资料库笔记工作台（默认所见即所得 / 可选 Markdown 源码切换、`@机器人` 补全条、一键生成待办与 AI 提取草案确认、标签管理与关联目标卡片区）。
  - `apps/desktop/src/features/workspace/library/markdown-note-utils.ts`（新增）：纯函数工具（源码模式语法插入、`- [ ]` 复选框提取、`@` 提及检测）。
  - `apps/desktop/src/features/workspace/library/LibraryNewNoteDialog.tsx`、`LibraryLinkDialog.tsx`、`LibraryWorkspace.tsx`、`LibraryEntryActions.tsx`：新建笔记同样默认接入所见即所得编辑器、默认目标过滤与新建后无缝衔接。
  - `apps/desktop/src/lib/api-client.ts`、`demo-adapter.ts`、`types.ts`、`i18n/zh-CN.ts`、`i18n/en-US.ts`：补齐 API、类型与中英文文案。
- **Mobile**:
  - `apps/mobile/lib/features/outcomes/goals_tab.dart`：移除 `GoalsSegment.notes` 与 `_notesSection`。
  - `apps/mobile/lib/features/outcomes/note_editor_screen.dart`（新增）、`library_tab.dart`、`outcome_sub_screens.dart`、`live_backend_service.dart`：新增资料库笔记所见即所得 Markdown 编辑器（基于 `FleatherEditor` + `ParchmentMarkdownCodec`，外层包裹透明 `Material` 与匹配 `Theme` 以支持交互式复选框；可选切换 Markdown 源码、`@机器人` 发送并跳 DM、一键生成待办、双向目标关联）。

### 3.2 数据结构

覆盖需求：2、3、4、5

#### 3.2.1 笔记详情扩展字段（`GET /api/v0/library/entries/{eid}` 响应）

在既有 `LibraryEntryView` 字段基础上增加：

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `noteContent` | `string \| null` | 否 | 笔记完整 Markdown 正文（来自 `outcomes.metadata.description`，非笔记为 `null`） | 最长受现有 Outcome 描述约束 |
| `syncToMemory` | `boolean \| null` | 否 | 是否同步摘要至用户记忆（非笔记为 `null`） | 仅 `kind = "note"` 有效 |

#### 3.2.2 `@机器人` 请求与响应

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `targetBotId` | `Uuid` | 是 | 被 `@` 提及的机器人 ID | 必须属于当前用户且非 `archived` |
| `prompt` | `string` | 否 | 用户针对笔记的提问或处理指令 | 可为空（为空时使用默认整理/回复提示），去空白后 <= 4000 字 |
| `selectedText` | `string` | 否 | 用户在笔记中选中的片段 | 可选，<= 8000 字 |

响应：`{ ok: true, channelId: Uuid, messageId: Uuid, targetBotId: Uuid, botName: string }`。

#### 3.2.3 一键生成待办请求与响应

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `mode` | `"direct" \| "ai"` | 是 | 生成模式 | 必填 |
| `items` | `Array<{ title, description?, dueAt?, urgency? }>` | 仅 `direct` | 即时创建的待办列表 | 1..=20 条，`title` 非空且 <= 500 字 |
| `botId` | `Uuid` | 否 | AI 提取时可选参考的机器人 | 选填 |
| `dryRun` | `boolean` | 否 | 仅 `ai` 模式有效，`true` 仅返回提取草案不落库 | 默认 `false` |
| `clientRequestId` | `string` | 否 | 幂等键（用于防重复点击） | 选填 |

响应：
```json
{
  "mode": "direct",
  "extractionSource": "direct",
  "created": [ /* Outcome summary JSON */ ],
  "drafts": [ { "title": "...", "description": "...", "urgency": "normal" } ],
  "entry": { /* refreshed hydrated LibraryEntryView */ }
}
```

### 3.3 接口契约

覆盖需求：2、3、4、5

#### 3.3.1 `GET /api/v0/library/entries/{eid}`

- 类型：HTTP GET
- 输入：路径参数 `eid: Uuid`，鉴权 `AuthContext`
- 输出：`200 OK`，水合后的 `LibraryEntryView` + `noteContent` + `syncToMemory`
- 校验：校验当前用户为条目所有者
- 错误：`404 library_entry_not_found`

#### 3.3.2 `POST /api/v0/library/entries/{eid}/mention-bot`

- 类型：HTTP POST
- 输入：`LibraryMentionBotRequest { targetBotId, prompt?, selectedText? }`
- 输出：`200 OK`，`{ ok, channelId, messageId, targetBotId, botName }`
- 校验：
  - 条目存在且归属当前用户，非回收站、非归档，且 `kind == "note"`
  - 目标机器人归属当前用户且未归档，存在主 DM 频道
- 错误：`400 invalid_request`、`404 library_entry_not_found`、`404 bot_dm_not_found`、`409 target_bot_archived`、`409 library_entry_trashed` / `library_entry_archived`

#### 3.3.3 `POST /api/v0/library/entries/{eid}/todos`

- 类型：HTTP POST
- 输入：`LibraryGenerateTodosRequest { mode, items?, botId?, dryRun?, clientRequestId? }`
- 输出：`201 Created`（创建待办）或 `200 OK`（`dryRun: true` 预览草案）
- 校验：
  - 条目归属当前用户，非回收站、非归档，`kind == "note"` 且对应 `note` Outcome 存在
  - `mode == "direct"` 时 `items` 长度在 1..=20 之间且每项 `title` 非空
  - 事务内批量插入 `outcomes(kind = 'todo', status = 'open', metadata.parentOutcomeId = note_outcome_id)`，**原笔记保持 `kind = 'note'` 不变**
- 错误：`400 invalid_request`、`404 library_entry_not_found`、`409 library_entry_trashed` / `library_entry_archived`

## 4. 数据与状态模型

### 4.1 数据关系

- `outcomes (kind = 'note')` 1:1 映射 `library_entries (kind = 'note', dedupe_key = 'note:<outcome_id>')`。
- 笔记生成的待办为 `outcomes (kind = 'todo', metadata->>'parentOutcomeId' = '<note_outcome_id>')`，后端 `hydrate_entries_to_json` 自动将其聚合至笔记的 `linkedOutcomes`（`relation = "child"`）与 `noteChildSummary`。
- 笔记手动关联的目标记录在 `library_entries.outcome_links`（`relation = "manual"`），由 `idx_library_entries_outcome_links_gin` 索引支撑，支持从目标详情按 `outcomeId` 反查。
- 笔记 `@机器人` 产生的消息写入目标机器人主 DM 频道的 `messages` 表，并在 `metadata` 中保存 `sourceNoteId` 与 `sourceLibraryEntryId` 溯源。

### 4.2 状态流转

- 笔记自身生命周期保持既有状态机：`active`（正常编辑/协同） ↔ `archived` / `trashed`（只读，允许从回收站恢复回 `active`）。
- 一键生成待办不会改变笔记状态；生成出的待办初始状态为 `open`，可独立完成、延期或转为目标。

## 5. 错误处理

### 5.1 错误类型

- `404 library_entry_not_found`：条目不存在或不属于当前用户。
- `409 library_entry_trashed` / `library_entry_archived`：对回收站/归档笔记发起编辑、`@机器人` 或生成待办。
- `409 target_bot_archived`：`@` 提及了已归档的机器人。
- `409 revision_conflict`：编辑保存笔记时 `expectedRevision` 过期，前端提示刷新最新内容。
- `400 invalid_request`：标题为空、待办条目越界（0 或 >20）、非笔记条目调用笔记专属动作。

### 5.2 处理策略

1. 后端使用统一 `ApiError` / `OutcomeErrors` 返回标准 JSON 错误响应。
2. AI 提取待办在未配置模型或模型输出无法解析时，自动回退为本地 Markdown 复选框/行动要点解析，并明确返回 `extractionSource: "heuristic_fallback"` 供前端提示。
3. 前端在请求失败时保留用户未保存的编辑草稿与输入内容，避免数据丢失。

## 6. 正确性属性

### 6.1 属性 1：笔记完整性不变量

*对于任何* 对笔记执行的一键生成待办（`direct` 或 `ai`）或 `@机器人` 操作，原 `outcomes` 记录的 `kind` 必须保持为 `'note'`、`status` 保持为 `'active'`，且 `library_entries` 保持未进入回收站。

**验证需求：** 需求 3、需求 4

### 6.2 属性 2：笔记正文与索引同步一致性

*对于任何* 通过 `PATCH /api/v0/outcomes/{id}` 保存的笔记修改，重新调用 `GET /api/v0/library/entries/{eid}` 返回的 `title`、`noteContent`、`tags`、`outcomeRevision` 必须与最新保存结果完全一致。

**验证需求：** 需求 2

### 6.3 属性 3：双向关联对称可见性

*对于任何* 通过 `POST /api/v0/library/entries/{eid}/links` 关联的目标 `oid`，`GET /api/v0/library/entries/{eid}` 的 `linkedOutcomes` 必包含 `oid`，且 `GET /api/v0/library/entries?outcomeId={oid}&scope=notes` 必返回该笔记条目 `eid`。

**验证需求：** 需求 5

## 7. 测试策略

### 7.1 单元测试

- Rust：Markdown 复选框/行动项回退提取器、AI JSON 响应解析与边界校验单元测试。
- Desktop (Vitest)：`markdown-note-utils.ts`（语法插入、复选框提取、`@` 提及解析）、`LibraryNoteEditor`、`OutcomesView`（确认无 `goalNotes` Tab）、`GoalDetail` 关联笔记渲染测试。
- Mobile (Flutter test)：更新 `step4_outcomes_bots_test.dart` 验证目标页不再有“笔记”分段，并验证资料库笔记打开、编辑与操作。

### 7.2 集成测试（PG17 一次性临时容器）

- 在 `crates/botseat-server/tests/` 新增/扩展 PG17 集成测试，覆盖：
  - `GET /api/v0/library/entries/{eid}` 返回完整 Markdown 正文与 `syncToMemory`。
  - `PATCH /api/v0/outcomes/{id}` 保存后与资料库条目（含标签与摘要）一致性。
  - `POST /api/v0/library/entries/{eid}/mention-bot` 投递 DM 消息与 `metadata` 校验，以及归档机器人拒绝。
  - `POST /api/v0/library/entries/{eid}/todos`（`direct` 批量创建、`ai` mock `BriefInference` 提取、`ai` 无模型降级、`dryRun` 预览、原笔记不被破坏）。
  - 笔记与目标双向关联（`links` 增删 + `outcomeId` 反查）。

### 7.3 端到端业务验证

- 使用临时 PG17 启动真实 `botseat-server` 与前端开发/构建产物，走查完整业务链路：目标页无笔记入口 → 资料库新建/编辑 Markdown 笔记并预览 → `@机器人` 发往 DM 并跳转 → 一键/AI 生成待办并验证原笔记保留 → 关联目标并在目标详情反查打开笔记。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §3.1 | Desktop Vitest + Mobile Flutter test + 真实界面核验 |
| `requirements.md` 需求 2 | `design.md` §2.3.1、§3.2.1、§3.3.1 | PG17 集成测试 + Desktop Vitest + Mobile 测试 |
| `requirements.md` 需求 3 | `design.md` §2.3.2、§3.2.2、§3.3.2 | PG17 集成测试 + Desktop Vitest + 真实 DM 跳转核验 |
| `requirements.md` 需求 4 | `design.md` §2.3.3、§3.2.3、§3.3.3 | PG17 集成测试（direct/AI/fallback）+ Desktop Vitest |
| `requirements.md` 需求 5 | `design.md` §2.3.4、§3.1 | PG17 集成测试 + Desktop Vitest + GoalDetail 联动验证 |

## 8. 风险与待确认项

### 8.1 风险

- 旧测试用例（`goal-connections.test.tsx`、`step4_outcomes_bots_test.dart` 等）中可能断言了目标页存在 `goalNotes` / `notes-list`，需要同步清理并迁移到资料库笔记测试。
- `LibraryWorkspace` 中原先点击笔记调用 `onOpenOutcome(entry.outcomeId)` 跳去目标页，改由资料库内嵌编辑器打开后，需要确保所有外部入口（含 `GoalDetail` 点击关联笔记、`LibraryNoteIndexPopover`）都能顺畅打开编辑器。

### 8.2 已确认项

- 覆盖范围：Desktop + Backend + Mobile 三端同步更新。
- `@机器人` 交互方式：发送笔记内容与指令至目标机器人 DM 会话并直接跳转对话。
- 一键生成待办策略：保留原笔记完整，同时支持即时/复选框创建与 AI 提取。
