# 需求文档 - 插件连接配置与桌面端可用性

状态：Draft

## 简介

[Spec 010](../010-插件扩展MCP与外部消息/README.md) 已在服务端完成 27 个内置插件的清单、连接器运行时、连接配置/扫码配对/OAuth/测试连接/通知测试等全部接口。桌面端的插件中心（悬浮模态框，浏览/分类/已安装/技能）也已完成，但**没有任何一处调用 `/api/plugin-connections/*`**：

- 推送渠道装上后没有地方填 Webhook 地址或令牌；
- 微信、钉钉、飞书没有扫码配对入口；
- 邮箱、GitHub、思源、Home Assistant、NAS、Bitwarden 没有地方填服务器地址或密钥，也没有“测试连接”；
- 装好的插件永远停在“待配置 / 未连接”，机器人调用不了其工具。

本 Spec 补齐桌面端“从安装到可用”的最后一公里：安装后在插件详情内完成连接配置、授权/配对、测试、断开/重连，让用户不借助任何外部工具就能把插件真正用起来，并经真实账号验收。

目标用户：个人空间与企业空间的普通成员（企业空间仅限 Hub 放行的插件，策略行为沿用 Spec 011，不在本 Spec 改动）。

## 术语表

- **System**：BotSeat 桌面端（`apps/desktop`）与其调用的 BotSeat Server 插件接口。
- **连接（Connection）**：`plugin_connections` 中的一条记录，一个插件可有一个或多个连接（多账号）。
- **配置项（Setup Field）**：插件清单 `connections[].setup.fields` 与 `setupFields` 中声明的字段，含 `secret`、`required`、`default`、`format`。
- **连接状态**：`ready` / `needs_auth` / `error` / `revoked` / `disconnected`。
- **设备配对（Device Link）**：二维码扫码配对，经 `device-link/poll`、`device-link/cancel` 轮询（微信、钉钉、飞书）。
- **连接面板（Connection Panel）**：插件详情面板内承载上述全部操作的区域。

## 范围说明

### In Scope

- 详情面板内的连接面板：按清单自动生成配置表单、保存、连接、断开、重连、测试连接；
- 密钥字段“已配置 / 保持 / 替换 / 清除”语义，永不回显明文；
- 扫码配对（二维码展示、轮询、过期刷新、取消）、DSH-WEB 局域网配对；
- OAuth（服务端驱动的授权链接与回调）与手工令牌授权；
- 推送渠道：通知订阅开关与“发送测试通知”；
- 多账号：添加/删除同一插件的额外账号；
- 安装后自动进入配置、“已安装”页“需要处理”一键直达配置；
- 状态实时刷新与可读的错误提示（含 `last_error`）；
- 至少 3 个插件用真实账号/真实服务走通端到端，机器人能调用其工具。

### Out of Scope

- 新增或迁移更多插件（海外长尾仍由 Spec 010 需求 9 的平台杠杆承接）；
- 企业空间插件目录改用 Hub 目录、企业安装走 Hub install-check、企业“允许自定义 MCP”策略入口（单独按 Spec 011 处理）；
- 外部消息绑定、通知订阅的高级路由规则编辑（仅做启用/停用与测试）；
- 外部发送草稿审阅卡片（已在聊天内实现，不重做）。

## 需求

### 需求 1：按清单生成连接配置表单

**用户故事：** 作为用户，我希望安装插件后在详情里直接看到需要填写的字段，以便无需查文档就能完成配置。

#### 验收标准

1. WHEN 打开已安装插件的详情面板 THEN System SHALL 读取其清单配置项并渲染表单，字段标签优先 `label`，必填项有明确标识，`default` 预填。
2. WHEN 字段 `secret = true` THEN System SHALL 以密码框展示；已配置的密钥显示“已配置”占位，保存时按 `keep`（未改动）/`replace`（输入新值）/`clear`（点击清除）提交，永不展示或回传明文。
3. WHEN 字段声明 `format`（如 `url`、`email`）THEN System SHALL 做基础格式校验并在提交前提示，不通过时不发送请求。
4. WHEN 保存成功 THEN System SHALL 刷新连接状态并提示结果；WHEN 服务端返回错误 THEN System SHALL 显示可读错误并保留已填内容。
5. WHEN 插件清单没有任何配置项 THEN System SHALL 只显示连接状态与连接按钮，不渲染空表单。

### 需求 2：连接生命周期与测试

**用户故事：** 作为用户，我希望能连接、断开、重连并测试插件，以便确认它真的可用。

#### 验收标准

1. WHEN 点击“连接” THEN System SHALL 调用连接接口并在状态变为 `ready` 前显示进行中；失败时显示 `last_error`。
2. WHEN 点击“测试连接” THEN System SHALL 调用测试接口并展示成功或失败原因，不改变已保存配置。
3. WHEN 点击“断开”或“重新连接” THEN System SHALL 调用对应接口并刷新状态；断开需二次确认。
4. WHEN 连接处于 `needs_auth`、`error`、`revoked` THEN System SHALL 在卡片、已安装行与详情面板统一显示对应状态并给出下一步操作按钮（授权 / 重试 / 重新配置）。
5. WHEN 存在 `needs_auth` 连接 THEN System SHALL 每 2 秒轮询批量状态接口直至离开该状态；关闭插件中心即停止轮询。

### 需求 3：扫码配对

**用户故事：** 作为用户，我希望扫码就能接入微信、钉钉、飞书，以便不用手填复杂凭据。

#### 验收标准

