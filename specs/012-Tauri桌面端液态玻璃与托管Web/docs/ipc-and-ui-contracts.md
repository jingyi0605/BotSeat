# 补充文档：Tauri IPC、液态玻璃令牌、核心界面与托管 Web 施工契约

状态：Ready for Review

> 本文档为 `Spec 012` 的工程落地速查手册，固化桌面端 Rust 宿主与极简前端之间的全部 IPC 通道、macOS 26 液态玻璃分层视觉令牌、前端核心页面/设置清单、断点续传校验下载协议以及 `worker` 托管 Web 与移动浏览器适配细节。

---

## 1. Tauri v2 窗口矩阵与 Capability 隔离表

| 窗口标签（Label） | 入口 HTML | 原生窗口类型（macOS / Windows） | 液态玻璃材质（macOS 26 / 14-15 / Win11） | 是否持有账号会话 | 允许调用的 IPC 能力域 |
| --- | --- | --- | --- | --- | --- |
| `main` | `index.html` | 标准主窗体（`Overlay` 标题栏、`transparent: true`，应用 ID `dev.botseat.desktop`） | **仅侧边栏/标题栏/窗体框架** `NSGlassEffectView` / `NSVisualEffectView(Sidebar)` / Mica（页内胶囊与弹窗用 CSS 毛玻璃） | **是（唯一）** | 全部业务宿主命令、OS Keyring、耐用发送、本地部署、托盘、OAuth、`tauri-plugin-updater` 更新、`FP-100`（Tailscale/`link-favicons`/`open-asset`） |
| `screenbot` | `screenbot.html` | 非激活 `NSPanel`（全空间/全屏可见）/ `toolbar` | 悬浮输入胶囊与选人条 `NSGlassEffectView(Regular)` / `HudWindow` / Acrylic | 否 | 仅 `screenbot_*` 浮窗交互、听写转发、发送转发命令 |
| `botdock-capsule` | `botdock.html?surface=dock` | 非激活 `NSPanel`（`focusable: false`）/ `toolbar` | `NSGlassEffectView(Clear/Regular)` / `HudWindow` / Acrylic | 否 | 仅 `botdock_*` 胶囊状态、尺寸、拖拽、右键菜单、悬停与打开命令 |
| `botdock-invitation` | `botdock.html?surface=invitation` | 非激活 `NSPanel`（`focusable: false`）/ `toolbar` | `NSGlassEffectView(Regular)` 放大邀请态 / `HudWindow` / Acrylic | 否 | 仅 `botdock_*` 尺寸、悬停与文件拖放命令 |
| `botdock-composer` | `botdock.html?surface=composer` | 可聚焦 `NSPanel`（`focusable: true`）/ `toolbar` | `NSGlassEffectView(Regular)` / `Popover` / Acrylic | 否 | 仅 `botdock_get_state`、`botdock_resize`、`botdock_composer_close`、`botdock_send` |
| `host-screen-confirm`（预留给 `Spec 013`） | `screen-control-confirm.html` | 置顶弹窗 `NSPanel` | `NSGlassEffectView(Regular)` / `HudWindow` / Acrylic | 否 | 仅 `Spec 013` 控屏确认回执命令 |

---

## 2. 液态玻璃分层视觉令牌与 CSS 协同规范（`FP-083`）

### 2.1 分层原则（规避下层原生玻璃无法折射上层 Web 内容陷阱）

