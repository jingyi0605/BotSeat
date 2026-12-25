# 任务清单 - 邮件收发与钉钉工作区（人话版）

状态：Done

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
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：原生 IMAP / SMTP 邮件引擎与清单对齐

- [x] 1.1 引入纯 Rust IMAP / SMTP / MIME 依赖并验证 `cargo-deny`
  - 状态：DONE
  - 这一步到底做什么：在工作区与 `botseat-plugins` 引入 `async-imap`、`lettre`（`tokio1-rustls-tls`）、`mail-parser`、`tokio-rustls`、`rustls`、`webpki-roots`，确保零重复 TLS 栈且许可合规。
  - 做完你能看到什么：`cargo check -p botseat-plugins` 与 `cargo deny check` 通过。
  - 先依赖什么：无
  - 开始前先看：`design.md` §1.3「技术约束」
  - 主要改哪里：`Cargo.toml`、`crates/botseat-plugins/Cargo.toml`
  - 这一步先不做什么：不改 `botseat-core` 依赖（保持纯领域零 IO）。
  - 怎么算完成：1. 依赖解析成功；2. `cargo deny check` 零错误。
  - 怎么验证：`cargo check -p botseat-plugins && cargo deny check`
  - 对应需求：`requirements.md` 需求 1、非功能需求 3
  - 对应设计：`design.md` §1.3

