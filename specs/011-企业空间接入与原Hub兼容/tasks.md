# 任务清单 - 企业空间接入与新代 BotSeat Hub 协作（人话版，2026-12-22 废止旧 Hub 兼容）

状态：DONE（2026-12-22 完成实施、实机验收与 2 轮独立复核 Go；2026-12-29 补齐共享 `botseat-hub-protocol` 与跨实例委派回推）

> **2026-12-22 施工减负说明**：`FP-097` 中涉及旧版 OutcomeGo Hub 的双前缀（`OUTCOMEGO_*` / `x-outcomego-*`）、双发档位（`BOTSEAT_HUB_COMPAT_PROFILE=dual|outcomego`）、`native → pi` 引擎名伪装及旧 TS 实例跨代交接兼容已拍板 **CANCELLED（免实现）**；全链路严格仅落地新代 BotSeat Hub 唯一标准单前缀 `BOTSEAT_*` / `x-botseat-hub-*` 的 Ed25519 验签（含 `keyId` 公钥轮转）、Shadow Session、企业模式零启内嵌 PG17 与零启 `pi-model-bridge`。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

---

## FP 逐项追踪速查表

| FP 编号 | 对应任务 | 对应需求 | 对应设计章节 | 当前状态 |
| --- | --- | --- | --- | --- |
| `FP-077` | 1.1、1.2、1.3、1.4、6.2 | `requirements.md` 需求 1 | `design.md` §2.3.1、§3.2.1、§3.3.1、§6.1 | `IN_REVIEW` |
| `FP-097` | 2026-12-22 决议取消（旧 Hub 过渡兼容免实现） | `requirements.md` 需求 2（已精简） | `design.md` §2.3.2（已精简） | `CANCELLED` |
| `FP-078` | 2.1、2.2、2.3、2.4、6.2 | `requirements.md` 需求 3 | `design.md` §2.3.3、§3.2.3、§3.3.2、§4.2.4、`docs/hub-protocol-contract.md` §3 | `IN_REVIEW` |
| `FP-079` | 3.1、3.2、3.3、3.4、6.2 | `requirements.md` 需求 4 | `design.md` §2.3.4、§3.2.4、§3.3.3、§4.2.1、§6.4–6.5、`docs/hub-protocol-contract.md` §4 | `IN_REVIEW` |
| `FP-080` | 4.1、4.2、4.3、4.4、6.2 | `requirements.md` 需求 5 | `design.md` §2.3.5、§3.2.5、§3.3.4、§4.2.2、§6.3、`docs/hub-protocol-contract.md` §5 | `IN_REVIEW` |
| `FP-081` | 5.1、5.2、5.4、6.2 | `requirements.md` 需求 6 | `design.md` §2.3.6、§3.2.6、§3.3.5、§4.2.3、§6.4、§6.6、`docs/hub-protocol-contract.md` §6 | `IN_REVIEW` |
| `FP-082` | 5.3、5.4、6.2 | `requirements.md` 需求 7 | `design.md` §2.3.7、§3.2.7、§3.3.6、§6.6、`docs/hub-protocol-contract.md` §7 | `IN_REVIEW` |

---

## 阶段 1：分服空间底座、单前缀 Ed25519 验签、Shadow Session 与零启内嵌 PG17（`FP-077`）

- [x] 1.1 实现标准单前缀 `BOTSEAT_*` 空间配置解析器、`SpacePartitionKey` 与空间申报接口
  - 状态：DONE
  - 这一步到底做什么：唯一按 `BOTSEAT_*` 标准环境变量判定个人/企业空间（彻底零旧前缀回退），实现规范化 `SpacePartitionKey`（SHA-256 隔离分区键）与生效强制能力并集计算，接入 `GET /api/auth/config` 和 `GET /api/v0/client-bootstrap`（缺 `hubUrl` 或 `enterpriseId` 默认 `paused_unverified`）。
  - 主要改哪里：
    - `crates/botseat-core/src/space_env.rs`
    - `crates/botseat-core/src/enterprise/space.rs`
    - `crates/botseat-server/src/config.rs`
    - `crates/botseat-server/src/auth/routes.rs`
    - `crates/botseat-server/src/bootstrap.rs`
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::space`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp077`

