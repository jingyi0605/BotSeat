# 任务清单 - 本机屏幕控制与宿主机桥接（人话版）

状态：In Review

## 这份文档是干什么的

这份任务清单把 `Spec 013`（覆盖 `FP-090` ～ `FP-095`、`FP-098`，其中 `FP-090`/`FP-091`/`FP-092`/`FP-095`/`FP-098` 为 `KEEP`，`FP-093`/`FP-094` 已裁决为 `DEFER`）拆成按顺序落地、每一步都能跑自动化测试或真机验收的施工步骤，让人一眼看清：

- 先做什么、后做什么
- 每一步具体改哪些文件
- 明确这一步先不碰什么
- 做完后跑什么命令或怎么检查才算真的完成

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
- `CANCELLED` 必须写清楚为什么不做
- 每做完一个任务，必须立刻更新这里与 `Spec 001` 功能对账总表

---

## 阶段 1：宿主机硬件指纹身份、同机去重治理与纯出站中继（`FP-091`）

- [x] 1.1 在 `botseat-core` 与 `botseat-host-bridge` 实现跨平台硬件指纹与稳定 `machineId` 派生
  - 状态：DONE
  - 这一步到底做什么：按操作系统读取稳定硬件 ID（macOS `IOPlatformUUID`、Windows `MachineGuid`、Linux `/etc/machine-id` 或 `/var/lib/dbus/machine-id`），用命名空间 SHA-256 算出不可逆硬件指纹并派生 RFC 4122 v5 `machineId`，通过临时文件加原子硬链接写入共享文件 `<appData>/BotSeat/machine-id`（`0600` 权限）；若带 `--user-data-dir` 或隔离目录启动，则仅在独立目录生成局部 ID 且不上报指纹。
  - 做完你能看到什么：同一台电脑重装、升级或在开发版与正式版间切换都会稳定拿到同一个 `machineId`，多进程并发启动也不会把身份文件写坏。
  - 先依赖什么：`Spec 002`（Workspace 骨架就绪）
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.1
    - `design.md` §2.3.1「硬件指纹派生、同机注册去重合并与一键清理」、§3.1
    - `docs/host-bridge-and-screen-protocol.md` §1.4
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/machine_identity.rs`
    - `crates/botseat-host-bridge/src/identity.rs`
    - `crates/botseat-host-bridge/tests/machine_identity.rs`
  - 这一步先不做什么：先不写服务端数据库登记和长轮询中继。
  - 怎么算完成：
    1. 三大平台硬件 ID 解析、命名空间哈希与 UUID v5 派生结果与公式 100% 吻合（macOS 本机已实测读取真实 `IOPlatformUUID`）；
    2. 原子硬链接并发启动测试无覆盖、无截断，权限为 `0600`；
    3. 隔离 `--user-data-dir` 模式不污染共享目录且 `hardwareFingerprint == None`。
  - 怎么验证：
    - `cargo test -p botseat-core host_bridge::machine_identity && cargo test -p botseat-host-bridge --test machine_identity`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1（`FP-091`）、非功能需求 2.2
  - 对应设计：`design.md` §2.3.1、§6.3、`docs/host-bridge-and-screen-protocol.md` §1.4

- [x] 1.2 在 `botseat-db` 与 `botseat-server` 落地宿主机注册、同指纹事务去重合并、设备类型区分、一键清理与内部路由
  - 状态：DONE
  - 这一步到底做什么：严格复用 `Spec 002`（`002/docs/schema-and-migration.md` 表 75 `host_machines`、表 76 `host_machine_grants` 与表 03 `system_settings(namespace='browser_network')`），实现 `POST /api/v0/machines/enroll`（同指纹自动合并迁移授权与网络出口顺序，全禁用历史行拒斥 `403 machine_disabled`）、`GET/PATCH/DELETE /api/v0/machines`（区分 `desktop`/`mobile`，响应绝不暴露 `credential_hash`/`hardware_fingerprint_hash`/`auth_session_id`）、`POST /api/v0/machines/cleanup`（支持 `offline` 与 `duplicates` 两种模式，永不删在线设备、排除设备或带独立指纹的异机），以及内部控制面路由 `/api/internal/machines/observe`、`/api/internal/machines/preferred`、`/api/internal/machines/register`。
  - 做完你能看到什么：老设备重装后再上线不会多出僵尸行，既有授权和浏览器出口优先级自动继承；点一键清理能精准清掉离线或重复旧记录且不误伤在线设备；内部服务可直接观测、注册和解析偏好宿主机。
  - 先依赖什么：1.1、`Spec 002`（PG17 83 表就绪）、`Spec 004`（会话认证就绪）
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.2、3.3、非功能需求 2.2、3.2
    - `design.md` §2.3.1、§3.2.1、§3.3.1、§4.1
    - `docs/host-bridge-and-screen-protocol.md` §1.1、§6
  - 主要改哪里：
    - `crates/botseat-db/src/repos/host_machine_grants.rs`
    - `crates/botseat-server/src/host_bridge/{mod.rs,routes.rs}`
    - `crates/botseat-server/src/router.rs`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 这一步先不做什么：先不接企业 `HostMachineGrant` 细粒度拦截（放阶段 2）。
  - 怎么算完成：
    1. 同指纹重注册事务内自动合并 `host_machine_grants` 与 `system_settings(namespace='browser_network')` 引用并删除旧行；
    2. `cleanup(offline)` 与 `cleanup(duplicates)` 全覆盖边界测试，在线设备与异机独立指纹 0 误删；
    3. `/api/internal/machines/{observe,preferred,register}` 路由集成测试通过，所有响应断言零 `credential_hash`、零 `hardware_fingerprint_hash`、零 `auth_session_id`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp091_enrollment_dedup_cleanup_and_outbound_relay_1rtt_pg17`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2、3.3（`FP-091`）、非功能需求 2.2、3.2
  - 对应设计：`design.md` §2.3.1、§3.2.1、§3.3.1、§6.3

