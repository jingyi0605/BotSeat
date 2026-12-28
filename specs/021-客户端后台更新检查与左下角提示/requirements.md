# 需求文档 - 客户端后台更新检查与左下角提示

状态：IN_REVIEW

关联文档：[design.md](design.md)、[tasks.md](tasks.md)

## 简介

当前痛点：

- 桌面端与移动端只有在“设置 → 更新”中手动点击检查时才会查询新版本，没有后台自动检查。
- 即使手动检查到了新版本，左下角账户区域也没有任何提示，用户离开设置页后就看不到更新信息。
- 移动端设置中的 `appVersion` 一直是写死的占位值（`0.1.0-beta.2 (68)`），无法解析为 SemVer，导致 Android 更新检查把任何发布都当作“新版本”。
- 更新相关页面（左下角提示、账户菜单、设置 → 更新、版本不一致提示、Android 更新面板）的文案、样式与操作逻辑和 OutcomeGo 仍有大量差异。

目标：以 OutcomeGo（`/Volumes/MacData/Users/jackson/Code/OutcomeGo`）桌面端与 Android 端为准，让客户端在后台定期检查更新、在左下角提示，并使整套更新体验的文案、样式与操作逻辑与 OutcomeGo 保持一致。

## 术语表

- **System**：BotSeat 桌面客户端（Tauri）与移动客户端（Flutter，Android）。
- **更新通道**：`stable` 或 `beta`，沿用现有设置，判定规则不变（stable 不提供预发布版本）。
- **更新快照**：桌面端原生层维护的 `DesktopUpdateSnapshot`（`status`、`latestVersion`、`progress`、`message`、`failureKind`、`track`），与 OutcomeGo `DesktopUpdateSnapshot` 字段和状态一致；每次变化整体推送。
- **左下角提示**：桌面端为账户按钮内的蓝色更新徽标；Android 端为账户入口右上角的小圆点 + 可关闭的提示气泡（与 OutcomeGo Android 一致）。
- **OutcomeGo 参考实现**：桌面端 `apps/desktop/src/renderer/components/botseat/{sidebar,desktop-update-card,desktop-update-dialog,version-mismatch-banner}.tsx`、`settings/{updates,server-update,server-update-progress,release-notes-dialog}.tsx`、`src/main/index.ts`；Android 端 `UpdatesScreen.kt`、`ServerUpdates.kt`、`AndroidUpdateManager.kt`、`DirectoryScreen.kt`。

## 范围说明

### In Scope

- 桌面端原生层后台定时检查，以及与 OutcomeGo 一致的更新快照模型和状态流转。
- 桌面端左下角更新徽标、账户菜单更新卡片、“更新已就绪”重启对话框、“更新内容”对话框。
- 桌面端“设置 → 更新”的客户端行与“已连接的服务器”区块按 OutcomeGo 重写（文案、状态、按钮、进度面板）。
- 桌面端版本不一致提示的文案与“更新桌面端”操作逻辑对齐 OutcomeGo。
- Android 端后台检查、左下角圆点与提示气泡、设置行摘要与徽标、更新面板（应用行与服务端卡片）对齐 OutcomeGo Android。
- 移动端读取真实安装版本，修正写死的 `appVersion`。

### Out of Scope

- 不修改更新通道语义（stable/beta 的预发布判定、默认通道）。
- 不为 iOS 增加更新检测与提示（iOS 没有应用内分发渠道）。
- 不改变更新包的下载、校验与安装实现（GitHub 回退构建仍在应用内下载安装包）。
- 保留 BotSeat 特有能力：CLI 版本同步提示、企业空间只读、托管 Web 隐藏桌面行。

## 需求

### 需求 1：桌面端后台自动检查更新

**用户故事：** 作为桌面端用户，我希望客户端在后台自动检查新版本，以便不用手动进入设置也能及时知道有更新。

#### 验收标准

1. WHEN 桌面客户端启动约 15 秒后 THEN System SHALL 按当前更新通道执行一次后台检查。
2. WHEN 距离上次成功检查已满 6 小时（包括系统休眠后唤醒） THEN System SHALL 再次执行后台检查。
3. WHEN 有检查、下载或安装正在进行，或已下载好待安装的更新 THEN System SHALL 跳过本轮后台检查。
4. WHEN 后台检查失败（网络不可用等） THEN System SHALL 保留上一次成功检查的结果，不清除已知更新。
5. WHEN 用户切换桌面端更新通道 THEN System SHALL 将快照重置为空闲并立即按新通道重新检查；旧通道迟到的检查结果不得覆盖新通道状态。
6. WHEN stable 通道没有任何已发布版本（GitHub 返回 404） THEN System SHALL 判定为已是最新，消息为 “No published desktop release is available yet.”（中文“尚未发布可用的桌面端版本。”）。

### 需求 2：桌面端左下角徽标、账户菜单卡片与重启对话框

