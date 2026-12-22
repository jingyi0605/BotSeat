# 补充文档：Outcome 交付验收与资料空间全量接口与状态机契约

> 本文档是 **Spec 006** 的施工级协议明细，所有 HTTP 端点默认挂载 `/api/v0/...`（同时向后兼容 `/api/...` 前缀映射），所有写操作强制使用 `clientRequestId` 幂等，错误体统一遵循 `Spec 002` `{ "error": { "code", "message", "retryable", "details" } }`。

---

## 1. HTTP REST 接口全量清单

### 1.1 Outcome 统一模型与生命周期（`FP-038`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `GET` | `/outcomes` | `kinds`, `statuses`, `view(all\|needs_me\|suggestions\|history)`, `tag`/`tags`, `botId`, `query`, `from`, `to`, `includeArchived`, `cursor`, `limit(1..100)` | `200 OutcomeListPage` | `from < to`；游标 `base64url(updatedAt\|id)`；越界返回 `400 invalid_outcome_query` |
| `POST` | `/outcomes` | `CreateOutcomeInput`（`kind`, `title`, `botId?`, `description?`, `attachments?`, `tags?`, `urgency?`, `dueAt?`, `scheduledAt?`, `prepareAt?`, `prepareInstruction?`, `followUpAt?`, `syncToMemory?`, `budget?`, `parentOutcomeId?`, `autoPlan?`, `clientRequestId`） | `202`（触发规划）或 `201` | `standard`/`tracked`/`scheduled_once` 必填 `botId`；`scheduled_once` 必填 `scheduledAt`+`description`；`prepareAt < scheduledAt/dueAt` |
| `POST` | `/outcomes/intake` | `OutcomeIntakeInput`（`text?`, `attachments?`, `botId?`, `clientRequestId`） | `202` | `text` 与 `attachments` 至少一项非空；立即落盘并异步启动 `triage` 分诊 |
| `GET` | `/outcomes/:id` | — | `200 OutcomeDetail` | 校验 `require_outcome_owner` |
| `GET` | `/outcomes/:id/attachments` | — | `200 { attachments }` | 返回挂载附件列表 |
| `PATCH` | `/outcomes/:id` | `UpdateOutcomeInput`（至少 1 个可编辑字段 + `expectedRevision` + `clientRequestId`） | `200 OutcomeDetail` | 乐观锁冲突返回 `409 outcome_revision_conflict` |
| `POST` | `/outcomes/:id/convert` | `ConvertOutcomeInput`（`targetKind`, `expectedRevision`, `botId?`, `scheduledAt?`, `autoPlan?`, `clientRequestId`） | `202` 或 `200` | 原地演进保留 `outcomeId` 与附件；非法转换返回 `409 outcome_conversion_invalid` |
| `POST` | `/outcomes/:id/actions` | `ActOnOutcomeInput`（`action`: `accept_todo`/`restore`/`pause`/`resume`/`archive`/`unarchive`/`cancel`/`snooze`/`complete`/`dismiss`/`handoff_to_bot`/`close_tracked` + 对应 `payload` + `clientRequestId`） | `200 OutcomeDetail` | `unarchive` 对 `note` 同时支持恢复 `archived` 与 `cancelled` |
| `POST` | `/outcomes/:id/cancel` | `CancelOutcomeInput`（`clientRequestId`） | `200 OutcomeDetail` | 终止未完工作项并保留全部历史 |