- [x] 1.3 实现纯出站长轮询中继 `MachineRelay`、桌面端 `MachineEnrollmentClient` 与本地幂等回执 `NativeActionReceipts`
  - 状态：DONE
  - 这一步到底做什么：在服务端落地 `MachineRelay`（`20 s` 长轮询、`45 s` 活性、单批 `<= 8`、队列+暂存 `<= 32`、正常完成不唤醒轮询以省 1 RTT、失败/取消立刻唤醒下发 `cancelled`、大文件上传流式落盘暂存防 OOM、断连返 `409 machine_disconnected` 不重放），在客户端落地 `MachineEnrollmentClient`、本地回环 `HostBridgeDispatcher`（严格按 `HOST_BRIDGE_PATHS` 白名单放行）以及 `NativeActionReceipts`（按 `(botId, callId)` 与参数 SHA-256 原子写盘三态回执）。
  - 做完你能看到什么：桌面端不用开公网端口就能被服务端稳定调用，连续发动作少等一个 RTT，中途断网不会误把动作重放两次。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.4、非功能需求 1.1、2.1
    - `design.md` §2.3.2「纯出站中继」、§3.3.1
    - `docs/host-bridge-and-screen-protocol.md` §1.2、§1.3
  - 主要改哪里：
    - `crates/botseat-server/src/host_bridge/{relay.rs,routes.rs}`
    - `crates/botseat-host-bridge/src/{enrollment.rs,bridge.rs,action_receipts.rs}`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 这一步先不做什么：不写屏幕控制或 Chrome Cookie 具体业务逻辑。
  - 怎么算完成：
    1. 正常完成不唤醒长轮询、连续请求零额外 RTT 重建通过专门回归测试；
    2. 调用方取消时宿主机收到 `cancelled` 并触发 `CancellationToken`；
    3. 大文件流式上传暂存自动清理临时文件，无内存飙升；
    4. `NativeActionReceipts` 重复同参复用结果、同 ID 异参或 `uncertain`（含崩溃重启恢复）严格拒绝。
  - 怎么验证：
    - `cargo test -p botseat-host-bridge --test machine_identity action_receipts && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp091_enrollment_dedup_cleanup_and_outbound_relay_1rtt_pg17`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4（`FP-091`）、非功能需求 1.1、2.1
  - 对应设计：`design.md` §2.3.2、§3.3.1

### 阶段检查

- [x] 1.4 阶段 1 检查点：宿主机身份与出站中继底座站稳
  - 状态：DONE
  - 这一步到底做什么：把硬件指纹派生、同机注册合并、一键清理和纯出站中继串联跑一遍完整集成测试，确认零重复僵尸设备和零重放风险。
  - 做完你能看到什么：所有上层能力（授权、网络出口、本机控屏、Chrome Cookie）都有了可靠、省 RTT 的宿主机通信地基。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：`requirements.md` 需求 3、`design.md` §2.3.1、§2.3.2、§6.3
  - 主要改哪里：阶段 1 相关文件与测试
  - 这一步先不做什么：不提前实现网络出口或屏幕捕获。
  - 怎么算完成：
    1. 阶段 1 全部单测与 PG17 集成测试绿灯；
    2. `cargo clippy --workspace --all-targets -- -D warnings` 零告警。
  - 怎么验证：
    - `cargo clippy --workspace --all-targets -- -D warnings && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp091_enrollment_dedup_cleanup_and_outbound_relay_1rtt_pg17`
  - 对应需求：`requirements.md` 需求 3（`FP-091`）
  - 对应设计：`design.md` §2.3.1、§2.3.2、§6.3

---

## 阶段 2：`HostMachineGrant` 细粒度授权、审批门禁与秒级级联吊销（`FP-091`）

- [x] 2.1 实现 `HostMachineGrantService`、企业受控守卫与 `approval_requests(kind = 'host_action')` 门禁
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-db` 与 `botseat-server` 落地 `Spec 002` 表 76 `host_machine_grants` 的创建、列表、作用域校验（匹配 `machine_id`/`owner_user_id`/`scope_type(task|bot)`/`scope_id`/`allowed_capabilities` 以及 `allow_browser_egress`、`allow_host_shell`、`allow_file_transfer` 授权位、未吊销未过期）以及 `can_use_as_browser_egress` 企业反扩散守卫（高隔离 `isolation_rank > 0` 或专用 `role = 'dedicated'` 云电脑恒返回 `false`）；接入 `approval_requests(kind = 'host_action')` 支持需要远程确认的宿主机动作审批；同步增强 `/api/v0/host-machine-grants` 端点与 `/api/v0/host-action-approvals` 审批端点。
  - 做完你能看到什么：个人空间零回归；企业空间里没授权或超范围/过期或缺少 `allow_host_shell`/`allow_file_transfer` 授权位调用宿主机一律返 `403 env_host_machine_unauthorized` 并留下脱敏审计记录。
  - 先依赖什么：1.4、`Spec 002`（`host_machine_grants` 与 `approval_requests`）、`Spec 011`（企业空间配置约定）
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.5、需求 4 / 验收 4.7、需求 6、需求 7、非功能需求 3.2
    - `design.md` §2.3.2、§3.2.2、§3.3.2
    - `docs/host-bridge-and-screen-protocol.md` §2
  - 主要改哪里：
    - `crates/botseat-db/src/repos/host_machine_grants.rs`
    - `crates/botseat-server/src/host_bridge/{grants.rs,routes.rs}`
    - `crates/botseat-server/src/spec007/execution_environment.rs`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 这一步先不做什么：不在企业空间开放 `HostScreen`（企业空间永远关闭本机控屏）。
  - 怎么算完成：
    1. 个人空间零回归直接放行，企业空间无有效授权、跨员工、过期、能力或 `allow_host_shell`/`allow_file_transfer`/`allow_browser_egress` 不匹配全部返 `403`；
    2. 高隔离/专用云电脑调用 `can_use_as_browser_egress` 恒返 `false`；
    3. `approval_requests(kind = 'host_action')` 状态流转与脱敏载荷验证通过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e --test spec007_integration`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.5（`FP-091`）、需求 4 / 验收 4.7、需求 6（`FP-098`）、非功能需求 3.2
  - 对应设计：`design.md` §2.3.2、§3.2.2、§3.3.2

