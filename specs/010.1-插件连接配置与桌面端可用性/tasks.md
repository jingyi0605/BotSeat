# 任务清单 - 插件连接配置与桌面端可用性（人话版）

状态：Draft

## 这份文档是干什么的

让人快速知道：先做什么、后做什么、每一步改什么、怎么判断真的完成。

## 状态说明

- `TODO`：还没开始
- `IN_PROGRESS`：正在做
- `BLOCKED`：被外部问题卡住（必须写清卡在哪里）
- `IN_REVIEW`：已有结果，等复核
- `DONE`：已完成并已回写状态
- `CANCELLED`：取消（必须写原因）

规则：只有 `状态：DONE` 的任务才能勾选成 `[x]`；每做完一个任务必须立刻更新这里。

---

## 阶段 1：接口层与数据准备

- [x] 1.1 核对服务端接口缺口
  - 状态：DONE
  - 这一步到底做什么：对照 `design.md` §3.3，逐个调用连接相关接口，确认返回里有设备配对状态、最近错误、通知订阅默认态；有缺口则做最小服务端补充。
  - 做完你能看到什么：一份缺口结论写进 `docs/api.md`，必要的服务端补丁与测试。
  - 先依赖什么：无
  - 开始前先看：
    - `requirements.md` 需求 2、3、5
    - `design.md` §3.3「接口」
    - `../010-插件扩展MCP与外部消息/docs/connectors-and-protocols.md`
  - 主要改哪里：
    - `crates/botseat-server/src/plugins/lifecycle.rs`、`connections.rs`（仅在确有缺口时）
    - `specs/010.1-插件连接配置与桌面端可用性/docs/api.md`
  - 这一步先不做什么：不新增表，不改企业策略，不新增门禁。
  - 怎么算完成：
    1. `docs/api.md` 列出每个接口的实际返回样例
    2. 有缺口的接口已补并有服务端测试
  - 怎么验证：
    - `bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`
  - 对应需求：需求 2、3、5
  - 对应设计：§3.3

- [x] 1.2 前端 API 与类型扩展
  - 状态：DONE
  - 这一步到底做什么：在 `api-client.ts`、`types.ts`、`demo-adapter.ts` 封装连接相关接口并规范化返回，演示适配器提供内存实现。
  - 做完你能看到什么：`WorkspaceApi` 有连接列表、读写配置、生命周期、配对、授权、通知等方法，字段缺失不会抛错。
  - 先依赖什么：1.1
  - 开始前先看：
    - `design.md` §3.2、§3.3
    - `apps/desktop/src/lib/api-client.ts` 中 `normalizePluginItem` 的写法
  - 主要改哪里：
    - `apps/desktop/src/lib/api-client.ts`、`types.ts`、`demo-adapter.ts`
  - 这一步先不做什么：不写任何界面。
  - 怎么算完成：
    1. 方法签名与 `design.md` §3.3 一一对应
    2. 对接口缺字段有兜底，类型检查通过
  - 怎么验证：
    - `cd apps/desktop && npx tsc --noEmit -p .`
    - 为规范化函数补单元测试
  - 对应需求：需求 1 ～ 6
  - 对应设计：§3.2、§3.3

### 阶段检查

- [x] 1.3 阶段 1 检查点
  - 状态：DONE
  - 这一步到底做什么：只检查接口层是否站稳。
  - 做完你能看到什么：可以进入界面开发。
  - 先依赖什么：1.1、1.2
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：阶段 1 全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：已知缺口和风险已记入 `docs/api.md`
  - 怎么验证：人工走查 + 上述命令
  - 对应需求：需求 2
  - 对应设计：§3.3

---

## 阶段 2：连接面板（表单与生命周期）

