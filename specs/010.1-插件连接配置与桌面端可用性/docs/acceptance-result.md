# 验收结果记录（Spec 010.1 任务 4.2）

> 更新日期：2026-12-23
> 说明：按照 Spec 010.1 需求 8.3 要求，真实账号验收项在获得用户提供的真实测试账号前不得伪造结果，以下如实区分**已通过模拟服务/演示模式验证的项**与**待用户提供真实账号后验证（未验证）的项**。

## 1. 必验 3 项真实账号验收状态（需求 8.1 / 8.2）

| 必验项 | 插件 Key | 当前验收状态 | 说明与阻塞原因 |
| --- | --- | --- | --- |
| 1 个推送渠道（真实通知送达） | `bark-notify` / `feishu-notify` / `telegram-notify` 等 | **待用户提供真实账号后验证（未验证）** | 开发环境无真实推送设备/群机器人凭据。已在临时 PG17 + 本地 Mock HTTP 服务跑通 `bark-notify` 配置、`notifications/test` 真实 HTTP 投递，以及前端 `NotificationBlock` 订阅开关、未配置禁用与送达反馈测试。 |
| 邮箱（真实 IMAP/SMTP 读取与草稿发送） | `email` | **待用户提供真实账号后验证（未验证）** | 开发环境无真实测试邮箱凭据。已在临时 PG17 集成测试覆盖 `email` 连接配置、邮件草稿审阅链路，以及前端表单 `email` 格式校验、多账号增删保留安装态、安装后自动定位配置测试。 |
| GitHub（真实 PAT 令牌连接并列出仓库 + 机器人调用） | `github` | **待用户提供真实账号后验证（未验证）** | 开发环境无真实 GitHub Fine-Grained PAT。已在前端组件测试与演示适配器验证 PAT 密钥 `keep/replace/clear` 不回显、连接/测试/断开二次确认与状态刷新。 |

## 2. 其余 24 个内置插件真实环境状态

- `wechat`、`feishu-bot`、`dingtalk-bot`、`dingtalk-workspace`、`bitwarden`、`notion`、`webdav-nas`、`siyuan`、`home-assistant`、`dsh-web`、`codex-host`、`amap`、`openstreetmap`、`gotify-notify`、`ntfy-notify`、`pushplus-notify`、`serverchan-notify`、`smtp-notify`、`discord-notify`、`wecom-notify`、`dingtalk-notify`、`t3-code` 等：
  - **真实上游账号状态**：**未验证**（依赖对应外部服务或真实账号）。
  - **清单与界面能力覆盖**：所有内置插件均由 `SetupForm` 清单驱动自动生成配置表单，无需前端插件分支；专用交互（`DeviceLinkBlock`、`AuthBlock`、`NotificationBlock`、多账号、零配置就绪、企业只读态）均已通过自动化测试验证。

## 3. 本地模拟服务、质量门禁、自动化测试与视觉走查结果

