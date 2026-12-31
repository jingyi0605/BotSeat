# 任务清单 - 项目空间主机器人跨实例群聊协作（实例侧）（人话版）

状态：IN_PROGRESS

关联文档：[需求文档](requirements.md) · [设计文档](design.md) · Hub 主规格：`Spec 014 - 项目空间主机器人跨实例群聊协作`

## 这份文档是干什么的

把 Hub Spec 014 涉及外层 `botseat-rs` 仓库的工作拆成三个阶段：先交付 `botseat-hub-protocol` 公共协议契约（供 Hub 与实例共同依赖），再在后续迭代中落地实例侧 `ProjectChatBridge`、主机器人工具、上下文用量头和桌面端界面，最后配合 Hub 完成端到端验收与独立复核。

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

## 阶段 1：公共协议契约（对应 Hub Spec 014 任务 2.1）

- [x] 1.1 `botseat-hub-protocol` 新增项目空间与项目群公共契约
  - 状态：DONE
  - 这一步到底做什么：新增 `project.rs` 强类型 DTO（`ProjectSeatStatus`、`ProjectSeat`、`ProjectSummary`、`ProjectMessage`、`MentionTarget`、`PairRoundInfo`、`SeatAuthorizationRequest`、`PostProjectMessageRequest`、`AssignProjectTaskRequest`、`SubmitProjectDeliverableRequest`、`ReviewProjectDeliverableRequest`、`ReportPrimaryBotRequest`），补充 `headers.rs` 三个项目请求头、`paths.rs` Hub 项目接口路径常量/构造器、`errors.rs` 错误码以及 `collab.rs` 四个 `project.*` 事件变体；同步更新 `botseat-server` 穷举匹配使其安全忽略新事件。
  - 做完你能看到什么：Hub 与员工实例拥有同一套可编译、带 JSON Schema 与单元测试覆盖的项目群线协议契约。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §3.2「数据结构」、§3.3「接口契约」、§5.1「错误类型」
    - Hub Spec 014 `design.md` §3.2.8、§3.3.2、§3.3.3、§2.3.3、§2.3.6
  - 主要改哪里：
    - `crates/botseat-hub-protocol/src/project.rs`（新）
    - `crates/botseat-hub-protocol/src/{lib.rs,headers.rs,paths.rs,errors.rs,collab.rs}`
    - `crates/botseat-server/src/enterprise/collab_routes.rs`
  - 这一步先不做什么：不实现实例侧项目群桥接、不新增工具、不改桌面端、不执行 `sync-preview.sh`。
  - 怎么算完成：
    1. 全部契约类型 serde 往返、事件解析与 `JsonSchema` 单元测试通过
    2. `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test -p botseat-hub-protocol`、`cargo build --workspace` 全部通过
  - 怎么验证：
    - `cargo fmt --check`
    - `cargo clippy --workspace --all-targets -- -D warnings`
    - `cargo test -p botseat-hub-protocol`
    - `cargo build --workspace`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1 ～ 1.3；非功能需求 1 / 验收 1.1
  - 对应设计：`design.md` §2.3.1、§3.2、§3.3、§5.1、§6.1

---

## 阶段 2：实例侧与桌面端实现（对应 Hub Spec 014 任务 4.1 ～ 4.6）

