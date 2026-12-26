# 任务清单 - 未接入工具契约路由补齐（人话版）

状态：Done

## 状态说明

- `TODO` / `IN_PROGRESS` / `BLOCKED` / `IN_REVIEW` / `DONE` / `CANCELLED`
- 只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：核心契约、表单校验与子代理边界（`botseat-core`）

- [x] 1.1 注册 7 个工具至 `IMPLEMENTED_BUILTIN_TOOLS` 并扩展 `FrozenToolPlan` 与传输上限常量
  - 状态：DONE
  - 这一步到底做什么：把 7 个未接入工具加入权威清单，给 `FrozenToolPlan` 增加向后兼容的 `has_file_upload`/`has_file_download` 标记，并导出 64 MiB 常量 `CONNECTOR_TRANSFER_MAX_BYTES`。
  - 做完你能看到什么：`botseat-core` 编译并能从 `ToolContractRegistry::global()` 读取全部 7 个工具，旧快照 JSON 反序列化不报错。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 2、需求 4；`design.md` §3.2.1
  - 主要改哪里：`crates/botseat-core/src/tool_contracts.rs`
  - 这一步先不做什么：不改 `assets/tool_contracts.json`，不写服务端路由。
  - 怎么算完成：7 工具均在 `IMPLEMENTED_BUILTIN_TOOLS` 中，单测全过。
  - 怎么验证：`HEAVY_OWNER=S2 /tmp/botseat-agent-tools/heavy.sh cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 2、需求 4
  - 对应设计：`design.md` §3.1、§3.2.1

- [x] 1.2 升级 `validate_user_form_remap` 适配契约结构并核验子代理隔离清单
  - 状态：DONE
  - 这一步到底做什么：让 `validate_user_form_remap` 同时支持契约中的 `{ targets: [{ fieldId, target: { kind, value } }] }` 和旧 `{ remaps: [...] }`，并严格拒绝任何明文值字段；补充 `subagent/dispatch.rs` 对 7 个工具的隔离单测。
  - 做完你能看到什么：`RemapUserFormTargets` 合法契约入参通过校验，携带 `value`/`secret` 或重复字段被拦截，7 工具子代理限制有明确单测保障。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 3、需求 4；`design.md` §3.2.2
  - 主要改哪里：`crates/botseat-core/src/chat/user_forms.rs`、`crates/botseat-core/src/subagent/dispatch.rs`
  - 这一步先不做什么：不改表单数据库表结构。
  - 怎么算完成：新旧格式单测与子代理隔离单测全部通过。
  - 怎么验证：`HEAVY_OWNER=S2 /tmp/botseat-agent-tools/heavy.sh cargo test -p botseat-core`
  - 对应需求：`requirements.md` 需求 3、需求 4
  - 对应设计：`design.md` §3.2.2、§6.3

---

## 阶段 2：服务端 7 工具路由与流式文件传输端点（`botseat-server`）

- [x] 2.1 实现 4 个 MCP 管理工具路由及 `GetMcpServerStatus` 说明回显
  - 状态：DONE
  - 这一步到底做什么：在 `internal_tools.rs` 补齐 `UninstallMcpServer`、`RenameMcpAccount`、`RemoveMcpAccount`、`SetMcpInstructions` 分支，并在 `GetMcpServerStatus` 返回每个连接的自定义 `instructions`。
  - 做完你能看到什么：通过 `/api/internal/tools/call` 可完整管理自定义 MCP 卸载、多账号重命名/移除（含末账号重置）及自定义说明读写。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 1；`design.md` §3.3.1、§4.2
  - 主要改哪里：`crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不改 `plugins/connections.rs`（避免与 S5 冲突）。
  - 怎么算完成：4 个工具及边界错误（市场插件拒绝、重名冲突、企业空间拒绝、末账号重置）全部可运行。
  - 怎么验证：PG17 集成测试 `spec004_3_missing_tool_routes`
  - 对应需求：`requirements.md` 需求 1
  - 对应设计：`design.md` §3.3.1、§4.2