- [x] 2.1 `useConnections` 与连接面板骨架
  - 状态：DONE
  - 这一步到底做什么：新增 `features/plugins/useConnections.ts` 与 `ConnectionPanel.tsx`，在详情面板内显示连接状态、账号列表，批量状态轮询（2 秒，合并为一次请求）。
  - 做完你能看到什么：已安装插件详情里出现连接面板，状态随服务端变化。
  - 先依赖什么：1.3
  - 开始前先看：`requirements.md` 需求 2、非功能需求 1；`design.md` §2.1、§2.2、§3.4
  - 主要改哪里：`apps/desktop/src/features/plugins/`、`features/workspace/PluginsView.tsx`
  - 这一步先不做什么：不做表单与专用块。
  - 怎么算完成：
    1. 同一时刻最多一个轮询定时器，关闭插件中心即停止
    2. 同一连接的操作串行化
  - 怎么验证：`vitest` 覆盖轮询合并与串行化
  - 对应需求：需求 2.4、2.5，非功能 1.2、2.2
  - 对应设计：§2.1、§2.2、§3.4

- [x] 2.2 清单驱动的 `SetupForm`
  - 状态：DONE
  - 这一步到底做什么：按配置项生成表单，实现密钥 `keep/replace/clear`、必填与 `format` 校验、保存。
  - 做完你能看到什么：任一需要配置的插件都能填写并保存，密钥不回显。
  - 先依赖什么：2.1
  - 开始前先看：`requirements.md` 需求 1；`design.md` §3.1、§3.2.2
  - 主要改哪里：`features/plugins/SetupForm.tsx`、`i18n/zh-CN.ts`、`en-US.ts`
  - 这一步先不做什么：不为单个插件写专用表单。
  - 怎么算完成：
    1. 密钥字段已配置时显示“已配置”，不改动则提交 `keep`
    2. 校验失败不发请求，服务端错误保留已填内容
  - 怎么验证：`vitest` 覆盖三种密钥模式与校验
  - 对应需求：需求 1.1 ～ 1.5
  - 对应设计：§3.1、§3.2.2

- [x] 2.3 生命周期操作条
  - 状态：DONE
  - 这一步到底做什么：连接、测试连接、断开（二次确认）、重新连接，展示 `lastError`。
  - 做完你能看到什么：配置保存后可一键连接并看到是否成功。
  - 先依赖什么：2.2
  - 开始前先看：`requirements.md` 需求 2；`design.md` §3.4
  - 主要改哪里：`features/plugins/ConnectionPanel.tsx`
  - 这一步先不做什么：不做扫码与 OAuth。
  - 怎么算完成：每种状态按 §3.4 显示正确按钮；失败显示可读原因
  - 怎么验证：`vitest` + 演示适配器走查
  - 对应需求：需求 2.1 ～ 2.4
  - 对应设计：§3.4

### 阶段检查

- [x] 2.4 阶段 2 检查点
  - 状态：DONE
  - 这一步到底做什么：检查表单与生命周期是否闭环。
  - 做完你能看到什么：令牌/地址类插件（GitHub、思源、WebDAV 等）在演示与本地服务端都能配置并连接。
  - 先依赖什么：2.1 ～ 2.3
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：阶段 2 全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：已知缺口记入 `docs/acceptance-result.md`
  - 怎么验证：`npx vitest run` 插件相关用例 + 截图核对亮/暗/窄屏
  - 对应需求：需求 1、2
  - 对应设计：§2.1、§3.1

---

## 阶段 3：专用交互流程

- [x] 3.1 扫码配对与 DSH 配对
  - 状态：DONE
  - 这一步到底做什么：`DeviceLinkBlock`：二维码、2 秒轮询、过期刷新、取消、成功提示；DSH-WEB 局域网一键配对。
  - 做完你能看到什么：微信、钉钉、飞书可扫码接入，DSH-WEB 一键配对。
  - 先依赖什么：2.4
  - 开始前先看：`requirements.md` 需求 3；`design.md` §2.3.2
  - 主要改哪里：`features/plugins/DeviceLinkBlock.tsx`
  - 这一步先不做什么：不改服务端协议。
  - 怎么算完成：过期自动换码，取消后回到未连接
  - 怎么验证：`vitest`（模拟轮询序列）；真实环境见 4.2
  - 对应需求：需求 3.1 ～ 3.4
  - 对应设计：§2.3.2

