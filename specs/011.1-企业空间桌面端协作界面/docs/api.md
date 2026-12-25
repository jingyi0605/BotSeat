# 接口映射与真实返回形状（Spec 011.1 任务 1.1）

> 形状来自真实 PG17 + Mock Hub 黑盒（`tests/blackbox/spec011_1_enterprise_desktop_e2e.rs`），不是凭设计推断。
> 约定：**请求体 `camelCase`；记录类响应（委派、规则、频道绑定、资产）是 Rust 结构体直接序列化，字段为 `snake_case`**；Hub 透传类响应沿用 Hub 的 `camelCase`。桌面端 `features/enterprise/client.ts` 统一规范化为 `camelCase` 视图。
> 所有路径同时可用 `/api/v0/...` 前缀；桌面端使用不带 `v0` 的规范路径。个人空间恒返 `403`（错误码见各节）。

## 1. 委派 `/api/enterprise/collab/delegations`

| 方法 路径 | 请求 | 响应 | 错误码 |
| --- | --- | --- | --- |
| `GET /collab/delegations?direction=inbound\|outbound` | — | `{ delegations: Delegation[] }` | `403 enterprise_collab_disabled` |
| `POST /collab/delegations` | `recipientUserId`、`title`、`instructions`、`riskLevel?`（默认 `medium`）、`scopeCeiling?{projectId?,allowedResources[],maxForwardDepth}`、`outcomeId?`、`idempotencyKey?` | `201 { delegation }` | `400 invalid_request`（对象为自己/空）、`403 guest_action_forbidden`、`400 outbound_privacy_violation`、`502 hub_invalid_response` |
| `POST /collab/delegations/{id}/decision` | `decision: accept\|narrow_accept\|reject\|cancel`、`narrowedScope?`、`executorBotId?`、`reason?` | `{ delegation }` | `403 delegation_acceptance_forbidden`、`409 delegation_invalid_transition` / `delegation_late_receipt_rejected` |
| `POST /collab/delegations/{id}/progress` | **必须** `summaryText`；可选 `progressMilestone`、`authorizedEvidenceRefs`、`uncoveredGaps`、`pendingVerificationItems`、`needsVerification`、`evidenceRestricted`、`deliveryVersion` | `{ delegation }`（状态变 `in_progress`） | `400 outbound_privacy_violation`（任何白名单外键，含 `transcript`/`secret` 等） |
| `POST /collab/delegations/{id}/deliver` | 同上 | `{ delegation, delivery }`（状态 `delivered`） | 同上 |
| `POST /collab/delegations/{id}/forward` | `nextRecipientUserId`、`requestedScope?{projectId?,allowedResources[],maxForwardDepth}`、`note?`、`claimedOriginInitiatorUserId?`、`claimedOriginOutcomeRef?` | `201 { delegation, originChain }` | `403`（非当前接收方）、`delegation_origin_mismatch`（改写原始发起人/Outcome 或回到已处理人）、`delegation_scope_exceeded`（超深/越界/资源非子集）、`invalid_request`，均原文展示 |
| `POST /collab/delegations/{id}/acceptance` | `decision: accept\|rework`、`expectedAcceptanceLockVersion`、`feedback?` | `{ delegation }` | `409 delegation_late_receipt_rejected`（版本过期/终态）、`403 delegation_acceptance_forbidden` |

`{id}` 可传本地 UUID 或 Hub 委派号。**每次状态迁移会把 `acceptance_lock_version` +1**，所以验收必须带最近一次列表里读到的值。

`Delegation`（`snake_case`）：`id`、`hub_delegation_id`、`direction`（`inbound|outbound`）、`idempotency_key`、`enterprise_id`、`outcome_id?`、`origin_initiator_user_id`、`origin_outcome_ref?`、`origin_scope_ceiling`（**实际是整条 `OriginChain`**：`{originInitiatorUserId, originOutcomeRef, originScopeCeiling{projectId?,allowedResources,maxForwardDepth}, hopCount, visitedUserIds}`，入站事件缺失时可能是 `{}`）、`parent_delegation_id?`、`sender_user_id`、`recipient_user_id`、`status`、`acceptance_lock_version`、`payload`、`created_at`、`updated_at`。

