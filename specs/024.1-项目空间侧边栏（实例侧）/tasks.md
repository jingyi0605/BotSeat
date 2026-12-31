# 任务清单 - 项目空间侧边栏（实例侧）（人话版）

状态：Draft

## 状态说明

- `TODO` / `IN_PROGRESS` / `BLOCKED`（写原因）/ `IN_REVIEW` / `DONE` / `CANCELLED`（写原因）
- 只有 `状态：DONE` 的任务才能勾选成 `[x]`，每做完一个任务立刻更新这里。

---

## 阶段 1：契约

- [x] 1.1 协议类型与工具契约
  - 状态：DONE
  - 这一步到底做什么：在 `feat/project-space-protocol` 分支的 `botseat-hub-protocol` 新增知识库/定时任务 DTO、路径常量、两个 `project.*` 事件；在 `botseat-core` 新增 `ProjectSpaceListKnowledge`、`ProjectSpaceReadKnowledge` Tier 3 契约与桌面端内置工具目录中英文条目。
  - 做完你能看到什么：协议往返测试、工具契约注册测试与 `spec005-4-tool-catalog` 通过。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 5；`design.md` §3.3；Hub Spec 015 `design.md` §3.3；`docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - 主要改哪里：`crates/botseat-hub-protocol/src/{project,paths,collab}.rs`、`crates/botseat-core/assets/tool_contracts.json`、`crates/botseat-core/src/tool_contracts.rs`、`apps/desktop/src/i18n/builtin-tools.ts`
  - 这一步先不做什么：不实现路由。
  - 验证方式：`cargo test -p botseat-hub-protocol -p botseat-core`；`pnpm --dir apps/desktop exec vitest run src/test/spec005-4-tool-catalog.test.ts`

## 阶段 2：实例侧

- [x] 2.1 本地代理：成员、知识库
  - 状态：DONE
  - 这一步到底做什么：实现 `design.md` §3.3 的成员与知识库代理（流式上传/下载），入站 `project.knowledge_changed` 转本地 SSE。
  - 先依赖什么：1.1
  - 开始前先看：需求 2、4；`design.md` §2.3.3
  - 主要改哪里：`crates/botseat-server/src/enterprise/{project_routes,collab_routes,mod}.rs`
  - 验证方式：PG17 集成测试（mock Hub）。

- [x] 2.2 项目定时任务
  - 状态：DONE
  - 这一步到底做什么：新增 `enterprise::project_schedules`，实现创建/编辑/启停/试运行/删除与 Hub 登记、执行前授权检查、执行后上报；确认并补齐桥接对主机器人非 `@` 触发消息的出站转发；入站 `project.schedule_changed` 转本地 SSE。
  - 先依赖什么：1.1
  - 开始前先看：需求 3；`design.md` §2.3.2、§6.1、§6.2
  - 主要改哪里：`crates/botseat-server/src/enterprise/project_schedules.rs`（新）、routine 调度相关模块、`project_routes.rs`
  - 验证方式：PG17 集成测试（登记失败回滚、未授权跳过、运行上报）。

- [x] 2.3 机器人知识库工具路由
  - 状态：DONE
  - 这一步到底做什么：服务端与 Worker 桥接实现两个工具，`saveToWorkspace` 写机器人工作区；通过 Parity 与跨轮前缀稳定性回归。
  - 先依赖什么：1.1、2.1
  - 开始前先看：需求 5；工具开发规范
  - 主要改哪里：`crates/botseat-server/src/spec005/internal_tools.rs`、`crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
  - 验证方式：对应 Parity / PG17 回归测试。

> 第 2 轮独立复核整改（任务 2.2，详见 `design.md` §2.3.2）：席位恢复后自动重新登记；主机器人更换后 Routine 改绑；上报 404 重新登记并重试一次；多 cron 表达式连接展示；交付物存入透传 200/201。回归用例 `task_2_2_schedules_recover_after_restore_and_follow_primary_bot_change`，`spec024_1_*` 与 `spec004_2_*` PG17 测试 18 项通过、1 项忽略（需外部 Magpie 服务）。

## 阶段 3：桌面端

- [x] 3.1 胶囊打开侧边栏与成员区
  - 状态：DONE
  - 这一步到底做什么：`ProjectChatView` 胶囊改为打开侧边栏并去掉右侧操作胶囊；`WorkspaceShell` 在选中项目时把检查器内容换成 `ProjectInspector`；实现标题栏与成员区。
  - 先依赖什么：2.1
  - 开始前先看：需求 1、2；`design.md` §2.3.1；`features/workspace/BotInspector.tsx`、`GroupMembersSection.tsx`
  - 主要改哪里：`apps/desktop/src/features/enterprise/ProjectInspector*.tsx`（新）、`ProjectChatView.tsx`、`app/WorkspaceShell.tsx`、`i18n/enterprise.ts`
  - 验证方式：Vitest。

- [x] 3.2 定时任务页签与编辑器
  - 状态：DONE
  - 先依赖什么：2.2、3.1
  - 开始前先看：需求 3；`features/workspace/InspectorActivity.tsx`、`InspectorRoutineEditor.tsx`
  - 验证方式：Vitest（本人可编辑、他人只读、未同步提示）。

- [x] 3.3 知识库页签与交付卡片存入
  - 状态：DONE
  - 先依赖什么：2.1、3.1
  - 开始前先看：需求 4；`features/workspace/LibraryView.tsx`
  - 验证方式：Vitest（上传、删除权限、未配置存储、存入知识库）。

## 阶段 4：验收

- [ ] 4.1 全量检查与预览同步
  - 状态：IN_PROGRESS（第 1 轮独立复核阻塞项/重要项/细节项已修复，待合入集成与预览同步）
  - 这一步到底做什么：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、相关测试、桌面端 typecheck 与 Vitest；合入 `feat/project-space-integration` 后执行 `sync-preview.sh`；询问用户是否热更新远端数字员工。
  - 先依赖什么：2.x、3.x

- [ ] 4.2 真实环境端到端验收与独立复核
  - 状态：IN_REVIEW（第 1 轮独立复核完成并已闭环整改，待第 2 轮复核与真实环境端到端验收）
  - 这一步到底做什么：按 Hub Spec 015 §7.3 验收，委派独立 Agent 复核（最多 2 轮）。
  - 先依赖什么：4.1、Hub Spec 015 阶段 1 ～ 3
