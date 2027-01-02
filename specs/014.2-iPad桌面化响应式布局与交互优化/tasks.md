# 任务清单 - iPad 桌面化响应式布局与交互优化（人话版）

状态：Draft（待评审）

## 这份文档是干什么的

把 Spec 014.2 拆成可按序推进、每步都有明确产物和验证手段的施工单，确保：

- 手机端零破坏，先把响应式地基打稳；
- 再搭出桌面同款的可收起三栏工作区；
- 再把 iPad 触控、弹层、宽屏子模块和外接键盘快捷键打磨到位；
- 最后通过自动化测试、iPad 实机/模拟器端到端验收以及独立 Agent 复核闭环。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：

- 只有 `状态：DONE` 的任务才能勾选成 `[x]`
- 每做完一个任务，必须立刻更新这里的状态与勾选框

---

## 阶段 1：响应式断点地基与状态控制器

- [x] 1.1 建立宽度驱动的响应式布局体系（`ResponsiveScope` 与度量契约）
  - 状态：DONE
  - 这一步到底做什么：新建响应式断点与尺寸计算工具，按实时逻辑宽度划分 `compact`（`< 768`）、`medium`（`768–1023`）和 `expanded`（`>= 1024`），并算出左侧栏宽度、右侧栏是否停靠（剩余宽度 `>= 560pt`）、阅读列最大宽度和弹层最大宽度。
  - 做完你能看到什么：任何页面都能通过 `ResponsiveScope.of(context)` 一行代码拿到当前是不是平板模式、该停靠还是浮层，以及对应间距和最大宽度。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 1、需求 3
    - `design.md` §2.1「响应式布局断点与壳层结构」
  - 主要改哪里：
    - `apps/mobile/lib/design_system/responsive_layout.dart`（新建）
    - `apps/mobile/lib/design_system/design_system.dart`（导出新文件）
    - `apps/mobile/lib/main.dart`（在根 `AppDesignHost` 内挂载 `ResponsiveScope`）
  - 这一步先不做什么：先不改具体业务页面的布局，也不改路由跳转。
  - 怎么验证：新增单元测试覆盖 `390`、`768`、`1024`、`1194`、`1366` 五种典型宽度及左右栏开关组合，运行 `flutter test test/design_system/responsive_layout_test.dart` 通过。

- [x] 1.2 实现平板工作区状态控制器（`TabletShellController`）与跨断点状态同步
  - 状态：DONE
  - 这一步到底做什么：新建 `TabletShellController` 统一托管当前选中的板块（对话/目标/设置/插件）、当前会话 ID、左右侧栏展开状态以及右侧栏内部的下钻页面栈，并在手机单栏与平板多栏之间切换时自动同步，确保拖拽分屏或旋转屏幕时不丢当前会话与输入草稿。
  - 做完你能看到什么：在测试里模拟窗口从 `1194pt` 缩到 `390pt` 再拉回 `1194pt`，当前打开的会话和输入框草稿都稳稳留在原地。
  - 先依赖什么：1.1
  - 开始前先看：
    - `requirements.md` 需求 1
    - `design.md` §2.2「模块职责」、§2.3.1「Compact ↔ Tablet 无状态丢失切换流程」
  - 主要改哪里：
    - `apps/mobile/lib/features/tablet/tablet_shell_controller.dart`（新建）
    - `apps/mobile/lib/main.dart`（托管控制器生命周期并与深链联动）
    - `apps/mobile/lib/router/app_router.dart`（同步活跃会话与板块路由）
  - 这一步先不做什么：先不渲染三栏视觉 UI。
  - 怎么验证：编写 `test/features/tablet_shell_controller_test.dart` 验证板块切换、会话切换自动联动右侧栏刷新、深链定位与紧凑/宽屏状态往返保持。

---

## 阶段 2：桌面化三栏主壳层与可收起左右侧栏