`payload` 内容：
- 发出：`{ title, instructions, riskLevel }`，随状态迁移合并 `decision`/`executorBotId`/`narrowedScope`/`decisionReason`/`latestProgress`/`delivery`/`acceptanceFeedback`。
- 收到：`{ raw: <Hub 入站事件 payload>, autoAcceptedRuleId }`，`raw` 里有 `title`/`instructions`/`riskLevel`/`senderUserId` 等；标题/说明缺失时界面回退展示发送人与来源。
- 转派：`{ note, parentHubDelegationId }`。

状态：`pending_acceptance → accepted | rejected | cancelled | revoked_aborted`；`accepted/in_progress → delivered`；`delivered → verified_accepted | rework_requested`；`rework_requested → in_progress | delivered`；`paused_policy`、`revoked_aborted` 由撤权/策略触发。终态：`verified_accepted`、`rejected`、`cancelled`、`revoked_aborted`。

## 2. 目录与频道

| 方法 路径 | 响应 |
| --- | --- |
| `GET /collab/directory?q=` | `{ members: [{ userId, displayName, memberType, delegatable, controllableBot:false, ... }] }`（`bot*`/`instanceUrl` 已被服务端剔除；访客 `delegatable=false`） |
| `GET /collab/channels` | `{ channels: ChannelBinding[] }`，`ChannelBinding`（`snake_case`，列表接口会补充 Hub 的 `name`，同步接口的 `binding` 不含 `name`）：`id`、`name`、`channel_id`、`hub_channel_id`、`project_id?`、`after_sequence`、`last_synced_sequence`、`history_visible_from_seq`、`member_role`、`permissions{canPost?,revoked?...}` |
| `GET /collab/channels/{hubId}/messages?afterSequence=` 或 `POST .../sync` | `{ binding, messages: [{ id, sequence, content, senderUserId?, createdAt? }] }`（消息为 Hub 透传，字段按别名容错） |
| `POST /collab/channels/{hubId}/messages` | 请求 `{ content, clientRequestId? }`；响应 Hub 透传（含 `sequence`/`id`）；`400 outbound_privacy_violation` |

## 3. 自动接单 `/collab/auto-accept-rules`

`GET → { rules: Rule[] }`；`POST`（201）/`PUT {id}` 请求 `{ name, allowedSenderUserIds[], allowedProjectIds[], maxRiskLevel:"low", executorBotId?, enabled, expiresAt? }` → `{ rule }`；`DELETE {id} → { deleted }`。

`Rule`（`snake_case`）：`id`、`name`、`hub_rule_id?`、`allowed_sender_user_ids[]`、`allowed_project_ids[]`、`max_risk_level`（恒 `low`）、`executor_bot_id?`、`enabled`、`expires_at?`、`match_count`、`last_matched_at?`。
错误：`403 enterprise_auto_accept_disabled`（Hub 策略）、`403 delegation_scope_exceeded`（风险上限非 `low`）、`400 invalid_request`。`PUT` 必须发送完整请求体。

## 4. 模板 `/api/enterprise/templates/*`