1. WHEN 连接存在设备配对会话 THEN System SHALL 展示二维码（或服务端返回的配对链接）与说明文字，并轮询 `device-link/poll`。
2. WHEN 二维码过期 THEN System SHALL 自动展示服务端轮换后的新二维码；WHEN 用户取消 THEN System SHALL 调用 `device-link/cancel` 并回到未连接。
3. WHEN 配对成功 THEN System SHALL 立即刷新为 `ready` 并提示。
4. WHEN 插件为 DSH-WEB THEN System SHALL 提供“局域网一键配对”，调用 `dsh-pair` 并展示结果。

### 需求 4：OAuth 与令牌授权

**用户故事：** 作为用户，我希望用浏览器授权 Notion、用令牌接入 GitHub，以便使用我自己的账号。

#### 验收标准

1. WHEN 插件鉴权为 OAuth THEN System SHALL 调用 `authenticate` 取得授权链接，桌面端用系统浏览器打开，网页版新窗口打开，并显示“等待授权”及取消按钮；回调完成后状态自动变为 `ready`。
2. WHEN 回调页无法自动回传（如远程服务端）THEN System SHALL 提供手工粘贴授权码/回调链接的输入框并调用手工认证接口。
3. WHEN 插件鉴权为令牌 THEN System SHALL 通过需求 1 的密钥字段录入，保存后可直接连接。
4. WHEN 用户取消授权 THEN System SHALL 调用 `authenticate/cancel` 并回到未连接。

### 需求 5：推送渠道配置与测试通知

**用户故事：** 作为用户，我希望配置 Bark、Telegram 等推送渠道并发测试通知，以便确认任务结果能推到我手机。

#### 验收标准

1. WHEN 打开消息推送类插件详情 THEN System SHALL 在配置表单之外显示“通知订阅”开关（启用/停用）与订阅类别说明。
2. WHEN 点击“发送测试通知” THEN System SHALL 调用 `notifications/test` 并显示送达结果（成功、失败原因）。
3. WHEN 渠道未配置完成 THEN System SHALL 禁用测试按钮并提示先完成必填项。

### 需求 6：多账号

**用户故事：** 作为用户，我希望同一个插件接入多个账号（如两个邮箱），以便分别使用。

#### 验收标准

1. WHEN 插件允许多账号 THEN System SHALL 在连接面板按账号分组展示，每个账号独立的状态、配置与操作。
2. WHEN 点击“添加账号” THEN System SHALL 调用账号创建接口，新账号以账号标签区分并立即进入配置。
3. WHEN 删除账号 THEN System SHALL 二次确认后调用删除接口；删除最后一个账号时保留插件安装态。

### 需求 7：入口与引导

**用户故事：** 作为用户，我希望安装后被引导去配置，已安装页能一眼看到谁需要处理。

#### 验收标准

1. WHEN 安装需要配置的插件成功 THEN System SHALL 自动打开该插件详情并定位到连接面板。
2. WHEN 在“已安装”页点击“需要处理”分组的插件 THEN System SHALL 打开详情并聚焦未完成的配置步骤。
3. WHEN 插件无需任何配置（无配置项、无鉴权）THEN System SHALL 在安装后直接显示“已就绪”。
4. WHEN 企业空间插件为 Hub 托管只读 THEN System SHALL 仅展示状态，不显示可编辑的配置与危险操作。

### 需求 8：真实环境验收

**用户故事：** 作为产品负责人，我希望这些插件被真实账号验证过，以便确认“可以直接使用”。

#### 验收标准

1. WHEN 验收 THEN System SHALL 至少用真实服务走通：1 个推送渠道（收到真实通知）、邮箱（真实 IMAP/SMTP 读取与草稿发送）、GitHub（令牌连接并列出仓库）。
2. WHEN 连接 `ready` THEN 机器人 SHALL 能在对话中调用该插件的工具并得到真实结果。
3. WHEN 验收完成 THEN System SHALL 在 `docs/acceptance-result.md` 记录每个插件的验证方式、结果与未通过原因；未验证的插件明确标记为“未验证”，不得宣称可用。

## 非功能需求

### 非功能需求 1：性能

1. WHEN 打开插件详情 THEN System SHALL 在 300 ms 内显示骨架并在 1.5 s 内完成配置与状态加载（本地服务端）。
2. WHEN 轮询状态 THEN System SHALL 合并请求为一次批量调用，且同一时刻最多一个轮询定时器。

### 非功能需求 2：可靠性

1. WHEN 服务端不可达或接口报错 THEN System SHALL 显示可重试的错误，不使界面崩溃（沿用 Spec 010 之后“字段缺失兜底”原则）。
2. WHEN 保存、连接、测试并发点击 THEN System SHALL 串行化同一连接的操作，避免状态错乱。

### 非功能需求 3：可维护性与安全

1. WHEN 新增内置插件 THEN System SHALL 仅依赖清单即可出现可用配置表单，无需新增专用前端代码（专用面板只用于扫码、OAuth、通知测试等交互流程）。
2. WHEN 处理密钥 THEN System SHALL 不写入日志、本地缓存或错误提示；仅保留 Spec 010 已有的服务端边界，不新增额外门禁。

## 成功定义

- 27 个内置插件中，需要配置的插件都能在桌面端完成配置并到达 `ready` 或明确的失败原因；
- 验收清单（需求 8）3 个真实服务全部通过，机器人调用成功；
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、前端 `tsc` 与 `vitest` 通过，插件相关服务端测试在临时 PG17 通过；
- 独立复核最多 2 轮后无遗留阻断项。
