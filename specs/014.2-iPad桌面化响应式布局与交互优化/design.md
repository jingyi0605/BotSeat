# 设计文档 - iPad 桌面化响应式布局与交互优化

状态：Draft（待评审）

参见[总览](README.md)、[需求文档](requirements.md)与[任务清单](tasks.md)。

## 1. 概述

### 1.1 目标

- 以 `apps/desktop/src/app/WorkspaceShell.tsx` 的三栏布局与智能停靠机制为蓝本，为 `apps/mobile` 提供宽度驱动的桌面化平板壳层（`TabletWorkspaceShell`）。
- 做到**低侵入复用**：不复制聊天页、目录页、机器人详情页、设置页与工作台页面，仅通过清晰的“壳层宿主模式（embedded）”与状态控制器衔接，保证单一代码事实源。
- 针对 iPad 触控优先（`≥ 44pt` 热区、边缘手势、就近 Popover、居中限宽弹层）与键鼠增强（桌面同款快捷键、IME 安全回车发送、悬停与右键菜单）做精细打磨。
- 严格守住 `width < 768pt` 手机端零回归与 `GlassBudgetScope`（`≤ 3` 实时模糊面）性能红线。

### 1.2 覆盖需求

- `requirements.md` 需求 1：视口宽度断点与无缝切换（§2.1、§2.2、§3.1）
- `requirements.md` 需求 2：可收起左侧栏（§2.2、§2.3.1、§3.2）
- `requirements.md` 需求 3：可收起右侧栏与停靠/浮层智能切换（§2.3.2、§3.3）
- `requirements.md` 需求 4：iPad 触控与宽屏舒适排版优化（§3.4、§3.5）
- `requirements.md` 需求 5：设置/目标/笔记/资料库/插件/弹层与查看器宽屏适配（§3.6）
- `requirements.md` 需求 6：外接键盘快捷键、触控板与玻璃预算守卫（§3.7、§4）

### 1.3 技术约束

- 客户端技术栈：Flutter（Impeller 渲染引擎、`WidgetsApp` 自定义设计系统 `apps/mobile/lib/design_system/`，无 Material 强耦合）。
- 后端与 FFI：**零变更**，100% 复用现有 `AppController`、`LiveBackendService`、`ChatDraftStore`、`ConversationLayoutStore` 与 `AppRoutes`。
- 兼容范围：iOS/iPadOS 18.0+（已有 `TARGETED_DEVICE_FAMILY = "1,2"` 与 `UIApplicationSupportsIndirectInputEvents = true`），并自动按宽度适配 Android 大屏平板与折叠屏展开态。

---

## 2. 架构设计

### 2.1 响应式布局断点与壳层结构

新增统一布局度量模块 `apps/mobile/lib/design_system/responsive_layout.dart`，纯粹基于 `MediaQuery.sizeOf(context)`（或壳层 `LayoutBuilder` 约束）计算，严禁依赖设备型号字符串硬编码：

```text
视口逻辑宽度 W
├── W < 768pt  → ViewportClass.compact  （手机 / iPad Slide Over / 窄 Split View）
│                └─ 既有单栏 Navigator 栈（DirectoryScreen -> push ChatScreen / ...）
│
├── 768pt <= W < 1024pt → ViewportClass.medium （iPad 竖屏 / Mini 横屏 / 2/3 Split View）
│                ├─ 左侧栏：可收起，默认展开（256pt）或在主画布 < 500pt 时浮层覆盖
│                ├─ 主画布：悬浮圆角卡片（radius 12pt，外边距 6pt），居中阅读列
│                └─ 右侧栏：固定以右边缘浮层抽屉（360pt + scrim）呈现，不挤压主画布
│
└── W >= 1024pt → ViewportClass.expanded （iPad 11"/12.9"/13" 横屏 / 大屏竖屏 / Stage Manager）
                 ├─ 左侧栏：停靠式可收起（264pt），左上角折叠按钮与桌面端对齐
                 ├─ 主画布：悬浮圆角卡片，对话流居中限宽 780pt
                 └─ 右侧栏（360pt）：按剩余主画布宽度智能决策：
                     remaining = W - (sidebarDockedAndOpen ? 264 : 0) - 360
                     - remaining >= 560pt → 停靠分栏（Docked，三栏并排）
                     - remaining <  560pt → 浮层抽屉（Floating Overlay）
```

