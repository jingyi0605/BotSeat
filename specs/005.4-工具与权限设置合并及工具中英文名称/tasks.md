# 任务清单 - 工具与权限设置合并及工具中英文名称

状态：DONE

> 需求见 [requirements.md](./requirements.md)，设计见 [design.md](./design.md)。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`。

---

## 阶段 1：插件工具中英文显示文本（后端）

- [x] 1.1 插件 locale 文件增加 `tools` 段并提供读取函数
  - 状态：DONE
  - 这一步到底做什么：让每个内置插件的 `locales/en.json`、`zh-CN.json` 可以写工具的中英文标题和说明，并提供只供设置页使用的读取函数。
  - 做完你能看到什么：`builtin_tool_display_text("whatsapp", "send_text")` 返回中英文标题与说明。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 3、非功能需求 1、2
    - `design.md` §2.3.3、§3.2.1、§3.2.2
  - 主要改哪里：
    - `crates/botseat-plugins/src/manifest.rs`
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/locales.rs`
    - `crates/botseat-plugins/plugins/*/locales/{en,zh-CN}.json`（含新建 `notion`、`openstreetmap`、`wechat`）
  - 这一步先不做什么：不改工具契约 `description`，不改服务端接口。
  - 怎么算完成：
    1. 165 个内置插件 Bot 可见工具全部有中英文标题与说明；
    2. 覆盖率、无陈旧条目、中文含汉字、`builtin_connector_tools` 描述不变的单测通过。
  - 怎么验证：
    - `cargo test -p botseat-plugins`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.2，非功能需求 1、2
  - 对应设计：`design.md` §2.3.3、§3.2.1、§3.2.2、§6.2、§6.3

- [x] 1.2 插件中心接口下发工具显示字段
  - 状态：DONE
  - 这一步到底做什么：`GET /api/v0/plugins` 的 `tools` 每项增加 `pluginKey`、`toolName`、`pluginName`、`title`、`summary`、`description`、`risk`。
  - 做完你能看到什么：接口返回中能看到 WhatsApp「发送文字消息」等中英文名称。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 3 / 验收 3.1
    - `design.md` §3.3.1
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/lifecycle.rs`
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：不改审批与加载方式接口。
  - 怎么算完成：
    1. 新字段出现且原字段不变；
    2. 临时 PG17 集成测试断言通过。
  - 怎么验证：
    - `bash scripts/test-db.sh` 运行 `spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 3 / 验收 3.1
  - 对应设计：`design.md` §3.2.3、§3.3.1

### 阶段检查

