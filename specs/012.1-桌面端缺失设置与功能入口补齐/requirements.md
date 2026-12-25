# 需求文档 - 桌面端缺失设置与功能入口补齐

状态：Done

关联文档：[`design.md`](./design.md) · [`tasks.md`](./tasks.md) · [`docs/`](./docs/README.md)

## 简介

与原版 OutcomeGo（`/Volumes/MacData/Users/jackson/Code/OutcomeGo`，HEAD `0f9a819b8`）对比，BotSeat-rs Tauri 桌面端（含托管 Web）仍存在三类差距：

1. **设置页“本地未实现”占位**：6 个设置行仍带有 `UnimplementedBadge`（“未实现”徽标），控件处于禁用状态。
2. **服务端已具备、桌面端从未展示的功能**：插件草稿/来源（导入、导出、URL 拉取、安装测试、来源目录刷新）与位置共享（`/api/location*`）。
3. **原版已有、尚未移植的功能**：客户端/服务端版本不兼容提示、长对话虚拟化时间线、消息表情回应（`ReactToMessage` 工具 + 表情组件）的展示。

本 Spec（`012.1`）在 `Spec 012` 桌面端基座之上逐项补齐上述能力，凡服务端缺失的支撑（例如主机资源遥测、外部日历叠加、`GetUserLocation` 工具）一并实现，并移除对应的“未实现”徽标。

## 术语表

- **System**：BotSeat-rs 桌面端（`apps/desktop`，Tauri v2 + React）、托管 Web（同一前端由 `botseat-server` 静态托管）、`botseat-server`、`botseat-worker` 与 `botseat-plugins` 的组合。
- **未实现徽标**：`SettingsRow` 的 `unimplemented` 属性渲染出的 `UnimplementedBadge`（`data-unimplemented="true"`）。
- **外部日历叠加（External calendar overlay）**：在目标日历视图中只读叠加一个 Google 日历的事件，事件不进入订阅（ICS/CalDAV）也不进入机器人上下文。
- **Box 显示**：虚拟电脑（Box）桌面的分辨率设置，`640–7680 × 480–4320`，默认 `1280×800`。
- **独立 Fn 听写**：在 macOS 上将“单独按下 Fn（🌐）键”绑定为听写快捷键：按住录音、松开转写，快速双击进入免手持录音。
- **插件草稿（Plugin draft）**：经服务端校验、尚未安装的插件包（`plugin_drafts` 表）。
- **插件来源（Plugin source）**：可刷新的远程插件目录 URL（`plugin_sources` 表，`catalog_cache` 存最近一次目录）。
- **版本兼容判定**：按服务端 `/api/system/version` 中的 `minimumClientVersion` / `maximumClientVersionExclusive` / `recommendedClientVersion` / `apiProtocolVersion` 判定桌面端版本是否兼容。

## 范围说明

### In Scope

- 设置页 6 个未实现行：外部 Google 日历叠加、macOS 独立 Fn 听写、BotDock 全局拖拽的辅助功能权限、打开系统麦克风设置、主机 CPU/内存/磁盘仪表、Box 显示。
- 服务端补齐：主机资源遥测、Google 日历连接器与外部日历叠加接口、`GetUserLocation` 内置工具。
- 插件中心新增“开发插件”（包导入/导出/校验/安装测试/删除草稿）与“插件来源”管理（增删改、启停、刷新、目录条目安装）。
- 位置共享设置与位置上报；机器人可通过 `GetUserLocation` 读取最新共享位置。
- 版本不兼容横幅（悬浮提示）。
- 长对话虚拟化时间线。
- 消息表情回应展示与交互（含机器人 `ReactToMessage` 实时显示）。
- 中英文文案；真实 macOS 桌面端与托管 Web（适用项）验收。

### Out of Scope

- `Spec 013.1` 负责的“共享此电脑的网络连接”与“手动桥接地址”设置行（保持不动）。
- 本 Spec 用户清单之外仍带未实现徽标的行：企业空间镜像自升级（`CloudComputersSection`）与 macOS 信息（iMessage）集成三行（`FP-093`，`Spec 013` 明确 `DEFER`）。这些行不在本次需求清单中，保持现状，详见 `design.md` §9。
- Google 日历连接器的写入类机器人工具（创建/修改/删除事件、忙闲查询）。原版叠加功能明确“外部事件不进入订阅与机器人上下文”，本 Spec 只做叠加所需的只读能力，详见 `design.md` §3.1。
- 移动端（`Spec 014`）的对应入口。