> **为什么选用 `560pt` 作为右侧停靠阈值？**
> 相比桌面端（`760 + 40 = 800px`，要求 `1417px` 才双栏+右栏停靠），iPad 11″ 横屏为 `1194pt`、12.9″/13″ 横屏为 `1366pt`：
> - 11″ 横屏三栏全开：`1194 - 264 - 360 = 570pt >= 560pt`（可三栏舒适并排，聊天列清晰可读！）；
> - 12.9″/13″ 横屏三栏全开：`1366 - 264 - 360 = 742pt >= 560pt`（接近桌面端 760px 标准列宽！）；
> - 12.9″ 竖屏（`1024pt`）左栏展开时：`1024 - 264 - 360 = 400pt < 560pt` → 右侧栏自动切为浮层，避免对话流被压成细条；若收起左侧栏，则 `1024 - 360 = 664pt >= 560pt` → 右侧栏自动停靠！

### 2.2 模块职责

| 模块 / 文件 | 职责 | 输入 | 输出 |
| --- | --- | --- | --- |
| `lib/design_system/responsive_layout.dart` | 定义 `ViewportClass`、`BotSeatLayoutMetrics`、`ResponsiveScope`（InheritedWidget），提供统一断点、侧栏宽度、阅读列最大宽度与弹层最大宽度 | `BoxConstraints` / `MediaQuery.sizeOf` | 响应式布局上下文与判定 API |
| `lib/features/tablet/tablet_shell_controller.dart` | 持有平板壳层导航与面板状态（`activeSection`、`selectedConversationId`、`sidebarOpen`、`inspectorOpen`、右侧栏内嵌路由栈 `inspectorStack`），并支持与手机单栏路由状态双向同步 | 用户交互 / 深链 / 窗口尺寸变化 | `ChangeNotifier` 驱动壳层局部刷新 |
| `lib/features/tablet/tablet_workspace_shell.dart` | 桌面化三栏主壳层：协调左侧栏动画、悬浮圆角主画布、右侧栏停靠/浮层单实例切换、左右边缘触控手势与全局键盘快捷键 | `AppController` + `TabletShellController` | 三栏响应式工作区 UI |
| `lib/features/tablet/tablet_sidebar_pane.dart` | 复用 `DirectoryScreen` 业务数据与操作（置顶机器人、分组列表、未读、长按/右键菜单），提供桌面化顶部工具栏 + 可选中高亮会话列表 + 底部账号/任务/插件栏 | `AppController` + `ConversationLayoutStore` | 左侧可收起会话栏 |
| `lib/features/tablet/tablet_inspector_pane.dart` | 承载右侧上下文详情栏及内部子页栈（`BotDetailsScreen`、`ConversationProfileScreen`、`BotMemoryScreen`、`BotSettingsScreen`、`BotLibraryScreen`、`BotRunDetailScreen`），保证单实例挂载 | `selectedConversationId` + `inspectorStack` | 右侧停靠/浮层详情栏 |
| `lib/features/tablet/tablet_popover_menu.dart` | iPad 锚点弹出菜单组件（`showAnchoredGlassMenu`），长按或鼠标右键时按触发点坐标自动避让屏幕边缘弹出 | 锚点 `Rect`/`Offset` + 菜单项 | 紧凑液态玻璃气泡菜单 |
| `lib/features/tablet/tablet_shortcuts.dart` | 硬件键盘 `Shortcuts` + `Actions` 绑定层，对齐 `apps/desktop/src/lib/shortcuts.ts` | `SingleActivator` 组合键 | 调用 `TabletShellController` / `Navigator` |

### 2.3 关键流程

#### 2.3.1 Compact ↔ Tablet 无状态丢失切换流程

