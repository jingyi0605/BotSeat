# 任务清单 - Bot 身份记忆、群聊接力、统筹群与日程（人话版）

状态：Ready for Review

## 这份文档是干什么的

这份任务清单把 `Spec 005`（`FP-026` ～ `FP-037`）拆成 5 个可落地施工的阶段，方便任何接手的人一眼看懂：

- 先做什么、后做什么
- 每一块到底改哪些 Rust Crate 文件
- 做完后能看到什么实际效果
- 怎么用自动化测试把并发、权限和协议边界彻底锁死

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
- 每做完一个任务，必须立刻更新这里并同步更新 `Spec 001/docs/feature-parity-matrix.md`

---

## 阶段 1：Bot 生命周期、身份认知、分层记忆与共享技能（`FP-026`、`FP-027`、`FP-029`）

- [x] 1.1 实现 Bot 生命周期管理、独占守卫与角色模板分享卡
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 写好 `BotRecipe` 解析与 25 个企业敏感/模型字段递归清洗规则，并在 `botseat-db` 与 `botseat-server` 落地 Bot 创建/编辑/归档/删除、头像安全响应头、单所有者 + 纪元守卫、企业禁改模型（`403`）以及 `bot-template` 安装卡接口。
  - 做完你能看到什么：用户能完整管理自己的专属 Bot、分享与安装角色模板；非所有者或企业改模型请求会被直接拦截；企业模板导入导出自动剥干净所有模型和凭据字段。
  - 先依赖什么：`Spec 002`（`bots` 表与守卫基座）、`Spec 004`（认证会话与路由基座）
  - 开始前先看：
    - `requirements.md` 需求 1（`FP-026`）
    - `design.md` §3.2.1「`BotRecipe`」、§3.3.1、§4.1、§6.1
    - `docs/api-and-tools.md` §1.1
  - 主要改哪里：
    - `crates/botseat-core/src/bot/{mod.rs,recipe.rs}`
    - `crates/botseat-db/src/repos/spec005_bots.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
  - 这一步先不做什么：不做离职交接两阶段协议（归属 `Spec 011`），不做桌面端界面。
  - 怎么算完成：
    1. Bot CRUD、头像、归档/停止、`POST /api/v0/bots/:id/retry`（兼容 `/api/bots/:id/retry`）、`bot_todo_items`、`busy-bots` 与模板卡路由全部跑通
    2. 企业空间改 `model` 返回 `403 enterprise_model_managed_by_hub`，非所有者返回明确越权错误
    3. 角色模板企业清洗单测覆盖全部 25 个禁用字段
  - 怎么验证：
    - `cargo test -p botseat-core bot::recipe`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage1_bot_memory_skills`
  - 对应需求：`requirements.md` 需求 1（`FP-026`）/ 验收 1.1 ～ 1.5
  - 对应设计：`design.md` §3.2.1、§3.3.1、§4.1、§6.1

