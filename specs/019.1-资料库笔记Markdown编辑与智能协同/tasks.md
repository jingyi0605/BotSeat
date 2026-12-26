# 任务清单 - 资料库笔记 Markdown 编辑与智能协同

状态：Completed

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每完成一个任务立即回写状态。

---

## 阶段 1：后端 API 与数据同步能力

- [x] 1.1 补齐笔记详情读取与更新同步一致性（`GET /api/library/entries/{eid}`）
  - 状态：DONE
  - 这一步到底做什么：新增单条资料库条目详情接口，对笔记类型水合返回完整 `noteContent` 和 `syncToMemory`；并修正笔记更新时 `custom_tags` 与清空摘要的同步问题。
  - 做完你能看到什么：前端打开资料库笔记时能一次性拿到完整 Markdown 正文、标签、记忆同步开关和全部关联目标/待办。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 2、需求 5
    - `design.md` §3.2.1、§3.3.1、§6.2
  - 主要改哪里：
    - `crates/botseat-server/src/library/mod.rs`
    - `crates/botseat-server/src/library/routes.rs`
    - `crates/botseat-db/src/repos/library.rs`
    - `crates/botseat-db/src/repos/outcome/memory_sync.rs`
  - 这一步先不做什么：暂不实现 `@机器人` 和生成待办接口。
  - 怎么算完成：
    1. `GET /api/v0/library/entries/{eid}` 对笔记返回完整 `noteContent`、`syncToMemory` 与 `linkedOutcomes`。
    2. `PATCH /api/v0/outcomes/{id}` 更新标题、正文（含清空）、标签后，资料库条目立即同步一致。
  - 怎么验证：
    - `cargo check --workspace` 与阶段 1.4 的 PG17 集成测试。
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.3
  - 对应设计：`design.md` §3.2.1、§3.3.1、§6.2

- [x] 1.2 实现笔记 `@机器人` 问答处理接口（`POST /api/library/entries/{eid}/mention-bot`）
  - 状态：DONE
  - 这一步到底做什么：新增笔记 `@机器人` 接口，校验条目与目标机器人状态，读取笔记完整 Markdown 正文（及可选选中片段）与用户指令，写入目标机器人主 DM 频道并唤醒 Agent。
  - 做完你能看到什么：调用接口后目标机器人 DM 会话立即出现带笔记上下文的消息并开始处理，返回 `channelId` 供前端直接跳转。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.2、§3.2.2、§3.3.2
  - 主要改哪里：
    - `crates/botseat-server/src/library/mod.rs`
    - `crates/botseat-server/src/library/routes.rs`
  - 这一步先不做什么：不做笔记内独立聊天窗口，统一落入机器人 DM 会话。
  - 怎么算完成：
    1. 正常笔记可成功向活跃机器人发送包含笔记标题、正文（或选区）和指令的 DM 消息，并返回 `channelId`/`messageId`。
    2. 对回收站/归档笔记、非笔记条目、归档机器人返回明确错误码。
  - 怎么验证：
    - 阶段 1.4 的 PG17 集成测试。
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2、3.4
  - 对应设计：`design.md` §2.3.2、§3.2.2、§3.3.2

