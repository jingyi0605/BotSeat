# 设计文档 - 定时任务凭据免审批授权与云电脑复用

状态：DONE

## 1. 概述

### 1.1 目标

- 通过在凭据读取审批卡片上增加一个默认未勾选的「允许该机器人在定时任务中免审批使用」复选框，把“定时任务级凭据预授权”简化为极低心智负担的自然工作流。
- 在 PG17 持久化最小权限记忆授权 `routine_credential_grants`，并在机器人设置面板提供只读展示与一键撤销。
- 在后台定时任务（`execute_routine_turn`）中实现两个协同能力：
  1. 仅当 Bot 存在有效记忆授权时，按最小权限放行 `ListCredentials` 与 `ReadCredential` 并复用 `SecureFillLease` 零明文直填；
  2. 复用 `resolve_sandbox_for_bot` 为非 `headless_only` Bot 挂载其云电脑沙箱，并挂接 `SecureFillPurgeGuard`。

### 1.2 覆盖需求

- `requirements.md` 需求 1（审批卡片勾选记忆与设置页撤销管理）
- `requirements.md` 需求 2（定时任务受限放行与零明文最小权限）
- `requirements.md` 需求 3（定时任务复用 Bot 云电脑沙箱）
- `requirements.md` 需求 4（兼容性、前缀稳定性与零明文不变量）

## 2. 架构

### 2.1 端到端数据流

```mermaid
flowchart TD
    A["交互对话：Bot 调用 RequestCredentialReadApproval"] --> B["DM 卡片渲染 credential-read-approval\n勾选: 允许在定时任务中免审批使用"]
    B -- "POST /api/approvals/:id/approve\n{ allowInRoutines: true }" --> C["botseat-server\n批准本次审批 + UPSERT routine_credential_grants"]
    D["定时任务触发：execute_routine_turn"] --> E["Worker: resolve_sandbox_for_bot(bot, true)\n+ has_active_routine_credential_grants(owner, bot_id)"]
    E -- "有有效授权" --> F["Tier 3 builtin 暴露 ListCredentials + ReadCredential\n沙箱工具/browser_* 随云电脑能力启用"]
    F -- "ListCredentials (origin=routine)" --> G["Server 仅返回 routine_credential_grants 已授权条目"]
    F -- "ReadCredential (origin=routine)" --> H["Server 校验六元组与字段子集\n真解密 -> 签发 120s SecureFillLease ($BOTSEAT_CREDENTIAL_*)"]
    H -- "browser_fill_form / browser_type" --> I["Worker 内存 resolve -> botseat-computer 强校 targetHostname -> DOM 直填"]
    J["机器人设置页 / DELETE /api/credentials/routine-grants/:id"] --> K["删除记忆授权 + purge 活跃租约"]
```

### 2.2 模块职责

| 模块 | 职责 |
| --- | --- |
| `crates/botseat-db/migrations/0014_routine_credential_grants.sql` | 新建 `routine_credential_grants` 表、唯一作用域约束、字段白名单 CHECK 与索引 |
| `crates/botseat-db/src/repos/spec010_plugins.rs` & `archive/mod.rs` | `RoutineCredentialGrant` 模型与 `upsert`/`list`/`has_active`/`find_matching`/`delete` 仓储方法；在归档表清单中登记非密文表 |
| `crates/botseat-server/src/plugins/drafts_and_bitwarden.rs` & `plugins/mod.rs` | 扩展 `ApprovalDecisionBody.allow_in_routines`；新增 `GET /api/credentials/routine-grants` 与 `DELETE /api/credentials/routine-grants/:id`；实现 `list_routine_granted_credentials_core` 与 `read_credential_via_routine_grant_core`；发卡片时同时写 `type` 与 `cardKind` |
| `crates/botseat-server/src/spec005/internal_tools.rs` | `ListCredentials` / `ReadCredential` 在 `effective_origin == Some("routine")` 时走受限预授权分支，非 `routine` 后台来源及无授权情形保持 `403` |
| `crates/botseat-worker/src/spec005/internal_tool_bridge.rs` | 新增 `build_internal_tool_plan_with_frozen_and_routine_grants(ctx, frozen, has_routine_credential_grants)`（保持 `InternalToolTurnContext` 零侵入）；在 `run_origin == "routine"` 且为 `true` 时，Tier 3 `builtin` 暴露 `ListCredentials` 与 `ReadCredential` |
| `crates/botseat-worker/src/spec005/daemon_executor.rs` | `execute_routine_turn` 复用 `resolve_sandbox_for_bot`、查询 `has_active_routine_credential_grants`、装配真实沙箱能力至 `routine_frozen_plan`、传 `sandbox_handle` 至 `agent_loop.run_turn` 并挂接 `SecureFillPurgeGuard` |
| `apps/desktop/src/lib/{types.ts,api-client.ts}` & `features/chat/{ChatCards.tsx,ChatView.tsx}` & `features/workspace/BotSettingsPanel.tsx` & `i18n/` | 渲染 `credential_read_approval` 卡片（含定时任务免审批复选框）、调用 `approveApprovalRequest(..., { allowInRoutines })`、并在机器人设置面板展示/撤销该 Bot 的定时任务免审批凭据 |