- [x] 1.2 实现 Bot 身份认知修订、分层独立记忆、变更快照与每日自动整理
  - 状态：DONE
  - 这一步到底做什么：落地唯一的 `setIdentity` 写入入口（仅前台私聊允许 `UpdateProfile` 写 `identity`/`identity_append`，保留 50 条修订、基线补录与无全文 `identity-changed` 时间线事件）；落地 `memory_facts` 作用域/层级/可见性隔离、独立表 `memory_revisions`（按 `scope` 独立递增版本计数，删空记忆仍保版本号）、`RetireMemory`/`ListMemory` 动态工具、统一事务 `withMemoryChange`（30 条常规快照 + 7 天整理前快照 + `forget` 全快照彻底抹除）以及基于 `memory_curations` 租约与服务端硬护栏的每日整理调度器。
  - 做完你能看到什么：机器人在私聊能更新身份并留下可对比恢复的历史，群聊和后台自动被拒；所有者能增删改查记忆、对比恢复快照，且永久删除后快照里干干净净不留残影；每天 03:00 自动整理不超配额、不动所有者手写的记忆。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2（`FP-027`）
    - `design.md` §2.3.1、§3.2.2、§4.1、§6.2
    - `docs/api-and-tools.md` §1.1、§2
  - 主要改哪里：
    - `crates/botseat-core/src/bot/identity.rs`、`crates/botseat-core/src/memory/{mod.rs,curation_guard.rs}`
    - `crates/botseat-db/src/repos/spec005_memory.rs`
    - `crates/botseat-server/src/spec005/{bots.rs,internal_tools.rs}`
    - `crates/botseat-worker/src/spec005/{curation.rs,executor.rs}`
  - 这一步先不做什么：不做共享用户记忆（`user` 作用域）的快照恢复界面，不引入到期字段。
  - 怎么算完成：
    1. 身份认知前台私聊可写、后台/群聊/子代理返回 `refused:`、50 条裁剪与基线补录生效
    2. 记忆变更同回合合并、30 常规 + 7 天整理前快照隔离、永久删除全快照抹除、`memory.changed` 事件触发
    3. 每日整理租约互斥、无变化跳过、20%/30 条退役与 10 条写入上限及禁动 `owner` 事实硬拦截生效
  - 怎么验证：
    - `cargo test -p botseat-core memory`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage1_bot_memory_skills`
  - 对应需求：`requirements.md` 需求 2（`FP-027`）/ 验收 2.1 ～ 2.7
  - 对应设计：`design.md` §2.3.1、§3.2.2、§4.1、§6.2

- [x] 1.3 实现共享技能库、Bot 私有技能与插件只读技能目录
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-db` 与 `botseat-server` 实现 `saved_skills` 的增删改查与 `SKILL.md` 导入解析，利用 `(COALESCE(bot_id, zero_uuid), slug)` 防止同名重复，区分跨 Bot 共享技能、Bot 私有技能与插件只读技能，并提供稳定排序的并行技能目录加载器供系统提示词和子代理复用。
  - 做完你能看到什么：新建一条共享技能后所有 Bot 立即可见，插件技能受只读保护不被误改，同批提示词拼装顺序完全稳定（利于缓存命中）。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 4（`FP-029`）
    - `design.md` §2.2、§3.3.1、§4.1
  - 主要改哪里：
    - `crates/botseat-db/src/repos/spec005_skills.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-worker/src/spec005/{skills_catalog.rs,prompt_context.rs}`
  - 这一步先不做什么：不做插件包解压与市场同步（归属 `Spec 010`）。
  - 怎么算完成：
    1. 共享/私有/插件技能 CRUD、唯一索引去重与只读保护全部生效
    2. 提示词技能目录并行加载且多次输出顺序 100% 确定
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage1_bot_memory_skills`
  - 对应需求：`requirements.md` 需求 4（`FP-029`）/ 验收 4.1 ～ 4.4
  - 对应设计：`design.md` §2.2、§3.3.1、§4.1

### 阶段检查

- [x] 1.4 阶段 1 检查点（Bot、身份、记忆与技能稳固）
  - 状态：DONE
  - 这一步到底做什么：把阶段 1 的 Bot、身份认知、分层记忆、快照整理与技能库全量回归跑一遍，确认底座无漏洞再做对话与卡片层。
  - 做完你能看到什么：`FP-026`、`FP-027`、`FP-029` 的核心单测与 PG17 集成测试全绿。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：`requirements.md` 需求 1/2/4、`design.md` §6.1、§6.2
  - 主要改哪里：本阶段相关测试与缺陷修复
  - 这一步先不做什么：不提前写群聊或日程代码。
  - 怎么算完成：
    1. 阶段 1 全部单测、集成测试与 `cargo clippy` 零告警通过
    2. 无跨表或安全边界遗留缺陷
  - 怎么验证：
    - `cargo clippy --workspace --all-targets -- -D warnings && bash scripts/test-db.sh -p botseat-server --test spec005_stage1_bot_memory_skills`
  - 对应需求：`requirements.md` 需求 1、2、4（`FP-026`、`FP-027`、`FP-029`）
  - 对应设计：`design.md` §2.3.1、§3.2.1、§3.2.2、§6.1、§6.2

---

## 阶段 2：私聊文本直出、长对话压缩与富交互卡片（`FP-028`、`FP-030`、`FP-031`、`FP-032`）

- [x] 2.1 实现长对话上下文自动压缩与归档引擎
  - 状态：DONE
  - 这一步到底做什么：基于 `context_sessions` 和 `run_items (kind = compaction)` 实现 Token 估算、可配压缩阈值（50–95%，默认 90%，私聊文本直出统一后台压缩阈值）、压缩摘要生成与 `compaction_epoch` 递增、提示词快照更新，以及对旧工具消息与新直出正文混合历史的无损续写与失败回退。
  - 做完你能看到什么：超长会话自动压缩继续顺滑对话，原始 `channel_messages` 聊天记录一条不少，压缩异常时不会把会话状态搞坏。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 3（`FP-028`）
    - `design.md` §2.2、§4.1
  - 主要改哪里：
    - `crates/botseat-core/src/chat/compaction.rs`
    - `crates/botseat-db/src/repos/spec005_chat.rs`
    - `crates/botseat-worker/src/spec005/compaction.rs`
  - 这一步先不做什么：不写具体 LLM 厂商 HTTP 适配（复用 `Spec 008` 推理接口）。
  - 怎么算完成：
    1. 达到阈值自动触发压缩并记录 `compactions` JSONB 与 `run_items`
    2. 混合历史续写无损，失败时原 `compaction_epoch` 完整保留
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`
  - 对应需求：`requirements.md` 需求 3（`FP-028`）/ 验收 3.1 ～ 3.4
  - 对应设计：`design.md` §2.2、§4.1