1. `TabletShellController` 挂载在 `BotSeatMobileApp` 的顶层 `AppScope` 旁（生命周期与登录会话一致，不随视口宽度重建）。
2. 当处于 `Compact` 态时：
   - 用户打开某个 `/chat/:id`、`AppRoutes.outcomes`、`AppRoutes.settings` 或 `AppRoutes.plugins`，`AppRouter` / 路由观察器顺手将当前活跃会话 ID 或主板块同步记录到 `TabletShellController`。
3. 当用户旋转 iPad 或拖动分屏跨过 `768pt`：
   - 顶层 `ResponsiveWorkspaceHost`（包裹 `/directory` 根路由）检测到 `isTablet` 变化：
     - `Compact -> Tablet`：若导航栈顶是已同步的会话/工作台/设置页且无全屏模态弹窗，自动收敛到 `TabletWorkspaceShell` 并立刻高亮对应会话与板块；草稿与消息列表由 `ChatDraftStore` 与 `AppController` 无缝承接。
     - `Tablet -> Compact`：保留 `DirectoryScreen` 作为根页面；若当前正在浏览某个特定对话，自动确保用户可无缝继续该对话（或在退回紧凑态时将当前 `selectedConversationId` 压栈打开），不丢输入内容。
4. 登录页（`/login`）、全屏媒体查看器（`/media-viewer`）、全屏文档查看器（`/document-viewer`）、云电脑全屏接管（`/bot/:id/computer`）与分享落地页（`/share`）始终位于根 `Navigator` 顶层，跨断点切换时稳定覆盖全视口。

#### 2.3.2 右侧详情栏单实例停靠/浮层无缝切换流程

参考 `apps/desktop/src/app/WorkspaceShell.tsx` 中防止双 VNC 连接的关键设计：

1. `TabletWorkspaceShell` 为右侧栏维护唯一 `GlobalKey _inspectorKey = GlobalKey()`。
2. 当 `inspectorOpen == true`：
   - 计算 `inspectorDocked = layout.canDockInspector(sidebarDockedAndOpen: sidebarOpen && layout.canDockSidebar)`。
   - 无论 `inspectorDocked` 为 `true`（放进主 `Row` 的第三列）还是 `false`（放进外层 `Stack` 右侧 `Positioned` 覆盖在暗化 scrim 之上），**同一帧只挂载一处**且共用 `_inspectorKey`。
   - Flutter 通过 `GlobalKey` 复树迁移（reparent）保留 `BotDetailsScreen` 内的云电脑预览状态、活动轮询定时器与滚动位置，避免重新握手或闪烁。
3. 当 `inspectorOpen == false`（关闭动画完成后卸载）：
   - 彻底释放内部轮询与云电脑预览帧订阅，做到零后台资源浪费。

---

## 3. 详细组件与交互设计

### 3.1 壳层视觉与主画布比例（对齐 `apps/desktop`）

- **窗口底色（Frame Backdrop）**：浅色使用 `palette.settingsBackground`（淡陶瓷灰），深色使用 `#0D0D0E`（更深一层黑曜石底），与主画布形成清晰层次。
- **主画布（Main Canvas）**：
  - 使用 `palette.background`，在平板停靠态下带 `BorderRadius.circular(12)`、`1px` `palette.hairline` 细描边与 `6pt` 外边距（对齐 `Spec 012` 悬浮圆角画布卡片设计）。
  - 对话页内部消息列表与底部输入胶囊通过 `Center(child: ConstrainedBox(constraints: BoxConstraints(maxWidth: 780)))` 居中排布，消除 13″ 横屏上的超长单行阅读疲劳。
- **左侧栏与右侧栏过渡动效**：
  - 采用 `260ms` `Curves.easeOutCubic` 宽度/位移平滑动画；在系统开启 `reduceMotion` 时直接切换无位移。
  - 当左侧栏收起时，在主画布左上角安全区浮动渲染 1 枚轻量玻璃折叠按钮胶囊（`44×44pt`），点击或右滑展开。

### 3.2 左侧栏（`TabletSidebarPane`）详细布局

对标 `apps/desktop/src/app/WorkspaceShell.tsx` L2190–L2350：

