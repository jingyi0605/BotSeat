# 任务清单 - 企业空间接入与 Hub 协作（人话版，2026-12-22 废止旧 Hub 兼容）

状态：Ready for Review（2026-12-22 架构增量修订）

> **2026-12-22 施工减负说明**：`FP-097` 中涉及旧版 OutcomeGo Hub 的双前缀（`OUTCOMEGO_*` / `x-outcomego-*`）、双发档位（`BOTSEAT_HUB_COMPAT_PROFILE=dual|outcomego`）、`native → pi` 引擎名伪装及旧 TS 实例跨代交接兼容已拍板 **CANCELLED（免实现）**；阶段 1 实施时仅落地新代 BotSeat Hub 唯一标准单前缀 `BOTSEAT_*` / `x-botseat-hub-*` 的 Ed25519 验签、Shadow Session、企业模式零启内嵌 PG17 与零启 `pi-model-bridge`。

## 这份文档是干什么的

这份任务清单不是拿来堆术语的，是拿来让人快速知道：

- 先做什么
- 后做什么
- 每一步到底改什么
- 做完后怎么判断是不是真的完成了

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
- 每做完一个任务，必须立刻更新这里

## 写法要求

每个任务都必须优先回答下面这些问题：

1. 这一步到底做什么
2. 做完后你能看到什么
3. 依赖什么
4. 先看哪些文档
5. 主要改哪些文件
6. 这一步明确不做什么
7. 怎么验证

---

## FP 逐项追踪速查表