- [x] 2.2 实现私聊文本直出、流式预览、静默回复净化与基础聊天接口
  - 状态：DONE
  - 这一步到底做什么：实现 `ReplyPreviewBroker`（`GET /api/v0/channels/:id/reply-preview`，上限 8,000 字符）与私聊 `directTextReply` 合成落库/异常撤回/最多 3 次补发规则；在 `botseat-core` 完整落地 `silent-reply`（中英文哨兵与括号自言自语净化及流式前缀暂缓）；补齐分页历史、上下文窗口、`GET /api/v0/conversations/:id` 与 `POST /api/v0/conversations/:id/messages`（兼容 `/api/conversations/:id`）、`channel_notifications` 联动已读回执、回应、分支列表与停止、静音、隐藏和消息交付状态查询接口。
  - 做完你能看到什么：私聊回复首个文字增量 `< 50 ms` 推到预览接口，遇到停止或报错自动撤回不留半截话，`NO_REPLY` 和括号自言自语不会漏发给用户，分页/已读/分支/停止全通。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 5（`FP-030`）
    - `design.md` §2.3.2、§3.3.2、§4.1
    - `docs/api-and-tools.md` §1.2
  - 主要改哪里：
    - `crates/botseat-core/src/chat/silent_reply.rs`
    - `crates/botseat-db/src/repos/spec005_chat.rs`
    - `crates/botseat-server/src/spec005/{reply_preview.rs,channels.rs,internal_tools.rs}`
  - 这一步先不做什么：不做前端气泡动画和 VNC 画面代理。
  - 怎么算完成：
    1. `silent-reply` 中英文哨兵/括号注释/前置剔除/流式暂缓单测全覆盖
    2. 文本直出分片、去重、停止撤回与 3 次补发回放通过
    3. 历史分页、上下文窗口、已读回执、分支与交付查询接口全部通过集成测试
  - 怎么验证：
    - `cargo test -p botseat-core chat::silent_reply`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
  - 对应需求：`requirements.md` 需求 5（`FP-030`）/ 验收 5.1 ～ 5.4
  - 对应设计：`design.md` §2.3.2、§3.3.2、§4.1

- [x] 2.3 实现提问卡片原子生命周期、用户表单卡片与敏感凭据安全输入卡
  - 状态：DONE
  - 这一步到底做什么：用按频道咨询锁落地提问卡片全生命周期（同作用域单活跃、普通消息自动 `moved-on`、新卡取代 `superseded`、跳过 `dismissed`、显式回答 `answered`、锁内幂等复检防重复发消息误关新卡）；实现 `user-forms` 1–8 字段强校验、人→宿主直填透传、状态白名单回执 `UserFormReceipt` 与 `RemapUserFormTargets`；实现 `process-secrets` 环境变量名校验与长期命名复合主键 `(owner_key, name)`（支持 `protected` 标志）AEAD 密文存库。
  - 做完你能看到什么：无论多端怎么并发抢答、跳过、发消息或重发，提问卡永远只落唯一终态不乱唤醒；用户填表单和密钥时，明文绝不进消息表、事件流、日志或模型上下文。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 6（`FP-031`）
    - `design.md` §2.3.2、§3.2.3、§4.2.1、§6.3、§6.5
    - `docs/api-and-tools.md` §1.2、§2
  - 主要改哪里：
    - `crates/botseat-core/src/chat/{question.rs,user_forms.rs,process_secrets.rs}`
    - `crates/botseat-db/src/repos/spec005_chat.rs`
    - `crates/botseat-server/src/spec005/{channels.rs,internal_tools.rs}`
  - 这一步先不做什么：不做客户端动画特效与浏览器底层 DOM 填充驱动（驱动归属 `Spec 007`）。
  - 怎么算完成：
    1. 16 组 5 路并发竞态（重复答/跳过/重发消息/旧 nonce/分支隔离/回滚）PG17 集成测试全绿
    2. 表单值与凭据原文在消息表、事件表、日志与模型输入中断言零出现
  - 怎么验证：
    - `cargo test -p botseat-core chat::`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
  - 对应需求：`requirements.md` 需求 6（`FP-031`）/ 验收 6.1 ～ 6.5
  - 对应设计：`design.md` §2.3.2、§3.2.3、§4.2.1、§6.3、§6.5

