# 补充文档目录 - Spec 019.1

## 端到端与回归验证记录（2026-12-26）

### 1. 后端（Rust + PG17 一次性临时容器）
- `cargo fmt --check`：通过
- `cargo clippy -p botseat-db -p botseat-server --all-targets -- -D warnings` 与工作区 `cargo clippy --workspace --all-targets -- -D warnings`：零告警通过
- `cargo test -p botseat-server --lib library::notes`：3/3 单元测试通过（Markdown 复选框/要点提取、代码块跳过、AI JSON 解析去重）
- `bash scripts/test-db.sh -p botseat-server --test library_notes_workflow -p botseat-db --test outcome_library_pg`：全部通过
  - 验证完整 Markdown 正文（>240 字）与 `syncToMemory` 水合
  - 验证 `PATCH /api/v0/outcomes/{id}` 原子同步标题、Markdown 正文、标签与摘要
  - 验证 `POST /api/v0/library/entries/{eid}/mention-bot` 写入目标机器人主 DM `channel_messages` 并附带溯源 `metadata`，拒绝已归档机器人
  - 验证 `POST /api/v0/library/entries/{eid}/todos` 在 `direct`、`ai`（mock `BriefInference`）、无模型降级（`heuristic_fallback`）与 `dryRun` 下均保持原笔记 `kind = 'note'` / `status = 'active'` 及 `noteContent` / `syncToMemory` 不变
  - 验证笔记与目标通过 `/links` 双向关联及 `outcomeId` 反查

### 2. 桌面端（React 19 + TypeScript + Vite + Tiptap v3 WYSIWYG）
- 编辑器方案：`@tiptap/react`、`@tiptap/markdown`、`@tiptap/starter-kit`、`@tiptap/extension-list`、`@tiptap/extension-table`、`@tiptap/extensions`（v3.35.3，MIT），默认所见即所得并支持可选 Markdown 源码切换；通过 `React.lazy` 独立拆包为 `TiptapMarkdownEditor-*.js`（`WorkspaceShell` 维持 832.69 kB，无首屏膨胀）。
- `npm run typecheck` (`tsc --noEmit`)：零错误
- `npm run build` (`tsc --noEmit && vite build`)：生产构建通过
- Vitest 6 个核心测试集（`library-note-editor.test.tsx`、`library-workspace.test.tsx`、`quick-capture.test.tsx`、`goal-dashboard.test.tsx`、`goal-detail.test.tsx`、`goal-connections.test.tsx`）：**6/6 文件，88/88 用例全部通过**
  - 覆盖目标页移除“笔记”子标签、资料库 Tiptap 所见即所得渲染（`<h2>` 与可交互复选框）与源码双向切换、标签保存、`@机器人` 自动补全并跳 DM、复选框与 AI 一键生成待办、目标详情展示关联笔记且支持重复打开不卸载

### 3. 移动端（Flutter + Fleather 1.28 / Parchment 1.27 WYSIWYG）
- 编辑器方案：`fleather ^1.28.0` + `parchment ^1.27.0`（`ParchmentMarkdownCodec(unorderedListToken: '-')`，MIT）+ `material_ui ^1.14.0`（透明 `Material` + 匹配 `Theme` 支撑 `FleatherCheckbox`），默认所见即所得并支持可选 Markdown 源码切换。
- `flutter analyze lib/features/outcomes/ lib/state/models.dart lib/state/app_state.dart lib/live/live_backend_service.dart test/features/step4_outcomes_bots_test.dart`：0 issues
- `flutter test test/features/step4_outcomes_bots_test.dart`：**24/24 用例全部通过**
  - 覆盖目标页仅保留“总览 / 全部记录 / 待我处理”、资料库打开 `NoteEditorScreen` 所见即所得编辑与源码切换、复选框生成待办、只读状态控制与目标详情关联笔记跳转

### 4. 独立 Agent 复核闭环
- **第 1 轮复核**：识别出 8 项 P1 问题（`todos`/`links` 响应补齐 `noteContent` & `syncToMemory`、归档笔记只读打开、编辑器标签管理、目标详情重复跳转笔记、`@机器人` 最长前缀边界匹配、移动端 `enterpriseFailClosed`/只读输入框/脏检查/双向跳转）与 4 项 P2 细节，已全部修复。
- **第 2 轮复核**：确认上述所有修复生效，并捕获 1 项 `WorkspaceShell` 中 `onInitialNoteConsumed` 导致 `<LazyOutcomesView>` 重挂载的回归与 2 项移动端小清理，均已修复并通过回归验证。
- **WYSIWYG 升级专项独立复核**：识别并一次性修复 2 项移动端 P0（在线水合期间销毁已挂载 `FleatherController` 崩溃，改为下一帧回调释放；监听 `document.changes` 替代 `ChangeNotifier` 消除点击误脏与切源码有损重写）、4 项 P1（移动端复选框 `notify: false` 变更检测、桌面端 Tiptap v3 `shouldRerenderOnTransaction: true` 工具栏状态同步、水合与切笔记后独立重置撤销历史、切换编辑模式清空 `@机器人` 选区）、1 项桌面端 `setEditable(!readOnly, false)` + `transaction.docChanged` 防初次打开误脏，以及 4 项 P2（内联链接输入栏替换 `window.prompt` 适配 macOS WKWebView、`material_ui: ^1.0.1` 约束放宽、移动端代码块背景对比度与桌面端空白区点击聚焦），全部补齐回归断言并再次通过三端构建与测试。
