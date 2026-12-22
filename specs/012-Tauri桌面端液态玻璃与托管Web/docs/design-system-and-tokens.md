# BotSeat 桌面端与托管 Web 设计语言、Design Tokens 与组件样式规范

状态：Approved（2026-12-22 阶段 0 视觉定稿，已通过高保真效果图验收）

关联文档：[Spec 012 概览](../README.md)、[设计文档](../design.md)、[IPC 与界面契约](ipc-and-ui-contracts.md)、[Spec 014 移动端液态玻璃设计体系](../../014-Flutter跨平台移动端液态玻璃/design.md)

参考效果图（已通过双模式 3200×2040 Retina 审图）：
- [Ceramic 浅色效果图](mockups/botseat-desktop-ceramic-light.png)
- [Obsidian 深色效果图](mockups/botseat-desktop-obsidian-dark.png)
- [可交互单文件原型](mockups/botseat-desktop-mockup.html)

---

## 1. 设计语言与视觉哲学（Design Language）

BotSeat 桌面端（Tauri v2）与托管 Web 端统一采用 **「Calm Spatial Liquid Glass（克制空间液态玻璃）」** 设计语言，与移动端（`Spec 014`）共享同一套品牌色板基因（**Ceramic 陶瓷浅色** / **Obsidian 黑曜石深色** + **4 强调色**），并针对桌面大屏的高密度生产力、长时间阅读与多窗口协作做出专门克制调优。

### 1.1 四条核心设计铁律

1. **外框通透、正文沉稳（Glass Chrome, Crisp Canvas）**
   - 原生液态玻璃（macOS 26 `NSGlassEffectView` / macOS 14-15 `NSVisualEffectView` / Windows Mica·Acrylic）**仅承载空间导航与悬浮工具层**：主窗体侧边栏、覆盖式标题栏、窗体框架以及独立浮窗（`BotDock`、`ScreenBot`、控屏确认窗）。
   - **主工作区正文（对话流、文档/表格/代码预览、Outcome 看板、VNC 画布）采用纯洁高对比度实色/近实色内容底板**，绝不让长文本透出杂乱的桌面壁纸；页内底部悬浮输入胶囊与页内弹窗使用 CSS 毛玻璃（`backdrop-filter` + 1px Fresnel 高光边），既保留液态通透层次，又规避下层原生玻璃无法折射上层 Web 内容的物理限制。
2. **用光影和亮度阶梯分层，少用硬分割线（Depth over Dividers）**
   - 优先使用 3 级细微表面亮度阶梯（Window/Sidebar → Canvas → Card/Popover）与 `1px` 低对比发丝边（Hairline）区隔区域，拒绝沉重的 `1px solid #ccc` 网格感。
   - 深色模式（Obsidian）下**阴影几乎不可见**，改以“表面亮度微升 + `1px` 顶部微弱镜面内高光（`inset 0 1px 0`）”建立空间前后关系。
3. **AI 内容文档化，用户表达轻量气泡化（Editorial AI, Tactile User）**
   - Bot 回复**不包厚重气泡盒**，直接以杂志/文档级的清晰版式落在工作区画布上（支持流式 Markdown、公式、图表、折叠思考块与工具执行时间线），大幅减轻多轮长对话的视觉压迫感。
   - 用户发送的消息采用右对齐（或轻量强调色微染卡片），一眼区分人机发言边界；系统交互卡片（提问、表单、决策、合同、外部草稿、人工接管）采用统一的 `Card` 表面容器与明确主次操作按钮。
4. **桌面高效紧凑，移动 Web 自动触控友好（Adaptive Density）**
   - 桌面端默认以 **`14px` 正文 + `13px` 侧边栏/工具栏** 兼顾信息密度与舒适阅读；
   - 托管 Web 命中 `< 768px` 移动断点时，交互控件热区自动扩展至 `>= 44×44px`，输入框字号提升至 `16px`（防止 iOS Safari 聚焦自动缩放）。

### 1.2 外观与强调色组合矩阵（共 8 组主题 + 无障碍降级）

与 `Spec 014` 保持 100% 一致的主题选项：
- **外观模式（`Appearance`）**：`System`（跟随系统） / `Light`（**Ceramic 陶瓷浅色**） / `Dark`（**Obsidian 黑曜石深色**）
- **强调色（`Accent`）**：`Black`（曜石黑/纯白，默认极简专业风） / `Blue`（钴蓝） / `Purple`（鸢尾紫） / `Green`（松石绿）
- **材质质量档位（`GlassMode`）**：
  - `native-liquid`（macOS 26+ 原生 `NSGlassEffectView`）
  - `native-fallback`（macOS 14/15 `NSVisualEffectView` / Windows 11 Mica·Acrylic）
  - `css-frosted`（托管 Web / Linux）
  - `solid`（用户手动开启“关闭原生液态玻璃”或系统开启 `Reduce Transparency` / 高对比度）

> **对比度硬性底线**：全部 8 组（2 明暗 × 4 强调色）组合下，正文文字与底板对比度 `>= 7:1`（AAA 目标，最低 `>= 4.5:1`），主按钮文字与按钮底色对比度 `>= 4.5:1`。

---