1. **顶部工具栏（高度 `52pt` + `safeTop`）**：
   - 左端：侧栏折叠按钮（`PanelLeft` 图标，`44×44pt`）。
   - 右端：搜索（`Search`，打开搜索弹层）、目标工作台（`Target`，带 `needsMeCount` 红点角标，高亮当前是否处于 `outcomes` 板块）、新建会话/群聊（`Plus`）。
2. **主体滚动区**：
   - **置顶机器人网格**：3 列紧凑圆形头像网格（`48pt` 头像 + 单行名称 + 选中环 + 工作中脉冲点）。
   - **分组会话列表**：完全复用 `controller.hasServerSidebarLayout` / `sidebarSections` 与 `ConversationSection` 分组逻辑；每行 `minHeight: 54pt`，增加 `selected` 圆角胶囊高亮背景（`palette.surface` / 浅色微灰、深色微亮）与指针悬停态。
   - 点击会话：切换 `TabletShellController.selectConversation(id)` 并切回 `activeSection = chat`（同时标记已读）；若之前右侧栏打开的是旧机器人详情，自动同步切换为新选中会话对应的机器人/群聊详情并重置栏内下钻栈！
   - 长按或鼠标右键：在触发坐标弹出 `showAnchoredGlassMenu`（置顶/取消置顶、静音、隐藏、查看详情、删除会话）。
3. **底部工具栏（高度 `56pt` + `safeBottom`）**：
   - 左侧：账号与空间胶囊（点击切到设置或空间切换菜单；企业空间附带企业名标识）。
   - 中间（按需）：后台活跃任务胶囊（当有机器人 `working` 时显示，点击打开居中限宽 `ActiveTasksSheet`）。
   - 右侧：插件中心入口按钮（`gridPlus`，选中插件板块时高亮）。

### 3.3 右侧详情栏（`TabletInspectorPane`）与既有页面嵌入改造

对现有以下页面增加最小化的可选构造参数（全部带默认值，不影响手机端调用）：

- `ChatScreen`：
  - 新增 `bool embeddedInShell = false`、`VoidCallback? onToggleInspector`、`bool inspectorOpen = false`、`VoidCallback? onOpenBotDetails`、`VoidCallback? onOpenConversationProfile`、`Widget? leadingAccessory`（供左侧栏收起时放置展开胶囊）。
  - 在 `embeddedInShell == true` 时：隐藏手机端返回箭头，右上角增加“详情分栏”切换图标（高亮 `inspectorOpen` 状态），点击顶栏标题/头像直接切换右侧栏而非全屏 push。
- `BotDetailsScreen` 与 `ConversationProfileScreen`：
  - 新增 `bool embeddedInInspector = false`、`VoidCallback? onCloseInspector`、`ValueChanged<InspectorSubRoute>? onPushSubRoute`。
  - 在 `embeddedInInspector == true` 时：顶部改用紧凑内嵌栏头（标题 + 记忆/设置快捷图标 + 关闭 `×` 按钮），不使用全屏 `FloatingTopCapsuleBar` 的实时模糊层；点击记忆、机器人设置、资料库或运行详情时调用 `onPushSubRoute` 压入右侧栏内部导航栈，顶部显示返回箭头退回概览。
- `BotMemoryScreen`、`BotSettingsScreen`、`BotLibraryScreen`、`BotRunDetailScreen`：
  - 支持 `bool embeddedInInspector = false` 与 `VoidCallback? onBack`，复用既有表单与列表，零业务逻辑重复。

### 3.4 iPad 触控与手势优化设计

1. **边缘滑出与防冲突策略**：
   - 平板壳层在左边缘（宽度 `24pt` 的边缘热区）监听水平右滑手势展开左侧栏；左栏展开时在栏内向左轻扫（速度或位移超阈值）收起左侧栏。
   - 右边缘（宽度 `24pt` 的边缘热区）监听水平左滑手势展开右侧栏；右栏展开时向右轻扫收起右侧栏。
   - 手机端 `DirectoryScreen` 的 `SymmetricDrawerHost` 在平板模式下不启用，避免和聊天文本选择、横向表格/代码块滑动以及多栏切换打架。