- [x] 1.2 实现单前缀 `x-botseat-hub-*` Ed25519 反向代理验签中间件（含 `keyId` 轮转）、辅助头一致性校验与高熵 Shadow Session 同步
  - 状态：DONE
  - 这一步到底做什么：升级 `HubPublicKeyCache` 支持 `x-hub-internal-token` 动态拉取 `{ keys: [{ keyId, publicKeyPem }] }` 5 分钟缓存与按 `keyId` 平滑轮转；校验 `x-botseat-enterprise-id`/`x-botseat-member-id` 辅助头冲突返 `400`；校验 `±5 分钟` 时钟窗；Shadow Session 使用 CSPRNG 随机 24 字节哈希并经 Single-Flight 幂等写入 `01 users`/`02 sessions`；个人模式彻底忽略 Hub 代理头。
  - 主要改哪里：
    - `crates/botseat-server/src/auth/hub_proxy.rs`
    - `crates/botseat-server/src/middleware/auth.rs`
  - 怎么验证：
    - `cargo test -p botseat-server hub_proxy`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp077`

- [x] 1.3 落地强制客户端能力门禁（`426`、含 `enterprise_exit_notice_v1` 与 Hub 动态并集）与企业模式零启内嵌 PG17 / 零启 `pi-model-bridge` 校验
  - 状态：DONE
  - 这一步到底做什么：强制校验 `x-botseat-client-capabilities` 生效并集（基线 ∪ `restricted_expired`/`exiting` 时的 `enterprise_exit_notice_v1` ∪ Hub 动态强制能力），缺项返 `426 enterprise_capability_missing`；核验 `botseat-worker-init` 企业模式缺外部 `DATABASE_URL` 于 `initdb` 前 Fail-Closed 退出、有外部 DB 时零启内嵌 PG17，且 `botseat-daemon` 企业模式零启 `pi-model-bridge`。
  - 主要改哪里：
    - `crates/botseat-core/src/space.rs`
    - `crates/botseat-core/src/enterprise/space.rs`
    - `crates/botseat-server/src/state.rs`
    - `crates/botseat-server/src/middleware/auth.rs`
    - `crates/botseat-server/src/enterprise/template_routes.rs`
    - `crates/botseat-daemon/src/bin/worker_init.rs`
    - `crates/botseat-daemon/src/main.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test auth_integration`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp077`

- [x] 1.4 阶段 1 检查点：空间底座与新代 Hub 建连站稳
  - 状态：DONE
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::space`
    - `bash scripts/test-db.sh -p botseat-server --test auth_integration`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp077`

---

## 阶段 2：企业统一模型治理、断连不回退与只读 Token 用量（`FP-078`）

- [x] 2.1 实现 `WorkspaceModelGuard`：写接口 403 拦截与视图模型字段清除
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-core/src/model_governance/guard.rs`
    - `crates/botseat-server/src/settings/features.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-server/src/model_gateway/inference_routes.rs`
  - 怎么验证：
    - `cargo test -p botseat-core model_governance`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec008_enterprise_governance`

- [x] 2.2 实现 `HubModelClient`：16 能力槽统一授权网关、断连 fail-closed 与副作用确认
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-server/src/model_gateway/hub_client.rs`
    - `crates/botseat-server/src/model_gateway/acp_proxy.rs`
    - `crates/botseat-server/src/model_gateway/usage.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec008_enterprise_governance`

- [x] 2.3 实现企业只读 Token 用量脱敏查询与 `model_usage_records` 批量幂等上报
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-db/src/repos/model_usage.rs`
    - `crates/botseat-worker/src/usage_projection.rs`
    - `crates/botseat-server/src/model_gateway/usage.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec008_enterprise_governance`

- [x] 2.4 阶段 2 检查点：企业模型零绕过与断连不回退验收
  - 状态：DONE
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec008_enterprise_governance`

---

## 阶段 3：企业目录、企业频道与跨员工 Outcome 委派闭环（`FP-079`）

- [x] 3.1 实现 `OutboundCollabSanitizer` 出站脱敏器与 `OriginChain` 转派范围校验
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/outbound_sanitizer.rs`
    - `crates/botseat-core/src/enterprise/delegation_origin.rs`
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::outbound_sanitizer`
    - `cargo test -p botseat-core enterprise::delegation_origin`

- [x] 3.2 实现 Hub 协作客户端、企业目录脱敏代理与企业频道绑定同步
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/hub_client.rs`
    - `crates/botseat-db/src/repos/spec011_collab.rs`
    - `crates/botseat-server/src/enterprise/collab_routes.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp079`

- [x] 3.3 实现跨员工 Outcome 委派全生命周期、自动接单规则、撤权中止与最小交接清单
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-db/src/repos/spec011_collab.rs`
    - `crates/botseat-db/src/repos/spec011_assets.rs`
    - `crates/botseat-server/src/enterprise/collab_routes.rs`
    - `crates/botseat-worker/src/enterprise/mod.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp079`

- [x] 3.4 阶段 3 检查点：跨员工协作与出站隐私防线验证
  - 状态：DONE
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp079`

---

## 阶段 4：机器人单所有者数据隔离与两阶段离职交接协议（`FP-080`）

- [x] 4.1 实现 `BotOwnershipGuard` 单所有者与纪元守卫（含脱敏安全审计）、建企业 Bot 向 Hub 登记并接入全量 Bot 入口
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/ownership_guard.rs`
    - `crates/botseat-server/src/enterprise/bot_registration.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-server/src/enterprise/template_routes.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp080`

- [x] 4.2 实现 `freeze`/`unfreeze`/`export`/`rollback-export`/`finalize-source-cleanup`（含 `31 retired_agents` 墓碑与原群成员移出）
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/handover_bundle.rs`
    - `crates/botseat-db/src/repos/spec011_handover.rs`
    - `crates/botseat-server/src/enterprise/handover_routes.rs`
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::handover_bundle`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp080`

