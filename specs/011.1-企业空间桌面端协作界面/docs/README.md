# 补充文档索引 - Spec 011.1

| 文档 | 作用 |
| --- | --- |
| [api.md](api.md) | 桌面端 ↔ BotSeat Server 的接口映射与**真实**返回形状（来自 PG17 黑盒，不是推断） |
| [OutcomeGo-对照.md](OutcomeGo-对照.md) | 原版 `OutcomeGo` 企业界面逐项对照：保留、重做、不做及原因 |
| [acceptance-checklist.md](acceptance-checklist.md) | 真实 Hub 双账号验收清单（执行步骤与判定标准） |
| [acceptance-result.md](acceptance-result.md) | 验收与自动化结果，含**未验证项**与独立复核记录 |

## 与 Spec 010.1 的边界（任务 1.1 结论）

Spec 010.1 的企业插件范围已核对：

- 010.1 `requirements.md` 明确把“企业插件目录、`install-check`、自定义 MCP 策略入口”留给 Spec 011；
- `PluginsView` 已对 Hub 托管插件展示只读态（`enterpriseLocked`），并按企业策略隐藏自定义 MCP；
- 因此本 Spec **不新增、不修改**任何插件中心界面，`FP-082` 保持原状，不与 010.1 重复。

## 复用的既有能力（不重复实现）

| 能力 | 来自 | 本 Spec 的用法 |
| --- | --- | --- |
| 企业空间判定 `isEnterprise`、暂停标志 `enterprisePaused` | `WorkspaceShell` / Spec 011 | 作为入口门禁与写操作禁用条件 |
| 设置/插件模态框玻璃样式 `bs-settings-*` | Spec 012 | `EnterpriseCenterModal` 复用同一套外壳 |
| `components/ui`（Button、Modal、Select、Banner…） | Spec 012 | 全部面板的基础控件 |
| 服务端脱敏器 `OutboundCollabSanitizer`、`TemplateSanitizer` | Spec 011 | 前端不复制规则，只展示服务端阻断项 |
| 事件流 `enterprise.*` 主题 | Spec 011 | 驱动委派列表与徽标刷新 |