2. **居中限宽弹层改造（`liquid_glass_sheet.dart`）**：
   - 在 `showLiquidGlassSheet` 中检测 `constraints.maxWidth >= 768`：
     - 弹层宽度限制为 `math.min(constraints.maxWidth - 48, maxTabletWidth ?? 560)`，水平居中；
     - 保留底部拖动手柄与下滑关闭手势，同时在四周增加 `16pt` 底部呼吸距与四角统一圆角（`BotSeatMetrics.overlayRadius`），呈现 iPadOS 原生浮动表单卡片质感；
     - 软键盘弹出时平滑上移，不截断确认按钮。
3. **锚点气泡菜单（`showAnchoredGlassMenu`）**：
   - 接收触控/点击位置 `Offset anchor`，自动计算上下左右翻转确保完全处于安全区内，宽度 `220–260pt`，单项高度 `>= 44pt`，带轻触觉反馈（`HapticEffect.selection`）。
4. **软键盘隔离**：
   - 根 `TabletWorkspaceShell` 固定使用 `MediaQuery.viewPaddingOf` 计算左右侧栏外边距，仅在主画布的 `ChatComposer` 与活跃浮层内消费 `MediaQuery.viewInsetsOf(context).bottom`，确保 iPad 屏上键盘弹起/收起或拖动浮动小键盘时，左侧会话栏纹丝不动。

### 3.5 宽屏子板块适配（设置 / 目标 / 笔记 / 资料库 / 插件 / 附件）

- **设置中心（`SettingsScreen` 主从两栏）**：
  - 在 `width >= 768` 且嵌入主画布时，左侧固定 `280pt` 设置分组列表（保留顶部搜索过滤、外观切换、个人/企业空间严格过滤规则），右侧直接渲染当前选中的二级设置页（通知、时区、日程、Token 用量、模型/生图[仅个人空间]、工具权限、网络出口、账号、更新）。
  - 首次打开设置默认选中第一个可用详情项（如“通知”或个人空间的“AI 模型”），点击左侧行即时切换右侧并高亮选中态。
- **目标工作台（`OutcomesWorkspaceScreen`）**：
  - 在 `embeddedInShell == true` 时，顶栏直接放置桌面风格分段胶囊（目标 / 日历 / 笔记 / 资料库 + 右侧 `+` 快速收集按钮），移除手机端底栏占用。
  - `GoalsTab` 总览区域在宽屏（`maxWidth >= 720`）自动采用 2 列响应网格；`CalendarTab` 自动扩展日/周/月格子宽度；`LibraryTab` 与 `PluginsScreen` 按 `floor(width / 280).clamp(2, 4)` 动态决定卡片列数；`NoteEditorScreen` 在 `maxWidth >= 900` 且处于源码编辑模式时支持左侧 Markdown 编辑 + 右侧实时预览分栏（WYSIWYG 模式下居中限宽 `760pt` 文档页）。
- **聊天富媒体与附件**：
  - `chat_attachments.dart` 与 `message_blocks.dart` 中的 `354pt` / `320pt` 固定上限改为从 `ResponsiveScope.of(context)` 读取（紧凑态保持 `354pt` / `320pt`，平板态提升至 `500pt` / `480pt`），大图、图表、表格和卡片在 iPad 上观感大幅提升。
- **登录引导页与独立辅助页**：
  - `SignInScreen`、`CreateConversationScreen`、`MessageSearchScreen`、`OutboxScreen`、`AccountScreen` 在 `width >= 768` 时自动套用居中限宽容器（`520–680pt`），背景保持液态玻璃与陶瓷/黑曜石单色调一致性。

### 3.6 外接键盘快捷键与输入法安全设计