- [x] 1.3 后端阶段检查
  - 状态：DONE
  - 这一步到底做什么：确认后端改动只影响展示字段。
  - 做完你能看到什么：`fmt`、`clippy`、相关测试全部通过。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`design.md` §6.2
  - 主要改哪里：阶段 1 全部文件
  - 这一步先不做什么：不扩范围。
  - 怎么算完成：
    1. `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过；
    2. `botseat-plugins` 与插件中心集成测试通过。
  - 怎么验证：
    - 上述命令
  - 对应需求：`requirements.md` 需求 3、非功能需求 1、2
  - 对应设计：`design.md` §2.3.3、§3.3.1

---

## 阶段 2：合并设置页（前端）

- [x] 2.1 内置工具中英文目录与插件工具显示工具函数
  - 状态：DONE
  - 这一步到底做什么：新建内置工具分组目录（中英文标题与说明）、停用标识计算、插件工具显示文本回退、任务设置读-改-写合并函数。
  - 做完你能看到什么：目录完整性测试能对比 `tool_contracts.json` 并全部通过。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 2、需求 3 / 验收 3.3、需求 5 / 验收 5.3
    - `design.md` §3.1.2、§2.3.1、§2.3.2
  - 主要改哪里：
    - `apps/desktop/src/features/settings/builtinToolCatalog.ts`
    - `apps/desktop/src/features/settings/pluginToolDisplay.ts`
    - `apps/desktop/src/features/settings/taskSettingsMerge.ts`
    - `apps/desktop/src/lib/types.ts`
  - 这一步先不做什么：不改页面。
  - 怎么算完成：
    1. 非隐藏内置工具全部有中英文条目；
    2. 标识、别名、回退、合并单测通过。
  - 怎么验证：
    - `pnpm --dir apps/desktop vitest run src/test/spec005-4-*.test.ts*`
  - 对应需求：`requirements.md` 需求 2、3、5
  - 对应设计：`design.md` §3.1.2、§3.2.3、§6.1、§6.3

- [x] 2.2 「工具与权限」页与导航合并
  - 状态：DONE
  - 这一步到底做什么：新建 `ToolsPermissionsSection` 替换原 `ToolsSection`，删除 `tasks` 导航项与 `TasksSection`，深链 `tasks` 指向新页，补全中英文词条。
  - 做完你能看到什么：设置里只有「工具与权限」，内置能力和插件工具都以中英文名称展示。
  - 先依赖什么：2.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 1、2、3、5
    - `design.md` §2.1、§2.3.1、§3.1.1
  - 主要改哪里：
    - `apps/desktop/src/features/settings/ToolsPermissionsSection.tsx`
    - `apps/desktop/src/features/settings/ProvidersAndToolsSection.tsx`
    - `apps/desktop/src/features/settings/settingsNavigation.ts`
    - `apps/desktop/src/features/settings/SettingsView.tsx`
    - `apps/desktop/src/i18n/zh-CN.ts`、`en-US.ts`
  - 这一步先不做什么：不改「模型」页。
  - 怎么算完成：
    1. 需求 1、2、3、5 验收项在组件测试中覆盖；
    2. 企业空间只读行为保留。
  - 怎么验证：
    - `pnpm --dir apps/desktop vitest run`
    - `pnpm --dir apps/desktop exec tsc --noEmit`
  - 对应需求：`requirements.md` 需求 1、2、3、5
  - 对应设计：`design.md` §2.1、§2.3.1、§3.1.1

- [x] 2.3 「模型」页后台帮手模型区块
  - 状态：DONE
  - 这一步到底做什么：把执行器档案编辑迁到「模型」页，改写为「后台帮手模型」，独立保存并保留工具设置。
  - 做完你能看到什么：「模型」页底部可以增删预设并保存。
  - 先依赖什么：2.1
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §2.3.2、§3.1.3
  - 主要改哪里：
    - `apps/desktop/src/features/settings/ExecutorProfilesSection.tsx`
    - `apps/desktop/src/features/settings/ModelSection.tsx`
    - `apps/desktop/src/test/spec005-3-task-settings.test.tsx`
  - 这一步先不做什么：不改档案校验规则。
  - 怎么算完成：
    1. 原 005.3 档案相关测试迁移后通过；
    2. 保存后 `graphicalAvailable` 与 `disabledToolIdentifiers` 保留。
  - 怎么验证：
    - `pnpm --dir apps/desktop vitest run`
  - 对应需求：`requirements.md` 需求 4
  - 对应设计：`design.md` §2.3.2、§3.1.3、§6.1

### 阶段检查

- [x] 2.4 前端阶段检查
  - 状态：DONE
  - 这一步到底做什么：全量前端测试、类型检查、lint。
  - 做完你能看到什么：前端无回归。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：`tasks.md`
  - 主要改哪里：阶段 2 全部文件
  - 这一步先不做什么：不扩范围。
  - 怎么算完成：
    1. Vitest 全量、`tsc --noEmit` 通过。
  - 怎么验证：
    - 上述命令
  - 完成说明：`tsc --noEmit` 通过；Vitest 逐文件全量运行，本 Spec 相关用例全部通过；剩余 5 个失败文件（`features-2-2`、`features-2-3`、`phase-3`、`phase-4`、`plugin-connections`）在 `HEAD` 干净工作树上同样失败，属既有问题，详见 `docs/20261227-验收记录.md` §4。
  - 对应需求：`requirements.md` 需求 1～5
  - 对应设计：`design.md` §7

---

## 阶段 3：实机验收与复核

- [x] 3.1 实机业务验收
  - 状态：DONE
  - 这一步到底做什么：本机真实启动服务端与桌面端界面，走完需求的主要业务链路并截图记录。
  - 做完你能看到什么：`docs/20261227-验收记录.md`。
  - 先依赖什么：1.3、2.4
  - 开始前先看：`design.md` §7.3
  - 主要改哪里：`specs/005.4-工具与权限设置合并及工具中英文名称/docs/`
  - 这一步先不做什么：不改远端调试机。
  - 怎么算完成：
    1. 内置工具开关刷新后保持、插件审批切换成功、帮手模型保存不丢工具设置；
    2. 中英文界面均无内部术语。
  - 怎么验证：
    - 实机操作 + 接口回读
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7.3

- [x] 3.2 独立 Agent 复核与整改（最多 2 轮）
  - 状态：DONE
  - 这一步到底做什么：委派独立 Agent 对照本 Spec 复核实现并整改。
  - 做完你能看到什么：`docs/20261227-复核记录.md`。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：按复核结论
  - 这一步先不做什么：不追加新需求。
  - 怎么算完成：
    1. 复核意见已逐条处理或说明。
  - 怎么验证：
    - 复核记录
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

---

## 阶段 4：个人空间智能模式（2026-12-27 追加，需求 6）

- [x] 4.1 插件中心自定义标记与一键恢复默认接口
  - 状态：DONE
  - 这一步到底做什么：`GET /api/v0/plugins` 的 `tools` 增加 `approvalCustomized`、`catalogModeCustomized`；新增 `POST /api/v0/plugins/tool-catalog/reset` 清除所有者全部审批与加载方式覆盖。
  - 做完你能看到什么：设置过的工具标记为真，调用重置后恢复默认且折叠阈值不变。
  - 先依赖什么：1.2
  - 开始前先看：
    - `requirements.md` 需求 6 / 验收 6.5、6.6
    - `design.md` §3.2.3、§3.3.3
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/lifecycle.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
    - `crates/botseat-server/src/plugins/webhooks_and_catalog.rs`
    - `crates/botseat-server/tests/spec010_plugins_server_pg.rs`
  - 这一步先不做什么：不改审批运行时规则。
  - 怎么算完成：
    1. 临时 PG17 集成测试断言标记与重置行为；
    2. `fmt`、`clippy` 通过。
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：`requirements.md` 需求 6 / 验收 6.5、6.6
  - 对应设计：`design.md` §3.2.3、§3.3.3

- [x] 4.2 「工具与权限」智能 / 自定义视图
  - 状态：DONE
  - 这一步到底做什么：个人空间顶部增加「管理方式」切换；智能模式只显示简要说明；切回智能时弹窗确认并恢复默认；企业空间保持原样。
  - 做完你能看到什么：新用户打开页面只看到三条说明，切换到自定义才出现逐项开关。
  - 先依赖什么：4.1
  - 开始前先看：
    - `requirements.md` 需求 6
    - `design.md` §2.1、§2.3.4
  - 主要改哪里：
    - `apps/desktop/src/features/settings/smartToolMode.ts`
    - `apps/desktop/src/features/settings/ToolsPermissionsSection.tsx`
    - `apps/desktop/src/lib/api-client.ts`、`demo-adapter.ts`、`types.ts`
    - `apps/desktop/src/i18n/zh-CN.ts`、`en-US.ts`
    - `apps/desktop/src/test/spec005-3-task-settings.test.tsx`、`spec005-4-tool-catalog.test.ts`
  - 这一步先不做什么：不改「模型」页。
  - 怎么算完成：
    1. 需求 6 验收项在组件测试中覆盖；
    2. `tsc --noEmit` 与相关 Vitest 通过。
  - 怎么验证：
    - `pnpm --dir apps/desktop exec tsc --noEmit`
    - `pnpm --dir apps/desktop vitest run src/test/spec005-*`
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.1、§2.3.4

- [x] 4.3 智能模式实机验收与独立复核
  - 状态：DONE
  - 这一步到底做什么：真实环境验证默认智能、切换自定义、自定义后刷新保持、切回智能恢复默认；委派独立 Agent 复核（最多 2 轮）。
  - 做完你能看到什么：`docs/20261227-验收记录.md`、`docs/20261227-复核记录.md` 追加智能模式章节。
  - 先依赖什么：4.2
  - 开始前先看：`design.md` §7.3
  - 主要改哪里：`specs/005.4-工具与权限设置合并及工具中英文名称/docs/`
  - 这一步先不做什么：不改远端调试机。
  - 怎么算完成：
    1. 上述链路通过且接口回读一致；
    2. 复核意见逐条处理或说明。
  - 怎么验证：
    - 实机操作 + 接口回读 + 复核记录
  - 对应需求：`requirements.md` 需求 6
  - 对应设计：`design.md` §2.3.4、§7.3