### 1.2 规划/审查线程、合同修订与独立排期（`FP-039`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `POST` | `/outcomes/:id/plan` | `RequestOutcomePlanInput`（`mode?: triage\|advice\|contract_plan`, `prompt?`, `expectedRevision?`, `workItemId?`, `clientRequestId`） | `202` | 校验 `outcome_dispatch_enabled`；入队 `planner` 线程（并发上限 5） |
| `GET` | `/outcomes/:id/thread` | — | `200 OutcomeThreadView` | 返回 `planner` 回合列表与可选 `reviewer` 回合列表 |
| `POST` | `/outcomes/:id/thread/messages` | `SendOutcomeThreadMessageInput`（`text`, `mode?`, `clientRequestId`） | `202` | 原样送入规划线程；支持审阅期自然语言触发 `AcceptOutcome` / `RequestOutcomeRework` / `CancelOutcome` |
| `GET` | `/outcomes/:id/revisions/:n` | — | `200 ContractRevisionView` | 读取指定合同版本快照与验收项 |
| `POST` | `/outcomes/:id/revisions` | `CreateContractRevisionInput`（`baseRevision`, `contract`, `changeSummary?`, `sourceDecisionId?`, `clientRequestId`） | `201 ContractRevisionView` | 内容未变返回 `409 contract_unchanged`；检测阻断冲突 |
| `POST` | `/outcomes/:id/revisions/:n/approve` | `ApproveContractRevisionInput`（`expectedRevision`, `confirmationText`, `clientRequestId`） | `200 OutcomeDetail` | 仅所有者可批准；存在阻断冲突返 `409 planning_conflict`；旧批版本置 `superseded` |
| `POST` | `/outcomes/:id/runs` | `StartOutcomeRunInput`（`expectedRevision`, `clientRequestId`） | `202` | 仅已批准合同可启动执行（否则 `409 contract_revision_not_approved`） |
| `PUT` | `/outcomes/:id/due` | `SetOutcomeDueInput`（`dueAt: string \| null`, `clientRequestId`） | `200 OutcomeDetail` | **不修改合同版本与哈希**；仅更新目标截止日与 `outcomes.revision`，发射 `outcome.schedule.changed` |
| `PUT` | `/outcomes/:id/work-items/:wid/schedule` | `SetWorkItemScheduleInput`（`scheduledAt?`, `dueAt?`, `estimateMinutes?`, `clientRequestId`） | `200 OutcomeDetail` | **不修改合同**；仅允许未开工 `queued` Agent 任务或未交回执 Human 任务（否则 `409 schedule_not_editable`）；修改错过排期任务自动关闭原 `missed_schedule` 决策 |

### 1.3 决策卡片与收件箱（`FP-040`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `GET` | `/outcome-inbox` | `status(pending\|completed\|all)`, `category?`, `limit(1..100, 默认30)`, `cursor?` | `200 OutcomeInboxPage` | 无冗余表实时 `UNION`；支持企业扩展分类 `delegation_pending` / `delegation_delivery_pending` |
| `GET` | `/outcomes/:id/inbox` | 同上 | `200 OutcomeInboxPage` | 限定单一 Outcome，校验所有权 |
| `GET` / `POST` | `/decisions/:id` | — | `200 DecisionView` | 幂等将 `open` → `presented` |
| `POST` | `/decisions/:id/resolve` | `ResolveDecisionInput`（`optionId?`, `customText?`, `expectedContractRevision`, `clientRequestId`） | `200 DecisionResolution` | 仅执行服务端固化选项的 `resolutionEffect`；严禁接受外部注入副作用；终态重复裁决返回 `409` |
| `POST` | `/decisions/:id/withdraw` | `WithdrawDecisionInput`（`clientRequestId`） | `200 DecisionView` | 置为 `withdrawn` 并发射 `outcome.decision.closed` |

