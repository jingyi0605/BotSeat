# 任务清单 - WhatsApp 个人账号与常驻连接器运行时（人话版）

状态：In Progress

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每完成一个任务必须立刻更新本文件。

---

## 阶段 1：规范、核心契约与常驻连接器运行时

- [x] 1.1 完成 Spec 010.5 三文档并更新功能对账矩阵（`FP-075` 与新增 `FP-101`）
  - 状态：DONE
  - 这一步到底做什么：按项目 Spec 模板编写需求、设计与任务文档，写明运行位置裁决与 Portable Archive/企业交接状态处置，并更新 `feature-parity-matrix.md`。
  - 做完你能看到什么：`specs/010.5-WhatsApp个人账号与常驻连接器运行时/` 完整建档，对账总表清晰区分 `FP-075` 与 `FP-101`。
  - 先依赖什么：无
  - 开始前先看：`specs/000-Spec规范/Spec模板/`、`specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 主要改哪里：
    - `specs/010.5-WhatsApp个人账号与常驻连接器运行时/{README,requirements,design,tasks}.md`
    - `specs/010.5-WhatsApp个人账号与常驻连接器运行时/docs/README.md`
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不写运行时业务代码。
  - 怎么算完成：1. 三份主文档与验收说明目录齐备；2. 对账表已修订 `FP-075` 并新增 `FP-101`。
  - 怎么验证：人工走查文档章节引用与对账表编号。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §1–§8

- [x] 1.2 在 `botseat-core` 实现共享插件事件触发器校验与匹配逻辑
  - 状态：DONE
  - 这一步到底做什么：把 WhatsApp 单账户触发校验（`accountKey`、`events: ["message.received"]`、`resourceIds`、`actors`、`allMessages`、AND 匹配、JID 格式校验与 `account_key` 计算）沉淀到 `botseat-core`，供 Server 和 Worker 共同使用。
  - 做完你能看到什么：创建/更新例程和 Worker 派发事件共享同一套校验和匹配规则，彻底消除两套逻辑漂移。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 3、`design.md` §3.2.3
  - 主要改哪里：
    - `crates/botseat-core/src/plugin_triggers.rs`
    - `crates/botseat-core/src/lib.rs`
  - 这一步先不做什么：不改数据库表结构。
  - 怎么算完成：1. 覆盖私聊、群聊、联系人、组合 AND、全账号与非法组合单测全部通过；2. `botseat-core` 保持零 IO 纯逻辑。
  - 怎么验证：`cargo test -p botseat-core plugin_triggers`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4
  - 对应设计：`design.md` §2.4、§3.2.3

- [x] 1.3 在 `botseat-plugins` 实现可复用的 `worker` 托管 `PersistentConnectorSupervisor` 与 `SupervisedConnectorTransport`
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-plugins::supervisor` 实现按 `connectionId` 监督唯一长运行 `stdio` MCP 子进程的管理器（供 `botseat-daemon` 内 Server 与 Worker 共享，零 `botseat-computer` 云电脑依赖），支持 `env_clear()` 密钥隔离、并发 JSON-RPC 2.0 多路复用、崩溃退避重启、开机自恢复、`0700` 私有目录（独立于 `asset_root`）、断开保状态与删账号删目录。
  - 做完你能看到什么：任意 `persistentState: true` 的 `stdio` 连接器都能在 `worker` 中稳定常驻运行，无需部署云电脑，长轮询不阻塞普通工具调用。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1、需求 2、`design.md` §2.1、§3.2.1、§3.3.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/supervisor.rs`
    - `crates/botseat-plugins/src/lib.rs`
    - `crates/botseat-daemon/src/main.rs`
  - 这一步先不做什么：不写 WhatsApp 业务细节（保持监督器完全通用）。
  - 怎么算完成：1. 进程崩溃自动重启、并发请求不阻塞、密钥隔离、开机恢复、断开保目录、删账号清目录单测全通过。
  - 怎么验证：`cargo test -p botseat-plugins supervisor`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1–1.6、需求 2 / 验收 2.1、2.3
  - 对应设计：`design.md` §2.1、§2.4、§3.2.1、§3.3.1

- [x] 1.4 落地 Portable Archive 导入重置与企业离职交接个人账号隔离
  - 状态：DONE
  - 这一步到底做什么：在 `PortableArchive::import_into` 对持久设备配对连接重置为 `needs_auth` 并清游标/租约；在 `Spec011HandoverRepo::export_bot_bundle` 脱敏剥离暂停例程里的个人 WhatsApp `accountKey`，并用 PG17 测试锁定个人 WhatsApp 状态绝不跨交接迁移。
  - 做完你能看到什么：导入迁移不会产生双端抢占会话损坏，离职交接不会泄漏或带走个人 WhatsApp 账号。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 2、`design.md` §2.2、§6.4
  - 主要改哪里：
    - `crates/botseat-db/src/archive/mod.rs`
    - `crates/botseat-db/src/repos/spec011_handover.rs`
  - 这一步先不做什么：不改动 `PortableArchive` 归档格式版本号。
  - 怎么算完成：1. Portable Archive 导入重置与离职交接隔离 PG17 测试通过。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-db --test ...`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.2、2.4
  - 对应设计：`design.md` §2.2、§6.4