- [x] 1.3 实现笔记一键生成待办接口（`POST /api/library/entries/{eid}/todos`：即时/复选框 + AI 提取）
  - 状态：DONE
  - 这一步到底做什么：复用 `OutcomeBriefService::infer_text` 新增笔记一键生成待办接口，支持 `mode = "direct"` 批量创建关联子待办，以及 `mode = "ai"`（支持 `dryRun` 草案预览与无模型优雅降级）智能提取并生成子待办，严格保留原笔记不变。
  - 做完你能看到什么：无论即时勾选复选框还是 AI 提取，都能从笔记一键生成 `parentOutcomeId = note.id` 的待办，原笔记保持 `kind = 'note'` 完好。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.3、§3.2.3、§3.3.3、§6.1
  - 主要改哪里：
    - `crates/botseat-server/src/outcome/brief.rs`
    - `crates/botseat-server/src/library/mod.rs`
    - `crates/botseat-server/src/library/routes.rs`
  - 这一步先不做什么：不改动 `POST /api/v0/outcomes/{id}/convert` 原有转换接口，保持向后兼容。
  - 怎么算完成：
    1. `direct` 模式单事务创建 1..=20 条 `kind = 'todo'` 子记录，返回 `created` 与更新后的 `entry`。
    2. `ai` 模式可调用 `BriefInference` 解析 JSON 待办草案；无模型或解析失败时回退至 Markdown 复选框/要点提取。
    3. 所有场景下原笔记 `kind`、`status`、正文均保持不变。
  - 怎么验证：
    - Rust 单元测试 + 阶段 1.4 的 PG17 集成测试。
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1、4.2、4.3
  - 对应设计：`design.md` §2.3.3、§3.2.3、§3.3.3、§6.1

- [x] 1.4 编写并运行后端 PG17 集成测试与静态检查
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-server/tests/` 补充 Spec 019.1 完整 PG17 集成测试，并执行 `cargo fmt --check`、`cargo clippy` 和临时 PG17 测试集。
  - 做完你能看到什么：后端所有新增与既有接口在真实 PG17 容器中全部绿灯通过。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：
    - `design.md` §6、§7.1、§7.2
  - 主要改哪里：
    - `crates/botseat-server/tests/library_notes_workflow.rs`（新增）
  - 这一步先不做什么：暂不改前端与移动端代码。
  - 怎么算完成：
    1. PG17 集成测试覆盖笔记详情、编辑同步、`@机器人` DM 投递、一键待办（direct/AI/fallback/dryRun）、双向目标关联。
    2. `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与 PG17 测试全部通过。
  - 怎么验证：
    - `bash scripts/test-db.sh cargo test -p botseat-server --test library_notes_workflow`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4、需求 5
  - 对应设计：`design.md` §6、§7.2

---

## 阶段 2：桌面端入口收敛与资料库 Markdown 笔记工作区

- [x] 2.1 移除桌面端目标页“笔记”子入口，并打通目标详情关联笔记反查
  - 状态：DONE
  - 这一步到底做什么：从目标页 `goalSubTabs` 移除 `goalNotes`，清理 `OutcomesView` 中独立笔记 Tab；在 `GoalDetail` 中增加关联笔记展示并支持点击跳转资料库打开对应笔记。
  - 做完你能看到什么：桌面端目标页顶部只剩“总览 / 全部记录 / 待我处理”，而在目标详情里可以直接看到并点开关联的资料库笔记。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 1、需求 5
    - `design.md` §2.3.4、§3.1
  - 主要改哪里：
    - `apps/desktop/src/features/outcomes/goal-model.ts`
    - `apps/desktop/src/features/outcomes/OutcomesView.tsx`
    - `apps/desktop/src/features/outcomes/GoalDetail.tsx`
    - `apps/desktop/src/app/WorkspaceShell.tsx`
  - 这一步先不做什么：不删除 `AllRecords` 中对历史记录种类的展示能力，不破坏现有目标流程。
  - 怎么算完成：
    1. 目标页顶部不再渲染“笔记”子标签。
    2. 目标详情展示关联的资料库笔记并可一键打开。
  - 怎么验证：
    - Vitest 测试 + 桌面端构建验证。
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.3，需求 5 / 验收 5.3
  - 对应设计：`design.md` §2.3.4、§3.1