- [x] 2.4 实现富媒体与地图地点卡片（`presentation`）及插件地点/路线引用解析
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 实现 `presentation` v1（`markdown`/`place_map`/`ranked_media_list`）全量结构、坐标/GeoJSON 顺序、路线 leg 连续性与 HTTPS 校验及纯文本降级生成器；在服务端实现插件工具 JSON 结果的地点/路线抽取索引（仅索引插件 JSON 结构防文本注入）与投递前 24 小时索引回填（含 ~3 秒异步重试），并限定仅 `bot_dm` 允许投递。
  - 做完你能看到什么：Bot 用简短 ID 就能发出带实测路线和图文排行的互动地图卡片，Agent 自己的备注可覆盖索引文案，通知和旧端自动显示清晰文本摘要，伪造或缺失 ID 会被果断拒收。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 7（`FP-032`）
    - `design.md` §2.3.2、§3.2.3
    - `docs/api-and-tools.md` §2
  - 主要改哪里：
    - `crates/botseat-core/src/chat/presentation.rs`
    - `crates/botseat-db/src/repos/spec005_chat.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不做 MapLibre/Apple MapKit 前端渲染（归属 `Spec 012`/`Spec 014`）及地图插件本身（归属 `Spec 010`）。
  - 怎么算完成：
    1. 50 地点/20 区块/20,000 顶点/坐标顺序/无凭据 HTTPS 校验单测全绿
    2. 插件结果索引抽取、24h 回填与 3 秒重试集成测试通过，群聊/外部渠道拒绝卡片投递
  - 怎么验证：
    - `cargo test -p botseat-core chat::presentation`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
  - 对应需求：`requirements.md` 需求 7（`FP-032`）/ 验收 7.1 ～ 7.3
  - 对应设计：`design.md` §2.3.2、§3.2.3

### 阶段检查

- [x] 2.5 阶段 2 检查点（私聊直出、压缩与全套交互卡片稳固）
  - 状态：DONE
  - 这一步到底做什么：联跑阶段 2 全部私聊直出、压缩、提问卡竞态、表单/凭据安全与地图卡片测试，确认单聊主链路滴水不漏。
  - 做完你能看到什么：`FP-028`、`FP-030`、`FP-031`、`FP-032` 测试全绿且零明文泄露。
  - 先依赖什么：2.1、2.2、2.3、2.4
  - 开始前先看：`requirements.md` 需求 3/5/6/7、`design.md` §6.3、§6.5
  - 主要改哪里：本阶段测试与收口修复
  - 这一步先不做什么：不提前写例行任务或 CalDAV。
  - 怎么算完成：
    1. 阶段 2 所有单测、竞态测试与安全断言 100% 通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage2_chat_and_cards`
  - 对应需求：`requirements.md` 需求 3、5、6、7（`FP-028`、`FP-030`、`FP-031`、`FP-032`）
  - 对应设计：`design.md` §2.3.2、§3.2.3、§4.2.1、§6.3、§6.5

---

## 阶段 3：多 Bot 群聊接力、统筹群、群任务看板与子代理（`FP-033`、`FP-034`、`FP-035`）

- [x] 3.1 实现多 Bot 群聊接力引擎、`bot_run_leases(bot_id, scope)` 作用域并行租约与 `agent_dm` / A2A 协作
  - 状态：DONE
  - 这一步到底做什么：实现群聊创建/资料/成员管理（接力群上限 6）、`channel_rounds` 与 `channel_deliveries` 接力队列、`@提及` 路由、手动停止轮次（`POST /api/v0/channels/:id/round/stop` + `channel.round.stopped`）、按复合主键 `(bot_id, scope)` 设计的 `bot_run_leases` 运行租约（`foreground`/`outcome:<id>`/`outcome-thread:<id>`/`automation:<id>` 同作用域互斥、跨作用域合法并行，含心跳续租与过期回收）以及同所有者 Bot 间点对点协作（`SendToAgent` → `channels (kind = agent_dm)`）。
  - 做完你能看到什么：多个 Bot 在群里按序接力不抢话，同一个 Bot 的前台对话互斥串行而后台 Outcome/例行任务作用域可合法并行，随时可点停止立即刹车。
  - 先依赖什么：2.5
  - 开始前先看：
    - `requirements.md` 需求 8（`FP-033`）
    - `design.md` §2.3.3、§3.3.2、§4.1、§6.4
    - `docs/api-and-tools.md` §1.2、§2
  - 主要改哪里：
    - `crates/botseat-core/src/group/routing.rs`
    - `crates/botseat-db/src/repos/{spec005_groups.rs,runtime.rs}`
    - `crates/botseat-worker/src/spec005/{relay.rs,executor.rs}`
    - `crates/botseat-server/src/spec005/channels.rs`
  - 这一步先不做什么：不做跨员工企业委派（归属 `Spec 011`）。
  - 怎么算完成：
    1. 接力群 6 人上限、`@提及` 路由、轮次停止与 `channel.delivery.completed`/`channel.round.stopped` 事件正常
    2. 多协程同 `(bot_id, scope)` 抢租约互斥、跨不同 `scope`（如 `foreground` 与 `outcome:<id>` / `automation:<id>`）并发获取成功
    3. `SendToAgent` 创建/复用 `agent_dm` 并留存双方运行关联记录
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage3_groups_and_subagents`
  - 对应需求：`requirements.md` 需求 8（`FP-033`）/ 验收 8.1 ～ 8.4
  - 对应设计：`design.md` §2.3.3、§3.3.2、§4.1、§6.4

- [x] 3.2 实现群任务看板（`group_tasks`）状态机、咨询锁与每轮快照注入
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 编写 `GroupTask` 纯状态机、权限校验、工作前认领门禁（`requiresGroupTaskClaim`）与受限快照渲染（≤40 行、标题 ≤120 字符、总长 ≤6,000 字符、防注入声明）；在 `botseat-db` 用按群咨询锁落地单调 `number`、物理列 `group_tasks.revision` 乐观锁、独立表 `group_task_requests`（`request_id TEXT PK` 全局唯一幂等）、1 层子任务（父下 ≤30、群活跃 ≤100）、重名去重、原子认领互斥、取消级联、成员移出/归档自动释放；在服务端暴露 4 个 Bot 工具及所有者查看/释放/取消接口。
  - 做完你能看到什么：群里多个 Bot 再也不会撞车重做同一件事，谁先认领归谁，成员被踢出群后名下任务自动回到可认领，用户也能在看板里随时释放或取消卡死任务。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 9（`FP-034` 验收 9.5、9.6）
    - `design.md` §3.2.4、§4.2.2、§6.4
    - `docs/api-and-tools.md` §1.2、§2
  - 主要改哪里：
    - `crates/botseat-core/src/group/tasks.rs`
    - `crates/botseat-db/src/repos/spec005_groups.rs`
    - `crates/botseat-server/src/spec005/{channels.rs,internal_tools.rs}`
  - 这一步先不做什么：不做任务间依赖排程和移动端看板 UI。
  - 怎么算完成：
    1. 群任务状态机与权限矩阵 `proptest` 全绿
    2. 并发双 Bot 抢认同一任务恰好 1 成功，成员移出/Bot 归档同事务释放未结束任务
    3. 所有者 `release`/`cancel` 带 `expectedRevision` 冲突返回 `409` 并触发 `channel.group_tasks.changed`
  - 怎么验证：
    - `cargo test -p botseat-core group::tasks`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage3_groups_and_subagents`
  - 对应需求：`requirements.md` 需求 9（`FP-034`）/ 验收 9.5、9.6
  - 对应设计：`design.md` §3.2.4、§4.2.2、§6.4

