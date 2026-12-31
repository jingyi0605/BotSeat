# 任务清单 - 企业空间桌面端协作界面（人话版）

状态：IN_PROGRESS

## 这份文档是干什么的

让人快速知道：先做什么、后做什么、每一步改什么、怎么判断真的完成。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住（必须写清卡在哪里）
- `IN_REVIEW`：已有结果，等复核
- `DONE`：已完成并已回写状态
- `CANCELLED`：取消（必须写原因）

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每做完一个任务必须立刻更新这里。

## 追踪矩阵

| 任务 | 需求 | 设计 | 对账条目 | 状态 |
| --- | --- | --- | --- | --- |
| 1.1 | 全部 | §5、docs/api.md | `FP-079`～`FP-081` | DONE |
| 1.2 | 5 | §4.1 | `FP-081` | DONE |
| 1.3 | 8 | §4.2 | `FP-080` | DONE |
| 2.1 | 1、9 | §2.2、§2.3、§5 | `FP-079`～`FP-081` | DONE |
| 2.2 | 1 | §2.1 | `FP-079` | DONE |
| 3.1 | 2 | §3.1 | `FP-079` | DONE |
| 3.2 | 3 | §3.2 | `FP-079` | DONE |
| 3.3 | 4 | §3.3 | `FP-079` | DONE |
| 4.1 | 5 | §3.4 | `FP-081` | DONE |
| 4.2 | 6 | §3.5 | `FP-081` | DONE |
| 4.3 | 7 | §3.6 | `FP-081` | DONE |
| 5.1 | 8 | §3.7 | `FP-080` | DONE |
| 6.1 | NFR 3 | §6 | 全部 | DONE |
| 6.2 | 10 | §6 | 全部 | BLOCKED |
| 6.3 | 10 | §6 | 全部 | DONE |
| 6.4 | 全部 | §6 | 全部 | DONE |

---

## 阶段 1：接口核对与服务端补缺

- [x] 1.1 接口核对与形状记录
  - 状态：DONE
  - 这一步到底做什么：逐个核对 `/api/enterprise/collab|templates|skills/*` 的请求体与真实响应形状（含 `snake_case` 记录），写进 `docs/api.md`；核对 Spec 010.1 的企业插件边界并记入 `docs/README.md`。
  - 做完你能看到什么：`docs/api.md` 每个接口一行：方法、路径、请求字段、响应字段、错误码。
  - 先依赖什么：无
  - 开始前先看：`crates/botseat-server/src/enterprise/*.rs`、`../011-企业空间接入与原Hub兼容/docs/hub-protocol-contract.md`
  - 主要改哪里：`specs/011.1-…/docs/api.md`
  - 这一步先不做什么：不改代码。
  - 怎么算完成：接口清单与路由表 `mount_enterprise_routes` 一一对应。
  - 怎么验证：对照 `crates/botseat-server/src/enterprise/mod.rs`
  - 对应需求：全部
  - 对应设计：§5

