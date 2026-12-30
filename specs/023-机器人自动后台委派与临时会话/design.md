# 设计文档 - 机器人自动后台委派与临时会话

状态：Draft

关联文档：[Spec 概览](./README.md) | [需求文档](./requirements.md) | [任务清单](./tasks.md) | [补充文档与验收矩阵](./docs/README.md)

## 1. 概述

### 1.1 目标

- 保留主私聊的 `foreground` 租约，按用户交办事项自动委派。验收时两个后台执行区间必须重叠，同时能处理一个前台问题。
- **用户任务与内部子代理解耦**：建立面向用户的持久化任务实体 `bot_tasks`（稳定 `task_id`、来源会话、来源消息、归属纪元、定向消息输入与单任务停止），将 `subagents` 严格保留为底层内部执行单元，杜绝把全部内部子代理一对一暴露为用户侧聊天会话。
- **低侵入的临时会话（Side Chats）机制**：参考 Meta Muse Side Chats（[How We Designed Muse](https://muse.ai/blog/how-we-designed-muse)、[Meta Superintelligence Side Chats 说明](https://www.meta.com/help/superintelligence/1331373868832401/)），基于 `channels(kind = 'bot_side_chat')` 复用既有消息流、附件、交互卡片与审批唤醒管线，同时从 `bootstrap.channels` 排除以保护主私聊 `dmChannelId` 一对一语义与旧客户端兼容性。
- **临时会话入口**。各端在输入框上方提供默认折叠的「临时会话」，与任务提示共用一行。详见 §3.1.1。
- **多端统一交互与草稿零丢失**：在桌面端/Web 端右栏「活动」页（`定时任务` 下方、`运行日志` 上方）提供均带 `+` 按钮的「并行任务」与「临时会话」双分区，支持打开任务定向详情并同时发送定向输入而不丢失主私聊草稿，同时补齐右栏隐藏时的聊天顶栏兜底与 Flutter 移动端对齐入口。
- **前缀缓存与企业治理**：严格遵守 Spec 004.2 四层前缀缓存规范（`ToolContractRegistry::global()` 单一真源、同 Epoch 零顶层 `tools` 改写、零 `role = "system"` 中途注入）以及企业空间单所有者、统一模型与离职交接隔离规则。

### 1.2 覆盖需求

- [requirements.md](./requirements.md) 需求 1：主私聊自动后台委派与前台即时响应
- [requirements.md](./requirements.md) 需求 2：单会话消息序列锚定、忙时优雅让出与零重复执行
- [requirements.md](./requirements.md) 需求 3：持久化用户任务模型、定向操控、审批续跑与异常恢复
- [requirements.md](./requirements.md) 需求 4：并发沙箱工作目录、归档同步与图形资源互斥治理
- [requirements.md](./requirements.md) 需求 5：临时会话（Side Chats）生命周期、记忆共享与显式安全删除
- [requirements.md](./requirements.md) 需求 6：桌面端与 Web 端「活动」面板（并行任务 + 临时会话）、草稿隔离与折叠兜底
- [requirements.md](./requirements.md) 需求 7：移动端入口对齐与多端实时同步兼容
- [requirements.md](./requirements.md) 需求 8：前缀缓存稳定性、单所有者与企业空间治理合规

### 1.3 技术约束

- **后端**：Rust Workspace 单向分层依赖（`botseat-core` 不依赖网络、数据库或平台 API；`botseat-db`、`botseat-messaging`、`botseat-server`、`botseat-worker`、`botseat-computer` 通过 `botseat-core` 契约通信）。
- **提示词与工具契约**：统一从 `botseat_core::tool_contracts::ToolContractRegistry::global()` 消费静态资产（`crates/botseat-core/assets/tool_contracts.json`、`platform_prompt.json`），`Task` 与 `StopSubagent` 保持在 Tier 2（`<preloaded_tool_schemas>`），`CheckSubagent` 与 `MessageSubagent` 保持在 Tier 3（`builtin`），不新增顶层 Tier 1 工具，不在轮中或同 Epoch 动态改写顶层 `tools`。
- **前端**：桌面端与托管 Web（React + TypeScript + Zustand，`apps/desktop`），移动端（Flutter，`apps/mobile`）。
- **数据存储与测试**：PostgreSQL 17，所有结构变更通过 `crates/botseat-db/migrations/0018_parallel_tasks_and_side_chats.sql` 原生 SQL 迁移维护；PG17 集成测试一律通过 `bash scripts/test-db.sh` 启动一次性临时容器运行，严禁连接 `.env` 开发调试库。
- **企业与双仓边界**：严格遵守 `docs/development/20261215-BotSeat与Hub双仓协作规范.md`，不改动或引用私有 `BotSeat Hub` 仓库；企业空间强制复用 `SpacePolicyGuard` 与 `WorkspaceModelGuard`。
- **实机调试约束**：实机验收统一通过 `sync-preview.sh` 同步至主目录 `local/preview` 并复用用户常驻的 `8985`（后端）与 `5175`（前端）服务，严禁 AI 在主目录或 worktree 中擅自启动、重启或换端口另起任何前后端服务。

## 2. 架构

### 2.1 系统结构

```mermaid
flowchart TD
    subgraph Clients["多端交互层（主对话、临时会话和任务各自保存草稿）"]
        DMView["主私聊视图（channels.kind = 'bot_dm'）"]
        SideView["临时会话视图（channels.kind = 'bot_side_chat'）"]
        ActPanel["活动面板（定时任务 -> 并行任务[+] -> 临时会话[+] -> 运行日志）"]
        Fallback["输入框上方的临时会话与任务提示、顶栏和移动端详情页"]
    end

    subgraph Server["botseat-server（HTTP API + 内部工具路由 + 事件广播）"]
        ChatAPI["/api/v0/channels/:id/messages & 审批端点"]
        TaskAPI["/api/v0/bots/:id/tasks（列表/详情/创建/定向消息/停止）"]
        SideAPI["/api/v0/bots/:id/side-chats（列表/新建/收起/显式删除）"]
        IntTools["internal_tools.rs（Task / CheckSubagent / MessageSubagent / StopSubagent）"]
    end

    subgraph PG17["PostgreSQL 17（持久化状态与有序事件流）"]
        Channels["channels（bot_dm | bot_side_chat）& channel_messages"]
        BotTasks["bot_tasks（用户级持久任务）& subagent_messages（步间纠偏队列）"]
        Subagents["subagents（隐藏内部执行工人，关联 task_id）"]
        Leases["bot_run_leases（foreground | side-chat:cid | subagent:sid）"]
        Ctx["context_sessions（channel | subagent）& 共享 memory_facts"]
    end

    subgraph Worker["botseat-worker（bot_wake_concurrency 并发消费 & 沙箱治理）"]
        FGExec["会话前台执行器（user_message_id 锚定 + 轮中排队检测让出）"]
        SubExec["后台子代理执行器（步间轮询纠偏 + 审批挂起 + 完成唤醒截断）"]
        Sandbox["共享容器中每项任务使用独立目录，归档互斥"]
    end

    DMView --> ChatAPI
    SideView --> ChatAPI
    ActPanel --> TaskAPI
    ActPanel --> SideAPI
    Fallback --> TaskAPI
    Fallback --> SideAPI
    ChatAPI --> Channels
    TaskAPI --> BotTasks
    SideAPI --> Channels
    FGExec --> IntTools
    IntTools --> BotTasks
    IntTools --> Subagents
    FGExec --> Leases
    SubExec --> Leases
    FGExec --> Ctx
    SubExec --> Ctx
    SubExec --> Sandbox
```

#### 存储模型选型结论（临时会话）

| 候选方案 | 核心问题或优势 | 结论 |
| --- | --- | --- |
| 复用 `channels(kind = 'bot_dm', hidden_from_sidebar = true)` | 破坏 `bootstrap.bots[].dmChannelId` 的 1:1 查询语义，挤占 `bootstrap.channels` 的 `LIMIT 200` 配额，并导致主私聊未读角标串台 | **拒绝** |
| 新建平行 `temp_chats` / `temp_messages` 表或纯客户端本地存储 | 纯本地存储无法多设备同步且无法执行企业离职交接擦除；平行表需重复实现流式输出、附件、交互卡片与 `approval_requests` 管线 | **拒绝** |
| **专用 `channels(kind = 'bot_side_chat')` 并从 `bootstrap.channels` 排除** | 复用 `channel_messages`、流式渲染、附件、`ChatCards`、`approval_requests` 与 `channel_read_states`；通过 `/api/v0/bots/:id/side-chats` 按需加载，不影响旧版移动端与主导航栏 | **采用** |

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `crates/botseat-core` | `ChannelKind` 增加 `BotSideChat`，`BotLeaseScope` 增加 `SideChat(Uuid)` 并统一已有子代理键的构造 | 频道种类、运行来源 | 稳定租约键、任务状态及工具契约 |
| `crates/botseat-db` | 管理 `0018` SQL 迁移、`bot_tasks` / `subagent_messages` / `bot_side_chat` 仓储、外键安全顺序删除、孤儿恢复唤醒及 Spec 011 交接隔离 | 事务参数、`bot_id`、`channel_id`、`task_id` | 原子提交的数据行、`events` 序号通知、隔离后的交接状态 |
| `crates/botseat-server` | 提供 `/tasks` 与 `/side-chats` REST 接口，补齐 `Task(resume)`、`CheckSubagent`、`MessageSubagent`、`StopSubagent(all)` 路由，并在 `bootstrap.rs` 过滤 `bot_side_chat` | 客户端 HTTP 请求、Worker 内部工具调用 | JSON 响应、`events` 广播、`stop_subagents_recursive` 远端取消 |
| `crates/botseat-worker` | 锚定 `user_message_id` 历史与增量水位，`bot_foreground_busy` 免计次重排，轮中排队检测提示让出，步间消费 `subagent_messages`，管控沙箱 `/workspace/tasks/<task_id>` 与归档互斥 | `job_queue`（`bot-wake`）、`subagent_messages` | LLM 请求（Layer 0–2 字节恒定）、流式回复、`subagent_completion` 唤醒 |
| `apps/desktop` | 扩展草稿键策略（`bot:<botId>` / `channel:<channelId>` / `task:<taskId>`），在 `InspectorActivity.tsx` 渲染带 `+` 的「并行任务」与「临时会话」及定向输入抽屉，在输入框上方提供默认折叠的会话入口，保留顶栏切换 | `/tasks`、`/side-chats`、SSE `events` | 无损草稿切换、并发任务定向追踪/纠偏/停止、临时会话独立对话视图 |
| `apps/mobile` | 在 `bot_details_screen.dart` 定时任务与运行日志间对齐「并行任务」与「临时会话」卡片及 `+` 入口，在输入框上方提供默认折叠的会话入口，保留顶栏切换和任务操作面板 | `/tasks`、`/side-chats`、实时事件流 | 多端一致的并行任务与临时会话体验、旧服务端 404 优雅隐藏 |

### 2.3 关键流程

#### 2.3.1 主私聊自动委派与忙时轮中优雅让出流程

**先识别操作对象，再决定执行方式。** 任务详情的定向输入直接携带任务 ID。主输入框默认继续本会话的前台对话。引用任务卡或点名唯一任务可定向修改。缺少明确对象的“缩短一点”沿用当前草稿。“停一下”“发出去”等指令有多个合理目标时，展示目标选择，不能依据最后完成时间猜测。服务端校验目标，模型无法据此跨频道切换。

| 场景 | 前台动作 | 释放时机 |
| --- | --- | --- |
| 简短问答、轻量查询、用户指定前台执行 | 正常回答 | 本轮结束 |
| 记忆、技能、定时任务、身份或对外草稿等仅父级可用的操作 | 在来源会话执行允许的部分，继续使用既有审批 | 已完成或等待用户时 |
| 独立调研、长命令、多步文件处理 | 采用现有 `platform_prompt.json` 对长任务的判断，调用 `Task`。预计超过约两轮工具调用是启发条件 | 后台入队事务提交后简短确认并结束前台轮次，不等待结果 |
| 前台原本未委派，新消息已排队 | 在首个安全边界保存剩余步骤、已完成工具输出和引用。不可转交的步骤保持前台并显示等待 | 移交成功后释放，单次不可中断调用须先返回 |

1. **持久化交办。** `send_user_message_atomic` 为主私聊及临时会话在同一事务内写入消息和 `user_turn`。沿用 `messageId` 作为来源，前台按 `runs.user_message_id` 唯一性复用已有运行。一次交办以来源消息和稳定的事项序号去重，内部工具调用次数不决定事项数。前台仅将用户委托的独立事项登记到 `bot_tasks`，内部辅助、定时任务和群聊不登记。`TodoWrite` 可供模型规划，不作为第二套用户状态。
2. **保证移交。** 在 `loop_runner.rs` 的步间检查同频道后续输入，仅向 Layer 3 附加一次 `role=user` 的 `<system_reminder>`，不含新问题正文。对于已经判定可转交的剩余计划，模型未调用 `Task` 时由运行时在下一步执行前调用同一派发逻辑。传递目标、进度、必要的约束与文件引用，沿用子代理工具限制。一次事务写入任务、执行单元、关联、执行唤醒和有序事件。提交成功才确认，已入队则复用原任务并结束父轮次。事务失败保留检查点并告知未启动。不确定是否已经产生外部效果时先核实，禁止从头重放。普通回复与审批不得伪造此移交。
3. **按消息读写。** `relay.rs` 将 `messageId` 传到 `req.user_message_id`。`daemon_executor.rs` 按频道及目标 ID 读取正文、附件和引用，找不到时报告缺失，禁止改读最后一条消息。历史、压缩、回退和增量加载均以该输入序号为上界，排除已由回放提供的助手答复。`modelReplayLog` 内的 `ReplayTurnEntry.through_channel_seq` 只推进到已消费的序号，不能用轮末 `MAX(sequence)` 或压缩用的 `throughSequence` 代替。非用户唤醒不越过待处理输入。快照回写校验 `compaction_epoch` 与本次运行租约。
4. **按频道串行。** 同一频道只放行最早未完成的用户输入。领取后在获取该频道租约时检查更早的 `queued/running` 用户唤醒，包含尚未取得租约的并发领取者。后到者无损退回。`relay.rs` 统一按来源选择会话租约，覆盖 `user_turn`、`subagent_completion`、`shell_completion`、`approval_decided` 及问题、表单和凭据卡回调。保留群聊与定时任务原路由。每个空闲 `bot-wake` 消费者只预取一个作业，避免一次领取四个后在循环中串行等待。不同频道和后台任务由不同空闲消费者调度。双任务加前台的测试提供至少三个执行槽位。
5. **排队不计为失败。** `queue.rs::claim_batch` 在领取时已经加一。租约冲突时以 `id + status='running' + lease_token` 更新同一行，改回 `queued`，`attempts = attempts - 1`，清空 `lease_token/locked_by/lease_expires_at`，将 `run_at` 设为当前时间后约一秒。更新零行说明已失去所有权，不能再写。释放租约后通知消费者。仅真正执行失败使用原退避与重试次数。未获运行租约的临时运行不能让同一消息下次重试误判为已完成。

6. **运行中续租。** `runtime.rs` 从领取 `bot-wake` 到最终提交，按小于作业租期的间隔调用 `queue.rs::heartbeat`，并继续对 `bot_run_leases` 独立续租。两者默认租期可能不同，不能只续运行租约。失去任一令牌即停止派发新操作，拒绝旧令牌回写，恢复者从检查点核对已执行动作。成功、失败、取消与重排均结束心跳。测试覆盖超过默认 60 秒的运行和故意中断续租两种情况。

#### 2.3.2 定向追加指令、审批暂停续跑、迟到结果与异常恢复流程

`daemon_executor.rs::execute_subagent_turn` 需要新增子代理快照与 `cache_hints`，以 `(bot_id, 'subagent', root_subagent_id)` 载入并按纪元保存检查点。任务恢复时不复制其他频道的回放。执行唤醒按子代理和执行版本去重，完成唤醒从仅含子代理 ID 改为 `subagent-completion:{subagent_id}:{run_id}`。任务版本的交付去重独立于运行重试。

1. **补充与续跑。** 锁定任务及当前执行版本，按客户端请求 ID 去重。活跃任务的补充按序写入 `subagent_messages`。下一步执行前，按序将指令作为 Layer 3 用户输入追加到子代理上下文，消费标记与可恢复检查点同事务提交。若提交终态时仍有待消费指令，先继续执行。已完成或失败的任务由用户明确追加后，用原 `task_id` 和原子代理上下文续跑，增加执行版本。已取消的任务不复活。
2. **审批。** 将 `approval_requests` 的来源频道、卡片、调用 ID、运行与任务版本绑定。`DbPluginToolBridge`、`drafts_and_bitwarden.rs` 与 `activity/mod.rs` 的审批构造与回调均传递 `originChannelId/taskId/subagentId/runId/generation`。支线场景禁止强制解析到 `bot_dm`，群聊和外部渠道继续按原规则处理。发卡后保存进度并退出当前执行循环，进入 `waiting_approval` 并释放执行资源。只在原频道接收决定，校验用户、归属纪元、调用参数及对象版本。批准后按调用 ID 幂等消费，自动进入与 `Task(resume)` 相同的续跑路径，无需模型猜测目标。拒绝或到期时记录失败原因，停止则取消。待审批时的补充先排队，如改变原动作需让旧批准失效。发送邮件沿用父级草稿和确认卡，绑定收件人、草稿及版本。
3. **结果。** Worker 在同一事务内校验频道可写、归属纪元、当前运行 ID 与执行版本，写入结果引用、摘要和事件。每个任务版本只交付一次。对支持任务的客户端，`subagent_completion` 更新来源任务提示，不启动会自行发言的 `background_revival`。打开详情不会写入主聊天上下文。用户选择“带回对话”才向原频道添加带来源的结果。现有未关联用户任务的内部完成唤醒保持兼容。旧端主私聊的交办仍走原交付路径，按创建时记录的方式二选一。绝不将丢失的临时会话回退到主私聊。
4. **停止。** 在 `stop/mod.rs` 提取按指定子代理停止的逻辑，先令目标失效，再取消其排队作业、审批、Shell、远端 `turnCancel` 和租约。仅以目标自己的执行运行 ID 调用 `stop_subagents_recursive` 清理后代，不能传兄弟共有的父运行 ID。更新 `stop/run_cancel.rs` 与默认停止提示，使普通前台停止不波及已交接任务。传输未确认时保留待补发标记，不能报告远端已结束。
5. **失败恢复。** 现有孤儿重试耗尽（第 3 次）也在仓储事务中写入失败及去重的完成通知，复用正常完成的入队方法。数据库层不反向调用 Worker。截断摘要与提醒时按字符边界处理，完整结果由任务详情按权限读取。旧版本、已取消、已删除或已交接的回调一律不投递。

#### 2.3.3 并发沙箱隔离、归档互斥与 GUI 资源调度

- 后台执行时应用按 `task_id` 设置默认目录 `/workspace/tasks/<task_id>`，文件工具与 Shell 一致。显式共享路径按规范化目标串行写入。无法确定写集的全局变更在同一容器内串行，普通查询和独立目录可并行。
- 用可跨 Worker 的工作区读写锁协调恢复与归档。按 `bot_id` 排他初始化，首次就绪后共享使用，每个使用者取得共享锁。最后一个使用者释放后，在排他锁内重新确认空闲再导出临时包并原子替换。新使用者等待初始化或导出完成。崩溃恢复保留上一次完整归档，不能把空目录覆盖到已有工作区。
- 同一桌面或浏览器按实际资源 ID 互斥，覆盖主私聊、临时会话和子代理。`bot_run_leases.run_id` 已唯一，不能为同一个运行再插入 `gui` 行。可用独立的 PostgreSQL 会话级咨询锁，在专用连接上按资源取得并显式释放，连接丢失时停止该次操作并核实外部状态。争用时未获锁者释放连接，延后重试。耗时等待不占用前台输入。保留现有调度容量和提示词软建议，无固定每会话四项限制。

#### 2.3.4 临时会话创建、关闭、删除与交接

1. **创建与发送。** 在同一事务写入专用频道、唯一机器人成员和有序事件。`direct_key` 不占用主私聊的键。按频道创建或取回唯一上下文。新会话启动时只继承机器人的身份、技能和按现行规则可见的记忆，不复制主聊天记录。新消息沿用 §2.3.1 的原子发送。只有主私聊继续承载现有机器人间消息投影。
2. **关闭与重开。** 仅「关闭会话」和「重开会话」同步该会话的 `isOpen` 状态。输入框上方列表的展开与收起只影响本地界面。各设备独立保存当前选中的视图，其他设备关闭不能切走本机草稿。收起后仍可运行、审批、按未读提示重开。无自动过期。
3. **删除前先阻止新写入。** 锁定该频道，标记删除中，收集关联任务、子代理及后代、运行、频道和子代理上下文 ID，包含未运行的排队项。按这些 ID 撤销待决审批，令执行版本失效并取消排队及完成唤醒。提交后通知各端移除入口，事务外按 §2.3.2 停止执行。远端未确认先返回处理中，保留必要的清理信息，重试直到完成。
4. **清理。** 确认停止后在事务中复核目标，只删除本频道关联行。先清理租约、子代理消息和子代理、任务、语音会话，再按频道 ID、已收集的运行 ID 以及频道和子代理的 `context_session_id` 并集删除 `runs`，最后删除对应 `context_sessions`。在删除触发消息前删除 `channel_rounds`，最后删除 `channels`，由级联清理成员、消息、通知和已读状态。清理专属附件、检索索引、预览、缓存及待发推送，保留共享文件、共享记忆与必要审计记录。复用已有外键清单，临时会话不绑定 `routines.channel_id` 或 `external_channel_mappings`。异常引用须报告并重试，禁止删除别的业务数据。删除事件只带标识，客户端清空对应草稿。
5. **交接与归档。** 在 `spec011_handover.rs::freeze_bot` 阻止新调度与回调，交接事务在删除成员前按旧纪元归档两类频道并停止旧任务。`spec005_bots.rs` 中的 `archive_bot`、`delete_bot` 要覆盖支线、任务及先前已解除成员关系的归档记录，阻止原运行写回。归档保持现有保留策略，永久删除才走清理流程。`spec005_memory.rs` 已按机器人使全部上下文的冻结前缀与回放失效，验证新作用域也受覆盖，不额外复制记忆。
## 3. 组件和接口

### 3.1 核心组件

覆盖需求：1、2、3、4、5、6、7、8

- `crates/botseat-core/src/enums.rs` 与 `crates/botseat-core/src/group/routing.rs` 维护频道类型与租约键。`botseat-db` 管理事务和事件。`botseat-worker` 按 §2.3 调度。服务端统一校验读取、写入、重放与取消所用的机器人、所有者及归属纪元。
- 桌面和 Web 仅在 `apps/desktop/src/features/workspace/InspectorActivity.tsx` 的机器人分支增加两个紧凑分区。无任务时只留标题和快捷入口。展开运行日志时收起上部列表，保留滚动位置。群聊不变。

```text
定时任务                                             ＋
并行任务  2                                          ＋
  ● 竞品调研       进行中                      详情  停止
  ✓ 统计报告       已完成                            查看
临时会话                                             ＋
    供应商报价                                 1 条未读
运行日志                                             ›
```

- 主聊天 `apps/desktop/src/features/chat/ChatView.tsx` 在输入框上方显示当前频道的运行中、待审批或未查看任务。点开时保持主草稿，任务补充框标明“补充给 · 竞品调研”。点击“查看”只预览，点击“带回对话”才插入结果。任务详情附带来源会话跳转。
- 宽屏优先在右侧打开任务详情或临时会话，主聊天仍在。空间不足则切换到独立视图，顶部标注“临时会话”与返回、重命名、关闭和删除。`apps/desktop/src/app/WorkspaceShell.tsx` 在现有 `chat-bot-pill` 旁提供折叠状态入口。`WorkspaceShell.tsx` 优先从临时会话状态识别频道类型。查询不到快照时，只有 ID 等于 `dmChannelId` 才可视为主私聊，其余等待类型解析，防止错误覆盖主草稿。`ConversationStop.tsx` 纳入支线，仅停止当前频道的前台运行。草稿由 `apps/desktop/src/lib/chat-drafts.ts` 按 §3.2.2 分开管理。各端按空间、账号及归属纪元隔离本地缓存，删除及交接后清理对应数据。
- 移动端在 `apps/mobile/lib/features/bot_details/bot_details_screen.dart` 相同位置加入两区，聊天顶栏可切换，输入区可打开定向操作底部面板。当前设备的焦点与未发送草稿独立，列表、任务状态和已读标记跨端同步。

#### 3.1.1 输入框上方的临时会话入口

在机器人聊天中使用「临时会话」这一名称。入口与并行任务提示共用输入框上方的一行，靠左对齐。右栏、顶栏和这里复用同一份会话数据和操作。没有后台任务时只保留会话入口。

```text
默认折叠
[ ▸ 临时会话 ][ ＋ ]     [ 竞品调研 · 进行中 ]
┌────────────────────────────────────────┐
│ 给机器人发消息…                        ↑ │
└────────────────────────────────────────┘

点击「临时会话」后向上展开
┌────────────────────────────────────────┐
│ ✓ 主私聊                               │
│   供应商报价                        •   │
│   周报草稿                              │
└────────────────────────────────────────┘
[ ▾ 临时会话 ][ ＋ ]     [ 竞品调研 · 进行中 ]
┌────────────────────────────────────────┐
│ 给机器人发消息…                        ↑ │
└────────────────────────────────────────┘
```

- **默认状态。** 初次进入、重新打开聊天或切换机器人时列表收起。即使列表为空也保留标题和「＋」。兼容旧服务时按 §3.3.4 隐藏不支持的入口。群聊和任务补充框不显示。宽屏并排显示主聊天和临时会话时只在主聊天输入区显示一份入口。
- **展开与收起。** 点击标题或箭头弹出列表，标明主私聊、已有临时会话和当前选中项。长列表内部滚动。再次点击、点击外部、按 `Esc` 或使用移动端返回操作，先收起列表。输入框位置保持稳定。展开状态只保存在当前视图，初始为 `false`，不修改 `metadata.sideChat.isOpen`，不发送消息、不标记已读、不取消工作。未读和任务事件只更新提示。
- **新建与切换。** 「＋」可在折叠状态直接新建。选中已有会话或主私聊时复用 §3.1 的打开与返回逻辑。成功后收起列表，恢复目标草稿，保留原稿及附件。打开失败时保留原输入目标和草稿并提示重试。收起列表与显式关闭或删除会话是独立操作。
- **桌面与 Web。** 在 `ChatView.tsx` 的 `bs-chat-composer-dock` 内、`bs-composer-glass` 之前放置同宽入口行，让现有高度测量计入该行。弹层向上打开，按钮使用 `type="button"`，标题按钮提供 `aria-expanded`，关闭弹层后恢复原焦点。
- **移动端。** `chat_screen.dart` 向 `chat_composer.dart` 提供相同数据和操作。在现有 `aboveComposerTrailing` 左侧加入入口和任务提示，右侧保留「回到底部」。窄屏将任务提示缩为状态及数量。列表限制在键盘上方可用高度内，不遮挡输入框。

### 3.2 数据结构

覆盖需求：1、2、3、4、5、6、8

#### 3.2.1 PostgreSQL 17 迁移 `0018_parallel_tasks_and_side_chats.sql`

1. **`channels.kind` 约束扩展**：
   - 将 `channels_kind_check` 更新为：`CHECK (kind IN ('bot_dm', 'bot_side_chat', 'agent_dm', 'group', 'external_dm', 'enterprise_channel'))`。
   - `channels.metadata.sideChat` 保存 `botId`、`createdByUserId`、`ownershipEpoch`、`clientId`、`isOpen`、`deletingAt`。创建时校验客户端请求 ID，前四项由服务端绑定且不可通过重命名接口修改。对该类型的机器人、所有者、纪元和创建请求 ID 建唯一表达式索引。`channel_members` 记录唯一机器人，`hidden_from_sidebar=true`，`direct_key=NULL`。创建重试不重复插入频道或首条消息。
   - 既有 `context_sessions` 普通索引不保证唯一。通过在事务内先锁定频道或子代理行，再查找或创建相应上下文，避免并发首次访问创建两份快照。

2. **`bot_tasks`（面向用户的持久化并行任务表）**：

| 字段 | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `UUID` | 是 | 用户任务稳定主键（UUID v7） | `PRIMARY KEY` |
| `bot_id` | `UUID` | 是 | 所属机器人 | `REFERENCES bots(id) ON DELETE CASCADE` |
| `owner_user_id` | `TEXT` | 是 | 任务创建时的机器人唯一所有者 | `NOT NULL` |
| `ownership_epoch` | `INT` | 是 | 创建时从机器人读取的归属纪元 | `NOT NULL`，不能用常量代替 |
| `origin_channel_id` | `UUID` | 是 | 发起该任务的主私聊或临时会话 ID | `REFERENCES channels(id) ON DELETE CASCADE` |
| `origin_message_id` | `UUID` | 否 | 交办消息，创建时必填，消息单独清理后置空 | `REFERENCES channel_messages(id) ON DELETE SET NULL` |
| `assignment_no` | `INT` | 是 | 同一消息按首次保存的交办次序编号 | 默认 1 |
| `generation` | `BIGINT` | 是 | 续跑或撤销时递增，运行和事件均携带预期版本 | 默认 1 |
| `delivery_mode` | `TEXT` | 是 | 来源客户端支持任务结果提示时使用 `panel`，旧端主私聊使用 `legacy` | 二选一 |
| `viewed_generation` | `BIGINT` | 是 | 已查看的最新版本，与交付分开 | 默认 0 |
| `result_ref` | `JSONB` | 否 | 受来源授权约束的结果或产物引用 | 不存明文凭据 |
| `active_subagent_id` | `UUID` | 否 | 当前或最近一次执行的内部 `subagents.id` | 可随 `Task(resume)` 更新 |
| `latest_run_id` | `UUID` | 否 | 最近一次后台 `runs.id` | `REFERENCES runs(id) ON DELETE SET NULL` |
| `title` | `TEXT` | 是 | 面向用户展示的任务简短标题（≤ 80 字符） | `NOT NULL` |
| `status` | `TEXT` | 是 | 任务生命周期状态 | `CHECK (status IN ('queued', 'running', 'waiting_approval', 'completed', 'failed', 'cancelled'))` |
| `workspace_subdir` | `TEXT` | 是 | 服务端根据 ID 生成并在创建时写入 | `/workspace/tasks/<task_id>` |
| `result_summary` | `TEXT` | 否 | UTF-8 安全截断后的最新进展或完成摘要（≤ 4000 字符） | 可选 |
| `last_error` | `TEXT` | 否 | 失败或取消原因说明 | 可选 |
| `created_at` | `TIMESTAMPTZ` | 是 | 创建时间 | `DEFAULT now()` |
| `updated_at` | `TIMESTAMPTZ` | 是 | 最后更新时间 | `DEFAULT now()` |
| `completed_at` | `TIMESTAMPTZ` | 否 | 终态完成时间 | 可选 |

对 `(origin_channel_id, origin_message_id, assignment_no)` 建唯一索引。列表按 `(bot_id, ownership_epoch, updated_at DESC)` 和 `(origin_channel_id, created_at DESC)` 建索引。每次续跑保持同一任务与根子代理 ID，新建执行运行，检查 `generation + latest_run_id` 防止旧回调写入。

3. **`subagents` 关联扩展与 `subagent_messages`（步间定向纠偏队列表）**：
   - `ALTER TABLE subagents ADD COLUMN IF NOT EXISTS task_id UUID REFERENCES bot_tasks(id) ON DELETE SET NULL;`
   - 新增索引 `idx_subagents_bot_channel_status ON subagents (parent_bot_id, parent_channel_id, status);`

| 字段（`subagent_messages`） | 类型 | 必填 | 说明 | 约束 |
| --- | --- | --- | --- | --- |
| `id` | `UUID` | 是 | 消息主键（UUID v7） | `PRIMARY KEY` |
| `subagent_id` | `UUID` | 是 | 目标内部子代理 ID | `REFERENCES subagents(id) ON DELETE CASCADE` |
| `task_id` | `UUID` | 否 | 关联用户任务 ID | `REFERENCES bot_tasks(id) ON DELETE CASCADE` |
| `sender_kind` | `TEXT` | 是 | 指令来源（父代理纠偏或用户定向输入） | `CHECK (sender_kind IN ('parent_agent', 'user_steer'))` |
| `client_id` | `TEXT` | 是 | 客户端请求 ID 或父级调用 ID | 同一子代理下唯一 |
| `sequence` | `BIGINT` | 是 | 锁定子代理后按写入顺序分配 | 同一子代理下唯一 |
| `content` | `TEXT` | 是 | 追加指导正文 | 非空 |
| `consumed_at` | `TIMESTAMPTZ` | 否 | 被子代理步间轮询消费的时间 | 未消费时为 `NULL` |
| `created_at` | `TIMESTAMPTZ` | 是 | 创建时间 | `DEFAULT now()` |

未消费索引按 `(subagent_id, sequence) WHERE consumed_at IS NULL`。审批保留现有 `approval_requests` 结构，在现有请求载荷内记录任务、执行版本和待批准对象版本。调用回执只含必要标识。用 `(taskId, generation, action)` 为完成通知和带回消息生成稳定去重键。

#### 3.2.2 租约键、上下文作用域与客户端草稿键矩阵

| 维度 | 主私聊（Primary DM） | 临时会话（Side Chat） | 并行任务后台执行 / 定向输入 |
| --- | --- | --- | --- |
| `channels.kind` | `'bot_dm'` | `'bot_side_chat'` | 归属 `origin_channel_id`（无独立聊天频道） |
| `bot_run_leases.scope` | `foreground` | `side-chat:<channelId>` | `subagent:<subagentId>`，共享资源锁另见 §2.3.3 |
| `context_sessions` | `(bot_id, 'channel', dm_channel_id)` | `(bot_id, 'channel', side_channel_id)` | `(bot_id, 'subagent', root_or_resumed_subagent_id)` |
| `prompt_cache_key` | `botseat:{botId}:{dmCid}:e{epoch}` | `botseat:{botId}:{sideCid}:e{epoch}` | `botseat:{botId}:subagent:{sid}:e{epoch}` |
| 桌面/Web 草稿键（`chat-drafts.ts`） | `bot:<botId>`（**兼容既有草稿**） | `channel:<channelId>` | `task:<taskId>` |

### 3.3 接口契约

覆盖需求：1、2、3、5、6、7、8

#### 3.3.1 内置子代理工具路由对齐（保持单一真源与现有 Tier 不变）

所有工具继续从 `ToolContractRegistry::global()` 读取，不改动分层位置（`Task`、`StopSubagent` 为 Tier 2；`CheckSubagent`、`MessageSubagent` 为 Tier 3 `builtin`），在 `crates/botseat-server/src/spec005/internal_tools.rs` 补齐与 `tool_contracts.json` 完全一致的参数与行为：

- 统一校验当前机器人、来源频道、所有者和归属纪元。保留 `BASE_PARENT_ONLY_TOOLS` 等原有限制。静态契约声明的参数为准，兼容现有调用方使用的 `subagentId` 与 `subagent_id`。企业模型只走 Hub，任何入口都不能通过请求体指定自定义模型或执行配置。
- `Task` 保留必填 `prompt` 与可选 `description/model/subagent_type/subagentType/resume`。关联用户交办时才建立可见任务，`resume` 指向本频道原子代理，活动中用定向补充代替重复启动。审批续跑使用同一内部实现。
- `CheckSubagent` 按 ID 获取已授权状态，省略时列出当前频道的活跃项。`MessageSubagent` 将 `message` 持久化，按 §2.3.2 消费。终态返回 `subagent_already_finished`，引导有意续跑。
- `StopSubagent` 接受单项目标或 `all: true`，两者互斥。批量只限用户明确指定的当前频道。修改 `platform_prompt.json` 中默认全停的指引，并同步静态资产校验、版本切换、路由一致性和前缀测试。不得在既有 Epoch 内修改已冻结的前缀。

#### 3.3.2 并行任务 REST 接口

- **列表与详情**：
  - `GET /api/v0/bots/:bot_id/tasks?includeCompleted=true&limit=20`：校验机器人所有者与当前 `ownership_epoch`，返回活跃任务（按创建时间升序）与最近已结束任务（按更新时间降序），含 `id`、`title`、`status`、`originChannelId`、`originChannelName`、`originChannelKind`、`resultSummary`、`lastError`、`createdAt`、`updatedAt`（**不暴露内部系统提示词**）。
  - `GET /api/v0/bots/:bot_id/tasks/:task_id` 返回任务版本、摘要、受控结果、已发指令及审批卡跳转。`POST .../tasks/:task_id/view` 按版本标记查看。`POST .../tasks/:task_id/share` 将所选结果幂等带回原会话。版本过期则刷新详情，不影响新结果。
- **快捷新建后台任务（对应「并行任务」分区右侧 `+` 按钮）**：
  - `POST /api/v0/bots/:bot_id/tasks`
  - 提交 `{prompt, clientId, originChannelId, title?}`，明确当前来源频道。沿用消息去重约束，单笔事务写入 `sender_kind='system'`、`metadata.kind='task_anchor'` 的来源记录和后台派发请求。此记录只作溯源与去重，在会话历史组装、快速回复、未读计数和压缩时跳过，不作为新的用户输入，不推进回放水位，也不生成模型系统消息。复用 §2.3.1 的能力判断与审批，不同时生成普通前台唤醒。已提交返回 `201` 和任务标识，重复请求返回原记录。仅父级可用的动作提示在原频道处理。
- **定向追加指令（Targeted Simultaneous Input）**：
  - `POST /api/v0/bots/:bot_id/tasks/:task_id/messages`
  - 输入 `{content, clientId, generation}`。返回任务和 `delivery`。运行中为 `queued`，待审批为 `waiting_approval`，已完成或失败的显式追加为 `resumed`。已取消或旧版本返回冲突。相同请求 ID 重试返回首次处理结果，不重复执行。界面区分已入队与已消费。
- **单任务定向停止**：
  - `POST /api/v0/bots/:bot_id/tasks/:task_id/stop`
  - 携带 `generation`，只停止目标及其后代。重复停止幂等。远端停止未确认返回 `202`，确认后返回终态。

#### 3.3.3 临时会话 REST 接口与 Bootstrap 隔离

- `GET /api/v0/client-bootstrap` 的频道与最近消息两处查询都在分页前排除 `bot_side_chat`。通用频道列表、未读汇总、检索、预览、活动和推送使用相同可见性策略，`bots[].dmChannelId` 始终只解析 `bot_dm`。
- **`GET /api/v0/bots/:bot_id/side-chats`**：返回该机器人当前 `ownership_epoch` 下未删除的全部 `bot_side_chat` 列表（含 `channelId`、`name`、`isOpen`、`unreadCount`、`lastMessagePreview`、`activeTaskCount`、`updatedAt`）。
- **`POST /api/v0/bots/:bot_id/side-chats`**：
  - 输入 `{clientId, name?, initialMessage?}`。未命名时由首条消息截取短标题，用户改名优先。
  - 返回 `201 Created` 和 `sideChat`。首条消息若存在则与 `user_turn` 原子写入，使用创建请求 ID 去重。
- **`PATCH /api/v0/bots/:bot_id/side-chats/:channel_id`**：
  - 输入：`{"name"?: string, "isOpen"?: boolean}`（用于重命名、「关闭」隐藏及重开激活）。
- **`DELETE /api/v0/bots/:bot_id/side-chats/:channel_id`**：
  - 执行 §2.3.4。清理完成返回 `200`，未确认远端停止返回 `202` 并继续清理。删除请求按频道幂等。
- 复用 `GET /api/v0/channels/:id/history`、`POST /api/v0/channels/:id/messages`、`/api/v0/channel-messages/:message_id/*`。`spec005_chat.rs::send_user_message_atomic` 当前仅在 `bot_dm` 下入队，需显式纳入新类型。同步检查 `spec005/channels.rs`、`chat/presentation.rs`、消息预览、附件、审批、表单和直接答复的频道分支。涉及支线必须使用真实频道 ID，不允许按机器人 ID 回退主私聊。群聊、机器人间转发、定时任务、外部频道映射和主私聊清空维持原作用域。

#### 3.3.4 实时事件契约与多端 UI 状态设计

- 状态变化与 `events` 同事务提交。`bot_task.updated` 携带 `botId, taskId, originChannelId, generation, status`。`side_chat.created/updated/deleted` 携带 `botId, channelId`。各端根据授权重新读取详情，跳过旧序号，断线后按序补拉并在断档时刷新列表。聊天已读使用 `channel_read_states`，任务查看使用 `viewed_generation`。
- 通过现有 `/api/v0/events` 的 SSE 及 `/api/v0/events/poll` 分发。新版客户端在发送消息、订阅和轮询时声明新增能力 `parallelTasksV1`。旧端不接收支线消息或新事件。两条流都按当前用户、空间、归属纪元过滤，删除与交接只通知移除标识，过滤后正确推进游标。
- 空列表显示标题及 `+`。排队、运行、等待审批、失败和已完成分别展示状态。待审批跳转来源卡片，失败显示原因和继续入口。新端对旧服务仅在集合接口不支持时收起相应功能。单条记录的 `404` 仅刷新该记录。

## 4. 数据与状态模型

### 4.1 数据关系

```mermaid
erDiagram
    BOTS ||--o{ CHANNELS : "经 channel_members 绑定 1 个 bot_dm + N 个 bot_side_chat"
    BOTS ||--o{ MEMORY_FACTS : "主私聊与临时会话共享"
    CHANNELS ||--o{ CHANNEL_MESSAGES : "ON DELETE CASCADE"
    CHANNELS ||--o{ BOT_TASKS : "origin_channel_id (ON DELETE CASCADE)"
    BOT_TASKS |o--o{ SUBAGENTS : "内部辅助执行没有用户任务，续跑保持原任务"
    SUBAGENTS ||--o{ SUBAGENT_MESSAGES : "步间定向纠偏队列 (ON DELETE CASCADE)"
    BOTS ||--o{ CONTEXT_SESSIONS : "scope='channel'(主私聊/各临时会话) | scope='subagent'"
    BOTS ||--o{ BOT_RUN_LEASES : "foreground | side-chat:cid | subagent:sid"
```

### 4.2 状态流转

#### 4.2.1 并行任务（`bot_tasks.status`）状态机

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `queued` | 已创建或已触发续跑，等待 Worker 领取子代理租约 | `Task` 新建、快捷 `+` 派发、终态后定向追加触发 `resume` | Worker 获取 `"subagent:{id}"` 租约进入 `running`，或被停止进入 `cancelled` |
| `running` | 执行中，步间消费补充 | 获得子代理租约 | 完成、等待审批、失败或取消 |
| `waiting_approval` | 保存进度，等待来源频道决定 | 写入关联审批 | 批准进入 `queued`，拒绝或到期进入 `failed`，停止进入 `cancelled` |
| `completed` | 结果可查看 | 当前版本成功提交 | 用户明确追加要求后进入 `queued` |
| `failed` | 任务执行出错或孤儿重试满 3 次失败 | 子代理不可恢复错误或第 3 次孤儿恢复失败（同步入队失败完成唤醒） | 用户追加纠偏指令触发 `resume` 回到 `queued` |
| `cancelled` | 用户单点停止、`StopSubagent(all)`、临时会话删除或离职交接终止 | 定向停止 API、`StopSubagent`、会话删除或 `ownership_epoch` 变更 | 终态（迟到子代理结果一律丢弃） |

#### 4.2.2 临时会话（`channels.kind = 'bot_side_chat'`）可见性状态

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `open`（`metadata.sideChat.isOpen = true`） | 活跃支线，可在会话切换器与活动面板直接进入 | 新建临时会话或在列表中点击重开已收起会话 | 用户点击「关闭」进入 `closed`，或点击「删除」彻底移除 |
| `closed` | 已收起且仍可运行，结果显示未读提示 | 用户关闭 | 从列表重开或删除 |
| `archived_handover`（`archived_at IS NOT NULL`） | 企业离职交接归档隔离，对新所有者永久不可见 | Spec 011 交接事务推进 `ownership_epoch` | 终态不可重开 |
| `deleting` → `deleted` | 停止待确认期间不可读写，物理清理后移除 | 用户确认删除或机器人永久删除 | 终态不可重开 |

## 5. 错误处理

### 5.1 错误类型

- `bot_foreground_busy`：目标会话前台租约（`"foreground"` 或 `"side-chat:{channel_id}"`）正被活跃轮次占用。
- `task_version_conflict` 表示目标任务已更新或取消。
- `gui_worker_busy` 表示共享资源正使用中，`graphical_worker_unavailable` 表示环境不支持图形操作。
- `task_not_found` / `subagent_not_found` / `side_chat_not_found`：目标实体不存在、不属于该机器人或不属于当前所有者/归属纪元。
- `subagent_already_finished`：对已处于终态的子代理调用 `MessageSubagent`（引导模型改用 `Task(resume)`）。
- `enterprise_model_override_forbidden`：企业空间下请求自定义 `model` 或 `executorProfile`。
- `cancel_transport_pending`：数据库已围栏取消任务，但远端云电脑/宿主机 `turnCancel` 瞬时网络不可达，等待后续重放确认。

### 5.2 错误响应格式

遵循 `botseat-server` 既有 `ApiError` 标准 JSON 结构：

```json
{
  "error": {
    "code": "task_version_conflict",
    "message": "任务已更新，请查看最新状态。",
    "retryable": false
  }
}
```

### 5.3 处理策略

1. **输入验证与越权错误**：所有 `/tasks`、`/side-chats` 与内部子代理工具统一校验 `bot.owner_user_id`、`bot.ownership_epoch` 及参数长度边界；不匹配一律返回 `400` / `403` / `404`，绝不跨机器人或跨归属纪元操作。
2. **忙时租约冲突（`bot_foreground_busy`）**：Worker 队列层将其识别为非故障排队信号，延后 `1s` 重排且不累加 `attempts`，同时触发活跃前台轮次的步间 `<system_reminder>` 优雅委派让出。
3. 停止传输失败时保留 `cancelTransportPending = true`，巡检幂等补发。孤儿执行重试耗尽后按 §2.3.2 更新任务并投递失败通知。
4. **版本错配。** 按 §3.3.4 处理集合能力探测、事件过滤与单条记录失效。

## 6. 正确性属性

### 6.1 属性 1：会话租约正交性与主私聊键兼容

*对于任何* 同一机器人名下的主私聊（`bot_dm`）、任意条临时会话（`bot_side_chat`）以及后台子代理（`subagents`），系统都应该满足：主私聊前台租约键恒为 `"foreground"`，每条临时会话前台租约键恒为 `"side-chat:{channel_id}"`，每个子代理租约键恒为 `"subagent:{subagent_id}"`；三类作用域互不阻塞，且同一时刻同一作用域最多只有 1 个未过期 `bot_run_leases` 持有者。

**验证需求：** `requirements.md` 需求 1、需求 5

### 6.2 属性 2：消息序列单调锚定与零重复执行

同一频道按输入序号执行，每个 `messageId` 只产生一个有效前台运行。该运行只消费其序号及以前的输入。`through_channel_seq` 不越过尚未处理的用户输入。重试不重复派发，租约忙不消耗失败额度。

**验证需求：** `requirements.md` 需求 2

### 6.3 属性 3：用户持久任务唯一性与内部子代理隐蔽性

*对于任何* 用户交办的后台任务，在首次委派、步间 `MessageSubagent` 纠偏、审批挂起以及 `Task(resume)` 续跑全生命周期内，系统都应该满足：面向用户始终维持同一个 `bot_tasks.id`，同时任何内部 `subagents` 记录均不会出现在 `bootstrap.channels`、左侧会话列表或 `/side-chats` 列表中。

**验证需求：** `requirements.md` 需求 3、需求 6

### 6.4 属性 4：同纪元前缀字节恒定与记忆遗忘全作用域穿透

*对于任何* 处于同一 `compaction_epoch` 内的主私聊或临时会话，无论期间发生多少次后台任务委派、轮中忙时让出提醒、步间纠偏或乱序 `subagent_completion` 唤醒，系统都应该满足：出站 LLM 请求的 `tools_sha`、`system_sha` 与 `prompt_cache_key` 保持不变且零 `role = "system"` 消息追加；一旦执行记忆永久遗忘事务，该机器人名下全部 `channel`（含 `bot_dm` 与全部 `bot_side_chat`）及全部 `subagent` 的 `context_sessions.compaction_epoch` 在同一事务内同步递增并清空冻结快照。

**验证需求：** `requirements.md` 需求 5、需求 8

### 6.5 属性 5：临时会话显式删除完整性与长期记忆保留

*对于任何* 被用户显式删除的临时会话（含删除时尚有活跃运行或待决审批的场景），系统都应该满足：数据库零外键违约报错，关联活跃运行/子代理/租约/排队唤醒/待决审批全部终止，该临时会话的 `channels`、`channel_messages`、`runs` 与 `context_sessions` 记录被彻底清除，而该机器人的主私聊消息与 `memory_facts` 长期记忆条目保持 100% 完整无损。

**验证需求：** `requirements.md` 需求 5

### 6.6 属性 6：单所有者、企业模型策略与归属纪元围栏

*对于任何* 企业空间或个人空间的机器人，系统都应该满足：临时会话与并行任务仅对该机器人当前 `owner_user_id` 与当前 `ownership_epoch` 可见可控；企业空间下任何主私聊、临时会话或 `Task` 调用均无法覆盖 Hub 统一模型；当 `ownership_epoch` 因离职交接递增时，前任的 `bot_dm`、`bot_side_chat` 与 `bot_tasks` 立即隔离，任何前任纪元的迟到后台结果均被静默围栏丢弃。

**验证需求：** `requirements.md` 需求 3、需求 8

## 7. 测试策略

### 7.1 单元测试

- `botseat-core`：`BotLeaseScope` 键格式化（`foreground`、`side-chat:<uuid>`、`subagent:<uuid>`）、UTF-8 多字节字符边界确定性截断、静态契约 `scripts/check-tool-contracts.mjs` 校验。
- 桌面、Web 和 Flutter 按 S10 覆盖默认折叠、空列表新建、展开与收起、切换会话、跨端事件不抢焦点、窄屏键盘与任务提示同排。验证折叠操作不提交表单或修改 `isOpen`。
- `apps/desktop`：`resolveChatDraftKey` 在主私聊（`bot:<botId>`）、临时会话（`channel:<channelId>`）、群聊（`channel:<channelId>`）与任务定向输入（`task:<taskId>`）四类场景下的隔离单测，以及 `npx tsc --noEmit` 类型检查。
- `apps/mobile`：详情页与聊天顶栏在含/不含并行任务与临时会话及 404 降级状态下的 Widget / 控制器状态单测与 `flutter analyze`。

### 7.2 集成测试（一次性临时 PostgreSQL 17 容器）

所有涉及数据库的测试必须通过 `bash scripts/test-db.sh` 在一次性临时 PostgreSQL 17 容器中执行，严禁指向 `.env` 开发数据库：

- **双长任务并发与 90s 忙时零死信测试**：同一主私聊连续投递两个长耗时请求并在前台持有租约 90s 期间插入新用户消息，断言 2 个 `executor` 子代理并发运行、`job_queue` 零 `dead_letter`、`user_message_id` 序列锚定零串台且零重复执行。
- **乱序完成与前缀测试**。区分新端任务提示和旧端完成唤醒。每个上下文在同一纪元内比较 `tools_sha`、`system_sha` 和 `prompt_cache_key`。不同上下文允许不同缓存键。
- **定向操控、审批续跑与孤儿第 3 次失败测试**：验证 `CheckSubagent`（单查/全列）、`MessageSubagent` 与用户定向输入步间即时生效、审批通过后 `Task(resume)` 复用同一 `task_id` 与 `context_sessions(scope='subagent')`、`StopSubagent(all: true)` 与单任务停止完整释放租约及 `turnCancel`，以及孤儿第 3 次失败必触发完成唤醒。
- **资源并发测试**。同时冷启动两项文件工作，恢复后检查两份结果。验证跨 Worker 同桌面与同文件写入互斥，不同资源可并行，取消和连接中断后可继续。
- **支线生命周期与兼容**。验证消息入队、历史、审批、记忆失效、删除、交接、旧客户端事件可见性与服务端路由一致性。
- **重试与竞争**。验证长运行持续续租与失去令牌后的安全恢复。快捷交办和正常发送交错时不得吞入输入或重复派发。覆盖同时领取、旧令牌、重复创建与补充、输入和终态并发、停止与回调并发、同一批准多次提交、拒绝与过期、断线重连、新老客户端各自的结果投递。

### 7.3 端到端测试（复用主目录常驻调试服务实机业务验收）

代码完成后执行 `bash "$(git rev-parse --git-common-dir)/local-scripts/sync-preview.sh"` 增量合流至主目录 `local/preview`，直接复用用户手动启动并常驻的主目录 `8985`（后端）与 `5175`（前端）服务执行端到端真实业务验收（严禁 AI 另起前后端服务；具体输入与预期证据矩阵见 [docs/README.md](./docs/README.md)）：

- 桌面端/Web 端在主私聊未发草稿保留状态下：连续交办两项真实后台工作并在前台继续日常问答、在右栏「活动」页点开并行任务详情同时发送定向纠偏指令、新建并切换临时会话触发卡片审批、关闭隐藏后在移动端重开、删除运行中临时会话，以及收起右侧栏使用顶栏兜底切换。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 | 对应实施任务 | 业务场景 |
| --- | --- | --- | --- | --- |
| `requirements.md` 需求 1 | `design.md` §2.1、§2.3.1、§3.2.2 | PG17 双长任务 + 前台追问并发集成测试；主私聊实机连续交办验收 | 1.2、1.3、1.5、3.1、3.2 | S1、S2、S8 |
| `requirements.md` 需求 2 | `design.md` §2.3.1、§5.3、§6.2 | PG17 90 秒占用、乱序领取、忙时重排、旧令牌失效与检查点重放 | 1.2、1.5、3.1、3.2 | S2、S9 |
| `requirements.md` 需求 3 | `design.md` §2.3.2、§3.2.1、§3.3.1、§3.3.2、§4.2.1 | PG17 `CheckSubagent`/`MessageSubagent`/`Task(resume)`/`StopSubagent(all)`、审批续跑与孤儿 3 次失败唤醒测试 | 1.1、1.3、1.5、2.1、2.3、2.4、3.1、3.2 | S3、S4、S6、S8、S9 |
| `requirements.md` 需求 4 | `design.md` §2.3.3、§5.1 | 任务目录隔离、归档完整性与共享资源互斥测试 | 1.4、1.5、3.1、3.2 | S1、S9 |
| `requirements.md` 需求 5 | `design.md` §2.1、§2.3.4、§3.3.3、§4.2.2、§6.5 | PG17 临时会话独立上下文、共享记忆、关闭重开与运行中 关联数据删除测试 | 1.1、1.3、2.1、2.3、2.4、2.5、3.1、3.2 | S4、S5、S6 |
| `requirements.md` 需求 6 | `design.md` §3.1、§3.1.1、§3.2.2、§3.3.4 | `chat-drafts.ts` 单测、`npx tsc --noEmit`、桌面/Web「活动」面板与顶栏折叠兜底实机验收 | 2.2、2.3、2.5、3.2 | S3、S5、S7、S8、S10 |
| `requirements.md` 需求 7 | `design.md` §3.1、§3.1.1、§3.3.3、§3.3.4 | `flutter analyze`、移动端详情页与顶栏切换验收、跨端 `events` 未读同步与旧端兼容验证 | 2.1、2.2、2.4、2.5、3.1、3.2 | S3、S5、S6、S7、S8、S10 |
| `requirements.md` 需求 8 | `design.md` §1.3、§2.3.4、§6.4、§6.6 | `scripts/check-tool-contracts.mjs`、`spec004_2_prefix_and_parity`、记忆遗忘穿透、企业模型门控与 Spec 011 交接隔离测试 | 1.1、1.2、1.3、2.1、3.1、3.2 | S2、S5、S7 |

## 8. 风险与待确认项

### 8.1 风险

- 共用容器无法隔离任意命令的全局副作用。全局安装与未知写入按 §2.3.3 串行，已经改变环境的步骤不能盲目重试。
- 前台工具调用无法在任意时刻中断。应尽量在长操作开始前完成委派，并在已开始的单步返回后再移交。资源不足时显示排队。
- 分批部署先执行兼容旧数据的增量迁移，再升级读写端与 Worker，最后开放创建入口。旧行 `task_id` 保持空。回退时先停新建并排空新增工作，保留能识别新频道的服务版本与数据，不能直接让不识别新类型的旧 Worker 消费其唤醒。

### 8.2 待确认项

1. **临时会话默认产品语义确认（当前按拟定默认假设规划）**：
   - 默认同一所有者、独立消息历史、共享长期记忆、关闭可重开且无自动过期。删除不等于遗忘。产品负责人如决定改为无痕会话，需重审记忆读写、日志和删除边界，不能仅调整界面名称。
2. **「并行任务」区块已完成条目的默认展示条数**：
   - 初始显示全部活跃和未查看任务，最近已查看结果折叠在历史中。记录面板实际可用高度与用户切换成本后再确定默认条数。
