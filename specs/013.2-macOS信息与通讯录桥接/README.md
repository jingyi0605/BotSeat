# Spec 013.2 - macOS 信息与通讯录桥接（`FP-093` / `FP-094`）

本 Spec 承接 [Spec 013](../013-本机屏幕控制与宿主机桥接/README.md) 与 [Spec 013.1](../013.1-桌面端宿主机桥接接入/README.md)，以纯原生 Rust 宿主机桥接的方式恢复 `FP-093`（macOS Messages 读写与审批发送桥接）与 `FP-094`（macOS Contacts 本地查询桥接），打通 `botseat-core` → `botseat-db` → `botseat-host-bridge` → `botseat-server` → `botseat-worker` → `apps/desktop`（Tauri v2 与前端界面）全链路。

## 核心文档

- 需求文档：[requirements.md](requirements.md) — 覆盖 7 项核心功能需求与 3 项非功能需求，明确 `FP-093`/`FP-094` 恢复范围与 Out of Scope 边界。
- 设计文档：[design.md](design.md) — 涵盖纯 Rust `typedstream`/`bplist00` `attributedBody` 解码、跨 macOS 版本 `chat.db` 只读查询、零弹窗权限探测、通讯录 200 上限查询、`SendIMessage` 审批卡片/冻结交付物/重复确认/白名单机制、Activity Panel `imessage_send` 审批类型、桌面设置与权限弹窗及安全边界；并在 §8.2 明确记录「新消息到达自动唤醒」待决问题。
- 任务清单：[tasks.md](tasks.md) — 按阶段拆解实现、测试与实机验收任务，实时追踪完成状态与阻塞项。
- 补充文档目录：[docs/README.md](docs/README.md) — 存放实机端到端验收记录与复核证据。

## 建议同步至功能对齐矩阵（`feature-parity-matrix.md`）的提案

> 按本轮并行协作约束，本 Spec **不直接编辑** `feature-parity-matrix.md`，以下为供独立复核后合并更新的 `FP-093` / `FP-094` 提案条目：

| ID | 能力名称 | 建议状态 | 对应需求与设计 | 说明 |
| --- | --- | --- | --- | --- |
| `FP-093` | macOS iMessage 只读检索、附件拉取与审批白名单发送桥接 | `IMPLEMENTED`（待独立复核后由主干更新） | `specs/013.2-macOS信息与通讯录桥接/requirements.md` 需求 1、2、4、5、6、7；`design.md` §2–§5 | 纯 Rust `botseat-host-bridge::messages` 实现只读 `chat.db`、`attributedBody` 解码、零弹窗权限检查、6 项检索/附件/权限工具与 `SendIMessage` 审批卡片/冻结附件/白名单全链路；非 macOS 明确报不支持 |
| `FP-094` | macOS 通讯录本地查询桥接（`FindContacts`） | `IMPLEMENTED`（待独立复核后由主干更新） | `specs/013.2-macOS信息与通讯录桥接/requirements.md` 需求 3、5、6、7；`design.md` §3.1、§3.3 | 原生 macOS 通讯录按名查询（上限 200 条、E.164 号码归一化）及消息结果 `people` 联系人名称自动补全；无权限时不弹窗 |
