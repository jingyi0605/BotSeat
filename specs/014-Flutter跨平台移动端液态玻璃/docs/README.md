# 补充文档目录

本目录存放 `Spec 014`（跨平台移动端客户端：Flutter + Rust Core，iOS 26 液态玻璃风格）的工程细化契约与验收参考材料。

## 文档清单

- [screen-and-ffi-contract.md](screen-and-ffi-contract.md)：全量 **29 个顶层主路由** + Outcome 6 子路由功能对齐矩阵、`crates/botseat-mobile-ffi`（`flutter_rust_bridge` v2 + C-ABI 音频环形缓冲直连）接口签名、跨 Kotlin/Rust/Swift 设备 ID 固定测试向量、iOS 26 Liquid Glass Shader/Token 参数规范以及按 Rust 服务端实际路由核对的端点清单与缺口登记。
- [20261225-主要界面原型说明.md](20261225-主要界面原型说明.md)：11 个主要界面高保真原型的逐屏说明、功能来源、依赖接口、玻璃层级标注与用户定稿记录。
- [mockups/](mockups/)：原型 HTML 源文件（共用 `glass.css`）与 `png/` 下的 3x 渲染截图；`index.html` 为总览画廊。
- [20261225-计划复核记录.md](20261225-计划复核记录.md)：第 2 版计划的独立 Agent 复核意见与处置记录。
- [20261225-阶段1验收记录.md](20261225-阶段1验收记录.md)：阶段 1 各任务实际执行的命令、结果与未验证项（当前含 1.1 控屏端点）。