| 方法 路径 | 请求 | 响应 |
| --- | --- | --- |
| `GET /permissions` | — | Hub 透传（如 `{ canSubmit, canUseRoleTemplates, ... }`，字段缺省按“允许”处理） |
| `GET /catalog`、`GET /catalog/{id}` | — | Hub 透传：列表键 `items|templates|catalog`；条目 `id|templateId`、`name|title`、`kind|type`（`bot_role|outcome_workflow`）、`version|latestVersion`、`versions[]`、`description|summary`、`instructions`、`requiredPlugins[]` |
| `POST /{id}/preflight`（**011.1 新增**） | `version`、`kind?`（默认 `bot_role`）、`projectId?`、`executionEnvironmentId?`、`authorizedPlugins?` | `{ allowed, passed, reason, policyVersion }`，无任何本地副作用 |
| `POST /{id}/import-bot` | `version`、`name?`、`knowledgeMounts?[{fileId,mountPath,contentSha256?}]` | `201 { bot, dmChannelId, hubRegistered, provenance, knowledgeMounts }`；`403 enterprise_template_blocked` |
| `POST /{id}/instantiate-outcome` | `version`、`approvalConfirmed:true`、`projectId`、`executionEnvironmentId`、`roleSlotMappings{…非空}`、`authorizedPlugins?`、`title?`、`knowledgeMounts?` | `201 { outcome, provenance }`；`409 template_reauth_required`（含预检失败原因） |
| `GET /provenance` | — | `{ provenance: Asset[] }` |
| `POST /provenance/{type}/{id}/reauthorize` | `approvalConfirmed:true`、`note?` | `{ provenance }` |
| `POST /export-preview` | `kind`、`payload`、`title?`、`summary?` | `{ clean, strippedFields[], blockers[{path,rule,message}], sanitizedPayload, digest }` |
| `POST /submissions` | 同上 | `201 { submission, digest, strippedFields }`；有阻断项时 `template_sanitization_blocked`（校验类错误），`error.details.blockers[]` 含阻断项 |
| `GET /submissions/mine` | — | Hub 透传：列表键 `items|submissions`；条目 `id|submissionId`、`title`、`kind`、`status`、`digest`、`createdAt`、`reviewNote?` |
| `POST /knowledge-files` | multipart：`file` | `201 { knowledgeFile, sha256 }` |
| `GET /knowledge-files/{id}/download` | — | 二进制；头 `x-botseat-content-sha256`；`409 knowledge_file_sha256_mismatch` |

`Asset`（`snake_case`）：`id`、`asset_kind`、`bot_id?`、`entity_type?`、`entity_id?`、`asset_key`、`asset_version`、`policy_version?`、`policy_status`、`content_sha256?`、`local_rel_path?`、`metadata`、`created_at`、`updated_at`。

`TemplateKind` 阻断项 `rule` 取值包含 `unauthorized_plugin`（插件不在 Hub 白名单）、密钥/本地路径/私网地址/PII/敏感词/工作流环。

## 5. 企业技能 `/api/enterprise/skills/*`

| 方法 路径 | 请求 | 响应 |
| --- | --- | --- |
| `GET /catalog` | — | `{ catalog: <Hub 透传，键 items|assets|catalog>, installed: Asset[] }` |
| `POST /{assetId}/install` | `{ botId?, relPath? }` | `201 { skill: Asset }`（`asset_key`=assetId，`asset_version`，`policy_status`，`metadata{slug,name}`）；`403 enterprise_skill_not_authorized`、`409 enterprise_skill_sha256_mismatch`、`400 enterprise_skill_invalid` |
| `DELETE /{assetId}/install` | — | `{ uninstalled, assetId }` |
| `POST /sync-policy` | — | `{ appliedCount, pausedAssets, revokedPluginConnections, unknownMandatoryDirectiveIds[], policyState, extraMandatoryClientCapabilities[] }` |

## 6. 交接 `GET /api/enterprise/handover/incoming`（011.1 新增）

`{ handovers: [{ handoverId, botId, botName?, status, triggerType, sourceOwnerUserId, sourceEpoch, targetEpoch, botLifecycle?, createdAt, updatedAt }] }`，仅目标所有者为当前用户的记录，最多 50 条。`status`：`staged`（待激活，机器人 `handover_pending`、不可用）→ `activated`（生效，`botLifecycle=active`）；`cancelled`、`rolled_back` 为终止。

最小交接清单续接 `POST /collab/handover-manifests/{outcomeRef}/resume` → `{ resumed:true, manifest:{outcomeRef,summaryText,authorizedEvidenceRefs[],uncoveredGaps[],pendingVerificationItems[],openDelegationIds[]}, asset }`。

## 7. 企业插件边界（不重复 Spec 010.1）

Spec 010.1 明确把企业插件目录、install-check、自定义 MCP 策略入口留给 Spec 011，且已在 `PluginsView` 对 `enterpriseLocked` 插件展示只读。本 Spec **不新增也不修改** `/api/plugins/*` 的任何界面，`FP-082` 保持原状。