- [x] 2.2 实现桌面端 API 客户端、所见即所得 Markdown 笔记编辑器（Tiptap v3）与协同功能（`@机器人` / 一键待办 / 关联目标）
  - 状态：DONE
  - 这一步到底做什么：在 `api-client.ts`/`demo-adapter.ts`/`types.ts`/`i18n` 接入新接口与文案；基于 Tiptap v3 (`@tiptap/react` + `@tiptap/markdown` + `TaskList`/`TaskItem` + `TableKit`) 实现按需懒加载的 `TiptapMarkdownEditor.tsx`，结合 `LibraryNoteEditor.tsx`、`markdown-note-utils.ts`，升级 `LibraryNewNoteDialog.tsx`、`LibraryLinkDialog.tsx` 和 `LibraryWorkspace.tsx`，实现默认所见即所得 Markdown 编辑（可选源码切换）、`@机器人` 自动补全并跳转 DM、一键生成待办（即时/复选框 + AI 提取预览确认）、标签管理以及笔记内目标关联管理。
  - 做完你能看到什么：在资料库点击或新建笔记时，打开功能完整的 Markdown 笔记工作台，一站式完成写作、预览、`@机器人`、生成待办与关联目标。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4、需求 5
    - `design.md` §2.3、§3.1、§3.2、§3.3
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/demo-adapter.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
    - `apps/desktop/src/features/workspace/library/markdown-note-utils.ts`（新增）
    - `apps/desktop/src/features/workspace/library/LibraryNoteEditor.tsx`（新增）
    - `apps/desktop/src/features/workspace/library/LibraryNewNoteDialog.tsx`
    - `apps/desktop/src/features/workspace/library/LibraryLinkDialog.tsx`
    - `apps/desktop/src/features/workspace/library/LibraryWorkspace.tsx`
    - `apps/desktop/src/features/workspace/library/library.css`
    - `apps/desktop/src/features/workspace/LibraryView.tsx`
  - 这一步先不做什么：暂不改动 Flutter 移动端。
  - 怎么算完成：
    1. 新建/打开笔记均支持 Markdown 工具栏、编辑/分栏/预览（`RichMarkdown`）和保存（含 `Cmd/Ctrl+S` 与未保存提示）。
    2. 笔记内输入 `@` 可选择活跃机器人发送笔记内容与提问并跳转该机器人 DM。
    3. 支持从复选框或整篇笔记即时一键生成待办，也支持 AI 提取待办草案确认后批量生成，且原笔记完好。
    4. 笔记内可直接查看、跳转、添加和移除关联目标；`LibraryLinkDialog` 聚焦目标并过滤自身与其他笔记。
  - 怎么验证：
    - 阶段 2.3 的 Vitest 测试 + `npm run typecheck` + `npm run build`。
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4、需求 5
  - 对应设计：`design.md` §2.3、§3.1

- [x] 2.3 补充并更新桌面端自动化测试（Vitest）与构建校验
  - 状态：DONE
  - 这一步到底做什么：新增 `library-note-editor.test.tsx`，更新受影响的 `library-workspace.test.tsx` / `goal-*.test.tsx`，跑通全量类型检查、Vitest 单测与生产构建。
  - 做完你能看到什么：桌面端全部测试通过，构建无任何 TS 或打包报错。
  - 先依赖什么：2.1、2.2
  - 开始前先看：
    - `design.md` §7.1、§7.4
  - 主要改哪里：
    - `apps/desktop/src/test/library-note-editor.test.tsx`（新增）
    - `apps/desktop/src/test/library-workspace.test.tsx`
    - 其他引用 `goalNotes` 的测试文件（如有）
  - 这一步先不做什么：不跳过任何失败用例。
  - 怎么算完成：
    1. `npm run typecheck`、`npm run test`、`npm run build` 全部通过。
  - 怎么验证：
    - 在 `apps/desktop` 执行 `npm run typecheck && npm run test && npm run build`。
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4、需求 5
  - 对应设计：`design.md` §7.1、§7.4

---

## 阶段 3：移动端入口收敛与资料库笔记能力对齐