- [x] 2.2 打通单条/整机/按员工/会话/策略级联秒级吊销链路
  - 状态：DONE
  - 这一步到底做什么：把 `revoke_host_machine_grant`、`patch_machine(enabled=false)`、`delete_machine`、`internal_freeze_employee`、`auth_sign_out`（会话撤销）与 `internal_patch_host_machine_policy(false)` 全部接入 `HostBridgeState::cascade_revoke_machine(s)` 统一级联钩子，确保一旦吊销即刻写审计并同步触发 `relay.disconnect`、`browser_network.revoke_machine`、`screen_stream.revoke_machine` 与 `host_jobs.abort_all_for_machine`（即时终止运行中宿主机 Shell 进程树与在途文件传输流）。
  - 做完你能看到什么：不管是员工禁用设备、改密登出、管理员撤单条授权，还是企业关闭本机策略，正在跑的中继、浏览器出口、屏幕流、宿主机 Shell 作业和文件传输都能在秒级内同时掐断，没有任何漏网连接。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.6、需求 6 / 验收 6.4、非功能需求 2.1
    - `design.md` §2.3.2、§4.2.1、§5.3
  - 主要改哪里：
    - `crates/botseat-server/src/host_bridge/{mod.rs,grants.rs,routes.rs}`
    - `crates/botseat-server/src/spec007/execution_environment.rs`
    - `crates/botseat-server/src/auth/routes.rs`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 这一步先不做什么：不写 Hub 服务端代码（仅保留策略回调入口）。
  - 怎么算完成：
    1. 6 类吊销触发源均验证中继、网络出口、屏幕流与宿主机作业/传输回调 100% 被同步调用；
    2. 吊销后同一凭证再次发起 `/poll` 或 WS 握手立刻返回 `401`/`403`。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp091_all_revocation_triggers_cascade_immediately_pg17`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.6（`FP-091`）、需求 6 / 验收 6.4（`FP-098`）、非功能需求 2.1
  - 对应设计：`design.md` §2.3.2、§4.2.1、§5.3

### 阶段检查

- [x] 2.3 阶段 2 检查点：`FP-091` 全量能力与安全吊销闭环验收
  - 状态：DONE
  - 这一步到底做什么：通跑 `FP-091` 全部数据库与权限集成测试，核对审计脱敏与企业/个人隔离。
  - 做完你能看到什么：`FP-091` 从设备指纹、去重清理到企业授权与秒级吊销全部验收通过。
  - 先依赖什么：2.1、2.2
  - 开始前先看：`requirements.md` 需求 3、`design.md` §2.3.1、§2.3.2、§6.3
  - 主要改哪里：阶段 2 相关文件与测试
  - 这一步先不做什么：暂不写浏览器网络数据面。
  - 怎么算完成：
    1. `fp091_enrollment_dedup_cleanup_and_outbound_relay_1rtt_pg17` 与 `fp091_all_revocation_triggers_cascade_immediately_pg17` 全绿；
    2. 审计记录零明文凭证与指纹泄漏。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp091_`
  - 对应需求：`requirements.md` 需求 3（`FP-091`）
  - 对应设计：`design.md` §2.3.1–§2.3.2、§3.2.1–§3.2.2、§4.2.1

---

## 阶段 3：跨平台浏览器网络出口隧道与移动/桌面共享引擎（`FP-092`）

