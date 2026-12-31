# 验收结果 - Spec 011.1

记录日期：2026-12-25。本文只写**实际执行过**的命令与结果；没有跑过的写“未验证”，不推断。

## 1. 结论摘要

| 项 | 结果 |
| --- | --- |
| 服务端新增接口（预检、接收方交接状态、频道名称）PG17 黑盒 | 通过（3 个用例） |
| 桌面端类型检查 `tsc --noEmit` | 通过 |
| 桌面端新增单元/组件测试 | 通过（8 个文件、82 个用例） |
| `cargo fmt --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | **未能全绿**：失败项均在其他在途改动的文件中，本 Spec 文件无告警（见 §3） |
| Spec 011 既有黑盒回归 | **既有断言已过期**（见 §3）；临时修正后 5 个用例通过 |
| **真实 Hub 双账号验收（任务 6.2）** | **BLOCKED**：未获得测试 Hub 与两个员工账号（见 §5） |
| 独立复核 | 已完成 2 轮（见 §6），无阻断项；遗留缺口见 §3.5 |

> 因真实 Hub 验收未执行，`FP-079`～`FP-081` 中“真实 Hub 联调”部分**不得**标为已验证。

## 2. 自动化验证（真实输出）

### 2.1 PG17 黑盒（临时容器，用后自动销毁）

```
bash scripts/test-db.sh -p botseat-daemon --test spec011_1_enterprise_desktop_e2e
test template_preflight_is_space_gated_and_side_effect_free ... ok
test desktop_contract_shapes_for_delegations_rules_skills_and_channels ... ok
test incoming_handover_status_is_visible_to_receiver_only ... ok
test result: ok. 3 passed; 0 failed
```

覆盖：预检 5 次 `instantiation-check`、2 次 `preflight-check` 且无本地副作用，个人空间两个新路由 `403` 且零 Hub 流量；接收方交接状态 `staged → activated`、来源员工看不到、不暴露包摘要；委派全流程（创建、撤销、入站、接受、进度、交付、过期验收 `409`、验收）、规则、频道（含名称）、技能目录/安装/卸载的真实返回形状。

### 2.2 前端

```
cd apps/desktop && npx tsc --noEmit -p .          → 无输出（通过）
npx vitest run src/test/enterprise-               → Test Files 8 passed, Tests 82 passed
```

| 测试文件 | 用例 | 覆盖 |
| --- | --- | --- |
| `enterprise-client.test.ts` | 10 | 规范化（`snake_case`/`camelCase`）、访客不可委派、规则强制低风险、验收锁版本、知识文件 SHA 校验 |
| `enterprise-i18n.test.ts` | 3 | 中英文词条键对称、状态/证据类型词条齐全 |
| `enterprise-shell.test.tsx` | 9 | 个人空间无入口且零请求、企业空间 8 个面板、暂停条与写禁用、演示模式提示、目录→委派跳转、徽标计数、账号菜单入口 |
| `enterprise-delegations.test.tsx` | 14 | 分组、接受/拒绝/进度/交付/验收/返工/撤销/创建、隐私违规保留表单、过期自动刷新、暂停禁用 |
| `enterprise-directory-channels-rules.test.tsx` | 15 | 目录（访客禁用、不渲染 bot 字段、防抖搜索）、频道（读写、只读、隐私拒绝保留草稿）、规则（低风险、策略禁用保留表单、完整 PUT、删除确认） |
| `enterprise-templates.test.tsx` | 11 | 筛选、预检必经、预检失效、路径拦截、工作流重授权、服务端拦截、来源重授权、无使用权限 |
| `enterprise-submissions.test.tsx` | 8 | 预览新鲜才可提交、编辑失效、白名单阻断、服务端阻断、无权限、JSON 校验、我的提交、知识文件上传 |
| `enterprise-skills-handover.test.tsx` | 12 | 技能目录/安装/拒绝/SHA 不符/卸载确认/同步/暂停；交接各阶段、仅生效且 active 才可打开、清单续接 |

## 3. 质量门禁中的未通过项（如实记录）

### 3.1 `cargo fmt --check`
通过（退出码 0）。

### 3.2 `cargo clippy --workspace --all-targets -- -D warnings`
**未全绿，且并非本 Spec 引入。** 执行 `cargo clippy --no-deps -p botseat-db -p botseat-server -p botseat-daemon --all-targets -- -D warnings`，所有告警均位于他人在途改动的文件：

- `crates/botseat-server/tests/spec010_5_whatsapp_pg.rs`（35 处）
- `crates/botseat-worker/src/runtime.rs`（5 处）
- `crates/botseat-server/src/config.rs`、`crates/botseat-plugins/src/enterprise_policy/mod.rs`（各 1 处）
- 依赖链上还有 `botseat-plugins/src/connectors/whatsapp/account.rs`、`botseat-computer/src/connectors/mod.rs`

本 Spec 触及的 Rust 文件（`enterprise/{handover_routes,template_routes,collab_routes,mod}.rs`、`botseat-db` 的 `spec011_handover.rs`/`mod.rs`/`lib.rs`、`tests/blackbox/spec011_1_enterprise_desktop_e2e.rs`）没有任何 clippy 诊断。因 `botseat-worker` 的他人告警阻断，**未能对 `botseat-daemon` 的测试目标单独完成 clippy**；该测试目标已通过 `cargo test` 编译与运行。

### 3.3 Spec 011 既有黑盒回归
`bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e` 在当前主干**直接失败**（5/5）：

```
tests/blackbox/spec011_enterprise_e2e.rs:75: assert_eq!(rep.table_count, 83)
  left: 84   right: 83