- [x] 3.1 移除移动端目标页“笔记”分段，并完善移动端资料库所见即所得 Markdown 笔记编辑器（Fleather）与协同能力
  - 状态：DONE
  - 这一步到底做什么：在 `apps/mobile/lib/features/outcomes/goals_tab.dart` 移除 `GoalsSegment.notes`；在 `live_backend_service.dart` / `app_state.dart` / `library_tab.dart` / `note_editor_screen.dart` 接入笔记详情加载、基于 `Fleather 1.28 + Parchment 1.27` 的默认所见即所得 Markdown 编辑与交互式复选框（可选源码切换）、`@机器人` 发往 DM 并跳转、一键生成待办与双向目标关联。
  - 做完你能看到什么：移动端目标页不再重复展示“笔记”入口；在移动端资料库可新建/打开 Markdown 笔记、编辑保存、`@机器人`、生成待办和关联目标。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3、需求 4、需求 5
    - `design.md` §3.1
  - 主要改哪里：
    - `apps/mobile/lib/features/outcomes/goals_tab.dart`
    - `apps/mobile/lib/features/outcomes/library_tab.dart`
    - `apps/mobile/lib/features/outcomes/outcomes_store.dart`
    - `apps/mobile/lib/live/live_backend_service.dart`
    - `apps/mobile/test/features/step4_outcomes_bots_test.dart`
  - 这一步先不做什么：不修改 Android 打包脚本与原生壳配置。
  - 怎么算完成：
    1. 移动端目标页仅有“总览 / 全部记录 / 待我处理”三个分段。
    2. 移动端资料库可打开笔记进行 Markdown 编辑/预览、`@机器人` 跳转 DM、一键生成待办、关联目标。
    3. `flutter analyze` 与 `flutter test` 通过。
  - 怎么验证：
    - 在 `apps/mobile` 执行 `flutter analyze` 与 `flutter test`。
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2、1.4，需求 2、3、4、5
  - 对应设计：`design.md` §3.1、§7.1

---

## 阶段 4：端到端业务验收与独立 Agent 复核闭环

- [x] 4.1 端到端真实业务链路验证
  - 状态：DONE
  - 这一步到底做什么：以临时 PG17 容器和真实编译运行的 `botseat-server` 走通完整业务链路（目标页检查、资料库新建/编辑 Markdown 笔记、`@机器人` 发往 DM、一键/AI 生成待办、目标双向关联），记录验收结果。
  - 做完你能看到什么：端到端真实 HTTP/DB/前端业务链路全部验证通过。
  - 先依赖什么：1.4、2.3、3.1
  - 开始前先看：
    - `requirements.md` 全部需求
    - `design.md` §7.3
  - 主要改哪里：
    - `specs/019.1-资料库笔记Markdown编辑与智能协同/docs/README.md`（记录验证证据）
  - 这一步先不做什么：不触碰本地开发库（`.env` 中的 `DATABASE_URL`）。
  - 怎么算完成：
    1. 所有 5 项需求的真实业务链路均有实际执行输出佐证。
  - 怎么验证：
    - 临时 PG17 + 真实 server HTTP 端到端验证 + 全量测试套件通过。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.3

- [x] 4.2 独立 Agent 复核闭环与收尾
  - 状态：DONE
  - 这一步到底做什么：委派独立审查 Subagent 对照 `specs/019.1` 的 `requirements.md` / `design.md` / `tasks.md` 与实际代码变更进行完整复核（最多 2 轮复核与整改），修复所有确认问题后回写最终状态。
  - 做完你能看到什么：经独立 Agent 复核通过的完整交付，无遗留缺陷。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
  - 主要改哪里：根据复核意见整改的相关代码与 Spec 文档
  - 这一步先不做什么：不再引入 Spec 外新需求。
  - 怎么算完成：
    1. 独立复核 Agent 无阻断性/功能性遗漏意见。
    2. 全部相关测试与静态检查再次通过，`tasks.md` 全部任务状态回写 `DONE`。
  - 怎么验证：
    - 独立 Subagent 复核报告 + 最终验证命令输出。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
