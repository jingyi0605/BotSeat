# Spec 010.4.1 - 定时任务凭据免审批授权与云电脑复用

状态：DONE

## 概览

本 Spec 作为 [Spec 010.4](../010.4-Bitwarden凭据解密与读取闭环/README.md) 的增量演进，解决无人值守定时任务（Routine）在使用 Bitwarden / 1Password 凭据执行网页自动化巡检时的两个核心断层：

1. **凭据审批卡片一键记住定时任务免审批授权**：用户在 DM 聊天的 Bitwarden / 1Password 凭据读取审批卡片上批准时，可勾选“允许该机器人在定时任务中免审批使用（限当前条目、域名与字段）”，将最小权限授权记忆至 PG17 `routine_credential_grants`，并在机器人设置面板支持随时查看与撤销。
2. **定时任务受限放行与云电脑沙箱复用**：后台定时任务（`execute_routine_turn`）在 Bot 存在有效记忆授权时，仅放行已授权条目的 `ListCredentials` 与 `ReadCredential`（跳过人工审批直接签发 120s 短时 `SecureFillLease` 并强制主机名核验、零明文直填）；同时让配置了云电脑的非 `headless_only` Bot 在定时任务中复用其云电脑沙箱（具备 Shell / 浏览器 / 桌面能力），彻底打通“定时网页登录巡检”端到端链路。

## 文档索引

- [需求文档](requirements.md)：用户故事、范围边界与可验收标准（需求 1–4）
- [设计文档](design.md)：数据库迁移、服务端 API、Worker 运行时与前端卡片/设置设计
- [任务清单](tasks.md)：按阶段拆解的实现与验收任务（T1–T6）
- [补充文档目录](docs/README.md)：验收记录与联调证据归档位置