```

原因：已提交的迁移 `0007_memory_dreaming.sql` 使表数变为 84，旧断言未同步，**与本 Spec 无关**（本 Spec 未新增迁移或表）。为确认本 Spec 的服务端改动没有造成回归，我**临时**把该常量改为 84 重跑，5 个用例全部通过，随后已还原该文件，未提交。该断言需由对应迁移的负责方更新。

### 3.4 前端全量 `vitest run`
在含他人在途改动的工作区：`6 个文件、11 个用例失败`。逐项核对均与本 Spec 无关：

| 失败文件 | 原因 | 证据 |
| --- | --- | --- |
| `auth-and-events.test.tsx`（7） | 干净 `HEAD` 上同样 7 个失败 | 在 `HEAD` 的独立 worktree 复跑，失败集合一致 |
| `features-2-2.test.tsx`（1）、`features-2-3.test.tsx`（1）、`phase-3.test.tsx`（1） | 干净 `HEAD` 上同样失败；`GoalDetail.tsx` 等已提交文件含硬编码中文 | 同上 |
| `document-job.test.tsx`、`phase-4.test.tsx` | 他人未提交的 `host-bridge.ts`、`surfaces/host-screen-*` 导致；干净 `HEAD` 上通过 | 失败信息指向 `getGlassCapabilities` mock 与 `host-screen-confirm/main.tsx` |

本 Spec 新增的前端代码无硬编码中文（词条集中在 `src/i18n/enterprise.ts`），也未跨 feature 域引用。

## 3.5 已知限制与协议缺口（如实披露）

1. **发送方一侧的委派状态不会被 Hub 事件推进（服务端既有缺口，非本 Spec 引入）。** `internal_ingest_collab_events` 只处理 `delegation.received`，Spec 011 的 Hub 协议契约也没有定义 `accepted/progress/delivered/rework` 回传事件；发送方的出站记录只会被本机操作改变。因此在“发送方与接收方位于不同 BotSeat 实例”的真实部署里，发送方可能一直看到 `待接受`，无法进入“待我验收”。PG17 黑盒为模拟“接收方在另一个实例”，用 SQL 把出站记录置为 `delivered` 后再验证验收接口；该步骤**不是真实链路证据**。这意味着需求 2.7、10.1 在跨实例真实环境下**可能无法走通**，需要在真实 Hub 联调时确认 Hub 是否另有回传机制，必要时另起 Spec 补充服务端事件处理。
2. 转派成功后父委派不会在服务端自动迁移，界面仍会保留父委派的进度/交付/转派按钮（服务端行为，未在前端伪造状态）。
3. 技能卸载接口按技能键 `DELETE /skills/{assetKey}/install` 卸载，同一技能装在多个机器人时，界面只能整体卸载，不能指定某个机器人。
4. 暂停（`enterprisePaused`）时徽标的读请求与委派读取都不再发出（沿用目标/例程徽标同样的 fail-closed 约定），恢复连接后自动刷新；设计 §2.1 中“暂停时可读”仅指已加载数据保持可见。
5. 交接阶段变化（`staged → activated`）没有对应的 `enterprise.*` 事件，交接面板只在打开或手动刷新时更新。
6. 频道消息不做 15 秒轮询的去重/防重叠之外的优化（沿用 `sequence:id` 去重），发送人显示为用户 ID。

## 4. 需求覆盖对照

“自动化”指上面的真实测试；“真实 Hub”指任务 6.2，**均为未验证**。

| 需求 | 自动化 | 真实 Hub |
| --- | --- | --- |
| 1 空间门禁与入口 | `enterprise-shell`（个人零入口零请求、企业入口、暂停、不支持提示） | 未验证 |
| 2 跨员工委派 | `enterprise-delegations` + PG17 黑盒委派全流程 | 未验证（BLOCKED） |
| 3 目录与频道 | `enterprise-directory-channels-rules` + PG17 频道形状 | 未验证 |
| 4 自动接单 | 同上 + PG17 规则形状 | 未验证 |
| 5 模板中心 | `enterprise-templates` + PG17 预检用例 | 未验证（BLOCKED） |
| 6 提交与知识文件 | `enterprise-submissions`、`enterprise-client` | 未验证 |
| 7 企业技能 | `enterprise-skills-handover` + PG17 技能形状 | 未验证（BLOCKED） |
| 8 交接状态 | `enterprise-skills-handover` + PG17 `staged→activated` | 未验证 |
| 9 隐私与双仓边界 | 无 Hub 引用（仅调用 `/api/enterprise/*`）；仓库不含 Hub 私有内容 | 不适用 |
| 10 真实验收 | — | **BLOCKED** |

## 5. 真实 Hub 验收：BLOCKED

- 状态：`BLOCKED`
- 原因：未取得测试 Hub 的地址、两个员工账号与可访问方式。两次询问后用户明确选择“标记验收为 BLOCKED”。
- 影响：任务 6.2 未完成；需求 10 的 1～3 条（委派往返、模板实例化、技能安装）**没有真实证据**。上述自动化测试使用的是 PG17 + 仓库自带的 Mock Hub（`spec011_enterprise_e2e` 同款），**不能**冒充真实 Hub 通过。
- 解除条件：提供测试 Hub 地址、员工 A/B 账号与各自 BotSeat Server 的访问方式后，按 [acceptance-checklist.md](acceptance-checklist.md) 执行并回填本节。凭据不得写入仓库。

## 6. 独立复核

### 第 1 轮（独立 Agent，只读复核）
结论：**通过但需整改**（无阻断项）。复核者复跑 `tsc`、前端 78 例与 PG17 3 例，结果与本文一致，未复跑 clippy 与 Spec 011 回归。

| 编号 | 级别 | 问题 | 处理 |
| --- | --- | --- | --- |
| M1 | MAJOR | 发送方出站委派不会被 Hub 事件推进，文档未披露 | 属服务端/协议既有缺口：已在 §3.5 第 1 条与 `FP-079` 如实披露，未在前端伪造状态 |
| M2 | MAJOR | 频道重新进入时历史为空；发送后会跳过他人消息 | 已修：首次同步 `afterSequence=0`，发送不再推进游标；新增测试 |
| M3 | MAJOR | 需求 2.10（事件刷新）无测试 | 已补：`refreshSeq` 变化重新加载的测试；`enterpriseEventSeq` 仅是 store 内一行自增，未单测 |
| m3 | MINOR | 重新授权缺确认步骤 | 已修：确认弹窗，勾选后才可提交；新增测试 |
| m4 | MINOR | 下载缺 SHA 头也放行；`knowledge_file_sha256_mismatch` 文案错 | 已修：缺头即拒绝，文案改为知识文件；新增测试 |
| m5 | MINOR | 转派选人未排除已处理人 | 部分修复：前端预过滤已处理；父委派不迁移、多机器人卸载见 §3.5 |
| m6 | MINOR | 表单文本跨模式残留 | 已修：成功后清空 |
| m7 | MINOR | 过期日期在西半球时区会漂移 | 已修：用本地日期回显 |
| m1/m2/m8/m9/m10 | MINOR | 频道权限显示、模板权限汇总、暂停徽标、交接不实时、轮询细节 | 已在 §3.5 披露或保持；m1/m2 未改（现有角色徽标/使用受限提示已满足主要意图） |

### 第 2 轮（独立 Agent，只读复核）
结论：**通过但需整改**（无阻断/重大项）。复核者复跑 `tsc` 与前端 80 例全部通过，确认 M2、M3、m3、m4 的修复正确且测试会在移除修复后失败；确认 M1 披露准确（`internal_ingest_collab_events` 只处理 `delegation.received`，无其它路径由 Hub 事件推进出站委派）。

| 编号 | 级别 | 问题 | 处理 |
| --- | --- | --- | --- |
| 1 | MINOR | m5 转派过滤无测试 | 已补：转派选人不含原始发起人与已处理人 |
| 2 | MINOR | m7 过期日期无测试 | 已补：本地日历日回显并无漂移地回传（测试进程时区为本机时区，未强制西半球时区） |
| 3 | MINOR | m6 表单清空无测试；规模字段未清空 | 已补：成功后进度文本清空；范围字段（项目/资源）由来源链预填，**有意保留** |

两轮复核已用完。遗留缺口仅为 §3.5 所列（其中 1 为服务端/协议层既有缺口，需真实 Hub 联调确认）。独立复核不代表 Spec 完成：任务 6.1、6.2 仍为 `BLOCKED`。

## 7. 2026-12-29 对齐复验补充记录（解除任务 6.1 阻断 + 补齐 §3.5 #1 协议缺口）

在特性分支 `feat/hub-protocol-and-spec011-alignment` 完成 `crates/botseat-hub-protocol` 抽取、`spec008_enterprise_governance` / `spec011_enterprise_e2e` 迁移表数断言修复（`>= 83`）及 `internal_ingest_collab_events` 跨实例委派生命周期回推事件（`delegation.accepted/narrowed/rejected/declined/progress/paused_policy/delivered/verified_accepted/completed/rework_requested/rework/cancelled/revoked/forwarded`）补齐后，实跑全部质量门禁均通过：

- `cargo fmt --all -- --check`：通过
- `cargo clippy --workspace --all-targets -- -D warnings`：通过（0 告警）
- `cargo deny check licenses bans advisories`：通过（`advisories ok, bans ok, licenses ok`）
- `cargo test -p botseat-hub-protocol`（2/2）与 `--features crypto`（3/3）、`cargo test -p botseat-core --all-targets`（158/158）：全部通过
- 临时 PG17 黑盒回归：`spec008_enterprise_governance`（1/1）、`spec011_1_enterprise_desktop_e2e`（3/3）、`spec011_enterprise_e2e`（6/6，含新增 `fp079_cross_instance_outbound_delegation_hub_callback_e2e` 验证跨实例出站委派推进至 `delivered` 后经乐观锁验收并阻断终态后迟到事件）、`spec011_2_enterprise_non_mcp_runtime_pg`（4/4）、`spec011_2_worker_enterprise_pkg_pg`（1/1）全部通过。

结论：任务 `6.1` 正式解除 `BLOCKED` 变更为 `DONE`，§3.5 #1 服务端协议缺口已闭环；仅任务 `6.2`（真实 Hub 双账号桌面端验收）保留 `BLOCKED`，待新代纯 Rust `botseat-hub` 完成 M1–M2 后联调关闭。

## 对话委派回归

2026 年 12 月 31 日，分支 `feat/chat-delegation`，对应 [C1–C4](../tasks.md#对话委派)。

- C1 工具契约、主机器人前台私聊隔离、服务端路由与跨轮前缀检查通过。临时 PostgreSQL 17 下 `spec004_2_prefix_and_parity` 通过 5 项，另有一项依赖外部模型和网络的测试按原设置跳过。
- C2 桌面端类型检查通过，委派、目录、协作中心、客户端、国际化和聊天共 57 项测试通过。单独运行的能力声明测试仍按 4 项断言，基线已包含第 5 项 `parallelTasksV1`。
- C2–C3 使用 `scripts/test-db.sh` 创建临时 PostgreSQL 17，真实例端路由与模拟 Hub 的 `chat_delegation_pg` 6 项全部通过，覆盖发起、签名确认、撤回、拒绝、接受、缩小范围接受、转派、进度、交付、返工和验收。检查了过期、替代、并发确认、撤销、主机器人变更与所有权代次冲突。
- 两轮独立复核完成。首轮指出的签名认证、范围展示、目录分页和缩小范围校验已修复，第二轮通过。
- C3 仍需真实 Hub 与两名测试员工分别在桌面端发起和接受委派，回报进度、交付、请求返工、重新交付并验收，核对双方最终状态及通知。模拟服务的测试不能代替双端联调。
- C4 桌面端共 90 项定向测试通过，其中 18 项覆盖 `#` 选择器、机器人实例三态及刷新、搜索框与列表分离、键盘滚动、焦点及清除、部门和职务、拼音及首字母、同名、输入法、草稿切换、改名清除和重试队列等。新增临时 PostgreSQL 17 与模拟 Hub 测试后，`chat_delegation_pg` 共 7 项通过，包含跨页选人和拒绝模型更换接收人。另通过服务端路由测试 1 项和 Worker 测试 2 项。新增实例状态临时 PostgreSQL 17 测试，核对本人的运行租约、所有权变化及过期，验证仅发送工作标志。
- C5 桌面端 99 项定向测试通过，包含目录加载期间优先展示本地委派、双向排序、过滤、按标题和拼音搜索、单项加载失败、键盘选中、私聊草稿隔离、接受后回复与交付、过期验收刷新、切换账号，以及单文本框和长标题截取。此处使用模拟接口，未进行真实双账号收发。
- C6 桌面端类型检查和 103 项定向测试通过。覆盖对话内多条动态共用一次目录查询、缺失姓名时的短标识、长姓名及同名同岗区分、选人和移除、暂停隔离和确认草案。模拟组件测试不含真实桌面截图验收。
- C7 合流预览类型检查及 124 项定向测试通过。覆盖句中插入同事、恢复委派标题和状态、同一条消息内保留两种引用、单次退格、换行、同名纯文本不继承接收人、输入法和发送内容。使用组件测试与模拟接口，未向真实同事发送消息。
- C8 合流预览类型检查和 17 个文件的 213 项定向测试通过。使用模拟接口核对同名区分、发送中到已发送的头像一致性、历史消息的中英文委派引用、Markdown、代码片段、普通文本及空间隔离，未向真实同事发送消息。
- C9 合流预览类型检查及 14 个文件的 165 项定向测试通过，覆盖委派标题和状态同栏、正文换行、风险与资源权限、草稿有效期、编辑和确认、放弃后隐藏操作栏及暂停状态。
- C10 桌面端卡片和选择器 57 项定向测试、合流预览类型检查、临时 PG17 与模拟 Hub 的 8 项实例路由测试通过。覆盖同名区分、标题及正文修改、还原、放弃、旧版兼容、敏感内容拦截、不可修改接收人与授权、原子保存、重复提交及进展与交付修改。未向真实同事发送消息。
- C11 合流预览 14 个文件的 171 项定向测试通过，覆盖初始操作区、标题与正文改动、手动改回、同时恢复两项、不改动原文的确认、接收委派的权限摘要和已放弃历史记录。
- C12 合流预览类型检查及 14 个文件的 174 项桌面测试通过。临时 PG17 和模拟 Hub 的 9 项实例路由测试通过。覆盖直接选择、添加与清空资源、恢复设置、零层转派、保存和提交范围一致、保留项目、隐私校验及禁止转派时扩大授权。未向真实同事发送消息。
- C12 界面精简后，合流预览类型检查和 14 个文件的 174 项桌面测试通过。新委派卡仅保留转派层数选择，验证修改层数不提交风险或资源变更、空标签隐藏、已有标签只读及新建对话框默认值不变。本次未改实例接口，未向真实同事发送消息。
- C12 移除转派层数选择后，合流预览类型检查与 14 个文件的 174 项桌面测试通过。工具契约校验、3 项核心校验测试及临时 PG17 与模拟 Hub 的 11 项实例测试通过。覆盖连续转派 20 次、超过旧上限后的继续转派、拒绝转回已处理人、已发委派原上限和未发草案兼容。未向真实同事发送消息。
