# 需求文档 - 工具与权限设置合并及工具中英文名称

状态：DONE

> 设计见 [design.md](./design.md)，任务见 [tasks.md](./tasks.md)。前置规格：[005.3 需求文档](../005.3-任务执行器档案与全局工具停用/requirements.md)。

## 简介

当前设置中存在两个与「机器人能力」相关的页面：

- 「任务与执行器」（Spec 005.3）：执行器模型档案、图形化子代理开关、全局停用工具（需手输大写标识，快捷按钮点击即停用且无状态说明）；
- 「工具与审批」（Spec 010 需求 9）：仅列出已连接插件的工具，以 `plugin:tool_name` 原始标识展示，提供 `Auto/Pin/Lazy` 与 `Allow/Ask/Block` 两组英文分段控件。

痛点：两页职责重叠、术语晦涩、工具名称只有英文内部标识，普通用户无法判断每个开关的作用。本规格将两页合并为「工具与权限」，执行器档案迁入「模型」页，并为所有内置工具与内置插件工具补齐中英文名称与说明。

## 术语表

- **System**：BotSeat 桌面端 / 托管 Web 设置界面（`apps/desktop`）与插件中心接口（`botseat-server`、`botseat-plugins`）。
- **内置工具**：`crates/botseat-core/assets/tool_contracts.json` 中的平台工具（如 `Shell`、`WebSearch`、`browser_click`）。
- **插件工具**：已就绪插件连接暴露给 Bot 的工具，标识为 `<pluginKey>:<toolName>`。
- **工具停用标识**：005.3 定义的 `disabledToolIdentifiers` 元素，内置工具标识 = `canonical_tool_identifier(name)`（大写、非字母数字替换为 `_`，`Computer` 特例为 `OPENAI_COMPUTER_USE`）。
- **工具显示文本**：仅用于设置页展示的中英文标题与一句话说明，不进入任何模型上下文。
- **后台帮手**：005.3 中的 `executor` / `knowledgeWork` 子代理，对用户统一称为「后台帮手」。

## 范围说明

### In Scope

- 设置导航删除「任务与执行器」，「工具与审批」更名为「工具与权限」；旧深链 `tasks` 跳转到新页面。
- 「工具与权限」页：内置能力（图形化开关 + 按分组展示的内置工具开关）、插件工具（按插件分组，允许 / 每次询问 / 禁止，加载方式收进高级选项）、高级（按标识停用）。
- 「模型」页新增「后台帮手模型」区块，承接执行器档案的增删改与默认档案。
- 内置工具前端中英文目录；内置插件工具通过插件目录 `locales/*.json` 的 `tools` 段提供中英文显示文本，并由 `GET /api/v0/plugins` 下发。
- 新页面与迁移区块的全部 `zh-CN` / `en-US` 文案。

### Out of Scope

- 不修改 `TaskConfiguration` 契约、`PATCH /api/server-settings/tasks` 语义、停用匹配规则与 Epoch 生效机制（沿用 005.3）。
- 不修改插件工具审批 / 加载方式接口语义（沿用 Spec 010）；仅为智能模式（需求 6）增加只读的「是否自定义」标记与一键恢复默认接口。
- 不修改任何工具契约 `description`、提示词或顶层 `tools`。
- 不为第三方 MCP / OpenAPI / 托管目录工具做机器翻译。
- 不修改 `apps/mobile/**`。

## 需求

### 需求 1：合并设置入口

**用户故事：** 作为普通用户，我希望在一个页面里管理「机器人能做什么」，以便不用在两个名字晦涩的页面之间来回找。

#### 验收标准

1. WHEN 打开设置 THEN System SHALL 不再显示「任务与执行器」导航项，且「工具与审批」导航项显示为「工具与权限」/「Tools & Permissions」（个人与企业空间一致）。
2. WHEN 通过深链 `section=tasks` 或 `section=tools` 打开设置 THEN System SHALL 定位到「工具与权限」页。
3. WHEN 在「工具与权限」页修改图形化开关或内置工具开关 THEN System SHALL 立即保存（无需单独保存按钮），并在保存时保留服务端已有的其它任务设置字段（执行器档案、默认档案）不被覆盖。
4. WHEN 保存失败 THEN System SHALL 回滚该开关的显示状态并提示失败原因。
5. WHEN 处于企业空间暂停状态（`enterprisePaused`）或企业只读场景 THEN System SHALL 禁用所有可写控件，行为与原页面一致。

### 需求 2：内置能力以中英文开关呈现

**用户故事：** 作为普通用户，我希望看到每个内置能力的中文名称和用途并用开关控制，以便明白关掉它会影响什么。

#### 验收标准

