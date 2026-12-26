# BotSeat (Rust)

BotSeat 的 Rust 轻量化重写版本，面向自托管个人空间与企业 Hub 协作场景，提供单静态二进制 CLI、极简双容器服务栈（`worker` + `computer`）、容器化虚拟电脑运行时、支持 macOS 26 原生液态玻璃（Liquid Glass）的 Tauri v2 桌面与同源托管 Web 客户端，以及基于 Flutter + Rust Core 的跨平台 iOS & Android 液态玻璃移动端。

## 核心目标

- **极简双容器与轻量化**：默认仅运行 `worker`（合并 Server + Worker + Migrate + 个人模式可选内嵌 PG17，并支持按需动态启用个人离线语音 `voice-local`）与 `computer` 两个容器（`caddy` 公网 HTTPS 按需可选），全面摆脱脚本运行时与 Electron 内存开销。
- **可验证交付**：内置目标规划、合同修订、交付依据分级评审、决策卡片收件箱与多 Bot 接力协同。
- **全端液态玻璃体验**：桌面端基于 Tauri v2 + 原生 AppKit `NSGlassEffectView`（老系统自动降级 `NSVisualEffectView`）并同步输出托管 Web；移动端基于 Flutter Impeller + Rust Core 呈现双端一致的 iOS 26 液态玻璃质感。
- **清晰边界与兼容演进**：遵循个人空间与企业 Hub 双仓协作规范，向前兼容现有 OutcomeGo Hub 与存量数据升级。

## 项目规范与总体规划

- 开发规范：[AGENTS.md](AGENTS.md)
- 双仓协作规范：[docs/development/20261215-BotSeat与Hub双仓协作规范.md](docs/development/20261215-BotSeat与Hub双仓协作规范.md)
- Spec 模板规范：[specs/000-Spec规范/Spec模板/README.md](specs/000-Spec规范/Spec模板/README.md)
- 总体规划（Spec 001）：[specs/001-BotSeat-Rust轻量化重写总体规划/README.md](specs/001-BotSeat-Rust轻量化重写总体规划/README.md)

## 许可证

本项目采用 [MIT](LICENSE) 许可证发布。