- [x] 1.2 服务端：模板预检接口
  - 状态：DONE
  - 这一步到底做什么：新增 `POST /api/enterprise/templates/{id}/preflight`，只做 Hub 实例化检查与预检，不产生任何实体。
  - 做完你能看到什么：个人空间 `403`；企业空间返回 `allowed/passed/reason/policyVersion`；Hub 拒绝时仍 `200`。
  - 先依赖什么：1.1
  - 开始前先看：`template_routes.rs` 的 `post_import_bot_template`、`post_instantiate_outcome_template`
  - 主要改哪里：`crates/botseat-server/src/enterprise/template_routes.rs`、`enterprise/mod.rs`、`tests/blackbox/spec011_1_enterprise_desktop_e2e.rs`、`crates/botseat-daemon/Cargo.toml`
  - 这一步先不做什么：不改既有两个实例化接口的行为。
  - 怎么算完成：测试证明预检后无本地机器人/Outcome/资产/事件新增。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-daemon --test spec011_1_enterprise_desktop_e2e`
  - 对应需求：需求 5
  - 对应设计：§4.1

- [x] 1.3 服务端：接收方交接状态接口
  - 状态：DONE
  - 这一步到底做什么：新增仓储方法与 `GET /api/enterprise/handover/incoming`。
  - 做完你能看到什么：目标所有者能看到自己接手的交接阶段；他人的交接不可见；个人空间 `403`。
  - 先依赖什么：1.1
  - 开始前先看：`spec011_handover.rs` 的 `stage_import`/`activate_staged`，`0001_init.sql` 表 78
  - 主要改哪里：`crates/botseat-db/src/repos/spec011_handover.rs`、`crates/botseat-server/src/enterprise/handover_routes.rs`、`enterprise/mod.rs`、同一黑盒测试文件
  - 这一步先不做什么：不新增表与迁移，不暴露 `bundle_sha256`。
  - 怎么算完成：使用既有两阶段流程造出 `staged`→`activated` 数据，接口分别返回对应阶段，且第三个用户看不到。
  - 怎么验证：同 1.2
  - 对应需求：需求 8
  - 对应设计：§4.2

## 阶段 2：前端基础与入口

- [x] 2.1 请求层、企业客户端、类型、错误映射、词条
  - 状态：DONE
  - 这一步到底做什么：给 `HttpWorkspaceApi` 增加 `requestJson`/`requestRaw`；实现 `features/enterprise/{client,types,shared}.ts（错误映射在 `shared.tsx` 的 `errorText`）` 与 `i18n/enterprise.ts`。
  - 做完你能看到什么：所有企业接口有类型化方法；`snake_case`/`camelCase` 记录都能规范化；缺字段不抛错。
  - 先依赖什么：1.1
  - 开始前先看：`api-client.ts` 中 `normalizePluginItem` 等规范化写法；`i18n/voice.ts` 的双语结构
  - 主要改哪里：`apps/desktop/src/lib/api-client.ts`、`apps/desktop/src/features/enterprise/`、`apps/desktop/src/i18n/enterprise.ts`
  - 这一步先不做什么：不写面板；不改 `demo-adapter.ts`。
  - 怎么算完成：`tsc` 通过；客户端规范化单测与词条对称测试通过。
  - 怎么验证：`cd apps/desktop && npx tsc --noEmit -p . && npx vitest run src/test/enterprise-client.test.ts`
  - 对应需求：需求 1、9
  - 对应设计：§2.2、§2.3、§5

- [x] 2.2 入口、门禁、徽标与模态外壳
  - 状态：DONE
  - 这一步到底做什么：账号菜单“企业协作”（仅企业空间）、`EnterpriseCenterModal`、暂停条、`useEnterpriseBadge`、`workspace` store 的 `enterpriseEventSeq`。
  - 做完你能看到什么：企业空间有入口和徽标；个人空间没有且无请求。
  - 先依赖什么：2.1
  - 开始前先看：`WorkspaceShell.tsx` 账号菜单与 `PluginCenterModal` 挂载处；`stores/workspace.ts` 的 `goalEventSeq`
  - 主要改哪里：`WorkspaceShell.tsx`、`stores/workspace.ts`、`features/enterprise/EnterpriseCenterModal.tsx`、`useEnterpriseBadge.ts`
  - 这一步先不做什么：不改插件中心。
  - 怎么算完成：组件测试覆盖个人/企业/暂停三种空间状态。
  - 怎么验证：`npx vitest run src/test/enterprise-shell.test.tsx`
  - 对应需求：需求 1
  - 对应设计：§2.1

## 阶段 3：协作界面

- [x] 3.1 委派面板
  - 状态：DONE
  - 这一步到底做什么：委派列表、卡片、新建对话框与操作矩阵（接受/收窄/拒绝/撤销/进度/交付/验收/打回/转派）。
  - 做完你能看到什么：收到与发出两个视图，状态正确驱动可用动作；验收带乐观锁。
  - 先依赖什么：2.2
  - 开始前先看：`design.md` §3.1 操作矩阵；`collab_routes.rs` 各 handler 的状态校验
  - 主要改哪里：`features/enterprise/DelegationsPanel.tsx`、`DelegationCard.tsx`、`NewDelegationDialog.tsx`
  - 这一步先不做什么：不做 Outcome 内联委派入口。
  - 怎么算完成：每种方向/状态组合的可用动作与矩阵一致；违规与过期错误展示正确。
  - 怎么验证：`npx vitest run src/test/enterprise-delegations.test.tsx`
  - 对应需求：需求 2
  - 对应设计：§3.1

- [x] 3.2 同事目录与企业频道
  - 状态：DONE
  - 这一步到底做什么：目录搜索与委派入口、频道列表/同步/发消息。
  - 做完你能看到什么：访客不可委派；不渲染任何 bot 字段；只读频道禁用发送。
  - 先依赖什么：3.1
  - 开始前先看：`design.md` §3.2
  - 主要改哪里：`DirectoryPanel.tsx`、`ChannelsPanel.tsx`
  - 这一步先不做什么：不把频道消息写入本地聊天。
  - 怎么算完成：测试覆盖访客禁用、bot 字段不出现、只读频道、消息追加。
  - 怎么验证：`npx vitest run src/test/enterprise-directory-channels-rules.test.tsx`
  - 对应需求：需求 3
  - 对应设计：§3.2

- [x] 3.3 自动接单规则
  - 状态：DONE
  - 这一步到底做什么：规则列表、新建/编辑/启停/删除，策略禁用提示。
  - 做完你能看到什么：风险上限固定为低；`403 enterprise_auto_accept_disabled` 提示且表单保留。
  - 先依赖什么：3.1
  - 开始前先看：`design.md` §3.3；`upsert_auto_accept_rule_inner`
  - 主要改哪里：`AutoAcceptPanel.tsx`
  - 这一步先不做什么：不提供非低风险选项。
  - 怎么算完成：测试覆盖创建、停用、删除与策略禁用。
  - 怎么验证：`npx vitest run src/test/enterprise-directory-channels-rules.test.tsx`
  - 对应需求：需求 4
  - 对应设计：§3.3

## 阶段 4：模板与企业技能

- [x] 4.1 模板中心
  - 状态：DONE
  - 这一步到底做什么：目录、详情、预检、角色模板创建机器人、工作流模板重授权实例化、来源记录与重新授权。
  - 做完你能看到什么：预检未通过不能实例化；缺重授权项禁用提交；路径含 `..` 被前端拦截。
  - 先依赖什么：1.2、2.2
  - 开始前先看：`design.md` §3.4；`template_routes.rs`
  - 主要改哪里：`TemplateCenterPanel.tsx`
  - 这一步先不做什么：不做模板版本对比。
  - 怎么算完成：测试覆盖两种实例化与预检失败路径。
  - 怎么验证：`npx vitest run src/test/enterprise-templates.test.tsx`
  - 对应需求：需求 5
  - 对应设计：§3.4

- [x] 4.2 提交审核、我的提交与知识文件
  - 状态：DONE
  - 这一步到底做什么：三步向导、预览失效机制、白名单门禁、我的提交、知识文件上传与带 SHA 校验的下载。
  - 做完你能看到什么：有阻断项或预览过期时无法提交；SHA 不一致不保存。
  - 先依赖什么：2.2
  - 开始前先看：`design.md` §3.5；`template_sanitizer.rs`
  - 主要改哪里：`SubmissionPanel.tsx`
  - 这一步先不做什么：不在前端复制脱敏规则。
  - 怎么算完成：测试覆盖阻断、编辑后失效、提交成功、上传下载。
  - 怎么验证：`npx vitest run src/test/enterprise-submissions.test.tsx`
  - 对应需求：需求 6
  - 对应设计：§3.5

- [x] 4.3 企业技能
  - 状态：DONE
  - 这一步到底做什么：目录、已安装、安装位置选择、卸载确认、同步策略。
  - 做完你能看到什么：安装后出现在已安装；错误码文案正确。
  - 先依赖什么：2.2
  - 开始前先看：`design.md` §3.6
  - 主要改哪里：`SkillsPanel.tsx`
  - 这一步先不做什么：不改技能页（Bot 技能管理）。
  - 怎么算完成：测试覆盖安装到工作区/机器人、卸载、SHA 不一致与未授权。
  - 怎么验证：`npx vitest run src/test/enterprise-skills-handover.test.tsx`
  - 对应需求：需求 7
  - 对应设计：§3.6

## 阶段 5：交接状态

- [x] 5.1 接收人交接状态面板
  - 状态：DONE
  - 这一步到底做什么：展示交接阶段、生效后的私聊入口、最小交接清单续接。
  - 做完你能看到什么：待激活显示“暂不可用”；生效显示“归你独占”；空态正常。
  - 先依赖什么：1.3、2.2
  - 开始前先看：`design.md` §3.7
  - 主要改哪里：`HandoverPanel.tsx`
  - 这一步先不做什么：不提供发起或审批交接。
  - 怎么算完成：测试覆盖各阶段与续接。
  - 怎么验证：`npx vitest run src/test/enterprise-skills-handover.test.tsx`
  - 对应需求：需求 8
  - 对应设计：§3.7

## 阶段 6：验收与复核

- [x] 6.1 自动化质量门禁
  - 状态：DONE（2026-12-29 在 `feat/hub-protocol-and-spec011-alignment` 复验全绿：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny` 与全部 5 套企业 PG17 黑盒 15/15 均通过，详见 `docs/acceptance-result.md` §7）
  - 这一步到底做什么：运行格式化、Clippy、前端类型与测试、PG17 黑盒，并把真实输出写入 `docs/acceptance-result.md`。
  - 做完你能看到什么：全部通过的真实命令与结果摘要。
  - 先依赖什么：阶段 1～5
  - 开始前先看：`AGENTS.md`「Rust 工程与依赖纪律」「数据库测试」
  - 主要改哪里：`docs/acceptance-result.md`
  - 这一步先不做什么：不引入新依赖。
  - 怎么算完成：命令全部通过；失败项如实记录并修复。
  - 怎么验证：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`bash scripts/test-db.sh -p botseat-daemon --test spec011_1_enterprise_desktop_e2e --test spec011_enterprise_e2e`、`cd apps/desktop && npx tsc --noEmit -p . && npx vitest run`
  - 对应需求：NFR 3
  - 对应设计：§6

