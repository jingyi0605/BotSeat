# 需求文档 - 定时任务凭据免审批授权与云电脑复用

状态：DONE

## 简介

在 [Spec 010.4](../010.4-Bitwarden凭据解密与读取闭环/requirements.md) 中，Bitwarden / Vaultwarden 与 1Password 凭据插件已具备纯 Rust 真解密与零明文浏览器自动填充闭环，但存在两项面向无人值守自动化场景的限制：

1. 所有凭据读取均强制按次人工审批，且后台定时任务（`run_origin = "routine"`）硬禁用了全部凭据工具，导致已获信任的内网巡检/运维类定时任务无法读取指定账号；
2. 独立定时任务执行器（`execute_routine_turn`）固定使用 `NoneDriver`，未复用 Bot 绑定的云电脑沙箱，导致定时任务即使获批也无法操作浏览器完成登录巡检。

本 Spec 在严守“零明文进上下文/日志/DB”“最小权限范围绑定”“主机名强校验”的前提下，将定时任务凭据预授权简化为**审批卡片上的记忆选项 + 设置页一键撤销**，并打通定时任务复用 Bot 云电脑沙箱的完整链路。

## 术语表

- **System**：BotSeat 全栈系统（`botseat-db`、`botseat-server`、`botseat-worker`、`apps/desktop`）。
- **RoutineCredentialGrant（定时任务免审批凭据授权）**：持久化于 PG17 `routine_credential_grants` 表的最小权限记忆记录，严格绑定 `(owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname, allowed_fields)`，不包含任何明文凭据。
- **CredentialReadApprovalCard（凭据读取审批卡片）**：Bot 调用 `RequestCredentialReadApproval` 后发布到主人 DM 频道的交互卡片，承载提供商、条目标题、目标主机名、请求字段以及“允许在定时任务中免审批使用”复选框。
- **SecureFillLease**：服务端内存中短时保存（120s TTL）的解密明文租约，由不透明引用 `$BOTSEAT_CREDENTIAL_<FIELD>_<HEX>` 索引，仅在 Worker → `botseat-computer` 内存通道解析。

## 范围说明

### In Scope

1. PG17 迁移新增 `routine_credential_grants` 表及 `Spec010PluginRepo` 读写/合并/匹配/撤销仓储方法（含 Bot / 连接级联删除与归档表注册）。
2. `POST /api/approvals/:id/approve` 支持 `allowInRoutines?: boolean`，对 `bitwarden_read` 审批在勾选时原子记忆 `RoutineCredentialGrant` 并回写 DM 卡片状态；新增 `GET /api/credentials/routine-grants` 与 `DELETE /api/credentials/routine-grants/:id` 管理接口。
3. 后台定时任务（`run_origin = "routine"`）受限凭据通路：
   - 仅当该 Bot 存在有效（关联连接为 `ready`）的 `routine_credential_grants` 时，在 Tier 3 `builtin` 中暴露 `ListCredentials` 与 `ReadCredential`（仍隐藏 `RequestCredentialReadApproval` 与 `GetCredentialProviderStatus`）；
   - `ListCredentials` 在定时任务中仅返回已记忆的授权条目，绝不扫描未授权密码库条目；
   - `ReadCredential` 在定时任务中严格校验六元组及字段子集后解密并签发 120s `SecureFillLease`，强制绑定已记忆的 `target_hostname` 与零明文直填；未授权条目、未授权字段、非 `routine` 后台来源（如 `curation`）一律 `403` 拒绝。
4. Worker 定时任务（`execute_routine_turn`）复用 `resolve_sandbox_for_bot` 为非 `headless_only` Bot 挂载其云电脑沙箱（无云电脑或不可达时优雅回退 `NoneDriver`），并将沙箱工具/浏览器/桌面能力纳入 `routine_frozen_plan`、挂载 `SecureFillPurgeGuard` 确保轮次结束清理租约。
5. 桌面端（`apps/desktop`）：
   - 补齐 `credential_read_approval` 聊天交互卡片渲染（兼容 `type: "credential-read-approval"` 与历史 `cardKind: "credential_read_approval"`），提供“同时允许该机器人在定时任务中免审批使用（限当前域名与字段）”复选框（默认不勾选）与批准/拒绝操作；
   - 在机器人设置面板（`BotSettingsPanel`）提供该 Bot 已记忆的定时任务免审批凭据列表与一键撤销功能，覆盖中英文双语文案。

