# 任务清单 - 桌面端缺失设置与功能入口补齐（人话版）

状态：Done

关联文档：[`requirements.md`](./requirements.md) · [`design.md`](./design.md) · [`docs/20261225-实机端到端验收记录.md`](./docs/20261225-实机端到端验收记录.md)

## 状态说明

- `TODO` / `IN_PROGRESS` / `BLOCKED` / `IN_REVIEW` / `DONE` / `CANCELLED`
- 只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：服务端支撑

- [x] 1.1 主机资源遥测
  - 状态：DONE
  - 这一步到底做什么：`/api/system/activity` 返回 CPU/内存/磁盘占用。
  - 怎么验证：`cargo test -p botseat-server --lib host_telemetry`（3/3 通过）+ 实机 `botseat-daemon` 连续请求共享 1 秒缓存通过。
  - 对应需求：需求 1 / 验收 1.1、1.2
  - 对应设计：§3.2

- [x] 1.2 Google 日历连接器与外部叠加接口
  - 状态：DONE
  - 这一步到底做什么：新增 `google-calendar` 内置插件与只读客户端，实现 `/api/schedule/external*`。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec012_1_external_calendar_pg`（2/2 通过）+ `cargo test -p botseat-plugins --test productivity_and_dev_connectors`（3/3 通过）。
  - 对应需求：需求 6 / 验收 6.1–6.3、6.5
  - 对应设计：§3.1

- [x] 1.3 `GetUserLocation` 内置工具
  - 状态：DONE
  - 这一步到底做什么：按 8 步闭环新增 Tier 3 工具并实现服务端路由。
  - 怎么验证：`TZ=UTC` / `TZ=Asia/Shanghai` 双跑 `sync-tool-contracts.mjs` 确定性一致；`spec012_1_user_location_pg`（2/2 通过）、`spec004_2_tools_and_scheduling`（5/5 含 Parity 零 404 通过）、`spec004_2_prefix_and_parity`（4/4 通过）。
  - 对应需求：需求 8 / 验收 8.4、8.6
  - 对应设计：§3.8

## 阶段 2：桌面宿主（Tauri）

- [x] 2.1 系统设置跳转与 BotDock 辅助功能命令
  - 状态：DONE
  - 这一步到底做什么：新增 `system_settings_open`、`system_accessibility_status/request` 与拖拽权限联动。
  - 怎么验证：`cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib` 通过、`botseat-desktop` 编译通过；实机弹窗点击列入未验证项。
  - 对应需求：需求 3、4
  - 对应设计：§3.4

- [x] 2.2 Fn 事件转发与 Fn 绑定
  - 状态：DONE
  - 这一步到底做什么：允许听写绑定为 `Fn`，Fn 事件转发到主窗口 `dictation:fn`。
  - 怎么验证：`src-tauri` 快捷键与编译单测通过；实体 Fn 键点击列入未验证项。
  - 对应需求：需求 5
  - 对应设计：§3.5

- [x] 2.3 原生定位命令
  - 状态：DONE
  - 这一步到底做什么：`host_location_fix` 通过 CoreLocation 获取一次定位，补充 `Info.plist` 权限说明。
  - 怎么验证：`src-tauri` `location::tests` 单测通过、CoreLocation 框架链接通过；签名包实机弹窗列入未验证项。
  - 对应需求：需求 8 / 验收 8.3
  - 对应设计：§3.8

## 阶段 3：桌面端界面

- [x] 3.1 服务器页：主机仪表 + Box 显示
  - 状态：DONE
  - 怎么验证：Vitest + Hosted Web 中英文实机验收通过（去徽标、真实数据、`1920×1080` 保存与非法值拦截）。
  - 对应需求：需求 1、2；对应设计：§3.2、§3.3

- [x] 3.2 通用页：麦克风设置 + BotDock 辅助功能 + 位置共享
  - 状态：DONE
  - 怎么验证：Vitest + Hosted Web 中英文实机验收通过（去徽标、Hosted Web 隐藏桌面专属行、位置共享开关/上报/`GetUserLocation` 联通）。
  - 对应需求：需求 3、4、8；对应设计：§3.4、§3.8

- [x] 3.3 键盘页：Fn 听写
  - 状态：DONE
  - 怎么验证：Vitest 手势状态机通过、去除未实现徽标与中英文文案齐全。
  - 对应需求：需求 5；对应设计：§3.5

- [x] 3.4 目标页：外部日历叠加
  - 状态：DONE
  - 怎么验证：Vitest + Hosted Web 中英文实机验收通过（去徽标、选择持久化并驱动 `GoalCalendar` 叠加）。
  - 对应需求：需求 6；对应设计：§3.1

- [x] 3.5 插件开发与插件来源
  - 状态：DONE
  - 怎么验证：Vitest + 实机草稿导入/导出 ZIP/来源创建 + Hosted Web 中英文实机验收通过。
  - 对应需求：需求 7；对应设计：§3.6

- [x] 3.6 版本不兼容提示
  - 状态：DONE
  - 怎么验证：Vitest（兼容/建议/必更/未知/Hosted Web 与企业隐藏）+ 实机 `BOTSEAT_MINIMUM_CLIENT_VERSION=0.9.0` 验证通过。
  - 对应需求：需求 9；对应设计：§3.7

- [x] 3.7 虚拟化时间线
  - 状态：DONE
  - 怎么验证：Vitest 窗口算法 + 实机 135 条消息会话验证（`data-virtualized="true"`，仅渲染 30 条）。
  - 对应需求：需求 10；对应设计：§3.9

- [x] 3.8 表情回应
  - 状态：DONE
  - 怎么验证：Vitest + 实机 `POST /reaction` 渲染高亮胶囊 + `stores/workspace.ts` 放行 `channel.message.reaction` / `channel.message.user_reaction` 实时刷新。
  - 对应需求：需求 11；对应设计：§3.10

## 阶段 4：收尾与验收

- [x] 4.1 工程门禁
  - 状态：DONE
  - 怎么验证：`cargo fmt --check`、`cargo clippy ... -- -D warnings`、`cargo deny check`、`pnpm typecheck`、`pnpm build`、85/85 关联 Vitest、全部 PG17 集成测试均通过。
  - 对应需求：需求 12

- [x] 4.2 真实环境中英文端到端验收
  - 状态：DONE
  - 怎么验证：已记录于 [`docs/20261225-实机端到端验收记录.md`](./docs/20261225-实机端到端验收记录.md)。
  - 对应需求：需求 12 / 验收 12.1–12.3

- [x] 4.3 独立 Agent 复核（最多 2 轮）
  - 状态：DONE
  - 怎么验证：已完成 2 轮独立复核（第 1 轮 `CHANGES_REQUESTED` 修复 5 P1 + 3 P2，第 2 轮 `PASS`），记录写入 [`docs/20261225-独立复核记录.md`](./docs/20261225-独立复核记录.md)。
  - 对应需求：全部
