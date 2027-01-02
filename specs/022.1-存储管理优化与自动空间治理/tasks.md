# 任务清单 - 存储管理优化与自动空间治理

状态：DONE

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

---

## 阶段 1：核心策略模型与后台自动清理引擎

- [x] 1.1 在 `botseat-core` 新增存储策略模型与 OS 沙箱目录分类纯函数
  - 状态：DONE
  - 这一步到底做什么：定义 `SettingsNamespace::StoragePolicy`、`StoragePolicySettings` 默认值与校验规则，以及统一的 OS 沙箱组件/生成物路径判定与扫描辅助规则。
  - 做完你能看到什么：`botseat-core` 编译通过并具备完整单元测试覆盖边界值与各类沙箱目录结构。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 1、需求 3；`design.md` §2.3.1、§3.2.1
  - 主要改哪里：
    - `crates/botseat-core/src/enums.rs`
    - `crates/botseat-core/src/storage_policy.rs`
    - `crates/botseat-core/src/lib.rs`
  - 这一步先不做什么：不写磁盘 IO 或数据库查询。
  - 怎么算完成：
    1. `StoragePolicySettings` 默认值、规范化与范围校验单测通过
    2. 沙箱组件目录与工作区生成物判定单测覆盖机器人沙箱与共享/迁移目录
  - 怎么验证：`cargo test -p botseat-core storage_policy`
  - 对应需求：`requirements.md` 需求 1、需求 3
  - 对应设计：`design.md` §2.3.1、§3.2.1

- [x] 1.2 在 `botseat-db` 与 `botseat-worker` 实现回收站过期联动与后台周期自动清理
  - 状态：DONE
  - 这一步到底做什么：扩展 `LibraryRepo` 支持写入 `trash_purge_at` 与按策略重算既有回收站/归档过期时间；新增 `botseat-worker::storage_policy` 自动清理执行器并接入 `WorkerRuntime` 周期维护和 `botseat-daemon` 路径注入。
  - 做完你能看到什么：Worker 按 `system_settings('storage_policy')` 自动清理过期回收站、历史日志、孤立附件、超期聊天附件与 OS 沙箱生成物。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 2；`design.md` §2.3.2、§4.1、§6.2
  - 主要改哪里：
    - `crates/botseat-db/src/repos/library.rs`
    - `crates/botseat-worker/src/storage_policy.rs`
    - `crates/botseat-worker/src/runtime.rs`
    - `crates/botseat-worker/src/lib.rs`
    - `crates/botseat-daemon/src/main.rs`
  - 这一步先不做什么：不在此步修改前端代码。
  - 怎么算完成：
    1. `LibraryRepo` 支持设置 `trash_purge_at` 与批量同步策略过期时间
    2. `run_storage_auto_cleanup_once` 可独立执行并接入 Worker 周期节流维护
  - 怎么验证：`cargo check --workspace` 与 PG17 集成测试
  - 对应需求：`requirements.md` 需求 2
  - 对应设计：`design.md` §2.3.2、§4.1、§6.2

---

## 阶段 2：服务端存储接口与 OS 沙箱拆分清理

- [x] 2.1 拆分 `GET /api/storage/summary` 中的 OS 沙箱统计并新增 `POST /api/storage/cleanup/sandbox`
  - 状态：DONE
  - 这一步到底做什么：服务端扫描 `workspace_root` 时严格区分组件与生成物并返回 `sandboxSummary` + 双项 `breakdown`；新增 `POST /api/storage/cleanup/sandbox` 支持按天数或全部安全清理工作区生成物（企业空间拦截 `403`）。
  - 做完你能看到什么：接口准确返回组件占用与生成物占用，调用清理仅减少生成物而不伤组件目录。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 3；`design.md` §2.3.1、§3.3.3、§3.3.4、§6.1
  - 主要改哪里：
    - `crates/botseat-server/src/storage/mod.rs`
    - `crates/botseat-server/src/storage/summary.rs`
    - `crates/botseat-server/src/storage/cleanup.rs`
  - 这一步先不做什么：不删除 `workspace/` 或 `.botseat-tmp/` 根目录骨架。
  - 怎么算完成：
    1. 汇总统计无重复计数且拆分清晰
    2. 沙箱生成物清理保留全部组件目录并跳过符号链接
  - 怎么验证：PG17 集成测试 `spec022_storage_pg17`
  - 对应需求：`requirements.md` 需求 3
  - 对应设计：`design.md` §2.3.1、§3.3.3、§3.3.4、§6.1

- [x] 2.2 新增 `GET/PUT /api/storage/settings` 并打通回收站/删除机器人保留天数
  - 状态：DONE
  - 这一步到底做什么：实现存储策略读写接口（企业空间只读 `403`），保存时同步重算既有回收站与归档条目的过期时间，并让手动移入回收站与删除机器人归档操作实时读取该配置。
  - 做完你能看到什么：修改策略后既有与新增回收站/归档条目的自动清理时间均按设定生效。
  - 先依赖什么：1.2、2.1
  - 开始前先看：`requirements.md` 需求 1、需求 2；`design.md` §3.3.1、§3.3.2
  - 主要改哪里：
    - `crates/botseat-server/src/storage/settings.rs`
    - `crates/botseat-server/src/storage/mod.rs`
    - `crates/botseat-server/src/library/routes.rs`
    - `crates/botseat-server/src/spec005/bots.rs`
    - `crates/botseat-db/src/repos/spec005_bots.rs`
  - 这一步先不做什么：不改动无关的资料库权限与排序逻辑。
  - 怎么算完成：
    1. `GET/PUT /api/storage/settings` 通过全部校验、持久化与企业只读测试
    2. 移入回收站与删除机器人均使用配置的保留天数
  - 怎么验证：`bash scripts/test-db.sh -- cargo test -p botseat-server --test spec022_storage_pg17 --test bot_delete_and_trash`
  - 对应需求：`requirements.md` 需求 1、需求 2
  - 对应设计：`design.md` §3.3.1、§3.3.2

