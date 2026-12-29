# 任务清单 - 定时任务凭据免审批授权与云电脑复用

状态：DONE

## 阶段一：数据库迁移与仓储基座

- [x] **T1：新增 `0014_routine_credential_grants.sql` 迁移与 `Spec010PluginRepo` 仓储方法**
  - 状态：DONE
  - 依赖：无
  - 需求关联：`requirements.md` 需求 1、需求 2、需求 4
  - 设计关联：`design.md` §3.1
  - 上下文入口：`crates/botseat-db/migrations/`、`crates/botseat-db/src/repos/spec010_plugins.rs`、`crates/botseat-db/src/archive/mod.rs`
  - 这一步到底做什么：新增 PG17 迁移创建 `routine_credential_grants` 表与约束；在 `Spec010PluginRepo` 实现 `RoutineCredentialGrant` 结构体及 `upsert`（合并字段）、`list`、`has_active`、`find_matching`（校验字段子集并更新 `last_used_at`）、`delete` 方法；如归档表列表需要同步则补齐。
  - 验收标准：迁移可干净执行，字段白名单与唯一作用域约束生效，Bot/连接删除自动级联清除。
  - 验证方式：`bash scripts/test-db.sh -p botseat-db --test pg17_integration`

## 阶段二：服务端审批记忆、管理 API 与定时任务受限凭据路由

- [x] **T2：扩展审批卡片元数据、审批勾选记忆与授权列表/撤销 HTTP API**
  - 状态：DONE
  - 依赖：T1
  - 需求关联：`requirements.md` 需求 1、需求 4
  - 设计关联：`design.md` §3.2
  - 上下文入口：`crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`、`crates/botseat-server/src/plugins/mod.rs`
  - 这一步到底做什么：发审批卡片时同时写 `type: "credential-read-approval"` 与 `cardKind: "credential_read_approval"`；`approve_approval_request` 接收 `allowInRoutines` 并在勾选时写入/合并 `routine_credential_grants` 并回写卡片元数据；注册 `GET /api/credentials/routine-grants` 与 `DELETE /api/credentials/routine-grants/:id`（撤销时同步清理活跃租约）。
  - 验收标准：不勾选时保持纯一次性审批；勾选时记忆最小权限并可列表查看与撤销。
  - 验证方式：PG17 集成测试 `spec010_4_credentials_pg`

- [x] **T3：打通 `ListCredentials` 与 `ReadCredential` 的定时任务受限预授权分支**
  - 状态：DONE
  - 依赖：T1、T2
  - 需求关联：`requirements.md` 需求 2、需求 4
  - 设计关联：`design.md` §3.3
  - 上下文入口：`crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`、`crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步到底做什么：在 `effective_origin == Some("routine")` 下，为存在有效记忆授权的 Bot 放行受限 `ListCredentials`（仅返回已记忆项）和 `ReadCredential`（严格匹配六元组与字段子集、真解密并签发绑定 `target_hostname` 的 120s `SecureFillLease`）；无授权/越权字段/撤销后/非 `routine` 后台来源一律 `403`。
  - 验收标准：端到端加密解密与 `SecureFillLease` 解析通过，全链路零明文。
  - 验证方式：`bash scripts/test-db.sh -p botseat-server --test spec010_4_credentials_pg`

## 阶段三：Worker 定时任务云电脑复用与工具计划

- [x] **T4：改造 `execute_routine_turn` 复用 Bot 云电脑沙箱并按授权条件暴露 Tier 3 凭据工具**
  - 状态：DONE
  - 依赖：T1、T3
  - 需求关联：`requirements.md` 需求 2、需求 3、需求 4
  - 设计关联：`design.md` §3.4
  - 上下文入口：`crates/botseat-worker/src/spec005/internal_tool_bridge.rs`、`crates/botseat-worker/src/spec005/daemon_executor.rs`
  - 这一步到底做什么：新增 `build_internal_tool_plan_with_frozen_and_routine_grants(ctx, frozen, has_routine_credential_grants)`，定时任务存在有效授权且具备真实 `runs` 行时仅在 Tier 3 `builtin` 暴露 `ListCredentials` + `ReadCredential`；`routines.rs` 建 `runs` 行前补齐 `channel_members` 回退解析 `bot_id`；`execute_routine_turn` 复用 `resolve_sandbox_for_bot` 挂载非 `headless_only` Bot 的云电脑沙箱（无云电脑自动回退 `NoneDriver`），透传 `sandbox_handle`/`computer_id`，挂接 `SecureFillPurgeGuard` 并在结束时回写 `workspace_revision`。
  - 验收标准：不改写顶层 Tier 1 `tools`，前缀稳定性回归全通；有云电脑 Bot 定时任务获得真实浏览器/Shell 能力，无云电脑优雅回退。
  - 验证方式：`cargo test -p botseat-worker --lib` 与 `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`

## 阶段四：桌面端审批卡片与机器人设置撤销界面

- [x] **T5：实现桌面端凭据审批卡片（含定时任务免审批复选框）及机器人设置页撤销列表**
  - 状态：DONE
  - 依赖：T2
  - 需求关联：`requirements.md` 需求 1
  - 设计关联：`design.md` §3.5
  - 上下文入口：`apps/desktop/src/lib/{types.ts,api-client.ts}`、`apps/desktop/src/features/chat/{ChatCards.tsx,ChatView.tsx}`、`apps/desktop/src/features/workspace/BotSettingsPanel.tsx`、`apps/desktop/src/i18n/`
  - 这一步到底做什么：映射并渲染 `credential_read_approval` 卡片（兼容 `type` 与 `cardKind`），提供默认未勾选的“允许该机器人在定时任务中免审批使用（限此域名与字段）”复选框与批准/拒绝按钮；在 `BotSettingsPanel` 展示该 Bot 已记忆的定时任务免审批凭据并支持一键撤销；补齐中英文 i18n 与 Vitest 单测。
  - 验收标准：TypeScript 零报错，卡片映射/复选框/撤销交互单测通过。
  - 验证方式：`cd apps/desktop && npx tsc --noEmit && npx vitest run src/test/presentation-and-cards.test.tsx`

## 阶段五：全量门禁验证、同步预览与独立复核

- [x] **T6：全链路测试、门禁校验、`sync-preview.sh` 同步与独立 Agent 复核闭环**
  - 状态：DONE（全部自动化测试、PG17 回归、桌面端 `tsc`/Vitest、工程门禁与 2 轮独立复核均已通过，详见 `docs/20261229-定时任务凭据免审批授权与云电脑复用验收记录.md`）
  - 依赖：T1–T5
  - 需求关联：`requirements.md` 需求 1–4
  - 设计关联：`design.md` §5
  - 上下文入口：整个工作树与 `local/preview`
  - 这一步到底做什么：运行 `node scripts/check-tool-contracts.mjs`、`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、PG17 集成测试（`spec010_4_credentials_pg`、`spec004_2_prefix_and_parity`、`pg17_integration`）、前端 `tsc` + `vitest`；执行 `sync-preview.sh` 同步主目录；委派独立 Agent 复核并完成整改直至 APPROVE；更新本清单状态与验收记录。
  - 验收标准：全部自动化测试与工程门禁全绿，独立复核通过。
  - 验证方式：完整命令输出留痕并写入 `docs/` 验收记录。
