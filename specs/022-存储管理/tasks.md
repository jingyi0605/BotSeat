# 任务清单 - 存储管理（人话版）

状态：Done

## 这份文档是干什么的

追踪 Spec 022「存储管理」从后端 API、桌面端宿主本地扫描清理、前端设置页 UI 到实机验收和独立复核的完整进度。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

---

## 阶段 1：服务端存储统计与清理 API

- [x] 1.1 实现服务端存储汇总接口（`GET /api/storage/summary`）
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-server` 新增 `storage` 模块，按类型统计 PostgreSQL 各业务表与数据库总大小（无重复计数）、服务端各磁盘目录大小，以及按机器人维度的消息/运行/记忆/附件明细。
  - 做完你能看到什么：调用 `GET /api/storage/summary` 能返回完整的整套服务端组件占用 JSON。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 2
    - `design.md` §2.3、§3.1、§3.2.1
  - 主要改哪里：
    - `crates/botseat-server/src/storage/mod.rs`
    - `crates/botseat-server/src/storage/summary.rs`
    - `crates/botseat-server/src/lib.rs`
    - `crates/botseat-server/src/router.rs`
  - 这一步先不做什么：先不改桌面端 UI 和 Tauri 命令。
  - 怎么算完成：
    1. 6 大分类统计准确，数据库分表之和严格等于 `pg_database_size` 且父子目录不重复计数。
    2. 按机器人明细准确覆盖当前用户的机器人。
  - 怎么验证：
    - `cargo test -p botseat-server` + PG17 集成测试。
  - 对应需求：`requirements.md` 需求 1 / 验收 1.2、需求 2 / 验收 2.1
  - 对应设计：`design.md` §2.3、§3.2.1

- [x] 1.2 实现服务端机器人信息、附件与日志清理接口
  - 状态：DONE
  - 这一步到底做什么：实现 `POST /api/storage/cleanup/bots`、`POST /api/storage/cleanup/attachments`、`POST /api/storage/cleanup/logs`，确保外键安全、孤立文件彻底释放、活跃任务与受保护资料不被误删。
  - 做完你能看到什么：调用三个清理接口后，对应表记录与磁盘文件被真实清理，再次查询 `/api/storage/summary` 占用明显下降。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3、需求 4、需求 5
    - `design.md` §3.2.2、§3.2.3、§3.2.4
  - 主要改哪里：
    - `crates/botseat-server/src/storage/cleanup.rs`
    - `crates/botseat-server/src/storage/mod.rs`
    - `crates/botseat-server/src/router.rs`
    - `crates/botseat-server/tests/spec022_storage_pg17.rs`
  - 这一步先不做什么：不删除机器人实体，不触碰置顶资料和目标交付物。
  - 怎么算完成：
    1. 机器人清理支持单个/全部与可选清理记忆，且保留机器人本体配置。
    2. 附件清理支持孤立附件回收与按时间清理聊天附件/插件媒体，保护置顶资料、交付物与头像。
    3. 日志清理支持保留天数与全部清理，不删活跃队列任务。
    4. PG17 集成测试覆盖全部统计与清理路径并全部通过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec022_storage_pg17`
  - 对应需求：`requirements.md` 需求 2、3、4、5
  - 对应设计：`design.md` §3.2.2、§3.2.3、§3.2.4

---

## 阶段 2：桌面端本机组件存储统计与清理（Tauri）