### 1.4 现实人工任务与只读知识资料（`FP-041`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `GET` | `/outcomes/:id/work-items` | `status?`, `executorType?(agent\|human)` | `200 HumanWorkItemView[]` | 返回工作项与逾期/排期信息 |
| `GET` | `/work-items/:wid` | — | `200 HumanWorkItemDetail` | 含 `card: HumanActionCardView` 与历史 `receipts` |
| `POST` | `/work-items/:wid/start` | `HumanWorkMutation`（`expectedContractRevision`, `clientRequestId`） | `200 HumanWorkItemDetail` | 流转至 `in_progress` 并记录 `startedBy`/`startedAt` |
| `POST` | `/work-items/:wid/pause` | `HumanWorkPause`（含 `currentStepId`, `draftSummary`, `readReferenceIds`, `reason`） | `200 HumanWorkItemDetail` | 流转至 `paused` 并持久化 `draft` JSONB |
| `POST` | `/work-items/:wid/receipts` | `HumanReceiptInput`（`comment`, `text`, `assetRefs(asset:<64hex>)`, `sourceRefs(knowledge\|external)`, `observations`） | `201 HumanReceiptView` | 资产锁校验（`404 receipt_asset_not_found`）；缺失必选证据返 `422 human_evidence_missing`；写入 `human_confirmed` 证据 |
| `POST` | `/outcomes/:id/knowledge/search` | `{ text, limit(1..100) }` | `200 KnowledgeSearchResult` | 只读知识检索 |
| `POST` | `/outcomes/:id/knowledge/read` | `{ reference }` | `200 KnowledgeReadResult` | 只读读取已授权资料，禁止路径穿越 |

### 1.5 分级审阅、最终验收、返工与自动接受规则（`FP-042`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `POST` | `/outcomes/:id/reviews` | `SubmitOutcomeReviewInput`（`expectedRevision`, `results[]`, `newEvidence?`, `clientRequestId`） | `200 OutcomeDetail` | 强校验所有权验收权（`403 outcome_acceptance_forbidden`）、5 级可信度门禁（`422 evidence_missing`）与豁免合法性（`422 review_incomplete`） |
| `POST` | `/outcomes/:id/reviews/adopt-prereview` | `AdoptPrereviewInput`（`expectedRevision`, `turnId`, `clientRequestId`） | `200 OutcomeDetail` | 仅所有者可采纳；批次/版本漂移返 `409 prereview_stale`；无 `likely_pass` 返 `400 prereview_incomplete` |
| `POST` | `/outcomes/:id/acceptance` | `DecideOutcomeAcceptanceInput`（`decision: approve \| reject`, `reason?`, `expectedRevision`, `clientRequestId`） | `200 OutcomeDetail` | `approve` 要求全部必选项满足且无阻塞项；`reject` 必须提供非空理由并生成 `rework` 工作项 |
| `POST` | `/outcomes/:id/rework` | `OutcomeReworkInput`（`criterionIds`, `comment`, `expectedRevision`, `clientRequestId`） | `202 OutcomeDetail` | 仅允许针对 `FAIL` 或 `UNVERIFIED` 验收项返工（否则 `409 rework_not_allowed`） |
| `GET` / `POST` | `/outcomes/auto-accept-rules` | `CreateOutcomeAutoAcceptRuleInput`（`name`, `routineId?`, `botId?`, `sourceKind?`, `enabled?`） | `200` / `201` | `routineId` 与 `botId` 不可同时为空 |
| `PATCH` / `DELETE` | `/outcomes/auto-accept-rules/:rid` | `UpdateOutcomeAutoAcceptRuleInput` | `200` / `204` | 仅规则所有者可变更或删除 |