---

## 阶段 3：桌面端宿主、前端界面与自动清理闭环

- [x] 3.1 扩展桌面端 Tauri 宿主按保留天数清理预览缓存，并实现桌面本地自动清理调度
  - 状态：DONE
  - 这一步到底做什么：让 `desktop_storage_cleanup(scope="attachment_cache")` 支持 `retainDays` 参数，并在前端实现本地预览缓存与本地日志自动清理偏好的持久化与低频自动触发。
  - 做完你能看到什么：桌面端可安全自动清理超期附件预览缓存与本地日志，且不误删刚刚打开的临时预览文件。
  - 先依赖什么：无
  - 开始前先看：`requirements.md` 需求 1、需求 2；`design.md` §3.3.5
  - 主要改哪里：
    - `apps/desktop/src-tauri/src/storage.rs`
    - `apps/desktop/src/lib/desktop-storage-auto-clean.ts`
    - `apps/desktop/src/App.tsx`（或顶层启动挂钩）
  - 这一步先不做什么：不清理未发送草稿与凭据。
  - 怎么算完成：
    1. `src-tauri` 单元测试验证 `attachment_cache` 按天清理与全部清理
    2. 前端自动清理调度带节流保护且失败不阻塞界面
  - 怎么验证：`cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml storage::tests`
  - 对应需求：`requirements.md` 需求 1、需求 2
  - 对应设计：`design.md` §3.3.5

- [x] 3.2 优化 `StorageSection.tsx` 界面、API Client、类型与中英文文案
  - 状态：DONE
  - 这一步到底做什么：拆分展示「OS 沙箱组件与运行环境（不可清理）」与「OS 沙箱工作区生成物（可清理 + 清理弹窗）」；在存储管理页面底部新增「节省空间与自动清理」设置分组，完整支持中英文文案与企业空间只读边界。
  - 做完你能看到什么：打开设置 -> 存储管理即可直观区分沙箱组件与生成物、一键清理生成物，并在底部配置全部节省空间自动清理策略。
  - 先依赖什么：2.1、2.2、3.1
  - 开始前先看：`requirements.md` 需求 1、需求 3；`design.md` §2.3、§3.3
  - 主要改哪里：
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`
    - `apps/desktop/src/i18n/en-US.ts`
    - `apps/desktop/src/features/settings/StorageSection.tsx`
    - `apps/desktop/src/test/settings-storage-section.test.tsx`
  - 这一步先不做什么：不改动设置导航结构及其他设置 Tab。
  - 怎么算完成：
    1. 桌面端 Vitest 与 TypeScript 类型检查全绿
    2. 个人空间、企业空间与托管 Web 模式展示均准确无误
  - 怎么验证：`pnpm --dir apps/desktop test -- settings-storage-section` 与 `pnpm --dir apps/desktop typecheck`
  - 对应需求：`requirements.md` 需求 1、需求 3
  - 对应设计：`design.md` §2.3、§3.3

---

## 阶段 4：全量验证、实机验收与独立 Agent 复核闭环

- [x] 4.1 运行全量 Rust / PG17 / 前端测试，并同步 `local/preview` 完成实机端到端验收
  - 状态：DONE
  - 这一步到底做什么：运行 `cargo fmt --check`、`cargo clippy`、PG17 集成测试与前端测试；执行 `sync-preview.sh` 同步到主目录常驻 `8985`/`5175` 服务并完成实机业务链路验证。
  - 做完你能看到什么：全部自动测试通过，真实页面与真实接口行为与需求 100% 一致。
  - 先依赖什么：3.2
  - 开始前先看：`requirements.md` 全部验收标准
  - 主要改哪里：测试与验收记录
  - 这一步先不做什么：严禁另起第二套前后端调试服务。
  - 怎么算完成：
    1. 全部编译、lint、PG17 集成测试与前端测试通过
    2. 实机验证存储管理页面沙箱拆分展示与底部节省空间设置读写闭环通过
  - 怎么验证：自动化测试命令 + 实机接口/UI 验证
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7

- [x] 4.2 委派独立 Agent 复核并完成整改与任务闭环
  - 状态：DONE
  - 这一步到底做什么：委派独立复核 Agent 对 Spec 022.1 全部实现、边界与测试进行复核，按反馈整改（最多 2 轮），并更新全部 Spec 文档状态。
  - 做完你能看到什么：独立复核通过、零未决阻断问题、`tasks.md` 全部回写为 `DONE`。
  - 先依赖什么：4.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：复核整改涉及文件及 `specs/022.1-存储管理优化与自动空间治理/`
  - 这一步先不做什么：不引入超出 Spec 范围的新功能。
  - 怎么算完成：
    1. 独立复核 Agent 确认通过
    2. 全部任务勾选并标记 `DONE`
  - 怎么验证：独立复核报告与最终回归测试结果
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文