- [x] 4.3 实现 `stage-import`/`activate`/`cleanup-staged`/`reconcile-timeout`/`reconcile-ownership` 与启动消费前权威所有权对账
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-db/src/repos/spec011_handover.rs`
    - `crates/botseat-server/src/enterprise/handover_routes.rs`
    - `crates/botseat-worker/src/enterprise/mod.rs`
    - `crates/botseat-daemon/src/main.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp080`

- [x] 4.4 阶段 4 检查点：两阶段离职交接与零共控窗口验证
  - 状态：DONE
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp080`

---

## 阶段 5：企业模板、技能/知识资产闭环与企业版插件中心联动（`FP-081`、`FP-082`）

- [x] 5.1 实现 `TemplateSanitizer` 与企业模板预览/提交/目录/知识文件及重授权实例化
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/template_sanitizer.rs`
    - `crates/botseat-db/src/repos/spec011_assets.rs`
    - `crates/botseat-server/src/enterprise/template_routes.rs`
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::template_sanitizer`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp081_fp082`

- [x] 5.2 实现企业技能装卸（SHA-256 + 路径防穿越）与实时策略指令（含未知强制策略 Fail-Closed）
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/policy.rs`
    - `crates/botseat-db/src/repos/spec011_assets.rs`
    - `crates/botseat-server/src/enterprise/template_routes.rs`
    - `crates/botseat-worker/src/enterprise/mod.rs`
  - 怎么验证：
    - `cargo test -p botseat-core enterprise::policy`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp081_fp082`

- [x] 5.3 实现 `EnterprisePluginPolicyService`：默认拒绝、实时安装门禁、Pathway 3 私有 `.zip` 校验下载与 Pathway 4 内网 HTTP-MCP
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-core/src/enterprise/plugin_policy.rs`
    - `crates/botseat-plugins/src/enterprise_policy/mod.rs`
    - `crates/botseat-plugins/src/enterprise_policy/private_package.rs`
    - `crates/botseat-plugins/src/enterprise_policy/enterprise_mcp.rs`
    - `crates/botseat-db/src/repos/spec011_plugins.rs`
    - `crates/botseat-server/src/enterprise/plugin_routes.rs`
  - 怎么验证：
    - `cargo test -p botseat-plugins --all-targets`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp081_fp082`

- [x] 5.4 阶段 5 检查点：模板、技能、知识与企业插件策略闭环验证
  - 状态：DONE
  - 怎么验证：
    - `cargo test -p botseat-plugins --all-targets`
    - `bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e fp081_fp082`

---

## 阶段 6：执行环境控制面衔接、全链路实机业务验证与最终检查（`FP-077` ～ `FP-082`）

- [x] 6.1 补齐 `/api/internal/execution-environments/*` 与 `/api/enterprise/me/computers/*` 代理路由衔接
  - 状态：DONE
  - 主要改哪里：
    - `crates/botseat-server/src/spec007/mod.rs`
    - `crates/botseat-server/src/enterprise/mod.rs`
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec007_integration`

- [x] 6.2 执行全量黑盒端到端实测（真实临时 PG17 + 本地 HTTP Mock Hub + 双用户离职交接 + 内网 HTTP-MCP）与质量门禁验证
  - 状态：DONE
  - 主要改哪里：
    - `tests/blackbox/spec011_enterprise_e2e.rs`
    - `crates/botseat-daemon/Cargo.toml`
  - 怎么验证：
    - `cargo fmt --all -- --check`
    - `cargo clippy --workspace --all-targets -- -D warnings`
    - `cargo deny check licenses bans advisories`
    - `cargo tree -p botseat-core --edges normal --depth 1`
    - `cargo test -p botseat-core --all-targets`
    - `bash scripts/test-db.sh -p botseat-db -p botseat-server -p botseat-worker -p botseat-daemon --all-targets`

### 最终检查

- [x] 6.3 最终检查点（等待独立 Agent 复核闭环）
  - 状态：DONE（第 2 轮独立复核 `0ff0857b-78ec-4a15-aa3e-c42e7cee63c4` 裁决 `Go`，0 P0 / 0 P1，合入 `main` 全量门禁与实机 PG17 回归通过）
  - 这一步到底做什么：由独立复核 Agent 对照 `requirements.md`、`design.md`、`tasks.md` 与 `feature-parity-matrix.md` 逐项复核 `FP-077` ～ `FP-082`（`FP-097` 标为 `CANCELLED`），确认零旧前缀残留、零 Hub 私有代码混入、零 `0001_init.sql` 变更、全量测试与实机业务链路通过后再签收关闭。
  - 主要改哪里：当前 Spec 全部文件与状态回写
  - 怎么验证：
    - 独立 Agent 复核验收与全量命令复验