### 1.6 恢复对账、指标、简报与工作线程转录（`FP-043`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `GET` | `/outcomes/:id/recovery` | — | `200 OutcomeRecoveryPage` | 汇总每个 Agent 工作项恢复视图与手机推送失败项（脱敏错误码） |
| `POST` | `/outcomes/:id/reconcile` | `ReconcileOutcomeInput`（`clientRequestId`） | `200 OutcomeRecoveryPage` | 事务加锁幂等恢复全部中断/僵死 Agent 工作项 |
| `GET` | `/outcomes/:id/metrics` | — | `200 OutcomeMetrics` | 返回时长里程碑、人工介入、决策/评审/重试/恢复计数、无效通知占比与合同可追溯率 |
| `POST` | `/outcomes/:id/attention` | `OutcomeAttentionInput`（`surface: planning\|decision\|review`, `seconds(0<s<=300)`, `clientRequestId`） | `200 { recorded: true, ... }` | 独立幂等采样，隔离于核心业务事务 |
| `GET` | `/outcomes/:id/brief` | — | `200 OutcomeBrief` | 按 `sourceKey` 缓存于 `outcomes.brief_cache`，纯只读展示 |
| `GET` | `/outcomes/:id/revisions/:n/results-summary` | — | `200 OutcomeResultSummary` | 面向指定合同版本的成果摘要与可溯源图表，不写入评审记录 |
| `GET` | `/outcomes/work-threads/:botId` | `archived?(true\|false)`, `cursor?` | `200 OutcomeWorkThreadPage` | 完成超 3 小时归入 `archived = true`；标记 `waitingOnDependency` |
| `POST` | `/outcomes/:id/work-items/:wid/stop` | — | `200` | 终止运行中的工作项子线程 |
| `GET` | `/outcomes/:id/work-items/:wid/transcript` | `before?`, `limit?`（正整数） | `200` | 只读分页读取工作项执行对话转录 |

### 1.7 任务全景与活动面板（`FP-044`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `GET` | `/activity` | `botId?`, `includeAll?`, `recentHours?`（范围来自 `tasks` 策略） | `200 ActivityResponse` | 聚合进行中请求、例程、目标任务、单次安排与群任务，全部读时推导 |
| `GET` / `POST` | `/activity/requests/:rid[ /stop ]` | — | `200 RequestProgressDetailView` | 查看单条追踪请求详情或中止 |
| `GET` | `/needs-me` | — | `200 NeedsMeResponse` | 分区（`exception` > `blocked` > `review`）合并请求、审批、`todos`、`upcomingTodos`、`todoDigest` 与插件待处理 |
| `GET` | `/activity/panel` / `.../bots/:id` / `.../tasks/:id` | — | `200` | 多 Bot 活动面板总览、单 Bot 与任务详情 |
| `POST` | `/activity/panel/tasks/:id/dismiss` | — | `200` | 忽略/收起已处理活动项 |
| `POST` | `/activity/panel/approvals/:id/{approve,reject}` | — | `200` | 面板快捷审批动作，携带所有权校验（不设 `undo` 端点，对齐 `Spec 004`） |

### 1.8 资料空间与产物资产化（`FP-045`）

| 方法 | 路径（`/api/v0` 下） | 核心请求体 / 查询参数 | 成功响应 | 关键约束与错误码 |
| --- | --- | --- | --- | --- |
| `GET` | `/library/entries` | `scope(all\|notes\|user_sent\|bot_sent\|trash)`, `tag`（可重复）, `q`, `botId`, `outcomeId`, `includeChildOutcomes`, `sort(recent\|created\|opened)`, `cursor`, `limit(1..100)` | `200 LibraryListResponse` | 返回 `items`、`nextCursor`、`facets`、`scopeCounts`、`hiddenBotIds` |
| `GET` | `/library/entries/recent` | `limit(1..50, 默认15)` | `200 LibraryRecentResponse` | 最近打开/访问资料列表 |
| `GET` / `PUT` | `/library/preferences` | `{ hiddenBotIds: Uuid[] }`（上限 200 去重） | `200 LibraryPreferencesView` | 落 `system_settings(namespace = 'library_preferences')` |
| `POST` | `/library/files` | `LibraryUploadInput`（`attachments(1..20)`, `tags?`, `linkOutcomeIds?(<=20)`, `clientRequestId`） | `201 LibraryUploadResponse` | 锁资产引用并建 `source_kind = direct_upload` 条目 |
| `PATCH` | `/library/entries/:eid` | `LibraryUpdateTagsInput`（`tags`, `expectedRevision?`, `clientRequestId`） | `200 LibraryEntryView` | 禁用 `sys:` 前缀；回收站中返 `409 library_entry_trashed` |
| `POST` | `/library/entries/:eid/materialize` | — | `200 LibraryEntryView` | 仅允许 `outcome_output`（否则 `409 library_materialize_not_allowed`） |
| `POST` | `/library/entries/:eid/pin` | `{ pinned: boolean }` | `200 LibraryEntryView` | 回收站中返 `409 library_entry_trashed` |
| `POST` | `/library/entries/:eid/open` | — | `200 { ok: true, lastOpenedAt }` | 刷新最近打开时间 |
| `POST` | `/library/entries/:eid/{trash,restore}` | `LibraryEntryMutationInput` | `200 LibraryEntryView` | 笔记联动 Outcome `archive`/`unarchive`；文件写/清 `trashed_at` |
| `DELETE` | `/library/entries/:eid` | — | `200 { deleted: true }` | 仅允许回收站内 `direct_upload`（否则 `409 library_delete_not_allowed`） |
| `POST` / `DELETE` | `/library/entries/:eid/links[/:oid]` | `{ outcomeId }` | `200 LibraryEntryView` / `LibraryRemoveLinkResponse` | 仅可移除 `relation = manual`，系统关联返 `409 library_system_link_locked` |
| `GET` / `HEAD` | `/outcomes/:id/outputs/:oid/file` | — | `200` 二进制流（支持范围/缓存头） | 校验所有权与工作区防穿越 |
| `POST` | `/outcomes/:id/outputs/:oid/materialize` | — | `200 { assetRef }` | 将文件产物立即入库 `assets` 并更新 `outcome_outputs.asset_sha256` |

