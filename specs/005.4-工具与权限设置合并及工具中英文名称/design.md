# 设计文档 - 工具与权限设置合并及工具中英文名称

状态：DONE

> 需求见 [requirements.md](./requirements.md)，任务见 [tasks.md](./tasks.md)。

## 1. 概述

### 1.1 目标

- 合并「任务与执行器」「工具与审批」为「工具与权限」，执行器档案迁入「模型」页。
- 内置工具、内置插件工具全部具备中英文显示名称与一句话说明。
- 不改动 005.3 / 010 的数据契约、运行时与提示词。

### 1.2 覆盖需求

- `requirements.md` 需求 1～6、非功能需求 1～2

### 1.3 技术约束

- 前端：React + TypeScript（`apps/desktop`），i18n 词条位于 `src/i18n/zh-CN.ts` / `en-US.ts`。
- 后端：`botseat-plugins`（插件目录 locale 覆盖层）、`botseat-server`（`GET /api/v0/plugins`）。
- 数据存储：无表结构变更；任务设置仍为 `system_settings(namespace='tasks')`，插件工具审批仍为原工具目录状态。

## 2. 架构

### 2.1 页面结构

```
设置
├─ 模型（个人空间）
│   └─ …原有区块… + 「后台帮手模型」ExecutorProfilesSection（§3.1.3）
└─ 工具与权限（ToolsPermissionsSection，§3.1.1）
    ├─ 管理方式（仅个人空间）：智能（推荐）/ 自定义（§2.3.4）
    ├─ [智能] 简要说明：内置能力数量、插件工具直接使用 / 先征求同意数量、自动加载
    └─ [自定义 / 企业空间] 以下完整内容：
    ├─ 内置能力
    │   ├─ 允许操作浏览器和电脑界面（graphicalAvailable）
    │   ├─ 搜索框
    │   └─ 分组列表（可展开，组总开关 + 每工具开关）
    ├─ 插件工具（按插件分组；允许 / 每次询问 / 禁止；高级：显示加载方式）
    └─ 高级（可折叠）：按工具标识停用 + 不在列表中的已停用标识
```

### 2.2 模块职责

| 模块 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `features/settings/builtinToolCatalog.ts` | 内置工具分组与中英文显示文本、停用标识计算 | `tool_contracts.json` 工具名 | `BUILTIN_TOOL_GROUPS`、`builtinToolIdentifier()`、`isBuiltinToolBlocked()` |
| `features/settings/pluginToolDisplay.ts` | 插件工具显示文本选择与可读化回退 | `PluginToolPolicyView`、`locale` | 标题 / 副标题 / 说明 |
| `features/settings/taskSettingsMerge.ts` | 任务设置读-改-写合并 | 最新 `TaskConfiguration` + 本页字段 | PATCH 载荷 |
| `features/settings/smartToolMode.ts` | 智能模式判定：内置自定义项计数、插件工具是否自定义（含旧服务端回退） | 任务设置字段、`LazyToolEntry` | `builtinCustomCount()`、`isPluginToolCustomized()` |
| `features/settings/ToolsPermissionsSection.tsx` | 合并后页面 | `api`、`pluginTools`、`locale`、空间状态 | UI |
| `features/settings/ExecutorProfilesSection.tsx` | 后台帮手模型（由 `TasksSection` 档案部分迁移） | `api`、`locale` | UI |
| `botseat-plugins` `catalog::builtin_tool_display_text` | 读取插件 locale `tools` 段 | `pluginKey`、`toolName` | `PluginToolDisplayText` |
| `botseat-server` `plugins/lifecycle.rs` | 插件中心 `tools` 增量字段 | 就绪连接 | JSON |

### 2.3 关键流程

#### 2.3.1 「工具与权限」保存内置能力（需求 1.3、1.4、2.3）

1. 用户切换开关 → 本地乐观更新。
2. 串行队列中执行：`GET /api/server-settings/tasks` 取最新配置 → 用本页的 `graphicalAvailable`、`disabledToolIdentifiers` 覆盖 → 原样保留 `executorProfiles`、`defaultExecutorProfile`（企业空间发送 `executorProfiles: []` 且不带默认档案，与原页面一致）→ `PATCH`。
3. 成功：以返回值刷新本地状态并显示「已保存，从下一条消息开始生效」；失败：回滚到保存前状态并显示错误。