## 3. 组件和接口

### 3.1 数据库结构（`0014_routine_credential_grants.sql` + `0015_credential_grant_modes.sql` + `0016_routine_credential_grant_tier_scope.sql`）

覆盖需求：1、2、4

| 字段 | 类型 | 约束 | 说明 |
| --- | --- | --- | --- |
| `id` | `UUID` | `PRIMARY KEY` | 授权记录主键（UUIDv7） |
| `owner_user_id` | `TEXT` | `NOT NULL` | 主人 ID |
| `bot_id` | `UUID` | `NOT NULL REFERENCES bots(id) ON DELETE CASCADE` | 被授权 Bot |
| `connection_id` | `UUID` | `NOT NULL REFERENCES plugin_connections(id) ON DELETE CASCADE` | 来源 Bitwarden / 1Password 连接 |
| `provider` | `TEXT` | `NOT NULL CHECK (provider IN ('bitwarden', '1password'))` | 凭据提供方 |
| `item_id` | `TEXT` | `NOT NULL` | 密码库条目 ID |
| `vault_id` | `TEXT` | `NOT NULL DEFAULT ''` | 1Password 保管库 ID（Bitwarden 为空串） |
| `item_title` | `TEXT` | `NOT NULL DEFAULT ''` | 非敏感条目标题（用于展示） |
| `account_label` | `TEXT` | `NOT NULL DEFAULT ''` | 连接账号标签 |
| `target_hostname` | `TEXT` | `NOT NULL` | 归一化目标主机名（小写、无尾点） |
| `allowed_fields` | `TEXT[]` | `NOT NULL DEFAULT '{}'`、`CHECK (<@ ARRAY['username','password','totp'])` | 允许读取的字段白名单 |
| `allow_in_chat` | `BOOLEAN` | `NOT NULL DEFAULT TRUE` | 允许在对话中免审批复用 |
| `allow_in_routines` | `BOOLEAN` | `NOT NULL DEFAULT TRUE` | 允许在无人值守定时任务中免审批复用 |
| `expires_at` | `TIMESTAMPTZ` | 可空 | 短期授权到期时间（长期授权为 `NULL`） |
| `source_approval_id` | `UUID` | `REFERENCES approval_requests(id) ON DELETE SET NULL` | 来源审批 ID（审计追踪） |
| `created_at` / `updated_at` | `TIMESTAMPTZ` | `NOT NULL DEFAULT now()` | 创建与更新时间 |
| `last_used_at` | `TIMESTAMPTZ` | 可空 | 最近一次读取时间 |

唯一键：`UNIQUE (owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname, allow_in_routines)`（将“短期仅对话”与“长期含定时任务”拆为独立行，彻底杜绝跨档字段静默提升）。同档位重复批准同一作用域时：若旧记录已过期则干净覆写；若仍有效则 `allowed_fields` 取并集、`expires_at` 遇 `NULL` 保持 `NULL` 否则取较晚时间。

