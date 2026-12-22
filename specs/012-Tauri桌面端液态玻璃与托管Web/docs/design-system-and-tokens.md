# BotSeat 桌面端与托管 Web 设计语言、Design Tokens 与组件样式规范

状态：Draft（阶段 0 锁版草案，待用户评审确认后冻结为 `Approved`）

关联文档：[Spec 012 概览](../README.md)、[设计文档](../design.md)、[IPC 与界面契约](ipc-and-ui-contracts.md)、[Spec 014 移动端液态玻璃设计体系](../../014-Flutter跨平台移动端液态玻璃/design.md)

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

全部前端样式统一消费语义 Token（落盘路径：`apps/desktop/src/styles/tokens.css`），**禁止在业务组件中写死十六进制颜色或裸 `rgba(...)`**。

### 2.1 色彩与表面 Tokens（Color & Surface）

#### A. 基础表面层次（Surface Hierarchy）

| Semantic Token | Ceramic（浅色 Light） | Obsidian（深色 Dark） | 用途说明 |
| --- | --- | --- | --- |
| `--bg-window` | `transparent`（实色降级 `#ECEDF2`） | `transparent`（实色降级 `#0B0B0D`） | 原生液态玻璃窗体底层（`html/body`） |
| `--bg-glass-sidebar` | `rgba(246, 247, 250, 0.56)`（降级 `0.94`） | `rgba(22, 22, 26, 0.52)`（降级 `0.94`） | 侧边栏与标题栏覆盖微染（macOS 26 原生玻璃态下进一步降至 `0.24`/`0.28` 释放折射） |
| `--bg-canvas` | `#F7F8FA` | `#0F1013` | 主工作区画布（对话流、工作台底板） |
| `--bg-canvas-elevated` | `#FFFFFF` | `#16171B` | 右侧预览窗格、设置主内容卡、独立阅读区 |
| `--bg-surface-subtle` | `rgba(17, 19, 24, 0.035)` | `rgba(255, 255, 255, 0.045)` | 悬停底色、思考折叠块、工具调用内嵌条、次级输入底 |
| `--bg-surface-hover` | `rgba(17, 19, 24, 0.06)` | `rgba(255, 255, 255, 0.08)` | 列表项/按钮 Hover 态 |
| `--bg-surface-active` | `rgba(17, 19, 24, 0.09)` | `rgba(255, 255, 255, 0.12)` | 侧边栏选中项、按下态 |
| `--bg-surface-card` | `#FFFFFF` | `#1A1B20` | Outcome 卡片、决策卡、表单卡、插件卡、设置分组卡 |
| `--bg-glass-floating` | `rgba(255, 255, 255, 0.72)` | `rgba(34, 35, 41, 0.68)` | 页内悬浮底部输入胶囊、页内悬浮工具条（配合 `blur(20px) saturate(160%)`） |
| `--bg-glass-overlay` | `rgba(255, 255, 255, 0.86)` | `rgba(28, 29, 34, 0.84)` | Modal 弹窗、下拉菜单、右键菜单、Popover（配合 `blur(24px) saturate(170%)`） |
| `--bg-scrim` | `rgba(15, 17, 23, 0.24)` | `rgba(0, 0, 0, 0.56)` | 模态弹窗与移动端抽屉遮罩 |

#### B. 文字层次（Text Scale）

| Semantic Token | Ceramic（浅色） | Obsidian（深色） | 用途 |
| --- | --- | --- | --- |
| `--text-primary` | `#111318` | `#F5F5F7` | 正文、标题、核心数据 |
| `--text-secondary` | `#525866` | `#A1A1AA` | 摘要、次要标签、消息元信息、导航未选中 |
| `--text-tertiary` | `#878E9B` | `#71717A` | 时间戳、占位符、辅助说明 |
| `--text-disabled` | `#B4BAC5` | `#4A4A52` | 禁用态文字与图标 |
| `--text-inverse` | `#FFFFFF` | `#111318` | 反色按钮内文字（如 Black 强调色主按钮） |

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
| **Warning** | `#A15C07` / `rgba(217,119,6,0.12)` / `#D97706` | `#FBBF24` / `rgba(251,191,36,0.15)` / `#F59E0B` | **待我裁决/待办黄标（BotDock/Needs-Me）**、沙箱休眠、配额预警 |
| **Danger** | `#C81E1E` / `rgba(220,38,38,0.10)` / `#DC2626` | `#F87171` / `rgba(248,113,113,0.15)` / `#EF4444` | **未读红标**、企业 Hub 断连暂停、危险操作、验签失败 |
| **Info / Review** | `#1D4ED8` / `rgba(37,99,235,0.10)` / `#2563EB` | `#60A5FA` / `rgba(96,165,250,0.15)` / `#3B82F6` | **待评审蓝标（BotDock/Outcome）**、运行中脉冲、系统通知 |
| **Enterprise Badge** | `#4338CA` / `rgba(67,56,202,0.10)` / `#4F46E5` | `#A5B4FC` / `rgba(129,140,248,0.16)` / `#818CF8` | 企业空间专属标识、受控托管徽章 |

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
  - `--ease-spring: cubic-bezier(0.22, 1, 0.36, 1)`（液态玻璃胶囊展开、抽屉滑入、弹窗出现）
  - `--ease-exit: cubic-bezier(0.4, 0, 1, 1)`（退场略快于入场）