- [x] 2.2 实现 `UploadFile` / `DownloadFile` 核心服务与 `/api/internal/connector-transfer` 流式端点
  - 状态：DONE
  - 这一步到底做什么：新建 `connector_transfer.rs`，复用 Spec 017 `StorageProvider` 与 `StorageBotGrant` 实现双向传输、Google Docs 自动导出、64 MiB 限制与结果格式化，同时接入 `/api/internal/tools/call` 和流式 `POST /api/internal/connector-transfer`。
  - 做完你能看到什么：机器人可通过 JSON 内部工具入口或流式二进制入口向 WebDAV / Google Drive / OneDrive 等授权存储上传和下载文件。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 2；`design.md` §2.3.2、§3.3.2
  - 主要改哪里：`crates/botseat-server/src/spec005/connector_transfer.rs`（新建）、`crates/botseat-server/src/spec005/internal_tools.rs`、`crates/botseat-server/src/spec005/mod.rs`
  - 这一步先不做什么：不修改 `botseat-plugins` 中已有存储 provider 协议。
  - 怎么算完成：上传/下载正常路径与鉴权/歧义/超限/未找到错误均正确返回。
  - 怎么验证：PG17 集成测试（真实本地 WebDAV + Mock Google Drive 导出）
  - 对应需求：`requirements.md` 需求 2
  - 对应设计：`design.md` §2.3.2、§3.3.2

- [x] 2.3 实现 `RemapUserFormTargets` 服务端路由
  - 状态：DONE
  - 这一步到底做什么：在 `internal_tools.rs` 新增 `RemapUserFormTargets` 分支，处理 `no_hold`、`unknown_fields` 和单次 hold 消费（记录新定位器、将省略的暂存字段标为 `dropped`、发出 `channel.message.updated` 事件，严格零明文）。
  - 做完你能看到什么：`RequestUserForm` 产生暂存回执后可安全调用 `RemapUserFormTargets` 重映射且二次调用返回 `no_hold`。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 3；`design.md` §2.3.3、§3.3.1
  - 主要改哪里：`crates/botseat-server/src/spec005/internal_tools.rs`
  - 这一步先不做什么：不落盘任何用户明文值。
  - 怎么算完成：所有 `no_hold`、`unknown_fields`、`remapped`、重复消费与明文拒绝路径验证通过。
  - 怎么验证：PG17 集成测试 `spec004_3_missing_tool_routes`
  - 对应需求：`requirements.md` 需求 3
  - 对应设计：`design.md` §2.3.3、§3.3.1、§6.3

---

## 阶段 3：Worker Tier 3 目录暴露、说明注入与沙箱文件桥接（`botseat-worker`）

- [x] 3.1 Worker 暴露 7 个 Tier 3 工具、支持 `namespaceUseInstructions` 与沙箱流式传输
  - 状态：DONE
  - 这一步到底做什么：在 `internal_tool_bridge.rs` 挂载 7 个工具（其中 `UploadFile`/`DownloadFile` 按 `FrozenToolPlan` 条件暴露、`RemapUserFormTargets` 按 `has_channel` 暴露），在 `<dynamic_tool_catalog>` 渲染 `namespaceUseInstructions`，最小改动 `runtime_bridge.rs` 透出连接说明与传输能力，并在 `daemon_executor.rs` 冻结文件传输能力及桥接沙箱 `/workspace` 流式传输。
  - 做完你能看到什么：模型在满足条件时能发现并调用 7 个工具；无文件连接时不暴露 `UploadFile`/`DownloadFile`；`SetMcpInstructions` 修改后同 Epoch 前缀零漂移、下一 Epoch 生效。
  - 先依赖什么：1.1、2.1、2.2、2.3
  - 开始前先看：`requirements.md` 需求 1、需求 2、需求 4；`design.md` §2.3.1、§2.3.2
  - 主要改哪里：`crates/botseat-worker/src/spec005/internal_tool_bridge.rs`、`crates/botseat-worker/src/plugins/runtime_bridge.rs`（最小局部改动）、`crates/botseat-worker/src/spec005/daemon_executor.rs`（最小局部改动）
  - 这一步先不做什么：不将任何新工具提升到 Tier 1 顶层 `tools`。
  - 怎么算完成：Worker 单测与前缀稳定性测试全过，且保留 Spec 005.3 全局停用过滤逻辑。
  - 怎么验证：`HEAVY_OWNER=S2 /tmp/botseat-agent-tools/heavy.sh bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity --test spec004_3_tool_exposure_and_prefix`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 4
  - 对应设计：`design.md` §2.3.1、§2.3.2、§6.2