- [ ] 6.2 真实 Hub 双账号验收
  - 状态：BLOCKED（用户明确选择标记为 BLOCKED：未提供测试 Hub 地址、两个员工账号与可访问方式；解除条件见 `docs/acceptance-result.md` §5）
  - 这一步到底做什么：员工 A、B 在桌面端完成委派往返、模板实例化、技能安装与卸载，逐项记录。
  - 做完你能看到什么：`docs/acceptance-result.md` 每项有时间、账号代号（脱敏）、结果与证据。
  - 先依赖什么：6.1
  - 开始前先看：`docs/acceptance-checklist.md`
  - 主要改哪里：`docs/acceptance-result.md`
  - 这一步先不做什么：不用 Mock 结果冒充真实通过；不记录密钥。
  - 怎么算完成：清单每项为“通过 / 失败 / 未验证”之一。
  - 怎么验证：桌面端实操 + 脱敏截图/日志
  - 对应需求：需求 10
  - 对应设计：§6

- [x] 6.3 更新对账矩阵
  - 状态：DONE
  - 这一步到底做什么：更新 `FP-079`、`FP-080`、`FP-081` 的说明、验证与状态，如实标注真实 Hub 未验证项。
  - 做完你能看到什么：矩阵三行含本 Spec 的界面能力与验收状态。
  - 先依赖什么：6.1
  - 开始前先看：`specs/001-…/docs/feature-parity-matrix.md`
  - 主要改哪里：`specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不改其它行。
  - 怎么算完成：三行已更新；未真实验证的不得标为已验证。
  - 怎么验证：diff 仅含三行
  - 对应需求：需求 10
  - 对应设计：§6

- [x] 6.4 独立复核与整改（最多 2 轮）
  - 状态：DONE
  - 这一步到底做什么：由独立 Agent 对照需求逐条复核代码与验收记录，整改后再复核，最多 2 轮；不得自行宣布 Spec 结束。
  - 做完你能看到什么：复核结论写入 `docs/acceptance-result.md` §复核。
  - 先依赖什么：6.1
  - 开始前先看：`requirements.md`、`design.md`、`docs/acceptance-result.md`
  - 主要改哪里：整改涉及文件
  - 这一步先不做什么：复核者不修改代码。
  - 怎么算完成：2 轮内无遗留阻断项；仍有的缺口如实记录。
  - 怎么验证：复核报告
  - 对应需求：全部
  - 对应设计：§6

## 对话委派

对应[需求](requirements.md#对话委派补充2026-年-12-月-31-日)和[设计](design.md#对话委派)的同编号条目。

- [x] C1 主机器人目录和收发件工具，检查工具契约与权限隔离
  - 状态：DONE
- [x] C2 私聊草案、确认、执行和桌面入口，检查卡片和重放保护
  - 状态：DONE
- [ ] C3 收件提醒、回归、独立复核和真实双实例联调
  - 状态：BLOCKED
  - 收件通知、临时 PG17 回归和两轮独立复核已完成。尚缺真实 Hub 双账号与两个员工实例的桌面验收，见[验收记录](docs/acceptance-result.md#对话委派回归)。
- [x] C4 私聊 `#` 选择同事、固定搜索框、拼音检索、部门和职务展示、机器人实例状态指示、同名区分及本轮接收人绑定，完成组件与实例回归
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C5 在同事前展示双向委派，复用委派卡片按状态快捷处理；新建、进展和交付采用单文本框
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C6 优化对话委派卡片、同事头像标签和接收人选择，核对状态、身份与确认操作
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C7 输入框内联展示委派和同事，核对光标、编辑、草稿与发送绑定
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C8 用户消息气泡复用行内同事和委派标签，覆盖发送中、已发送及重新打开会话
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C9 压缩对话委派卡片，保留完整确认信息并精简操作栏
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C10 仅重名同岗时显示确认卡接收人尾号，支持原位编辑待发送文案、恢复原文和确认时原子保存
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C11 精简待确认卡操作区，仅在文案变更后显示恢复原文
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
- [x] C12 精简新建委派选项，新发出的人工委派不限制转派次数，已发出的委派保留原有约束
  - 状态：DONE
  - 对应[验收记录](docs/acceptance-result.md#对话委派回归)，真实双实例联调仍由 C3 跟踪。