## 2. Design Tokens（Tailwind CSS v4 / CSS Variables 单一事实源）

全部前端样式采用三文件 `@layer` 清晰分层（`base` → `components` → `utilities`，杜绝全局 `:focus-visible` 与组件聚焦环叠加出现双圈），**禁止在 `src/components/ui/*.tsx` 中写死任何十六进制颜色（由单测正则自动守卫）**：
- `apps/desktop/src/styles/tokens.css`：色彩、表面、微影、材质配方、字体、圆角、动效与无障碍降级 Token 单一事实源；
- `apps/desktop/src/styles/glass.css`：窗体玻璃壳（`.bs-window`）、侧边栏（`.bs-glass-sidebar`）、悬浮圆角画布卡（`.bs-canvas-card`）、页内浮层（`.bs-glass-floating` / `.bs-glass-overlay` / `.bs-glass-capsule`）、滚动羽化、运行脉冲与快捷键键帽（`.bs-kbd`）；
- `apps/desktop/src/styles/components.css`：各基础组件的光学高光、聚焦环、弹簧过渡与 Radix `data-state` 动画。

### 2.1 色彩与表面 Tokens（Color & Surface）

#### A. 基础表面层次（Surface Hierarchy）

| Semantic Token | Ceramic（浅色 Light） | Obsidian（深色 Dark） | 用途说明 |
| --- | --- | --- | --- |
| `--bg-window` | `transparent`（实色降级 `#ECEDF2`） | `transparent`（实色降级 `#0B0B0D`） | 原生液态玻璃窗体底层（`html/body`） |
| `--bg-glass-sidebar` | `rgba(246, 247, 250, 0.50)`（原生态 `0.36`，降级实色） | `rgba(22, 22, 26, 0.52)`（原生态 `0.42`，降级实色） | 侧边栏与标题栏覆盖微染（macOS 26/27 原生玻璃态叠加柔和 `tintColor` + `0.36`/`0.42` 托底微染兼顾折射与可读性） |
| `--bg-canvas` | `#F7F8FA` | `#0F1013` | 主工作区画布（对话流、工作台底板） |
| `--bg-canvas-elevated` | `#FFFFFF` | `#16171B` | 右侧预览窗格、设置主内容卡、独立阅读区 |
| `--bg-surface-subtle` | `rgba(17, 19, 24, 0.036)` | `rgba(255, 255, 255, 0.046)` | 悬停底色、思考折叠块、工具调用内嵌条、次级输入底 |
| `--bg-surface-hover` | `rgba(17, 19, 24, 0.06)` | `rgba(255, 255, 255, 0.078)` | 列表项/按钮 Hover 态 |
| `--bg-surface-active` | `rgba(17, 19, 24, 0.092)` | `rgba(255, 255, 255, 0.118)` | 侧边栏选中项、按下态 |
| `--bg-surface-card` | `#FFFFFF` | `#1A1B20` | Outcome 卡片、决策卡、表单卡、插件卡、设置分组卡 |
| `--bg-glass-floating` | `rgba(255, 255, 255, 0.74)` | `rgba(34, 35, 41, 0.70)` | 页内悬浮底部输入胶囊、页内悬浮工具条（配合 `blur(22px) saturate(165%)`） |
| `--bg-glass-overlay` | `rgba(255, 255, 255, 0.86)` | `rgba(28, 29, 34, 0.86)` | Modal 弹窗、下拉菜单、右键菜单、Popover（配合 `blur(24px) saturate(170%)`） |
| `--bg-scrim` | `rgba(15, 17, 23, 0.24)` | `rgba(0, 0, 0, 0.56)` | 模态弹窗与移动端抽屉遮罩 |

#### B. 文字层次（Text Scale）

| Semantic Token | Ceramic（浅色） | Obsidian（深色） | 用途 |
| --- | --- | --- | --- |
| `--text-primary` | `#111318` | `#F5F5F7` | 正文、标题、核心数据 |
| `--text-secondary` | `#525866` | `#A1A1AA` | 摘要、次要标签、消息元信息、导航未选中 |
| `--text-tertiary` | `#6B7280` | `#85858F` | 时间戳、占位符、辅助说明（已按 WCAG AA ≥ 4.5:1 实测校准） |
| `--text-disabled` | `#B4BAC5` | `#4A4A52` | 禁用态文字与图标 |
| `--text-inverse` | `#FFFFFF` | `#111318` | 反色按钮内文字（如 Black 强调色主按钮） |

> **文字层级铁律**：严禁使用低 `opacity`（如 `opacity-50`）充当次级文字色，必须使用独立的 `--text-secondary` / `--text-tertiary` 语义前景色，避免叠加在半透明液态玻璃表面时产生灰浊失真。

#### B2. 专用聊天、代码与 Diff 语义 Tokens（Chat / Code / Diff）