- [x] 2.1 打造对标桌面端的可收起左侧栏（`TabletSidebarPane`）
  - 状态：DONE
  - 这一步到底做什么：复用现有会话目录与侧边栏数据源，实现桌面风格的左侧栏：顶部折叠按钮 + 搜索/目标（带待办红点）/新建按钮，中部置顶机器人网格 + 可折叠分组列表（含选中高亮态与悬停态），底部账号/空间胶囊 + 活跃任务脉冲 + 插件入口；同时严格保留企业空间断连提示与受限项隐藏逻辑。
  - 做完你能看到什么：在 iPad 宽度下左侧呈现出和桌面端几乎一致的清爽会话侧边栏，点任意会话高亮切换，点左上角按钮可平滑收起并在主画布左上角留出展开胶囊。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 2
    - `design.md` §3.2「左侧栏详细布局」
    - `apps/desktop/src/app/WorkspaceShell.tsx` L2150–L2350
    - `apps/mobile/lib/features/directory/directory_screen.dart`
  - 主要改哪里：
    - `apps/mobile/lib/features/tablet/tablet_sidebar_pane.dart`（新建）
    - `apps/mobile/lib/features/directory/directory_screen.dart`（抽离可复用的置顶/分组行与业务操作，避免重复代码）
  - 这一步先不做什么：先不做右键/长按锚点菜单（留到 3.1 统一接入）。
  - 怎么验证：Widget 测试验证置顶/分组渲染、点击切换会话、折叠/展开动画、企业空间隐藏模型入口与断连提示。

- [x] 2.2 改造对话页支持壳层嵌入与居中限宽阅读流
  - 状态：DONE
  - 这一步到底做什么：为 `ChatScreen` 增加 `embeddedInShell` 等可选参数：平板模式下隐藏手机返回按钮、在顶栏右侧显示右侧详情栏切换开关、点击对话标题/头像联动展开右侧详情栏、左侧栏收起时预留左上角展开按钮位置，并将消息流与底部输入胶囊居中限宽到 `780pt`，同时按平板宽度适度放宽图片/附件/卡片最大宽度。
  - 做完你能看到什么：在 iPad 横屏聊天时文字不再横跨 1300pt，阅读和打字像桌面端一样居中舒服，图片与富卡片展示更大气，而且不影响 iPhone 现有样式。
  - 先依赖什么：1.1、1.2
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §3.1「壳层视觉与主画布比例」、§3.3「右侧详情栏与既有页面嵌入改造」、§3.5「聊天富媒体与附件」
  - 主要改哪里：
    - `apps/mobile/lib/features/chat/chat_screen.dart`
    - `apps/mobile/lib/features/chat/chat_composer.dart`
    - `apps/mobile/lib/features/chat/chat_attachments.dart`
    - `apps/mobile/lib/features/chat/message_blocks.dart`
  - 这一步先不做什么：先不改硬件键盘 Enter 发送逻辑（留到 4.2 集中处理并做 IME 专项测试）。
  - 怎么验证：Widget 测试验证平板嵌入态居中限宽与顶栏右侧详情开关，且手机宽度（`390×844`）既有聊天测试全部通过。

- [x] 2.3 实现可收起右侧详情栏（`TabletInspectorPane`）与停靠/浮层智能切换
  - 状态：DONE
  - 这一步到底做什么：打造右侧可收起上下文详情栏，按当前会话类型嵌入 `BotDetailsScreen`（单聊）或 `ConversationProfileScreen`（群聊），支持栏内下钻至机器人记忆、机器人设置、机器人资料库与运行详情；通过单一 `GlobalKey` 挂载，在剩余主画布 `>= 560pt` 时停靠并排，`< 560pt` 时自动以右边缘浮层抽屉覆盖，切换时不重复创建 VNC 预览或轮询定时器。
  - 做完你能看到什么：在 iPad 11″/13″ 横屏点右上角详情按钮，机器人云电脑预览、活动日志和资料库在右侧优雅滑出并排显示；转到竖屏或窄分屏时自动变为右侧浮层抽屉，不挤压聊天内容；关闭后彻底释放轮询。
  - 先依赖什么：1.2、2.2
  - 开始前先看：
    - `requirements.md` 需求 3
    - `design.md` §2.3.2「右侧详情栏单实例停靠/浮层无缝切换流程」、§3.3「右侧详情栏与既有页面嵌入改造」
  - 主要改哪里：
    - `apps/mobile/lib/features/tablet/tablet_inspector_pane.dart`（新建）
    - `apps/mobile/lib/features/bot_details/bot_details_screen.dart`
    - `apps/mobile/lib/features/conversation/conversation_profile_screen.dart`
    - `apps/mobile/lib/features/bot_details/bot_memory_and_library_screens.dart`
    - `apps/mobile/lib/features/bot_details/bot_settings_screen.dart`
    - `apps/mobile/lib/features/bot_details/bot_run_detail_screen.dart`
  - 这一步先不做什么：全屏云电脑控制（`BotComputerViewerScreen`）仍走全屏路由，不塞进窄栏内硬挤。
  - 怎么验证：Widget 测试验证单聊/群聊右侧栏切换、栏内下钻返回、停靠↔浮层切换保持同一 State 实例，以及关闭后清理定时器。

