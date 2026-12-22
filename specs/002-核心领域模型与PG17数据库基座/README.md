# Spec 002：核心领域模型、PG17 精简库与数据迁移

状态：Ready for Review

## 概述

本 Spec 是整个 Rust 重写工程的**数据与类型单一事实源（Single Source of Truth）**，定义：
1. `crates/botseat-core`：零 IO、零异步运行时的纯领域模型、枚举、统一错误码与核心状态机；
2. `crates/botseat-db`：面向 PostgreSQL 17 的 **83 张独立物理表**（精确清单见 [docs/schema-and-migration.md](docs/schema-and-migration.md)）、`sqlx` 内置迁移、PG 原生 `SKIP LOCKED` 作业队列、严格提交有序的 `events` 游标日志与 `LISTEN/NOTIFY` 唤醒通道；
3. `Portable Archive v1`：支持从现有 119 个 Prisma 模型无损导出并导入至全新 83 张 PG17 表的标准化归档协议（含逐文件 JSONL + SHA-256 资产校验、随迁卷清单与密钥重加密机制）。

后续 `Spec 003` ～ `Spec 014` 的全部表名、列名、枚举值与公共类型均须严格引用本 Spec 的 [docs/schema-and-migration.md](docs/schema-and-migration.md)，严禁各自造表或分散定义未登记列。

## 文档导航

- 需求文档：[requirements.md](requirements.md)（覆盖 `Spec 001` 对账总表 `FP-001` ～ `FP-006`）
- 设计文档：[design.md](design.md)（Workspace 边界、`botseat-core` 状态机、`botseat-db` 仓储、提交有序事件流与作业队列设计）
- 任务清单：[tasks.md](tasks.md)（人话版分阶段任务清单）
- 补充文档：[docs/schema-and-migration.md](docs/schema-and-migration.md)（**83 张 PG17 独立物理表单一字典 + 旧版 119 模型→83 表全量迁移映射 + 随迁卷与密钥重加密**）