| Semantic Token | Ceramic（浅色） | Obsidian（深色） | 用途 |
| --- | --- | --- | --- |
| `--chat-user-bg` | `var(--accent-soft)` | `rgba(255, 255, 255, 0.085)` | 用户消息气泡背景（`black` 浅色为轻灰，彩色强调色为柔和浅染） |
| `--code-block-bg` | `#F1F3F6` | `#131418` | 代码块、工具入参/出参 JSON 面板底板 |
| `--inline-code-bg` | `rgba(17, 19, 24, 0.06)` | `rgba(255, 255, 255, 0.09)` | 行内代码背景 |
| `--tool-card-bg` | `#FFFFFF` | `#18191E` | 展开态工具调用卡片、步骤执行卡底板 |
| `--diff-add-bg` | `rgba(21, 115, 71, 0.12)` | `rgba(34, 197, 94, 0.16)` | 合同版本对比 / 文件 Diff 新增行背景 |
| `--diff-del-bg` | `rgba(220, 38, 38, 0.11)` | `rgba(239, 68, 68, 0.16)` | 合同版本对比 / 文件 Diff 删除行背景 |

#### C. 边框与液态玻璃 Fresnel 边缘高光（Border & Rim）

| Semantic Token | Ceramic（浅色） | Obsidian（深色） | 用途 |
| --- | --- | --- | --- |
| `--border-hairline` | `rgba(17, 19, 24, 0.07)` | `rgba(255, 255, 255, 0.07)` | 区域软边界、表格横线、卡片描边 |
| `--border-subtle` | `rgba(17, 19, 24, 0.11)` | `rgba(255, 255, 255, 0.11)` | 输入框默认边框、次级按钮描边 |
| `--border-strong` | `rgba(17, 19, 24, 0.20)` | `rgba(255, 255, 255, 0.20)` | 悬停边框、高对比度降级轮廓 |
| `--glass-rim-top` | `rgba(255, 255, 255, 0.92)` | `rgba(255, 255, 255, 0.22)` | 悬浮胶囊/弹窗顶部 1px 镜面高光（`inset 0 1px 0`） |
| `--glass-rim-border` | `rgba(17, 19, 24, 0.08)` | `rgba(255, 255, 255, 0.12)` | 悬浮玻璃外轮廓勾边 |

#### D. 4 强调色色阶（Accent Palettes，与 `Spec 014` 统一）

通过 `data-accent="black" | "blue" | "purple" | "green"` 动态切换以下统一变量：

| 强调色 | 模式 | `--accent`（主色） | `--accent-hover` | `--accent-fg`（主色上文字） | `--accent-soft`（浅染底） | `--accent-text`（文字/链接色） | `--accent-ring`（焦点环） |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **`black`（默认）** | Light | `#14161B` | `#262A33` | `#FFFFFF` | `rgba(20, 22, 27, 0.08)` | `#14161B` | `rgba(20, 22, 27, 0.22)` |
| **`black`（默认）** | Dark | `#F5F5F7` | `#E0E0E5` | `#111318` | `rgba(245, 245, 247, 0.12)` | `#F5F5F7` | `rgba(245, 245, 247, 0.28)` |
| **`blue`** | Light | `#1769E0` | `#1258BE` | `#FFFFFF` | `rgba(23, 105, 224, 0.10)` | `#145BC2` | `rgba(23, 105, 224, 0.28)` |
| **`blue`** | Dark | `#60A5FA` | `#7DB6FC` | `#0B1220` | `rgba(96, 165, 250, 0.15)` | `#7DB6FC` | `rgba(96, 165, 250, 0.32)` |
| **`purple`** | Light | `#7B4FD1` | `#693EBD` | `#FFFFFF` | `rgba(123, 79, 209, 0.10)` | `#6A3EC0` | `rgba(123, 79, 209, 0.28)` |
| **`purple`** | Dark | `#A78BFA` | `#BCA5FC` | `#140D26` | `rgba(167, 139, 250, 0.16)` | `#C4B5FD` | `rgba(167, 139, 250, 0.32)` |
| **`green`** | Light | `#1A7F54` | `#146B46` | `#FFFFFF` | `rgba(26, 127, 84, 0.10)` | `#156E48` | `rgba(26, 127, 84, 0.28)` |
| **`green`** | Dark | `#34D399` | `#52DFAC` | `#062017` | `rgba(52, 211, 153, 0.15)` | `#4ADEA8` | `rgba(52, 211, 153, 0.32)` |

#### E. 语义状态色与 BotSeat 专属状态色（Semantic Status）

| 语义 | Ceramic（浅色：文字 / 浅底 / 实心点） | Obsidian（深色：文字 / 浅底 / 实心点） | 典型场景 |
| --- | --- | --- | --- |
| **Success** | `#157347` / `rgba(21,115,71,0.10)` / `#198754` | `#4ADE80` / `rgba(74,222,128,0.14)` / `#22C55E` | 在线、验收通过、容器健康、代理畅通 |
| **Warning** | `#9A5706` / `rgba(217,119,6,0.12)` / `#D97706` | `#FBBF24` / `rgba(251,191,36,0.14)` / `#F59E0B` | **待我裁决/待办黄标（BotDock/Needs-Me）**、沙箱休眠、配额预警 |
| **Danger** | `#C81E1E` / `rgba(220,38,38,0.10)` / `#DC2626`（实心 `#DC2626`） | `#F87171` / `rgba(248,113,113,0.14)` / `#EF4444`（实心 `#D93636`） | **未读红标**、企业 Hub 断连暂停、危险操作、验签失败 |
| **Info / Review** | `#1D4ED8` / `rgba(37,99,235,0.10)` / `#2563EB` | `#60A5FA` / `rgba(96,165,250,0.14)` / `#3B82F6` | **待评审蓝标（BotDock/Outcome）**、运行中脉冲、系统通知 |
| **Enterprise Badge** | `#4338CA` / `rgba(67,56,202,0.10)` / `#4F46E5` | `#A5B4FC` / `rgba(129,140,248,0.15)` / `#818CF8` | 企业空间专属标识、受控托管徽章 |

