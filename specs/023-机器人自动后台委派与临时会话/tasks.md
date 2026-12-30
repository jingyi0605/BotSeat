# 任务清单 - 机器人自动后台委派与临时会话

状态：DONE

关联文档：[Spec 概览](./README.md) | [需求文档](./requirements.md) | [技术设计](./design.md) | [补充文档与验收矩阵](./docs/README.md)

## 这份文档是干什么的

这份任务清单用来让实现与复核的人一眼看清：

- 先搭哪层数据与调度底座、再接哪层接口和界面、最后怎么跑数据库回归和实机业务验收
- 每一步具体改哪些文件、明确不碰什么边界
- 做完后用什么命令和真实业务证据判定达标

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

## 写法要求

每个任务都直接回答以下问题：

1. 这一步到底做什么
2. 做完后你能看到什么
3. 先依赖什么
4. 开始前先看哪些文档
5. 主要改哪些文件
6. 这一步明确不做什么
7. 怎么算完成、怎么验证

---

## 阶段 1：数据基座、并发调度与子代理/沙箱内核

- [x] 1.1 PG17 数据库迁移与并行任务、临时会话仓储基座
  - 状态：DONE
  - 这一步到底做什么：新增原生迁移、频道枚举、任务与补充消息仓储，支持交办与事件原子去重、执行版本、支线删除及交接隔离。验证既有遗忘事务覆盖新上下文。
  - 做完你能看到什么：临时容器跑通最新迁移后，能原子创建和查询用户级持久化任务、步间纠偏消息与临时会话，且删除带运行记录的临时会话不会报任何外键错误、长期记忆 `memory_facts` 完整保留。
  - 先依赖什么：无
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 3、需求 5、需求 8
    - [design.md](./design.md) §2.3.4「临时会话创建、关闭、删除与交接」
    - [design.md](./design.md) §3.2「数据结构」
  - 主要改哪里：
    - `crates/botseat-db/migrations/0018_parallel_tasks_and_side_chats.sql`
    - `crates/botseat-core/src/enums.rs` 与 `crates/botseat-core/src/group/routing.rs`
    - `crates/botseat-db/src/repos/spec005_chat.rs`（扩展原子发送和去重）
    - `crates/botseat-db/src/repos/spec023_tasks_side_chats.rs`（新增）与 `crates/botseat-db/src/repos/mod.rs`
    - `crates/botseat-db/src/repos/spec005_memory.rs`
    - `crates/botseat-db/src/repos/spec011_handover.rs`、`crates/botseat-db/src/repos/spec005_bots.rs`
  - 这一步先不做什么：不写 HTTP 路由，不改前端界面，严禁手动直连或修改 `.env` 开发数据库。
  - 怎么算完成：
    1. 新增 `0018_parallel_tasks_and_side_chats.sql`，在空库及旧数据样例上验证约束、索引、默认值和兼容读取。
    2. 重试交办、补充、创建支线不重复写入。删除与交接操作对主私聊和无关任务没有影响。遗忘后新上下文的冻结快照失效。
  - 怎么验证：
    - `cargo check -p botseat-core -p botseat-db`
    - `bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 3、需求 5、需求 8
  - 对应设计：`design.md` §2.3.4、§3.2、§4.1、§4.2

- [x] 1.2 消息序列硬锚定、会话租约隔离、忙时免计次重排与轮中优雅让出
  - 状态：DONE
  - 这一步到底做什么：按频道和消息 ID 加载历史并更新回放水位，按输入序号调度。修复批量预取阻塞和繁忙重排计次。为在途作业增加独立心跳，所有回调按来源频道取租约。在安全步骤边界保存剩余计划并持久化移交。
  - 做完你能看到什么：主私聊在上一轮前台尚未结束时连续收到第二条消息，既不会把第二条消息吞进第一轮重复执行，也不会在 75 秒后把唤醒打进 `dead_letter`，第一轮会自动把剩余重活转交后台并让出前台给第二条消息。
  - 先依赖什么：1.1
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 1、需求 2、需求 8
    - [design.md](./design.md) §2.3.1「主私聊自动委派与忙时轮中优雅让出流程」
    - [design.md](./design.md) §3.2.2「租约键、上下文作用域与客户端草稿键矩阵」
  - 主要改哪里：
    - `crates/botseat-db/src/queue.rs` 与 `crates/botseat-db/src/repos/runtime.rs`
    - `crates/botseat-worker/src/spec005/relay.rs` 与 `crates/botseat-worker/src/spec005/compaction.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs`
    - `crates/botseat-worker/src/runtime.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
  - 这一步先不做什么：严禁改写 Layer 0/1 静态前缀，严禁在循环中途插入 `role = "system"` 消息，不改动群聊协调模式逻辑。
  - 怎么算完成：
    1. 主私聊租约键维持 `"foreground"`，临时会话使用 `"side-chat:{channel_id}"`，两者可完全并发执行。
    2. `load_recent_channel_history` 与 `through_channel_seq` 均以 `user_message_id` 对应 `sequence` 为硬上界。
    3. 旧令牌无法重排。忙时归还领取次数，按序处理后续输入。即使模型未调用工具，已判定可委派的剩余计划也能持久移交且无重复副作用。
  - 怎么验证：
    - `cargo test -p botseat-worker --lib`
    - `cargo clippy -p botseat-worker --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 8
  - 对应设计：`design.md` §2.1、§2.3.1、§3.2.2、§5.3、§6.1、§6.2

- [x] 1.3 内置子代理工具全链路对齐、审批原地续跑、孤儿唤醒与结果截断
  - 状态：DONE
  - 这一步到底做什么：对齐四个工具的契约和定向控制，持久化子代理上下文、缓存键与进度，补齐续跑版本去重，按来源频道和执行版本处理审批、停止、续跑、孤儿恢复及结果提示。同步静态提示，消除默认批量停止。
  - 做完你能看到什么：模型与服务端对四个子代理工具的参数和行为 100% 契合单一真源契约，运行中的任务能随时收定向纠偏、遇审批能暂停并在批准后接着原上下文续跑、停止立即生效、孤儿满 3 次失败必有回音。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 3、需求 8
    - [design.md](./design.md) §2.3.2「定向追加指令、审批暂停续跑、迟到结果与异常恢复流程」
    - [design.md](./design.md) §3.3.1「内置子代理工具路由对齐」
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - 主要改哪里：
    - `crates/botseat-core/assets/platform_prompt.json` 与 `crates/botseat-core/assets/tool_contracts.json`（按规范校验）
    - `crates/botseat-server/src/spec005/internal_tools.rs` 与 `crates/botseat-server/src/stop/run_cancel.rs`
    - `crates/botseat-worker/src/spec005/daemon_executor.rs` 和 `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
    - `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs` 与 `crates/botseat-server/src/activity/mod.rs`
    - `crates/botseat-server/src/stop/mod.rs`
    - `crates/botseat-worker/src/agent_loop/loop_runner.rs`
    - `crates/botseat-worker/src/spec005/relay.rs`
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-db/src/repos/spec005_groups.rs`
  - 这一步先不做什么：不新增顶层 Tier 1 工具，不在代码中手写第二份工具 JSON Schema，不把 `subagents` 暴露为聊天频道。
  - 怎么算完成：
    1. `Task`、`CheckSubagent`、`MessageSubagent`、`StopSubagent` 四项工具路由全部支持契约声明字段、双命名兼容、所有权与企业空间模型策略校验。
    2. 批准只续跑对应版本一次，拒绝、过期及旧回调不产生副作用。孤儿重试耗尽同样发出失败事件。停止一个任务不得停止共用父运行的其他任务。
    3. 补充指令按序消费，完成摘要截断不损坏多字节字符。结果只更新任务提示，旧客户端保留原交付路径。
  - 怎么验证：
    - `node scripts/check-tool-contracts.mjs`
    - `cargo check -p botseat-server -p botseat-worker`
  - 对应需求：`requirements.md` 需求 1、需求 3、需求 5、需求 8
  - 对应设计：`design.md` §2.3.2、§3.3.1、§4.2.1、§5.1、§6.3

- [x] 1.4 并发沙箱目录隔离、归档与共享资源互斥
  - 状态：DONE
  - 这一步到底做什么：建立按任务区分的默认目录及跨 Worker 的工作区初始化和空闲导出机制，让共享文件写入及同一图形资源的使用串行。
  - 做完你能看到什么：同一个机器人并发跑两个写文件脚本任务时各自落在独立任务子目录、工作区 `workspace.tar.gz` 不会被并发打包写坏，同时不会出现两个图形任务抢同一个桌面鼠标和浏览器标签页。
  - 先依赖什么：1.2、1.3
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 4
    - [design.md](./design.md) §2.3.3「并发沙箱隔离、归档互斥与 GUI 资源调度」
    - [design.md](./design.md) §5.1「错误类型」
  - 主要改哪里：
    - `crates/botseat-worker/src/sandbox/docker.rs`
    - `crates/botseat-worker/src/sandbox/home_store.rs`
    - `crates/botseat-worker/src/spec005/relay.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不为每个子代理拆分多个重型 Docker 容器（避免磁盘与内存翻倍暴涨）。
  - 怎么算完成：
    1. 后台任务未显式传路径时默认在 `/workspace/tasks/<task_id>` 执行，`/workspace` 仍可正常跨任务读取。
    2. 存在兄弟活跃租约时 `import_workspace` 不覆盖实时容器目录，`export_workspace` 按 `bot_id` 严格串行。
    3. 多个 Worker 争用同一桌面或文件时不同时操作，不同资源可并发。取消或中断后锁能释放，归档能还原两项结果。
  - 怎么验证：
    - `cargo test -p botseat-worker --lib sandbox`，涉及数据库的并发测试在 3.1 使用临时容器。
    - `cargo clippy -p botseat-worker -p botseat-server --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 4
  - 对应设计：`design.md` §2.3.3、§5.1、§5.3

### 阶段检查

- [x] 1.5 检查执行与恢复链路
  - 状态：DONE
  - 这一步到底做什么：验证两个任务和前台请求可并行，作业续租、恢复与停止目标一致。
  - 做完你能看到什么：执行记录能区分排队、运行、移交、续跑和终态。
  - 先依赖什么：1.1、1.2、1.3、1.4
  - 开始前先看：[设计](./design.md) §2.3 与 [验收矩阵](./docs/README.md) S1、S2、S3、S9。
  - 主要改哪里：复用 1.1 至 1.4 的测试及修复范围，记录发现。
  - 这一步先不做什么：不扩展工具权限或新增客户端功能。
  - 怎么算完成：前台不等待后台结束，失去令牌的执行者不再写入，停止及恢复不影响其他任务。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --lib`，核对时序和重试断言。
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4
  - 对应设计：`design.md` §2.3.1、§2.3.2、§2.3.3、§7.2