| 界面层次 | macOS 26+ 桌面端实现 | macOS 14/15 降级 | Windows 11 降级 | 托管 Web / Linux / 运行时关闭开关降级 |
| --- | --- | --- | --- | --- |
| 主窗体框架、顶部叠加标题栏与侧边栏 | 原生 `NSGlassEffectView(Regular)` 承底，WebView 区域设 `background: transparent` | `NSVisualEffectView(Sidebar)` | DWM Mica + 半透明边界线 | `backdrop-filter: blur(20px)` + 语义化表面底色 |
| 独立浮窗（悬浮 `BotDock`、`ScreenBot`、控屏确认窗） | 独立 `NSPanel` 挂载原生 `NSGlassEffectView(Regular/Clear)` + `NSGlassEffectContainerView` | `NSVisualEffectView(HudWindow/Popover)` | DWM Acrylic + 微弱边框 | 通透毛玻璃 CSS 变量 `--glass-surface` |
| **页内底部浮动胶囊与页内弹窗** | **Web 层 CSS 毛玻璃（`backdrop-filter: blur(20px)` + 语义化半透明表面），或拆为独立 `NSPanel`；严禁挂在主窗体底层 `NSGlassEffectView`** | 同左 | 同左 | 同左 |
| 对话消息流、富媒体预览、表格、代码与 VNC 画布 | 清晰通透高对比度内容底板（不透出桌面杂乱内容，保证 WCAG AA 文字对比度） | 同左 | 同左 | 同左 |

### 2.2 坐标同步校准公式与根样式数据属性

Rust 宿主接收前端逻辑像素矩形 `(x_css, y_css, width_css, height_css)` 后，结合当前 `WKWebView` 缩放 `webview_zoom` 与内容区偏移 `(content_offset_x, content_offset_y)` 校准为 AppKit 逻辑点矩形：

```text
x_appkit = content_offset_x + x_css * webview_zoom
w_appkit = width_css * webview_zoom
h_appkit = height_css * webview_zoom
y_appkit = contentView.isFlipped
             ? (content_offset_y + y_css * webview_zoom)
             : (content_height - (content_offset_y + (y_css + height_css) * webview_zoom))
```

宿主在窗口启动及主题/能力/开关变更时向 WebView 注入 `document.documentElement.dataset`：

- `data-host-mode="desktop" | "web"`
- `data-glass-backend="liquid-glass" | "visual-effect" | "mica" | "css-fallback"`
- `data-glass-disabled="true" | "false"`（运行时玻璃关闭开关状态）
- `data-platform="macos" | "windows" | "linux" | "web"`
- `data-theme="light" | "dark"`

---

## 3. 极简前端核心业务页面、设置分区与工程质量预算（`FP-084`、`FP-085`）

### 3.1 目录分层与工程质量预算（以耗时、包体、零重复与依赖边界验收）

取消僵化的文件总数指标，改由以下工程指标作为 CI 门禁：
- **首屏性能**：桌面端冷启动 `< 500 ms`，托管 Web 局域网首屏可交互 TTI `< 1.0 s`；
- **包体积预算**：桌面安装包 `10–25 MB`，`/app/web` `< 15 MB`，主入口首屏 JS（gzip）`< 250 KB`；
- **架构边界**：CI 静态扫描禁止特性目录间循环依赖、禁止同一业务逻辑在桌面与 Web 间重复实现、所有宿主能力必须统一经 `HostBridge` 与 `isHostedWebMode()` 入口访问。