- [x] 2.1 `ProjectChatBridge`：Hub 项目群 ↔ 本地频道（对应 Hub Spec 014 任务 4.1）
  - 状态：DONE
  - 这一步到底做什么：处理 `project.*` 入站事件，建立/更新本地 `enterprise_channel` 项目群频道（唯一本地成员为主机器人），按 `hubMessageId` 去重写入、按序号推进游标并支持断档补拉；仅被显式 `@` 且非自身消息时为主机器人入队回合；主机器人回复与真人发言转发至 Hub。
  - 做完你能看到什么：Hub 项目群消息实时同步到员工实例，主机器人只在被 `@` 时回应。
  - 先依赖什么：1.1、Hub Spec 014 阶段 2 完成
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §2.3.2、§6.2
    - `crates/botseat-server/src/enterprise/collab_routes.rs`
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/project_routes.rs`（新）
    - `crates/botseat-server/src/enterprise/{collab_routes.rs,mod.rs}`
    - `crates/botseat-db/src/repos/spec011_collab.rs`
  - 这一步先不做什么：不做项目群工具，不改桌面端。
  - 怎么算完成：
    1. 未被 `@` 的消息零回合
    2. 断连恢复后按 `afterSequence` 补拉不丢不重
  - 怎么验证：
    - 外层 PG17 集成测试（`bash scripts/test-db.sh`）
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1 ～ 2.3；非功能需求 2 / 验收 2.1
  - 对应设计：`design.md` §2.3.2、§6.2

- [x] 2.2 主机器人项目群工具（Tier 3）与实例内协调引导（对应 Hub Spec 014 任务 4.2）
  - 状态：DONE
  - 这一步到底做什么：在 `tool_contracts.json` 新增默认 Tier 3 的 `ListProjectSeats`、`AssignProjectTask`、`SubmitProjectDeliverable`、`ReviewProjectDeliverable`，实现仅主机器人可调用的服务端路由；在静态托管技能中加入实例内协调与 5 轮收敛引导；当 `pairRound.final == true` 时在回合尾部附静态提示（不进 Layer 0/1）。
  - 做完你能看到什么：主机器人可在项目群派单、交付、验收，非主机器人调用返回 `primary_bot_required`。
  - 先依赖什么：2.1
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `requirements.md` 需求 3
    - `design.md` §2.2、§6.2
  - 主要改哪里：
    - `crates/botseat-core/assets/tool_contracts.json`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-core/assets/managed_skills.json`
  - 这一步先不做什么：不提升工具层级，不向 Layer 0/1 注入动态字段。
  - 怎么算完成：
    1. `scripts/check-tool-contracts.mjs` 通过
    2. 服务端路由 Parity 与跨轮前缀稳定性 PG17 测试通过
  - 怎么验证：
    - `spec004_2_tools_and_scheduling` 与 `spec004_2_prefix_and_parity` 测试
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1 ～ 3.3；非功能需求 1 / 验收 1.2
  - 对应设计：`design.md` §2.2、§6.2