## 需求

### 需求 1：主机 CPU / 内存 / 磁盘实时仪表

**用户故事：** 作为自托管 BotSeat 的用户，我希望在“服务器”设置页看到服务器主机的 CPU、内存和数据盘占用，以便判断资源是否吃紧。

#### 验收标准

1. WHEN 客户端请求 `GET /api/v0/system/activity` THEN System SHALL 在原有 `activeRuns`/`activeRounds`/`queuedJobs` 之外返回 `cpuPercent`、`memoryPercent`、`diskPercent`（`0–100`，保留 1 位小数，无法采样时为 `null`）与 `sampledAt`。
2. WHEN 多个客户端在 1 秒内并发请求 THEN System SHALL 共享同一次采样结果，不启动常驻后台采集器。
3. WHEN 设置页“服务器”标签可见 THEN System SHALL 以 3 个半圆仪表展示 CPU/内存/磁盘，每 5 秒刷新一次，窗口隐藏时暂停；`<70%` 绿色、`70–90%` 琥珀色、`≥90%` 红色，不可用时显示“—”与“不可用 · 重试中”。
4. WHEN 页面渲染完成 THEN System SHALL 不再显示该行的未实现徽标。

### 需求 2：Box 显示分辨率

**用户故事：** 作为用户，我希望设置虚拟电脑桌面的分辨率，以便机器人截图和我远程观看时画面合适。

#### 验收标准

1. WHEN 打开服务器设置页 THEN System SHALL 通过 `GET /api/v0/server-settings/computer-display` 读取当前宽高并填入输入框。
2. WHEN 用户输入 `640–7680 × 480–4320` 范围内的整数并保存 THEN System SHALL 调用 `PUT /api/v0/server-settings/computer-display` 持久化并提示“已保存”；超出范围时显示服务端错误信息且不修改原值。
3. WHEN 新打开 Box 桌面 THEN System SHALL 使用新分辨率（已开启的桌面需重启后生效，与原版文案一致）。
4. WHEN 页面渲染完成 THEN System SHALL 不再显示该行的未实现徽标。

### 需求 3：打开系统麦克风设置

**用户故事：** 作为 macOS/Windows 桌面端用户，当麦克风权限被拒绝时，我希望一键打开系统的麦克风隐私设置。

#### 验收标准

1. WHEN 用户在 Tauri 桌面端点击“打开系统麦克风设置” THEN System SHALL 在 macOS 打开 `x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone`，在 Windows 打开 `ms-settings:privacy-microphone`。
2. WHEN 运行于托管 Web THEN System SHALL 不显示该行（浏览器无法打开系统设置）。
3. WHEN 页面渲染完成 THEN System SHALL 不再显示该行的未实现徽标。

### 需求 4：BotDock 全局拖拽的辅助功能权限

**用户故事：** 作为 macOS 用户，我希望在设置页看到 BotDock 全局拖拽所需的“辅助功能”权限状态，并一键授权，以便把文件从任意应用拖到 BotDock。

#### 验收标准

1. WHEN 打开通用设置 THEN System SHALL 显示当前辅助功能授权状态（已授权 / 未授权 / 本平台无需授权）。
2. WHEN macOS 未授权且用户点击“启用” THEN System SHALL 触发系统授权提示（`AXIsProcessTrustedWithOptions` prompt）并打开“隐私与安全性 → 辅助功能”面板。
3. WHEN 授权状态变为已授权（用户从系统设置返回、窗口重新获得焦点） THEN System SHALL 刷新状态并立即启动 BotDock 全局拖拽检测，无需重启应用。
4. WHEN 运行于托管 Web THEN System SHALL 不显示该行；页面不再显示该行的未实现徽标。

### 需求 5：macOS 独立 Fn 键听写

**用户故事：** 作为 macOS 用户，我希望把单独的 Fn（🌐）键设为听写快捷键：按住说话、松开发送转写，双击进入免手持模式。

#### 验收标准