### Out of Scope

- 为普通人工对话（`chat`）跳过 Bitwarden / 1Password 按次审批（本 Spec 仅针对定时任务 `routine` 免审批，交互对话仍保持按次审批）。
- 放宽 `SecureFillLease` 主机名强校验或允许 `$BOTSEAT_CREDENTIAL_*` 进入 `Shell` / `browser_run_code`。
- 新增独立的全屏密码库授权管理页面（复用聊天审批卡片与机器人设置面板，保持界面简洁）。
- 移动端 Flutter UI 改造（后端协议向后兼容，移动端后续按需复用同一接口）。

## 需求

### 需求 1：审批卡片一键记忆定时任务免审批授权与撤销管理

**用户故事：** 作为 BotSeat 用户，我希望在平时批准 Bot 读取某个 Bitwarden / 1Password 登录项时，可以直接勾选“允许该机器人在定时任务中免审批使用”，并在需要时于机器人设置里查看和撤销，而无需反复配置复杂规则。

#### 验收标准

1. WHEN Bot 调用 `RequestCredentialReadApproval` 生成审批卡片 THEN System SHALL 在 DM 频道消息元数据同时写入 `type: "credential-read-approval"` 与 `cardKind: "credential_read_approval"`，桌面端 SHALL 渲染包含提供商、条目标题、目标主机名、请求字段及默认未勾选的“允许该机器人在定时任务中免审批使用”复选框的交互卡片。
2. WHEN 用户在审批卡片勾选该选项并点击批准（`POST /api/approvals/:id/approve` 携带 `allowInRoutines: true`）THEN System SHALL 在批准本次请求的同时，向 PG17 `routine_credential_grants` 写入或合并（字段取并集）绑定 `(owner_user_id, bot_id, connection_id, item_id, vault_id, target_hostname, allowed_fields)` 的授权记录，并将 `allowInRoutines: true` 回写至卡片元数据。
3. WHEN 用户未勾选该选项点击批准 THEN System SHALL 仅执行原有一次性审批语义，不写入 `routine_credential_grants`。
4. WHEN 用户调用 `GET /api/credentials/routine-grants` 或打开机器人设置面板 THEN System SHALL 仅返回当前主人（可按 `botId` 过滤）的非敏感授权元数据（条目标题、提供商、主机名、已授权字段、最近使用时间），绝不含任何明文凭据；WHEN 用户点击撤销（`DELETE /api/credentials/routine-grants/:id`）THEN System SHALL 删除授权记录并立刻清理关联 Bot/连接的活跃 `SecureFillLease`。

### 需求 2：定时任务受限放行已授权凭据且保持零明文与最小权限

**用户故事：** 作为使用定时巡检的用户，我希望已被我记住授权的凭据在定时任务执行时可以自动解密并零明文填入对应域名网页，而未被授权的条目、字段或其他后台任务依然被严格拦截。

#### 验收标准

1. WHEN Bot 没有有效的 `routine_credential_grants`（或关联插件连接非 `ready`）且处于 `run_origin = "routine"` THEN System SHALL 继续隐藏所有凭据工具，且服务端对 `ListCredentials` / `ReadCredential` 返回 `403 credential_tool_forbidden`（与 Spec 010.4 行为 100% 一致）。
2. WHEN Bot 存在有效 `routine_credential_grants` 且处于 `run_origin = "routine"` THEN Worker SHALL 在 Tier 3 `builtin` 中仅暴露 `ListCredentials` 与 `ReadCredential`（仍隐藏 `RequestCredentialReadApproval` 与 `GetCredentialProviderStatus`，且顶层 Tier 1 `tools` 保持不变）。
3. WHEN 定时任务调用 `ListCredentials` THEN System SHALL 仅从 `routine_credential_grants` 返回该 Bot 已获预授权且连接为 `ready` 的登录项元数据（含 `targetHostname` 与 `allowedFields`），绝不扫描或返回密码库中其他未授权条目。
4. WHEN 定时任务调用 `ReadCredential` 请求已授权条目与字段子集 THEN System SHALL 免人工审批完成真解密、更新 `last_used_at`、签发绑定该 `grant.target_hostname` 与当前 `run_id` 的 120s `SecureFillLease`，并仅返回 `$BOTSEAT_CREDENTIAL_*` 不透明引用；WHEN 请求未授权条目、越权字段、其他 Bot 授权、已撤销授权或 `curation` 等非 `routine` 后台来源 THEN System SHALL 一律返回 `403 credential_tool_forbidden`。

