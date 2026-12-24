# Spec 004.2 机器人工具契约对齐与前缀缓存优化

细化 [Spec 004](../004-worker合并主进程与事件流/README.md) 与 [Spec 005](../005-Bot身份记忆群聊与日程/README.md) 的 Agent 运行时工具调用、模型上下文回放与提示词装配链路，参考原仓库 `OutcomeGo` 的权威工具契约 / 平台提示词 / 托管技能 / Epoch 前缀冻结机制，并融合 `rakazo` 的静态桥接（零 `tools` 数组变更）、尾部时间锚点、请求级前缀回归断言与多服务商 Prompt Cache 断点设计，解决以下核心问题：

1. 机器人基础工具契约严重残缺（例如 `UpdateRoutine` 仅能改 `name`/`prompt`、缺少例程查询/新建/暂停/恢复/删除与右栏实时刷新、`UpdateSkill` 无法编辑/删除、无沙箱时无法读取托管技能正文、`scheduled_once` 单次提醒缺少到期调度桥接、插件工具直接塞入顶层 `tools` 数组）；
2. `DiscoverTools` 轮中改写顶层 `tools`、插件工具动态追加顶层 `tools`、空回复注入顶部 `system` 消息以及每轮实时重建 `system_prompt` 和 20 条纯文本历史截断，导致 Prompt Cache 频繁击穿且跨轮状态/工具上下文断裂；
3. 缺少 `<automation_status>`、`<timestamp>`（用户时区）、权威平台行为规范与可读取正文的托管技能目录。

## 文档导航

- [需求文档](requirements.md)：业务痛点、范围、功能与非功能验收标准（含设计与任务双向索引）
- [设计文档](design.md)：四层前缀内存布局、三级静态工具分层、`FindTools`/`CallTool` 静态网关、模型历史回放与 Epoch 冻结、单次提醒调度桥接、右栏实时刷新与多服务商缓存协议适配
- [任务清单](tasks.md)：分阶段可追踪实施任务、精确验证命令与实机业务验收闭环
- [补充文档目录](docs/README.md)：契约同步记录、黄金对话验收清单与独立复核记录