> **计数徽标与控件专用令牌**：
> - 未读/待办数字徽标使用独立 `--count-{danger,warning,info,neutral}-{bg,fg}` 令牌保证全部 ≥ 4.5:1 对比度：浅色黄标 `#B45309` 配白字；深色黄标 `#F59E0B` 配深色字 `#1A1204`，深色红/蓝标收敛为 `#D93636` / `#2F6FE4` 避免荧光刺眼；
> - `tokens.css` 同时提供控制面与交互材质令牌（`--bg-control*`、`--accent-sheen`、`--shadow-accent*`、`--bg-input`、`--bg-search`、`--kbd-*`、`--segment-*`、`--switch-*`〔含深色 `black` 强调色下 `--switch-thumb-on: #1A1B20` 防止白球隐身〕、`--bg-tooltip`、`--menu-item-highlight`），全部 8 组主题由 `src/test/contrast.test.ts` 自动验证对比度。

---

### 2.2 字体体系与中英文排版（Typography）

#### A. 字体栈（零外部字体包膨胀，原生高清渲染）

桌面端坚持**系统原生高素质字体栈**，既实现零网络字体闪烁（FOUT = 0）、最小化 `/app/web` 体积（省下数 MB 中文字体），又天然贴合 macOS / Windows 系统原生质感：

```css
--font-sans: -apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC",
             "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI",
             "Inter", "Noto Sans CJK SC", sans-serif;

--font-display: -apple-system, BlinkMacSystemFont, "SF Pro Display", "PingFang SC",
                "Segoe UI Variable Display", "Segoe UI", "Microsoft YaHei UI",
                "Inter", "Noto Sans CJK SC", sans-serif;

--font-mono: "SF Mono", "JetBrains Mono", "Cascadia Code", "Fira Code",
             ui-monospace, Menlo, Consolas, monospace;
```

#### B. 字阶规范（Type Scale）

| Token | 字号 / 行高 | 字重 | 字距（Tracking） | 典型使用场景 |
| --- | --- | --- | --- | --- |
| `--text-display` | `24px / 32px`（1.33） | `600` | `-0.02em` | 欢迎页主标题、用量大数字指标、空白页标题 |
| `--text-h1` | `18px / 26px`（1.44） | `600` | `-0.015em` | 设置页/工作台页头主标题、Outcome 合同标题 |
| `--text-h2` | `15px / 22px`（1.47） | `600` | `-0.01em` | 卡片标题、分区标题、弹窗标题 |
| `--text-h3` | `14px / 20px`（1.43） | `500` | `0` | 侧边栏分组、对话对象名、列表主行 |
| `--text-body` | `14px / 22px`（1.57） | `400` | `0` | **对话正文（Markdown/AI 回复/用户消息）**、表单正文 |
| `--text-body-sm` | `13px / 19px`（1.46） | `400` | `0` | **桌面高频 UI 基准**：侧边栏项、按钮文字、设置项、表格单元格、Tooltip |
| `--text-caption` | `12px / 17px`（1.42） | `400/500` | `0.005em` | 辅助描述、标签、时间戳、工具执行状态、快捷键提示 |
| `--text-micro` | `11px / 14px`（1.27） | `500` | `0.02em` | 徽标数字、侧边栏分组大写微标、企业标签 |
| `--text-code` | `13px / 20px`（1.54） | `400` | `0` | 代码块（Shiki）、日志流、CLI 命令、JSON/MCP 编辑器 |

#### C. 排版细节约束

- **抗锯齿**：macOS 下启用 `-webkit-font-smoothing: antialiased; text-rendering: optimizeLegibility;`。
- **等宽数字**：所有 Token 用量、CPU/内存百分比、倒计时、时间戳、文件大小、未读数字强制启用 `font-variant-numeric: tabular-nums;`，杜绝数字跳动抖动。
- **中英文混排与行宽**：对话正文容器限制最佳阅读宽度 `max-w-[760px]`（约 68–74 英文字符 / 38–44 汉字），支持现代浏览器 `text-autospace: normal;` 与 `overflow-wrap: anywhere` 防止超长 URL 撑破布局。
- **移动 Web 防缩放**：`@media (max-width: 767px)` 下所有 `<input>` / `<textarea>` 强制 `font-size: 16px`。

---

### 2.3 间距、布局尺寸、圆角、阴影、动效与层级 Tokens

#### A. 布局与空间尺寸（Layout & Spacing）