- [x] 3.2 OAuth 与手工授权
  - 状态：DONE
  - 这一步到底做什么：`AuthBlock`：授权链接打开方式（桌面/网页）、等待态、取消、手工粘贴授权码。
  - 做完你能看到什么：Notion 可在桌面端授权。
  - 先依赖什么：2.4
  - 开始前先看：`requirements.md` 需求 4；`design.md` §2.3.3
  - 主要改哪里：`features/plugins/AuthBlock.tsx`、`lib/host-bridge.ts`（仅在缺少打开浏览器能力时）
  - 这一步先不做什么：不改 OAuth 服务端流程。
  - 怎么算完成：授权完成后状态自动变 `ready`
  - 怎么验证：`vitest`；真实环境见 4.2
  - 对应需求：需求 4.1 ～ 4.4
  - 对应设计：§2.3.3

- [x] 3.3 推送渠道通知订阅与测试通知
  - 状态：DONE
  - 这一步到底做什么：`NotificationBlock`：订阅开关、发送测试通知、未配置时禁用。
  - 做完你能看到什么：11 个推送渠道可测试送达。
  - 先依赖什么：2.4
  - 开始前先看：`requirements.md` 需求 5；`design.md` §2.3.4
  - 主要改哪里：`features/plugins/NotificationBlock.tsx`
  - 这一步先不做什么：不做订阅类别的高级路由。
  - 怎么算完成：测试结果（成功/失败原因）展示清楚
  - 怎么验证：`vitest`；真实环境见 4.2
  - 对应需求：需求 5.1 ～ 5.3
  - 对应设计：§2.3.4

- [x] 3.4 多账号与入口引导
  - 状态：DONE
  - 这一步到底做什么：添加/删除账号；安装后自动打开详情；“需要处理”直达配置；企业只读态。
  - 做完你能看到什么：安装即被引导到配置，已安装页一键处理。
  - 先依赖什么：3.1、3.2、3.3
  - 开始前先看：`requirements.md` 需求 6、7；`design.md` §2.3.1
  - 主要改哪里：`features/plugins/ConnectionPanel.tsx`、`features/workspace/PluginsView.tsx`
  - 这一步先不做什么：不改企业策略。
  - 怎么算完成：删除最后一个账号保留安装态；企业只读隐藏编辑
  - 怎么验证：`vitest`
  - 对应需求：需求 6.1 ～ 6.3、7.1 ～ 7.4
  - 对应设计：§2.3.1

### 阶段检查

- [x] 3.5 阶段 3 检查点
  - 状态：DONE
  - 这一步到底做什么：检查所有专用流程能互不干扰地工作。
  - 做完你能看到什么：可以进入真实环境验收。
  - 先依赖什么：3.1 ～ 3.4
  - 开始前先看：`requirements.md`、`design.md`、`tasks.md`
  - 主要改哪里：阶段 3 全部相关文件
  - 这一步先不做什么：不加新需求。
  - 怎么算完成：前端 `tsc`、`vitest` 全绿；未解决问题已记录
  - 怎么验证：`cd apps/desktop && npx tsc --noEmit -p . && npx vitest run`
  - 对应需求：需求 3 ～ 7
  - 对应设计：§2.3

---

## 阶段 4：真实环境验收与复核

