# 任务清单 - macOS 信息与通讯录桥接（人话版）

状态：In Progress

## 这份文档是干什么的

按顺序追踪 Spec 013.2（`FP-093` macOS 信息桥接、`FP-094` macOS 通讯录桥接）的落地进度与验收证据，确保每个模块做完后都能立刻验证并留痕。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部环境或权限卡住（必须写明原因）
- `IN_REVIEW`：已完成开发，等待独立 Agent 复核
- `DONE`：已完成并验证通过（只有 `DONE` 才勾选 `[x]`）
- `CANCELLED`：取消（写明原因）

---

## 阶段 1：核心契约、工具资产与数据库迁移

- [x] 1.1 补充 `botseat-core` 消息/通讯录契约、路径白名单与能力扩展
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 新增纯领域校验模块（无平台 API），更新 `validate_host_bridge_path` 与 `HostMachineCapabilities.extensions`，扩展 `ApprovalKind::ImessageSend` 及 `parent_only_tools_for`。
  - 做完你能看到什么：发送参数/附件校验、收件人标签、桥接路径白名单与能力扩展均有完整单测覆盖。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 4、需求 5
    - `design.md` §3.2、§3.3.1
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/messages.rs`
    - `crates/botseat-core/src/host_bridge/machine_identity.rs`
    - `crates/botseat-core/src/host_bridge/mod.rs`
    - `crates/botseat-core/src/enums.rs`
    - `crates/botseat-core/src/subagent/dispatch.rs`
  - 这一步先不做什么：不在 `botseat-core` 中调用任何 SQLite、OS 命令或 macOS 框架。
  - 怎么算完成：
    1. 新增与既有 `botseat-core` 单测全部通过
    2. `validate_host_bridge_path` 放行消息/通讯录路径并继续拦截非法路径
  - 怎么验证：
    - `cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 4、需求 5
  - 对应设计：`design.md` §3.2、§3.3.1

- [x] 1.2 恢复 8 个工具静态契约并移出 `DEFERRED_UNSUPPORTED_TOOLS`
  - 状态：DONE
  - 这一步到底做什么：更新 `scripts/sync-tool-contracts.mjs` 重新导出 8 个工具契约至 `crates/botseat-core/assets/tool_contracts.json`，并在 `tool_contracts.rs` 将其加入 `IMPLEMENTED_BUILTIN_TOOLS` 与只读列表、移出 `DEFERRED_UNSUPPORTED_TOOLS`。
  - 做完你能看到什么：`ToolContractRegistry::global()` 可确定性读取 8 个工具完整 Schema，且不同时区同步 SHA-256 一致。
  - 先依赖什么：1.1
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `requirements.md` 需求 5
  - 主要改哪里：
    - `scripts/sync-tool-contracts.mjs`
    - `crates/botseat-core/assets/tool_contracts.json`
    - `crates/botseat-core/src/tool_contracts.rs`
  - 这一步先不做什么：不将这 8 个工具放入 Tier 1 或改写顶层 `tools`。
  - 怎么算完成：
    1. 8 个工具存在完整契约且不再属于 `DEFERRED_UNSUPPORTED_TOOLS`
    2. `cargo test -p botseat-core tool_contracts` 全通过
  - 怎么验证：
    - `TZ=UTC node scripts/sync-tool-contracts.mjs && cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 5
  - 对应设计：`design.md` §1.3、§6.3

- [x] 1.3 新增 PG17 迁移与白名单仓库方法
  - 状态：DONE
  - 这一步到底做什么：新增 `0009_imessage_bridge.sql` 扩展 `approval_requests.kind` 约束，并在 `host_machines` 上新增 `messages_send_without_asking` 与 `messages_allowed_recipients JSONB` 列（保持 84 张物理表不变量），在 `HostMachineGrantsRepo` 实现白名单查询、添加、删除与一键清空方法。
  - 做完你能看到什么：临时 PG17 迁移顺利建表，白名单按机器隔离且支持级联清理。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 4、需求 6
    - `design.md` §3.2.2、§4.1
  - 主要改哪里：
    - `crates/botseat-db/migrations/0009_imessage_bridge.sql`
    - `crates/botseat-db/src/repos/host_machine_grants.rs`
  - 这一步先不做什么：不触碰开发调试 `.env` 库。
  - 怎么算完成：
    1. 临时 PG17 容器迁移零错误
    2. `botseat-db` 编译与测试通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-db`
  - 对应需求：`requirements.md` 需求 4、需求 6
  - 对应设计：`design.md` §3.2.2、§4.1

---

## 阶段 2：纯 Rust macOS 宿主机桥接引擎（`botseat-host-bridge`）