- **间距基数**：`4px` 网格（`2, 4, 6, 8, 10, 12, 16, 20, 24, 32, 40, 48px`）。
- **主窗体骨架 Token**：
  - `--titlebar-height: 44px`（macOS 左侧预留 `--macos-traffic-lights-inset: 78px` 拖拽安全区）
  - `--sidebar-width: 256px`（允许拖拽缩放 `216px` ～ `320px`，折叠态为 `0px`）
  - `--content-max-width: 760px`（聊天正文居中阅读列；看板/资料库/设置页采用自适应宽列 `max-w-[1080px]`）
  - `--inspector-width: 420px`（右侧富媒体预览/活动详情/VNC 抽屉，可调 `360px` ～ `640px`）
  - `--composer-max-width: 760px`（底部悬浮输入胶囊与正文左/右严格对齐）

#### B. 圆角阶梯（Border Radius，遵守同心圆角原则）

> **同心圆角法则**：嵌套容器满足 `outerRadius = innerRadius + padding`（例如外层弹窗 `20px` + `8px` 内边距 → 内部按钮/列表项 `12px`），消除视觉“折角感”。

| Token | 数值 | 用途 |
| --- | --- | --- |
| `--radius-xs` | `6px` | 快捷键键帽（`⌘K`）、极小代码行内标记、徽章 |
| `--radius-sm` | `8px` | 按钮、侧边栏列表项、菜单项、开关底座、小型标签 |
| `--radius-md` | `12px` | 输入框、下拉框、气泡内附件卡片、工具调用折叠条 |
| `--radius-lg` | `16px` | 主业务卡片（Outcome/决策/表单/插件/设置分组）、用户消息气泡 |
| `--radius-xl` | `20px` | Modal 弹窗、右侧预览浮层、Popover 面板 |
| `--radius-composer` | `22px` | 页内底部自适应输入胶囊（单行展开至多行保持圆润一体感） |
| `--radius-pill` | `9999px` | 全胶囊按钮、分段控制器、未读徽标、悬浮 `BotDock` 胶囊、语音药丸 |

#### C. 四层阴影（Elevation Shadows）

| Token | Ceramic（浅色） | Obsidian（深色） | 场景 |
| --- | --- | --- | --- |
| `--shadow-xs` | `0 1px 2px rgba(17,19,24,0.05)` | `0 1px 2px rgba(0,0,0,0.28)` | 按钮、输入框微浮 |
| `--shadow-card` | `0 2px 8px -2px rgba(17,19,24,0.06), 0 1px 2px rgba(17,19,24,0.04)` | `inset 0 1px 0 rgba(255,255,255,0.05), 0 4px 12px rgba(0,0,0,0.24)` | 卡片容器 |
| `--shadow-floating` | `inset 0 1px 0 rgba(255,255,255,0.92), 0 10px 30px -8px rgba(17,19,24,0.14), 0 2px 8px rgba(17,19,24,0.06)` | `inset 0 1px 0 rgba(255,255,255,0.18), 0 14px 34px -6px rgba(0,0,0,0.52)` | 底部悬浮输入胶囊、页内悬浮操作条 |
| `--shadow-overlay` | `inset 0 1px 0 rgba(255,255,255,0.90), 0 20px 48px -12px rgba(17,19,24,0.20), 0 4px 12px rgba(17,19,24,0.08)` | `inset 0 1px 0 rgba(255,255,255,0.16), 0 24px 56px -8px rgba(0,0,0,0.68)` | 弹窗、菜单、Popover |

#### D. 动效曲线与层级（Motion & Z-Index）

- **缓动曲线**：
  - `--ease-standard: cubic-bezier(0.2, 0, 0, 1)`（一般状态切换）
  - `--ease-spring: cubic-bezier(0.22, 1, 0.36, 1)`（液态玻璃胶囊展开、滑块、抽屉滑入、弹窗出现）
  - `--ease-spring-bouncy: cubic-bezier(0.34, 1.32, 0.64, 1)`（开关拇指弹性位移）
  - `--ease-exit: cubic-bezier(0.4, 0, 1, 1)`（退场略快于入场）
- **时长**：`--duration-instant: 60ms`（按压反馈）、`--duration-fast: 120ms`（Hover/变色）、`--duration-normal: 200ms`（输入胶囊展开/折叠块）、`--duration-slow: 280ms`（抽屉/遮罩）、`--duration-slide: 340ms`（分段滑块与弹窗弹簧入场）。当 `prefers-reduced-motion: reduce` 生效时全部压缩为 `1ms`。
- **Z-Index 阶梯**：`base: 0` → `sticky-header: 10` → `floating-composer: 20` → `drawer: 30` → `modal: 40` → `popover/menu: 50` → `toast: 60` → `tooltip: 70`。

---

## 3. 核心组件样式规范（Component Styles）

### 3.1 基础通用组件（`src/components/ui/`）

#### 1. Button / IconButton / Spinner（按钮与加载指示器）
- **6 种变体**：`primary`（强调色 + 顶部微亮光泽 + 细腻唇边微影）、`secondary`（发丝边瓷质控件 + 悬停微抬）、`glass`（`backdrop-filter: blur(16px)` + Fresnel 顶部高光）、`ghost`（无边框轻悬停）、`danger`（柔和浅红底 + 红字）、`danger-solid`（破坏性确认专用实心红底白字）。
- **4 种尺寸**：`xs`（`26px`）、`sm`（`30px`）、`md`（默认 `34px`）、`lg`（`40px`）；支持 `loading` 态（内嵌 `Spinner` 且保持按钮原宽度防抖动）、`leftIcon` / `rightIcon` 光学缩进平衡与 `pill` 全胶囊态。
- **图标按钮（`IconButton`）**：`28×28px`（`sm`）/ `32×32px`（`md`）/ `36×36px`（`lg`），图标统一 `lucide-react` 线宽 `1.75px`。

