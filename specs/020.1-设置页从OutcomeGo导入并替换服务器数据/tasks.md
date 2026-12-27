# 任务清单 - 设置页从 OutcomeGo 导入并替换服务器数据（人话版）

状态：IN_REVIEW

需求见 [requirements.md](requirements.md)，设计见 [design.md](design.md)。

## 状态说明

- `TODO` / `IN_PROGRESS` / `BLOCKED` / `IN_REVIEW` / `DONE` / `CANCELLED`
- 只有 `状态：DONE` 的任务才能勾选成 `[x]`

---

## 阶段 1：服务端与 CLI

- [x] 1.1 服务端替换票据与替换导入
  - 状态：DONE
  - 这一步到底做什么：新增所有者鉴权的 `prepare_replace` 接口与 `Purpose::Replace`；导入接口识别替换票据，事务内清空全部业务表后复用原导入；用 `StashedFiles` 暂存并替换数据目录，提交后撤销旧会话与连接器。
  - 做完你能看到什么：已初始化的服务器可被 OutcomeGo 归档整体替换，失败时保持原样。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.1、§3.1、§3.2、§4.1
  - 主要改哪里：
    - `crates/botseat-server/src/auth/setup.rs`
    - `crates/botseat-server/src/router.rs`
    - `crates/botseat-server/tests/auth_integration.rs`
  - 这一步先不做什么：不做合并导入与自动备份。
  - 怎么算完成：
    1. 非所有者 / 未登录 / 企业空间无法取得票据；
    2. 篡改归档时数据库与文件不变；成功后仅剩 OutcomeGo 账号，旧文件删除、认证密钥保留，旧会话 401。
  - 怎么验证：
    - `cargo test -p botseat-server --lib stash_restores`
    - `bash scripts/test-db.sh -p botseat-server --test auth_integration`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.3，需求 3 / 验收 3.1 ~ 3.5
  - 对应设计：`design.md` §2.3.1、§3.1、§3.2、§4.1

- [x] 1.2 CLI 与 Tauri 透传票据、放开局域网 HTTP
  - 状态：DONE
  - 这一步到底做什么：`migrate push` 接收 `uploadTicket` 并跳过 prepare；`setup_url` 放开私有网段 HTTP；Tauri `MigrationTarget::Connected` 增加 `upload_ticket` 并作为密钥脱敏。
  - 做完你能看到什么：桌面端可把票据交给 CLI，推送到 `http://10.x.x.x` 等局域网服务器。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §3.3
  - 主要改哪里：
    - `crates/botseat-cli/src/commands/migrate.rs`
    - `apps/desktop/src-tauri/src/local_deploy/mod.rs`
  - 这一步先不做什么：不改源端导出逻辑。
  - 怎么算完成：
    1. 局域网 / 回环 / ULA HTTP 通过，公网 HTTP 拒绝；
    2. 真实 CLI 以替换票据推送成功且输出不含票据。
  - 怎么验证：
    - `cargo test -p botseat-cli --lib migration_destination`
    - `cargo test --lib migration_target`（`apps/desktop/src-tauri`）
    - `BOTSEAT_TEST_SETUP_CLI=$PWD/target/debug/botseat bash scripts/test-db.sh -p botseat-server --test auth_integration live_outcomego_push -- --ignored`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1、4.2
  - 对应设计：`design.md` §3.3

## 阶段 2：桌面端

- [x] 2.1 设置页入口、替换模式向导与登出衔接
  - 状态：DONE
  - 这一步到底做什么：“当前服务器”分组新增导入行与弹窗；向导新增 `prepareReplace` 替换模式（危险提示、确认词、先取票据）；认证状态新增 `holdUnauthorized`；完成后调用 `onSignOut`。
  - 做完你能看到什么：设置页点击“导入”即可选择本机或 SSH 的 OutcomeGo 并替换当前服务器数据，完成后回到登录页。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 5
    - `design.md` §2.3.2、§3.4
  - 主要改哪里：
    - `apps/desktop/src/features/settings/ServerSection.tsx`
    - `apps/desktop/src/features/settings/OutcomeGoMigrateWizard.tsx`
    - `apps/desktop/src/features/settings/SettingsView.tsx`
    - `apps/desktop/src/stores/auth.ts`
    - `apps/desktop/src/lib/api-client.ts`、`apps/desktop/src/lib/host-bridge.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`、`apps/desktop/src/i18n/en-US.ts`
  - 这一步先不做什么：不改初始化流程中的迁移入口。
  - 怎么算完成：
    1. 企业空间 / 托管 Web 不显示入口；
    2. 未输入确认词时按钮禁用；票据被拒时不启动迁移；完成后点击登录触发登出。
  - 怎么验证：
    - `npx vitest run src/features/settings/__tests__/OutcomeGoMigrateWizard.test.tsx src/test/settings-server-section.test.tsx`
    - `npx tsc --noEmit`
  - 对应需求：`requirements.md` 需求 1、需求 2 / 验收 2.1、2.2，需求 5
  - 对应设计：`design.md` §2.3.2、§3.4

## 阶段 3：验收

- [ ] 3.1 独立 Agent 复核与实机验收
  - 状态：IN_REVIEW
  - 进展：第 1 轮独立复核无阻塞问题；已整改两项高风险建议（申请票据前停止运行中机器人 + `lock_timeout`/`server_busy`；连接器改为 `stop_and_wipe_all`）。PG17 集成与真实 CLI + Docker 源端到端测试通过。第 2 轮独立复核确认整改正确、无新增重要问题（剩余 nit 均为可接受取舍）。待桌面端实机验收（替换会清空目标服务器，需用户确认验收目标）。
  - 这一步到底做什么：委派独立 Agent 复核（最多 2 轮）；在桌面端连接真实个人服务器执行一次本机 / SSH 替换导入。
  - 做完你能看到什么：复核意见已整改，实机导入成功并可用 OutcomeGo 账号登录。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 全部
    - `design.md` §6
  - 主要改哪里：按复核意见
  - 这一步先不做什么：不在未经确认的调试服务器上执行替换（会清空其数据）。
  - 怎么算完成：
    1. 复核无未处理的重要问题；
    2. 实机导入成功。
  - 怎么验证：桌面端实机操作 + 复核报告
  - 对应需求：`requirements.md` 成功定义
  - 对应设计：`design.md` §6