---

## 阶段 2：服务端 REST/事件契约与桌面/Web/移动端界面闭环

- [x] 2.1 并行任务与临时会话 REST API、Bootstrap 过滤及实时事件广播
  - 状态：DONE
  - 这一步到底做什么：实现机器人级任务和临时会话接口，包括查看、带回原对话、停止及删除。将消息、预览、审批、推送、事件和历史按频道分发，兼容旧客户端。
  - 做完你能看到什么：通过 REST API 可以完整管理机器人的并行任务与临时会话，临时会话可直接收发流式消息和审批卡片，同时 `GET /api/v0/client-bootstrap` 的 `channels` 列表保持干净、不污染主导航栏和旧版客户端。
  - 先依赖什么：1.5
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 3、需求 5、需求 7、需求 8
    - [design.md](./design.md) §3.3.2「并行任务 REST 接口」
    - [design.md](./design.md) §3.3.3「临时会话 REST 接口与 Bootstrap 隔离」
    - [design.md](./design.md) §3.3.4「实时事件契约与多端 UI 状态设计」
    - `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
  - 主要改哪里：
    - `crates/botseat-server/src/bootstrap.rs`
    - `crates/botseat-server/src/spec005/channels.rs` 和 `crates/botseat-core/src/chat/presentation.rs`
    - `crates/botseat-server/src/router.rs` 与 `crates/botseat-server/src/spec005/mod.rs`
    - `crates/botseat-server/src/spec023/mod.rs`（新增任务与临时会话路由处理器）及 `crates/botseat-server/src/lib.rs`
    - `crates/botseat-core/src/event_topics.rs` 和 `crates/botseat-server/src/events/stream.rs`（SSE 与轮询过滤）
  - 这一步先不做什么：不修改私有 Hub 仓库协议，不在 `bootstrap.channels` 中混入 `bot_side_chat` 或 `subagents`。
  - 怎么算完成：
    1. `/tasks` 与 `/side-chats` 全部端点完成单所有者、`ownership_epoch` 与企业空间模型策略校验。
    2. 临时会话复用 `/api/v0/channels/:channel_id/messages` 时准确使用 `"side-chat:{channel_id}"` 租约并在首条消息后支持自动生成标题。
    3. 初始快照、通用列表和事件流不向旧端暴露新类型，未读、检索、预览、推送和跨设备重连不串台。
  - 怎么验证：
    - `cargo check -p botseat-server`
    - `cargo clippy -p botseat-server --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 3、需求 5、需求 7、需求 8
  - 对应设计：`design.md` §3.3.2、§3.3.3、§3.3.4、§5.2、§6.5、§6.6