- [x] 3.3 实现统筹群模式（24 人、管理员派活、并行栅栏、群 Goal 与群共享记忆）
  - 状态：DONE
  - 这一步到底做什么：扩展 `channels` 统筹群模式（`group_mode = coordinated`，成员上限 24，`channels.metadata` 存管理员/`wakePolicy`/`coordinationMemory`）、实现 `PATCH /api/v0/channels/:id/coordination` 与 `resolveCoordinatedResponderIds`（`chief_first`/`all_turns`/`@`/`@all`/新消息 supersede）、落地普通回复 `visible` 不唤醒机制、实现 5 个统筹工具权限分层与并行派活栅栏汇总（含成员未回报自动标 `blocked` 及 `summaryWokenAt` 原子单次唤醒）、以及 `group_goals` 阶段验收（发布独立命名空间 `group_goal.updated` / `group_goal.progress.updated` 事件）与群共享记忆 ambient 注入。
  - 做完你能看到什么：24 人大群里由管理员 Bot 设目标、并行分派多个成员同时干活，普通发言不回声刷屏，所有成员干完（或异常未回报被记为阻塞）后管理员恰好被唤醒一次做总验收和汇总。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 9（`FP-034` 验收 9.1 ～ 9.4）
    - `design.md` §2.3.3、§3.2.4、§4.2.3、§6.4
    - `docs/api-and-tools.md` §1.2、§2
  - 主要改哪里：
    - `crates/botseat-core/src/group/coordination.rs`
    - `crates/botseat-db/src/repos/spec005_groups.rs`
    - `crates/botseat-worker/src/spec005/{relay.rs,prompt_context.rs}`
    - `crates/botseat-server/src/spec005/{channels.rs,internal_tools.rs}`
  - 这一步先不做什么：不做全局跨群超级管理员，不改旧 `relay` 群既有行为。
  - 怎么算完成：
    1. 模式路由（`chief_first`/`all_turns`/`@`/`@all`/`visible` 不唤醒）与 24 人上限测试全绿
    2. 并行派活栅栏在并发回报与成员漏回报场景下均精准唤醒管理员 1 次
    3. `ReviewGroupStage` 缺证据/缺原因拒斥、全 `pass` 自动完结及普通成员工具面零管理员工具校验通过
  - 怎么验证：
    - `cargo test -p botseat-core group::coordination`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage3_groups_and_subagents`
  - 对应需求：`requirements.md` 需求 9（`FP-034`）/ 验收 9.1 ～ 9.4
  - 对应设计：`design.md` §2.3.3、§3.2.4、§4.2.3、§6.4

- [x] 3.4 实现子代理派发、父子工具强隔离、并发追踪与崩溃恢复
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 实现 5 类子代理类型规范化、80 字符标题提取、站点派发说明、按类型父子工具裁剪表（`parentOnlyToolsFor`）与 `<system_reminder>` 提醒生成；在 `botseat-db` 与 `botseat-worker` 实现 `subagents` 并发调度、`CheckSubagent`/`MessageSubagent`/`StopSubagent`、状态事件发布及重启后僵尸子代理对账恢复/收口。
  - 做完你能看到什么：主 Bot 可以并发派出多个子代理查资料或操作电脑，子代理绝无法越权私聊用户、改记忆或再派孙代理；服务中途崩溃重启后，卡住的子代理会自动恢复或收口通知主 Bot。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 10（`FP-035`）
    - `design.md` §2.3.4、§4.2.4、§6.5
    - `docs/api-and-tools.md` §2、§4
  - 主要改哪里：
    - `crates/botseat-core/src/subagent/dispatch.rs`
    - `crates/botseat-db/src/repos/spec005_groups.rs`
    - `crates/botseat-worker/src/spec005/{subagents.rs,relay.rs}`
  - 这一步先不做什么：不做虚拟电脑内部 CDP 驱动实现（归属 `Spec 007`）。
  - 怎么算完成：
    1. 5 类子代理工具隔离与 `<system_reminder>` 生成单测全覆盖
    2. 并发追踪、手动停止与模拟进程重启后僵尸子代理收口集成测试通过
  - 怎么验证：
    - `cargo test -p botseat-core subagent`
    - `bash scripts/test-db.sh -p botseat-worker --test spec005_worker_integration`
  - 对应需求：`requirements.md` 需求 10（`FP-035`）/ 验收 10.1 ～ 10.4
  - 对应设计：`design.md` §2.3.4、§4.2.4、§6.5

### 阶段检查

- [x] 3.5 阶段 3 检查点（多 Bot 群聊、统筹群与子代理稳固）
  - 状态：DONE
  - 这一步到底做什么：运行阶段 3 全套接力、群任务并发认领、统筹群并行栅栏与子代理崩溃恢复测试。
  - 做完你能看到什么：`FP-033`、`FP-034`、`FP-035` 全链路打通且零并发脏写。
  - 先依赖什么：3.1、3.2、3.3、3.4
  - 开始前先看：`requirements.md` 需求 8/9/10、`design.md` §6.4、§6.5
  - 主要改哪里：本阶段测试与缺陷修复
  - 这一步先不做什么：不提前写例行任务或 CalDAV。
  - 怎么算完成：
    1. 阶段 3 全部单测与 PG17 并发集成测试 100% 通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage3_groups_and_subagents`
  - 对应需求：`requirements.md` 需求 8、9、10（`FP-033`、`FP-034`、`FP-035`）
  - 对应设计：`design.md` §2.3.3、§2.3.4、§4.2.2、§4.2.3、§6.4、§6.5