| FP 编号 | 对应任务 | 对应需求 | 对应设计章节 |
| --- | --- | --- | --- |
| `FP-077` | 1.1、1.3、1.4、6.2 | `requirements.md` 需求 1 | `design.md` §2.3.1、§3.2.1、§3.3.1、§6.1 |
| `FP-097` | 1.1、1.2、1.3、1.4、6.1、6.2 | `requirements.md` 需求 2 | `design.md` §2.3.2、§3.2.2、§6.2、§6.7、`docs/hub-protocol-contract.md` §1–§2、§8 |
| `FP-078` | 2.1、2.2、2.3、2.4、6.2 | `requirements.md` 需求 3 | `design.md` §2.3.3、§3.2.3、§3.3.2、§4.2.4、`docs/hub-protocol-contract.md` §3 |
| `FP-079` | 3.1、3.2、3.3、3.4、6.2 | `requirements.md` 需求 4 | `design.md` §2.3.4、§3.2.4、§3.3.3、§4.2.1、§6.4–6.5、`docs/hub-protocol-contract.md` §4 |
| `FP-080` | 4.1、4.2、4.3、4.4、6.2 | `requirements.md` 需求 5 | `design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2、§6.3、`docs/hub-protocol-contract.md` §5 |
| `FP-081` | 5.1、5.2、5.4、6.2 | `requirements.md` 需求 6 | `design.md` §2.3.6、§3.2.6、§3.3.5、§4.2.3、§6.4、§6.6、`docs/hub-protocol-contract.md` §6 |
| `FP-082` | 5.3、5.4、6.2 | `requirements.md` 需求 7 | `design.md` §2.3.7、§3.2.7、§3.3.6、§6.6、`docs/hub-protocol-contract.md` §7 |

---

## 阶段 1：分服空间底座、双前缀兼容、Ed25519 验签与零启内嵌 PG17（`FP-077`、`FP-097`）

- [ ] 1.1 实现空间配置双前缀解析器、`SpacePartitionKey` 与空间申报接口
  - 状态：TODO
  - 这一步到底做什么：把唯一按 `BOTSEAT_SERVER_KIND`（缺失回退 `OUTCOMEGO_SERVER_KIND`）判定空间及 `BOTSEAT_*` 优先回退 `OUTCOMEGO_*` 的环境变量解析器写好（统一默认 `BOTSEAT_HUB_COMPAT_PROFILE=dual`），补全空间分区键 SHA-256 规则，并接入 `/api/auth/config` 和 `/api/v0/client-bootstrap`（含 `restricted_expired`/`exiting` 态的 `enterprise_exit_notice_v1` 与 Hub 动态强制能力并集申报）。
  - 做完你能看到什么：给 `worker` 传老版 `OUTCOMEGO_*` 变量也能正确识别为企业员工实例，进程首次读到旧前缀只打 1 条不含密钥的告警；企业模式下自动锁定 `auth_mode = required`，缺 Hub 配置时明确返回 `paused_unverified`。
  - 先依赖什么：`Spec 002`（基础错误结构）、`Spec 004`（`/api/auth/config` 与 `/api/v0/client-bootstrap` 路由骨架）
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §2.3.1「分服连接、空间申报与强制能力门禁」、§3.2.1「`ServerSpaceConfig` 与 `SpaceContextView`」
    - `docs/hub-protocol-contract.md` §1、§2.3
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/space.rs`
    - `crates/botseat-core/src/enterprise/capabilities.rs`
    - `crates/botseat-server/src/routes/auth_config.rs`
    - `crates/botseat-server/src/routes/client_bootstrap.rs`
  - 这一步先不做什么：不做客户端 UI 页面，不接模型网关和委派接口。
  - 怎么算完成：
    1. `BOTSEAT_*` 优先于 `OUTCOMEGO_*`，单次脱敏告警绝不打印令牌值
    2. `SpacePartitionKey` 的规范化与 SHA-256 输出和现有多端结果逐字节一致
    3. 个人模式全流程发起 0 次 Hub 请求，企业模式正确申报强制能力清单与执行环境能力集
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::space`
    - `cargo test -p botseat-server auth_config_and_bootstrap`
  - 对应需求：`requirements.md` 需求 1（`FP-077`）、需求 2（`FP-097`）
  - 对应设计：`design.md` §2.3.1、§3.2.1、§3.3.1、`docs/hub-protocol-contract.md` §1、§2.3

- [ ] 1.2 实现 Hub Ed25519 反向代理验签中间件与 Shadow Session 幂等同步
  - 状态：TODO
  - 这一步到底做什么：在 `botseat-server` 加上 Hub 反向代理签名验证中间件，按完整同源头组认 `x-botseat-hub-*` 和 `x-outcomego-hub-*` 两套头（禁止混拼、新旧冲突即 `400` 拒绝），严格分离用户 `Authorization: Bearer` 与实例 `x-hub-internal-token`，支持 5 分钟公钥缓存与 `keyId` 轮转，验签通过后把影子员工和影子会话幂等写入 `Spec 002` 83 表的 `01 users`（`id TEXT PK`）和 `02 sessions`（`id TEXT PK`）表（兼容非 UUID 外部身份）。
  - 做完你能看到什么：经老版或新版 Hub 代理过来的请求都能毫秒级验签通过并自动补齐本地影子用户/会话，高频请求命中 5 分钟内存缓存零写库；混拼或冲突头直接返回 `400`；个人模式直接无视所有 Hub 代理头。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2（验收 2.3–2.5）
    - `design.md` §2.3.2「双前缀解析、Ed25519 验签、Shadow Session 与零启内嵌 PG17」、§3.2.2
    - `docs/hub-protocol-contract.md` §2.1、§2.2
  - 主要改哪里：
    - `crates/botseat-server/src/middleware/hub_proxy_auth.rs`
    - `crates/botseat-db/src/enterprise/shadow_session.rs`
  - 这一步先不做什么：不改个人模式本地用户名密码登录逻辑。
  - 怎么算完成：
    1. 合法 Ed25519 签名（完整标准组或完整历史组）均可验签通过；混拼半组头、新旧头并存冲突返 `400`；篡改签名、缺头、时钟偏移超 `±5 分钟`、企业/成员头不一致全部拒绝且不写 `users`/`sessions`
    2. 非 UUID 的 Hub `memberId`/`sessionId` 可直接写入 `users(TEXT)`/`sessions(TEXT)`；并发到达的同一 `(memberId, sessionId)` 经 Single-Flight 合并只落一次 upsert，且影子令牌绝不外泄；用户 `Authorization: Bearer` 与 `x-hub-internal-token` 互换测试必拒
  - 怎么验证：
    - `cargo test -p botseat-server hub_proxy_auth`
    - 临时 PG17 容器跑 `users`/`sessions` 并发 Shadow Session 集成测试
  - 对应需求：`requirements.md` 需求 2（`FP-097`）
  - 对应设计：`design.md` §2.3.2、§3.2.2、§6.2、`docs/hub-protocol-contract.md` §2

- [ ] 1.3 落地强制客户端能力门禁（`426`、含 `enterprise_exit_notice_v1` 与 Hub 动态并集）与企业模式零启内嵌 PG17 校验
  - 状态：TODO
  - 这一步到底做什么：第一，加上 `assert_enterprise_client_capabilities` 中间件，按「本地基线 ∪ `restricted_expired`/`exiting` 时的 `enterprise_exit_notice_v1` ∪ Hub 动态强制能力集」求并集校验，缺任一项一律打回 `426 enterprise_capability_missing`；第二，在 `worker` 容器 PID 1（仅管理生命周期，不跑迁移）核验：当 `BOTSEAT_SERVER_KIND = "enterprise_employee_instance"` 且缺外部 `DATABASE_URL` 时在 `initdb` 前 Fail-Closed 终止，存在外部 `DATABASE_URL` 时彻底跳过内嵌 PG17 启动，并由 `botseat-daemon` 统一执行外部库 `sqlx` 迁移。
  - 做完你能看到什么：无法隐藏模型入口或无法渲染退出/受限过期提示的旧客户端被挡在企业空间门外；企业模式缺外部 DB 在 `initdb` 前立即失败不误建本地库；有效外部 PG17 启动后 `ps` 里看不到任何 `postgres` 进程且由 `botseat-daemon` 完成迁移。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 1（验收 1.3）、需求 2（验收 2.2）
    - `design.md` §2.1、§2.3.1、§2.3.2、§6.7
  - 主要改哪里：
    - `crates/botseat-server/src/middleware/enterprise_capability.rs`
    - `crates/botseat-server/src/bin/worker_pid1.rs`（仅管生命周期、跳过内嵌 PG17 与缺外部 DB Fail-Closed）
    - `crates/botseat-server/src/bin/daemon.rs`（统一执行 `sqlx` 迁移）
  - 这一步先不做什么：不改个人模式内嵌 PG17 的自动拉起与优雅停机。
  - 怎么算完成：
    1. 缺少基线能力、`restricted_expired`/`exiting` 缺少 `enterprise_exit_notice_v1` 或缺少 Hub 动态强制能力时，精确返回 HTTP `426` 与 `missingCapabilities`
    2. 企业模式缺失 `DATABASE_URL` 时 PID 1 在 `initdb` 前非零退出；配置外部 PG17 后容器内 `postgres` 进程数为 `0`、`botseat-daemon` 完成迁移且 `/api/v0/health` 正常返回 `ready`
  - 怎么验证：
    - `cargo test -p botseat-server enterprise_capability_gate`
    - 容器冒烟测试检查企业模式下 `pgrep postgres` 返回空且健康探针就绪
  - 对应需求：`requirements.md` 需求 1（`FP-077`）、需求 2（`FP-097`）
  - 对应设计：`design.md` §2.1、§2.3.1、§2.3.2、§6.7

### 阶段检查

- [ ] 1.4 阶段 1 检查点：空间底座与老 Hub 建连站稳
  - 状态：TODO
  - 这一步到底做什么：确认个人/企业分服语义、双前缀回退、Ed25519 验签、Shadow Session、426 门禁和 0 内嵌 PG17 全部打通。
  - 做完你能看到什么：全新 Rust `worker` 已经具备以最小配置零改造接入老版 OutcomeGo Hub 的地基。
  - 先依赖什么：1.1、1.2、1.3
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §2.3.1、§2.3.2、§6.1、§6.2、§6.7
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不提前写跨员工委派和离职交接代码。
  - 怎么算完成：
    1. 阶段 1 单测与容器冒烟全部通过
    2. 个人模式零回归、企业模式零内嵌 PG17 已实测确认
  - 怎么验证：
    - `cargo test -p botseat-core -p botseat-db -p botseat-server enterprise::space hub_proxy_auth enterprise_capability`
  - 对应需求：`requirements.md` 需求 1（`FP-077`）、需求 2（`FP-097`）
  - 对应设计：`design.md` §2.1、§2.3.1–§2.3.2、§3.2.1–§3.2.2

---

## 阶段 2：企业统一模型治理、断连不回退与只读 Token 用量（`FP-078`）

- [ ] 2.1 实现 `WorkspaceModelGuard`：写接口 403 拦截与 8 类视图模型字段清除
  - 状态：TODO
  - 这一步到底做什么：把企业空间里所有能改模型、服务商、密钥、生图/语音/转写模型和 `executorProfiles` 的写接口统统拦成 `403 enterprise_model_managed_by_hub`；把返回给前端的 8 类视图里的底层供应商和模型覆写字段洗干净。
  - 做完你能看到什么：员工端无论用界面还是直接调接口，都改不了任何企业模型配置，也看不到底层供应商名称和单价；但非模型的普通开关（如 `outcomesEnabled`、`streamBotReplies`）仍可正常修改。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 3（验收 3.1、3.2）
    - `design.md` §2.3.3「企业模型授权、统一网关执行、副作用确认与只读用量」
    - `docs/hub-protocol-contract.md` §3.3
  - 主要改哪里：
    - `crates/botseat-messaging/src/hub_gateway/model_guard.rs`
    - `crates/botseat-server/src/routes/settings.rs`（接入写拦截与视图清洗）
  - 这一步先不做什么：不改个人空间自定义模型和 38 个服务商预设逻辑（归 `Spec 008`）。
  - 怎么算完成：
    1. 全部模型写接口与 `FeatureSettings` 的 4 个模型覆写字段均返回 `403 enterprise_model_managed_by_hub`
    2. 8 类视图输出中不含底层 `providerId`（除 `hub-managed` 占位）、`modelId`、`inferenceFallback` 或单价字段
  - 怎么验证：
    - `cargo test -p botseat-messaging workspace_model_guard`
  - 对应需求：`requirements.md` 需求 3（`FP-078`）
  - 对应设计：`design.md` §2.3.3、§6.1、`docs/hub-protocol-contract.md` §3.3

- [ ] 2.2 实现 `HubModelClient`：16 能力槽统一授权网关、断连 fail-closed 与副作用确认
  - 状态：TODO
  - 这一步到底做什么：实现调用 Hub `/api/v1/models/{workspace-policy,authorize-invocation,gateway}` 的客户端，覆盖聊天、规划、评审、生图、实时语音、转写、网页工具、插件、模板、ACP 和 CLI 等全部 16 个能力槽；在 `BOTSEAT_HUB_COMPAT_PROFILE=dual` 默认档位下同步附带旧版出站头 `x-outcomego-capability-slot` 与 `x-outcomego-invocation-id`，并将内部原生引擎 `native` 对老 Hub 兼容上报为 `pi`；Hub 断连或拒绝时按 13 类 `ModelErrorCategory` 暂停或拒绝，绝不回退个人模型；接通 `POST /api/v0/runs/:id/verification` 人工确认恢复接口。
  - 做完你能看到什么：企业空间里一切推理与多媒体能力都带短周期执行租约走 Hub 网关；一断网立刻进入暂停态，绝不会偷偷切到本地或个人模型。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 3（验收 3.3、3.4）
    - `design.md` §2.3.3、§3.2.3、§4.2.4
    - `docs/hub-protocol-contract.md` §3.1、§3.2
  - 主要改哪里：
    - `crates/botseat-messaging/src/hub_gateway/client.rs`
    - `crates/botseat-core/src/enterprise/model_error.rs`
    - `crates/botseat-server/src/routes/workspace_model.rs`
  - 这一步先不做什么：不做 Hub 侧路由池和计费后台实现。
  - 怎么算完成：
    1. 16 个能力槽均先拿 `executionLeaseId` 再走 Hub 网关，个人模式工厂返回 `None`
    2. Mock Hub 返回超时/503/402/403/未确认副作用时，严格映射为标准错误并零回退个人模型
    3. `POST /api/v0/runs/:id/verification` 能安全推进 `paused_needs_verification` 状态
  - 怎么验证：
    - `cargo test -p botseat-messaging hub_model_client`
    - `cargo test -p botseat-server workspace_model_routes`
  - 对应需求：`requirements.md` 需求 3（`FP-078`）
  - 对应设计：`design.md` §2.3.3、§3.2.3、§3.3.2、§4.2.4、`docs/hub-protocol-contract.md` §3

- [ ] 2.3 实现企业只读 Token 用量脱敏查询与 `model_usage_records` 批量幂等上报
  - 状态：TODO
  - 这一步到底做什么：打通 `GET /api/workspace/token-usage`、`GET /api/internal/workspace/token-usage`（给 CLI `botseat model usage` 用），屏蔽企业模式下的 `/token-usage/details` 返回 `403`；在 `botseat-worker` 里把本地 `model_usage_records` 按 `invocation_id` 幂等批量上报给 Hub `/api/v1/models/usage-reports`。
  - 做完你能看到什么：员工和 CLI 只能看到本人在当前企业的脱敏只读 Token 汇总，看不到单价、供应商或他人用量；重试上报不会重复入账。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 3（验收 3.5、3.6）
    - `design.md` §3.3.2、§4.1
    - `docs/hub-protocol-contract.md` §3.2
  - 主要改哪里：
    - `crates/botseat-db/src/enterprise/model_usage.rs`
    - `crates/botseat-worker/src/enterprise_sync/usage_reporter.rs`
    - `crates/botseat-server/src/routes/workspace_model.rs`
  - 这一步先不做什么：不改个人空间多维度用量明细查询（归 `Spec 008`）。
  - 怎么算完成：
    1. `GET /api/workspace/token-usage` 与 `/api/internal/workspace/token-usage` 通过白名单脱敏断言
    2. 企业模式下 `GET /api/workspace/token-usage/details` 恒返 `403 enterprise_model_managed_by_hub`
    3. `model_usage_records` 重复上报同一 `invocation_id` 保持幂等
  - 怎么验证：
    - `cargo test -p botseat-worker enterprise_usage_reporter`
    - `cargo test -p botseat-server token_usage_sanitization`
  - 对应需求：`requirements.md` 需求 3（`FP-078`）
  - 对应设计：`design.md` §2.3.3、§3.3.2、§4.1

### 阶段检查

- [ ] 2.4 阶段 2 检查点：企业模型零绕过与断连不回退验收
  - 状态：TODO
  - 这一步到底做什么：核查全部模型入口、视图、16 能力槽网关与只读用量有没有漏网之鱼。
  - 做完你能看到什么：企业模型治理形成完整闭环，可安全进入跨员工协作阶段。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.3、§6.1
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. 模型写拦截、视图清除、断连不回退、只读脱敏测试全部通过
  - 怎么验证：
    - `cargo test --workspace enterprise_model`
  - 对应需求：`requirements.md` 需求 3（`FP-078`）
  - 对应设计：`design.md` §2.3.3、§3.2.3、§3.3.2、§4.2.4、§6.1

---

## 阶段 3：企业目录、企业频道与跨员工 Outcome 委派闭环（`FP-079`）

- [ ] 3.1 实现 `OutboundCollabSanitizer` 出站脱敏器与 `OriginChain` 转派范围校验
  - 状态：TODO
  - 这一步到底做什么：在 `botseat-core` 里把最硬核的两个纯逻辑守卫写透：一是严格白名单出站脱敏器（禁止键片段、禁止来源类型、私钥/Token/密码/本地路径/CoT 正则扫描）；二是转派 `OriginChain` 校验（锁死原始发起人和原始 Outcome、资源只许收窄不许越界）。
  - 做完你能看到什么：任何企图夹带私聊、私密记忆、密钥、本地绝对路径或思维链的交付包都会在出站前被当场拦下并返回 `400 outbound_privacy_violation`。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 4（验收 4.4、4.6）
    - `design.md` §2.3.4、§3.2.4、§6.4、§6.5
    - `docs/hub-protocol-contract.md` §4.2
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/outbound_sanitizer.rs`
    - `crates/botseat-core/src/enterprise/delegation_origin.rs`
  - 这一步先不做什么：不写 HTTP 路由和数据库仓储。
  - 怎么算完成：
    1. 红队泄漏样本 100% 拦截，合法摘要与授权证据引用正常通过
    2. 转派篡改 `originInitiatorUserId`/`originOutcomeRef`、扩权 `allowedResources` 或跨项目均被精准拒绝
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::outbound_sanitizer enterprise::delegation_origin`
  - 对应需求：`requirements.md` 需求 4（`FP-079`）
  - 对应设计：`design.md` §3.2.4、§6.4、§6.5、`docs/hub-protocol-contract.md` §4.2

- [ ] 3.2 实现 Hub 协作客户端、企业目录脱敏代理与企业频道绑定同步
  - 状态：TODO
  - 这一步到底做什么：接入 Hub `/api/v1/collab/*`，实现企业成员目录查询（清洗强制 `controllableBot = false`、`guest` 强制 `delegatable = false`）和企业频道绑定、按 `afterSequence` 增量同步及发消息（持久化到 `enterprise_channel_bindings`，发消息绝不创建本地 `ChannelRound` 或唤醒同事机器人）。
  - 做完你能看到什么：员工能在企业空间看到同事目录和企业频道并正常收发消息，同事不会被当成可直接操控的 Bot；个人模式访问 `/api/enterprise/collab/*` 直接返回 `403 enterprise_collab_disabled`。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 4（验收 4.1–4.3）
    - `design.md` §2.3.4、§3.3.3、§4.1
    - `docs/hub-protocol-contract.md` §4.1
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/collab_client.rs`
    - `crates/botseat-db/src/enterprise/channel_bindings.rs`
    - `crates/botseat-server/src/routes/enterprise_collab.rs`
  - 这一步先不做什么：不做委派流转和自动接单规则（放到 3.3）。
  - 怎么算完成：
    1. 个人模式所有协作路由恒返 `403 enterprise_collab_disabled`
    2. 目录响应经清洗后零远端 Bot 字段，企业频道发消息后数据库 `channel_rounds` 增量恒为 0
  - 怎么验证：
    - `cargo test -p botseat-server enterprise_directory_and_channels`
  - 对应需求：`requirements.md` 需求 4（`FP-079`）
  - 对应设计：`design.md` §2.3.4、§3.3.3、§4.1、`docs/hub-protocol-contract.md` §4.1

- [ ] 3.3 实现跨员工 Outcome 委派全生命周期、自动接单规则、撤权中止与最小交接清单
  - 状态：TODO
  - 这一步到底做什么：落地 `Spec 002` 83 表中的 `80 enterprise_delegations`（含 `acceptance_lock_version`）、`81 enterprise_delegation_rules`、`82 enterprise_collab_events`（复合唯一键 `(direction, enterprise_id, dedupe_key)` 统一入站去重与出站投递）和 `83 enterprise_assets`（`asset_kind = 'handover_manifest'`），打通发起、接单/收窄/拒单、转派、进度、脱敏交付、乐观锁验收/返工、低风险自动接单规则、内部 `/events` 与 `/revocations` 撤权中止回执，以及离职最小交接清单离线续接。
  - 做完你能看到什么：两位同事之间可以完整跑通跨员工委派和返工闭环；一旦同事被撤权或离职，关联委派立刻中止并向 Hub 回传确认，继任者可拉取最小交接清单继续推进。
  - 先依赖什么：3.2
  - 开始前先看：
    - `requirements.md` 需求 4（验收 4.4–4.7）
    - `design.md` §2.3.4、§3.3.3、§4.1、§4.2.1
    - `docs/hub-protocol-contract.md` §4.1、§4.2
  - 主要改哪里：
    - `crates/botseat-db/src/enterprise/delegations.rs`
    - `crates/botseat-db/src/enterprise/collab_events.rs`
    - `crates/botseat-server/src/enterprise/delegation_service.rs`
    - `crates/botseat-server/src/enterprise/handover_manifest_service.rs`
    - `crates/botseat-worker/src/enterprise_sync/collab_outbox.rs`
  - 这一步先不做什么：不做企业机器人本体的两阶段离职交接（放到阶段 4）。
  - 怎么算完成：
    1. 委派全部 10 个状态转移合法，锁版本冲突或终态迟到交付返回 `delegation_late_receipt_rejected`
    2. 重复推送相同 `hubEventId` 严格幂等不重复执行；撤权后及时回传 `/api/v1/collab/revocations/abort-ack`
    3. 自动接单规则严格校验 Hub `auto-accept-policy` 且风险上限恒为 `low`
  - 怎么验证：
    - `cargo test -p botseat-server -p botseat-worker enterprise_delegation_lifecycle`
  - 对应需求：`requirements.md` 需求 4（`FP-079`）
  - 对应设计：`design.md` §2.3.4、§3.3.3、§4.1、§4.2.1

### 阶段检查

- [ ] 3.4 阶段 3 检查点：跨员工协作与出站隐私防线验证
  - 状态：TODO
  - 这一步到底做什么：完整走一遍目录、频道、委派、转派、脱敏、撤权与最小交接清单主链路，确认零隐私泄漏。
  - 做完你能看到什么：跨员工协作后端闭环可以独立对接 Mock Hub 与真实 Hub。
  - 先依赖什么：3.1、3.2、3.3
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.4、§4.2.1、§6.4、§6.5
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不追加新功能。
  - 怎么算完成：
    1. 阶段 3 全部单测与 PG17 集成测试通过
  - 怎么验证：
    - `cargo test --workspace enterprise_collab`
  - 对应需求：`requirements.md` 需求 4（`FP-079`）
  - 对应设计：`design.md` §2.3.4、§3.2.4、§3.3.3、§4.2.1、§6.4–6.5

---

## 阶段 4：机器人单所有者数据隔离与两阶段离职交接协议（`FP-080`）

- [ ] 4.1 实现 `BotOwnershipGuard` 单所有者与纪元守卫、建企业 Bot 向 Hub 登记并接入全量 Bot 入口
  - 状态：TODO
  - 这一步到底做什么：写好企业 Bot 归属守卫，强制校验 `owner_user_id`、`enterprise_id`、`enterprise_lifecycle == 'active'` 和 `x-botseat-ownership-epoch`，挂到 Bot CRUD、私聊频道、会话、消息、例行任务、运行、语音和 VNC 入口上（每次拒绝写脱敏审计事件），并在企业模式创建 Bot 流程中强制调用 Hub `POST /api/v1/internal/handovers/bots/register` 登记归属与初始纪元。
  - 做完你能看到什么：管理员、同事或拿着旧纪元令牌的前任都碰不到他人的企业 Bot，稳定收到 `403`；个人空间 Bot 零影响。
  - 先依赖什么：1.4
  - 开始前先看：
    - `requirements.md` 需求 5（验收 5.1）
    - `design.md` §3.1、§6.3
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/ownership_guard.rs`
    - `crates/botseat-server/src/routes/{bots,channels,routines,runs,voice,vnc}.rs`（挂入守卫）
  - 这一步先不做什么：不写交接导出和导入逻辑（放到 4.2、4.3）。
  - 怎么算完成：
    1. 非所有者、旧纪元、已冻结、交接中、已移交状态均准确返回对应 `403` 错误码并记录 `bot.ownership.denied` 审计事件
    2. 个人 Bot 全部回归测试零失败
  - 怎么验证：
    - `cargo test -p botseat-server bot_ownership_guard`
  - 对应需求：`requirements.md` 需求 5（`FP-080`）
  - 对应设计：`design.md` §3.1、§6.3

- [ ] 4.2 实现 `BotRevocationService`（冻结/解冻/不确定副作用扫描、`retired_agents` 墓碑）与 `BotHandoverExporter`（隐私分离导出与回滚）
  - 状态：TODO
  - 这一步到底做什么：实现源端 `/freeze`、`/unfreeze`、`/export`、`/rollback-export` 与 `/finalize-source-cleanup`（落 `31 retired_agents` 不可逆撤权与清理重试墓碑表）；冻结时在 PG 咨询锁下原子取消运行和子代理、暂停例行任务、关 Webhook 和外部消息绑定、吊销 Bitwarden 与网络审批、结束语音和 VNC、扫描不确定外部副作用且绝不重试；导出时只取白名单业务资产并跑隐私分离扫描（存疑即回滚 `frozen` 返 `409 privacy_separation_uncertain`），计算规范化 SHA-256。
  - 做完你能看到什么：任何企业 Bot 交接前都绝对保证零共控窗口；私聊、`personal_private` 记忆、密钥、个人模型覆写和个人 Bot 绝不可能被导出。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 5（验收 5.2、5.3、5.6）
    - `design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2
    - `docs/hub-protocol-contract.md` §5.1、§5.2
  - 主要改哪里：
    - `crates/botseat-db/src/enterprise/handovers.rs`
    - `crates/botseat-server/src/enterprise/revocation_service.rs`
    - `crates/botseat-server/src/enterprise/handover_exporter.rs`
  - 这一步先不做什么：不写目标端导入和激活（放到 4.3）。
  - 怎么算完成：
    1. 尝试冻结或导出个人 Bot 恒返 `403 personal_bot_enterprise_action_forbidden`
    2. 未冻结或仍有活跃运行的企业 Bot 尝试导出恒返 `409 bot_not_frozen` / `bot_runs_not_drained`
    3. 隐私分离扫描命中私密标记/密钥/本地路径时自动回滚 `frozen` 并返回 `409 privacy_separation_uncertain`
  - 怎么验证：
    - `cargo test -p botseat-server bot_revocation_and_export`
  - 对应需求：`requirements.md` 需求 5（`FP-080`）
  - 对应设计：`design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2、§6.3–6.4

- [ ] 4.3 实现 `BotHandoverImporter`（暂存导入/权威激活/清理/超时对账）、启动消费前权威所有权对账与跨代交接适配
  - 状态：TODO
  - 这一步到底做什么：实现目标端 `/stage-import`、`/activate`、`/cleanup-staged`、`/reconcile-timeout`（调用 Hub `GET /api/v1/internal/handovers/:id/authority` 查询权威状态）及 `/reconcile-ownership` 全套内部接口，并在 `botseat-daemon` 启动或备份恢复后、恢复后台任务/外部触发消费之前，强制先调用 Hub `POST /api/v1/internal/handovers/reconcile-ownership` 完成全量所有权权威对账；暂存导入强验禁止键和 SHA-256、保留原 `bots.id` 但保持不可见态、建全新空白 `bot_dm` 频道和 `seq = 1` 新纪元基线记忆快照、暂停全部导入例行任务并防技能 slug 冲突；激活必须凭 Hub `committed` 权威回执升纪元；同时兼容 `bundle-v1` 与 `Portable Archive v1` 跨代格式转换。
  - 做完你能看到什么：继任者激活后无缝接手同一机器人但完全看不到前任私聊与私密记忆，也无法冒充前任验收历史 Outcome；即便中途断网或重启也能通过超时/所有权对账恢复一致。
  - 先依赖什么：4.2
  - 开始前先看：
    - `requirements.md` 需求 5（验收 5.4–5.6）、需求 2（跨代交接）
    - `design.md` §2.3.5、§3.3.4、§4.2.2、§6.3
    - `docs/hub-protocol-contract.md` §5.1、§5.2
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/handover_importer.rs`
    - `crates/botseat-server/src/routes/internal_handover.rs`
    - `crates/botseat-worker/src/enterprise_sync/ownership_reconciler.rs`
  - 这一步先不做什么：不做 Hub 侧的离职编排审批流。
  - 怎么算完成：
    1. 重复调用 `stage-import` 与 `activate` 严格幂等；缺少合法 `authorityReceipt` 恒拒绝激活
    2. 激活后原所有者旧会话、旧纪元令牌 100% 收 `403`，新所有者对前任历史 Outcome 验收收 `403 outcome_acceptance_forbidden`
    3. 机器人未来以更高纪元回流时能正确复用 `bots.id` 并隔离旧归档 `bot_dm` 频道
  - 怎么验证：
    - `cargo test -p botseat-server internal_handover_full_flow`
  - 对应需求：`requirements.md` 需求 5（`FP-080`）、需求 2（`FP-097`）
  - 对应设计：`design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2、§6.3

### 阶段检查

- [ ] 4.4 阶段 4 检查点：两阶段离职交接与零共控窗口验证
  - 状态：TODO
  - 这一步到底做什么：把正向交接、中途取消回滚、激活超时对账、源端清理和越权拦截全部跑一遍。
  - 做完你能看到什么：企业机器人离职交接达到生产安全基线。
  - 先依赖什么：4.1、4.2、4.3
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §2.3.5、§4.2.2、§6.3
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：
    1. 正向交接、回滚、超时恢复与红队越权测试全部通过
  - 怎么验证：
    - `cargo test --workspace bot_handover`
  - 对应需求：`requirements.md` 需求 5（`FP-080`）
  - 对应设计：`design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2、§6.3

---

## 阶段 5：企业模板、技能/知识资产闭环与企业版插件中心联动（`FP-081`、`FP-082`）

- [ ] 5.1 实现 `TemplateSanitizer` 与企业模板预览/提交/目录/知识文件及重授权实例化
  - 状态：TODO
  - 这一步到底做什么：在 `botseat-core` 实现确定性模板脱敏器（自动移除私聊/私密记忆/模型 URL/执行轨迹/凭据/实例绑定，拦截 8 类密钥、6 类本地/内网路径、4 类 PII、敏感词与任务 DAG 环）；在 `botseat-server` 打通 `/api/enterprise/templates/*` 全部接口，导入独立新 Bot 与强制重授权实例化新 Outcome，并在 `enterprise_assets` 记录 `template_provenance` 与 `knowledge_mount`。
  - 做完你能看到什么：员工能安全导出脱敏模板提交审核、上传下载企业知识文件、把已发布模板一键实例化为归属本人的新 Bot 或新 Outcome，且不会带入任何敏感信息或非法模型绑定。
  - 先依赖什么：2.4、4.4
  - 开始前先看：
    - `requirements.md` 需求 6（验收 6.1–6.4）
    - `design.md` §2.3.6、§3.2.6、§3.3.5、§4.1
    - `docs/hub-protocol-contract.md` §6.1
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/template_sanitizer.rs`
    - `crates/botseat-db/src/enterprise/assets.rs`
    - `crates/botseat-server/src/enterprise/template_service.rs`
    - `crates/botseat-server/src/routes/enterprise_templates.rs`
  - 这一步先不做什么：不写企业技能装卸和插件中心联动（放到 5.2、5.3）。
  - 怎么算完成：
    1. 含密钥、内网 IP、本地路径、PII 或 DAG 环的草稿被 `TemplateSanitizer` 精确拦截
    2. 实例化工作流缺少重授权确认（`approvalConfirmed = true`、项目、环境、角色映射）时拒绝执行
    3. 个人空间全部模板路由返 `403 enterprise_templates_disabled`
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::template_sanitizer`
    - `cargo test -p botseat-server enterprise_template_routes`
  - 对应需求：`requirements.md` 需求 6（`FP-081`）
  - 对应设计：`design.md` §2.3.6、§3.2.6、§3.3.5、§4.1、§6.4

- [ ] 5.2 实现 `EnterpriseSkillService` 企业技能装卸与 `PolicyScheduleGuard` 策略指令实时生效
  - 状态：TODO
  - 这一步到底做什么：打通 `/api/enterprise/skills/{catalog,:assetId/install,sync-policy}`、`/api/enterprise/templates/directives/pull` 与内部 `POST /api/internal/templates/directives`；安装技能前实时调 Hub `install-check` 并强验 `contentSha256`、防路径穿越落隔离目录，同步更新 `saved_skills` 与 `enterprise_assets`（`asset_kind = 'enterprise_skill'`）；应用 Hub 策略指令，遇到不在 `KNOWN_MANDATORY_POLICY_TYPES` 的强制策略一律 fail-closed 暂停。
  - 做完你能看到什么：企业技能可以一键安装/卸载并受 Hub 实时停用控制；Hub 下发模板撤销、技能停用或未知强制合规规则后，员工实例立刻暂停受影响实体直到重授权通过。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md` 需求 6（验收 6.5、6.6）
    - `design.md` §2.3.6、§4.2.3、§6.6
    - `docs/hub-protocol-contract.md` §6.1、§6.2
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/skill_service.rs`
    - `crates/botseat-server/src/enterprise/policy_guard.rs`
    - `crates/botseat-worker/src/enterprise_sync/policy_poller.rs`
  - 这一步先不做什么：不做个人私有技能通用编辑界面（归 `Spec 005`）。
  - 怎么算完成：
    1. 技能安装路径越界或 SHA-256 不一致恒拒绝；卸载同步清理磁盘、DB 并刷新 Bot 投影
    2. 未知 `enforcement = "mandatory"` 策略立即将关联实体切为 `paused_by_policy` 并阻断新导入
  - 怎么验证：
    - `cargo test -p botseat-server enterprise_skill_and_policy_guard`
  - 对应需求：`requirements.md` 需求 6（`FP-081`）
  - 对应设计：`design.md` §2.3.6、§3.3.5、§4.2.3、§6.6、`docs/hub-protocol-contract.md` §6.2

- [ ] 5.3 实现 `EnterprisePluginPolicyService`：默认拒绝、实时安装门禁、私有 `.zip` 校验下载与内网 HTTP-MCP
  - 状态：TODO
  - 这一步到底做什么：在 `crates/botseat-plugins` 落地企业插件中心策略服务并接入 `Spec 010` 插件市场、安装、连接与工具调用全链路：个人模式零开销旁路；企业模式启动异步上报内置目录元数据、30s 内存缓存 + Single-Flight、断连立删缓存 fail-closed、安装实时走 `install-check`、阻断默认禁用的外置 Agent 插件与未准入自定义 MCP/插件源、Pathway 3 下载私有 `.zip` 强验 SHA-256、Pathway 4 合成内网 HTTP-MCP `PluginDefinition`，并接入 `PolicyScheduleGuard` 撤权实时停运。
  - 做完你能看到什么：企业空间应用插件中心严格只显示 Hub 放行的插件（含企业私有包和内网 MCP），管理员在 Hub 一撤权，员工端实时阻断调用并停掉连接，但员工仍可安全卸载和清理自己的本地凭据。
  - 先依赖什么：5.2、`Spec 010`（基础插件清单校验与 MCP 运行时）
  - 开始前先看：
    - `requirements.md` 需求 7（验收 7.1–7.7）
    - `design.md` §2.3.7、§3.2.7、§3.3.6、§6.6
    - `docs/hub-protocol-contract.md` §7
  - 主要改哪里：
    - `crates/botseat-plugins/src/enterprise_policy/mod.rs`
    - `crates/botseat-plugins/src/enterprise_policy/private_package.rs`
    - `crates/botseat-plugins/src/enterprise_policy/enterprise_mcp.rs`
    - `crates/botseat-server/src/routes/plugins.rs`（注入企业插件门禁）
  - 这一步先不做什么：不做海外长尾插件（已于 `Spec 010` 标为 `DEFER`）。
  - 怎么算完成：
    1. 个人模式零网络请求；企业模式 Hub 断连时绝不复用过期放行缓存
    2. 安装动作每次实时调用 `/install-check`，未放行返回 `403`/`409`
    3. 私有 `.zip` 摘要不匹配恒拒装；内网 HTTP-MCP 自动合成标准定义且凭据仅存本实例
    4. 撤权指令立刻清缓存、停活跃连接、阻断调用（`403 enterprise_plugin_revoked`），且始终保持 `canUninstall = true`
  - 怎么验证：
    - `cargo test -p botseat-plugins enterprise_plugin_policy`
    - `cargo test -p botseat-server enterprise_plugin_enforcement`
  - 对应需求：`requirements.md` 需求 7（`FP-082`）
  - 对应设计：`design.md` §2.3.7、§3.2.7、§3.3.6、§6.6、`docs/hub-protocol-contract.md` §7

### 阶段检查

- [ ] 5.4 阶段 5 检查点：模板、技能、知识与企业插件策略闭环验证
  - 状态：TODO
  - 这一步到底做什么：统一跑通模板脱敏提交、重授权实例化、技能装卸、策略撤权以及企业插件私有包与 HTTP-MCP 链路。
  - 做完你能看到什么：企业侧全部资产和工具入口都已经纳入 Hub 统一策略控制。
  - 先依赖什么：5.1、5.2、5.3
  - 开始前先看：
    - `requirements.md` 需求 6、需求 7
    - `design.md` §2.3.6、§2.3.7、§6.4、§6.6
  - 主要改哪里：本阶段全部相关文件
  - 这一步先不做什么：不新增业务范围。
  - 怎么算完成：
    1. 阶段 5 单测与集成测试全部通过
  - 怎么验证：
    - `cargo test --workspace enterprise_template enterprise_skill enterprise_plugin`
  - 对应需求：`requirements.md` 需求 6（`FP-081`）、需求 7（`FP-082`）
  - 对应设计：`design.md` §2.3.6–§2.3.7、§3.2.6–§3.2.7、§3.3.5–§3.3.6

---

## 阶段 6：执行环境兼容接口、老 Hub 混合联调与最终验收（`FP-077` ～ `FP-082`、`FP-097`）

- [ ] 6.1 实现 `/api/internal/execution-environments/*` 兼容控制面与 `/api/v1/me/computers/*` 代理路由
  - 状态：TODO
  - 这一步到底做什么：补齐 Hub 调用员工实例管理云电脑执行环境的 7 个兼容端点（查询、`sync`、`drain-switch`、`freeze-reclaim`、`freeze-employee`、`host-machine-policy`、`callback-verify`）以及员工实例向 Hub 请求的 `/api/v1/me/computers/*` 企业云电脑视图代理，衔接 `Spec 007` 的 `74 computers` 与 `75 host_machines` 表。
  - 做完你能看到什么：老版或新版 Hub 都能直接对 Rust 员工实例下发多云电脑分配、排空切换、保留门禁校验与宿主机网络策略，且员工端可查询本人分配的企业云电脑视图。
  - 先依赖什么：1.4、`Spec 007`（云电脑注册与排空基础能力）
  - 开始前先看：
    - `requirements.md` 需求 2（验收 2.6）
    - `design.md` §3.3.6
    - `docs/hub-protocol-contract.md` §8.1
  - 主要改哪里：
    - `crates/botseat-server/src/routes/internal_execution_env.rs`
    - `crates/botseat-server/src/enterprise/me_computers_client.rs`
  - 这一步先不做什么：不重写 `Spec 007` 内部 `computer` 控制面协议。
  - 怎么算完成：
    1. 7 个内部端点路径、控制令牌鉴权与返回语义与原 Hub 契约 100% 一致，`/api/v1/me/computers/*` 代理鉴权与脱敏视图正常
    2. 个人模式零影响
  - 怎么验证：
    - `cargo test -p botseat-server internal_execution_environments`
  - 对应需求：`requirements.md` 需求 2（`FP-097`）
  - 对应设计：`design.md` §3.3.6、`docs/hub-protocol-contract.md` §8.1

- [ ] 6.2 执行全量黑盒对拍、老版 OutcomeGo Hub 混合联调与 H1 冻结验收
  - 状态：TODO
  - 这一步到底做什么：按 `docs/hub-protocol-contract.md` §8.2 跑完 4 组真实跨仓联调与性能/安全门禁：① 注入老 `OUTCOMEGO_*` 零改接入老 Hub；② 旧版员工实例（员工 A）↔ 老 Hub ↔ Rust `worker`（员工 B）跨员工委派与脱敏交付；③ 旧版实例冻结导出 → Hub → Rust `worker` 跨代离职交接；④ 切断 Hub 网络验证 fail-closed 不回退，并实测验证容器 0 内嵌 PG17（硬约束）及 `< 40 MB` RSS / `< 100 ms` 冷启动 / `5–10 倍` 承载密度提升等工程预期目标。
  - 做完你能看到什么：一份逐项留证的跨仓联调通过报告，证明 Rust `worker` 可以无痛上线并与老版员工实例灰度共存。
  - 先依赖什么：1.4、2.4、3.4、4.4、5.4、6.1
  - 开始前先看：
    - `requirements.md` 非功能需求 1–3、成功定义
    - `design.md` §7.3、§7.4
    - `docs/hub-protocol-contract.md` §8.2
  - 主要改哪里：
    - `tests/enterprise_e2e/`（新增企业全链路与老 Hub 兼容黑盒测试套件）
    - `specs/011-企业空间接入与原Hub兼容/docs/acceptance-result.md`（验收时补录实测证据）
  - 这一步先不做什么：不在本仓库改动独立 Hub 仓库源码。
  - 怎么算完成：
    1. `FP-077` ～ `FP-082`、`FP-097` 全部 7 项对账条目均有通过的自动化测试证据
    2. 4 组老 Hub 混合联调场景与性能红线全部达标
  - 怎么验证：
    - `cargo test --workspace`
    - 按 `docs/hub-protocol-contract.md` §8.2 逐项回放老 Hub 混合联调与容器指标实测
  - 对应需求：`requirements.md` 需求 1–7、非功能需求 1–3（`FP-077` ～ `FP-082`、`FP-097`）
  - 对应设计：`design.md` §7.1–§7.4、`docs/hub-protocol-contract.md` §8.2

### 最终检查

- [ ] 6.3 最终检查点
  - 状态：TODO
  - 这一步到底做什么：确认 `Spec 011` 的全部需求、设计、代码、跨仓协议和验收证据完全对齐，不存在隐蔽回退、越权漏洞或 Hub 私有代码泄漏。
  - 做完你能看到什么：所有 `FP-077` ～ `FP-082` 与 `FP-097` 闭环可交付，H1–H3 演进路径清晰可交接。
  - 先依赖什么：6.2
  - 开始前先看：
    - `requirements.md`
    - `design.md`
    - `tasks.md`
    - `docs/hub-protocol-contract.md`
  - 主要改哪里：当前 Spec 全部文件与状态回写
  - 这一步先不做什么：不再追加新需求。
  - 怎么算完成：
    1. 全部任务均可追溯至 `FP-077` ～ `FP-082`、`FP-097` 与对应设计章节
    2. 仓库扫描确认零 Hub 私有源码混入、个人模式零回归
    3. 已知待确认项（H2 交接格式头、休眠唤醒补拉窗口）记录清晰
  - 怎么验证：
    - 按 `design.md` §7.4 验证映射逐项核对
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