- **时长**：`--duration-fast: 120ms`（Hover/Press）、`--duration-normal: 200ms`（输入胶囊展开/折叠块）、`--duration-slow: 280ms`（抽屉/弹窗）。当 `prefers-reduced-motion: reduce` 生效时全部压缩为 `1ms`。
- **Z-Index 阶梯**：`base: 0` → `sticky-header: 10` → `floating-composer: 20` → `drawer: 30` → `modal: 40` → `popover/menu: 50` → `toast: 60` → `tooltip: 70`。

---

## 3. 核心组件样式规范（Component Styles）

### 3.1 基础通用组件（`src/components/ui/`）

#### 1. Button（按钮）
- **5 种变体**：
  - `primary`：背景 `--accent`，文字 `--accent-fg`，Hover 切 `--accent-hover`，按压 `scale(0.98)`（120ms）；
  - `secondary`：背景 `--bg-surface-card`，边框 `1px solid --border-subtle`，微影 `--shadow-xs`，Hover 背景微提亮；
  - `glass`：背景 `--bg-glass-floating` + `backdrop-filter: blur(16px)` + 顶部 `1px --glass-rim-top`，用于悬浮栏与玻璃区动作；
  - `ghost`：透明背景，Hover 显现 `--bg-surface-hover`，用于工具栏与次级操作；
  - `danger`：默认柔和危险态（浅红底 + 红字，用于表单内“取消/删除”），确认弹窗主按钮用实心危险红底白字。
- **4 种尺寸**：`xs`（`26px` 高，`12px` 字，`8px` 左右内距）、`sm`（`30px` 高，`13px` 字，`10px` 内距）、`md`（默认 `34px` 高，`13px` 字，`14px` 内距）、`lg`（`40px` 高，`14px` 字，`18px` 内距，用于登录/引导主按钮）。
- **图标按钮（`IconButton`）**：`28×28px`（紧凑工具条）/ `32×32px`（标准）/ `36×36px`（悬浮输入栏），图标统一 `lucide-react` 线宽 `1.75px`、尺寸 `16px`。

#### 2. Input / Textarea / SearchBar（输入控件）
- 高度 `36px`（紧凑 `32px`），圆角 `--radius-md`（`12px`），背景 `--bg-canvas-elevated`（或 `--bg-surface-subtle` 用于搜索栏），边框 `1px solid --border-subtle`。
- 聚焦态：边框切 `--accent`，外环 `box-shadow: 0 0 0 3px var(--accent-ring)`，过渡 `120ms`。
- 错误态：边框切 Danger 色并下方展示 `12px` 单行语义错误提示。
- 密码/安全凭据输入：默认密文点显示，右侧提供明暗眼睛切换图标；安全凭据卡提交后历史区仅展示脱敏回执胶囊。

#### 3. Segmented Control（液态分段控制器）
- 容器底色 `--bg-surface-subtle`，内边距 `3px`，圆角 `--radius-sm`（或 `--radius-pill`）；
- 激活指示滑块使用 `--bg-surface-card` + `--shadow-xs` + `1px --border-hairline`，切换时通过 `translateX` + `--ease-spring` 平滑滑动（典型用于：外观切换、模型/用量时间窗口、Outcome 视图切换、`LazyToolCatalog` 的 `Auto / Pin / Lazy` 三态切换）。

#### 4. Badge / Tag / Status Pill（徽标与状态胶囊）
- **数字未读徽标**：最小宽 `18px`、高 `18px`、`--radius-pill`、`11px` `tabular-nums` 加粗；未读用红（Danger）、待裁决用黄（Warning）、待评审用蓝（Info）。
- **语义状态胶囊**：高 `22px`、`6px 8px` 内距、`--radius-pill`，前缀 `6px` 实心圆点（运行中带克制呼吸脉冲），浅底 + 高对比语义文字。
- **企业空间标**：导航顶栏与账号区展示紧凑 `Enterprise` 靛蓝微染胶囊（高 `20px`，`11px` 字），一目了然区分个人空间。

#### 5. Menu / Popover / Dialog / Drawer（浮层家族）
- **ContextMenu & Dropdown**：`--bg-glass-overlay` + `blur(24px)` + `--shadow-overlay` + `--radius-md`，内边距 `4px`，菜单项高 `30px`、圆角 `8px`、右侧对齐等宽快捷键键帽（如 `⌘K`）。
- **Modal Dialog**：最大宽 `480px`（表单/详情 `640px`），`--bg-glass-overlay` + `--radius-xl`（`20px`），头部 `20px` 内距含标题与关闭圆钮，底栏右对齐操作组，支持 `Esc` 关闭与键盘焦点陷阱（Radix Dialog）。
- **Banner（全局横幅）**：紧贴工作区顶部，圆角 `12px`、内边距 `10px 14px`；**企业 Hub 断连 Fail-Closed 横幅**采用醒目红/橙警告底板 + 明确“企业连接已中断，任务已安全暂停，不会切换至个人服务器”文案 + 重试按钮。