- [x] 2.2 桌面端与 Web 端草稿键隔离、API 客户端与工作区状态接入
  - 状态：DONE
  - 这一步到底做什么：调整 `apps/desktop/src/lib/chat-drafts.ts` 的 `resolveChatDraftKey`，保持主私聊使用 `bot:<botId>`、让 `bot_side_chat` 使用 `channel:<channelId>`，并支持任务定向输入草稿键 `task:<taskId>`；在 `api-client.ts`、`types.ts`、`workspace.ts` 接入并行任务与临时会话的数据拉取、SSE 事件增量刷新与旧服务端 `404` 兼容标记。
  - 做完你能看到什么：前端状态层能实时维护每个机器人的并行任务列表、当前激活的临时会话与未读数，切换主私聊、临时会话与任务定向输入框时三份草稿各自独立保存互不覆盖。
  - 先依赖什么：2.1
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 6、需求 7
    - [design.md](./design.md) §3.2.2「租约键、上下文作用域与客户端草稿键矩阵」
    - [design.md](./design.md) §3.3.4「实时事件契约与多端 UI 状态设计」
  - 主要改哪里：
    - `apps/desktop/src/app/WorkspaceShell.tsx`（先查支线状态再解析频道类型）
    - `apps/desktop/src/lib/chat-drafts.ts`
    - `apps/desktop/src/test/chat-drafts.test.tsx`
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/stores/workspace.ts`
  - 这一步先不做什么：不破坏既有 `bot:<botId>` 本地已存主私聊草稿，不把临时会话塞进左侧主机器人列表。
  - 怎么算完成：
    1. 主私聊文本/引用/待上传附件草稿在切换到临时会话或编辑任务定向输入后 100% 原样保留。
    2. 任务和支线事件按版本刷新，不改变当前目标。只有集合接口不支持才隐藏对应入口。
  - 怎么验证：
    - `cd apps/desktop && npx tsc --noEmit`
    - `cd apps/desktop && pnpm test src/test/chat-drafts.test.tsx`
  - 对应需求：`requirements.md` 需求 6、需求 7
  - 对应设计：`design.md` §3.2.2、§3.3.2、§3.3.3、§3.3.4

- [x] 2.3 桌面与 Web 的输入框上方入口、活动面板和顶栏切换
  - 状态：DONE
  - 这一步到底做什么：实现右栏两个分区、独立输入、任务详情、结果预览与带回、支线关闭与删除。在输入框上方与任务提示同排加入默认折叠的「临时会话」和独立「＋」。复用右栏列表数据与操作，补齐顶栏切换和中英文文案。
  - 做完你能看到什么：桌面端与 Web 端右侧「活动」栏红框位置清晰呈现「并行任务 `+`」和「临时会话 `+`」，不切走主私聊就能给后台任务发补充指令，切进临时会话也能一键关回主对话，收起右侧栏同样能从聊天顶栏操作。
  - 先依赖什么：2.2
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 6
    - [design.md](./design.md) §3.1「核心组件」
    - [design.md](./design.md) §3.3.4「实时事件契约与多端 UI 状态设计」
    - `apps/desktop/src/app/showcase/ComponentsTab.tsx` 与 `TokensTab.tsx`（仅作设计令牌参考，严禁暴露画廊入口）
  - 主要改哪里：
    - `apps/desktop/src/features/workspace/InspectorActivity.tsx`
    - `apps/desktop/src/features/workspace/` 下新增 `ParallelTaskSection.tsx` 和 `SideChatSection.tsx`
    - `apps/desktop/src/features/chat/ChatView.tsx` 和 `apps/desktop/src/app/WorkspaceShell.tsx`
    - `apps/desktop/src/features/chat/ConversationStop.tsx`（按频道停止前台）
    - `apps/desktop/src/i18n/`
  - 这一步先不做什么：不改动群聊（`target.kind === "group"`）的活动页结构，不在任何界面提供组件画廊入口，严禁擅自运行 `pnpm dev` / `dev-frontend.sh`。
  - 怎么算完成：
    1. 1:1 机器人「活动」页严格呈现 `定时任务` -> `并行任务 (+)` -> `临时会话 (+)` -> `运行日志` 顺序，`logOpen` 展开时上方三块同步折叠。
    2. 任务详情支持查看脱敏步骤摘要、待审批一键跳转、同时定向发送指令及单任务停止；临时会话支持新建、重命名、关闭隐藏、重开与显式删除。
    3. 宽屏支线与主聊天同时可见，窄屏可一键返回。右栏关闭时能从顶栏进入。结果到达或预览不能抢占草稿焦点。
    4. 输入框上方「临时会话」默认折叠，无任务或无会话也能直接新建。展开列表不提交表单，收起不关闭会话，切换成功后折叠并恢复目标草稿。
  - 怎么验证：
    - `cd apps/desktop && pnpm typecheck && pnpm test`，覆盖 S3、S5、S7、S8、S10 的交互。
  - 对应需求：`requirements.md` 需求 3、需求 5、需求 6
  - 对应设计：`design.md` §3.1、§3.1.1、§3.2.2、§3.3.4

- [x] 2.4 Flutter 移动端输入框上方入口、机器人详情页和聊天顶栏
  - 状态：DONE
  - 这一步到底做什么：在输入框上方与任务提示同排加入默认折叠的「临时会话」入口，保留右侧「回到底部」。在移动端 `bot_details_screen.dart` 的 `定时任务` 与 `运行日志` 卡片之间新增带 `+` 按钮的「并行任务」与「临时会话」卡片（`_runLogOpen` 展开时同步收起），在机器人聊天页顶栏补充主对话/临时会话切换胶囊与并行任务入口，并提供任务定向输入与停止操作的 Bottom Sheet，同时处理旧服务端 `404` 降级与跨设备事件刷新。
  - 做完你能看到什么：手机端打开机器人详情页或聊天顶栏即可新建/重开桌面端创建的临时会话、查看并行任务并发送定向追加指令或停止任务，主对话草稿同样不会丢失。
  - 先依赖什么：2.1
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 7
    - [design.md](./design.md) §3.1「核心组件」
    - [design.md](./design.md) §3.3.3「临时会话 REST 接口与 Bootstrap 隔离」
    - [design.md](./design.md) §3.3.4「实时事件契约与多端 UI 状态设计」
  - 主要改哪里：
    - `apps/mobile/lib/features/bot_details/bot_details_screen.dart`
    - `apps/mobile/lib/features/chat/chat_screen.dart`、`apps/mobile/lib/features/chat/chat_composer.dart` 和 `apps/mobile/lib/features/chat/chat_state.dart`
    - `apps/mobile/lib/live/live_backend_service.dart` 及对应状态控制器
  - 这一步先不做什么：不在 `apps/mobile/android` 下生成任何规范外的构建目录或额外 APK 副本。
  - 怎么算完成：
    1. `bot_details_screen.dart` 在 `定时任务` 下方、`运行日志` 上方渲染「并行任务」与「临时会话」及 `+` 按钮，展开运行日志时同步折叠。
    2. 聊天顶栏切换、输入区任务提示、定向补充与停止、结果查看和带回均保持草稿。跨端列表与未读同步，兼容旧服务端。
    3. 按 S10 验证窄屏与键盘开启时可展开、收起、直接新建和切换。跨端事件不自动展开列表。
  - 怎么验证：
    - `cd apps/mobile && flutter analyze`
    - `cd apps/mobile && flutter test`
  - 对应需求：`requirements.md` 需求 3、需求 5、需求 7
  - 对应设计：`design.md` §3.1、§3.1.1、§3.3.3、§3.3.4

### 阶段检查

- [x] 2.5 检查客户端入口、草稿与跨端事件
  - 状态：DONE
  - 这一步到底做什么：在客户端测试中覆盖没有支线初始快照、收到乱序完成事件、切换视图及旧服务端降级。
  - 做完你能看到什么：主对话、支线和任务的输入相互独立，查看结果不会改变默认输入目标。
  - 先依赖什么：2.3、2.4
  - 开始前先看：[设计](./design.md) §3.1 与 [验收矩阵](./docs/README.md) S5、S7、S8、S10。
  - 主要改哪里：复用 2.2 至 2.4 的客户端状态测试。
  - 这一步先不做什么：不启动调试服务，实机验证归入 3.2。
  - 怎么算完成：各端输入框上方入口默认折叠，列表操作与会话关闭相互独立。主草稿恢复一致，收起右栏仍可切换，旧端不出现支线条目。
  - 怎么验证：分别在 `apps/desktop` 运行 `pnpm test`、在 `apps/mobile` 运行 `flutter test`。
  - 对应需求：`requirements.md` 需求 5、需求 6、需求 7
  - 对应设计：`design.md` §3.1、§3.1.1、§3.2.2、§3.3.4、§7.1

---

## 阶段 3：PG17 自动化回归、实机业务验收与独立复核闭环

- [x] 3.1 一次性临时容器 PG17 并发委派、前缀稳定性、外键删除与工具 Parity 集成测试
  - 状态：DONE
  - 这一步到底做什么：按设计 §7.2 编写并运行数据库回归，覆盖并发、投递、重试、审批、资源互斥、移交、删除、前缀稳定与新旧版本兼容。
  - 做完你能看到什么：所有核心并发竞态、前缀缓存红线、外键删除顺序和企业隔离边界都有真实 PG17 自动化断言兜底，且全部零警告通过。
  - 先依赖什么：1.4、2.1
  - 开始前先看：
    - [requirements.md](./requirements.md) 需求 1、需求 2、需求 3、需求 4、需求 5、需求 8
    - [design.md](./design.md) §6「正确性属性」
    - [design.md](./design.md) §7.2「集成测试（一次性临时 PostgreSQL 17 容器）」
  - 主要改哪里：
    - `crates/botseat-server/tests/spec023_parallel_tasks_and_side_chats.rs`（新增）
    - `crates/botseat-worker/tests/spec023_delegation_and_prefix.rs`（新增）
    - `crates/botseat-server/tests/spec004_2_tools_and_scheduling.rs`（确认 Parity 自动覆盖通过）
    - `crates/botseat-worker/tests/spec004_2_prefix_and_parity.rs`（确认前缀稳定性回归通过）
  - 这一步先不做什么：严禁将任何测试连接串指向根目录 `.env` 的 `DATABASE_URL` 或任何保留数据的实例。
  - 怎么算完成：
    1. 新增 `spec023` 服务端与 Worker 两个 PG17 集成测试集全部绿灯通过。
    2. `spec004_2_tools_and_scheduling` 与 `spec004_2_prefix_and_parity` 既有回归测试 100% 绿灯通过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec023_parallel_tasks_and_side_chats --test spec004_2_tools_and_scheduling`
    - `bash scripts/test-db.sh -p botseat-worker --test spec023_delegation_and_prefix --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4、需求 5、需求 7、需求 8
  - 对应设计：`design.md` §6.1、§6.2、§6.3、§6.4、§6.5、§6.6、§7.2、§7.4

### 最终检查

- [x] 3.2 工程门禁检查、`sync-preview.sh` 实机业务验收与独立 Agent 复核闭环
  - 状态：DONE（工程门禁、全量 PG17 集成测试、桌面/移动端自动化测试、2 轮独立 Agent 复核整改，以及基于 `local/preview` 的实机联调与交互打磨均已完成验收）
  - 这一步到底做什么：跑通 Rust 格式/Clippy/`cargo-deny` 与前端/移动端静态检查，执行 `sync-preview.sh` 将当前 worktree 改动无提交合流至主目录 `local/preview`，复用主目录常驻的 `8985` / `5175` 调试服务按 [docs/README.md](./docs/README.md) 场景矩阵逐条完成端到端真实业务链路验收，最后委派独立 Agent 执行 Spec 复核与整改闭环（最多 2 轮）并回写任务状态。
  - 做完你能看到什么：不仅编译和单测通过，真实桌面/Web 与移动端环境下的主私聊双长任务并发、定向补充、临时会话草稿隔离与删除、顶栏折叠兜底全部拿到可核验证据，并通过独立 Agent 复核。
  - 先依赖什么：2.5、3.1
  - 开始前先看：
    - [requirements.md](./requirements.md) 全部需求（需求 1 至需求 8）
    - [design.md](./design.md) §7.3「端到端测试」与 §7.4「验证映射」
    - [docs/README.md](./docs/README.md) 端到端业务验收场景矩阵
    - `AGENTS.md`（调试服务唯一性与独立 Agent 复核闭环规则）
  - 主要改哪里：
    - `specs/023-机器人自动后台委派与临时会话/tasks.md`（按实际进度同步状态）
    - `specs/023-机器人自动后台委派与临时会话/docs/README.md`（逐项填写实测结果和证据引用）
    - 独立 Agent 复核指出的待整改代码或文档细节
  - 这一步先不做什么：严禁在主目录或任何 worktree 中擅自启动/重启 `dev-backend.sh`、`dev-frontend.sh`、`pnpm dev`、`pnpm tauri dev` 或 `cargo run`（若常驻 `8985`/`5175` 未运行或 `sync-preview.sh` 报冲突，只向用户汇报处理）；严禁跳过独立 Agent 复核自行宣布 Spec 结束。
  - 怎么算完成：
    1. `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、`npx tsc --noEmit`、`flutter analyze` 全部零错误通过。
    2. `sync-preview.sh` 合流成功，[docs/README.md](./docs/README.md) 中的全部端到端实机业务场景均验证通过并留有真实证据。
    3. 独立 Agent 复核闭环完成，无遗留阻断项。
  - 怎么验证：
    - `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check`
    - `bash "$(git rev-parse --git-common-dir)/local-scripts/sync-preview.sh"` 后在常驻 `8985`/`5175` 逐项回放 [docs/README.md](./docs/README.md) 验收矩阵
    - 独立复核 Agent 审查报告确认通过
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4、需求 5、需求 6、需求 7、需求 8
  - 对应设计：`design.md` §1、§2、§3、§4、§5、§6、§7、§8
