# 任务清单 - Slack 个人账号接入与新消息唤醒（人话版）

状态：In Review

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住
- `IN_REVIEW`：已经有结果，等复核
- `DONE`：已经完成，并且已经回写状态
- `CANCELLED`：取消，不做了，但要写原因

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每完成一项立即同步更新。

---

## 阶段 1：设计定稿与核心契约 / 安全基座

- [x] 1.1 完成 Spec 010.8 中文规格文档与功能对账变更建议
  - 状态：DONE
  - 这一步到底做什么：先写清无二维码场景下的一键 Chrome 导入、手动粘贴降级、过期重连提示、RTM/轮询新消息唤醒、加密零泄漏与 Tier 3 契约设计。
  - 做完你能看到什么：`specs/010.8-Slack个人账号接入与新消息唤醒/` 下齐备 `README.md`、`requirements.md`、`design.md`、`tasks.md` 与 `docs/20261225-功能对账矩阵变更建议.md`。
  - 先依赖什么：无
  - 开始前先看：`specs/000-Spec规范/Spec模板/`、`specs/010.5-WhatsApp个人账号与常驻连接器运行时/design.md`、`specs/013.1-桌面端宿主机桥接接入/design.md`
  - 主要改哪里：`specs/010.8-Slack个人账号接入与新消息唤醒/*`
  - 这一步先不做什么：不直接编辑 `feature-parity-matrix.md`。
  - 怎么算完成：需求、设计、任务可逐项追踪。
  - 怎么验证：文档走查。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` 全文

- [x] 1.2 扩展核心触发器、集中脱敏器与常驻监督器内存态密钥通道
  - 状态：DONE
  - 这一步到底做什么：在 `botseat-core` 中增加 `slack-stealth` 触发器（频道/DM/用户/全工作区）与 `PersistentConnectorSpec` 的非序列化 `secret_env`；在 `botseat-plugins` 中强化 `redactor.rs` 屏蔽 `xox*-` 令牌，并在 `supervisor.rs` 支持仅内存态注入 `secret_env` 且保证 `supervisor.json` 与日志零明文；在 `botseat-db` 中补齐 Portable Archive 与企业离职交接隔离。
  - 做完你能看到什么：常驻连接器可以安全接收加密来源的运行时凭据且绝不落盘；Slack 触发器支持按频道、私信或全工作区精确匹配；导入归档和离职交接均安全隔离。
  - 先依赖什么：1.1
  - 开始前先看：`requirements.md` 需求 4、需求 5；`design.md` §2.2、§3.2
  - 主要改哪里：
    - `crates/botseat-core/src/plugin_triggers.rs`
    - `crates/botseat-plugins/src/redactor.rs`
    - `crates/botseat-plugins/src/supervisor.rs`
    - `crates/botseat-plugins/src/mcp_client.rs`
    - `crates/botseat-db/src/archive/mod.rs`
    - `crates/botseat-db/src/repos/spec011_handover.rs`
  - 这一步先不做什么：暂不实现 Slack 具体工具逻辑与 HTTP 路由。
  - 怎么算完成：单测验证 `secret_env` 不写入 `supervisor.json`、脱敏器屏蔽 `xoxc-`/`xoxd-`、Slack 触发器与隔离逻辑全绿。
  - 怎么验证：`cargo test -p botseat-core plugin_triggers`、`cargo test -p botseat-plugins supervisor redactor`
  - 对应需求：`requirements.md` 需求 4、需求 5
  - 对应设计：`design.md` §2.2、§3.2、§6.1

---

## 阶段 2：纯 Rust Slack 连接器、双模新消息监听与目录注册

- [x] 2.1 实现纯 Rust `slack-stealth` 连接器（Web API、10 工具、RTM/轮询双模监听与持久化队列）
  - 状态：DONE
  - 这一步到底做什么：在 `crates/botseat-plugins/src/connectors/slack/` 下完整实现 Slack Web API 客户端（含 `xoxd -> xoxc` 换取与多工作区解析、过期错误分类）、持久化 `inbound-events.json` 出站队列、RTM WebSocket 优先 + Web API 水位轮询自动降级监听器、10 个 Bot 工具 + `slack_poll_events` 宿主工具，以及并发 stdio JSON-RPC 2.0 入口。
  - 做完你能看到什么：`botseat-connector slack-stealth` 与 `botseat-daemon connector slack-stealth` 可独立运行，并发处理工具调用与 20 秒长轮询。
  - 先依赖什么：1.2
  - 开始前先看：`requirements.md` 需求 2、需求 3、需求 4；`design.md` §2.1、§2.5.4、§3.3.2
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/slack/*`
    - `crates/botseat-plugins/src/connectors/mod.rs`
    - `crates/botseat-plugins/src/bin/botseat-connector.rs`
    - `crates/botseat-daemon/src/main.rs`
  - 这一步先不做什么：暂不接入服务端 HTTP 路由与桌面前端。
  - 怎么算完成：针对本地模拟 Slack HTTP + WS 服务器完成全部 10 工具、只读过滤、宿主工具拦截、RTM 与轮询双模唤醒、过期检测与零泄漏单测。
  - 怎么验证：`cargo test -p botseat-plugins slack`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4
  - 对应设计：`design.md` §2.1、§2.5.4、§3.3.2、§5.1

