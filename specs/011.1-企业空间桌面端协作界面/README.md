# Spec 011.1：企业空间桌面端协作界面

状态：IN_PROGRESS

## 概述

[Spec 011](../011-企业空间接入与原Hub兼容/README.md) 已在服务端完成企业协作（`/api/enterprise/collab/*`）、模板与企业技能（`/api/enterprise/templates/*`、`/api/enterprise/skills/*`）和两阶段离职交接。但桌面端 `apps/desktop` **没有任何一处调用这些接口**：企业员工看不到同事目录和企业频道，无法发起/接收/验收跨员工委派，无法浏览企业模板、提交模板审核、安装企业技能，也看不到自己接手的机器人处于交接的哪一步。

本 Spec 把原版（`OutcomeGo`）桌面端的企业协作界面移植到 BotSeat Tauri 桌面端，**只在企业空间显示，个人空间完全不出现**，并按 BotSeat Server 当前的真实接口契约重新对齐（原版界面使用的是更早的 Hub 字段，不能原样照搬）。

## 文档导航

- 需求文档：[requirements.md](requirements.md) — 10 项需求、3 项非功能需求
- 设计文档：[design.md](design.md) — 入口与门禁、接口映射、各面板设计、服务端补缺
- 任务清单：[tasks.md](tasks.md) — 6 个阶段、真实 Hub 验收与独立复核
- 补充文档：[docs/README.md](docs/README.md)
  - [docs/api.md](docs/api.md) — 桌面端 ↔ BotSeat Server 接口映射与真实返回形状
  - [docs/OutcomeGo-对照.md](docs/OutcomeGo-对照.md) — 与原版界面逐项对照与取舍
  - [docs/acceptance-checklist.md](docs/acceptance-checklist.md) — 真实 Hub 验收清单
  - [docs/acceptance-result.md](docs/acceptance-result.md) — 验收结果（含未验证项）

## 与其他 Spec 的关系

- 依赖 [Spec 011](../011-企业空间接入与原Hub兼容/README.md)：复用其 `/api/enterprise/*` 接口与企业空间判定；本 Spec 仅补两个只读/检查类小接口（模板预检、接收方交接状态），不改任何企业策略，不改表结构。
- 与 [Spec 010.1](../010.1-插件连接配置与桌面端可用性/README.md) 的边界：010.1 明确把“企业插件目录 / install-check / 自定义 MCP 策略入口”留给 Spec 011，且插件中心已对 Hub 托管插件展示只读态（`enterpriseLocked`）。**本 Spec 不做任何插件中心界面，也不改 `PluginsView`**，企业插件相关能力（`FP-082`）保持原状。
- 与 [Spec 012](../012-Tauri桌面端液态玻璃与托管Web/README.md)：复用其设置模态框的玻璃样式与导航结构，不新增导航体系。
- 双仓边界：只调用 BotSeat Server 的公开 `/api/enterprise/*` 路由；桌面端从不直连 Hub，也不引用任何 Hub 私有代码、类型或路径（见 [双仓协作规范](../../docs/development/20261215-BotSeat与Hub双仓协作规范.md)）。

## 追踪矩阵

| 需求 | 设计 | 任务 | 对账条目 |
| --- | --- | --- | --- |
| 1 空间门禁与入口 | §2.1、§2.2 | 2.2 | `FP-079` |
| 2 跨员工委派 | §3.1 | 3.1 | `FP-079` |
| 3 同事目录与企业频道 | §3.2 | 3.2 | `FP-079` |
| 4 自动接单规则 | §3.3 | 3.3 | `FP-079` |
| 5 模板中心 | §3.4、§4.1 | 1.2、4.1 | `FP-081` |
| 6 模板提交与知识文件 | §3.5 | 4.2 | `FP-081` |
| 7 企业技能 | §3.6 | 4.3 | `FP-081` |
| 8 交接状态 | §3.7、§4.2 | 1.3、5.1 | `FP-080` |
| 9 隐私与双仓边界 | §2.3、§5 | 2.1、6.4 | `FP-079`～`FP-081` |
| 10 真实验收 | §6 | 6.1、6.2、6.3 | `FP-079`～`FP-081` |