- [x] 2.3 项目上下文传递、用量头与主机器人变更上报（对应 Hub Spec 014 任务 4.3）
  - 状态：DONE
  - 这一步到底做什么：项目群回合及派生实例内子任务传递 `projectId`，模型网关请求附带 `x-botseat-project-id` 与 `x-botseat-bot-id`；主机器人变更时调用 `PUT /api/v1/internal/instances/{instanceId}/primary-bot`。
  - 做完你能看到什么：项目内模型调用准确归集到 Hub 项目用量并受项目预算约束，主机器人更换后席位回到待授权。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.2、§3.3.1
  - 主要改哪里：
    - `crates/botseat-worker/src/model_provider.rs`
    - `crates/botseat-worker/src/spec005/internal_tool_bridge.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
  - 这一步先不做什么：不改个人空间模型调用逻辑。
  - 怎么算完成：
    1. 项目回合及子任务模型请求均携带 `x-botseat-project-id` 与 `x-botseat-bot-id`
    2. 主机器人变更触发上报
  - 怎么验证：
    - 单元测试 + 联调台账核查
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1 ～ 4.2
  - 对应设计：`design.md` §2.3.2、§3.3.1

- [x] 2.4 桌面端：机器人列表中的项目群（对应 Hub Spec 014 任务 4.4）
  - 状态：DONE
  - 这一步到底做什么：机器人列表展示项目群条目（图标、名称、未读数），会话视图区分真人 / 主机器人 / 系统消息并渲染任务卡、成果卡与决策请求卡，输入框支持 `@` 项目席位与真人，未授权时顶部提示去授权。
  - 做完你能看到什么：员工在桌面端像看群聊一样实时查看主机器人协作和交付成果。
  - 先依赖什么：2.1、2.2
  - 开始前先看：
    - `requirements.md` 需求 5 / 验收 5.1
    - `apps/desktop/src/app/showcase/`
  - 主要改哪里：
    - `apps/desktop/src/app/WorkspaceShell.tsx`
    - `apps/desktop/src/features/enterprise/`
    - `apps/desktop/src/i18n/enterprise.ts`
  - 这一步先不做什么：不做统一入口页与 `ProjectPicker`。
  - 怎么算完成：
    1. 项目群条目与普通机器人、本地群聊视觉可区分
    2. `@` 选择器只列出当前项目席位与真人参与者
  - 怎么验证：
    - 桌面端单测 + `sync-preview.sh` 后实机走查
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1
  - 对应设计：`design.md` §2.2

- [x] 2.5 桌面端：「项目空间与对外协作」统一入口与项目选择器（对应 Hub Spec 014 任务 4.5）
  - 状态：DONE
  - 这一步到底做什么：新建统一入口页 `ProjectSpacesCenter`（列出全部参与项目、席位授权开关、待处理任务数并整合自动接受规则面板），新建 `ProjectPicker` 替换“发起委派”“自动接受规则”“模板中心”中所有手填项目 UUID 的输入框。
  - 做完你能看到什么：员工在一个页面集中管理项目席位授权，客户端不再出现手填项目 UUID。
  - 先依赖什么：2.4
  - 开始前先看：
    - `requirements.md` 需求 5 / 验收 5.2、5.3
  - 主要改哪里：
    - `apps/desktop/src/features/enterprise/{ProjectSpacesCenter,ProjectPicker}.tsx`（新）
    - `apps/desktop/src/features/enterprise/{NewDelegationDialog,DelegationCard,AutoAcceptPanel,TemplateCenterPanel}.tsx`
  - 这一步先不做什么：不改 Hub 管理端。
  - 怎么算完成：
    1. 授权开关切换后 Hub 席位状态即时刷新
    2. 桌面端不再存在手填项目 UUID 输入框
  - 怎么验证：
    - 桌面端单测 + 实机走查
  - 对应需求：`requirements.md` 需求 5 / 验收 5.2、5.3
  - 对应设计：`design.md` §2.2

### 阶段检查

- [ ] 2.6 实例侧与桌面端阶段检查点（对应 Hub Spec 014 任务 4.6）
  - 状态：IN_PROGRESS（已完成第一轮及第二轮独立复核整改：第一轮补齐员工按项目只读用量代理与桌面端展示、修复项目群首次回填游标与向后翻页/增量追加、以事务级预标记 `clientRequestId` + 频道顾问锁消除回复转发竞态重复行、兼容 `WORKSPACE_ADMIN` 展示；第二轮修复 `ProjectChatView` 尾部刷新前向分页追平与卡片回看合并、`handle_inbound_project_event` 首次推送游标为 0 时省略 `afterSequence` 拉取尾部并多页前向补拉且区间限定缓存读取防止断层、将 4 个项目协作工具 `tool_contracts.json` 中 `projectId` 移出 `required`；本地 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`check-tool-contracts.mjs`、PG17 集成测试与桌面端 `typecheck`/`vitest` 已全部通过；`sync-preview.sh` 与远端数字员工容器热更新待父 Agent / 用户确认后执行）
  - 这一步到底做什么：跑全量 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、相关 PG17 与桌面端测试；执行 `sync-preview.sh` 同步到主目录 `local/preview`；主动询问用户是否热更新远端数字员工容器。
  - 做完你能看到什么：实例侧与桌面端达到双仓端到端验收条件。
  - 先依赖什么：2.1 ～ 2.5
  - 开始前先看：`AGENTS.md`
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不擅自启动服务或热更新容器。
  - 怎么算完成：
    1. 全部构建与测试通过并同步至 `local/preview`
  - 怎么验证：
    - 外层 CI 与本地预览检查
  - 对应需求：`requirements.md` 需求 2 ～ 5
  - 对应设计：`design.md` §7.2

---

## 阶段 3：双仓联调验收与独立复核

- [ ] 3.1 真实环境端到端验收与独立 Agent 复核
  - 状态：TODO
  - 这一步到底做什么：配合 Hub Spec 014 阶段 5 在真实 PG17 + 双 `botseat-daemon` + 桌面端完成主链路与异常场景验收，并委派独立 Agent 复核（最多 2 轮）后回写本 Spec 状态。
  - 做完你能看到什么：形成完整可复查的验收与复核记录。
  - 先依赖什么：2.6、Hub Spec 014 阶段 3 完成
  - 开始前先看：`requirements.md` 成功定义、`design.md` §7.3
  - 主要改哪里：本 Spec `docs/` 与状态回写
  - 这一步先不做什么：不追加新需求。
  - 怎么算完成：
    1. 主链路与异常场景全部验收通过且无阻断复核项
  - 怎么验证：
    - 端到端实机回放 + 独立 Agent 复核
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