---

## 阶段 4：自动化测试、真实守护进程业务验收与独立 Agent 复核闭环

- [x] 4.1 补齐 Parity / 功能 / 前缀稳定性 PG17 集成测试并通过工程门禁
  - 状态：DONE
  - 这一步到底做什么：新增 `spec004_3_missing_tool_routes.rs` 与 `spec004_3_tool_exposure_and_prefix.rs`，运行既有 `spec004_2_*` 回归，并执行 `rustfmt --check` 与 `cargo clippy`。
  - 做完你能看到什么：所有 Parity、功能、边界与前缀缓存测试全绿。
  - 先依赖什么：3.1
  - 开始前先看：`design.md` §7
  - 主要改哪里：`crates/botseat-server/tests/spec004_3_missing_tool_routes.rs`、`crates/botseat-worker/tests/spec004_3_tool_exposure_and_prefix.rs`
  - 这一步先不做什么：不指向 `.env` 开发库。
  - 怎么算完成：全部测试与门禁命令通过。
  - 怎么验证：`bash scripts/test-db.sh` + `cargo clippy`
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7

- [x] 4.2 真实守护进程 + 临时 PG17 + 本地 MCP / WebDAV 端到端业务验收并归档
  - 状态：DONE
  - 这一步到底做什么：启动真实 `botseat-daemon` 连接一次性临时 PG17、本地测试 HTTP MCP Server 与本地 WebDAV 服务，通过 Worker 使用的内部 HTTP 路径逐一演练全部 7 个工具并把完整证据写入中文验收文档，结束后彻底清理所有临时进程与容器。
  - 做完你能看到什么：7 个工具均在真实守护进程实机链路验证通过，验收记录存档于 `docs/20261226-未接入工具契约路由补齐实机验收记录.md`。
  - 先依赖什么：4.1
  - 开始前先看：`requirements.md` 全部需求、`design.md` §7.3
  - 主要改哪里：`specs/004.3-未接入工具契约路由补齐/docs/20261226-未接入工具契约路由补齐实机验收记录.md`
  - 这一步先不做什么：不遗留后台进程或修改远端调试机。
  - 怎么算完成：7 个工具均产生真实 HTTP 状态码与数据落库/文件传输证据，临时进程已关闭。
  - 怎么验证：验收脚本输出与归档文档逐项核对。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.3

- [x] 4.3 独立 Agent 复核闭环与最终状态回写
  - 状态：DONE
  - 这一步到底做什么：委派独立审查 Subagent 对 Spec 004.3 的需求、设计、代码改动、测试与验收记录进行复核，并完成 S7b 复核补充整改（`executor`/`knowledgeWork` 子代理文件传输 Tier 3 暴露、`effective_conn_owner` 统一、Google Drive `UploadFile` 回填 `webUrl`），回写 `tasks.md` 最终状态。
  - 做完你能看到什么：独立复核通过、无阻断缺陷、所有已完成任务均标为 `DONE` 并勾选 `[x]`。
  - 先依赖什么：4.2
  - 开始前先看：Spec 004.3 全部文件与改动 diff
  - 主要改哪里：`specs/004.3-未接入工具契约路由补齐/tasks.md` 及复核发现的整改项
  - 这一步先不做什么：不自行跳过独立复核。
  - 怎么算完成：独立复核结论明确通过，所有门禁重新验证无回归。
  - 怎么验证：Subagent 复核报告 + 最终门禁测试。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