---

### 3.2 主窗体壳层与液态玻璃布局（Workspace Chrome）

1. **三栏空间结构**：
   - **左侧栏（原生液态玻璃区）**：宽 `256px`（可拖拽），顶部 `44px` 为窗口拖拽区（macOS 左侧让出 `78px` 给红黄绿交通灯，右侧放折叠侧边栏与新建对话图标按钮）；中部为搜索触发条（`⌘K`）、工作台入口（Outcome / 决策收件箱 / 例行任务 / 资料空间 / 插件中心）与 Bot/群聊列表；底部为当前空间状态胶囊（个人/企业 + 在线点）与设置入口。
   - **主工作区（高对比内容底板）**：背景 `--bg-canvas`，与侧边栏间用 `1px --border-hairline`（或 macOS 26 圆角内容卡片内嵌，四周留 `6px` 呼吸缝露出原生玻璃窗框——可在评审时二选一，见第 4 节待确认项）。
   - **右侧检验/预览抽屉（按需滑出）**：宽 `420px`（可拖拽），承载附件富媒体预览（带底部追问框）、活动状态面板详情、或 VNC 云电脑画布；窄屏自动切为全屏覆盖 Sheet。
2. **滚动边缘羽化**：对话消息流顶部（悬浮头栏下方 `20px`）与底部（悬浮输入胶囊上方 `28px`）使用 CSS `mask-image: linear-gradient(...)` 渐隐过渡，消息流顺滑穿过玻璃胶囊底部而不显生硬截断。

---

### 3.3 BotSeat 核心业务组件样式

#### 1. 对话流（Chat Stream）
- **用户消息**：右对齐，最大宽 `78%`，圆角 `16px 16px 4px 16px`，背景使用浅染强调色 `--accent-soft`（或深色模式微亮灰 `#23252C`）+ `1px --border-hairline`，文字 `--text-primary`（确保长段落同样舒适耐看，不刺眼）；附件以水平缩略图卡片紧贴气泡上方。
- **Bot 回复**：左对齐通栏文档流（无气泡外框），顶部为 `24px` 圆形头像 + Bot 名 + 模型/时间戳（企业模式不显示底层模型名）；下方顺序排布：
  1. **思考过程折叠块**：`--bg-surface-subtle`、`--radius-md`，默认收起显示“已思考 3.2s”，展开后以 `13px` `--text-secondary` 左侧 `2px` 竖线呈现；
  2. **工具调用时间线**：紧凑单行药丸条（图标 + 工具名 + 耗时 + 状态点），多步工具自动折叠为可展开组；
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
- **外部发送草稿审阅卡**：目标渠道图标（邮件/微信/飞书/钉钉）+ 收件人 + 可编辑正文预览 + 「确认发送 / 修改 / 取消」三钮；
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

## 4. 阶段 0 待拍板确认的设计决策点（请评审确认）

在进入编码或生成静态组件画廊前，请确认以下 5 项关键风格取向（均已给出推荐默认值）：

1. **主工作区与侧边栏的液态玻璃边界形态**：
   - **选项 A（推荐，macOS 26 原生风格）**：主工作区作为一张带 `12px` 圆角、四周留 `6px` 呼吸边的高对比度卡片**悬浮嵌在原生液态玻璃窗框内**（类似 macOS 26 Safari / Notes 风格，视觉最通透高级）；
   - **选项 B（经典极简分栏）**：左侧栏原生液态玻璃 + 右侧主工作区满铺贴边，中间以 `1px` 发丝线分隔（信息面积最大、最克制）。
2. **默认强调色（首次安装默认）**：
   - **选项 A（推荐）**：`Black`（Ceramic 浅色配曜石黑 `#14161B` / Obsidian 深色配纯白 `#F5F5F7`，冷静克制、类似 Linear/Apple Pro 质感，用户可随时切蓝/紫/绿）；
   - **选项 B**：`Blue`（钴蓝 `#1769E0` / `#60A5FA`，更具传统 SaaS 引导感）。
3. **默认主题外观**：
   - **选项 A（推荐）**：跟随系统（`System`，自动在 Ceramic / Obsidian 间无缝切换）；
   - **选项 B**：默认锁定浅色（Ceramic）或默认锁定深色（Obsidian）。
4. **桌面默认正文字号与信息密度**：
   - **选项 A（推荐，标准舒适）**：正文 `14px / 1.57`、侧边栏与控件 `13px`（兼顾中文可读性与桌面效率）；
   - **选项 B（高密极客）**：正文 `13.5px / 1.5`、侧边栏与控件 `12.5px`。
5. **字体策略**：
   - **选项 A（推荐，零包体损耗）**：纯系统原生字体栈（macOS `SF Pro + PingFang SC` / Windows `Segoe UI Variable + Microsoft YaHei UI`，代码 `SF Mono / JetBrains Mono` fallback）；
   - **选项 B（跨平台完全一致）**：额外打包开源无衬线英文字体（如 `Inter` variable subset ~90 KB）搭配系统中文与等宽字体。