---

## 阶段 2：WhatsApp 纯 Rust 连接器与上游资产锁定

- [x] 2.1 引入 WhatsApp 插件静态资产、上游许可声明、双语本地化与双技能文档，并注册至内置插件目录
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins/plugins/whatsapp/` 落盘 `release.json`（双架构 SHA-256）、`LICENSE`、`NOTICE.md`、`THIRD-PARTY-NOTICES.txt`、`locales/zh-CN.json`、`skills/whatsapp/SKILL.md`、`skills/whatsapp-setup/SKILL.md`，在 `catalog.rs` 注册 `whatsapp` 清单（全量 18+1 Bot 工具 + 6 宿主工具、`events.longPoll: true`、`deviceLink`、`persistentState: true`），并在 `permission_gate.rs` 对齐原版发送策略。
  - 做完你能看到什么：插件目录、技能库与工具权限策略完整支持 `whatsapp`，宿主工具绝不泄露给 Bot，且不增加原版没有的发送审批门禁。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 4、`design.md` §3.3.2、§3.3.3
  - 主要改哪里：
    - `crates/botseat-plugins/plugins/whatsapp/**`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/permission_gate.rs`
  - 这一步先不做什么：不把 13 MB `.br` 二进制提交进 Git（由构建期与运行期按 `release.json` SHA-256 校验获取）。
  - 怎么算完成：1. 清单校验、宿主工具隔离与权限策略单测全部通过；2. 许可声明与双技能文件齐备。
  - 怎么验证：`cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.2、4.5、4.6
  - 对应设计：`design.md` §3.3.2、§3.3.3、§6.1

- [x] 2.2 实现纯 Rust WhatsApp 连接器核心模块并接入 `botseat-connector whatsapp`
  - 状态：DONE
  - 这一步到底做什么：实现 `release.rs`（双架构 SHA-256 校验与下载解压）、`qr_png.rs`（本地 PNG QR 编码）、`process.rs`（`wacli` 执行、`PR_SET_PDEATHSIG` 绑定、路径围栏与 100 MiB 校验、`reset_revoked_session`）、`inbound_events.rs`（loopback HMAC Webhook、消息过滤与持久化队列/长轮询）、`account.rs`（配对/旋转/同步/写前 `.send.sock` 探测/不自动重试写/退避重启）、`tools.rs`（全量 18+1+6 工具）和并发 stdio JSON-RPC 服务，并在 `botseat-connector.rs` 挂载 `whatsapp` 入口。
  - 做完你能看到什么：`botseat-connector whatsapp` 作为无 Bun 依赖的单一 Rust 常驻 MCP 服务完整运行。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 3、需求 4、`design.md` §2.5、§3.2.2、§3.3.2、§5
  - 主要改哪里：
    - `Cargo.toml`、`crates/botseat-plugins/Cargo.toml`
    - `crates/botseat-plugins/src/connectors/whatsapp/{mod,release,qr_png,process,inbound_events,account,tools,server}.rs`
    - `crates/botseat-plugins/src/connectors/mod.rs`
    - `crates/botseat-plugins/src/bin/botseat-connector.rs`
  - 这一步先不做什么：不改 Server/Worker 路由。
  - 怎么算完成：1. 全部 WhatsApp 模块单元测试（release SHA-256、QR PNG、Webhook HMAC、事件过滤与队列持久化、路径安全、账号状态机与 18 工具路由）通过。
  - 怎么验证：`cargo test -p botseat-plugins whatsapp`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2、需求 4 / 验收 4.1–4.6
  - 对应设计：`design.md` §2.4、§2.5、§3.2.2、§3.3.2、§5

- [x] 2.3 保持 `docker/worker.Dockerfile` 轻量 `alpine:3.21` 并实现 WhatsApp 运行时安装期按需拉取与校验
  - 状态：DONE
  - 这一步到底做什么：保持 `docker/worker.Dockerfile` 基于轻量 `alpine:3.21`（零预置 `wacli` 与零重复 `botseat-connector` 二进制），在 `botseat-daemon` 新增隐藏子命令 `connector <plugin>`；在 `whatsapp/release.rs` 与 `lifecycle.rs` 实现安装 WhatsApp 插件时按需下载并 SHA-256 校验 `wacli v0.26.0` 与 musl 宿主机所需的最小 Debian `libc6` 加载器（~3.5 MB）至 `/data/plugin-state/_runtime/whatsapp/`（卸载插件时清理回收），并在镜像中保留许可声明与 `/data/plugin-state`（`0700`）持久目录。
  - 做完你能看到什么：未使用 WhatsApp 的用户 `worker` 镜像体积零增加；安装 WhatsApp 时自动就绪已校验运行时，无需云电脑且重启容器免重下、免重扫。
  - 先依赖什么：1.3、2.2
  - 开始前先看：`design.md` §2.1、§3.3.1
  - 主要改哪里：
    - `docker/worker.Dockerfile`
    - `crates/botseat-plugins/src/connectors/whatsapp/release.rs`
    - `crates/botseat-daemon/src/main.rs`
    - `crates/botseat-server/src/plugins/lifecycle.rs`
  - 这一步先不做什么：不改动 `docker/computer.Dockerfile`，不把 `wacli` 预置进 `worker` 镜像。
  - 怎么算完成：1. `ar`/`.deb` 解析与 SHA-256 校验单测通过；2. `alpine:3.21` `amd64`/`arm64` 双架构实测 `wacli v0.26.0` 正常运行。
  - 怎么验证：`cargo test -p botseat-plugins release` + `alpine:3.21` 容器实测
  - 对应需求：`requirements.md` 需求 1 / 验收 1.3、需求 2 / 验收 2.1、需求 4 / 验收 4.6
  - 对应设计：`design.md` §2.1、§3.3.1

---

## 阶段 3：Server/Worker 闭环打通、自动化测试、实机验收与独立复核

- [x] 3.1 打通 `botseat-server` 扫码配对、连接生命周期、工具调用与例程触发校验
  - 状态：DONE
  - 这一步到底做什么：让 `oauth_and_device.rs` 与 `connections.rs` 将持久 `stdio` 连接器经 `SupervisedConnectorTransport` 直连共享 `PersistentConnectorSupervisor`（实现真实 `start`/`poll`/`rotate`/`finish`/`cancel` 二维码轮换与 `syncing` 状态指引、断开保状态、删账号清状态、工具调用转发与 `FP-082` 企业策略校验），并在 `routines.rs` 与 `internal_tools.rs` 接入共享插件触发器校验；同步升级桌面端 `SetupForm.tsx`（布尔开关）、`DeviceLinkBlock.tsx`（扫码同步指引与防误报过期）与 `ConnectionPanel.tsx`（测试连接悬浮 Toast）。
  - 做完你能看到什么：桌面端安装 WhatsApp 后可直接扫码配对、看到二维码自动刷新、调用全部工具、断开重连免扫码、删账号清空状态。
  - 先依赖什么：1.2、2.3
  - 开始前先看：`requirements.md` 需求 1–4、`design.md` §2.5.1、§2.5.3、§3.3
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/connections.rs`
    - `crates/botseat-server/src/plugins/oauth_and_device.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
    - `crates/botseat-server/src/spec005/routines.rs`
    - `crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不新增外部发送审批卡。
  - 怎么算完成：1. Server PG17 集成测试覆盖配对、调用、断开、删账号、宿主隔离、企业策略禁用与例程触发校验。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec010_5_whatsapp_pg`
  - 对应需求：`requirements.md` 需求 1、需求 2.5、需求 3.4、需求 4.1–4.5
  - 对应设计：`design.md` §2.5.1、§2.5.3、§3.3

- [x] 3.2 打通 `botseat-worker` 长轮询事件投递、Tier 3 工具桥接与例程唤醒
  - 状态：DONE
  - 这一步到底做什么：更新 `runtime_bridge.rs` 直连共享 `PersistentConnectorSupervisor`（用于 Tier 3 `DbPluginToolBridge` 工具执行与只读模式过滤）并实现 `LongPollSupervisor`（独立并发协程管理 `events.longPoll: true` 连接）；更新 `event_poller.rs` 支持整数游标、`structuredContent`、`accountKey` 强制覆写、`RoutineRevision.created_at` 旧消息水印与共享触发器匹配；在 `runtime.rs` 启动长轮询协程。
  - 做完你能看到什么：Bot 可通过 `FindTools` + `CallTool` 调用 WhatsApp 工具且零前缀漂移；WhatsApp 新消息 2 秒内唤醒匹配联系人/聊天/全量的例程。
  - 先依赖什么：1.2、2.3
  - 开始前先看：`requirements.md` 需求 3、需求 4.7、`design.md` §2.5.2、§6.2、§6.5
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/event_poller.rs`
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/runtime.rs`
    - `crates/botseat-worker/src/plugins/mod.rs`
  - 这一步先不做什么：不改写顶层 `tools` 数组。
  - 怎么算完成：1. Worker PG17 集成测试覆盖长轮询实时唤醒、联系人/群聊/全量/跨账户/跨用户隔离、订阅水印与去重、Tier 3 前缀稳定性测试通过。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --test spec010_5_whatsapp_wake_pg` 及 `spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1–3.6、需求 4 / 验收 4.7
  - 对应设计：`design.md` §2.5.2、§6.2、§6.5

- [x] 3.3 全量工程质量门禁（fmt / clippy / deny / 单元测试 / PG17 集成测试 / 前端类型检查）
  - 状态：DONE
  - 这一步到底做什么：运行全仓 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、相关单元测试、临时 PG17 集成测试和桌面前端 `tsc --noEmit`。
  - 做完你能看到什么：代码与依赖零告警、全部自动化测试绿灯。
  - 先依赖什么：1.4、3.1、3.2
  - 开始前先看：`AGENTS.md`
  - 主要改哪里：修复门禁暴露的问题
  - 这一步先不做什么：不跳过任何测试失败。
  - 怎么算完成：全部工程门禁命令退出码为 0。
  - 怎么验证：
    - `cargo fmt --check`
    - `cargo clippy --workspace --all-targets -- -D warnings`
    - `cargo deny check`
    - `bash scripts/test-db.sh -p botseat-db --test ... -p botseat-server --test ... -p botseat-worker --test ...`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.1、§7.2

- [ ] 3.4 真实手机 WhatsApp 账号端到端实机验收并编写验收记录
  - 状态：IN_PROGRESS
  - 这一步到底做什么：向用户确认测试手机与 WhatsApp 账号及部署环境，执行 6 项实机端到端验收（桌面扫码配对、历史同步与搜索阅读、发文本与发文件、联系人新消息唤醒例程、重启容器保持会话免重扫、移除账号彻底清状态），并将真实证据落盘至 `docs/20261225-WhatsApp个人账号与常驻连接器实机验收记录.md`。
  - 做完你能看到什么：所有真实业务链路均经过真机验证且有据可查；若某项受外部条件阻塞则如实标注，绝不造假。
  - 先依赖什么：3.3
  - 开始前先看：`requirements.md` 成功定义、`design.md` §7.3
  - 主要改哪里：
    - `specs/010.5-WhatsApp个人账号与常驻连接器运行时/docs/20261225-WhatsApp个人账号与常驻连接器实机验收记录.md`
  - 这一步先不做什么：不伪造实机结果。
  - 怎么算完成：6 项实机验收全部通过并落盘证据，或明确记录阻塞项。
  - 怎么验证：真机操作日志、容器重启前后 `connection_status`、状态目录存在/删除检查与例程执行记录。
  - 对应需求：`requirements.md` 成功定义
  - 对应设计：`design.md` §7.3

- [ ] 3.5 委派独立 Agent 复核闭环（最多 2 轮）并收敛最终文档与提交
  - 状态：TODO
  - 这一步到底做什么：委派独立审查 Agent 复核代码、Spec 追踪、隔离边界与验收证据，整改发现问题后复测，最后回写 `tasks.md`、`feature-parity-matrix.md` 并以规范中文提交信息提交。
  - 做完你能看到什么：独立复核闭环完成，文档状态、代码与提交记录完全一致。
  - 先依赖什么：3.4
  - 开始前先看：`AGENTS.md`、`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：复核整改涉及文件、`tasks.md`、`feature-parity-matrix.md`
  - 这一步先不做什么：不扩大新需求范围。
  - 怎么算完成：1. 独立复核无未解决阻塞项；2. 门禁全绿；3. 文档与对账表全部回写完成。
  - 怎么验证：独立复核报告 + 最终全套门禁命令输出。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