| 目录 | 职责 | 依赖边界约束 |
| --- | --- | --- |
| `apps/desktop/src/app/` | 根装配、认证门禁（桌面三入口 vs 托管 Web 免地址直达）、主壳层与响应式抽屉 | 组合各 feature，不被下层反依赖 |
| `apps/desktop/src/lib/` | `HostBridge`、HTTP/SSE/长轮询客户端、`DemoAdapter`（可选开发/离线演示数据源，默认关闭）、事件游标对账、`uuid-polyfill`、自适应录音格式探测（`audio/webm`→`audio/mp4`）、快捷键规则 | 零业务 UI 依赖，唯一允许直接接触 Tauri IPC 的层 |
| `apps/desktop/src/stores/` | 轻量响应式状态切片（认证/空间、Bot/频道/消息、Outcome/决策、活动面板、耐用发送队列、设置） | 仅依赖 `lib/`，单一事实源零状态拷贝 |
| `apps/desktop/src/features/chat/` | 私聊/多 Bot 群聊、接力进度、分支停止、提问/表单/凭据/地图/控屏/草稿卡片、输入框与附件栏 | 不跨目录反向依赖其他 feature 内部实现 |
| `apps/desktop/src/features/outcomes/` | 意图接单、合同修订审批、任务看板、决策收件箱、人工动作卡、5 级交付依据验收与自动验收规则 | 同上 |
| `apps/desktop/src/features/preview/` | 懒加载富媒体预览器（流式 Markdown/KaTeX/Mermaid/Shiki、PDF、Excel/CSV、DOCX、图片、音视频）与 `open-asset` 触发 | 全部分包动态 `import()` 懒加载 |
| `apps/desktop/src/features/screen-voice/` | VNC 一次性票据观察/接管画布、单聊/群聊实时语音 Opus 面板与级联流式控屏 HUD | 动态分包加载 `@novnc/novnc` 与 `libopus-wasm` |
| `apps/desktop/src/features/workspace/` | 例行任务、日程/CalDAV、资料空间、全局搜索、活动面板、插件中心（含 MCP-JSON、Pipedream Connect + Composio 双轨目录、OpenAPI 3.x 导入、智能 `LazyToolCatalog` 策略与扫码配对） | — |
| `apps/desktop/src/features/settings/` | 全量设置分区（含运行时关闭玻璃开关、4 强调色、`LazyToolCatalog` 高级覆写）+ 本地部署向导（支持 `--sandbox` 选择）+ 本地服务管理（适配单 `worker`/双容器、个人 `voice-local`、Tailscale 远程访问、容器/日志/自启/资源/代理） | 企业模式零渲染模型配置组件 |
| `apps/desktop/src/surfaces/` | `ScreenBot` 浮窗页面、`BotDock` 三表面页面（`dock`/`invitation`/`composer`） | 独立入口，零认证 Token 逻辑 |
| `apps/desktop/src/i18n/` | `zh-CN` / `en-US` 词典与类型安全翻译钩子 | 自动化双语键 100% 对称校验 |
| `apps/desktop/src/components/ui/` | 统一液态玻璃风格基础组件（按钮、CSS 毛玻璃弹窗/底部胶囊、抽屉、标签页、输入框、提示条） | 纯无业务状态基础组件 |

### 3.2 设置分区可见性矩阵（个人桌面 / 企业桌面 / 托管 Web）

| 设置标签页 | 个人空间（桌面端） | 企业空间（桌面端） | 个人空间（托管 Web） | 企业空间（托管 Web） |
| --- | --- | --- | --- | --- |
| **通用（General）**（账号/登出、语言、外观与 4 强调色、原生玻璃降级开关、麦克风、BotDock 开关[仅桌面]） | 完整显示 | 完整显示（含企业空间标识） | 显示（隐藏 BotDock 与原生玻璃开关） | 显示（隐藏 BotDock 与原生玻璃开关） |
| **快捷键（Keyboard）**（应用内快捷键 + ScreenBot） | 显示 | 显示 | **隐藏** | **隐藏** |
| **本机电脑（Computer）**（设备名称、本机控屏授权，联动 `Spec 013`） | 显示 | 显示 | **隐藏** | **隐藏** |
| **模型（Model）**（38 预设/自定义服务商、模型、思考档位、测试） | 显示 | **彻底隐藏且禁止调用** | 显示 | **彻底隐藏且禁止调用** |
| **用量（Token Usage）** | 多维个人用量 | **仅展示本人当前企业只读用量** | 多维个人用量 | **仅展示本人当前企业只读用量** |
| **语音备忘录（Voice Notes）** | 显示 | 隐藏模型配置，仅示只读状态 | 显示 | 隐藏模型配置，仅示只读状态 |
| **服务器（Server）**（连接位置、沙箱模式 `none`/`docker`/`local-vm`/云沙箱、本地服务管理[仅本机桌面]、活动、远端访问、云电脑分辨率） | 完整显示 | 仅示企业连接状态与云电脑参数（禁切个人服回退） | 显示（隐藏本地服务管理与切换服务器） | 显示只读企业状态（隐藏切换服务器） |
| **工具与审批（Tools & Approvals）**（智能 `LazyToolCatalog` 阈值、工具 `Auto`/`Pin`/`Lazy` 覆写、读放行/写 `Ask`/`Allow`/`Block`） | 显示 | 按企业策略展示（只读/合规受控） | 显示 | 按企业策略展示（只读/合规受控） |
| **网页服务商（Providers）** | 显示 | 按企业策略隐藏/只读 | 显示 | 按企业策略隐藏/只读 |
| **通知（Notifications）** | 显示 | 显示 | 显示偏好设置 | 显示偏好设置 |
| **更新（Updates）** | 桌面端更新 + 服务端更新 | 桌面端更新 + 只读实例版本 | 仅服务端更新（隐藏桌面端版本行） | 只读实例版本（隐藏桌面端版本行） |