- [x] 2.4 组装 `TabletWorkspaceShell` 并接入根路由与玻璃预算守卫
  - 状态：DONE
  - 这一步到底做什么：将左侧栏、悬浮圆角主画布（`12pt` 圆角 + `6pt` 外边距）与右侧详情栏组装为 `TabletWorkspaceShell`，在根路由按 `ViewportClass` 自动在手机 `DirectoryScreen` 与平板 `TabletWorkspaceShell` 间切换，并确保整个三栏壳层共享单个 `GlassBudgetScope` 且实时模糊面 `≤ 3`。
  - 做完你能看到什么：在 iPad 窗口打开 App 直接看到完整的桌面化三栏工作区，缩小窗口到手机宽度瞬间切回原手机单栏体验，Debug 模式下不报玻璃预算超标。
  - 先依赖什么：2.1、2.2、2.3
  - 开始前先看：
    - `requirements.md` 需求 1、需求 6（验收标准 4）
    - `design.md` §2.1、§4「液态玻璃渲染预算与性能守卫」
  - 主要改哪里：
    - `apps/mobile/lib/features/tablet/tablet_workspace_shell.dart`（新建）
    - `apps/mobile/lib/router/app_router.dart`
    - `apps/mobile/lib/main.dart`
  - 这一步先不做什么：暂不做目标/设置/插件的宽屏内部重排（留到阶段 3）。
  - 怎么验证：编写 `test/features/tablet_workspace_shell_test.dart` 验证三栏全开时 `GlassBudgetRegistry.activeCount <= 3`、空会话占位态、选会话与收起左右栏全流程。

---

## 阶段 3：iPad 触控优化与全模块宽屏适配

- [x] 3.1 优化 iPad 触控手势、锚点气泡菜单、居中限宽弹层与软键盘防抖
  - 状态：DONE
  - 这一步到底做什么：
    1. 在 `TabletWorkspaceShell` 加入左/右边缘滑出与栏内轻扫收起手势，同时在平板态禁用手机全屏 `SymmetricDrawerHost` 避免手势打架；
    2. 升级 `showLiquidGlassSheet`，在 `width >= 768` 时渲染为居中限宽浮动卡片（`maxWidth: 560pt`，四角圆角、键盘避让）；
    3. 新增 `showAnchoredGlassMenu` 锚点弹出菜单，并接入侧栏会话行与消息气泡长按/右键操作，所有触控热区保证 `>= 44×44pt`；
    4. 隔离 `viewInsets.bottom`，确保呼出 iPad 软键盘或浮动小键盘时左侧栏不抖动。
  - 做完你能看到什么：手指从 iPad 左右边缘一滑就能呼出/收起侧栏；长按会话或点附件菜单不再拉出一整条横跨屏幕的大抽屉，而是精致地停在手指旁或屏幕中央。
  - 先依赖什么：2.4
  - 开始前先看：
    - `requirements.md` 需求 4
    - `design.md` §3.4「iPad 触控与手势优化设计」
  - 主要改哪里：
    - `apps/mobile/lib/design_system/liquid_glass_sheet.dart`
    - `apps/mobile/lib/features/tablet/tablet_popover_menu.dart`（新建）
    - `apps/mobile/lib/features/tablet/tablet_workspace_shell.dart`
    - `apps/mobile/lib/features/tablet/tablet_sidebar_pane.dart`
  - 这一步先不做什么：不做跨 App 拖放（Out of Scope）。
  - 怎么验证：Widget 测试验证 `width >= 768` 下 `LiquidGlassSheet` 宽度被限制在 `<= 560pt`、边缘滑动触发侧栏开关、锚点菜单不越界且不触发玻璃超预算。