---

## 阶段 4：例行任务、Automation Webhooks、日程视图与 CalDAV 双向同步（`FP-036`、`FP-037`）

- [x] 4.1 实现例行任务调度引擎（`cron`/`interval`/`event`）与 Automation Webhooks
  - 状态：DONE
  - 这一步到底做什么：基于 `routines`、`routine_revisions`、`routine_executions`、`automation_webhooks`、`automation_results` 和 PG `job_queue`，落地 Bot 级与群级例行任务完整 CRUD、乐观锁、暂停/恢复/立即试跑（`202`）、时区感知 `cron`（最多 8 条 schedule、最小间隔 ≥ 5 分钟）、`interval`（≥ 300s）、第三方签名 Webhook 与专属通用 Bearer Webhook 鉴权入站（`POST /api/v0/automation-hooks/:id`，完整兼容外部已配置 `/api/automation-hooks/*`），以及公网回调 URL 即时刷新与连通性探测。
  - 做完你能看到什么：按时区定时、定间隔或外部 Webhook 都能精准唤醒指定 Bot 或群聊执行例行任务，多协程下零重复触发，Webhook 密钥只通过专用详情接口给所有者复制，绝不泄进聊天记录。
  - 先依赖什么：3.5
  - 开始前先看：
    - `requirements.md` 需求 11（`FP-036`）
    - `design.md` §2.3.4、§3.3.3、§4.1、§4.2.4
    - `docs/api-and-tools.md` §1.3
  - 主要改哪里：
    - `crates/botseat-core/src/routine/schedule.rs`
    - `crates/botseat-db/src/repos/spec005_routines.rs`
    - `crates/botseat-worker/src/spec005/{routines.rs,executor.rs}`
    - `crates/botseat-server/src/spec005/routines.rs`
  - 这一步先不做什么：不做具体外部插件轮询实现（由 `Spec 010` 接入事件源接口）。
  - 怎么算完成：
    1. Cron 时区/间隔限制、`pause`/`resume`/`test`、企业禁覆写模型（`403 enterprise_model_managed_by_hub`）测试全绿
    2. 并发触发 `dedupe_key` 零重复，通用 Webhook 仅唤醒所属单条 Routine，`/api/automation-hooks/*` 回调完全兼容，公网 URL 变更免重启生效
  - 怎么验证：
    - `cargo test -p botseat-core routine`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage4_routines_and_calendar`
  - 对应需求：`requirements.md` 需求 11（`FP-036`）/ 验收 11.1 ～ 11.4
  - 对应设计：`design.md` §2.3.4、§3.3.3、§4.1、§4.2.4

- [x] 4.2 实现统一日程聚合、外部日历只读叠加与只读 ICS 订阅流
  - 状态：DONE
  - 这一步到底做什么：实现 `ScheduleService` 聚合 10 类 `TimeItem`（单来源异常独立降级）、只读外部日历查询（`/api/v0/schedule/external*`），以及 `calendar_feeds` 令牌管理（创建/列表/轮换/撤销）和免登录只读 `GET /calendar/feed/<43字符令牌>.ics`（`-30d .. +180d` 窗口、排除 `external_event`/`group_task`、RFC 5545 渲染、限流 429）。
  - 做完你能看到什么：客户端能一站拉取全部日程并叠加只读外部日历，生成的 ICS 订阅链接可直接丢进 Google 日历或系统日历订阅，轮换或撤销立刻生效。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 12（`FP-037` 验收 12.1、12.2）
    - `design.md` §2.3.5、§3.3.3
    - `docs/api-and-tools.md` §1.3、§3
  - 主要改哪里：
    - `crates/botseat-core/src/calendar/{time_item.rs,icalendar.rs}`
    - `crates/botseat-db/src/repos/spec005_calendar.rs`
    - `crates/botseat-server/src/spec005/calendar.rs`
  - 这一步先不做什么：不做 Google 日历双向写回。
  - 怎么算完成：
    1. `GET /api/v0/schedule` 全部筛选参数与单源降级测试通过
    2. ICS 渲染 75 字节折行/转义往返、`no-store`/`no-referrer` 与限流 429 验证通过
  - 怎么验证：
    - `cargo test -p botseat-core calendar::icalendar`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage4_routines_and_calendar`
  - 对应需求：`requirements.md` 需求 12（`FP-037`）/ 验收 12.1、12.2
  - 对应设计：`design.md` §2.3.5、§3.3.3

