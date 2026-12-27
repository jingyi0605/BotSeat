# Spec 005.3：任务执行器档案与全局工具停用

状态：DONE  
父级 Spec：`specs/005-Bot身份记忆群聊与日程`（对应 `FP-035` 子代理分派）

## 简介

本子规格为 BotSeat 补齐全局**任务设置（Task Settings）**能力，提供：

1. **任务执行器档案（Executor Profiles）**：在个人空间中允许用户配置最多 20 套命名执行器档案（`name`、`description`、`providerId`、`modelId`、`reasoning`，可选上下文窗口与压缩阈值）及默认执行器档案（`defaultExecutorProfile`），供 `executor` / `knowledgeWork` 子代理按档案或默认档案路由推理模型；
2. **图形化子代理开关（`graphicalAvailable`）**：控制 `computerUse` 图形/浏览器子代理与沙箱桌面/浏览器能力是否启用；
3. **全局工具停用列表（`disabledToolIdentifiers`）**：允许全局停用指定工具标识符（最多 100 项，匹配 `^[A-Z][A-Z0-9_]{0,63}$`），严格在 Compaction Epoch 目录装配期生效，绝不在轮中或同 Epoch 改写顶层 `tools`，保护 Prompt Cache 前缀稳定性；
4. **企业空间模型治理隔离**：在企业空间中禁止读写任何执行器档案与模型字段（写返回 `403 enterprise_model_managed_by_hub`，读脱敏为空），桌面端彻底隐藏执行器模型选择界面，同时保留非模型项（`graphicalAvailable`、`disabledToolIdentifiers`）的合法读写。

> **2026-12-27 后续调整**：桌面端「任务与执行器」设置页已由子规格 [`005.4-工具与权限设置合并及工具中英文名称`](../005.4-工具与权限设置合并及工具中英文名称/README.md) 合并：图形化开关与全局停用工具并入「工具与权限」页，执行器档案迁入「模型」页（数据契约与运行时不变）。

## 目录结构

- `requirements.md`：需求规格、验收标准与非功能约束
- `design.md`：核心契约、数据库存储、HTTP API、Worker 运行时与前缀缓存稳定架构设计
- `tasks.md`：分阶段可执行任务清单与追踪矩阵
- `docs/README.md`：补充说明与验收文档索引
- `docs/20261226-验收记录.md`：真实 PG17 + HTTP API + 运行时端到端验收记录（实现完成后产出）

## 相关规范与约束

- `docs/development/20261215-BotSeat与Hub双仓协作规范.md`
- `docs/开发规范/20261224-机器人提示词与工具注入架构及新增工具开发规范.md`
- `specs/005-Bot身份记忆群聊与日程/design.md`（§10 子代理分派 `FP-035`）