### 3.2 HTTP API 契约

覆盖需求：1、4

1. **`POST /api/approvals/:id/approve`**（向后兼容扩展）
   - 请求体：`{ alwaysAllowTool?: boolean, grantMode?: "once" | "temporary" | "permanent", grantDurationSeconds?: 1800 | 3600 | 28800 | 86400, allowInRoutines?: boolean, note?: string }`
   - 行为：
     - `once`（默认）：仅执行一次性审批，不写授权表；
     - `temporary`：写入短期对话免审批授权（`allow_in_chat = true, allow_in_routines = false, expires_at = now() + duration`）；
     - `permanent`（或兼容旧 `allowInRoutines: true`）：写入长期授权（`allow_in_chat = true, allow_in_routines = true, expires_at = NULL`）；
     - 批准/拒绝时均自动入队零明文 `BotWake`（`credential_approval_decided`）唤醒 Bot 继续执行。
   - 响应：`{ approval, readLeaseDigest, routineGrant? }`
2. **`GET /api/credentials/routine-grants`**
   - 查询参数：`botId?: Uuid`、`connectionId?: Uuid`
   - 响应：`{ ok: true, grants: RoutineCredentialGrantView[] }`（仅返回当前 `auth.user_id` 名下且未删除的记录，附带连接当前状态 `connectionStatus`）。
3. **`DELETE /api/credentials/routine-grants/:id`**
   - 校验 `owner_user_id == auth.user_id`，删除记录并调用 `state.plugins.purge_connection_leases(grant.connection_id)`（或定向清理对应连接租约）+ `state.wakeup.notify()`。
   - 响应：`{ ok: true, revoked: true, id }`

### 3.3 定时任务受限内部工具逻辑

覆盖需求：2、4

1. **`ListCredentials`（当 `effective_origin == Some("routine")`）**：
   - 查询 `repo.list_routine_credential_grants(&bot.owner_user_id, Some(bot.id), None)` 并仅保留关联 `plugin_connections.status == 'ready'` 的记录；
   - 若结果为空：返回 `403 credential_tool_forbidden`（保持既有失败关闭契约）；
   - 若非空：按可选 `site` / `query` / `provider` 过滤后返回结构与标准 `ListCredentials` 完全一致的 `items` 数组（额外附带 `allowedFields` 与 `routinePreAuthorized: true`），`requiresUserChoice: false`（单条明确匹配时不阻断自动化）。
2. **`ReadCredential`（当 `effective_origin == Some("routine")`）**：
   - 校验请求字段全部属于 `username | password | totp`；
   - 调用 `repo.find_matching_routine_credential_grant(owner, bot.id, connection_id, item_id, vault_id, &requested_fields)`；
   - 未命中或连接非 `ready`：返回 `403 credential_tool_forbidden`；
   - 命中：复用 `BitwardenVaultClient` / `OnePasswordClient` 解密字段，写入 `SecureFillLease`（`target_hostname = grant.target_hostname`，`run_id = req.run_id`，`ttl = 120s`），更新 `last_used_at`，返回 `{ ok: true, deliveredToSecureFill: true, browserReference, secureFillHandle, references, targetHostname, routineGrantId, routinePreAuthorized: true, ... }`。

### 3.4 Worker 定时任务沙箱与工具计划

覆盖需求：2、3、4

