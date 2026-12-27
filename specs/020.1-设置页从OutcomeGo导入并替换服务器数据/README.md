# Spec 020.1 - 设置页从 OutcomeGo 导入并替换服务器数据

状态：IN_REVIEW

## 背景

Spec 020 已在初始化流程中提供“从 OutcomeGo 迁移”，但该能力只能写入尚未初始化（没有任何用户）的服务器。用户登录后若想把 OutcomeGo 数据导入到当前已连接的个人服务器，只能卸载重装或换一台空服务器。

本 Spec 在“设置 → 服务器 → 当前服务器”中新增“从 OutcomeGo 导入数据”入口，复用 Spec 020 的迁移向导、来源发现（本机 / SSH）、CLI `migrate push` 与服务端 Portable Archive 导入链路；由当前服务器所有者授权后，用 OutcomeGo 数据**整体替换**当前服务器的业务数据。

## 文档

- [需求文档](requirements.md)
- [设计文档](design.md)
- [任务清单](tasks.md)
- 上游 Spec：[Spec 020 - OutcomeGo 实例迁移与初始化引导](../020-OutcomeGo实例迁移与初始化引导/README.md)

## 关键决策

1. 导入语义为“替换”，不做合并：清空当前服务器全部业务表与数据目录后按 Spec 020 原样导入，完成后用 OutcomeGo 原账号重新登录。
2. 授权方式为“已登录的服务器所有者签发一次性上传票据”，不再需要本机初始化码。
3. CLI 推送目标除 HTTPS 与回环 HTTP 外，放开局域网 / 私有网段 HTTP（与 `704713a` 的局域网首次初始化放开保持一致）。