- [x] 4.3 实现 CalDAV 同步账号管理、标准 CalDAV 协议层与双向回写引擎
  - 状态：DONE
  - 这一步到底做什么：基于 `calendar_sync_accounts`（CalDAV 服务端账号表，`username UNIQUE` + `secret_hash` + `resources`/`client_props` JSONB 存单条 ≤ 16 KiB 客户端附属属性）实现同步账号 CRUD/轮换/上限 20/`/api/v0/calendar/capabilities`；实现完整 CalDAV 协议端点（`/.well-known/caldav`、`/caldav/*`、`OPTIONS`/`PROPFIND`/`REPORT`/`GET`/`HEAD`/`PUT`/`DELETE`）、等耗时 HTTP Basic 认证（`auth_mode = disabled` 仍强制认证）、三维限流（600/20/10）、16 字节 SHA-256 ETag 与集合 CTag（5 秒同账号缓存）、超 1,000 条截断头 `X-BotSeat-Truncated: true`，以及严格按回写映射表执行的改时间/改标题/新建待办/删除/完成、`If-Match` `412` 冲突处理与 `outcome.schedule.changed` 审计事件。
  - 做完你能看到什么：在 Apple 日历、Thunderbird 或 DAVx5 添加账号后即可双向同步——拖动待办/排期立刻回写 BotSeat，新建事件变成所有者待办且绝不误唤醒 Bot，只读类型和 `RRULE` 被体面拦截，提醒闹钟等客户端附属属性原样保留且不污染业务数据。
  - 先依赖什么：4.2
  - 开始前先看：
    - `requirements.md` 需求 12（`FP-037` 验收 12.3 ～ 12.5）
    - `design.md` §2.3.5、§3.2.5、§3.3.3、§5.2、§6.6
    - `docs/api-and-tools.md` §1.3、§3
  - 主要改哪里：
    - `crates/botseat-core/src/calendar/{writeback.rs,caldav_xml.rs}`
    - `crates/botseat-db/src/repos/spec005_calendar.rs`
    - `crates/botseat-server/src/spec005/{calendar.rs,caldav.rs}`
  - 这一步先不做什么：不做 `RRULE`、`ATTENDEE`/`ORGANIZER`、`sync-collection`（RFC 6578）和 `.mobileconfig` 生成。
  - 怎么算完成：
    1. CalDAV 发现、`PROPFIND`/`REPORT`、等耗时认证、三维限流、ETag/CTag 缓存与写失效全测通过
    2. 全量回写映射表（改期/改标题/新建幂等/删除/完成/`412` 冲突/省略 `ETag`/夏令时全天零漂移/附属属性账号隔离）集成测试 100% 通过
  - 怎么验证：
    - `cargo test -p botseat-core calendar::writeback`
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage4_routines_and_calendar`
  - 对应需求：`requirements.md` 需求 12（`FP-037`）/ 验收 12.3 ～ 12.5
  - 对应设计：`design.md` §2.3.5、§3.2.5、§3.3.3、§5.2、§6.6

### 阶段检查

- [x] 4.4 阶段 4 检查点（例行任务、Webhook 与日程/CalDAV 稳固）
  - 状态：DONE
  - 这一步到底做什么：联跑阶段 4 全部例行任务调度、Webhook 验签、ICS 订阅与 CalDAV 双向回写协议套件。
  - 做完你能看到什么：`FP-036`、`FP-037` 全套后端能力稳定通过验证。
  - 先依赖什么：4.1、4.2、4.3
  - 开始前先看：`requirements.md` 需求 11/12、`design.md` §6.6
  - 主要改哪里：本阶段测试与收口修复
  - 这一步先不做什么：不新增超出范围的外部日历协议。
  - 怎么算完成：
    1. 阶段 4 全部单测与 PG17 集成测试 100% 通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec005_stage4_routines_and_calendar`
  - 对应需求：`requirements.md` 需求 11、12（`FP-036`、`FP-037`）
  - 对应设计：`design.md` §2.3.4、§2.3.5、§3.2.5、§3.3.3、§6.6