#### 2.3.2 「模型」页保存后台帮手模型（需求 4.2）

1. 用户在本地编辑预设，点击「保存」。
2. `GET` 最新配置 → 用本区块的 `executorProfiles`、`defaultExecutorProfile` 覆盖 → 保留 `graphicalAvailable`、`disabledToolIdentifiers` → `PATCH`。

#### 2.3.3 插件工具显示文本下发（需求 3.1～3.3）

1. `builtin_plugin_catalog()` 不变；新增 `builtin_tool_display_text(plugin_key, tool_name)`，从 `BUILTIN_LOCALE_FILES` 中解析每个 locale 文件的 `tools` 段（`OnceLock` 缓存）。
2. `plugin_center` 构建 `tools_list` 时，为每个工具附加 `pluginKey`、`toolName`、`pluginName`、`title`、`summary`、`risk`。
3. 前端优先使用 `title`/`summary`，缺失时回退到 `toolName` 可读化与 `description`。

#### 2.3.4 智能模式与自定义模式（需求 6）

1. 视图 = 企业空间固定为「自定义」；个人空间：任务设置读取中 → 「读取中」占位且禁用「智能」；读取失败 → 自定义；存在自定义项 → 自定义（不受手动选择影响，保证智能说明属实）；否则 → 用户本次的手动选择，默认智能。
2. 自定义项 = 内置能力 `builtinCustomCount(fields) > 0`（按页面展示口径计数：被禁止的目录开关数（别名合并）+ 高级区额外标识数 + 图形化关闭）或任一插件工具 `isPluginToolCustomized`（优先使用服务端 `approvalCustomized` / `catalogModeCustomized`，缺失时与默认规则比较，WhatsApp 写入工具默认允许）。
3. 智能 → 自定义：仅切换视图。
4. 自定义 → 智能：无自定义项时直接切换；否则弹窗显示两类计数，确认后清除手动选择（视图回到按状态推导），并行执行：内置能力按 §2.3.1 保存 `SMART_TOOL_FIELDS`；`POST /api/v0/plugins/tool-catalog/reset` 后以返回的插件中心快照刷新。两者都成功后推导结果自然变为「智能」；任一失败则自定义项仍在，页面停留在自定义并显示错误。

## 3. 组件和接口

### 3.1 核心组件

#### 3.1.1 `ToolsPermissionsSection`

覆盖需求：1、2、3、5

- 加载：`api.getTaskSettings()`（内置能力）+ 父组件传入的 `pluginTools`（插件工具，沿用 `SettingsView` 已加载的插件中心快照）。
- 内置工具行：`Switch` 开=允许；标题使用当前语言，中文界面副标题显示英文标题；第三行为原始工具名（等宽）与说明。
- 分组头：组名、`已允许 x / y`、组总开关、展开箭头；默认全部折叠，搜索命中时展开。
- 插件工具行：标题、副标题、`pluginKey:toolName`、说明、风险徽标；审批 `SegmentedControl`（允许 / 每次询问 / 禁止）；「显示加载方式」开启后追加（自动 / 常驻 / 按需）。
- 高级折叠区：大写标识输入（校验 `^[A-Z][A-Z0-9_]{0,63}$`），并列出不属于内置目录的已停用标识（可移除）。

#### 3.1.2 `builtinToolCatalog.ts`

- `BUILTIN_TOOL_GROUPS: BuiltinToolGroup[]`，每组 `{ id, zh, en, enterpriseOnly?, tools: BuiltinToolEntry[] }`。
- `BuiltinToolEntry = { name, zh: { title, summary }, en: { title, summary } }`。
- `HIDDEN_BUILTIN_TOOLS = ["CallTool", "FindTools", "SendToUser", "AwaitShell"]`。
- `builtinToolIdentifier(name)` 复刻 `canonical_tool_identifier`；`builtinToolAliases(name)` 额外给出 `camel_to_screaming_snake` 结果；`isBuiltinToolBlocked(name, disabled)` 任一命中即视为停用；`setBuiltinToolBlocked(name, blocked, disabled)` 开启时移除全部别名。