- [x] 3.1 在 `botseat-core` 与 `botseat-host-bridge` 实现 `botseat-browser-network.v1` 编解码、Public-Only 策略与共享 `BrowserNetworkProviderEngine`
  - 状态：DONE
  - 这一步到底做什么：实现 12 字节帧头编解码器、`OpenTarget` 校验、Public-Only 策略（拦截 `localhost`/`.local`/私网/回环/IPv6 过渡段与含任一私网记录的混合 DNS）、Happy Eyeballs 交替双栈拨号（DNS `5 s`、单连接 `3 s`、总超时 `15 s`）、64 路 Mux 窗口流控（`128/256 KiB`、`16 MiB` 队列）及 2 秒租约续期和 epoch fencing 引擎；同步实现本地按 `(serverUrl, deploymentId)` 隔离的 `NetworkConsentStore` 与桌面 5 秒网卡指纹/休眠监听，并向移动端（`Spec 014`）暴露统一的 Rust 生命周期接口（供 Android 前台服务与 iOS Active Scene 调用）。
  - 做完你能看到什么：macOS、Windows、Linux 桌面端与 Android/iOS 移动端共用同一份纯 Rust 出口引擎，严防私网穿透、断网或退后台瞬间掐断旧流不串流。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.1、4.3、4.4、4.5
    - `design.md` §2.3.3「跨平台浏览器网络出口注册、Epoch Fencing 与手动切换」、§6.4
    - `docs/host-bridge-and-screen-protocol.md` §3
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/browser_network.rs`
    - `crates/botseat-host-bridge/src/browser_network/{mod.rs,mux.rs,provider_engine.rs,consent_store.rs,desktop_watcher.rs,mobile_bindings.rs}`
    - `crates/botseat-host-bridge/tests/browser_network_provider.rs`
  - 这一步先不做什么：不写 iOS Network Extension，不改变 `botseat-computer` 的 TUN/SOCKS 架构（见 `Spec 007`）。
  - 怎么算完成：
    1. 12 字节帧合法/非法边界、64 流上限、窗口背压与半关闭单测全过；
    2. 私网 IPv4、回环、IPv6 `64:ff9b::/96`/`2001::/23`/`2002::/16`/`3fff::/20` 与混合私网 DNS 全部返回 `destination_blocked`；
    3. epoch 切换与退后台/休眠后旧流和迟到 TCP 套接字 100% 被销毁。
  - 怎么验证：
    - `cargo test -p botseat-core host_bridge::browser_network && cargo test -p botseat-host-bridge --test browser_network_provider`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.1、4.3、4.4、4.5（`FP-092`）、非功能需求 1.3、2.2
  - 对应设计：`design.md` §2.3.3、§6.4、`docs/host-bridge-and-screen-protocol.md` §3

- [x] 3.2 在 `botseat-server` 实现 `BrowserNetworkService` 路由仲裁、分机持久化、重试探测与手动切换 API
  - 状态：DONE
  - 这一步到底做什么：落地 `BrowserNetworkService` 与 `system_settings(namespace = 'browser_network')` 持久化（自动兼容升级单机与按 `computer_id` 分机配置），升级 `crates/botseat-server/src/spec007/browser_network.rs` 提供 `GET /api/v0/machines/channel/browser-network-identity`、`GET/PATCH /api/v0/server-settings/browser-network`、`POST /api/server-settings/browser-network/retry`、`WSS /api/v0/machines/channel/browser-network`（真实 12 字节帧设备 Provider，上限 16）与 `WSS /api/internal/browser-network/channel`（真实 12 字节帧云电脑通道）；落地 `expectedRevision` 乐观锁、首次有效租约自动加入 `sourceOrder`（先过企业 `can_use_as_browser_egress` 反扩散校验）、断线立即 failover、30 秒稳定 failback、每 10 秒复验设备认证与 route epoch fencing。
  - 做完你能看到什么：电脑操作界面（VNC 顶栏）和设置页可直观看当前出口和状态，用户可一键手动重试探测或点选目标电脑/手机置顶切换并立即 fence 旧流，企业高隔离云电脑绝不会被员工本机出口污染。
  - 先依赖什么：2.3、3.1
  - 开始前先看：
    - `requirements.md` 需求 4 / 验收 4.2、4.3、4.6、4.7、非功能需求 1.3、2.2
    - `design.md` §2.3.3、§3.2.3、§3.3.3、§4.2.4、§6.4
    - `docs/host-bridge-and-screen-protocol.md` §3.2、§3.4
  - 主要改哪里：
    - `crates/botseat-server/src/host_bridge/browser_network_service.rs`
    - `crates/botseat-server/src/spec007/{browser_network.rs,mod.rs}`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 这一步先不做什么：不写 Tauri/Flutter 前端页面本身（界面集成归 `Spec 012`/`Spec 014`，本步交付完整 API 与契约）。
  - 怎么算完成：
    1. 真实 `BrowserNetworkProviderEngine` + 云电脑 WS + 真实 TCP 回显服务器完成租约、Open/Ready/Data、私网拦截、断线立即 failover、30s failback 与 `/api/server-settings/browser-network/retry` 集成测试；
    2. 并发 `PATCH` 旧 `expectedRevision` 返回 `409 network_revision_conflict`；
    3. 企业高隔离云电脑禁止设备自动注册与手动选入，Spec 007 既有测试全绿。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp092_ --test spec007_integration`
  - 对应需求：`requirements.md` 需求 4 / 验收 4.2、4.3、4.6、4.7（`FP-092`）、非功能需求 1.3、2.2
  - 对应设计：`design.md` §2.3.3、§3.2.3、§3.3.3、§4.2.4、§6.4

### 阶段检查

- [x] 3.3 阶段 3 检查点：`FP-092` 跨平台浏览器网络出口与 Epoch Fencing 验收
  - 状态：DONE
  - 这一步到底做什么：联合回放桌面端与移动端共享 Rust Provider 引擎直连 `BrowserNetworkService` 的真实本地回环 WebSocket 测试，验证公网转发、私网拦截、手动切换和吊销断连。
  - 做完你能看到什么：`FP-092` 后端与跨平台共享引擎已完全可交付，桌面端和移动端直接挂载平台生命周期即可上线。
  - 先依赖什么：3.1、3.2
  - 开始前先看：`requirements.md` 需求 4、`design.md` §2.3.3、§6.4
  - 主要改哪里：阶段 3 相关文件与测试
  - 这一步先不做什么：暂不写本机屏幕捕获。
  - 怎么算完成：
    1. `browser_network_provider` 与 `fp092_real_browser_network_v1_12byte_ws_tunnel_fencing_and_retry_pg17` 全部绿灯；
    2. 真实 WebSocket 回环下 64 并发流上限、切 epoch 后旧流 `network_epoch_stale` 零字节穿透。
  - 怎么验证：
    - `cargo test -p botseat-core host_bridge::browser_network && cargo test -p botseat-host-bridge --test browser_network_provider && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp092_`
  - 对应需求：`requirements.md` 需求 4（`FP-092`）
  - 对应设计：`design.md` §2.3.3、§4.2.4、§6.4

---

## 阶段 4：跨平台 Rust 本机屏幕控制、像素差分稳定检测、风控浮层与观测流（`FP-090`）