#### 2. Input / PasswordInput / SearchInput / Textarea（输入控件）
- 高度 `36px`（`sm` `32px`），圆角 `10px`（`Textarea` `12px`），支持 `label`、`hint`、`error`、`leftIcon`、`rightSlot` 与 `clearable`（一键清空圆形微钮）；**外层容器通过 `className` 定制，原生输入控件通过 `fieldClassName` 定制**。
- `PasswordInput` 内置明暗眼睛显隐切换；`SearchInput` 采用柔和内凹底板（`--bg-search`）并内置对称 `⌘K` 键帽。
- 聚焦态切 `--accent` 边框与柔和光环 `--shadow-focus`，错误态切 `--status-danger-dot` 与 `--shadow-focus-danger`。

#### 3. Segmented Control（弹簧滑动分段控制器）
- 容器底色 `--segment-track` + `1px` 内嵌发丝框，通过 `ResizeObserver` 实测激活项几何位置，以 `--duration-slide` + `--ease-spring` 驱动独立滑块 `.bs-segmented-thumb` 平滑滑移；完整支持键盘左右方向键、`Home`/`End` 与 `fullWidth` 模式。

#### 4. Switch / Badge / StatusDot / CountBadge
- **`Switch`**：基于 Radix Switch，支持 `md`（`38×22px`）与 `sm`（`30×18px`），按住时拇指横向微拉伸（macOS 26 液态手感），开启时弹性跃迁。
- **`Badge` / `StatusDot` / `CountBadge`**：支持 `neutral`/`success`/`warning`/`danger`/`info`/`enterprise`/`accent` 7 种语义态；`StatusDot` 支持克制呼吸光环脉冲；`CountBadge` 消费独立 `--count-*` 令牌保障暗/浅双模式高可读。

#### 5. Card / Banner / Modal / Tooltip / DropdownMenu（容器与浮层家族）
- **`Card`（含 `CardHeader`、`CardFooter`）**：支持 `accentStripe` 左侧 3px 语义色条、`interactive` 悬停微抬与 `selected` 选中态。
- **`Banner`**：带柔和语义渐变底与图标徽章的全局横幅（含企业 Hub 断连 Fail-Closed 横幅）。
- **`Modal`（Radix Dialog）**：`.bs-glass-overlay` + `20px` 圆角 + 缩放淡入动效（`bs-dialog-in`）与键盘焦点陷阱。
- **`Tooltip`（Radix Tooltip）**：应用根部须包裹 `<TooltipProvider>`；深色通透胶囊背景（`--bg-tooltip`）并支持快捷键键帽（`splitShortcut` 自动拆键）。
- **`DropdownMenu`（Radix DropdownMenu）**：`.bs-glass-overlay` 液态玻璃菜单、勾选/单选项、分组标签、分隔线、右侧快捷键键帽与红色危险项（`data-danger`）。

---

### 3.2 主窗体壳层与液态玻璃布局（Workspace Chrome）

1. **三栏空间结构**：
   - **左侧栏（原生液态玻璃区）**：宽 `256px`（可拖拽），顶部 `44px` 为窗口拖拽区（macOS 左侧让出 `78px` 给红黄绿交通灯，右侧放折叠侧边栏与新建对话图标按钮）；中部为搜索触发条（`⌘K`）、工作台入口（Outcome / 决策收件箱 / 例行任务 / 资料空间 / 插件中心）与 Bot/群聊列表；底部为当前空间状态胶囊（个人/企业 + 在线点）与设置入口。
   - **主工作区（悬浮圆角高对比度画布卡片）**：背景 `--bg-canvas` / `--bg-canvas-elevated`，桌面端采用 **`12px` 同心圆角、上/右/下留 `6px` 呼吸缝** 嵌在整块原生液态玻璃窗框内（底层一整块 `NSGlassEffectView` 铺满窗体，彻底消除侧边栏缩放/折叠时的原生/Web 接缝像素撕裂）；窄屏移动 Web（`< 768px`）与实色无障碍降级态自动收起呼吸缝与外圆角回到全屏贴边。
   - **右侧检验/预览抽屉（按需滑出，同为独立 `12px` 圆角浮卡）**：宽 `380–420px`（可拖拽至 `640px`），承载 **虚拟电脑实时视图（VNC）**、附件富媒体预览（带底部追问框）、活动状态面板或 Outcome 交付依据；VNC 顶栏常驻醒目的 **`只读观察中` 绿点 + `暂停` + `接管控制 (Take Over)`** 操作条；窄屏自动切为全屏覆盖 Sheet。
2. **滚动边缘羽化**：对话消息流顶部（悬浮头栏下方 `20px`）与底部（悬浮输入胶囊上方 `28px`）使用 CSS `mask-image: linear-gradient(...)` 渐隐过渡，消息流顺滑穿过玻璃胶囊底部而不显生硬截断。