- [x] 3.2 适配设置中心主从两栏与目标/日历/笔记/资料库/插件等全模块宽屏布局
  - 状态：DONE
  - 这一步到底做什么：
    1. `SettingsScreen` 在平板宽屏下呈现“左侧 280pt 分类栏 + 右侧当前设置详情页”的主从两栏，并完整保留企业空间隐藏策略；
    2. `OutcomesWorkspaceScreen` 在平板壳层中改用顶部分段切换，`GoalsTab` 总览双列网格、`CalendarTab` 宽屏网格、`LibraryTab` / `PluginsScreen` 动态 2–4 列网格、`NoteEditorScreen` 宽屏居中排版与源码模式左右分栏预览；
    3. `SignInScreen`、`CreateConversationScreen`、`MessageSearchScreen`、`OutboxScreen`、`AccountScreen` 在宽屏下居中限宽展示；核验 `MediaViewerScreen`、`DocumentViewerScreen` 与 `LiveVoiceSheet` 悬浮胶囊在平板多栏下的边界与层级。
  - 做完你能看到什么：点进设置、目标、日历、笔记、资料库、插件和登录页，每一个页面在 iPad 上都舒展得体，不再出现一条 1200pt 宽的拉长列表或输入框。
  - 先依赖什么：2.4、3.1
  - 开始前先看：
    - `requirements.md` 需求 5
    - `design.md` §3.5「宽屏子板块适配」
  - 主要改哪里：
    - `apps/mobile/lib/features/settings/settings_screen.dart`
    - `apps/mobile/lib/features/settings/shell_kit.dart`
    - `apps/mobile/lib/features/outcomes/outcomes_workspace_screen.dart`
    - `apps/mobile/lib/features/outcomes/goals_tab.dart`
    - `apps/mobile/lib/features/outcomes/library_tab.dart`
    - `apps/mobile/lib/features/outcomes/note_editor_screen.dart`
    - `apps/mobile/lib/features/plugins/plugins_screen.dart`
    - `apps/mobile/lib/features/auth/sign_in_screen.dart`
    - `apps/mobile/lib/features/voice/live_voice_sheet.dart`
  - 这一步先不做什么：不改各模块背后的网络接口与数据模型。
  - 怎么验证：Widget 测试覆盖主从设置（含个人/企业空间对比）、工作台宽屏分段与多列、登录页居中容器及全量既有测试回归通过。

---

## 阶段 4：外接键盘快捷键与触控板体验

