# 原版 OutcomeGo 企业界面对照

对照基线：`/Volumes/MacData/Users/jackson/Code/OutcomeGo` HEAD `0f9a819b8`。原版界面位于
`apps/desktop/src/renderer/components/botseat/enterprise/`，客户端位于
`packages/client-core/src/enterprise-collab-client.ts` 与 `enterprise-template-client.ts`。

> 原则：**只对齐行为与交互，不拷贝代码。** 原版字段来自更早的 Hub 协议，BotSeat 当前服务端契约已变化（记录类响应为 `snake_case`、验收带乐观锁、提交走服务端脱敏器），必须按 [api.md](api.md) 重新对齐。

| 原版组件 | 本 Spec 对应 | 取舍 |
| --- | --- | --- |
| `EnterpriseCollabHub` | `EnterpriseCenterModal`（8 个面板的左侧导航） | 重做外壳：改为账号菜单入口 + 玻璃模态框，不新增导航体系 |
| `EnterpriseDelegationReviewCard` | `DelegationCard` + `DelegationsPanel` | 保留“接受/收窄/拒绝/进度/交付/验收/转派”；新增乐观锁版本、`originChain` 展示、证据类型白名单 |
| 目录与频道（Hub 内联） | `DirectoryPanel`、`ChannelsPanel` | 保留；明确不渲染远端 bot 字段，访客不可委派 |
| 自动接单（Hub 内联） | `AutoAcceptPanel` | 保留；风险上限固定为低 |
| `EnterpriseTemplateCenter` | `TemplateCenterPanel` | 保留浏览与实例化；**新增必经预检**与预检结果失效机制 |
| `TemplateSubmissionWizardTab` | `SubmissionPanel`（提交向导） | 保留三步；预览哈希随编辑失效，仅 `clean` 且新鲜预览可提交 |
| `MySubmissionsTab` | `SubmissionPanel`（我的提交） | 保留 |
| 知识文件（模板中心内） | `SubmissionPanel`（知识文件） | 保留；下载强制校验 `x-botseat-content-sha256` |
| `EnterpriseSkillsTab` | `SkillsPanel` | 保留；安装位置可选工作区或本人机器人，卸载二次确认 |
| （原版无） | `HandoverPanel` | **新增**：接收人的交接阶段与最小交接清单续接（`FP-080`） |
| `enterprise-collab-client.ts`、`enterprise-template-client.ts` | `features/enterprise/client.ts` | 合并为一个类型化客户端，容错读取 `snake_case`/`camelCase` |

## 明确不做（及原因）

- Outcome 详情内联“委派给同事”入口：需要改动 Outcome 视图，超出本 Spec；委派入口集中在企业协作中心。
- 模板版本对比：原版也只做选择版本，不做 diff。
- 企业插件中心：属 Spec 010.1/011，见 [README.md](README.md)。
- 模型与 Token 治理：`FP-078` 已完成且不回退，企业空间不出现任何模型设置入口。