---

### 3.3 BotSeat 核心业务组件样式

#### 1. 对话流（Chat Stream）
- **用户消息**：右对齐，最大宽 `78%`，圆角 `16px 16px 4px 16px`，背景使用浅染强调色 `--accent-soft`（或深色模式微亮灰 `#23252C`）+ `1px --border-hairline`，文字 `--text-primary`（确保长段落同样舒适耐看，不刺眼）；附件以水平缩略图卡片紧贴气泡上方。
- **Bot 回复**：左对齐通栏文档流（无气泡外框），顶部为 `24px` 圆形头像 + Bot 名 + 模型/时间戳（企业模式不显示底层模型名）；下方顺序排布：
  1. **思考过程折叠块**：`--bg-surface-subtle`、`--radius-md`，默认收起显示“已思考 3.2s”，展开后以 `13px` `--text-secondary` 左侧 `2px` 竖线呈现；
  2. **工具调用时间线**：常规成功调用默认折叠为紧凑单行胶囊（图标 + 摘要 + 耗时，可同行排布），**失败或等待审批时自动展开**，点击任意胶囊展开带等宽 JSON 参数与返回摘要的 `--tool-card-bg` 详情卡片；
  3. **流式 Markdown 正文**：`14px / 1.6`，代码块带深色/浅色同步顶栏（语言名 + 一键复制 + 换行切换），表格带水平滚动与表头吸顶；
  4. **悬停操作条**：消息底部右/左浮现低干扰图标栏（复制、引用回复、重新生成、分支对话）。
- **多 Bot 群聊接力与停止条**：顶部悬浮轻量进度条展示当前发言 Bot 队列与“立即停止”按钮（`Rigid` 视觉反馈）。

#### 2. 底部自适应悬浮输入胶囊（Floating Glass Composer）
- 居中悬停于工作区底部（距底 `14px`），最大宽 `760px`，**CSS 毛玻璃**：`background: var(--bg-glass-floating); backdrop-filter: blur(22px) saturate(165%); border: 1px solid var(--glass-rim-border); box-shadow: var(--shadow-floating); border-radius: var(--radius-composer);`
- **紧凑态（空输入）**：单行高 `48px`，左 `+` 附件按钮、中占位输入区、右 语音听写/实时语音圆钮 + 发送圆钮；
- **展开态（有文字/引用/附件）**：平滑过渡至多行（最大高 `220px` 内部滚动），顶部展示引用条或可删附件缩略图条，底部工具栏含快捷功能（`@Bot`、附件、实时语音、耐用发送排队状态徽标）与实心发送/停止圆钮。

#### 3. 交互卡片家族（Interactive Cards）
统一骨架：`--bg-surface-card` + `1px solid --border-subtle` + `--radius-lg`（`16px`）+ `--shadow-card` + `16px` 内边距，顶部 `2px` 或左侧 `3px` 语义色条区分类别：
- **决策卡 / 提问卡**：清晰问题陈述 + 选项单选/多选胶囊 + 备注输入框 + 主/次提交按钮；已裁决后折叠为紧凑绿色回执条；
- **安全凭据卡**：锁图标 + “密文直交，不入对话历史”提示 + 密文表单；
- **风险审批卡（Approval Card）**：绝不把高风险/外发操作藏在笼统“允许”按钮背后——明确展示工具名、精确载荷（收件人/命令/路径/Diff 与内容预览）及「待你审批」状态标，提供 **`仅本次允许`（Primary）/ `以后自动允许此工具`（Secondary，联动 `Spec 010` 策略记忆）/ `拒绝`（Danger Soft）** 三按钮，并标注已暂停的后续步骤数；
- **Outcome 合同与 5 级交付依据卡**：顶部状态与版本标签、结构化目标清单、可折叠证据附件（Level 1–5 依据角标）、底部「通过验收 / 打回返工」明确操作栏。

#### 4. 独立原生浮窗（`ScreenBot` & `BotDock`）
- **`ScreenBot` 截屏浮窗**：全屏透明点击穿透底板，底部居中呈现独立原生液态玻璃胶囊面板（最大宽 `600px`，圆角 `22px`）：左侧小图预览缩略图 + 重拍钮、中间目标 Bot 胶囊选择器 + 问题输入框、右侧 `Fn` 听写波形指示 + 发送钮。
- **悬浮 `BotDock` 三表面**：
  - `dock`（紧凑胶囊）：高 `44px`，全胶囊圆角 `9999px`，内边距 `6px 8px`，展示带红/黄/蓝三色微徽标的 `28px` Bot 头像组，悬停轻微上浮放大 `1.04`；
  - `invitation`（拖拽邀请态）：平滑放大为 `220×76px` 液态玻璃投放舱，虚线高亮边框 + 柔和强调色光晕 + “松手发送给 Bot”提示；
  - `composer`（快捷发送面板）：宽 `340px`、圆角 `20px` 原生液态玻璃面板，含 `@选 Bot`、普通/目标模式切换、已挂文件列表与快捷键 `⌘Enter` 发送。