- [x] 1.2 实现原生邮件设置探测、DMARC/DKIM 校验与 IMAP/SMTP 核心客户端
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins/src/connectors/email/` 实现 `settings.rs`、`auth.rs`、`mailbox.rs`，支持隐式 TLS/STARTTLS/本地桥接、服务商自动探测、线程搜索、不标已读全文阅读、附件文本截断与二进制落盘、草稿存 `\Drafts`、原生 SMTP 发信与 `\Sent` 存档、`poll_new_mail` 增量轮询。
  - 做完你能看到什么：不依赖 HTTP 网关即可完成全部 IMAP/SMTP 操作，并带本地协议仿真器端到端单测。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1、2、3、4；`design.md` §3.1 ～ §3.3
  - 主要改哪里：`crates/botseat-plugins/src/connectors/email/`、`crates/botseat-plugins/src/connectors/mod.rs`、`crates/botseat-plugins/src/connectors/comm.rs`、`crates/botseat-plugins/src/connectors/dispatcher.rs`
  - 这一步先不做什么：不破坏 `SMTP_GATEWAY_URL` 兼容逻辑。
  - 怎么算完成：1. 全部邮件工具分发就绪；2. 本地协议仿真器覆盖搜索、读线程、读附件、存草稿、审核发信、轮询去重与 DMARC 校验。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 1、2、3、4
  - 对应设计：`design.md` §3.1 ～ §3.3

- [x] 1.3 更新 `email` 插件清单、技能与本地化文案
  - 状态：DONE
  - 这一步到底做什么：将 `email` 清单对齐 `OutcomeGo`，声明 `ListEmailInboxes`、`SearchEmailThreads`、`ReadEmailThread`、`ReadEmailAttachment`（带完整 JSON Schema）、`host_only` 的 `send_reviewed_email`/`poll_new_mail` 及嵌入 `email-mailbox` 技能。
  - 做完你能看到什么：安装 `email` 插件后自动同步 `email-mailbox` 技能，Bot 仅看到 4 个只读工具，绝不泄露 `send_reviewed_email` / `poll_new_mail`。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 2；`design.md` §3.3、§4.1
  - 主要改哪里：`crates/botseat-plugins/src/connectors/catalog.rs`、`crates/botseat-plugins/plugins/email/`
  - 这一步先不做什么：不改其他连接器清单。
  - 怎么算完成：1. 清单校验与 host-only 隔离测试全绿；2. `email-mailbox` 技能可正常同步。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1
  - 对应设计：`design.md` §3.3、§4.1

---

## 阶段 2：审核外发、连接探活与新邮件例程唤醒闭环

- [x] 2.1 接入 `DraftExternalMessage` 内置工具并升级邮箱审核发送与登录探活
  - 状态：DONE
  - 这一步到底做什么：遵循工具注入规范将 `DraftExternalMessage` 注册为 Tier 3 `builtin` 工具并实现服务端路由；升级 `drafts_and_bitwarden.rs` 解密邮箱密码走原生 SMTP（保留发前二次账号核验、幂等与 180s 超时收敛）；在 `connect_connection`/`test_connection` 中对原生邮箱做真实 IMAP 登录探活与脱敏报错。
  - 做完你能看到什么：Bot 可通过 `CallTool("builtin", "DraftExternalMessage", ...)` 创建审核卡片，主人点发送后经二次核验由原生 SMTP 真实发信；填错邮箱密码时连接立刻报明确错误且不泄露密码。
  - 先依赖什么：1.2、1.3
  - 开始前先看：`requirements.md` 需求 1、3；`design.md` §3.4；`docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - 主要改哪里：`crates/botseat-core/src/tool_contracts.rs`、`crates/botseat-worker/src/spec005/internal_tool_bridge.rs`、`crates/botseat-server/src/spec005/internal_tools.rs`、`crates/botseat-server/src/plugins/drafts_and_bitwarden.rs`、`crates/botseat-server/src/plugins/connections.rs`
  - 这一步先不做什么：不向顶层 `tools` 添加任何新工具（坚持 Tier 3）。
  - 怎么算完成：1. 服务端 Parity 守卫测试通过；2. 前缀稳定性测试通过；3. PG17 集成测试验证探活、首次/二次校验与审核发送。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling` 及邮箱专项 PG17 测试
  - 对应需求：`requirements.md` 需求 1、3
  - 对应设计：`design.md` §3.4

- [x] 2.2 打通 Worker 内置邮箱轮询、去重事件与例程唤醒 Bot
  - 状态：DONE
  - 这一步到底做什么：在 `runtime_bridge.rs` 加入内置连接器事件轮询适配器与间隔节流；升级 `event_poller.rs` 支持 JSON 游标、`type = "email"` 触发器（`inbox`/`from`/`requireAuthPass`）、`<email_received>` 包装与去重创建 `routine_executions` + `routine_execution` 任务，打通 `AutomationQueueHandler` 唤醒 Bot。
  - 做完你能看到什么：新邮件到达后自动去重触发例程并执行 `BotRunExecutor`，重复轮询同一封邮件只触发一次，自发邮件与未过认证邮件按规则拦截。
  - 先依赖什么：1.2、2.1
  - 开始前先看：`requirements.md` 需求 4；`design.md` §3.5
  - 主要改哪里：`crates/botseat-worker/src/plugins/event_poller.rs`、`crates/botseat-worker/src/plugins/runtime_bridge.rs`、`crates/botseat-worker/src/spec005/routines.rs`、`crates/botseat-server/src/spec005/routines.rs`
  - 这一步先不做什么：不破坏现有 `type = "plugin"` 触发器与 webhook 触发器。
  - 怎么算完成：1. PG17 集成测试验证「新邮件 → 去重事件 → 创建执行记录 → `AutomationQueueHandler` 唤醒 Bot」全链路；2. 现有 `spec010_plugins_worker_pg` 回归全绿。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --test spec010_plugins_worker_pg` 及新邮件唤醒专项测试
  - 对应需求：`requirements.md` 需求 4
  - 对应设计：`design.md` §3.5

---

## 阶段 3：钉钉个人工作区（`dingtalk-workspace` / `dws`）全栈实现

- [x] 3.1 嵌入 `dingtalk-workspace` 真实上游资产、技能、脚本与 `usageTips`
  - 状态：DONE
  - 这一步到底做什么：同步 `OutcomeGo/packages/plugins/dingtalk-workspace` 全部真实资产到 `crates/botseat-plugins/plugins/dingtalk-workspace/`，更新 `PluginManifest`（支持 `usageTips` 与 `installationSteps`）、`catalog.rs`（`v1.0.68` 四平台真实 SHA-256、双技能、8 条使用示例）及 `builtin_plugin_package_files`。
  - 做完你能看到什么：安装 `dingtalk-workspace` 后自动同步 `dingtalk-setup` 与 `dingtalk-workspace` 两个完整技能，`/api/plugins` 返回 `usageTips`，服务端可取得全部 7 个脚本文件。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 5；`design.md` §4.1
  - 主要改哪里：`crates/botseat-plugins/plugins/dingtalk-workspace/`、`crates/botseat-plugins/src/manifest.rs`、`crates/botseat-plugins/src/connectors/catalog.rs`、`crates/botseat-plugins/src/connectors/locales.rs`、`crates/botseat-server/src/plugins/lifecycle.rs`
  - 这一步先不做什么：不改动 `dingtalk-bot` 连接协议。
  - 怎么算完成：1. 资产 SHA-256 与 7 个脚本完整性测试通过；2. `/api/plugins` 与 `/api/plugins/dingtalk-workspace/package` 返回完整元数据。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1
  - 对应设计：`design.md` §4.1