---

## 4. Tauri IPC Commands 与 Events 施工详表

### 4.1 Commands（前端 → Rust 宿主）

| 分组 | Command 名称 | 入参摘要 | 返回摘要 | 窗口/安全约束 |
| --- | --- | --- | --- | --- |
| 液态玻璃 | `glass_get_capabilities` / `glass_set_enabled` | 无 / `enabled: bool` | `{ backend, platform, reduceTransparency, nativeGlassDisabled }` | 任意应用窗体（开关仅 `main` 可写） |
| 液态玻璃 | `glass_sync_regions` | `Vec<GlassRegionSpec>` | `()` | 校验调用窗体标签、允许原生区域白名单与缩放/偏移边界 |
| 凭据与偏好 | `auth_store_{read,write,clear}` | `{ scope, token? }` | `Option<String>` / `()` | **仅 `main`**，写 OS Keyring |
| 凭据与偏好 | `desktop_prefs_{get,set}` | 部分偏好对象 | `DesktopPrefs` | **仅 `main`** |
| 快捷键 | `shortcuts_{get,set,set_recording}` | `action, binding \| null` | `KeyboardShortcutsView` | **仅 `main`**，拦截系统保留键与互冲突 |
| 耐用发送 | `durable_send_{read,write}` | `scope, journal?` | `Option<Value>` / `()` | **仅 `main`**，双槽原子写盘 |
| 耐用发送 | `durable_send_{stage_file,read_staged,discard_staged}` | `stagingId, bytes?` | `StagingMeta` / `Vec<u8>` / `()` | `stagingId` 严格 UUID |
| `ScreenBot` | `screenbot_publish_roster` / `screenbot_reply_delivery` | `ScreenBotRoster` / `DeliveryReply` | `()` | **仅 `main`** |
| `ScreenBot` | `screenbot_{ready,set_interactive,focus,update_draft,closed,open_chat,transcribe,send}` | 对应载荷（必带 `shotId`） | `()` / 转写或发送结果 | **仅 `screenbot`**，校验 `shotId` 与 `accountScope` |
| `ScreenBot` | `screenbot_shortcut_{status,set}` / `screenbot_request_input_monitoring` | 快捷键对象 / `check: bool` | `ScreenBotShortcutStatus` / `bool` | **仅 `main`** |
| `BotDock` | `botdock_{publish_state,drag_hint,reply_delivery,set_enabled,notify_arrival}` | `BotDockState` / `bool` / 回执 | `()` | **仅 `main`** |
| `BotDock` | `botdock_{get_state,resize,file_hover,open,open_goals,focus_app,drop,dropped_files,composer_close,send,drag_start,drag_end,context_menu}` | 对应载荷 | `Option<BotDockState>` / `BotDockSendResult` / `()` | 严格匹配 3 个 `botdock-*` 窗口标签 |
| 本地部署 | `local_deploy_{engines,start,cancel}` | 部署参数（含 `sandboxProvider`） / `deployId` | `EngineProbes` / `{ deployId }` / `()` | **仅 `main`**，串行锁 + 回环校验 |
| 本地运维 | `local_server_{status,start,stop,restart,uninstall,containers,logs,diagnostics,enable_wsl}` | `service?`, `tail?`, `purgeData?` | 对应 JSON 快照 / 脱敏文本 | **仅 `main`**，服务白名单 `worker`/`computer`/`caddy` 及个人模式 `voice-local`（企业禁 `voice-local`） |
| 资源/自启/代理 | `local_server_{autostart_get,autostart_set,resources_get,resources_set,proxy_get,proxy_set,proxy_test}`、`desktop_autostart_{get,set}`、`system_proxy_detect` | 对应配置更新对象 | 结构化状态/测试结果 | **仅 `main`**，密码走 `stdin` 且脱敏 |
| OAuth / 更新 | `plugin_oauth_{start,cancel}`、`desktop_update_{status,check,download,install,release_notes}` | `scope, connectionId` / `track, version` | `Started` / `DesktopUpdateSnapshot` / `DesktopReleaseNotes` | **仅 `main`**，应用更新统一走 `tauri-plugin-updater` |
| 桌面辅助（`FP-100`） | `local_server_tailscale_{status,enable,disable}` | `httpsPort?` | `TailscaleStatusView` | **仅 `main`**，回环安装校验 + 串行锁，严禁开启 Funnel |
| 桌面辅助（`FP-100`） | `link_favicon_fetch` | `url: String` | `{ dataUrl, mimeType }` / `None` | **仅 `main`**，拦截私网/回环/metadata SSRF、`<= 256 KiB`、`<= 5 s` |
| 桌面辅助（`FP-100`） | `open_asset` | `{ assetId, fileName, mode }` | `{ opened: bool }` | **仅 `main`**，路径净化 + 拦截可执行扩展名，交系统原生打开器 |