| 验证项 | 验证命令 / 方式 | 结果 | 真实输出与证据摘要 |
| --- | --- | --- | --- |
| 前端 TypeScript 类型检查 | `cd apps/desktop && npx tsc --noEmit -p .` | **通过** | 退出码 `0`（`TSC_OK`，零类型错误） |
| 前端插件单元测试与集成测试 | `cd apps/desktop && npx vitest run --reporter=verbose src/test/plugin-connections.test.tsx src/test/features-2-2.test.tsx` | **通过** | `Test Files 2 passed (2)`、`Tests 23 passed (23)`（`plugin-connections.test.tsx` 13/13、`features-2-2.test.tsx` 10/10，耗时 2.48s，零 `act()` 警告）；覆盖规范化兜底、50 ID 分片、单一 2s 轮询定时器、FIFO 串行、密钥 `keep/replace/clear` 清除与 `savedNotice` 保留、`TELEGRAM_PROXY_URL` `socks5://` 放行、桌面 OAuth `state` 统一与失败释放回环、网页 OAuth 弹窗保留 `window.opener` 与 `postMessage` 回调、通知订阅开关与 `feishu-bot` 隐藏测试按钮、纯技能提示、多账号增删保留安装态、安装引导与企业只读态 |
| Rust 格式化检查（本 Spec 修改的 8 个文件） | `rustfmt --edition 2024 --check crates/botseat-plugins/src/connectors/{notify_shared,mod,dispatcher,catalog}.rs crates/botseat-server/src/plugins/{connections,oauth_and_device,lifecycle}.rs crates/botseat-server/tests/spec010_plugins_server_pg.rs` | **通过** | 退出码 `0`（`RUSTFMT_OK`，无格式差异） |
| Rust Clippy 静态检查 | `cargo clippy -p botseat-plugins -p botseat-server --all-targets -- -D warnings` | **通过** | 退出码 `0`（`Finished dev profile in 22.34s`，零警告） |
| `botseat-plugins` 单元测试 | `cargo test -p botseat-plugins --lib` | **通过** | `test result: ok. 8 passed; 0 failed`（含 `builtin_catalog_declares_email_and_url_field_formats`，校验邮箱/URL 格式与 `TELEGRAM_PROXY_URL` 为 `None`） |
| 服务端插件 PG17 集成测试 | `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`（临时 PG17 容器 + 本地 Mock 上游） | **通过** | `test result: ok. 3 passed; 0 failed`（耗时 2.41s，容器 23s 自动销毁）；覆盖 `/api/v0/plugin-management`、批量状态 `deviceLinkState`、`GET /notifications` 默认关闭态、`bark-notify` 配置与真实 Mock 通知投递、Bark/PushPlus/Ntfy 缺凭据返回 400、OAuth 透传 `state` 与 `postMessage` 回调页、自定义 HTTP/stdio MCP 删光账号重建连接并保留 `url`/`command`/`args` |
| Daemon 黑盒回归测试 | `bash scripts/test-db.sh -p botseat-daemon --test spec010_plugins_security_and_mcp --test spec011_enterprise_e2e`（临时 PG17 容器） | **通过** | `spec010_plugins_security_and_mcp` `2 passed; 0 failed`（1.22s）+ `spec011_enterprise_e2e` `5 passed; 0 failed`（1.43s），确认安全门禁与企业策略零回退 |
| 亮/暗色与窄屏视觉核对 | Playwright Headless Chromium 截图人工核查（亮色 1280×900、暗色 1280×900、窄屏 390×844） | **通过** | 0 个页面报错；走查中发现并补齐了 `.bs-plugin-conn-input` 输入框边框样式，复拍确认亮/暗色与窄屏布局清晰无溢出；临时截图与 harness 已全部清理 |

## 4. 独立复核与整改记录（任务 4.4）

- **第 1 轮复核（11 项：P0-1～P0-5、P1-6～P1-8、P2-9～P2-11）**：已全部整改并通过第 2 轮核实生效。
- **第 2 轮复核（需整改）已全部整改完毕**：
  - **P0（网页版 OAuth 弹窗保留 `window.opener`）**：`AuthBlock.tsx` 桌面端保持走 `bridge.openExternalUrl`，网页端改用 `window.open(started.authorizationUrl, "_blank")` 不传 `noopener`/`noreferrer`，保留 `window.opener` 供同源回调页 `postMessage` 触发；`host-bridge.ts` 普通外链继续保持 `noopener,noreferrer`。已补单测断言 `window.open` 参数不含 `noopener`/`noreferrer`。
  - **P1（`TELEGRAM_PROXY_URL` 不拦截 `socks5://`）**：`catalog.rs::infer_field_format` 对 `TELEGRAM_PROXY_URL` 返回 `None`，避免前端 `http`/`https`-only URL 校验拦截 `socks5://`/`socks5h://` 代理。已补 Rust 与前端 `SetupForm` 测试。
  - **P2-1（自定义 MCP 重建默认连接写回 `url`/`command`/`args`）**：`lifecycle.rs::install_plugin` 在为非内置插件创建默认连接时，将 `manifest.connections[0]` 的 `endpoint`→`config["url"]`、`command`→`config["command"]`、`args`→`config["args"]` 写回（不影响内置插件分发逻辑）。已在 `spec010_plugins_server_pg.rs` 补充 HTTP 与 stdio 自定义 MCP 断言。
  - **P2-2（桌面端 OAuth 启动失败释放回环监听）**：`AuthBlock.tsx` 在 `bridge.pluginOAuthStart` 成功但后续 `api.startPluginOAuth` 失败（或组件卸载）时调用 `bridge.pluginOAuthCancel(startedFlowId).catch(() => {})` 释放回环端口，已补单测覆盖。
  - **P2-3（文档同步）**：已在本节与 `tasks.md` 4.3 补齐全部真实门禁命令输出与最新测试计数（23/23）。
- 状态：**第 2 轮整改已完成，待复核者确认最终结论**（任务 4.2 保持 `BLOCKED` 等待用户提供真实测试账号；任务 4.4 保持 `TODO`，不自行标 `DONE`）。
