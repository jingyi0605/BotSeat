# Spec 004.3：未接入工具契约路由补齐

- **编号**：004.3（父规格：`specs/004.2-机器人工具契约对齐与前缀缓存优化`）
- **状态**：Done
- **目标**：补齐 `crates/botseat-core/assets/tool_contracts.json` 中已定义但尚未向机器人暴露且无执行路由的 7 个内置工具（`UninstallMcpServer`、`RenameMcpAccount`、`RemoveMcpAccount`、`SetMcpInstructions`、`UploadFile`、`DownloadFile`、`RemapUserFormTargets`），保持 Tier 3 静态分层、Epoch 前缀冻结与子代理隔离红线，并通过 PG17 Parity/前缀稳定性回归与真实守护进程端到端业务验收。

## 目录结构

- `requirements.md`：需求规格、验收标准与非功能约束
- `design.md`：架构设计、数据结构、接口契约、前缀缓存与隔离边界
- `tasks.md`：分阶段可执行任务清单（与需求/设计逐项追踪）
- `docs/README.md`：补充验收与联调文档索引
- `docs/20261226-未接入工具契约路由补齐实机验收记录.md`：真实环境业务验收记录（完成后归档）

## 关联规范

- `AGENTS.md`
- `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
- `specs/004.2-机器人工具契约对齐与前缀缓存优化/`
- `specs/005.3-任务执行器档案与全局工具停用/`
- `specs/017-网盘插件文件访问与对话选择器/`