#### 3.1.3 `ExecutorProfilesSection`

- 由 `TasksSection` 的档案部分迁移：校验规则、模型加载逻辑不变；新增独立「保存」按钮与 §2.3.2 合并保存。
- 思考强度选项使用本地化标签。
- 思考强度只列出所选模型 `reasoningLevels` 支持的档位（未知则全部、空数组则只有 `off`），切换模型时把草稿档位修正为可用值，避免服务端以「模型不支持该思考强度」拒绝保存（实机验收中发现）。

### 3.2 数据结构

#### 3.2.1 插件 locale 文件 `tools` 段

```json
{
  "setup": { "...": "原有内容不变" },
  "tools": {
    "send_text": { "title": "发送文字消息", "description": "以该 WhatsApp 账号向指定联系人发送文字。" }
  }
}
```

- `en.json` 与 `zh-CN.json` 均需提供；`setup` 段对无配置项插件可省略。
- 无插件目录的内置插件（`notion`、`openstreetmap`、`wechat`）新建 `plugins/<key>/locales/{en,zh-CN}.json` 并注册到 `locales.rs`。

#### 3.2.2 `PluginToolDisplayText`（Rust，`botseat-plugins::manifest`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `title` | `PluginLocalizedText` | 是 | `{ en, zhCn }` |
| `description` | `Option<PluginLocalizedText>` | 否 | `{ en, zhCn }` |

#### 3.2.3 `PluginToolPolicyView` 增量（前端 `lib/types.ts`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `pluginKey` | `string` | 否 | 插件键 |
| `toolName` | `string` | 否 | 裸工具名 |
| `pluginName` | `{ en: string; zhCn?: string } \| null` | 否 | 插件本地化名称 |
| `title` | `{ en: string; zhCn?: string } \| null` | 否 | 工具显示标题 |
| `summary` | `{ en: string; zhCn?: string } \| null` | 否 | 工具显示说明 |
| `description` | `string \| null` | 否 | 工具自带说明（回退用） |
| `risk` | `"read" \| "write" \| "destructive"` | 否 | 风险等级 |
| `approvalCustomized` | `boolean` | 否 | 所有者存储了非 `default` 的审批选择（需求 6.6） |
| `catalogModeCustomized` | `boolean` | 否 | 所有者存储了非 `auto` 的加载方式（需求 6.6） |

### 3.3 接口契约

#### 3.3.1 `GET /api/v0/plugins`（增量字段）

- 类型：HTTP
- 输出：`tools[]` 每项在原 `name/source/access/catalogMode/approval` 基础上新增 §3.2.3 字段；旧客户端忽略新字段即可。
- 错误：不变。

#### 3.3.2 `GET/PATCH /api/server-settings/tasks`

- 不变，前端改为读-改-写（§2.3.1、§2.3.2）。

#### 3.3.3 `POST /api/v0/plugins/tool-catalog/reset`（新增，需求 6.5）

- 类型：HTTP，无请求体；权限与 `PUT .../permission` 相同（`ConfigureConnection`）。
- 行为：清空当前所有者在 `system_settings(namespace='tool_catalog')` 中的 `permissions` 与 `lazyCatalog.pinOverrides`，保留 `threshold` 等其它字段；其余所有者不受影响。
- 输出：`{ "ok": true }`；前端随后重新读取插件中心。

## 4. 数据与状态模型

### 4.1 数据关系

- 内置工具开关 ⇄ `disabledToolIdentifiers` 中的内置标识；不在目录中的标识只在「高级」中展示。
- 插件工具审批「禁止」与全局停用标识是两套独立存储，互不覆盖（沿用现状）。

### 4.2 状态流转

| 状态 | 含义 | 进入条件 | 退出条件 |
| --- | --- | --- | --- |
| `idle` | 无保存进行中 | 初始 / 保存结束 | 切换开关 |
| `saving` | 串行保存中 | 切换开关 | PATCH 返回 |
| `error` | 保存失败已回滚 | PATCH 失败 | 下一次切换 |

## 5. 错误处理

### 5.1 错误类型