- [x] 2.1 实现原生 Rust `attributedBody` 解码与 `chat.db` 只读引擎
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-host-bridge/src/messages/` 实现 `body.rs`（`typedstream` + `bplist00` + 字节扫描兜底 + Apple 时间戳）、`access.rs`（零弹窗权限探测与主动授权）、`contacts.rs`（200 上限 + E.164 归一化 + `people` 补全）、`chat_db.rs`（跨版本 Schema 适配、Tapback 折叠、64KB 预算、HEIC→JPEG 附件拉取、AppleScript `argv` 发送与 `-1743` 识别）及 `handler.rs`（非 macOS 明确报错与 `NativeActionReceipts` 幂等）。
  - 做完你能看到什么：完整纯 Rust 宿主机桥接引擎，支持 `/v1/capabilities` 与 `/v1/imessage/*`、`/v1/contacts/find` 路由，并具备完备单元测试。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3、需求 5
    - `design.md` §2.2、§2.3.1、§3.1
  - 主要改哪里：
    - `crates/botseat-host-bridge/src/messages/{mod,body,access,contacts,chat_db,handler}.rs`
    - `crates/botseat-host-bridge/src/{lib,enrollment,worker}.rs`
    - `crates/botseat-host-bridge/tests/machine_identity.rs`
  - 这一步先不做什么：不实现新消息自动唤醒（已在 `design.md` §8.2 记录为待决问题）。
  - 怎么算完成：
    1. `attributedBody`、跨版本 `chat.db`、Tapback、附件越界、通讯录 200 上限、非 macOS 报错与发送幂等单测全部通过
    2. `HostBridgeWorker` 正确上报 `messages` 能力并派发新路径
  - 怎么验证：
    - `cargo test -p botseat-host-bridge`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 5
  - 对应设计：`design.md` §2.2、§2.3.1、§3.1、§3.3.1

---

## 阶段 3：服务端与 Worker 全链路路由、审批与 Activity Panel 闭环

- [x] 3.1 实现服务端 `MessagesSendService`、机器设置 API、内部工具路由与 Activity Panel `imessage_send` 审批
  - 状态：DONE
  - 这一步到底做什么：新增 `messages_send.rs` 实现冻结附件落盘、重复确认、所有者 DM 投递、白名单直发与卡片状态机；扩展 `host_bridge/routes.rs` 支持机器 Messages 设置 CRUD 与心跳开关翻转清规则；在 `internal_tools.rs` 路由全部 8 个工具并严格执行 `HostMachineGrant` 撤销即时阻断；在 `activity/panel.rs` 与 `activity/mod.rs` 接入 `imessage_send` 审批投影与执行。
  - 做完你能看到什么：所有 8 个工具、审批卡片接口、机器白名单接口与 Activity Panel 审批均可经真实 PG17 跑通。
  - 先依赖什么：1.3、2.1
  - 开始前先看：
    - `requirements.md` 需求 4、需求 5、需求 6
    - `design.md` §2.3.2、§3.3.2、§4.2
  - 主要改哪里：
    - `crates/botseat-server/src/host_bridge/{messages_send,routes,mod}.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
    - `crates/botseat-server/src/activity/{mod,panel}.rs`
    - `crates/botseat-server/src/router.rs`
  - 这一步先不做什么：绝不触碰 `crates/botseat-server/src/plugins/lifecycle.rs`。
  - 怎么算完成：
    1. 8 个工具服务端路由零 404，通过 Parity 守卫
    2. 新增 PG17 集成测试覆盖审批卡片、冻结附件、白名单、撤销阻断、非 macOS 与 Activity Panel
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling --test spec013_2_imessage_and_contacts_pg`
  - 对应需求：`requirements.md` 需求 4、需求 5、需求 6
  - 对应设计：`design.md` §2.3.2、§3.3.2、§4.2、§6.1、§6.2

- [x] 3.2 接入 Worker Tier 3 `builtin` 工具目录与多模态/冻结附件处理
  - 状态：DONE
  - 这一步到底做什么：在 `internal_tool_bridge.rs` 通过 `contract_tool(...)` 挂载 8 个工具至 Tier 3 `builtin`；在 `daemon_executor.rs` 支持 `FetchIMessageAttachment` 图片多模态与非图片写入沙箱，以及 `SendIMessage` 沙箱 `attachmentPaths` 预读取冻结上传；同步更新既有延迟工具断言测试。
  - 做完你能看到什么：Worker 端可通过 `FindTools` + `CallTool` 发现并调用 8 个工具，同时跨轮前缀指纹 100% 稳定。
  - 先依赖什么：3.1
  - 开始前先看：
    - `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
    - `requirements.md` 需求 1、需求 4、需求 5
  - 主要改哪里：
    - `crates/botseat-worker/src/spec005/{internal_tool_bridge,daemon_executor}.rs`
    - `crates/botseat-worker/tests/{spec010_plugins_worker_pg,spec010_2_live_acceptance_pg}.rs`
  - 这一步先不做什么：不把任何新工具加入顶层直出 `tools`。
  - 怎么算完成：
    1. `spec004_2_prefix_and_parity` 全通过
    2. `botseat-worker` 相关集成测试通过
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 1、需求 4、需求 5
  - 对应设计：`design.md` §2.3.1、§2.3.2、§6.3

---

## 阶段 4：桌面端 Tauri 运行时、设置页、权限弹窗与审批卡片

- [x] 4.1 接入 Tauri 桌面端宿主机 Messages/Contacts 运行时与 IPC 命令
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop/src-tauri` 增加 `host_messages_enabled` 偏好持久化、注册 `MacMessagesCapabilityHandler` 至 `HostBridgeDispatcher`、在 `HostBridgeWorker` 心跳与轮询中上报 `messages` 能力，并暴露开关与权限检查/请求 Tauri 命令。
  - 做完你能看到什么：桌面端启动后可零弹窗读取本机 macOS 权限、按开关控制 Messages 能力并向服务端同步。
  - 先依赖什么：2.1、3.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 5、需求 7
    - `design.md` §3.3.3
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/{prefs,lib}.rs`
    - `apps/desktop/src-tauri/src/host_bridge/mod.rs`
  - 这一步先不做什么：不在启动或轮询时主动触发任何系统权限弹窗。
  - 怎么算完成：
    1. `cargo check --manifest-path apps/desktop/src-tauri/Cargo.toml` 零警告通过
    2. Tauri 主窗口边界校验覆盖全部新增命令
  - 怎么验证：
    - `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib`
  - 对应需求：`requirements.md` 需求 2、需求 5、需求 7
  - 对应设计：`design.md` §3.3.3

- [x] 4.2 实现桌面前端 Messages 设置区、权限弹窗、`IMessageSendCard` 与 Activity 标签
  - 状态：DONE
  - 这一步到底做什么：更新 `host-bridge.ts`、`types.ts`、`api-client.ts`；新建 `MessagesPermissionsDialog.tsx`；在 `CloudComputersSection.tsx` 替换原未实现占位行，提供完整的开关/权限/免确认/白名单管理（企业空间下对称隐藏）；在 `ChatCards.tsx` 实现 `IMessageSendCard`；在 `BotActivityLog.tsx` 补充 8 个工具与 `imessage_send` 审批渲染/批准/拒绝及前端 Vitest 测试。
  - 做完你能看到什么：前端类型零报错，设置页、权限弹窗、发送卡片与 Activity 审批全部可交互且有单测覆盖。
  - 先依赖什么：3.1、4.1
  - 开始前先看：
    - `requirements.md` 需求 6、需求 7
    - `design.md` §3.3.2、§3.3.3、§4.2
  - 主要改哪里：
    - `apps/desktop/src/lib/{host-bridge,types,api-client}.ts`
    - `apps/desktop/src/features/settings/{CloudComputersSection,MessagesPermissionsDialog}.tsx`
    - `apps/desktop/src/features/chat/ChatCards.tsx`
    - `apps/desktop/src/features/activity/BotActivityLog.tsx`
    - `apps/desktop/src/test/`
    - `apps/desktop/src/test/presentation-and-cards.test.tsx`
  - 这一步先不做什么：不修改无关页面或增加设计画廊入口。
  - 怎么算完成：
    1. `cd apps/desktop && npx tsc --noEmit` 通过
    2. Vitest 卡片与设置测试通过
  - 怎么验证：
    - `cd apps/desktop && npx tsc --noEmit && npm test`
  - 对应需求：`requirements.md` 需求 6、需求 7
  - 对应设计：`design.md` §3.3.2、§3.3.3、§4.2

---

## 阶段 5：全量工程门禁、实机验收与提交移交复核

- [ ] 5.1 全量工程门禁、本机 macOS 实机验收与验收记录归档
  - 状态：IN_REVIEW（Round 1 & Round 2 整改与自动化/PG17/前端回归测试已全部通过；`has_messages` 仅在 Epoch 冻结时基于 DB 持久化能力判定，调用期由服务端实时校验在线态与授权；`git merge-tree` 对比 `main (f525de5)` 零冲突；本机实机 TCC 受阻项与未验证项已完整记录于 `docs/20261225-实机端到端验收记录.md`，等待最终复核）
  - 这一步到底做什么：运行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、临时 PG17 集成测试与本机 macOS 实机端到端验收（不伪造成功，如实记录受权限/账号阻塞项），编写验收记录并提交至本分支，移交独立 Agent 复核。
  - 做完你能看到什么：所有可验证项均带真实命令输出与证据路径，所有阻塞/未验证项透明列出。
  - 先依赖什么：3.2、4.2
  - 开始前先看：
    - `requirements.md` 全部需求
    - `design.md` §7、§8
  - 主要改哪里：
    - `specs/013.2-macOS信息与通讯录桥接/docs/20261225-实机端到端验收记录.md`
    - `specs/013.2-macOS信息与通讯录桥接/tasks.md`
  - 这一步先不做什么：不自行宣布 Spec 结束，不推送远端、不打 Tag，不修改 `feature-parity-matrix.md` 或 `lifecycle.rs`。
  - 怎么算完成：
    1. 工程门禁通过（或如实记录 `lifecycle.rs` 外部阻塞影响范围）
    2. 验收记录文档落盘且本地提交整洁
  - 怎么验证：
    - `cargo fmt --check`、`cargo clippy`、`bash scripts/test-db.sh`、`tsc --noEmit`、实机验收命令
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