#### 5. 设置页与 2026-12-22 新增运维组件
- **设置页统一版式**：左导航（`188px` 固定分区列表）+ 右内容区（最大宽 `680px`，采用 macOS 风格分组卡片列表，每行 `min-h-[48px]` 左标题描述 + 右控件，组间 `20px` 间距）。
- **企业只读 Token 用量页**：顶部 3 张 KPI 数值卡片（`--text-display` + `tabular-nums`）；数据未就绪或空值时严格渲染柔和中性色 **`未知 / Unknown`**（绝不显示 `0`）。
- **多沙箱部署选择器（`Spec 003` / `007` 对齐）**：卡片式网格提供 `零沙箱（仅 worker，轻量推荐）` / `本地 Docker 双容器` / `macOS 原生容器` / `云沙箱（无影 / E2B / Daytona / Boat）`，每张卡带环境探测绿/灰状态点与资源消耗标签。
- **智能 `LazyToolCatalog` 管理行（`Spec 010` 对齐）**：顶部折叠阈值滑块/数字输入（默认 `20`）；下方工具列表每行展示来源徽标（MCP / Pipedream / Composio / OpenAPI）、读写类型标签（`Read` 绿 / `Write` 橙）、右侧紧凑分段器切换 **`自动 (Auto)` / `直出 (Pin)` / `延迟 (Lazy)`** 以及写审批下拉 **`Ask` / `Allow` / `Block`**。

---

## 4. 阶段 0 已拍板锁定的设计决策（Approved 2026-12-22）

以下 5 项核心视觉取向已正式确认并作为阶段 `0.2` 及后续全部阶段的唯一基线：

1. **主工作区与液态玻璃窗框形态**：**悬浮圆角画布卡片**——桌面端整块原生 `NSGlassEffectView` 承底，主对话画布与右侧活体分栏均以 `12px` 圆角、四周 `6px` 呼吸缝悬浮嵌于玻璃窗框中；移动 Web（`< 768px`）与实色降级态自动回归全屏贴边。
2. **默认强调色**：**`Black`（曜石黑 `#14161B` / 深色纯白 `#F5F5F7`）**，保留 `Blue`、`Purple`、`Green` 共 4 色可在设置中实时切换（全部 8 组组合满足 WCAG AA ≥ 4.5:1）。
3. **默认主题外观**：**跟随系统（`System`）**，自动在 **Ceramic（浅色陶瓷）** 与 **Obsidian（深色黑曜石）** 间切换，并支持手动锁定与运行时关闭原生液态玻璃降级。
4. **排版密度与字阶**：**标准舒适密度**——对话正文 `14px / 1.57`，侧边栏与高频控件 `13px / 1.46`，全部数字（Token/时间/计数/进度）强制 `tabular-nums`，禁止使用低 `opacity` 充当次级文字色。
5. **字体策略**：**纯系统原生字体栈**（macOS `SF Pro + PingFang SC` / Windows `Segoe UI Variable + Microsoft YaHei UI` / 代码 `SF Mono / JetBrains Mono` 等宽回退），零外部字体包体积损耗。

---

## 5. 跨平台渲染性能基线与 Windows 专项调优守则

由于 macOS（WKWebView + Metal + AppKit `NSGlassEffectView`）与 Windows（WebView2 + Skia/DirectComposition + DWM）的底层合成机制存在显著差异，阶段 1/2 落地时强制遵循以下性能边界：

1. **避免 Windows 窗口级透明叠加双重模糊**：
   - macOS 26+ 主窗体/侧边栏由原生 `NSGlassEffectView` 承底，WebView 内无需执行全窗 `backdrop-filter: blur(28px)`；
   - Windows 11 主窗体采用原生 **DWM Mica**（壁纸一次低频采样，几乎零 GPU 实时消耗且拖拽缩放无拖影，严禁对主窗体开启昂贵的实时全窗 DWM Acrylic + WebView2 透明合成），当宿主注入 `data-platform="windows"` 且 `data-glass-backend="mica"` 时关闭 `.bs-window` / `.bs-glass-sidebar` 的 WebView `backdrop-filter`。
2. **弹窗遮罩避免全屏模糊叠加**：
   - `.bs-dialog-overlay` 在 Windows / 低端 GPU 上应关闭全屏 `backdrop-filter: blur(3px)`，仅保留半透明 `var(--bg-scrim)` 与弹窗主体 `.bs-glass-overlay` 模糊，避免 4K 核显打开弹窗时因双层模糊重绘掉帧。
3. **Windows 平台收敛页内毛玻璃半径**：
   - 在 `[data-platform="windows"]` 下将页内悬浮输入胶囊与菜单模糊半径适度收敛至 `14px–16px`（配合略高 4–6% 不透明度），在保持肉眼近乎一致质感的前提下大幅降低长消息滚动时的每帧 GPU 像素采样压力。
4. **控制常驻合成层与后台动画耗电**：
   - `will-change` 仅用于确需频繁形变的滑块/开关，避免扩散至列表项；
   - 当窗口失焦、隐藏或托盘常驻时，自动暂停 `.bs-status-pulse::after` 无线循环光环动画，使待机 GPU 消耗归零；
   - Windows 10（无原生 Mica）、远程桌面（RDP）或省电模式下默认允许一键或自动降级为 `data-glass-disabled="true"` 高对比实色外观。