- `invalid_task_settings`（400）：标识格式或数量超限，提示服务端消息并回滚。
- 执行器档案校验失败（400，服务商/模型不可用）：在「模型」页区块内显示。
- `enterprise_model_managed_by_hub`（403）：企业空间不应出现，出现时按失败处理。

### 5.2 处理策略

1. 输入验证错误：前端先校验工具标识与档案字段，服务端错误原文展示。
2. 外部依赖错误：插件中心加载失败时显示空状态，不阻断内置能力区块。

## 6. 正确性属性

### 6.1 属性 1：跨页面保存不互相覆盖

*对于任何* 在「工具与权限」页的保存，`executorProfiles` 与 `defaultExecutorProfile` 都应与保存前服务端值一致；反之「模型」页保存后 `graphicalAvailable` 与 `disabledToolIdentifiers` 一致。

**验证需求：** 1.3、4.2

### 6.2 属性 2：显示文本不进入模型上下文

*对于任何* 插件工具，发送给模型的 `DiscoveredMcpTool.description` 与引入本规格前字节一致。

**验证需求：** 非功能需求 1

### 6.3 属性 3：目录完整

*对于任何* `tool_contracts.json` 中非隐藏工具，前端目录都存在中英文条目；*对于任何* 内置插件 Bot 可见工具，locale `tools` 段都存在中英文条目。

**验证需求：** 2.2、3.2、5.3、非功能需求 2

## 7. 测试策略

### 7.1 单元测试

- `botseat-plugins`：locale `tools` 覆盖率、无陈旧条目、中文含汉字；`builtin_tool_display_text` 读取正确；`builtin_connector_tools` 描述不变。
- 前端：`builtinToolCatalog` 标识/别名/完整性（读取 `tool_contracts.json`）；`pluginToolDisplay` 回退；`taskSettingsMerge` 字段保留；`smartToolMode` 计数与旧服务端回退。

### 7.2 集成测试

- `botseat-server` `spec010_plugins_server_pg`（临时 PG17）：插件中心 `tools` 含 `title`、`summary`、`pluginName`、`risk`；设置审批 / 加载方式后 `approvalCustomized` / `catalogModeCustomized` 为真，调用重置接口后恢复为假且折叠阈值保留。
- 前端组件测试（智能模式）：无自定义时默认智能且只显示简要说明；有自定义时默认自定义，切回智能弹窗计数正确，确认后内置能力恢复且保留档案、调用重置接口；企业空间无切换。
- 前端组件测试：导航无 `tasks`；内置工具开关触发 PATCH 且保留档案；插件审批切换；「模型」页档案保存保留停用列表；企业空间只读。

### 7.3 端到端测试

- 本机启动 BotSeat Server + 桌面端（Web 调试），在真实界面中完成：切换内置工具 → 刷新保持；切换插件审批；保存帮手模型 → 工具开关不丢失；中英文界面截图核对。

### 7.4 验证映射

| 需求 | 设计章节 | 验证方式 |
| --- | --- | --- |
| 需求 1 | §2.1、§2.3.1、§3.1.1 | 前端组件测试 + 实机 |
| 需求 2 | §3.1.1、§3.1.2 | 目录完整性测试 + 组件测试 + 实机 |
| 需求 3 | §2.3.3、§3.2、§3.3.1 | Rust 单测 + PG17 集成测试 + 组件测试 + 实机 |
| 需求 4 | §2.3.2、§3.1.3 | 组件测试 + 实机 |
| 需求 5 | §3.1 | i18n 键类型检查 + 实机双语截图 |
| 需求 6 | §2.1、§2.3.4、§3.3.3 | PG17 集成测试 + 组件测试 + 实机 |
| 非功能 1 | §6.2 | Rust 单测 |
| 非功能 2 | §6.3 | Rust 单测 |

## 8. 风险与待确认项

### 8.1 风险

- 个人空间保存任务设置时服务端会重新校验全部执行器档案；若某档案的服务商已断开，「工具与权限」页保存也会失败（与原合并页面行为一致），错误信息会原样展示。
- 远程 HTTP MCP（`github`、`notion`）与动态发现插件（`t3-code`、`dingtalk-workspace`）的真实工具列表可能多于 manifest 声明，超出部分走回退显示。

### 8.2 待确认项

- 无。