- [x] 4.1 验收清单与准备
  - 状态：DONE
  - 这一步到底做什么：写 `docs/acceptance-checklist.md`（推送渠道、邮箱、GitHub 各自步骤、所需账号、期望结果），启动本地服务端与桌面端。
  - 做完你能看到什么：可复现的验收步骤。
  - 先依赖什么：3.5
  - 开始前先看：`requirements.md` 需求 8
  - 主要改哪里：`specs/010.1-…/docs/acceptance-checklist.md`
  - 这一步先不做什么：不使用生产账号；密钥不写入文档或日志。
  - 怎么算完成：清单覆盖 3 个必验插件，缺少账号的需向用户索取
  - 怎么验证：人工走查
  - 对应需求：需求 8.1
  - 对应设计：§4

- [ ] 4.2 真实账号端到端验收
  - 状态：BLOCKED（待用户提供真实推送渠道、真实邮箱、GitHub 令牌后执行真实验收；本地演示数据与 PG17 模拟服务已跑通并记入 `docs/acceptance-result.md`）
  - 这一步到底做什么：在桌面端完成真实配置并让机器人调用工具，逐项记录结果。
  - 做完你能看到什么：`docs/acceptance-result.md` 有每个插件的验证方式、结果、未通过原因；未验证的标“未验证”。
  - 先依赖什么：4.1
  - 开始前先看：`docs/acceptance-checklist.md`
  - 主要改哪里：`specs/010.1-…/docs/acceptance-result.md`
  - 这一步先不做什么：不宣称未验证的插件可用。
  - 怎么算完成：1 个推送渠道收到真实通知；邮箱读取并生成草稿；GitHub 令牌连接并列出仓库；机器人对话中调用成功
  - 怎么验证：桌面端实操 + 截图/日志（脱敏）
  - 对应需求：需求 8.1 ～ 8.3
  - 对应设计：§4

- [x] 4.3 质量门禁
  - 状态：DONE
  - 这一步到底做什么：跑本次改动文件的 `rustfmt --edition 2024 --check`、`cargo clippy -p botseat-plugins -p botseat-server --all-targets -- -D warnings`、`cargo test -p botseat-plugins --lib`、前端 `tsc` 与插件 `vitest`、临时 PG17 服务端与 daemon 黑盒测试。
  - 做完你能看到什么：全部通过且真实命令输出已记入 `docs/acceptance-result.md` §3。
  - 先依赖什么：4.2（真实账号验收当前 `BLOCKED`，不影响代码门禁先行验证）
  - 开始前先看：`AGENTS.md`「Rust 工程与依赖纪律」「数据库测试」
  - 主要改哪里：无（只运行）
  - 这一步先不做什么：不引入新依赖。
  - 怎么算完成：命令输出已记录
  - 怎么验证：`bash scripts/test-db.sh -p botseat-server --test spec010_plugins_server_pg`、`bash scripts/test-db.sh -p botseat-daemon --test spec010_plugins_security_and_mcp --test spec011_enterprise_e2e`
  - 对应需求：成功定义
  - 对应设计：§4

- [ ] 4.4 独立复核与整改（最多 2 轮）
  - 状态：IN_PROGRESS（已完成与参考实现 `OutcomeGo` 的全量逻辑对照与偏差修正，对照表见 `docs/OutcomeGo-对照.md`；仍待真实验收解除阻塞后完成最终独立复核）
  - 这一步到底做什么：由独立 Agent 对照需求逐条复核代码与验收记录，整改后再复核，最多 2 轮；不得自行宣布 Spec 结束。
  - 做完你能看到什么：复核结论写入 `docs/acceptance-result.md`，`OutcomeGo` 逻辑对照写入 `docs/OutcomeGo-对照.md`，所有任务状态已回写。
  - 先依赖什么：4.3
  - 开始前先看：`requirements.md`、`design.md`、`docs/acceptance-result.md`
  - 主要改哪里：`tasks.md` 与整改涉及文件
  - 这一步先不做什么：复核者不修改代码。
  - 怎么算完成：2 轮内无遗留阻断项；仍有的缺口如实记录
  - 怎么验证：复核报告
  - 对应需求：全部
  - 对应设计：§4