- [x] 4.1 接入桌面端同款硬件键盘快捷键与触控板悬停/右键支持
  - 状态：DONE
  - 这一步到底做什么：新建 `tablet_shortcuts.dart` 绑定 `Cmd+\`、`Cmd+Shift+I`、`Cmd+K`、`Cmd+N`、`Cmd+,`、`Cmd+[` / `Cmd+]`、`Cmd+Shift+G`、`Cmd+Shift+.` / `Esc`；为侧栏行、导航图标与消息操作补充 `MouseRegion` 悬停底色与 `onSecondaryTapDown` 右键呼出锚点菜单。
  - 做完你能看到什么：iPad 连上妙控键盘和触控板后，几乎可以像 macOS 桌面端一样盲操切栏、搜消息、切机器人和右键操作。
  - 先依赖什么：2.4、3.1
  - 开始前先看：
    - `requirements.md` 需求 6（验收标准 1、3）
    - `design.md` §3.6「外接键盘快捷键与输入法安全设计」
    - `apps/desktop/src/lib/shortcuts.ts`
  - 主要改哪里：
    - `apps/mobile/lib/features/tablet/tablet_shortcuts.dart`（新建）
    - `apps/mobile/lib/features/tablet/tablet_workspace_shell.dart`
    - `apps/mobile/lib/features/tablet/tablet_sidebar_pane.dart`
  - 这一步先不做什么：暂不做自定义快捷键录制界面（与手机设置保持简洁）。
  - 怎么验证：Widget 测试模拟 `sendKeyDownEvent` 逐一验证 8 组快捷键行为与右键菜单弹出。

- [x] 4.2 优化对话输入框外接键盘 Enter 发送与中文输入法防误触
  - 状态：DONE
  - 这一步到底做什么：在 `ChatComposer` 中为平板宽屏硬件键盘增加 `Enter` 发送、`Shift+Enter` / `Option+Enter` 换行，并严格判断 `TextEditingValue.composing` 组合态，确保中文拼音/五笔/日文选词回车绝不误发送，同时保持纯触控软键盘体验不变。
  - 做完你能看到什么：用 iPad 外接键盘聊天时，中文打完按回车选词不会误发，确认完正文按回车直接发送，`Shift+Enter` 轻松换行。
  - 先依赖什么：2.2、4.1
  - 开始前先看：
    - `requirements.md` 需求 6（验收标准 2）
    - `design.md` §3.6「外接键盘快捷键与输入法安全设计」
  - 主要改哪里：
    - `apps/mobile/lib/features/chat/chat_composer.dart`
  - 这一步先不做什么：不改变语音转写、附件选取和草稿持久化的原有契约。
  - 怎么验证：Widget 测试覆盖中文 `composing` 态按 `Enter` 不触发发送、非组合态按 `Enter` 触发发送、`Shift+Enter` 插入换行。

---

## 阶段 5：全量回归、iPad 实机/模拟器业务验收与独立复核

- [ ] 5.1 全量静态检查、自动化测试与 iPad 模拟器/实机端到端业务验收
  - 状态：IN_REVIEW（`flutter analyze` 0 问题、全量 651 项 `flutter test` 全部通过；iPad 模拟器实机运行因本机 `xcode-select` 指向 CommandLineTools 暂待切换至 Xcode 后完成实机签收，详见 `docs/20270102-独立复核与测试验收记录.md`）
  - 这一步到底做什么：
    1. 运行 `flutter analyze` 与全量 `flutter test`（确保原有手机端全部测试 + 本次新增平板测试 100% 通过）；
    2. 同步代码并连接本机常驻后端（`8985`），在 iPad 模拟器（11″ & 13″ 横竖屏 + Split View）或实机上完整走通端到端业务链路并留存验收记录到 `docs/`：登录 → 左侧栏切换/折叠 → 聊天收发与居中流式渲染 → 右侧栏停靠/浮层切换与云电脑/活动/记忆下钻 → 目标/日历/笔记/资料库 → 主从设置中心（个人+企业态）→ 居中弹层与锚点菜单 → 硬件键盘快捷键与中文输入。
  - 做完你能看到什么：不仅所有单测绿灯，真正在 iPad 上操作每一条核心业务链路都流畅无错位、无卡顿、无异常。
  - 先依赖什么：阶段 1–4 全部完成
  - 开始前先看：
    - `requirements.md` 全部需求
    - `design.md` §5「测试与验收策略」
  - 主要改哪里：
    - `specs/014.2-iPad桌面化响应式布局与交互优化/docs/`（验收记录）
  - 这一步先不做什么：严禁在 worktree 中另起前后端开发服务，实机联调统一复用主目录常驻 `8985`。
  - 怎么验证：`flutter analyze` 0 error/warning、`flutter test` 全部通过，且实机/模拟器端到端验收项逐条勾选通过。

- [x] 5.2 独立 Agent 复核与整改闭环
  - 状态：DONE（已完成两轮独立复核并获得 `APPROVED`，详见 `docs/20270102-独立复核与测试验收记录.md`）
  - 这一步到底做什么：委派独立复核 Agent 对照 `requirements.md`、`design.md` 与实际改动逐项审查（最多 2 轮复核与整改），重点排查：手机端零回归、右侧栏单实例与定时器清理、企业空间隐藏红线、玻璃渲染预算与触控/键盘边界问题，确认无遗漏后再提请用户验收并准备 PR。
  - 做完你能看到什么：形成清晰的独立复核结论记录，所有阻塞与高优问题闭环解决。
  - 先依赖什么：5.1
  - 开始前先看：
    - `requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：
    - 复核发现的具体缺陷文件与 `specs/014.2-iPad桌面化响应式布局与交互优化/docs/`（复核记录）
  - 这一步先不做什么：未经用户确认不直接合并 PR 或推送远端。
  - 怎么验证：独立复核 Agent 签出通过结论，整改后重新执行 `flutter analyze` 与 `flutter test` 全通过。