- [x] 3.2 在 `botseat-computer` 实现真实 `DingTalkRuntime` 并在 `botseat-server` 挂载 Runtime 路由
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-computer` 实现 `DingTalkRuntime`（替换 `/v1/dingtalk` echo 占位实现）；在 `botseat-server` 实现 `GET/POST /api/plugins/dingtalk-workspace/runtime`（含 `/api/v0/` 别名），完成安装态/企业策略校验、入参校验与 Computer 转发。
  - 做完你能看到什么：调用 `/api/v0/plugins/dingtalk-workspace/runtime` 能真实驱动 Bot Computer 检查 DWS 状态、安装/升级、发起设备流授权并交互回答 scope/domains 或取消操作。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md` 需求 5 / 验收 5.2、5.3；`design.md` §4.2、§4.3
  - 主要改哪里：`crates/botseat-computer/src/dingtalk.rs`、`crates/botseat-computer/src/lib.rs`、`crates/botseat-computer/src/routes/mod.rs`、`crates/botseat-server/src/plugins/dingtalk.rs`、`crates/botseat-server/src/plugins/mod.rs`
  - 这一步先不做什么：不在 Server 侧缓存或保存任何 DWS 登录凭据。
  - 怎么算完成：1. `botseat-computer` 单元测试覆盖全部输出解析与 mock 脚本状态机；2. `botseat-server` PG17 测试覆盖 GET/POST、未安装 409、非法参数 400、Computer 转发 200/503。
  - 怎么验证：`cargo test -p botseat-computer` 与 `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.2、5.3
  - 对应设计：`design.md` §4.2、§4.3

- [x] 3.3 实现桌面端 `DingTalkWorkspacePanel` 设置界面与 `usageTips` 快捷填入
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop` 补充类型定义、API 客户端方法、`DingTalkWorkspacePanel` 组件（状态、版本、安装/升级/授权/重连/刷新/取消、2s 轮询、浏览器授权跳转、scope/domains 表单、企业 CLI 未开通提示）及中英文 i18n，并在 `PluginsView` 挂载面板与 `usageTips`。
  - 做完你能看到什么：桌面端插件市场打开「钉钉工作区」即可可视化完成 DWS 安装、升级、扫码授权和示例提示词一键填入对话框。
  - 先依赖什么：3.1、3.2
  - 开始前先看：`requirements.md` 需求 5 / 验收 5.4；`design.md` §4.4
  - 主要改哪里：`apps/desktop/src/lib/types.ts`、`apps/desktop/src/lib/api-client.ts`、`apps/desktop/src/lib/demo-adapter.ts`、`apps/desktop/src/features/plugins/DingTalkWorkspacePanel.tsx`、`apps/desktop/src/features/workspace/PluginsView.tsx`、`apps/desktop/src/i18n/{zh-CN,en-US}.ts`
  - 这一步先不做什么：不自动发送点击填入的示例提示词。
  - 怎么算完成：1. `npx tsc --noEmit` 零错误；2. 新增 Vitest 组件测试覆盖安装、授权弹窗/表单、组织未开通提示与示例填入。
  - 怎么验证：`cd apps/desktop && npx tsc --noEmit && npx vitest run`
  - 对应需求：`requirements.md` 需求 5 / 验收 5.4
  - 对应设计：`design.md` §4.4

---

## 阶段 4：全量验证、独立复核、矩阵更新与实机验收

- [x] 4.1 通过全量工程门禁、PG17 回归测试与前缀稳定性验证
  - 状态：DONE
  - 这一步到底做什么：运行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、临时容器 PG17 集成测试（含 `spec004_2` 与 `spec010` 及新增 `spec010_3` 测试）与前端构建/单测。
  - 做完你能看到什么：全仓格式化、静态检查、依赖安全检查与自动化回归全部通过。
  - 先依赖什么：2.2、3.3
  - 开始前先看：`requirements.md` 需求 6；`design.md` §6
  - 主要改哪里：无新功能改动（仅修复检查暴露的问题）
  - 这一步先不做什么：不把测试连到开发库 `.env`。
  - 怎么算完成：所有命令退出码 0。
  - 怎么验证：完整命令行输出记录至验收报告
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1
  - 对应设计：`design.md` §6

