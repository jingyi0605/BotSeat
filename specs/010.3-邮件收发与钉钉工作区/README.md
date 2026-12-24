# Spec 010.3：邮件收发与钉钉工作区

## 定位与目标

本 Spec 承接 `FP-074` 中尚待落地的两项核心原生能力，对标参考仓库 `OutcomeGo`（`HEAD 0f9a819b8`）补齐 BotSeat Rust 全栈闭环：

1. **原生邮件收发（IMAP / SMTP over TLS）**：
   - 将当前仅支持 HTTP 网关的 `email` 连接器升级为完整原生 IMAP/SMTP over TLS & STARTTLS 引擎，支持服务商自动探测（内置表 + MX + Thunderbird ISPDB）、收件箱线程检索、完整对话与附件读取、主人 DMARC/DKIM 身份核验、审核卡片外发（`DraftExternalMessage` + 发前二次账号核验）以及新邮件去重事件触发例程唤醒 Bot。
2. **钉钉个人工作区（`dingtalk-workspace` / `dws`）**：
   - 补齐 `dingtalk-workspace` 真实 `v1.0.68` 四平台 SHA-256 锁定资产与完整双技能（`dingtalk-setup`、`dingtalk-workspace` 及全部脚本/参考文档/8 条使用示例）；
   - 在 `botseat-computer` 实现真实 `DingTalkRuntime`（替代 `/v1/dingtalk` 的 echo 占位路由），在 `botseat-server` 暴露 `/api/plugins/dingtalk-workspace/runtime`（含 `/api/v0/` 别名），并在桌面端补齐钉钉工作区设置与设备流交互授权 UI。

## 文档索引

- [需求文档](requirements.md)：用户故事、范围边界与可验证验收标准（需求 1 ～ 需求 6）
- [设计文档](design.md)：协议架构、数据结构、接口契约、工具注入合规与测试策略（§1 ～ §7）
- [任务清单](tasks.md)：分阶段可执行任务与实时进度回写
- [补充文档目录](docs/README.md)：自动化与实机验收记录索引

## 验收与质量门禁

- 工程质量：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo deny check`、前端 `npx tsc --noEmit` 与 `vitest`。
- 自动化回归：原生 IMAP/SMTP 仿真器端到端测试、PG17 集成测试（`bash scripts/test-db.sh`）、服务端内置工具 Parity 与跨轮前缀稳定性回归测试（`spec004_2_tools_and_scheduling`、`spec004_2_prefix_and_parity`）。
- 实机验收：真实邮箱（收、发、新邮件例程唤醒）与真实钉钉工作区（安装、状态检测、设备流授权、业务只读查询）；在用户提供真实账号前，对应实机项如实标记 `BLOCKED`，绝不伪造通过。
- 独立复核：完成后委派独立 Agent 执行复核闭环（最多 2 轮）。