1. WHEN 在 macOS 的“键盘”设置页点击“使用 Fn 键” THEN System SHALL 将听写快捷键保存为 `Fn`，并在快捷键列表中显示为 `Fn`。
2. WHEN 听写快捷键为 `Fn` 且主窗口处于前台、当前会话可录音 THEN System SHALL 在按住 Fn 时开始语音录制，松开时停止并转写；300 ms 内两次按下进入免手持录制，再按一次结束。
3. WHEN 用户点击“恢复默认” THEN System SHALL 恢复为 `CmdOrCtrl+Shift+D`，Fn 不再触发听写。
4. WHEN 非 macOS 平台或托管 Web THEN System SHALL 不显示“使用 Fn 键”入口；页面不再显示该行的未实现徽标。

### 需求 6：外部 Google 日历叠加

**用户故事：** 作为用户，我希望在目标日历中叠加查看自己 Google 日历的只读事件，以便安排目标时避开已有日程。

#### 验收标准

1. WHEN 用户在插件中心安装并通过 OAuth 连接“Google 日历”插件 THEN System SHALL 保存连接并在令牌过期时自动刷新。
2. WHEN 客户端请求 `GET /api/v0/schedule/external/calendars?connectionId=<uuid>` THEN System SHALL 通过该连接调用 Google Calendar API 返回 `{ calendars: [{ id, name, primary }] }`；连接不存在/非 Google 日历/未就绪或上游失败时返回 `{ calendars: [], unavailable: { code, message } }`。
3. WHEN 客户端请求 `GET /api/v0/schedule/external?connectionId&calendarId&from&to[&busyOnly=true]` THEN System SHALL 返回 `{ items: TimeItem[] }`（`kind = "external_event"`、`editable = false`、全天事件 `allDay = true`；`busyOnly` 时标题为“Busy”）；时间范围非法（非递增或超过 93 天）返回 `400 invalid_range`。
4. WHEN 用户在“目标 → 日历”设置中选择账号、日历及“仅显示忙碌” THEN System SHALL 保存选择并让目标日历视图即时叠加只读外部事件；叠加不可用时在日历上方显示原因。
5. WHEN 外部事件存在 THEN System SHALL 不把它们写入 ICS/CalDAV 订阅，也不注入机器人上下文；页面不再显示该行的未实现徽标。

### 需求 7：插件开发（包导入/导出）与插件来源

**用户故事：** 作为插件开发者或高级用户，我希望在桌面端导入、校验、编辑、测试安装、导出插件包，并管理远程插件来源。

#### 验收标准

1. WHEN 用户在插件中心“管理”菜单进入“开发插件” THEN System SHALL 展示：按类型创建模板、导入 ZIP 或 `plugin.json`、加载文件夹、通过 URL 拉取，以及当前草稿列表。
2. WHEN 导入/拉取成功 THEN System SHALL 调用对应 `/api/v0/plugin-drafts/{archive|import|url}` 创建草稿并选中，展示名称、版本、连接器与技能数量及每个连接器的传输/认证方式。
3. WHEN 用户编辑包定义 JSON 并点击“校验并保存” THEN System SHALL 调用 `PUT /api/v0/plugin-drafts/{id}`；校验失败时展示服务端错误且不改变已安装版本。
4. WHEN 用户点击“安装测试”/“导出 ZIP”/“删除草稿”（二次确认） THEN System SHALL 分别调用 `/install`、`/export`（桌面端保存到本地文件、托管 Web 触发浏览器下载）、`DELETE`。
5. WHEN 用户进入“插件来源” THEN System SHALL 列出来源（名称、URL、启用状态、最近同步时间、目录条目数），支持新增、编辑、启停、刷新、删除；刷新后展示目录条目并可一键安装（条目含 `manifest` 时直接安装并记录 `sourceId`，含包 URL 时导入为草稿）。
6. WHEN 企业空间策略禁止自定义插件来源/草稿 THEN System SHALL 隐藏该入口（与原版 `allowCustomPluginSources` 一致）。

### 需求 8：位置共享

**用户故事：** 作为用户，我希望自主开启或关闭位置共享，让机器人在需要时读取我最近一次共享的位置。

#### 验收标准

