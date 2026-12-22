# 补充文档：原 OutcomeGo Hub 兼容策略与后续改造方案

> 状态：Draft  
> 适用范围：确保全新 Rust 双容器版 BotSeat（`worker` + `computer`）能够无缝对接现有 **OutcomeGo Hub（现称 BotSeat Hub）**，支持新旧员工实例在同一 Hub 下灰度共存与跨代离职交接，并为独立维护的 Hub 仓库提供平滑的三阶段改造路线。
>
> **双仓红线**：严格遵守 [20261215-BotSeat与Hub双仓协作规范.md](../../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)——Hub 始终独立仓库维护，本仓库绝不包含 Hub 私有源码，双方仅通过标准化 HTTP 协议与环境变量契约协作。

---

## 1. 总体目标：新 BotSeat 先兼容老 Hub，老 Hub 分阶段无痛演进

避免出现“必须同步重写 BotSeat 和 Hub 才能上线”的大爆炸耦合风险，采用 **「BotSeat 侧 100% 向前兼容 → Hub 侧按需灰度切换双容器模板 → Hub 侧协议收敛与高密度弹性优化」** 的解耦演进路径：

- **短期零改造接入**：原 OutcomeGo Hub 无需大改业务代码，即可直接把 Rust 员工实例接入现有企业空间，与老版员工实例长期共存；
- **中期密度红利**：利用 Rust `worker` 容器单进程（内存 `< 40 MB`、启动 `< 100 ms`）且企业模式零启动内嵌 PG17 的特性，显著提升 Hub 单宿主机员工实例承载密度；
- **长期协议统一**：逐步将历史 `OUTCOMEGO_*` / `x-outcomego-*` 命名收敛为 `BOTSEAT_*` / `x-botseat-*`，并打通跨代 `Portable Archive` 离职交接。

---

## 2. Rust BotSeat 侧的 4 层向前兼容设计（归属 `Spec 011` / `FP-097`）

### 2.1 双向 HTTP 接口路径 100% 保持兼容

| 方向 | 能力域 | 兼容端点路径（保持不变） |
| --- | --- | --- |
| **BotSeat → Hub** | 反向代理验签公钥 | `GET /api/v1/internal/signing-public-key`（本地缓存 5 分钟，支持 `keyId` 轮转） |
| **BotSeat → Hub** | 模型治理与用量 | `GET /api/v1/models/workspace-policy`、`POST /api/v1/models/authorize-invocation`、`POST /api/v1/models/gateway`（含 `/v1/web/{search,fetch}`）、`POST /api/v1/models/usage-reports`、`GET /api/v1/me/token-usage` |
| **BotSeat → Hub** | 离职交接注册与对账 | `POST /api/v1/internal/handovers/bots/register`（建企业 Bot 必登记）、`POST /api/v1/internal/handovers/reconcile-ownership`（启动权威对账）、`GET /api/v1/internal/handovers/:id/authority`（交接权威查询） |
| **客户端 → Hub** | 员工多云电脑自助视图 | `/api/v1/me/computers/*` |
| **BotSeat → Hub** | 跨员工协作 | `/api/v1/collab/{directory,channels,delegations,events,auto-accept-policy,auto-accept-rules,handover-manifests/*,revocations/abort-ack}` |
| **BotSeat → Hub** | 企业插件策略 | `/api/v1/app-plugins/policy`、`/api/v1/app-plugins/:pluginKey/install-check`、`/api/v1/internal/app-plugins/catalog-sync` |
| **Hub → BotSeat** | 离职交接两阶段控制 | `/api/internal/handover/{freeze,unfreeze,export,rollback-export,stage-import,cleanup-staged,activate,finalize-source-cleanup,reconcile-ownership,reconcile-timeout}` |
| **Hub → BotSeat** | 执行环境生命周期 | `/api/internal/execution-environments/{sync,drain-switch,freeze-employee,freeze-reclaim,host-machine-policy,callback-verify}` |
| **Hub → BotSeat** | 协作事件、模板与健康 | `/api/internal/enterprise/collab/{events,revocations}`、`/api/internal/templates/directives`、`GET /health`、`GET /api/v0/health`、`GET /api/v0/client-bootstrap` |

### 2.2 环境变量与请求头双前缀兼容层

为保证现有 OutcomeGo Hub 编排模板无需立刻改名即可拉起 Rust 实例，Rust `worker` 内置统一的兼容解析层：