- [x] 4.2 委派独立 Agent 执行复核闭环（最多 2 轮）并整改
  - 状态：DONE
  - 这一步到底做什么：委派独立审查 Subagent 对照 `requirements.md`、`design.md`、工具注入规范和 `OutcomeGo` 原版逐项代码复核，修复发现的问题并完成复审。
  - 做完你能看到什么：独立复核无阻塞项，整改全部回归通过。
  - 先依赖什么：4.1
  - 开始前先看：`requirements.md` 需求 6 / 验收 6.2
  - 主要改哪里：按复核意见定点修复
  - 这一步先不做什么：不自行跳过复核。
  - 怎么算完成：独立 Agent 复核通过（≤ 2 轮）。
  - 怎么验证：复核记录写入验收报告
  - 对应需求：`requirements.md` 需求 6 / 验收 6.2
  - 对应设计：`design.md` §6

- [x] 4.3 更新 `FP-074` 矩阵、提交规范中文 Commit 并记录实机验收状态
  - 状态：DONE
  - 这一步到底做什么：更新 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 的 `FP-074`，创建 `docs/20261224-实机与自动化验收记录.md`；如尚未取得用户真实邮箱与钉钉工作区账号，将实机业务验收子项如实标记为 `BLOCKED`（待用户提供账号后执行实机验收）。
  - 做完你能看到什么：Spec 任务、矩阵、验收文档与中文 Git 提交记录完整一致，明确列出已验证与待实机验证项。
  - 先依赖什么：4.2
  - 开始前先看：`requirements.md` 需求 6 / 验收 6.3
  - 主要改哪里：`specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`、`specs/010.3-邮件收发与钉钉工作区/docs/20261224-实机与自动化验收记录.md`、`specs/010.3-邮件收发与钉钉工作区/tasks.md`
  - 这一步先不做什么：绝不虚报实机验收通过。
  - 怎么算完成：矩阵更新、验收记录完整、工作区提交干净。
  - 怎么验证：`git status` 与 `git log` 检查
  - 对应需求：`requirements.md` 需求 6 / 验收 6.3
  - 对应设计：`design.md` §6

- [x] 4.4 实机业务验收（真实邮箱收发与例程唤醒 + 真实钉钉工作区）
  - 状态：DONE
  - 验收结果：2026-12-25 已完成全部实机业务验收——真实 Gmail 邮箱（自动探测/登录探活/密码脱敏/检索/不标已读阅读/GB2312 中文与二进制附件落盘/DMARC·DKIM 认证/真实新邮件去重触发例程唤醒 Bot/真实 `DraftExternalMessage` 审核发信经原生 SMTP over TLS 投递并回读确认 `INBOX UID 12858` 含 `acceptance.csv` 附件）与真实钉钉工作区（无 `computer` 容器直连宿主安装 `dws v1.0.68`/SHA-256 校验/设备流扫码授权/待办·通讯录·日程只读查询及 `/api/internal/dingtalk/exec` 端到端执行）均已全量通过，详见 `docs/20261224-实机与自动化验收记录.md`。
  - 这一步到底做什么：使用真实邮箱测试连接、检索、阅读、附件、审核发送与新邮件触发例程唤醒 Bot；使用真实钉钉工作区测试 DWS 安装、状态检测、设备流扫码授权与业务只读查询。
  - 做完你能看到什么：真实邮箱与真实钉钉工作区全流程实测日志和结果写入 `docs/20261224-实机与自动化验收记录.md`。
  - 先依赖什么：4.3 及用户提供真实账号
  - 开始前先看：`requirements.md` 需求 1 ～ 6
  - 主要改哪里：`specs/010.3-邮件收发与钉钉工作区/docs/20261224-实机与自动化验收记录.md`、`specs/010.3-邮件收发与钉钉工作区/tasks.md`
  - 这一步先不做什么：不在任何文档或日志中记录明文密码或 Token。
  - 怎么算完成：真实邮箱与真实钉钉工作区实测全部通过并脱敏归档。
  - 怎么验证：实机运行结果核验
  - 对应需求：`requirements.md` 需求 1 ～ 6
  - 对应设计：`design.md` §6