---

## 2. Agent 工具权限矩阵

### 2.1 目标专属线程工具（`outcome_threads` / `outcome_thread_turns`）

> `research_readonly` 权限二分原则：**允许**调用当前模式授权的内部规划状态写入工具（`ClassifyOutcome`、`SavePlanAdvice`、`SaveOutcomeContract`、`SavePlan`），**硬禁止**一切外部业务副作用（外部系统写操作、用户工作区修改、非只读 MCP、Shell 写命令、直接审批合同或 `SendToUser`）。

| 线程角色 & 用途 / 模式 | 允许工具集合 | 硬禁止约束 |
| --- | --- | --- |
| `planner` + `planMode = triage` | `GetOutcome`, `ListOutcomes`, `SavePlanAdvice`, `ClassifyOutcome` | `research_readonly`（仅允许上述内部规划状态写入）；禁批准合同、禁外部业务副作用、禁 `SendToUser` |
| `planner` + `planMode = advice` | `GetOutcome`, `ListOutcomes`, `SavePlanAdvice` | `research_readonly`（仅允许保存规划建议）；输出分层简报（层 1 摘要 ≤ 160 字，最多 5 条建议） |
| `planner` + `plan` / `replan`（`contract_plan`） | `SaveOutcomeContract`, `SavePlan`, `CancelOutcome`, `GetOutcome`, `ListOutcomes`, `SavePlanAdvice` | `research_readonly`（允许内部合同与计划保存，禁外部业务副作用）；严禁批准合同；合同已批后 `SavePlan` 仅改未开工 `queued` 任务 |
| `planner` + `owner_message` | 上述全部 + `AcceptOutcome`, `RequestOutcomeRework` | 仅所有者主动发起且处于 `review_pending` 时方可调用验收/返工工具 |
| `reviewer` + `purpose = review_task` | `GetOutcome`, `ReviewTaskResult` | 仅成果类（`deliverable`）触发；每任务至多驳回 1 次；`note` 不外发 |
| `reviewer` + `purpose = review` | `GetOutcome`, `SubmitPrereview` | 仅产建议报告，绝不自动批准或验收目标 |

### 2.2 工作项执行子线程工具（`outcome_work_items`）