- [x] 2.2 注册 `slack-stealth` 内置插件清单、权限策略、本地化与机器人技能
  - 状态：DONE
  - 这一步到底做什么：在内置插件目录注册 `slack-stealth`（含 `SLACK_BROWSER_TOKEN`、`SLACK_SESSION_COOKIE`、`SLACK_READ_ONLY`、`SLACK_WATCH_POLL_SECONDS`、长轮询事件声明、中英文本地化与 `skills/slack-stealth/SKILL.md`），并在 `ToolPermissionGate` 中对齐个人消息发送行为与隔离边界。
  - 做完你能看到什么：插件中心可见 `Slack`（`slack-stealth`）内置插件，分类归入通讯协作，机器人具备订阅与使用技能说明。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 3；`design.md` §2.4、§3.3.2
  - 主要改哪里：
    - `crates/botseat-plugins/src/connectors/catalog.rs`
    - `crates/botseat-plugins/src/connectors/locales.rs`
    - `crates/botseat-plugins/src/permission_gate.rs`
    - `crates/botseat-plugins/plugins/slack-stealth/*`
  - 这一步先不做什么：不修改 `crates/botseat-server/src/plugins/lifecycle.rs`。
  - 怎么算完成：内置目录校验测试全绿，工具清单与宿主隔离断言通过。
  - 怎么验证：`cargo test -p botseat-plugins manifest_and_gate_tests`
  - 对应需求：`requirements.md` 需求 3
  - 对应设计：`design.md` §2.4、§3.3.2

---

## 阶段 3：服务端一键 Chrome 导入、Worker 长轮询唤醒与桌面端界面

