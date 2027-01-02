# Spec 014.3 - 移动端云电脑原生 RFB 流与触控板交互优化

本 Spec 隶属 `Spec 014`（Flutter 跨平台移动端液态玻璃）的子规格，聚焦于将移动端云电脑查看器（`BotComputerViewerScreen`）从当前的 `1.6s` PNG 轮询 + HTTP 单击模式，全面升级为 **原生 Rust RFB 3.8 实时视频流 + RustDesk / Vento 式高精度触控板 + ToDesk 风格可视化虚拟鼠标浮层 + 缩放平移与全屏横屏控制 + 悬浮快捷按键栏**，实现真正流畅、精准、零门槛的手机与平板云电脑操控体验。

## 文档导航

- [需求文档](requirements.md)：用户痛点、范围边界与 7 组可验证验收标准（原生 RFB 3.8 实时流与自动降级、视口缩放与全屏横屏、RustDesk/Vento 式触控板与直触双模式、ToDesk 风格可视化虚拟鼠标浮层、贴边悬浮控制栏与快捷键/粘滞修饰键、只读/接管租约与企业策略一致性、平滑性能与向后兼容）。
- [设计文档](design.md)：`crates/botseat-mobile-ffi/src/vnc/` 原生 RFB 3.8 引擎架构（复用 `tokio-tungstenite` + `flate2`，严格遵守 `botseat-core::rfb` 消息白名单与 `deny.toml`）、FRB v2 帧推送与输入契约、Flutter `RawImage` 渲染管线、视口矩阵缩放/锁定/Pan-and-Scan 算法、多指手势状态机、ToDesk 风格虚拟鼠标浮层与全屏横屏生命周期管理。
- [任务清单](tasks.md)：分 5 个阶段的可执行开发任务、逐项依赖与验证命令、真实环境/实机业务验收清单与独立复核闭环。
- [补充文档目录](docs/README.md)：后续联调记录、实机验收截图与独立复核报告存放处。

## 核心原则

1. **零后端协议改动，严格对齐既有契约**：完全复用现有 `POST /api/v0/bots/{id}/screen/vnc-ticket`、`GET /api/v0/bots/{id}/screen/vnc`（`Sec-WebSocket-Protocol: botseat-vnc, ticket.<token>`）、`POST /screen/takeover`、`POST /screen/actions` 与 `POST /screen/clipboard`，并严格遵守 `botseat-core::rfb::RfbClientMessages` 的 RFB 3.8 帧白名单。
2. **手感优先、新手与极客兼顾**：接管后默认提供 RustDesk / Vento 式高精度相对触控板（自适应速度曲线 + 防遮挡光标偏移 + 边缘自动跟随），同时提供**一键直触模式切换**与 **ToDesk 风格可视化虚拟鼠标按键浮层**（左键 / 右键 / 拖拽锁 / 滚轮条），降低多指手势学习门槛。
3. **不破坏既有页面形态与回退兜底**：默认进入页面时保留顶部标题栏（`ShellPage`），通过显式的「全屏 / 横屏」按钮进入沉浸式操作并支持一键还原；若实时 VNC WebSocket 连接失败或服务器未开启实时通道，自动平滑回退至既有 `/screen/frame` PNG 轮询与 HTTP 动作接口，确保可用性不倒退。
4. **轻依赖、克制门禁、严守安全底线**：在 `botseat-mobile-ffi` 内以纯 Rust 复用 workspace 已有 `tokio-tungstenite` 与 `flate2` 实现精简 RFB 3.8 客户端（不引入不兼容许可或重型外部 VNC 依赖）；只保留 Spec 007 / 014 既有的只读默认、租约回收、抢占回落与企业策略检查，不新增额外繁琐门禁。