| 工具名 | 作用 | 核心服务端守卫 |
| --- | --- | --- |
| `RequestOutcomeDecision` | 向所有者提交 1–4 项结构化裁决并结束本回合 | 仅 6 类合法 `reasonCode`；固化快照；绝不暴露 `credentialGrant` 字段 |
| `RequestHumanAction` | 生成现实人工动作卡并挂起本工作项至 `waiting_human` | 校验验收标准序号与证据要求合法性，结束本回合 |
| `ReportOutcomeProgress` | 上报执行阶段、步骤列表（1–30 条）与前置条件核查（≤ 20 条） | 写入进度并发布 `outcome.progress.updated`，不发收件箱通知 |
| `DeferWorkItem` | 延后当前工作项至未来时间 `resumeAt` 并保留续跑笔记 | 校验策略最大延后次数与时间跨度，超限返 `409 defer_limit_reached`；不修改合同 |

### 2.3 常规对话兼容工具

- `TrackOutcome` / `CloseOutcome`：登记与关闭 `kind = tracked` 跟踪目标，保持对话内嵌进度卡兼容；
- `CreateTodo` / `SuggestTodo`：`CreateTodo` 必须携带服务端可校验的所有者消息 ID（存在、所有者发出、同对话、有效期内），否则返回 `403 todo_authorization_required`；`SuggestTodo` 建为 `suggested`（命中 `outcome_auto_accept_rules` 时自动接受为 `open`）。

---

## 3. 事件口径：内部 `outcome.*` 领域事件与客户端公开 `goal.*` 映射

- **服务端内部领域事件（以下 24 项 `outcome.*`）**：仅供服务端内部流转、Worker 调度、日历联动、离职所有权重分配与审计追踪，**对客户端 SSE（`/api/v0/events`）与长轮询（`/api/v0/events/poll`）统一过滤不下发**；
- **客户端公开订阅事件（沿用 `Spec 001` / `Spec 004` 契约）**：Outcome 变更对外统一投影为 **`goal.updated`**（目标创建/合同修订/计划保存/决策/人工动作/验收/排期/恢复等主体更新）、**`goal.progress.updated`**（工作项进度与阶段推进）与 **`goal.status.changed`**（Outcome 派生状态切换）；统筹群目标沿用独立命名空间 `group_goal.*`，互不冲突。

以下 24 项内部领域事件按 `Spec 002` `events` 事务尾部咨询锁有序写入（事件信封携带 `{ eventId, eventType, schemaVersion: 1, occurredAt, outcomeId, contractRevision?, workItemId?, runId?, actorId, correlationId, idempotencyKey?, payload }`）：

1. `outcome.created`
2. `outcome.status_changed`
3. `outcome.contract.revision_created`
4. `outcome.contract.revision_approved`
5. `outcome.plan.saved`
6. `outcome.replan.requested`
7. `outcome.work_item.created`
8. `outcome.work_item.updated`
9. `outcome.progress.updated`
10. `outcome.output.recorded`
11. `outcome.task_review.decided`
12. `outcome.review.required`
13. `outcome.prereview.submitted`
14. `outcome.review.recorded`
15. `outcome.decision.required`
16. `outcome.decision.resolved`
17. `outcome.decision.closed`
18. `outcome.human_action.required`
19. `outcome.human_receipt.submitted`
20. `outcome.accepted`
21. `outcome.recovered`
22. `outcome.schedule.changed`
23. `outcome.calendar_sync.write`
24. `outcome.owner.reassigned`（对齐 `Spec 004` / `Spec 011` 离职交接与所有权变更）

---

## 4. 全量错误码与 HTTP 状态码映射表