- [x] 3.1 实现服务端一键 Chrome 发现/审批/导入端点、手动连接校验与过期自动转 `needs_auth`
  - 状态：DONE
  - 这一步到底做什么：新增 `slack_chrome.rs` 并挂载 `/api/plugin-connections/{id}/slack-chrome/{discover,connect}` 路由，串联宿主机桥接 `RequestCookieOriginApproval` 与 `approval_requests(kind = 'host_action')` 所有者审批门禁；在 `connections.rs` 与 `plugins/mod.rs` 支持为常驻连接器安全注入内存态 `secret_env`、验证 `auth.test` 并统一将 `slack_session_expired` 收敛为 `needs_auth` 状态与事件通知。
  - 做完你能看到什么：服务端完整支持“本机 Chrome 一键审批导入”与“手动粘贴令牌”，任何接口与事件均不回传明文凭据；过期立即切回 `needs_auth`。
  - 先依赖什么：2.2
  - 开始前先看：`requirements.md` 需求 1、需求 2、需求 5；`design.md` §2.5.1、§2.5.2、§2.5.3、§3.3.1
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/slack_chrome.rs`
    - `crates/botseat-server/src/plugins/mod.rs`
    - `crates/botseat-server/src/plugins/connections.rs`
  - 这一步先不做什么：绝不触碰 `crates/botseat-server/src/plugins/lifecycle.rs`。
  - 怎么算完成：PG17 集成测试跑通真实 `HostBridgeWorker` + `ChromeCookieCollector` 审批导入、多工作区选择、手动连接、过期自动转 `needs_auth` 与零明文检查。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec010_8_slack_e2e`
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 5
  - 对应设计：`design.md` §2.5.1、§2.5.2、§2.5.3、§3.3.1