### 4.2 Events（Rust 宿主 → 前端）

- `local-deploy:progress`：`DeployProgressEvent`（已脱敏，含 `deployId` 与 `schemaVersion: 1`）
- `local-server:status-changed`：本地栈启停/部署/托盘操作后主动广播，前端与托盘双向同步
- `plugin-oauth:result`：`{ connectionId, status: "ready" | "cancelled" | "error", message? }`
- `desktop-update:changed`：`DesktopUpdateSnapshot`（含下载断点进度百分比）
- `deep-link:open`：已校验白名单的 `botseat://app/v1/...` 导航指令（如 `settings?id=local-services`）
- `notification:click`：`{ channelId, messageId?, threadId? }`
- `screenbot:shot` / `screenbot:roster` / `screenbot:hidden` / `screenbot:reset`（仅发往 `screenbot`）
- `screenbot:deliver` / `screenbot:transcribe` / `screenbot:roster-request`（仅发往 `main`）
- `botdock:state` / `botdock:side` / `botdock:surface-visible` / `botdock:composer-anchor` / `botdock:dropped-files` / `botdock:message-arrival`（仅发往对应 `botdock-*`）
- `botdock:deliver`（仅发往 `main`）

---

## 5. CLI 与托管引擎断点续传校验下载协议（`FP-088`，`VerifiedDownloader`）

> **单一职责边界**：本下载协议专用于下载独立静态 `botseat` CLI 载体与托管引擎资产（Lima / WSL2）。桌面端应用自身的安装更新统一使用 `tauri-plugin-updater`，避免平行维护两套应用更新器。

