# 补充文档目录

`docs/` 用于存放与 `Spec 011（企业空间接入与原 Hub 兼容）` 直接关联的协议契约、联调矩阵与验收材料。

## 当前文档

- [hub-protocol-contract.md](hub-protocol-contract.md)：BotSeat ↔ Hub（含原 OutcomeGo Hub）全量双向 HTTP 协议路径、双前缀环境变量与请求头映射、Ed25519 验签与 Shadow Session 规范、错误码全表、脱敏与两阶段交接载荷契约、执行环境兼容控制面以及 H1–H3 演进验收矩阵。

## 后续建议补充

- `acceptance-checklist.md`：与老版 OutcomeGo Hub 灰度联调及红队安全验证逐项检查表
- `acceptance-result.md`：跨仓混合联调（旧实例 ↔ Hub ↔ Rust `worker`）实测结果记录