- [x] 3.2 打通 Worker Tier 3 桥接、长轮询新消息唤醒与后台过期收敛
  - 状态：DONE
  - 这一步到底做什么：更新 `DbPluginToolBridge`、`LongPollSupervisor` 与 `PluginEventPoller`，为 `slack-stealth` 在内存中解密注入 `secret_env`、按 `SLACK_READ_ONLY` 裁剪写工具、执行 `slack_poll_events` 整数游标长轮询与 `subscription_since` 水印过滤，并在后台遇到 `slack_session_expired` 时自动置连接为 `needs_auth`、停止常驻进程并发出事件通知。
  - 做完你能看到什么：新消息到达 Slack 频道、私信或全工作区时实时唤醒匹配例程，同 Epoch 前缀稳定零漂移，过期会话自动停止轮询并提示重连。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md` 需求 2、需求 3、需求 4；`design.md` §2.5.3、§2.5.4、§6.4、§6.5
  - 主要改哪里：
    - `crates/botseat-worker/src/plugins/runtime_bridge.rs`
    - `crates/botseat-worker/src/plugins/event_poller.rs`
  - 这一步先不做什么：不新增顶层 Tier 1 工具。
  - 怎么算完成：PG17 集成测试跑通频道/DM/全工作区唤醒、去重、时间水印、跨账号隔离、后台过期收敛及 `spec004_2_prefix_and_parity` 前缀稳定性回归。
  - 怎么验证：`bash scripts/test-db.sh -p botseat-worker --test spec010_8_slack_wake_pg`、`bash scripts/test-db.sh -p botseat-worker --test spec004_2_prefix_and_parity`
  - 对应需求：`requirements.md` 需求 2、需求 3、需求 4
  - 对应设计：`design.md` §2.5.3、§2.5.4、§6.4、§6.5

- [x] 3.3 实现桌面端 Slack 一键 Chrome 连接、内联审批、过期重连横幅与手动降级 UI
  - 状态：DONE
  - 这一步到底做什么：在桌面端新增 `SlackConnectBlock.tsx` 并挂载到 `ConnectionPanel.tsx`，补齐 `api-client.ts`、`types.ts`、图标与中英文 i18n 文案，支持本机 Chrome 探测、内联所有者审批确认、多工作区选择、会话过期重连横幅以及手动粘贴令牌降级。
  - 做完你能看到什么：桌面端打开 Slack 插件即可直接一键连接本机 Chrome、在过期时看到明确重连提示、并可随时切换到手动令牌粘贴。
  - 先依赖什么：3.1
  - 开始前先看：`requirements.md` 需求 1、需求 2；`design.md` §2.5.1、§2.5.3
  - 主要改哪里：
    - `apps/desktop/src/features/plugins/SlackConnectBlock.tsx`
    - `apps/desktop/src/features/plugins/ConnectionPanel.tsx`
    - `apps/desktop/src/lib/api-client.ts`
    - `apps/desktop/src/lib/types.ts`
    - `apps/desktop/src/i18n/{en-US,zh-CN}.ts`
    - `apps/desktop/src/assets/plugin-icons/slack-stealth.svg`
  - 这一步先不做什么：不修改无关页面与全局导航。
  - 怎么算完成：`npx tsc --noEmit` 与新增 Vitest 组件单测全绿。
  - 怎么验证：`cd apps/desktop && npx tsc --noEmit && npx vitest run src/features/plugins/__tests__/SlackConnectBlock.test.tsx`
  - 对应需求：`requirements.md` 需求 1、需求 2
  - 对应设计：`design.md` §2.5.1、§2.5.3

---

## 阶段 4：全量工程门禁、真实链路验收与独立复核移交

- [x] 4.1 执行全量工程门禁、复核整改与本地端到端验收记录
  - 状态：DONE
  - 这一步到底做什么：运行 `cargo fmt --check`、覆盖全部改动 Crate 的 `cargo clippy --all-targets -- -D warnings`、`cargo deny check`、全部新增与回归 PG17 集成测试（Slack Server E2E、Slack Worker Wake/Restart/FP-082/Archive/Handover、上轮 `spec004_2` Parity/Prefix）、桌面端类型与测试检查，完成第 1、2 轮及终轮独立复核整改（含 `Notify::enable()` 唤醒竞态、Supervisor TOCTOU、空 `priorityChannels: []` 清空、多优先频道轮转槽位保留、单引号 `JSON.parse` / 真实子域回退 / 长 `Retry-After` 直返与 `design.md` §8.3 合并清单），并撰写诚实的 `docs/20261225-验收记录.md`。
  - 做完你能看到什么：所有可本地自动验证的真实端到端测试全部通过并附真实命令输出；真实外部 Slack 账号相关项明确标记 `BLOCKED`。
  - 先依赖什么：3.2、3.3
  - 开始前先看：`requirements.md` 成功定义；`design.md` §7、§8.3
  - 主要改哪里：`specs/010.8-Slack个人账号接入与新消息唤醒/docs/20261225-验收记录.md`
  - 这一步先不做什么：不伪造真实外部 Slack 账号验收通过，不自行宣布 Spec 结束。
  - 怎么算完成：全部工程门禁通过，各轮复核整改全部落地并验证，验收记录真实完整。
  - 怎么验证：运行各检查命令并留存证据。
  - 对应需求：`requirements.md` 全部需求
  - 对应设计：`design.md` §7、§8.3

- [ ] 4.2 真实外部 Slack 个人账号真机联调验收（外网账号依赖）
  - 状态：BLOCKED
  - 阻塞原因：当前工作环境未提供已登录的真实个人 Slack 工作区测试账号，无法执行针对外部 `slack.com` 生产服务器的真机 Chrome Cookie 导入、实盘频道/私信收发消息、外网 RTM/轮询实时唤醒及真实登出会话过期验收。
  - 这一步到底做什么：在拥有真实个人 Slack 测试账号的本机 Chrome + BotSeat 栈上完成外网全链路真机验收。
  - 做完你能看到什么：真实 Slack 账号从一键 Chrome 授权导入、读/搜/发/回应、新消息唤醒到过期重连全部实测通过。
  - 先依赖什么：4.1、外部提供真实测试 Slack 账号
  - 开始前先看：`design.md` §7.3、§8.2
  - 主要改哪里：`specs/010.8-Slack个人账号接入与新消息唤醒/docs/20261225-验收记录.md`
  - 这一步先不做什么：严禁以模拟测试冒充真机外网验收。
  - 怎么算完成：真实个人 Slack 账号 5 项外网真机验收全部通过。
  - 怎么验证：真机实测并回填验收记录。
  - 对应需求：`requirements.md` 需求 1、需求 2、需求 3、需求 4
  - 对应设计：`design.md` §7.3、§8.2
