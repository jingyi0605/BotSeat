# Spec 013.3 - Linux X11 本机控屏与 Windows UI Automation 补齐

## 文档导航

- [需求文档](requirements.md)：用户故事、范围边界与可验收标准（Linux X11 控屏、Linux 非 X11 降级、Windows UI Automation、Windows HiDPI 与标点快捷键）
- [设计文档](design.md)：纯 Rust `x11rb` X11 控屏架构、COM `IUIAutomation` 架构、能力协议兼容扩展与错误处理
- [任务清单](tasks.md)：按阶段拆解的实现与双端实机验收任务（人话版）
- [补充文档目录](docs/README.md)：实机验收记录与复核证据存放处

## 关联上游 Spec

- [Spec 013 - 本机屏幕控制与宿主机桥接](../013-本机屏幕控制与宿主机桥接/requirements.md)
- [Spec 013.1 - 桌面端宿主机桥接接入](../013.1-桌面端宿主机桥接接入/requirements.md)