1. **环境变量自动回退**（优先读 `BOTSEAT_*`，若为空自动回退读 `OUTCOMEGO_*`，首次检测到旧前缀仅打印一次脱敏告警，绝不输出任何密钥值）：
   - `BOTSEAT_SERVER_KIND` / `OUTCOMEGO_SERVER_KIND`（识别 `enterprise_employee_instance`）
   - `BOTSEAT_HUB_URL` / `OUTCOMEGO_HUB_URL`
   - `BOTSEAT_ENTERPRISE_ID` / `OUTCOMEGO_ENTERPRISE_ID`、`BOTSEAT_ENTERPRISE_NAME` / `OUTCOMEGO_ENTERPRISE_NAME`
   - `BOTSEAT_INSTANCE_ID` / `OUTCOMEGO_INSTANCE_ID`、`BOTSEAT_HUB_INSTANCE_TOKEN` / `OUTCOMEGO_HUB_INSTANCE_TOKEN`
   - `BOTSEAT_HUB_PUBLIC_KEY_PEM` / `OUTCOMEGO_HUB_PUBLIC_KEY_PEM`
   - `BOTSEAT_ENTERPRISE_OWNER_USER_ID` / `OUTCOMEGO_ENTERPRISE_OWNER_USER_ID`
2. **Ed25519 反向代理鉴权头与内部身份头双兼容**：
   - 入站验签按完整同源头组解析（同时支持 `x-botseat-hub-{context,signature,key-id}` 或 `x-outcomego-hub-{context,signature,key-id}`，若同一请求同时携带两组冲突头则立即 `400` 拒绝），严格校验 Ed25519 签名与 ±5 分钟时钟偏移窗口（个人模式下彻底忽略一切 Hub 代理头）；
   - 入站身份头兼容 `x-botseat-{enterprise-id,member-id,instance-id,actor-user-id,actor-role}` 与历史头 `x-enterprise-{id,user-id,actor-role}`；**用户 `Authorization: Bearer` 与实例内部令牌 `x-hub-internal-token` 严格分开传输，禁止混用**；
   - 出站调用 Hub 统一默认档位为 `BOTSEAT_HUB_COMPAT_PROFILE=dual`（仅在兼容老 Hub 过渡期同时附带历史兼容头 `x-outcomego-capability-slot`、`x-outcomego-invocation-id` 等，并将内部运行引擎 `native` 对老 Hub 兼容上报为 `pi`），待 Hub 升至 H2 后切换为 `botseat` 单头档位。

### 2.3 企业模式外接数据库与 Shadow Session 机制

- **自动停用内嵌 PG17**：当检测到 `serverKind = enterprise_employee_instance` 且注入外部 `DATABASE_URL`（或 `BOTSEAT_DB_MODE=external`）时，`worker` 容器的 Rust PID 1 **完全跳过内嵌 PostgreSQL 17 启动**（0 进程、0 内存占用），直接面向 Hub 分配的外部数据库执行 `sqlx` 迁移与读写。
- **Shadow User / Shadow Session 同步**：保留对已通过 Ed25519 验签的 Hub 代理身份自动幂等创建本地影子 `users` / `sessions` 记录的机制（带内存 TTL 缓存与并发去重），保证所有下游外键（Outcome、通知、日历、VNC、宿主机授权）零改造运行，同时 Hub 始终为唯一身份权威。

### 2.4 能力协商与安全门禁兼容

- `/api/v0/client-bootstrap` 按现有契约返回 `SpaceContextView`、`policyState`（Hub 未就绪时默认 `paused_unverified`）、`MANDATORY_ENTERPRISE_INSTANCE_CAPABILITIES`、执行环境能力集（`multi_computer_routing_v1`、`isolation_tier_enforcement_v1`、`reclaim_preservation_gate_v1`），并在企业受限过期/退出态自动并入 `enterprise_exit_notice_v1` 及 Hub 下发的动态强制能力并集。
- 严格执行双仓安全底线：无法隐藏模型入口的旧客户端禁止进入企业空间；Hub 断连时暂停受影响任务，绝不回退个人服务器或个人模型。

---

## 3. 原 OutcomeGo Hub 仓库的三阶段平滑改造方案

> 以下规划供独立维护的 OutcomeGo Hub（BotSeat Hub）仓库作为演进蓝图，与本仓库解耦分步实施。