- [x] 2.1 实现 Tauri 本地存储汇总与清理命令
  - 状态：DONE
  - 这一步到底做什么：在 `apps/desktop/src-tauri/src/storage.rs` 实现 `desktop_storage_summary` 与 `desktop_storage_cleanup`，扫描桌面缓存/暂存/客户端日志以及本地托管服务安装目录（日志、备份、运行时、引擎），支持安全清理本地附件预览缓存、通用缓存与本地日志文件（活跃日志安全截断）。
  - 做完你能看到什么：桌面端前端可通过 `hostBridge` 获取本机组件精确占用并清理本机日志与缓存。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 3、需求 4、非功能需求 1
    - `design.md` §2.3、§3.3
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/storage.rs`
    - `apps/desktop/src-tauri/src/lib.rs`
  - 这一步先不做什么：不删除本地 PostgreSQL 数据或卸载容器栈。
  - 怎么算完成：
    1. 目录遍历跳过符号链接，目录缺失不报错。
    2. 活跃日志文件采用截断清理，旧日志按保留天数删除。
    3. Rust 单元测试覆盖目录统计、去重、截断与清理逻辑。
  - 怎么验证：
    - `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml storage`
  - 对应需求：`requirements.md` 需求 1 / 验收 1.3、需求 3 / 验收 3.1、需求 4 / 验收 4.1
  - 对应设计：`design.md` §2.3、§3.3

---

## 阶段 3：桌面端设置页「存储管理」UI 与双语文案

- [x] 3.1 扩展前端 API 客户端、Host Bridge 类型与双语 i18n 文案
  - 状态：DONE
  - 这一步到底做什么：在 `types.ts`、`api-client.ts`、`host-bridge.ts` 接入服务端与 Tauri 存储接口，并在 `zh-CN.ts` 与 `en-US.ts` 中补齐完整中英文文案。
  - 做完你能看到什么：前端具备强类型的存储汇总与清理调用能力，TypeScript 编译无报错。
  - 先依赖什么：1.1、1.2、2.1
  - 开始前先看：
    - `design.md` §3.2、§3.3、§3.4
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/host-bridge.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
  - 这一步先不做什么：先不编写设置页组件本体。
  - 怎么算完成：
    1. 所有新增类型与方法完整对齐后端与 Tauri 协议。
    2. 中英文 i18n 键值成对存在且无类型错误。
  - 怎么验证：
    - `pnpm --dir apps/desktop typecheck`
  - 对应需求：`requirements.md` 需求 1–5
  - 对应设计：`design.md` §3.2、§3.3、§3.4

- [x] 3.2 在桌面端设置页新增「存储管理」一级 Tab 与完整交互组件
  - 状态：DONE
  - 这一步到底做什么：在 `settingsNavigation.ts` 与 `SettingsView.tsx` 中将「存储管理」加入左侧导航栏（「服务器」之后），并实现 `StorageSection.tsx`（总占用与占比分布条、机器人信息明细与清理弹窗、附件与媒体明细与清理弹窗、日志明细与清理弹窗、其他组件占用与桌面缓存清理）及组件单元测试。
  - 做完你能看到什么：打开桌面端设置页即可在左侧点击「存储管理」查看整套组件占用，并完成机器人信息、附件、日志的安全清理。
  - 先依赖什么：3.1
  - 开始前先看：
    - `requirements.md` 需求 1–5
    - `design.md` §3.4、§4
  - 主要改哪里：
    - `apps/desktop/src/features/settings/settingsNavigation.ts`
    - `apps/desktop/src/features/settings/SettingsView.tsx`
    - `apps/desktop/src/features/settings/StorageSection.tsx`
    - `apps/desktop/src/test/settings-storage-section.test.tsx`
  - 这一步先不做什么：不在设置页外额外增加重复入口。
  - 怎么算完成：
    1. 个人/企业空间及桌面/托管 Web 模式下 Tab 位置与可见性正确。
    2. 展示总占用、按类型占比条、机器人列表、附件/日志/其他组件明细。
    3. 清理前均有二次确认弹窗，清理后展示结果并自动刷新。
    4. 前端组件测试全部通过。
  - 怎么验证：
    - `pnpm --dir apps/desktop test` 与 `pnpm --dir apps/desktop typecheck`
  - 对应需求：`requirements.md` 需求 1–5
  - 对应设计：`design.md` §3.4

---

## 阶段 4：全量检查、预览合流、实机业务验收与独立复核

- [x] 4.1 代码规范检查、合流预览与实机端到端业务验收
  - 状态：DONE
  - 这一步到底做什么：运行 `cargo fmt --check`、`cargo clippy`、PG17 集成测试与前端测试；执行 `sync-preview.sh` 同步到主目录 `local/preview`，复用常驻 `8985`/`5175` 服务进行端到端实机业务验收。
  - 做完你能看到什么：全部自动化测试绿灯，且真实运行环境中的设置页「存储管理」可正确加载整套组件占用并完成真实清理链路验证。
  - 先依赖什么：1.2、2.1、3.2
  - 开始前先看：
    - `requirements.md` 全部验收标准
  - 主要改哪里：
    - 无新增代码改动（若发现问题则回修）
  - 这一步先不做什么：严禁另起前后端调试服务。
  - 怎么算完成：
    1. `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、PG17 测试、前端测试与类型检查全部通过。
    2. `sync-preview.sh` 同步成功，真实 `8985`/`5175` 端到端验收通过。
  - 怎么验证：
    - 命令输出与真实接口/页面验收记录。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全部章节

- [x] 4.2 独立 Agent 复核闭环与状态回写
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 对 Spec 022 全部代码、测试和需求覆盖度进行独立审查（最多 2 轮），完成整改后回写 `tasks.md` 为全部 `DONE`。
  - 做完你能看到什么：独立复核通过，无遗留缺陷，`tasks.md` 全部任务勾选完成。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：
    - 按复核意见修复对应文件并更新 `specs/022-存储管理/tasks.md`
  - 这一步先不做什么：不自行跳过独立复核。
  - 怎么算完成：
    1. 独立 Agent 输出明确复核结论，所有有效问题均已闭环修复并重新验证。
    2. `tasks.md` 所有任务标记为 `DONE` 并勾选 `[x]`。
  - 怎么验证：
    - 复核 Agent 报告与复测结果。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全部章节