1. WHEN 查看「内置能力」区块 THEN System SHALL 显示「允许操作浏览器和电脑界面」开关（对应 `graphicalAvailable`），并用一句话说明其作用与关闭后果。
2. WHEN 查看内置工具列表 THEN System SHALL 按用途分组（如 文件与命令、网络、浏览器、屏幕与电脑、帮手与协作 等）展示，每组显示「已允许 x / y」并可展开；每个工具显示当前语言标题、中文界面下附英文名称、工具原始名称与一句话说明，开关开启表示允许。
3. WHEN 切换某个工具开关 THEN System SHALL 将其停用标识（`canonical_tool_identifier`）加入或移出 `disabledToolIdentifiers`；WHEN 已保存列表中存在该工具的蛇形别名（如 `WEB_SEARCH`）THEN System SHALL 同样识别为已停用，开启时一并移除。
4. WHEN 切换分组总开关 THEN System SHALL 一次性允许或禁止组内全部工具。
5. WHEN 在搜索框输入关键字 THEN System SHALL 按中文标题、英文标题或工具原始名称过滤并自动展开命中分组。
6. WHEN 非企业空间 THEN System SHALL 不展示「企业」分组；系统机制工具（`CallTool`、`FindTools`、`SendToUser`、随 `Shell` 联动的 `AwaitShell`）不在列表中展示，但仍可在高级选项中按标识停用。
7. WHEN 禁用「把任务交给帮手」（`Task`）THEN System SHALL 在该行说明关闭后机器人不能再把任务交给后台帮手。

### 需求 3：插件工具中英文名称与审批

**用户故事：** 作为普通用户，我希望插件工具显示中文名称、所属插件与用途，并用中文选项设置是否需要我批准。

#### 验收标准

1. WHEN `GET /api/v0/plugins` 返回 `tools` THEN System SHALL 在每项中额外提供 `pluginKey`、`toolName`、`pluginName`（`{en, zhCn}`，可空）、`title`（`{en, zhCn}`，可空）、`summary`（`{en, zhCn}`，可空）、`risk`（`read`/`write`/`destructive`），原有字段保持不变。
2. WHEN 工具属于内置插件且为 Bot 可见工具 THEN System SHALL 从插件目录 `locales/en.json`、`locales/zh-CN.json` 的 `tools.<toolName>` 读取 `title` 与 `description` 作为显示文本；所有 165 个内置插件 Bot 可见工具都必须有非空中英文标题与说明，且中文必须包含汉字。
3. WHEN 工具没有显示文本（第三方或动态发现工具）THEN System SHALL 回退为可读化名称（`send_text` → `Send text`，`SearchEmailThreads` → `Search email threads`）与工具自带英文说明。
4. WHEN 查看「插件工具」区块 THEN System SHALL 按插件分组（显示插件本地化名称与工具数量），每行显示标题、中文界面附英文名称、原始标识、说明，以及「只读 / 会修改 / 高风险」标记。
5. WHEN 设置审批 THEN System SHALL 提供「允许 / 每次询问 / 禁止」三档（英文 `Allow / Ask / Block`），调用原审批接口。
6. WHEN 打开「显示加载方式」高级开关 THEN System SHALL 在每行额外显示「自动 / 常驻 / 按需」（英文 `Auto / Always loaded / On demand`）并说明含义与折叠阈值；默认隐藏。
7. WHEN 没有任何已连接插件工具 THEN System SHALL 显示空状态说明，而不是整页不渲染。
8. WHEN 企业空间 THEN System SHALL 以只读标记展示审批与加载方式（沿用原只读行为与提示）。

### 需求 4：后台帮手模型迁入「模型」页

**用户故事：** 作为个人空间用户，我希望在「模型」页统一管理主模型与后台帮手使用的模型，并看懂它的用途。

#### 验收标准

1. WHEN 打开个人空间「模型」页 THEN System SHALL 显示「后台帮手模型」区块，用一句话解释：机器人把较大的任务拆给后台帮手时，帮手默认使用与主机器人相同的模型，可添加预设让机器人按说明自动挑选。
2. WHEN 增删改预设、设置默认预设并点击「保存」THEN System SHALL 以原 005.3 校验规则保存，且保存时保留服务端已有的 `graphicalAvailable` 与 `disabledToolIdentifiers`。
3. WHEN 选择思考强度 THEN System SHALL 显示本地化名称（关闭 / 极少 / 低 / 中 / 高 / 很高 / 最高），且只提供所选模型支持的档位（与主模型选择一致：模型未声明档位时提供全部，声明为空时只提供「关闭」）；切换模型后自动改为该模型支持的档位。
4. WHEN 企业空间 THEN System SHALL 不显示该区块（「模型」页本身在企业空间不挂载）。

### 需求 5：文案完整双语且无内部术语

