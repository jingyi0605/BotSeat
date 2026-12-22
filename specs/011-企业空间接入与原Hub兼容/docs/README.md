# 补充文档目录

`docs/` 用于存放与 `Spec 011（企业空间接入与新代 BotSeat Hub 协作）` 直接关联的协议契约、联调矩阵与验收材料。

## 当前文档

- [hub-protocol-contract.md](hub-protocol-contract.md)：BotSeat ↔ 新代 BotSeat Hub 全量双向 HTTP 协议路径、唯一标准单前缀环境变量与请求头规范（`BOTSEAT_*` / `x-botseat-hub-*`）、Ed25519 验签与 Shadow Session 规范、错误码全表、脱敏与两阶段交接载荷契约、运行时策略动态同步以及验收矩阵。

## 后续建议补充

- `acceptance-checklist.md`：与新代 BotSeat Hub 联调及安全边界验证逐项检查表
- `acceptance-result.md`：BotSeat Rust 员工实例 ↔ 新代 BotSeat Hub 跨仓实测结果记录