- `execute_routine_turn` 中：
  - `let (sandbox, sandbox_handle, computer_opt, _sandbox_caps) = match &resolved_bot { Some(b) => self.resolve_sandbox_for_bot(b, true).await, None => (Arc::new(NoneDriver), None, None, SandboxCapabilitiesMetadata::default()) };`
  - `let has_routine_credential_grants = match resolved_bot_id { Some(bid) => Spec010PluginRepo::new(self.pool.clone()).has_active_routine_credential_grants(&owner_user_id, bid).await.unwrap_or(false), None => false };`
  - `routine_frozen_plan` 使用 `sandbox.exposes_sandbox_tools()`、`sandbox.supports_browser()`、`sandbox.supports_screen()`；
  - 调用 `build_internal_tool_plan_with_frozen_and_routine_grants(&internal_ctx, Some(&routine_frozen_plan), has_routine_credential_grants)`（仅在 `has_run_row` 为真时放行，确保每笔 `SecureFillLease` 均绑定真实 `run_id` 并被 `SecureFillPurgeGuard` 精确清理）：
    - 非后台自动化：继续暴露全部 4 个凭据工具；
    - `ctx.run_origin == "routine" && has_routine_credential_grants`：仅暴露 `ListCredentials` 与 `ReadCredential` 到 Tier 3 `builtin`；
  - 执行 `agent_loop.run_turn(&cfg, &prompt, sandbox_handle.as_ref(), self.home_store.as_deref(), CancellationToken::new())` 前创建 `SecureFillPurgeGuard`，结束后调用 `purge_now().await` 并按需 `persist_computer_workspace_revision`。

### 3.5 前端审批卡片与机器人设置撤销区

覆盖需求：1

- `apps/desktop/src/lib/types.ts`：扩展 `ChatInteractiveCard` 增加 `kind: "credential_read_approval"`，新增 `RoutineCredentialGrant`。
- `apps/desktop/src/lib/api-client.ts`：
  - `mapMetadataToInteractiveCard` 识别 `metaType === "credential-read-approval" || meta.cardKind === "credential_read_approval"`；
  - `approveApprovalRequest` 支持传递 `allowInRoutines`；
  - 新增 `listRoutineCredentialGrants(botId?: string)` 与 `revokeRoutineCredentialGrant(grantId: string)`。
- `apps/desktop/src/features/chat/ChatCards.tsx` & `ChatView.tsx`：
  - 渲染凭据读取审批卡片，展示提供方（Bitwarden / 1Password）、条目标题、账号标签、目标主机名、字段标签；
  - `pending` 状态展示复选框“同时允许该机器人在定时任务中免审批使用（限此域名与字段）”（默认 `false`）+ 批准/拒绝按钮；
  - `approved` 状态若 `allowInRoutines` 为 `true`，展示“已记住：定时任务免审批”徽章。
- `apps/desktop/src/features/workspace/BotSettingsPanel.tsx`：
  - 在机器人设置内新增“定时任务免审批凭据”区块，加载 `api.listRoutineCredentialGrants(bot.id)`，展示每条授权的标题、提供方、主机名、字段与一键“撤销”按钮（仅当存在记录或加载中时展示紧凑内容，保持界面清爽）。

## 4. 错误处理与安全不变量

- 审批卡片勾选 `allowInRoutines` 但审批本身已过期/已拒绝/非 `bitwarden_read`：保持原有错误码，不写入授权表。
- `ReadCredential` 在定时任务中遇未授权字段（如仅记住 `password` 却请求 `totp`）、`vaultId` 不匹配、连接状态降级为 `error`/`needs_auth` 或授权已撤销：一律失败关闭返回 `403`。
- `SecureFillLease` 仍由 `SecureFillPurgeGuard` 在轮次结束/取消时主动清空，且受 120s TTL 与 `botseat-computer` 实机 `location.hostname` 强校验双重保护。
- 全链路零明文：数据库 `routine_credential_grants`、HTTP 管理 API、`channel_messages`、`run_items`、`event_log` 均绝不存储或输出明文凭据。

## 5. 测试与验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §3.1、§3.2、§3.5 | PG17 集成测试（`spec010_4_credentials_pg` 新增用例）+ 桌面端 Vitest 卡片映射与勾选交互单测 + `npx tsc --noEmit` |
| 需求 2 | §3.1、§3.3、§3.4 | PG17 集成测试（验证无授权 403、有授权受限 `ListCredentials`/`ReadCredential`、字段越权 403、撤销立即失效、零明文断言） |
| 需求 3 | §3.4 | `botseat-worker` 单元测试（定时任务工具计划、云电脑沙箱装配与回退） |
| 需求 4 | §3.1–§4 | `spec004_2_prefix_and_parity` + `spec010_4_credentials_pg` + `cargo fmt` + `cargo clippy` + `check-tool-contracts.mjs` + 独立 Agent 复核 |
