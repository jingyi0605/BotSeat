# Spec 012.1 - 桌面端缺失设置与功能入口补齐

状态：Done

在 `Spec 012`（Tauri 桌面端与托管 Web）基础上，对照原版 OutcomeGo（HEAD `0f9a819b8`）补齐：

- 设置页 6 个“未实现”行：外部 Google 日历叠加、macOS 独立 Fn 听写、BotDock 辅助功能权限、打开系统麦克风设置、主机 CPU/内存/磁盘仪表、Box 显示。
- 服务端已有但桌面端未展示：插件草稿导入/导出与插件来源、位置共享。
- 原版未移植：版本不兼容提示、长对话虚拟化时间线、消息表情回应。

## 文档

- [`requirements.md`](./requirements.md)：需求与验收标准
- [`design.md`](./design.md)：设计（含原版对照与不做项原因 §9）
- [`tasks.md`](./tasks.md)：任务与状态
- [`docs/`](./docs/README.md)：验收记录与复核记录