**用户故事：** 作为桌面端用户，我希望检测到更新后在左下角看到明显的提示，并能直接从账户菜单完成更新。

#### 验收标准

1. WHEN 快照状态为 `available`/`downloading`/`downloaded`/`installing` THEN System SHALL 在账户按钮内显示蓝色徽标（浅色 `#2563eb` 白字、深色 `#60a5fa` 深字，外圈 2px 描边），文案依次为“更新 / {进度}% 或 正在更新 / 重启 / 正在重启”，图标为上箭头（已下载时为旋转箭头）；侧栏收起时只显示图标。
2. WHEN 徽标显示 THEN System SHALL 通过 `aria-describedby` 提供读屏描述：“有可用的 BotSeat 更新。/ 正在下载 BotSeat 更新{，进度}。/ 更新已就绪。重启以更新 BotSeat。/ 正在重启 BotSeat 以安装更新。”。
3. WHEN 用户打开账户菜单 THEN System SHALL 刷新快照，若为 `idle` 或 `error` 则立即检查；检查失败显示“无法检查更新。请从设置中重试。”。
4. WHEN 账户菜单打开且存在更新 THEN System SHALL 在菜单顶部显示 OutcomeGo 样式的更新卡片：标题“有可用更新 / 正在下载更新 / 可以重启 / 正在重启 BotSeat…”，副标题“BotSeat {version} / BotSeat 有新版本 / 你的工作内容都会在这里。/ 正在完成更新”，下载中显示“你可以继续工作”与进度（无进度时“正在准备…”）和进度条，按钮为“下载更新”或“重启以更新”；下载失败显示“无法下载更新。请从更新设置中重试。”。
5. WHEN 快照变为 `downloaded` THEN System SHALL 关闭账户菜单，并对每个版本自动弹出一次“更新已就绪”对话框（正文“重启以完成安装 BotSeat {version}。你的机器人和工作内容都会保持原样。”，按钮“稍后 / 重启以更新”，安装中“正在重启…”，失败“无法重启以完成更新。”）。
6. WHEN 快照为 `error` 或 `up-to-date` THEN System SHALL 不显示徽标与卡片。
7. WHEN 运行在托管 Web 或非桌面环境 THEN System SHALL 不显示徽标、卡片与对话框。

### 需求 3：移动端后台检查与左下角提示

**用户故事：** 作为 Android 用户，我希望应用在后台检查新版本，并在会话列表左下角看到更新提示，点一下即可进入更新面板。

#### 验收标准

1. WHEN Android 应用启动或回到前台且距上次检查已满 12 小时 THEN System SHALL 执行后台检查（与 OutcomeGo `AndroidUpdateManager` 一致）。
2. WHEN 存在应用更新、服务端更新或版本不兼容 THEN System SHALL 在账户入口右上角显示小圆点（更新中为强调色，否则为危险色），并显示可关闭的提示气泡，文案与 OutcomeGo `tipLabel` 一致（如“应用有新版本”“应用更新待安装”“服务端更新中”“需更新服务端”“应用与服务端有更新”）。
3. WHEN 用户点击气泡 THEN System SHALL 打开“应用与服务端更新”面板；WHEN 用户关闭气泡 THEN System SHALL 对同一提示不再显示，提示内容变化后再次显示。
4. WHEN 后台检查失败 THEN System SHALL 不显示错误、保留已知更新；WHEN 点击安装 THEN System SHALL 停留在“安装中”，回到前台后按已装版本判断。
5. WHEN 设置页“应用与服务端更新”行渲染 THEN System SHALL 显示 OutcomeGo 的摘要与徽标（“有更新 / 更新中”）。
6. WHEN 运行平台不是 Android THEN System SHALL 不进行后台检查、不显示提示。

### 需求 4：移动端使用真实安装版本

**用户故事：** 作为 Android 用户，我希望更新判断基于真实安装的版本，以免已是最新版本时仍提示更新。

#### 验收标准

1. WHEN Android 应用启动 THEN System SHALL 通过原生桥读取 `versionName` 并写入设置中的应用版本。
2. WHEN 安装版本等于或高于最新发布 THEN System SHALL 判定为“已是最新版本”，不显示提示。
3. WHEN 版本字符串带有构建号（如 `0.1.0-beta.7 (68)`、`0.1.0-beta.7+68`） THEN System SHALL 正确提取 SemVer 部分（含兼容性判断）。

### 需求 5：桌面端“设置 → 更新”与版本不一致提示对齐 OutcomeGo

**用户故事：** 作为桌面端用户，我希望更新设置页与 OutcomeGo 一样清楚地告诉我客户端和服务器的更新状态，并用相同的操作完成更新。

#### 验收标准