- [x] 4.1 在 `botseat-core` 与 `botseat-host-bridge` 实现 `HostScreen` 纯逻辑核心（像素差分、稳定性检测、风控守卫、隐私遮挡、控制器状态机）
  - 状态：DONE
  - 这一步到底做什么：一次性把不依赖具体操作系统的核心控屏逻辑写成纯 Rust 并配齐假后端 `FakeHostScreenPlatform`：
    1. `HostScreenInput` 校验（含 `then <= 9` 常规 / `<= 31` 语音、禁止 `then` 含 `screenshot`、坐标换算与 `displayTopologyKey`）；
    2. `pixel_diff`（128×72 灰度网格、32×18 分块、亮度差 `> 6`、最小 `>= 3` 块、150ms 防抖、`2 fps` / 语音 `1 fps` 限速）与 `wait_for_stable_screen`（`80/240/2000 ms` 与语音 `60/120/400 ms`）；
    3. `encode_frame_within_budget`（纯 Rust ITU-T T.81 Baseline JPEG 编码、`70 -> 55 -> 40` 降质 + `0.75x` 缩宽保证 `<= 250 KB`）与 `apply_privacy_masks`（按遮挡矩形在编码前涂黑位图）；
    4. `assess_high_risk_action`（`payment` > `delete` > `credentials` > `send`、防误报词库、快捷键与密码框规则）与倒计时确认协调器（Fail-Closed）；
    5. `ScreenController`（串行 FIFO 队列、按 `botId` 帧几何、30s 空闲、`Esc×2` / `user_took_over` / `releaseAll`、Background 永不降级、`voice-session` / `sync-frame` / `ax-list` 代次校验与密码框脱敏及元数据白名单日志）。
  - 做完你能看到什么：不触碰真实屏幕也能把整个控屏状态机、像素差分、稳定判断、高风险拦截、隐私涂黑和急停接管 100% 跑通自动化测试。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §2.3.4、§2.3.5、§2.3.6、§3.2.4、§3.2.5、§4.2.2、§4.2.3、§6.1、§6.2、§6.5、§6.6
    - `docs/host-bridge-and-screen-protocol.md` §4
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/host_screen.rs`
    - `crates/botseat-host-bridge/src/screen/{mod.rs,platform.rs,capture_budget.rs,privacy_mask.rs,stability.rs,confirmation.rs,frame_stream.rs,controller.rs,fake_platform.rs}`
    - `crates/botseat-host-bridge/tests/screen_controller.rs`
  - 这一步先不做什么：先不调用 macOS/Windows 系统原生 FFI（归 `apps/desktop/src-tauri` 接入）。
  - 怎么算完成：
    1. 像素差分、稳定检测、JPEG 250 KB 预算、隐私涂黑后对应像素全黑单测全过；
    2. 4 类高风险正负样本矩阵（含误报白名单与密码框输入）100% 通过；
    3. `ScreenController` 串行队列、`Esc×2`、24pt 接管、Batch 失败不重放、Background 不降级与语音代次校验全绿；
    4. 日志断言绝不含 base64 图像、输入文字或控件标题。
  - 怎么验证：
    - `cargo test -p botseat-core host_bridge::host_screen && cargo test -p botseat-host-bridge --test screen_controller`
  - 对应需求：`requirements.md` 需求 1、需求 2（`FP-090`）、非功能需求 1.2、2.3、3.2
  - 对应设计：`design.md` §2.3.4–§2.3.6、§4.2.2–§4.2.3、§6.2、§6.5、§6.6

- [x] 4.2 在 `botseat-server` 与 `botseat-computer` 落地目标机选择、企业空间禁令、内存帧流服务 `ScreenFrameStreamService` 与 `HostScreen` 工具保真接入
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `botseat-server` 新增 `GET /api/internal/machines/screen`（复用智能选机逻辑：显式 `machineId` → `preferred` → 唯一可用，多台报 `screen_machine_ambiguous`；企业空间强制 `403 screen_space_unsupported` 且列表固定 `screen: "unavailable"`）及 `ScreenFrameStreamService`（`botseat-screen-stream-v1` 发布者上限 16、观看者单机上限 5、CSWSH Origin 校验、10s 会话重验、1MB 背压丢帧、单机内存最新 1 帧零落盘、撤回秒清缓存）；
    2. 在 `botseat-computer` 仅为非 `research_readonly` 的 `computerUse` 图形化 worker 挂载 `HostScreen` 工具可见性门控、为主机器人追加委派提示，并确保 `bound_tool_image(..., preserve_dimensions=true)` 与 `repair_image_history` 保留 `HostScreen` 原始像素尺寸。
  - 做完你能看到什么：服务端和云电脑的控屏链路全部打通，企业空间全链路锁死不可见、不可路由，观看流只存内存最新 1 帧且绝不堆积、绝不落盘。
  - 先依赖什么：1.4、4.1、`Spec 007`（云电脑工具注册框架）
  - 开始前先看：
    - `requirements.md` 需求 1 / 验收 1.1、1.5、需求 7 / 验收 7.1–7.4
    - `design.md` §2.1、§3.3.4、§3.3.5、§6.1、§6.6
    - `docs/host-bridge-and-screen-protocol.md` §4.1、§4.2
  - 主要改哪里：
    - `crates/botseat-server/src/host_bridge/{screen_stream.rs,routes.rs}`
    - `crates/botseat-computer/src/tools/host_screen.rs`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 这一步先不做什么：不写 macOS/Windows 桌面端原生 FFI 与窗口浮层（见 4.3）。
  - 怎么算完成：
    1. 企业空间下设备列表、心跳、选机与帧流 100% 拒绝并返 `screen_space_unsupported`；
    2. 帧流 CSWSH 拦截、10s 会话重验、慢消费者 1MB 丢帧、断连/撤回立即清零最新帧全绿；
    3. 非 `computerUse` worker、`research_readonly`、自动化任务不暴露 `HostScreen`；`HostScreen` 图片在历史重校验中像素尺寸 0 缩放。
  - 怎么验证：
    - `cargo test -p botseat-computer tools::host_screen && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp090_`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.1、1.5、需求 7（`FP-090`）、非功能需求 1.2、3.2
  - 对应设计：`design.md` §3.3.4、§3.3.5、§6.1、§6.6

- [ ] 4.3 在 Tauri v2 桌面端实现 macOS 与 Windows 原生 `HostScreenPlatform`、防截屏控屏边框与倒计时确认浮层（并预留 Linux 后端）
  - 状态：BLOCKED（代码实现、macOS 原生实机验证及 Windows 11 真机 `10.255.0.85` 原生编译/DPAPI/钩子/桥接测试已通过子规格 [`Spec 013.1：桌面端宿主机桥接接入`](../013.1-桌面端宿主机桥接接入/README.md) 完成，详见 `specs/013.1-桌面端宿主机桥接接入/docs/20261225-实机端到端验收记录.md`；仅因 `10.255.0.85` 无已登录交互式桌面会话，物理屏 `BitBlt`/`SendInput`/`WDA_EXCLUDEFROMCAPTURE` 交互实测待 Console/RDP 登录后关闭 `Spec 013.1` 任务 `5.3`）
  - 这一步到底做什么：将已完整落地在 `crates/botseat-host-bridge/src/screen/` 的 `HostScreenPlatform` / `ConfirmResponder` Trait 与 `ScreenController` 挂载到 `apps/desktop/src-tauri` 原生壳（macOS ScreenCaptureKit/CGEvent/AXUIElement/`NSGlassEffectView` + `NSWindowSharingNone`、Windows DXGI/SendInput/UIA/`WDA_EXCLUDEFROMCAPTURE`、Linux X11 可插拔适配）。
  - 当前边界与实机验证说明：共享纯 Rust 控屏引擎、`/v1/screen/*`（`voice-session`/`sync-frame`/`ax-list`）的 `HostBridgeWorker` 分发消费、`apps/desktop/src-tauri/src/host_screen/`（macOS/Windows/Linux 原生实现、防截屏边框浮窗与高风险倒计时确认窗）、macOS 本机实机验证及 Windows 11（`10.255.0.85`）原生编译/钩子/DPAPI/手动桥接验证均已在 `Spec 013.1` 完成；仅 Windows 交互式桌面会话下的物理屏 `BitBlt`/`SendInput`/`WDA_EXCLUDEFROMCAPTURE` 实测（`Spec 013.1` 任务 `5.3`）保持 `BLOCKED`。
  - 先依赖什么：4.1、4.2、`Spec 012`（Tauri v2 桌面宿主合并）
  - 主要改哪里：
    - 共享引擎与 Trait：`crates/botseat-host-bridge/src/screen/{platform.rs,controller.rs,confirmation.rs,frame_stream.rs,capture_budget.rs,privacy_mask.rs,stability.rs}`
    - 已接入 Tauri v2 桌面原生实现：`apps/desktop/src-tauri/src/host_screen/{mod.rs,overlay.rs,confirm.rs,macos.rs,windows.rs,linux.rs}`
  - 怎么验证：
    - `cargo test -p botseat-host-bridge --test screen_controller`（引擎闭环）；待与 Spec 012 汇合后在 macOS/Windows 真机按清单实测防截屏浮层与 TCC 授权引导。
  - 对应需求：`requirements.md` 需求 1、需求 2（`FP-090`）、非功能需求 1.2、2.1、2.3、3.1
  - 对应设计：`design.md` §2.3.4–§2.3.6、§7.3

### 阶段检查

- [x] 4.4 阶段 4 检查点：`FP-090` 跨平台本机屏幕控制引擎与服务端观测流验收
  - 状态：DONE
  - 这一步到底做什么：复核阶段 4 全部单测与 PG17 集成测试（250 KB 预算编码、静止零编码、隐私涂黑、4 类风控、急停/接管、CSWSH 拦截、企业空间 403 与内存最新 1 帧零落盘）。
  - 做完你能看到什么：`FP-090` 共享 Rust 引擎与服务端/云电脑链路全部绿灯就绪，可直接由 `apps/desktop/src-tauri` 挂载 `HostScreenPlatform`。
  - 先依赖什么：4.1、4.2
  - 主要改哪里：阶段 4 相关文件与测试
  - 怎么验证：
    - `cargo test -p botseat-core host_bridge::host_screen && cargo test -p botseat-host-bridge --test screen_controller && cargo test -p botseat-computer tools::host_screen && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp090_`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 7（`FP-090`）、非功能需求 1.2、2.1、2.3
  - 对应设计：`design.md` §2.3.4–§2.3.6、§6.1–§6.2、§6.5–§6.6

---

## 阶段 5：跨平台 Chrome Cookie 提取、宿主机 Shell/文件互传（`FP-098`）与全量终验

- [x] 5.1 在 `botseat-host-bridge` 实现跨平台 Chrome Cookie 两阶段安全枚举与加密提取（`FP-095`）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-host-bridge` 实现 `ChromeCookieCollector`（配零 C 依赖的纯 Rust 只读 SQLite3 文件解析器 `ReadonlySqliteDb` 避免与 `sqlx` 的 `libsqlite3` 链接冲突并杜绝 `RUSTSEC-2026-0459`），接入 `HostBridgeDispatcher` 的 `RequestCookieOriginApproval`：
    1. 枚举阶段读取 `Local State` 的 `profile.info_cache`，仅放行 `Default`/`Profile \d+`，用 `canonicalize` 校验防符号链接逃逸，只读打开 SQLite 返回去重 `{ origin, profileId, profileDisplayName }`；
    2. 提取阶段限制 `<= 32` 项精确命中、校验域名格式防注入，按平台解密（macOS Keychain `Chrome Safe Storage` + PBKDF2-SHA1 1003 次 + AES-128-CBC；Windows AES-256-GCM 密文解密引擎与 `v20` 明确报 `ChromeCookieEncryptionUnsupported` 已完成，当前通过可注入 `CookieKeyProvider` 路径验收，Windows 原生 `CryptUnprotectData` DPAPI 密钥读取留待 Windows 桌面宿主真机挂接；Linux Secret Service + PBKDF2-SHA1 1 次 + AES-128-CBC）；
    3. DB `version >= 24` 常量时间校验前 32 字节为 `SHA-256(host_key)`，过滤已过期 Cookie，保留 `secure`/`httpOnly`/`sameSite`/CHIPS `partitionKey`，密钥缓冲全部使用 `zeroize::Zeroizing` 自动清零，严禁落服务端磁盘或写入日志。
  - 做完你能看到什么：云电脑需要复用用户本机 Chrome 登录态时，能精准列出域名并安全提取指定站点未过期 Cookie，密钥用完即毁且遇到新版 Windows `v20` 加密时给出清晰提示不崩溃。
  - 先依赖什么：1.4
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/chrome_cookies.rs`
    - `crates/botseat-host-bridge/src/chrome_cookies/{mod.rs,decrypt.rs,sqlite_reader.rs}`
    - `crates/botseat-host-bridge/tests/chrome_cookies.rs`
  - 这一步先不做什么：绝不实现 `FP-093`（iMessage）或 `FP-094`（Contacts）；绝不尝试绕过或提权破解 Windows `v20` App-Bound Encryption。
  - 怎么算完成：
    1. macOS（`v10` + `version >= 24`）、Windows（`v10` AES-256-GCM + `v20` 清晰拒斥）、Linux 解密与过期/CHIPS 单测全过（使用真实 `sqlite3` 生成的 SQLite 数据库文件实测）；
    2. 符号链接目录逃逸、非法域名、超 32 项请求、未列出域名全部精准拦截；
    3. 日志仅记录计数元数据，`zeroize` 擦除密钥缓冲验证通过。
  - 怎么验证：
    - `cargo test -p botseat-core host_bridge::chrome_cookies && cargo test -p botseat-host-bridge --test chrome_cookies`
  - 对应需求：`requirements.md` 需求 5（`FP-095`）、需求 7 / 验收 7.4、非功能需求 3.2
  - 对应设计：`design.md` §2.3.7、§3.2.6、§3.3.6、§6.6、`docs/host-bridge-and-screen-protocol.md` §5

- [x] 5.2 实现并黑盒验收宿主机 Shell 执行与 256 MiB 双向文件互传（`FP-098`）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server`、`botseat-computer` 与 `botseat-host-bridge` 端到端落地 `FP-098`：
    1. 落地 `ListMachines` 工具客户端与 `GET /api/internal/machines/observe` 联调，准确返回在线宿主机及其 `allowHostShell`/`allowFileTransfer`/`allowBrowserEgress` 授权能力；
    2. 落地宿主机异步 Shell 作业端点 `host/jobs`（`POST/GET/DELETE /api/internal/machines/:machineId/host/jobs` 转发 `/v1/shell`、`/v1/await-shell`），宿主机侧独立进程组（Unix `setsid`）执行、有界输出、显式取消与撤权 `kill(-pgid, SIGKILL)` 杀进程树，强制校验 `host_machine_grants.allow_host_shell` 且断连绝不重放；
    3. 落地 `CopyToBox` 与 `CopyFromBox` 双向流式文件互传，严格校验 `host_machine_grants.allow_file_transfer` 与 **`256 MiB` 单文件硬上限**，流式落盘暂存、`O_NOFOLLOW` 防符号链接逃逸并做 SHA-256 校验与 `.part` 暂存清理；
    4. 接入即时撤权中止链路并实跑真实 OS 进程树撤权黑盒测试。
  - 做完你能看到什么：机器人能安全列举宿主机、在授权开关开启的前提下执行本机命令并在本机与云电脑之间高速互传最大 `256 MiB` 文件；关闭授权或撤权瞬间立刻刹停无残留。
  - 先依赖什么：2.3、`Spec 007`（云电脑工具注册框架）
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/host_jobs.rs`
    - `crates/botseat-host-bridge/src/{shell_jobs.rs,file_transfer.rs,worker.rs,enrollment.rs}`
    - `crates/botseat-server/src/host_bridge/{host_jobs.rs,routes.rs}`
    - `crates/botseat-computer/src/tools/host_transfer.rs`
    - `crates/botseat-host-bridge/tests/host_shell_and_transfer.rs`
    - `crates/botseat-server/tests/spec013_host_bridge_e2e.rs`
  - 怎么验证：
    - `cargo test -p botseat-host-bridge --test host_shell_and_transfer && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e fp098_`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.1–6.4（`FP-098`）、非功能需求 1.1、2.1
  - 对应设计：`design.md` §2.3.8、§3.2.7、§3.3.7、§6.7、`docs/host-bridge-and-screen-protocol.md` §5a

- [x] 5.3 确认 `FP-093` 与 `FP-094` 延后边界及可扩展能力槽位核验
  - 状态：DONE
  - 这一步到底做什么：静态核验代码库与数据库迁移确认未引入任何 `FP-093`（macOS iMessage 白名单桥接）或 `FP-094`（macOS 通讯录读取桥接）的冗余表、工具或残留依赖，同时核验 `host_machines.capabilities` JSONB 与 `HostBridgeDispatcher` 分发器保留干净扩展位，未来二期按需开启无需改表或改中继协议。
  - 主要改哪里：
    - `crates/botseat-core/src/host_bridge/machine_identity.rs`（`HostMachineCapabilities` 扩展位往返测试）
    - `crates/botseat-host-bridge/src/bridge.rs` & `crates/botseat-host-bridge/tests/machine_identity.rs`（`capabilities_extensibility_rejects_deferred_imessage_and_contacts`）
  - 怎么验证：
    - `cargo test -p botseat-core capabilities_extensibility && cargo test -p botseat-host-bridge capabilities_extensibility`
  - 对应需求：`requirements.md` 范围说明（`FP-093`、`FP-094` 标记 `DEFER`）、非功能需求 3.1
  - 对应设计：`design.md` §1.3、§4.1、§8.2

### 最终检查

- [ ] 5.4 最终检查点：`Spec 013` 全量对账（`FP-090` ～ `FP-095`、`FP-098`）与合规安全终验
  - 状态：IN_PROGRESS（核心共享引擎、服务端/Worker 真实对话宿主机工具链、Tauri v2 桌面端接入与 macOS 实机验证均已通过 [`Spec 013.1`](../013.1-桌面端宿主机桥接接入/README.md) 闭环，详见 [`20261225-实机端到端验收记录.md`](../013.1-桌面端宿主机桥接接入/docs/20261225-实机端到端验收记录.md)；仅 `Spec 013.1` 任务 `5.3` Windows 真机实测处于 `BLOCKED`，等待真实 Windows 设备复测后彻底勾选封板）
  - 这一步到底做什么：汇总阶段 1～5 的全部单元测试、PG17 集成测试、`cargo fmt`、`cargo clippy`、`cargo deny` 与 `botseat-core` 依赖树核验结果，交由独立 Agent 复核闭环；并如实标注真机验证边界：
    - **已实机验证项（macOS 本机 + 一次性 PG17 容器）**：真实 `IOPlatformUUID` 读取与原子 `0600` 硬链接持久化、真实 PG17 同指纹事务去重合并与清理、跨用户抢占防护、纯出站 1-RTT 中继与断连复位、6 类级联吊销（当前 E2E 重点验证中继即时断开与活跃出口切回广播）、真实 `botseat-browser-network.v1` 12 字节帧 WS 双向隧道与 Public-Only/多云电脑流隔离/企业高隔离反扩散拦截、真实 `sqlite3` 生成的 Chrome DB v24 跨平台（macOS AES-128-CBC / Windows 注入密钥路径+AES-256-GCM+`v20` 拒斥 / Linux）解密与 `zeroize`、真实 OS `setsid` 进程组撤权杀树、1.5 MiB 双向真实流式传输（SHA-256 逐字节校验）+ 256 MiB 边界握手与 `413` 超限拒绝 + `O_NOFOLLOW` 防符号链接逃逸、Spec 007 全量回归绿灯。
    - **平台/设备边界受限项（仅剩跨机实测）**：Windows 真机原生控屏/DPAPI 实测（`Spec 013.1` 任务 `5.3` `BLOCKED`，待接入真实 Windows 宿主机复测）、Linux X11/SecretService 原生调用及 Spec 014 Android/iOS 真机前台共享联调。
  - 先依赖什么：1.4、2.3、3.3、4.4、5.1、5.2、5.3
  - 主要改哪里：本 Spec 全部测试验证与状态回写
  - 怎么验证：
    - `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check licenses bans advisories && cargo tree -p botseat-core --edges normal --depth 1 && cargo test -p botseat-core -p botseat-host-bridge -p botseat-computer --all-targets && bash scripts/test-db.sh -p botseat-server --test spec013_host_bridge_e2e --test spec007_integration && bash scripts/test-db.sh -p botseat-db --lib`
  - 对应需求：`requirements.md` 全部功能需求（`FP-090` ～ `FP-095`、`FP-098`）与全部非功能需求（1.1–1.3、2.1–2.3、3.1–3.2）
  - 对应设计：`design.md` 全文

---

## `FP-090` ～ `FP-095`、`FP-098` 逐项追踪总表

| 对账编号 | 能力摘要 | 裁决 | 覆盖任务 | 验证方式 | 状态 |
| --- | --- | --- | --- | --- | --- |
| `FP-090` | 跨平台 Rust 本机屏幕控制闭环（共享纯 Rust 引擎、服务端帧流与 `Spec 013.1` Tauri v2 桌面端 macOS/Windows 原生实现、防截屏边框浮窗、倒计时确认窗与真实对话 `HostScreen` 均已落地；macOS 真机已实测通过，Windows 真机待复测） | `KEEP` | `4.1`、`4.2`、`4.3`（`BLOCKED`）、`4.4`、`5.4` | `host_screen`/`screen_controller` 单测、`spec013_host_bridge_e2e` 与 `spec013_1_desktop_host_bridge_e2e` PG17 集成测试、`apps/desktop/src-tauri` macOS 实机抓屏/AX/窗口隐私/Retina 缩放验收（Windows 真机归 `Spec 013.1` 任务 `5.3` `BLOCKED`） | `IN_PROGRESS` |
| `FP-091` | 宿主机注册、硬件指纹稳定 `machineId`、同机去重合并、设备类型区分、一键清理、内部路由（`observe`/`preferred`/`register`）、纯出站中继、`NativeActionReceipts` 与 `HostMachineGrant` 授权/秒级级联吊销 | `KEEP` | `1.1`、`1.2`、`1.3`、`1.4`、`2.1`、`2.2`、`2.3`、`5.4` | `machine_identity` 单测（含 macOS 真实 `IOPlatformUUID`）、`spec013_host_bridge_e2e` PG17 集成与跨用户抢占防护/长轮询断连恢复/6 类级联吊销测试 | `DONE` |
| `FP-092` | 桌面端（macOS/Windows/Linux）与移动端（Android/iOS）浏览器网络出口注册、二进制多路复用隧道、Public-Only 策略、Epoch Fencing、重试探测（`browser-network/retry`）、手动切换与状态协同 | `KEEP` | `3.1`、`3.2`、`3.3`、`5.4` | `browser_network_provider` 单测、`spec013_host_bridge_e2e` 真实 12 字节帧 WS 双向隧道、多云电脑流 ID 隔离、企业高隔离云电脑运行时拦截、Public-Only/Epoch Fencing/failover/failback 与吊销广播 E2E、Spec 007 回归 | `DONE` |
| `FP-093` | macOS iMessage 白名单收发桥接（`imessage-bridge`） | `DEFER` | `5.3`（边界核验，首期不实现） | 静态核验无残留表与工具、`capabilities_extensibility` 扩展位兼容性单测 | `DEFER` |
| `FP-094` | macOS 通讯录本地读取桥接（`contacts`） | `DEFER` | `5.3`（边界核验，首期不实现） | 静态核验无残留表与工具、`capabilities_extensibility` 扩展位兼容性单测 | `DEFER` |
| `FP-095` | 宿主机 Chrome Cookie 两阶段安全枚举与跨平台本地加密提取桥接（macOS Keychain / Windows 注入密钥路径+AES-256-GCM / Linux Secret Service，`zeroize` 零残留） | `KEEP` | `5.1`、`5.4` | `chrome_cookies` 真实 SQLite3 v24 跨平台加密样本、防符号链接逃逸与 `zeroize` 单测 | `DONE` |
| `FP-098` | 宿主机 Shell 执行与文件互传（`ListMachines`/`CopyToBox`/`CopyFromBox`、`host/jobs`、`HostBridgeWorker` 中继循环、`256 MiB` 单文件上限、`allow_host_shell`/`allow_file_transfer` 校验与运行中即时撤权中止） | `KEEP` | `2.1`、`2.2`、`5.2`、`5.4` | `host_shell_and_transfer` 真实进程组撤权杀树与 `O_NOFOLLOW` 单测、`spec013_host_bridge_e2e` PG17 E2E（含 `HostBridgeWorker` 双向 `CopyToBox`/`CopyFromBox` 真实流式传输、256 MiB 边界与 413 超限、真实子进程撤权中止） | `DONE` |