**用户故事：** 作为中文或英文用户，我希望页面每一处文字都是我的语言、用日常说法表达。

#### 验收标准

1. WHEN 界面语言为 `zh-CN` 或 `en-US` THEN System SHALL 使新页面与迁移区块的所有标题、说明、按钮、空状态、错误提示均来自对应语言词条（工具原始标识与插件品牌名除外）。
2. WHEN 展示生效时机 THEN System SHALL 使用「保存后从下一条消息开始生效」，不出现 Epoch、子代理、执行器、`computerUse`、`LazyToolCatalog` 等术语。
3. WHEN 新增内置工具契约 THEN System SHALL 通过前端目录完整性测试发现缺失的中英文条目（测试读取 `tool_contracts.json` 比对）。

### 需求 6：个人空间智能模式（简化视图）

**用户故事：** 作为个人空间的普通用户，我希望默认由系统管理工具权限、常用能力直接可用，只在需要时才看到逐项开关，以免一上来就面对复杂的权限设置。

> 2026-12-27 追加。智能模式即「全部使用服务端默认值」：内置能力全部允许（`graphicalAvailable = true`、`disabledToolIdentifiers = []`），插件工具审批为默认（只读 = 允许、写入 = 每次询问，WhatsApp 写入工具例外为允许，沿用 Spec 010 默认规则）、加载方式为自动。

#### 验收标准

1. WHEN 个人空间打开「工具与权限」THEN System SHALL 在顶部显示「管理方式」切换：「智能（推荐）」/「自定义」（英文 `Smart (recommended)` / `Custom`）。
2. WHEN 当前没有任何自定义设置 THEN System SHALL 默认处于智能模式，只显示一段简要说明：可用的内置能力数量（含浏览器和电脑操作）、已连接插件工具中可直接使用与需先征求同意的数量（无插件时说明默认规则）、工具按需自动加载，以及「需要单独调整请切换到自定义」的提示；不显示搜索框、分组开关、插件工具列表与高级区。
3. WHEN 存在自定义设置（内置能力有停用项或关闭了图形化开关，或任一插件工具存储了非默认的审批 / 加载方式）THEN System SHALL 处于自定义模式，显示原完整页面；智能说明只在确认没有自定义设置时显示，保证其内容属实。
3a. WHEN 任务设置尚在读取 THEN System SHALL 显示「正在读取当前设置…」并暂时禁用「智能」选项；读取失败时停留在自定义模式并显示错误与重试。插件中心不可用时，智能说明省略插件一条。
4. WHEN 用户从智能切换到自定义 THEN System SHALL 立即显示完整页面，不修改任何设置。
5. WHEN 用户从自定义切换到智能且存在自定义设置 THEN System SHALL 先弹窗说明将恢复为默认的内置能力设置数与插件工具设置数；确认后把内置能力恢复为全部允许（保留执行器档案），并通过一次请求清除全部插件工具的审批与加载方式覆盖（保留折叠阈值）；任一保存失败时保持自定义模式并提示原因。无自定义设置时直接切换，不弹窗。
6. WHEN `GET /api/v0/plugins` 返回 `tools` THEN System SHALL 在每项中额外提供 `approvalCustomized`、`catalogModeCustomized`（布尔值，表示所有者是否存储了非默认选择）；旧服务端缺少该字段时前端按默认规则（含 WhatsApp 例外）比较推断。
8. WHEN 展示智能模式文案 THEN System SHALL 不作超出实际的断言：已连接插件时按实际审批结果计数（全部可直接使用或全部需同意时使用整句表述），无插件时与模式说明使用「多数会修改内容的工具会先征求你同意」等不绝对的表述；恢复弹窗只列出非零的计数。
7. WHEN 企业空间 THEN System SHALL 不显示「管理方式」切换，保持原完整（部分只读）页面。

## 非功能需求

### 非功能需求 1：提示词缓存稳定

1. WHEN 新增工具显示文本 THEN System SHALL 不改变任何发送给模型的工具名称、说明、Schema 或系统提示词字节。

### 非功能需求 2：可维护性

1. WHEN 新增内置插件工具 THEN System SHALL 由 `botseat-plugins` 单元测试强制要求补齐 `locales` 中英文 `tools` 条目，且禁止存在指向不存在工具的陈旧条目。

## 成功定义

- 设置导航只剩「工具与权限」一个能力相关页面，执行器档案出现在「模型」页。
- 118 个内置工具中面向用户的全部工具、165 个内置插件 Bot 可见工具均有中英文名称与说明。
- 真实运行的桌面端中完成：切换内置工具开关后刷新仍保持、插件工具审批切换成功、帮手模型预设保存后工具开关不丢失。
- 个人空间默认以智能模式呈现简化说明；切换到自定义可逐项调整，切回智能可一键恢复默认。
