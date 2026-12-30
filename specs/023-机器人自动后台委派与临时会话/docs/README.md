# 补充文档与端到端验收矩阵 - 机器人自动后台委派与临时会话

关联文档：[Spec 概览](../README.md) | [需求文档](../requirements.md) | [技术设计](../design.md) | [任务清单](../tasks.md)

本目录存放与 Spec 023 直接关联的联调约束、参考依据说明与端到端真实业务验收场景矩阵。本文件仅定义待执行的验收输入与预期可核验证据，不作任何预置通过声明。

## 1. 参考依据与拟定默认产品假设

- **外部交互参考**：Meta Muse Side Chats 设计与帮助说明（[How We Designed Muse](https://muse.ai/blog/how-we-designed-muse)、[Meta Superintelligence Side Chats 说明](https://www.meta.com/help/superintelligence/1331373868832401/)）。
- **拟定默认语义（待用户最终确认）**：
  1. 临时会话为同一机器人名下的独立对话，关闭后可重开。显式删除清理本会话，机器人交接按既有规则归档隔离。
  2. 临时会话与主私聊共享同一所有者（`bots.owner_user_id`）及机器人既有长期记忆（`memory_facts`），**不设静默定时过期，也不承诺无痕隐私模式**；点击「关闭」仅收起隐藏当前支线视图。
  3. 主私聊正常对话无需任何手动拆分命令，长耗时工作由机器人自动委派后台并行执行，内部 `subagents` 保持隐藏，绝不一对一暴露为用户聊天会话列表项。

## 2. 联调与数据库测试红线

1. **数据库集成测试**：必须统一通过 `bash scripts/test-db.sh ...` 启动一次性临时 PostgreSQL 17 容器运行并自动销毁，严禁指向根目录 `.env` 的 `DATABASE_URL` 开发库。
2. **实机验收调试服务唯一性**：代码完成后先执行 `bash "$(git rev-parse --git-common-dir)/local-scripts/sync-preview.sh"` 同步至主目录 `local/preview`，直接复用用户手动启动并常驻运行的主目录后端（`8985`）与前端（`5175`）服务；严禁 AI 在主目录或任何 worktree 中擅自执行 `dev-backend.sh`、`dev-frontend.sh`、`pnpm dev`、`pnpm tauri dev` 或 `cargo run`。
3. **独立复核闭环**：全部任务与实机业务验收完成后，必须委派独立 Agent 执行复核闭环（最多 2 轮），不得自行宣布 Spec 结束。

## 3. 端到端真实业务验收场景矩阵

| 场景 | 操作与输入 | 验收证据 |
| --- | --- | --- |
| S1 双任务与前台（需求 1、4） | 在主私聊交办 A“统计 30 个模块行数，生成报告”。立即交办 B“比较三套连接池参数，写成表格”。两项执行时再问 C“我设过哪些偏好？” | 不用切会话。两个任务 ID 不同，运行起止时间有交集。C 在任一长任务结束前开始处理。两份文件可从归档还原，结果各显示一次，内部子代理不入左栏。 |
| S2 忙时输入（需求 1、2、8） | M1 的工具还没结束就发 M2、M3。再在临时 PG17 环境验证在途作业续租超过 60 秒、前台租约持有 90 秒。用快捷交办与普通消息交错，乱序领取并模拟移交后重试。 | 快捷交办只产生一个后台任务，不额外触发前台。健康作业不会中途被再次领取。逐条核对消息 ID、正文、附件、输入序号与 `through_channel_seq`。M2、M3 按序各处理一次。忙时不增加失败次数，不产生死信。已完成工具不重跑，同一上下文与纪元的前缀指纹稳定。 |
| S3 定向补充和停止（需求 3、6、7） | 在支线单独停止前台工作，检查其已委派的后台任务。主输入框保留文字、附件和引用。在任务 A 详情发送“只保留前十项”，重发同一请求。停止与 A 共用父运行的任务 B。 | 支线已委派的后台工作继续运行。A 仅消费一次，结果符合补充要求。B 的后代、唤醒和审批均取消。A 和主草稿不变。远端中断时显示停止待确认，重连后完成清理。 |
| S4 审批（需求 3、5） | 分别在主私聊、临时会话交办需批准的测试操作。批准并重复提交，再分开验证拒绝、过期、对象版本变化。 | 审批卡只在来源频道展示。批准后原任务续跑一次，其他情况原动作执行次数为零。只使用可核对的测试对象。 |
| S5 关闭与重开（需求 5、6、7、8） | 保留主草稿，在右栏创建支线。让主对话与支线同时工作，检查已有记忆，再关闭支线，手机重开并从主对话遗忘指定测试记忆。 | 即使初始快照没有支线，其草稿也不会落入主私聊。频道、前台租约、回放及草稿独立。两条消息记录互不混入，收起后可重开。原草稿不变，遗忘使各相关上下文快照失效。 |
| S6 删除与迟到结果（需求 3、5、7） | 在有运行和待决审批的支线发起删除。模拟远端中断、重复删除、延迟答复和离线设备重新连接。另用临时样例验证归档机器人、交接冻结和永久删除时的关联清理。 | 清理中不能再写入或重开。确认完成后频道、运行、子代理及上下文消失，旧卡失效，各端清除列表与草稿。无外键错误，主私聊、其他任务及共享记忆不变。 |
| S7 布局与兼容（需求 6、7、8） | 展开运行日志、收起右栏、用顶栏进入，再验证新旧客户端和服务端组合。企业模式尝试覆盖模型，测试交接。 | 主聊天、群聊和定时任务行为不变。旧端快照、搜索、事件与预览均无支线。新端兼容旧服务端。员工端没有模型设置，企业拒绝自定义模型，交接后旧请求不可用。 |
| S8 结果到达时的输入目标（需求 1、3、6、7） | 调研 A 运行时起草供应商邮件 B。在输入“改短一点”的过程中让 A 完成，预览 A 后继续编辑 B，再输入“发出去”。 | 只有 A 的状态变化，输入框不跳转。缩短的是 B。对外操作显示 B 的收件人和版本，未经确认不发送。无明确目标则先选择。只有主动“带回对话”才插入 A 的结果，重复点击只插入一次。 |
| S9 资源与故障（需求 2、3、4） | 两个 Worker 同时冷启动，分别写文件，再竞争同一文件和桌面。模拟旧令牌重排、子代理崩溃、孤儿重试耗尽与旧版本回调。 | 首次恢复一次，独立工作可重叠，同一目标互斥。旧令牌不生效，失败只通知一次，旧结果不覆盖新结果。最后导出可还原两份文件。 |
| S10 输入框上方的临时会话入口（需求 6、7） | 桌面、Web 及手机从无会话、无任务开始。收起右栏，直接点「＋」新建。保留主草稿并启动任务，展开列表后收起，再次展开并切换已有会话。模拟异端消息、任务完成与切换机器人。在手机上打开键盘并显示「回到底部」。 | 输入框上方默认只显示折叠入口和「＋」，有任务时同排显示提示。展开不发送或切换，收起不关闭会话，异端事件不抢焦点。选择后自动折叠并恢复目标草稿，切换机器人后仍默认折叠。键盘和弹层不挡输入，回到底部可用。群聊不显示。 |

## 4. 实测记录

**工作树与基线**：`/Volumes/MacData/Users/jackson/Code/botseat-rs-worktrees/feat-parallel-tasks-side-chats`（分支 `feat/parallel-tasks-side-chats`，基线 `cd34f509`，服务协议版本 `0.1.0-beta.9`）。

### 4.1 自动化与临时 PG17 容器回归实测结果（全部通过）

- **Rust 工程门禁**：
  - `cargo fmt --check`：通过（0 差异）
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过（全 12 个 crate 0 warning / 0 error）
  - `cargo deny check`：通过（`advisories ok, bans ok, licenses ok, sources ok`）
  - `node scripts/check-tool-contracts.mjs`：通过（`[check-tool-contracts] assets OK`）
  - `cargo test -p botseat-core --lib`：172/172 通过
  - `cargo test -p botseat-mobile-ffi --lib`：27/27 通过
- **一次性临时 PG17 容器集成测试（`bash scripts/test-db.sh`）**：
  - `botseat-db` 全量套件：44/44 通过（含 `spec023_tasks_and_side_chats_pg` 迁移 0018、幂等交办/补充/建支线、运行中支线 FK 安全删除、记忆遗忘跨作用域失效、孤儿 3 次失败通知、交接冻结/隔离与机器人删除）
  - `botseat-server`：`spec023_parallel_tasks_and_side_chats`（3/3 通过）+ `spec004_2_tools_and_scheduling`（6/6 通过）
  - `botseat-worker`：`botseat-worker --lib`（56/56 通过）+ `spec023_delegation_and_prefix`（3/3 通过）+ `spec004_2_prefix_and_parity`（5/5 通过，1 ignored）
- **桌面/Web 与 Flutter 移动端测试**：
  - Desktop：`pnpm typecheck` 0 错误；`spec023-parallel-tasks-side-chats.test.tsx` + `chat-drafts.test.tsx` + `activity-log.test.tsx` 20/20 通过
  - Mobile：`flutter analyze` 0 issues；`flutter test` +619 全部通过（含 `spec023_parallel_tasks_side_chats_test.dart` 5/5 场景组）

### 4.2 实机预览（`8985`/`5175`）验收状态与阻塞说明

- **执行时间**：`2026-12-30`
- **服务探测结果**：主目录 `/Volumes/MacData/Users/jackson/Code/botseat-rs` 当前处于 `local/preview`，后端 `http://127.0.0.1:8985/health` 返回 `status: "ready"`，前端 `http://127.0.0.1:5175/` 返回 `HTTP 200`。
- **同步阻塞项**：执行 `bash "$(git rev-parse --git-common-dir)/local-scripts/sync-preview.sh"` 返回：
  `[SKIP] Main workspace (/Volumes/MacData/Users/jackson/Code/botseat-rs) has uncommitted changes. Skipping auto-sync to avoid overwriting local work.`
  经只读检查 `git -C /Volumes/MacData/Users/jackson/Code/botseat-rs status --short`，主目录存在未提交修改 `M apps/desktop/src-tauri/Cargo.lock`。
- **合规处理**：严格遵守 `AGENTS.md` 调试服务唯一性与主目录保护规则，未擅自修改主目录文件，也未另起第二套前后端服务。待用户清理/还原主目录 `apps/desktop/src-tauri/Cargo.lock` 后，重新执行 `sync-preview.sh` 即可直接在 `8985`/`5175` 上完成 S1–S10 实机界面与真实模型链路最终回放。

### 4.3 场景覆盖与当前状态汇总

| 场景 | 自动化 / PG17 / UI 验证覆盖 | 实机 `8985`/`5175` 终验状态 |
| --- | --- | --- |
| S1 双任务与前台 | PG17 正交租约（`foreground` + 2×`subagent`）与并行任务 REST/工具测试通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S2 忙时输入与续租 | PG17 10 轮忙时免计次重排（`attempts=0` 零死信）、旧令牌围栏、`through_channel_seq` 锚定与 `spec004_2_prefix_and_parity` 通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S3 定向补充和停止 | PG17 `MessageSubagent`/定向补充幂等、单任务停止保兄弟、前/后台停止隔离与桌面/移动草稿测试通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S4 审批与原地续跑 | PG17 `resolve_run_approval_context`、来源频道路由（支线不回退 DM）与审批续跑/拒绝逻辑验证通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S5 临时会话关闭与重开 | PG17 创建/自动命名/重命名/关闭不取消任务/重开/记忆遗忘全作用域穿透 + 桌面/移动草稿隔离测试通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S6 运行中删除与迟到回调 | PG17 两阶段 FK 安全删除（保留 `memory_facts` 与主 DM）、旧卡失效 + 桌面/移动删草稿与列表测试通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S7 布局、兼容与企业隔离 | PG17 `client-bootstrap`/事件流/搜索/未读旧端过滤、企业模型覆盖 `403`、交接隔离 + 桌面/移动活动栏顺序与折叠测试通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S8 结果到达不抢占焦点 | PG17 `panel` 模式静默状态更新、显式幂等 `share` + 桌面/移动任务提示条与独立草稿测试通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S9 资源互斥与故障恢复 | PG17 `PgAdvisoryResourceGuard` 同资源串行/异资源并发（零 `bot_run_leases` 重复行）、沙箱归档互斥与孤儿 3 次失败唤醒通过 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
| S10 输入框上方临时会话入口 | Desktop `spec023-parallel-tasks-side-chats.test.tsx` 与 Mobile `spec023_parallel_tasks_side_chats_test.dart` 全量验证默认折叠、空态新建、本地展开态、不抢焦点、草稿保留与手机键盘/`aboveComposerTrailing` 兼容 | 待主目录 `sync-preview.sh` 解除阻塞后实机回放 |