1. WHEN 服务器启用位置功能（`BOTSEAT_LOCATION_ENABLED=1`） THEN System SHALL 在“通用 → 隐私”中显示“位置共享”开关、最近一次位置（时间、来源设备、精度）、“立即更新位置”与“清除位置”。
2. WHEN 用户切换开关 THEN System SHALL 以 `expectedRevision` 调用 `PUT /api/v0/location/sharing`；修订号冲突时重新读取状态并提示。
3. WHEN 共享开启且用户点击“立即更新位置”或发送消息（距上次上报超过 10 分钟） THEN System SHALL 获取本机定位并以 `PUT /api/v0/location`（`device = "computer"`、当前 `sharingRevision`）上报；定位失败不阻塞消息发送。
4. WHEN 机器人通过 `FindTools` + `CallTool` 调用 `GetUserLocation` THEN System SHALL 返回 `{ available: true, latitude, longitude, accuracyMeters?, capturedAt, ageMinutes, device }` 或 `{ available: false, reason }`；子代理调用被拒绝。
5. WHEN 服务器未启用位置功能 THEN System SHALL 显示说明（需管理员开启），不显示开关。
6. WHEN 新增 `GetUserLocation` THEN System SHALL 遵守工具注入规范：Tier 3 `builtin`、单一真源契约、服务端路由 Parity 与跨轮前缀稳定性测试通过。

### 需求 9：客户端/服务端版本不兼容提示

**用户故事：** 作为桌面端用户，当桌面端与服务端版本不兼容时，我希望立刻看到提示并能直接更新。

#### 验收标准

1. WHEN 桌面端登录个人空间后读取 `/api/v0/system/version` THEN System SHALL 按语义化版本判定 `compatible` / `update-recommended` / `client-update-required` / `server-update-required` / `unknown`。
2. WHEN 判定为 `client-update-required` 或 `server-update-required` THEN System SHALL 显示常驻警告提示，包含标题、说明、“桌面端 x · 服务端 y”版本信息与直接操作（更新桌面端 / 更新服务端 / 复制更新命令）及“详情”（跳转设置 → 更新）。
3. WHEN 判定为兼容、建议更新或未知 THEN System SHALL 不显示该提示（建议更新只在更新设置中体现）。
4. WHEN 运行于托管 Web 或企业空间 THEN System SHALL 不显示该提示（与原版一致）。

### 需求 10：长对话虚拟化时间线

**用户故事：** 作为长期使用同一会话的用户，我希望上千条消息的对话依然滚动流畅、切换迅速。

#### 验收标准

1. WHEN 对话条目超过阈值（120 条） THEN System SHALL 只渲染视口附近的条目（上下各保留超扫描区），其余用测量/估算高度的占位撑开。
2. WHEN 处于底部跟随状态并有新消息或流式输出 THEN System SHALL 保持贴底；用户向上滚动后不被强制拉回。
3. WHEN 条目高度变化（图片加载、流式增长、展开卡片） THEN System SHALL 更新测量并保持当前可视锚点不跳动。
4. WHEN 对话条目不超过阈值 THEN System SHALL 保持现有全量渲染行为。

### 需求 11：消息表情回应

**用户故事：** 作为用户，我希望看到机器人和我对消息的表情回应，并能自己添加或取消回应。

#### 验收标准

1. WHEN 消息 `metadata.reactions` 非空 THEN System SHALL 在消息气泡下方显示回应胶囊（表情 + 数量），本人已回应的高亮。
2. WHEN 用户点击胶囊或从悬停快捷表情/表情面板选择表情 THEN System SHALL 调用 `POST /api/v0/channel-messages/{id}/reaction` 切换本人回应，并立即更新显示。
3. WHEN 机器人调用 `ReactToMessage` 或其他端回应 THEN System SHALL 通过事件流实时更新对应消息的回应，无需刷新。
4. WHEN 消息为系统/目标通知类 THEN System SHALL 不提供回应入口（与原版一致）。

### 需求 12：文案、徽标与验收

**用户故事：** 作为中英文用户，我希望所有新增界面都有完整翻译，且不再看到上述“未实现”标记。

#### 验收标准

1. WHEN 切换中/英文 THEN System SHALL 所有新增文案均有对应翻译，无英文键名泄漏。
2. WHEN 打开设置页 THEN System SHALL 需求 1–6 对应的 6 行均不再出现未实现徽标。
3. WHEN 完成实现 THEN System SHALL 在真实 macOS 桌面端与托管 Web（适用项）上完成中英文端到端验收并记录于 `docs/20261225-实机端到端验收记录.md`。
