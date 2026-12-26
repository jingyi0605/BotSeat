# 任务清单 - 企业空间非 MCP 插件运行时（人话版）

状态：DONE

## 这份文档是干什么的

这份任务清单按执行顺序拆解“企业空间非 MCP 插件运行时（Spec 011.2）”的每一步改动、依赖、验收标准与验证方式，做到每个任务状态实时回写、每项需求可追踪到真实代码和测试证据。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- 每做完一个任务，必须立刻更新这里

---

## 阶段 1：私有插件包完整性基座

- [x] 1.1 完善 Pathway 3 私有 `.zip` 解压标记与统一完整性判定
  - 状态：DONE
  - 这一步到底做什么：升级 `private_package.rs`，支持单层包装目录定位、`#!` 脚本执行权限、写入 `.package.json` 标记、透传 `archive_bytes`，并提供统一的 `verify_extracted_package_integrity` 与 `is_verified_enterprise_custom_installation` 函数。
  - 做完你能看到什么：Hub 下载的私有 `.zip` 解压后可直接被 `PluginPackageCache` / `resolve_stdio_connector_launch_with_manifest` 识别，且 Server 与 Worker 能用同一口径识别经 SHA-256 核验的企业私有包。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §2.3.2、§3.2.1
  - 主要改哪里：
    - `crates/botseat-plugins/src/enterprise_policy/private_package.rs`
    - `crates/botseat-plugins/src/enterprise_policy/mod.rs`
    - `crates/botseat-plugins/src/lib.rs`
  - 这一步先不做什么：不改 HTTP 路由，不改 Worker。
  - 怎么算完成：
    1. `.package.json` 写入 `install_path` 且不影响既有 `extracted_files` 计数单测
    2. 包装目录（`subdir/plugin.json`）与篡改摘要的单元测试全部通过
  - 怎么验证：
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh cargo test -p botseat-plugins enterprise_policy`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、2.2
  - 对应设计：`design.md` §2.3.2、§3.2.1

---

## 阶段 2：服务端企业非 MCP 运行时与 Worker 协同

- [x] 2.1 升级企业插件安装与个人凭据连接路由
  - 状态：DONE
  - 这一步到底做什么：在 `plugin_routes.rs` 中，安装 `enterprise_custom` 时持久化 `package_archive` 并保留 `sourceOrigin = "enterprise_custom"`；扩展 `ConnectPluginRequest` 同时支持 `values`、`secrets` 与既有 `accessToken`，并实现双格式兼容的加密凭据读取与脱敏工具函数。
  - 做完你能看到什么：企业员工可以通过 `/api/plugins/{key}/connections` 为内置连接器和私有包保存个人加密凭据与配置值，同时 Pathway 4 旧格式调用 100% 兼容。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 4
    - `design.md` §3.2.2、§3.3.1、§5.3
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/plugin_routes.rs`
  - 这一步先不做什么：不改 `/invoke` 执行分支之外的其他企业协作或模板路由。
  - 怎么算完成：
    1. 安装私有包同时写入 `plugin_installations.package_archive`
    2. 连接接口兼容 `accessToken`、`values`、`secrets` 且单元测试验证双格式解密无明文泄漏
  - 怎么验证：
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh cargo test -p botseat-server enterprise::plugin_routes`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.1、需求 4 / 验收 4.1–4.2
  - 对应设计：`design.md` §3.2.2、§3.3.1、§5.3

- [x] 2.2 实现 `POST /api/plugins/{plugin_key}/invoke` 非 MCP 运行时分发与审计
  - 状态：DONE
  - 这一步到底做什么：替换 `plugin_routes.rs` 中写死的 `501 plugin_runtime_unavailable`，在保留 Hub 权限校验、存储路由与 Pathway 4 HTTP-MCP 的前提下，接入（a）Pathway 3 SHA-256 核验与缺盘自愈、（b）常驻 `SupervisedConnectorTransport`、（c）`HttpMcpClient`、（d）一次性 `StdioMcpClient`、（e）内置原生 `dispatch_builtin_connector_tool`，并对无宿主插件保留 `501` 与 `failed` 审计。
  - 做完你能看到什么：企业空间可真实调用 Hub 放行的内置连接器与私有 `.zip`/stdio 插件包，调用记录准确落盘为 `completed` 或 `failed`，撤权/禁用/断连即时拦截。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2、需求 3、需求 4
    - `design.md` §2.1、§2.3.1、§2.3.2、§3.3.2、§4.2、§5
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/plugin_routes.rs`
  - 这一步先不做什么：不改动 `crates/botseat-server/src/plugins/` 下属于其他并行任务的 OAuth 代码。
  - 怎么算完成：
    1. 内置连接器与私有 stdio/常驻/HTTP MCP 插件均可返回真实执行结果并记录 `completed`
    2. 失败、摘要篡改、非准入 stdio 与无宿主插件均返回约定错误码并记录 `failed`
  - 怎么验证：
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh cargo check -p botseat-server`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4
  - 对应设计：`design.md` §2.1、§2.3.1、§2.3.2、§3.3.2、§4.2、§5

- [x] 2.3 撤权指令联动停止常驻连接器子进程
  - 状态：DONE
  - 这一步到底做什么：在 `template_routes.rs` 处理 `APP_PLUGIN_POLICY_CHANGED` / `TOOL_SUSPENDED` / `MEMBER_REVOKED` 等插件撤权指令时，同步调用 `state.connector_supervisor.stop(...)` / `stop_all()` 停止受影响的常驻子进程。
  - 做完你能看到什么：管理员在 Hub 撤权常驻 stdio 私有包后，不仅 DB 连接立即变为 `revoked`，后台常驻子进程也会立刻停止。
  - 先依赖什么：2.2
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.4
    - `design.md` §2.3.3
  - 主要改哪里：
    - `crates/botseat-server/src/enterprise/template_routes.rs`
  - 这一步先不做什么：不修改非插件类模板策略处理逻辑。
  - 怎么算完成：
    1. 撤权指令执行后，对应常驻连接器不再处于运行态
  - 怎么验证：
    - PG17 集成测试中验证撤权指令触发后常驻进程已停止且后续调用返回 `403 enterprise_plugin_revoked`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.4
  - 对应设计：`design.md` §2.3.3

- [x] 2.4 Worker `DbPluginToolBridge` 支持已核验的企业私有插件包
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-worker/src/plugins/runtime_bridge.rs` 中，对通过 `is_verified_enterprise_custom_installation` 核验的企业私有插件包放行其 `SupervisedConnectorTransport` 与 `StdioMcpClient` 执行，同时对普通未准入本地 stdio 插件严格保持 `403 enterprise_stdio_forbidden`。
  - 做完你能看到什么：企业空间 Bot 后台轮次同样可以安全执行 Hub 准入的私有 stdio 插件包，且 Spec 010.6 既有测试零回归。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2 / 验收 2.6
    - `design.md` §2.2、§8.1
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
  - 这一步先不做什么：不修改 `crates/botseat-worker/src/spec005/**`。
  - 怎么算完成：
    1. `spec010_6_plugins_worker_pg` 既有测试全部通过
    2. 已核验的 `enterprise_custom` 私有包可在企业模式 `DbPluginToolBridge` 中成功执行
  - 怎么验证：
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh bash scripts/test-db.sh -p botseat-worker --test spec010_6_plugins_worker_pg`
  - 对应需求：`requirements.md` 需求 2 / 验收 2.6
  - 对应设计：`design.md` §2.2、§8.1

---

## 阶段 3：自动化测试与实机 Daemon 业务验收

- [x] 3.1 编写 PG17 集成测试并回归既有 Spec 011 / 010.6 测试
  - 状态：DONE
  - 这一步到底做什么：新增 `crates/botseat-server/tests/spec011_2_enterprise_non_mcp_runtime_pg.rs`，覆盖企业内置原生连接器、Pathway 3 一次性/常驻 stdio 私有包、SHA-256 篡改 Fail-Closed、Hub 禁用/撤权/断连拦截、无宿主 501、非准入 stdio 403 及个人模式零 Hub 调用；并运行既有 `spec011_enterprise_e2e` 与 `spec010_6_*` 回归测试。
  - 做完你能看到什么：所有新增与既有 PG17 集成测试全部绿灯通过。
  - 先依赖什么：2.2、2.3、2.4
  - 开始前先看：
    - `requirements.md` 需求 1–4
    - `design.md` §7.1、§7.2
  - 主要改哪里：
    - `crates/botseat-server/tests/spec011_2_enterprise_non_mcp_runtime_pg.rs`
  - 这一步先不做什么：不修改其他并行任务负责的测试文件。
  - 怎么算完成：
    1. 新增 PG17 集成测试全部通过
    2. `spec011_enterprise_e2e`、`spec010_6_extensible_plugins_pg`、`spec010_6_plugins_worker_pg` 全部通过
  - 怎么验证：
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh bash scripts/test-db.sh -p botseat-server --test spec011_2_enterprise_non_mcp_runtime_pg`
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh bash scripts/test-db.sh -p botseat-daemon --test spec011_enterprise_e2e`
  - 对应需求：`requirements.md` 需求 1–4
  - 对应设计：`design.md` §7.1、§7.2

- [x] 3.2 真实 `botseat-daemon` + 临时 PG17 + 本地 Mock Hub HTTP 端到端业务验收
  - 状态：DONE
  - 这一步到底做什么：编译并启动真实 `botseat-daemon` 进程，连接临时 PG17 容器和本地测试 Mock Hub，通过真实 HTTP 请求完成内置连接器调用、Pathway 3 私有 stdio 包安装与调用、篡改摘要拦截、撤权后阻断与撤权后卸载全流程，核对 PG17 `plugin_invocations` 审计表，并落盘中文验收记录文档。
  - 做完你能看到什么：`specs/011.2-企业空间非MCP插件运行时/docs/20261226-企业空间非MCP插件运行时业务验收记录.md` 中包含完整的实机启动参数、HTTP 状态码与响应、数据库审计查询结果与清理确认。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §7.3
  - 主要改哪里：
    - `specs/011.2-企业空间非MCP插件运行时/docs/20261226-企业空间非MCP插件运行时业务验收记录.md`
    - `specs/011.2-企业空间非MCP插件运行时/docs/README.md`
  - 这一步先不做什么：不启动常驻后台服务遗留，验收完成后立即关闭临时 daemon 与临时 PG17 容器。
  - 怎么算完成：
    1. 实机 `botseat-daemon` 端到端场景 100% 通过
    2. 验收记录文档内容详实、可复现，且临时进程与容器全部清理
  - 怎么验证：
    - 运行真实 daemon HTTP 验收测试/脚本并人工核对输出与 DB 审计记录
  - 对应需求：`requirements.md` 需求 5 / 验收 5.1、5.2
  - 对应设计：`design.md` §7.3

---

## 阶段 4：对账矩阵回写、独立复核与门禁收口

- [x] 4.1 更新总体规划对账矩阵 `FP-082` 备注并跑全量门禁
  - 状态：DONE
  - 这一步到底做什么：在 `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md` 的 `FP-082` 行补充引用 `Spec 011.2`；对所有自改文件执行 `rustfmt --edition 2024 --check`，并经 `heavy.sh` 执行 `cargo clippy --workspace --all-targets -- -D warnings`。
  - 做完你能看到什么：总体规划对账矩阵与 Spec 011.2 准确对齐，自改文件格式与 Clippy 零告警。
  - 先依赖什么：3.2
  - 开始前先看：
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 主要改哪里：
    - `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`
  - 这一步先不做什么：不运行全仓库 `cargo fmt`，不改动他人负责的文件。
  - 怎么算完成：
    1. `FP-082` 行已小范围局部更新并引用 `011.2`
    2. 自改文件格式检查与工作区 Clippy（如遇他人文件问题仅如实报告）完成验证
  - 怎么验证：
    - `rustfmt --edition 2024 --check <changed-rs-files>`
    - `HEAVY_OWNER=S4 /tmp/botseat-agent-tools/heavy.sh cargo clippy --workspace --all-targets -- -D warnings`
  - 对应需求：`requirements.md` 需求 5
  - 对应设计：`design.md` §7.4

- [x] 4.2 独立 Agent 复核闭环与最终状态回写
  - 状态：DONE
  - 这一步到底做什么：委派独立只读复核 Agent 审查 Spec 011.2 全部需求、设计、代码改动、测试与实机验收证据；针对发现的问题完成整改并复验，最后回写本 Spec 文档状态为 `DONE`。
  - 做完你能看到什么：独立复核闭环完成，所有任务勾选 `[x]` 且状态为 `DONE`。
  - 先依赖什么：4.1
  - 开始前先看：
    - `specs/011.2-企业空间非MCP插件运行时/` 全部文件
  - 主要改哪里：
    - `specs/011.2-企业空间非MCP插件运行时/tasks.md`
    - `specs/011.2-企业空间非MCP插件运行时/README.md`
    - `specs/011.2-企业空间非MCP插件运行时/requirements.md`
    - `specs/011.2-企业空间非MCP插件运行时/design.md`
  - 这一步先不做什么：不提交 git commit、不 push。
  - 怎么算完成：
    1. 独立复核 Agent 输出无阻塞缺陷的复核结论
    2. 全部任务状态回写为 `DONE` 并勾选 `[x]`
  - 怎么验证：
    - 独立复核报告与最终文档走查
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