1. WHEN 客户端与服务器版本不兼容 THEN System SHALL 在页首显示琥珀色提示：“服务器 {server} 无法支持桌面端 {desktop}。请更新下方连接的服务器。”/“桌面端 {desktop} 超出服务器 {server} 的支持范围。请更新桌面应用。”/“BotSeat 无法确认桌面端与服务器版本是否匹配。如果服务器未报告版本，请先更新服务器。”；建议更新时显示“有可用的服务器更新，你可以继续工作。/ 你的服务器比此桌面端更新。”与“查看更新”。
2. WHEN 渲染“BotSeat 更新”分组 THEN System SHALL 显示“更新通道”胶囊切换（稳定版/开发版，说明“仅接收稳定版更新。/ 除稳定版更新外，还会接收 beta.x 预发布版本。”）与“桌面应用 {version}”行。
3. WHEN 渲染桌面应用行 THEN System SHALL 按快照显示说明：“桌面端 {version} 可用 / 已是最新版本（或主机消息的本地化文本）/ 正在下载 {n}% / 重启 BotSeat 以完成更新安装 / 失败分类摘要 + 详情 / 检查是否有更新的桌面版本。”；需要更新时显示“查看更新内容”和主按钮（“更新桌面端 / 正在下载 {n}% / 重启以更新 / 正在重启…”），否则显示“检查更新 / 正在检查…”。
4. WHEN 点击“更新桌面端” THEN System SHALL 在非 `available` 时先检查，再开始下载；没有新版本时提示“当前没有发布更新的桌面版本”；已下载时打开重启对话框。
5. WHEN 点击“查看更新内容” THEN System SHALL 打开“更新内容”对话框（“版本 {version}”、正在加载…、无法加载更新内容 + 重试、该版本没有发布更新说明。、在 GitHub 上查看、关闭），说明按界面语言选取中/英段落。
6. WHEN 渲染“已连接的服务器” THEN System SHALL 按 OutcomeGo 状态机（loading/updating/unavailable/up-to-date/busy/ready）显示“服务器 {version}”、地址与状态文案（“正在检查已连接的服务器…”“{names} 仍在工作。所有智能体完成后即可更新。”“无法连接服务器，正在自动重连。”“无法确认服务器更新状态。请再次检查更新。”“服务器更新失败，请重试。”“可更新至 {version}。”“你的服务器与桌面端 {version} 匹配。”等）；操作为“查看更新内容”“停止 {name}”“更新”（需再次点击确认，更新中“正在更新…”）；版本匹配时不显示更新按钮；企业空间显示只读标记。
7. WHEN 服务器更新进行中 THEN System SHALL 显示进度面板：“实时进度 / 第 {n} 步，共 5 步 / 正在安全恢复”、已用时间、五个阶段（准备更新、下载更新、备份数据、重启服务、校验更新）、重连提示“正在重新连接服务器…/上次看到：{title}/正在自动重连。最后检查于 {time}。”与“你可以关闭应用，更新将继续进行。/ 更新开始前请保持此屏幕打开。”。
8. WHEN 服务器空闲 THEN System SHALL 每 60 秒刷新服务器状态（更新中 1.5 秒、重连中 5 秒）。
9. WHEN 版本不一致提示的“更新桌面端”被点击 THEN System SHALL 采用与设置页相同的流程（已下载→重启对话框；否则检查→下载），文案对齐 OutcomeGo（“需要更新服务器”“服务器正在更新”“桌面端 {client} · 服务器 {server}”“更新服务器”“复制命令”“更新已开始”“服务器更新命令已复制”“无法开始更新”等）。

## 非功能需求

### 非功能需求 1：性能与配额

1. WHEN 桌面端后台检查 THEN System SHALL 每 6 小时最多成功检查一次；Android 端每 12 小时最多一次。
2. WHEN 下载进度变化 THEN System SHALL 只在整数百分比变化时推送快照；移动端只重建提示自身，不触发全局界面重建。

### 非功能需求 2：可靠性

1. WHEN 网络异常 THEN System SHALL 静默失败并在下一轮重试，不打断用户。

### 非功能需求 3：可维护性

1. WHEN 任一视图展示更新 THEN System SHALL 共用同一份状态来源（桌面端原生 `DesktopUpdateSnapshot` + `desktop-update:changed` 事件；移动端 `MobileAppUpdateService` + `UpdateIndicatorState`）。
2. WHEN 主机上报英文状态文本 THEN System SHALL 只翻译已知文案，其余原样保留（与 OutcomeGo `localizeDesktopUpdateMessage` 一致）。

## 成功定义

- 桌面端真实运行时，启动后无需任何操作即可在左下角看到“更新”徽标；账户菜单卡片可下载，完成后弹出“更新已就绪”对话框。
- 设置 → 更新、版本不一致提示与 Android 更新面板的文案、状态与操作逐项对应 OutcomeGo。
- 对应 Rust 单测、前端组件测试与 Flutter 组件测试全部通过。