### 阶段 H1：双容器员工实例编排适配与新旧共存（最小改造，优先级最高）

**目标**：在不改 Hub 核心业务表与管理后台的前提下，支持为员工下发全新 Rust 双容器实例，并与旧版 TS 员工实例共存。

1. **新增实例运行时模板（`runtime_profile = "botseat-rust-v1"`）**：
   - 旧模板为每位员工拉起 `server + worker + migrate + computer + computer-memory-init`（5+ 容器）；
   - 新模板改为仅编排 **`worker`（`BOTSEAT_DB_MODE=external`）**，并按隔离级别绑定共享云电脑池或独立 `computer` 容器（最多 2 容器，零 sidecar、零 init 容器）；
   - Hub 反向代理目标端口维持 `8787` 不变，直接指向新 `worker` 容器。
2. **端口与健康探针复用**：沿用 `GET /api/v0/health`（`status === "ready"`），零改动接入现有健康巡检。
3. **灰度共存验证**：同一企业内允许部分员工运行旧实例、部分员工运行 Rust 实例，重点回归跨员工 Outcome 委派、企业频道同步、统一模型网关计量与插件策略下发。

### 阶段 H2：协议标准化、跨代离职交接与高密度弹性调度（体验与成本红利期）

**目标**：释放 Rust 轻量化带来的服务器成本优势，并完成品牌命名与数据格式统一。

1. **命名与头标准化**：Hub 内部全面切换到 `BOTSEAT_*` / `x-botseat-*`（对仍在运行的旧员工实例保留兼容适配窗口，直到旧实例全部下线）。
2. **跨代离职交接互通**：在 Hub 的离职交接编排中识别源/目标实例的 `handover_format`（旧版 JSON vs 新版 `Portable Archive v1`），支持“旧 TS 员工实例 → 新 Rust 员工实例”的跨代无损 Bot 交接。
3. **高密度部署与按需休眠（Scale-to-Zero / Warm Pool）**：
   - 依托 Rust `worker` 容器 `< 40 MB` 常驻内存和 `< 100 ms` 冷启动，Hub 资源调度器可引入员工实例空闲休眠与请求到达毫秒级唤醒机制，将单台企业宿主机的员工承载密度提升 **5–10 倍**；
   - 同步清理原针对 `computer-memory-init` sidecar 的异常重启补偿逻辑。
4. **客户端版本门禁更新**：在 Hub 的客户端兼容矩阵中登记全新 Tauri v2 桌面端与 Flutter 移动端（`Spec 012` / `Spec 014`）的最低合规版本号。

### 阶段 H3：Hub 高吞吐热路径按需轻量化（长期可选演进）

**目标**：在保持 Hub 组织管理后台稳态迭代的前提下，消除高并发企业部署下的网关瓶颈。

- Hub 的组织架构、审批后台、计费报表等管理面可继续沿用现有技术栈独立演进，**无需强行全量重写**；
- 当企业并发规模上升时，优先将两条纯热路径抽离为独立轻量 Rust 边车/网关组件：
  1. **企业统一模型网关与实时 Token 计量代理**（流式 SSE 转发 + 并发预算扣减，内存与延迟收益最大）；
  2. **Hub 反向代理与 Ed25519 身份签发网关**（高并发长连接 SSE/WS 转发）。

---

## 4. 跨仓联调验收矩阵（冻结前必过）

| 联调场景 | 验证组合 | 预期结果 |
| --- | --- | --- |
| 零改配置接入老 Hub | 老版 OutcomeGo Hub + Rust `worker`（注入旧 `OUTCOMEGO_*` 环境变量） | 自动识别企业模式、不启内嵌 PG17、Ed25519 验签通过、成功拉取模型策略与协作目录 |
| 混合实例跨员工委派 | 员工 A（旧实例）↔ 老 Hub ↔ 员工 B（Rust `worker`） | Outcome 委派、验收回执、撤权中止与脱敏摘要双向一致 |
| 跨代离职交接 | 旧实例冻结导出 → Hub 编排 → Rust 实例导入激活 | 所有权纪元递增、旧会话彻底失效、不泄漏 `personal_private` 记忆与原 Outcome 验收权 |
| Hub 断连保护 | 切断 Rust `worker` 到 Hub 网络 | 受影响企业任务立即暂停、`policyState` 切为 `paused_unverified`，绝不回退个人模型或个人服务器 |