1. **缓存文件命名**：`<appCache>/downloads/<sha256(url)[0..16]>-<safeFileName>.part` 与同名 `.part.meta.json`（记录 `url`、`etag`、`lastModified`、`expectedSha256`、`totalBytes`）。
2. **续传握手**：
   - 若 `.part` 存在且大小 `offset > 0` 且 `.part.meta.json` 的 `url` 与 `expectedSha256` 一致：发送 `Range: bytes=<offset>-`，若有 `etag` 或 `lastModified` 同时发送 `If-Range`；
   - 响应 `206 Partial Content`：核对 `Content-Range` 起始偏移等于 `offset`，以追加模式写入；
   - 响应 `200 OK`（源站不支持 Range 或资源变更）：截断 `.part` 从 `0` 重写；
   - 响应 `416 Range Not Satisfiable`：若 `offset == expectedTotal` 直接进入验签，否则删除 `.part` 重新下载。
3. **强制双重校验**：
   - 下载完成执行 `file.sync_all()` 并从头流式计算 SHA-256，恒定时间比对 `expectedSha256`；
   - 拉取发布 `SHA256SUMS` 与签名文件（若返回 `404`/`410` 直接以 `ASSET_VERIFICATION_FAILED` 终止，不归咎网络），使用内置发布公钥执行 Ed25519 / Sigstore 验签并确认目标资产摘要位于已签清单内；
   - 仅当摘要与签名全部通过后，方可执行跨同卷原子 `rename` 替换目标文件（必要时先写入同目录 `.staging` 再 `rename`）。

---

## 6. 托管 Web 路由缓存与移动端 `dvh`/安全区契约（`FP-089`）

### 6.1 服务端静态托管矩阵（`crates/botseat-server/src/web_static.rs`）

| 请求路径模式 | 处理方式 | `Cache-Control` | 其他响应头 |
| --- | --- | --- | --- |
| `/api`, `/api/*`, `/health`, `/caldav`, `/caldav/*`, `/calendar/feed/*`, `/.well-known/*` | 返回 `None`，交由后续 API/协议路由 | 由各自路由决定 | — |
| `/` | 映射为 `<BOTSEAT_WEB_ROOT>/index.html` | `no-cache` | `X-Content-Type-Options: nosniff` |
| `/assets/*` | 返回对应哈希文件 | `public, max-age=31536000, immutable` | `X-Content-Type-Options: nosniff` |
| `*.html`（非屏蔽列表） | 返回对应 HTML | `no-cache` | `X-Content-Type-Options: nosniff` |
| 其他合法静态文件（图标/字体等） | 返回对应文件 | `public, max-age=3600` | `X-Content-Type-Options: nosniff` |
| `/manifest.json`、`/screenbot.html`、`/botdock.html`、`/screen-control-*.html`、路径穿越、越界软链或不存在路径 | 返回纯文本 `404 Not Found` | `no-store` | `X-Content-Type-Options: nosniff` |

### 6.2 移动浏览器视口、安全区与触控契约

- `index.html` `<meta name="viewport">` 固定配置：
  `width=device-width, initial-scale=1.0, viewport-fit=cover, interactive-widget=resizes-content`
- 根容器高度采用：
  - 基础高度 `height: 100dvh; min-height: 100dvh;`（辅以 `--app-vh` 由 `window.visualViewport` 动态校准 iOS Safari 软键盘弹起态）；
  - 安全区边距：`padding-top: env(safe-area-inset-top)`、`padding-bottom: env(safe-area-inset-bottom)`、`padding-left: env(safe-area-inset-left)`、`padding-right: env(safe-area-inset-right)`；
- 响应式断点：
  - `>= 1024px`：完整三栏/双栏桌面布局（侧边栏 + 主工作区 + 可选预览/活动抽屉）；
  - `768px .. 1023px`：可折叠侧边栏 + 主工作区；
  - `< 768px`（移动浏览器）：单栏全屏工作区 + 左滑/按钮抽屉式侧边栏 + 全屏预览层 + 所有可点击交互按钮最小热区 `44×44px`，输入框字体 `>= 16px` 防止 iOS Safari 聚焦自动放大页面。
