# 任务清单 - Signal 个人账号接入与新消息唤醒（人话版）

状态：In Progress

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：规格设计与唤醒方案定型

- [x] 1.1 编写 Spec 010.7 需求、设计（含新消息唤醒选型）、任务清单与 FP 变更建议文档
  - 状态：DONE
  - 这一步到底做什么：按模板创建 `specs/010.7-Signal个人账号接入与新消息唤醒/` 文档，明确写清 Signal 新消息唤醒方案、幂等发信、运行资产 SHA-256 锁定、迁移/交接隔离边界及 FP 变更建议（不直接改 `feature-parity-matrix.md`）。
  - 做完你能看到什么：完整的 `README.md`、`requirements.md`、`design.md`、`tasks.md` 及 `docs/20261225-Signal功能对账矩阵变更建议.md`。
  - 先依赖什么：无
  - 开始前先看：`specs/000-Spec规范/Spec模板/`、`specs/010.5-WhatsApp个人账号与常驻连接器运行时/`、`docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
  - 主要改哪里：`specs/010.7-Signal个人账号接入与新消息唤醒/**`
  - 这一步先不做什么：不改 `feature-parity-matrix.md`。
  - 怎么算完成：需求、设计、任务、验证映射一一闭环，唤醒方案已写入 `design.md`。
  - 怎么验证：文档通读核对。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 阶段 2：核心触发器、数据边界与事件轮询扩展

- [x] 2.1 扩展 `botseat-core` Signal 触发器校验/匹配与离职交接脱敏，以及 `botseat-db` Archive/Handover 边界与 `botseat-worker` 事件轮询
  - 状态：DONE
  - 这一步到底做什么：让触发器校验/匹配原生支持 `plugin: "signal"`（按群组/私聊 `resourceIds`、按联系人 `actors`、AND 组合与全账号 `allMessages`），同步扩展 Portable Archive 导入重置、企业离职交接 `accountKey` 剥离以及 `PluginEventPoller` 的 Signal 整数游标与订阅时间水印过滤。
  - 做完你能看到什么：`botseat-core`、`botseat-db`、`botseat-worker` 全部具备与 WhatsApp 同等级别的 Signal 唤醒与数据边界保护。
  - 先依赖什么：1.1
  - 开始前先看：`design.md` §2.2、§4.1、`crates/botseat-core/src/plugin_triggers.rs`
  - 主要改哪里：
    - `crates/botseat-core/src/plugin_triggers.rs`
    - `crates/botseat-db/src/archive/mod.rs`
    - `crates/botseat-db/src/repos/spec011_handover.rs`
    - `crates/botseat-worker/src/plugins/event_poller.rs`
  - 这一步先不做什么：不新增数据库表或 SQL 迁移。
  - 怎么算完成：新增单元测试通过，`cargo check` 无报错。
  - 怎么验证：`cargo test -p botseat-core plugin_triggers`
  - 对应需求：`requirements.md` 需求 3、需求 4.2、4.3
  - 对应设计：`design.md` §2.2、§4.1、§6.3、§6.5

---

## 阶段 3：纯 Rust Signal 连接器实现与宿主接线

- [x] 3.1 在 `botseat-plugins` 中以纯 Rust 实现 `connectors/signal` 完整模块与资产/许可文件
  - 状态：DONE
  - 这一步到底做什么：重写 Signal 连接器（`release.rs`、`rpc.rs`、`store.rs`、`directory.rs`、`inbound_events.rs`、`service.rs`、`tools.rs`、`server.rs`），附带 `plugins/signal/` 下的 `NOTICE.md`、`THIRD-PARTY-NOTICES.md`、`release.json`、`skills/signal/SKILL.md` 与中英文本地化文件。
  - 做完你能看到什么：无 Bun 依赖、支持并发长轮询、幂等 `requestId` 发信、普通消息收集、小附件读取、QR PNG 生成与持久事件出站队列的完整 Rust Signal 连接器。
  - 先依赖什么：2.1
  - 开始前先看：`design.md` §2.2、§2.3、§2.5、§3.1、§3.2
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/signal/**`
    - `crates/botseat-plugins/plugins/signal/**`
  - 这一步先不做什么：不复制原版 TypeScript/Java 源码或文案。
  - 怎么算完成：覆盖消息收集、编辑修订、删除墓碑、阅后即焚排除、幂等发信与超时不重试、分页、附件校验、事件队列与 mock `signal-cli` 全流程的单测全绿。
  - 怎么验证：`cargo test -p botseat-plugins signal`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4.1
  - 对应设计：`design.md` §2.2、§2.3、§2.5、§3.1、§3.2

- [x] 3.2 注册内置目录、守护进程入口、监督器超时、权限门控与 Server 设备关联自动触发 `finish_link`
  - 状态：DONE
  - 这一步到底做什么：把 `signal` 接入 `catalog.rs`、`locales.rs`、`mcp_client.rs`、`permission_gate.rs`、`supervisor.rs`、`botseat-connector.rs`、`botseat-daemon/src/main.rs` 及 `botseat-server` 的 `mod.rs` / `oauth_and_device.rs` / `connections.rs` / `lifecycle.rs`（卸载时安全回收不再被其他插件引用的 `_runtime/managed` 运行时缓存）。
  - 做完你能看到什么：Signal 作为一级内置常驻连接器可被安装、在桌面端扫码关联（`start` 后自动进入后台 `finish_link` 并通过 2 秒 `poll` 收敛）、在 Tier 3 发现调用、并自动进入 `LongPollSupervisor`。
  - 先依赖什么：3.1
  - 开始前先看：`design.md` §2.4、§2.5.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/{mod,catalog,locales}.rs`
    - `crates/botseat-plugins/src/{mcp_client,permission_gate,supervisor}.rs`
    - `crates/botseat-plugins/src/bin/botseat-connector.rs`
    - `crates/botseat-daemon/src/main.rs`
    - `crates/botseat-server/src/plugins/{mod,oauth_and_device,connections,lifecycle}.rs`
  - 这一步先不做什么：不修改 `feature-parity-matrix.md`。
  - 怎么算完成：内置目录校验与全 workspace 编译/clippy 通过。
  - 怎么验证：`cargo test -p botseat-plugins`、`cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 1、需求 4.4
  - 对应设计：`design.md` §2.4、§2.5.1

---

## 阶段 4：PG17 集成测试、真实 `signal-cli` 运行时实测与验收记录

- [x] 4.1 编写 `botseat-server` 与 `botseat-worker` PG17 集成测试并运行全套自动化门禁
  - 状态：DONE
  - 这一步到底做什么：新增 `spec010_7_signal_pg.rs`（Server 配对/工具/幂等/删号/宿主隔离/企业策略）与 `spec010_7_signal_wake_pg.rs`（Worker 长轮询联系人/群组/AND/全账号唤醒、跨账号跨用户隔离、订阅时间水印、重投去重、Tier 3 `untrusted_output`、Portable Archive 重置与企业离职交接剥离），并通过 `scripts/test-db.sh` 运行这些测试及 `spec004_2` Parity/前缀稳定性回归；同时执行 `cargo fmt --check`、`cargo clippy`、`cargo deny check`。
  - 做完你能看到什么：所有自动化单元与 PG17 集成测试绿灯通过。
  - 先依赖什么：3.2
  - 开始前先看：`design.md` §7.2
  - 主要改哪里：
    - `crates/botseat-server/tests/spec010_7_signal_pg.rs`
    - `crates/botseat-worker/tests/spec010_7_signal_wake_pg.rs`
  - 这一步先不做什么：绝不指向 `.env` 开发库。
  - 怎么算完成：所有测试通过且 `fmt` / `clippy` / `deny` 零警告。
  - 怎么验证：先执行 `cargo build -p botseat-plugins --bin botseat-connector`（若在干净 target 目录直接跑测试，测试辅助函数也会自动触发构建该二进制），再执行 `bash scripts/test-db.sh -p botseat-server --test spec010_7_signal_pg`、`bash scripts/test-db.sh -p botseat-worker --test spec010_7_signal_wake_pg`、`bash scripts/test-db.sh -p botseat-server --test spec004_2_tools_and_scheduling`、`bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.1、§7.2

- [ ] 4.2 真实上游 `signal-cli v0.14.10` 运行时下载校验实测与验收记录落盘
  - 状态：BLOCKED
  - 阻塞原因：已在 `darwin-arm64` 完成真实上游 `signal-cli v0.14.10` + Temurin JRE `25.0.5+8` 的 SHA-256 下载校验、`signal_status`、`start_link` 本地 PNG 二维码生成、`cancel_link` 与 `remove_account` 实测并落盘验收记录，且已完成独立复核最终整改与全套自动化回归；但当前环境仍缺少真实手机 Signal 测试账号，真机扫码审批、真机收发消息、真机小附件下载与真机新消息唤醒例程保持 `BLOCKED`，故不勾选完成。
  - 这一步到底做什么：通过 `ManagedRuntimeCache` 下载并 SHA-256 校验真实上游 `signal-cli v0.14.10` 与 Temurin JRE `25.0.5+8`，实机拉起真实 `botseat-connector signal` + `signal-cli jsonRpc` 验证 `signal_status`、`start_link` 生成真实二维码 PNG 及 `cancel_link`；如实将依赖真实手机 Signal 账号的扫码审批/真机收发/真机唤醒项标记为 `BLOCKED`，落盘验收记录并提交本地分支（不 push/tag、不自行宣布 Spec 结束）。
  - 做完你能看到什么：`docs/20261225-Signal个人账号与新消息唤醒验收记录.md` 与清晰的本地提交历史，随时可供独立复核 Agent 启动评审。
  - 先依赖什么：4.1
  - 开始前先看：`design.md` §7.3
  - 主要改哪里：`specs/010.7-Signal个人账号接入与新消息唤醒/docs/20261225-Signal个人账号与新消息唤醒验收记录.md`、`tasks.md`
  - 这一步先不做什么：不 push、不 tag、不修改 `feature-parity-matrix.md`、不自行宣布 Spec 完成。
  - 怎么算完成：真实 `signal-cli` 实测有完整命令输出证据，所有 `BLOCKED` 与未验证项逐条列明。
  - 怎么验证：运行实机验证脚本并核对验收文档。
  - 对应需求：`requirements.md` 需求 1、需求 4.1
  - 对应设计：`design.md` §7.3