---

## 阶段 5：黑盒对拍、性能验证与最终验收

- [x] 5.1 编写并执行 `Spec 005` 全量语言无关黑盒与并发压测套件
  - 状态：DONE
  - 这一步到底做什么：把 12 项能力串成真实 HTTP/SSE/CalDAV 黑盒场景（Bot 独占与模板清洗、身份修订与记忆永久抹除、混合历史压缩、文本直出延迟与异常撤回、提问卡 16 组并发竞态、表单/凭据零明文断言、地图引用解析、6 人接力与 24 人统筹群并行栅栏、群任务并发抢认、子代理崩溃对账、Cron/Webhook 防重、Apple 日历/DAVx5 协议流回放），核对全部性能指标与安全红线。
  - 做完你能看到什么：一份覆盖 `FP-026` ～ `FP-037` 每一项的绿灯自动化黑盒报告与性能实测数据（直出预览 `< 50 ms`、100 任务看板 `< 100 ms`、CalDAV CTag `< 1 s`、1,000 记忆快照 `< 300 ms`）。
  - 先依赖什么：4.4
  - 开始前先看：`requirements.md` 全部需求与非功能需求、`design.md` §6、§7
  - 主要改哪里：
    - `crates/botseat-core/tests/spec005_proptest.rs`
    - `crates/botseat-server/tests/spec005_stage{1_bot_memory_skills,2_chat_and_cards,3_groups_and_subagents,4_routines_and_calendar}.rs`
    - `crates/botseat-worker/tests/spec005_worker_integration.rs`
  - 这一步先不做什么：不跳过任何竞态或安全断言测试。
  - 怎么算完成：
    1. `FP-026` ～ `FP-037` 对应黑盒测试 100% 通过
    2. 非功能需求性能阈值与全部 6 条正确性属性均通过验证
  - 怎么验证：
    - `cargo test -p botseat-core --all-targets && bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker -p botseat-daemon --all-targets`
  - 对应需求：`requirements.md` 需求 1 ～ 12 及非功能需求 1 ～ 4（`FP-026` ～ `FP-037`）
  - 对应设计：`design.md` §6、§7

### 最终检查

- [x] 5.2 Spec 005 最终验收检查点
  - 状态：DONE
  - 复核与验收记录：第 2 轮独立只读复核裁决 **`Go`**（0 P0 / 0 P1）；`BotRunExecutor` 异步端口与 `PromptContextAssembler` 契约已在双态集成测试中验证，真实 LLM/Agent 回合执行器接线及遗留 P2（无执行器退避不耗尽重试、用户表单 `pending -> final` 升级、频道移交成员清理等）统一纳入 Spec 007/008/011 衔接处理。
  - 这一步到底做什么：逐项核对 `Spec 005` 全部需求、设计章节、`Spec 002` 83 张 PG17 物理表一致性、全量 Bot 工具目录总表、事件主题与 `Spec 001` 功能对账总表，确认达到交付标准并回写状态。
  - 做完你能看到什么：`FP-026` ～ `FP-037` 全部回填 `DONE`，`cargo clippy`、`cargo deny check` 与全量临时 PG17 测试全部绿灯。
  - 先依赖什么：5.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`、`docs/api-and-tools.md`
  - 主要改哪里：回写本 `tasks.md` 与 `Spec 001/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 12 项功能需求与 `FP-026` ～ `FP-037` 100% 双向追踪闭合
    2. 全部 6 条正确性属性与并发/安全/CalDAV 测试全绿
    3. 后续对接 `Spec 006`/`Spec 007`/`Spec 011`/`Spec 012`/`Spec 014` 的接口无任何冲突或悬空项
  - 怎么验证：
    - `cargo clippy --workspace --all-targets -- -D warnings && cargo deny check && bash scripts/test-db.sh`
  - 对应需求：`requirements.md` 全部需求（`FP-026` ～ `FP-037`）
  - 对应设计：`design.md` 全文