### 需求 3：定时任务复用 Bot 云电脑沙箱完成网页自动化

**用户故事：** 作为给运维 Bot 配置了云电脑的用户，我希望该 Bot 的定时任务也能复用其云电脑浏览器和 Shell，从而端到端自动登录并巡检 Web 管理台。

#### 验收标准

1. WHEN `execute_routine_turn` 执行已绑定 Bot 的定时任务且该 Bot 不是 `headless_only` 且存在可用云电脑 THEN Worker SHALL 复用 `resolve_sandbox_for_bot(bot, true)` 挂载云电脑沙箱，在 `routine_frozen_plan` 中按真实能力启用沙箱/浏览器/桌面工具，并将 `sandbox_handle` 与 `computer_id` 传入 `NativeAgentLoop`。
2. WHEN Bot 为 `headless_only`、未配置云电脑或云电脑暂不可达 THEN `execute_routine_turn` SHALL 优雅回退至 `NoneDriver`，不影响既有纯文本/插件定时任务。
3. WHEN 带有云电脑或凭据租约的定时任务结束或被取消 THEN Worker SHALL 通过 `SecureFillPurgeGuard` 主动清理本次 `run_id` 的全部 `SecureFillLease`，并在工作区有变更时回写 `workspace_revision`。

### 需求 4：兼容性、前缀缓存稳定性与零明文不变量

**用户故事：** 作为系统维护者，我希望本次升级不破坏现有 Spec 010.4 交互审批、Spec 004.2 前缀缓存稳定性及全链路零明文不变量。

#### 验收标准

1. WHEN 运行 `spec004_2_prefix_and_parity` 与 `spec010_4_credentials_pg` PG17 集成测试 THEN 全部既有测试 SHALL 保持通过，顶层 `tools` 不可变与前缀 SHA 稳定性零回归。
2. WHEN 定时任务通过 `routine_credential_grants` 完成 `ListCredentials` → `ReadCredential` → `browser_fill_form` 全链路 THEN `channel_messages`、`run_items`、`event_log`、`routine_credential_grants` 与工具返回输出中 SHALL 均不包含任何明文密码或 TOTP。
3. WHEN 删除 Bot 或删除/断连对应 Bitwarden/1Password 连接 THEN 对应 `routine_credential_grants` SHALL 随外键级联清理或因连接非 `ready` 立即失效。

## 非功能需求

### 非功能需求 1：安全边界与克制设计

- 复选框默认不勾选，只有主人显式勾选后才持久化授权。
- 严格遵守最小权限：按 `(bot_id, connection_id, item_id, vault_id, target_hostname, allowed_fields)` 绑定，不引入通配域名或全库免审批。

### 非功能需求 2：可维护性与兼容性

- 复用 Spec 010.4 现有的 `BitwardenVaultClient`、`OnePasswordClient`、`SecureFillLease`、Worker 安全填充拦截器与 `botseat-computer` 域名校验，不复制解密或填充状态机。
- 历史仅含 `cardKind: "credential_read_approval"` 的聊天消息与新消息同时兼容渲染。

## 成功定义

- PG17 迁移 `0014_routine_credential_grants.sql` 及仓储单测/集成测试通过。
- 新增 PG17 端到端集成测试覆盖：审批勾选记忆 → 字段合并 → 定时任务受限 `ListCredentials`/`ReadCredential` → 越权字段/未授权条目/撤销后立即 `403` 拒绝 → 零明文断言。
- Worker 单测覆盖定时任务工具计划裁剪、沙箱驱动解析与安全填充闭环。
- 桌面端 `npx tsc --noEmit` 与 Vitest 卡片/映射单测全通。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`node scripts/check-tool-contracts.mjs` 通过，独立 Agent 复核（≤2 轮）通过并同步至 `local/preview`。