| HTTP 状态码 | 错误码列表 |
| --- | --- |
| `400` | `invalid_request`, `invalid_json`, `invalid_outcome_query`, `invalid_outcome_inbox_query`, `invalid_outcome_kind`, `outcome_bot_required`, `planning_input_too_large`, `contract_title_required`, `plan_cycle`, `plan_uncovered_criteria`, `prereview_incomplete`, `review_not_rejectable`, `model_unavailable`, `invalid_schedule`, `output_not_a_file` |
| `401` | `unauthorized` |
| `403` | `outcome_acceptance_forbidden`, `outcome_thread_tool_forbidden`, `readonly_mcp_tool_required`, `readonly_action_forbidden`, `todo_authorization_required` |
| `404` | `outcome_not_found`, `contract_revision_not_found`, `work_item_not_found`, `decision_not_found`, `receipt_asset_not_found`, `library_entry_not_found`, `output_not_found`, `request_not_found`, `bot_not_found`, `task_not_found` |
| `409` | `planning_conflict`, `superseded_revision`, `contract_revision_conflict`, `contract_revision_not_approved`, `invalid_outcome_transition`, `contract_unchanged`, `idempotency_conflict`, `request_in_progress`, `bot_not_runnable`, `rework_not_allowed`, `review_revision_conflict`, `plan_revision_conflict`, `plan_task_locked`, `plan_unchanged`, `outcome_terminal`, `prereview_stale`, `review_reject_exhausted`, `review_task_stale`, `defer_limit_reached`, `schedule_not_editable`, `outcome_not_open`, `outcome_revision_conflict`, `outcome_conversion_invalid`, `planner_unavailable`, `human_work_item_not_active`, `receipt_idempotency_conflict`, `receipt_asset_conflict`, `library_entry_trashed`, `library_materialize_not_allowed`, `library_delete_not_allowed`, `library_system_link_locked` |
| `422` | `evidence_missing`, `review_incomplete`, `human_evidence_missing` |
| `503` | `outcome_dispatch_disabled`, `outcome_runtime_unavailable`, `manual_action_unavailable` |

---

## 5. 核心状态机速查矩阵

### 5.1 合同修订状态机（`outcome_contract_revisions`）

| 当前状态 | 允许动作 | 下一状态 | 副作用 |
| --- | --- | --- | --- |
| `draft` | 提交审批 / `SaveOutcomeContract` | `pending_approval` | 校验目标/验收/边界冲突 |
| `pending_approval` | 所有者 `approve` | `approved` | 旧 `approved` 置 `superseded`；按计划创建工作项 |
| `pending_approval` | 新修订覆盖 | `superseded` | 新版本进入 `pending_approval` |
| `approved` | 新修订批准 / 目标取消或验收 | `superseded` / `closed` | 终态不可回退；修改排期/截止日不触发任何状态流转 |

### 5.2 决策卡片状态机（`outcome_decisions`）

| 当前状态 | 允许动作 | 下一状态 | 副作用 |
| --- | --- | --- | --- |
| `open` | 客户端读取详情 (`present`) | `presented` | 幂等标记触达 |
| `open` / `presented` | 所有者 `resolve` | `resolved` | 执行固化 `resolutionEffect` 并唤醒关联流程 |
| `open` / `presented` | `withdraw` / 超过 `expiresAt` | `withdrawn` / `expired` | 发射 `outcome.decision.closed`，终态不可再次裁决 |

### 5.3 任务全景读时推导规则（不落库）

- **工作项展示态（`deriveWorkItemDisplayState`）**：仅对 `executor_type = agent && status = queued` 推导：
  1. `status_reason == 'missed_schedule'` → `missed_schedule`；
  2. `scheduled_at > now` → 若 `status_reason == 'deferred_by_agent'` 则 `deferred`，否则 `scheduled`；
  3. 存在未达 `completed`/`accepted` 的前置依赖 → `waiting_dependency`；
  4. 否则保持 `queued`。
- **逾期覆盖层（`isOverdue`）**：`due_at != null && !finished && due_at < now`；无截止日永不显示逾期。
- **待办关注优先级（`OutcomeTodoAttention`）**：`overdue(0)` > `today(1)` / `follow_up(1)` > `suggested(2)`；同级按紧急度（`high` > `normal` > `low`）再按时间升序。
- **即将到来优先级（`OutcomeTodoUpcomingReason`）**：`prepare_now(0)` 置顶，其余按 `targetAt` 升序，再按 `due_soon(1)` > `follow_up_soon(2)` > `scheduled_soon(3)` > `auto_run(4)`。