- 在 `TabletWorkspaceShell` 外层包裹 `Shortcuts` + `Actions`（`tablet_shortcuts.dart`），默认映射完全复用 `apps/desktop/src/lib/shortcuts.ts` 的 `DEFAULT_IN_APP_SHORTCUTS`（iPadOS 自动采用 `meta: true` 即 `Cmd` 键，Android 平板支持 `control: true`）。
- `ChatComposer` 键盘事件增强：
  - 通过 `Focus(onKeyEvent: ...)` 拦截物理按键 `LogicalKeyboardKey.enter` / `numpadEnter`：
    - 若 `_textController.value.composing.isValid && !_textController.value.composing.isCollapsed`（正在使用中文拼音/日文等输入法组词），直接返回 `KeyEventResult.ignored` 交给系统 IME 处理，绝不误发送！
    - 若按下了 `Shift` 或 `Alt/Option`，返回 `KeyEventResult.ignored` 正常换行。
    - 若检测到外接硬件键盘场景（物理 `KeyDownEvent` 且无修饰键，且在平板宽屏态下），触发消息发送并消耗事件（`KeyEventResult.handled`）；触控软键盘的“换行”按钮继续保持原有换行行为，避免手机/纯触控用户误发。

---

## 4. 液态玻璃渲染预算与性能守卫

`apps/mobile/lib/design_system/glass_budget_guard.dart` 规定单个 `GlassBudgetScope` 最多同时挂载 **3 个实时模糊表面**（`kMaxLiveGlassSurfaces = 3`）。为避免三栏并发超预算导致 `GlassBudgetExceededError` 或掉帧：

| 区域 | 材质层级 | 是否占用实时模糊预算 |
| --- | --- | --- |
| 左侧栏（停靠态） | 静态窗口底色 + `GlassTier.subtle` / 半透明细描边 | 0 |
| 右侧栏（停靠态） | 静态窗口底色 + `GlassTier.subtle` / 细分割线 | 0 |
| 主画布顶部控制条（或收起态左上角悬浮展开胶囊） | `GlassTier.floating`（共享一个 `GlassSharedBackdrop`） | 1 |
| 主画布底部输入胶囊（ChatComposer） | `GlassTier.floating`（共享一个 `GlassSharedBackdrop`） | 1 |
| 当前活跃的一个浮层（右侧浮层抽屉 / 居中液态玻璃弹层 / 锚点气泡菜单） | `GlassTier.overlay` | 1 |
| **总计峰值** | — | **≤ 3（严格不超预算）** |

同时，平板壳层外层挂载单一 `GlassBudgetScope`，内嵌子页面（`embeddedInShell` / `embeddedInInspector`）跳过创建嵌套的重复 `GlassBudgetScope`，让整个 iPad 窗口在同一预算守卫下接受 Debug 断言与 Widget 测试监督。

---

## 5. 测试与验收策略

1. **自动化 Widget 单元测试（`flutter test`）**：
   - 断点状态机测试：验证 `390×844`（iPhone）、`768×1024`（iPad 竖屏）、`1024×768`、`1194×834`（iPad 11″ 横屏）、`1366×1024`（iPad 13″ 横屏）下的 `ViewportClass` 与右侧栏停靠/浮层决策。
   - 动态 Resize 保持状态测试：模拟窗口宽度在 `1194 -> 390 -> 1194` 间连续变化，断言当前会话 ID、输入草稿、未发送内容与消息流完好无损。
   - 左右侧栏交互测试：按钮收起/展开、边缘手势、单实例切换（停靠↔浮层不重建 State）、栏内下钻与返回。
   - 玻璃预算断言测试：三栏同时展开 + 打开居中弹层时 `GlassBudgetRegistry.activeCount <= 3`，不抛 `GlassBudgetExceededError`。
   - 快捷键与 IME 防误触测试：验证 `Cmd+\`、`Cmd+Shift+I`、`Cmd+K`、`Cmd+N`、`Cmd+,`、`Cmd+[` / `Cmd+]`、中文组词态 `Enter` 不误发、正常态 `Enter` 发送与 `Shift+Enter` 换行。
   - 手机回归测试：运行 `apps/mobile` 全量既有 `flutter test` 确保零破坏。
2. **真机 / iPad 模拟器实机业务验收**：
   - 连接本机常驻后端（`8985`）在 iPad 模拟器（如 iPad Pro 11″ & 13″，横竖屏与 Split View）执行完整端到端业务链路验收：登录 → 切换会话 → 发送与流式接收 → 展开/收起左右侧栏 → 在右侧栏查看云电脑/活动/记忆/设置 → 切换目标/日历/笔记/资料库 → 打开主从设置中心（含企业空间策略核验）→ 外接键盘快捷键与中文输入验证。
