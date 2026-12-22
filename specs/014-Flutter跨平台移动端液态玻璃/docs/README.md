# 补充文档目录

本目录存放 `Spec 014`（跨平台移动端客户端：Flutter + Rust Core，iOS 26 液态玻璃风格）的工程细化契约与验收参考材料。

## 文档清单

- [screen-and-ffi-contract.md](screen-and-ffi-contract.md)：全量 **29 个顶层主路由** + Outcome 6 子路由功能对齐矩阵、`crates/botseat-mobile-ffi`（`flutter_rust_bridge` v2 + C-ABI 音频环形缓冲直连）接口签名、跨 Kotlin/Rust/Swift 设备 ID 固定测试向量、iOS 26 Liquid Glass Shader/Token 参数规范以及移动端调用后端 `/api/v0/*` 端点总表。
