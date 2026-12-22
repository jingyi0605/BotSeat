# Spec 012 验收实测结果记录（`acceptance-result.md`）

- **归档日期**：`2026-12-22`
- **基准代码提交**：`main`（包含阶段 0～6 全量提交及本轮真实 E2E 移动端响应式修复）
- **测试环境**：macOS（Apple Silicon）、Docker Engine（一次性临时 `postgres:17-alpine` 容器）、`target/debug/botseat-daemon`、Playwright Chromium（`chromium-1243`，桌面 `1366×860` 与移动 `375×812`）、Rust `1.86+`、Node `22` / `pnpm@10.12.1`

---

## 一、自动化门禁与体积预算实测结果

| 校验项 | 实测结果 | 预算 / 要求 | 结论 |
| --- | --- | --- | --- |
| `cargo fmt -p botseat-server -p botseat-cli -- --check` | exit 0 | 零格式差异 | ✅ 通过 |
| `cargo clippy -p botseat-server -p botseat-cli --all-targets -- -D warnings` | 0 warnings | 零警告 | ✅ 通过 |
| `cargo test -p botseat-server --lib` | **19/19 通过** | 100% 通过 | ✅ 通过 |
| `cargo test -p botseat-cli --lib` | **35/35 通过** | 100% 通过 | ✅ 通过 |
| `bash scripts/test-db.sh -p botseat-server --test auth_integration`（临时 PG17） | **2/2 通过** | 100% 通过 | ✅ 通过 |
| `bash scripts/test-db.sh -p botseat-server --test health_bootstrap_integration --test spec013_host_bridge_e2e` | **2/2、10/10 通过** | 100% 通过 | ✅ 通过 |
| `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --lib` | **59/59 通过** | 100% 通过 | ✅ 通过 |
| `pnpm --dir apps/desktop run typecheck` | 0 errors | 0 错误 | ✅ 通过 |
| 前端 Vitest 全量（10 个测试文件串行） | **78/78 通过** | 100% 通过 | ✅ 通过 |
| `apps/desktop/dist` 总体积（`check-budgets.sh`） | **13,708 KiB（≈ 13.39 MiB）** | `< 15,360 KiB（15 MB）` | ✅ 通过 |
| 主入口首屏 JS（gzip，`check-budgets.sh`） | **209,034 bytes（≈ 204.1 KiB）** | `< 256,000 bytes（250 KB）` | ✅ 通过 |
| `dist/index.html` 重型懒加载预加载检查 | **0 泄漏** | 0 重型库预加载 | ✅ 通过 |
| 模块依赖边界 / 循环依赖 / 核心重复依赖（扫描 68 源文件） | **0 跨 feature / 0 循环 / 0 重复** | 全部为 0 | ✅ 通过 |
| `docker build --target web-build -f docker/worker.Dockerfile .` | **成功，`/app/web` = 13.4 MB，无原生二进制** | `< 15 MB` 且零原生二进制 | ✅ 通过 |
| `.github/workflows/release-desktop.yml` YAML & `check-budgets.sh` `bash -n` | 解析通过 | 语法零错误 | ✅ 通过 |

---

## 二、真实 `botseat-daemon` + 临时 PG17 + Playwright Chromium 端到端实测结果

在一次性临时 PostgreSQL 17 容器与真实 `target/debug/botseat-daemon --role server`（挂载 `BOTSEAT_WEB_ROOT=apps/desktop/dist`）环境下，使用真实无头 Chromium 跑通 **11/11 全链路场景**：

| # | 端到端验收场景 | 实测证据 | 结论 |
| --- | --- | --- | --- |
| 1 | 临时 PG17 + `botseat-daemon` 启动与 `owner-credentials` 初始化 | `operation=setup` 建号成功，`/health` 返回 `200` | ✅ PASS |
| 2 | 静态首页托管头 | `GET /` 返回 `200`、`Cache-Control: no-cache`、`X-Content-Type-Options: nosniff` | ✅ PASS |
| 3 | 静态资产传输层压缩与协商缓存 | `/assets/main-*.js` 命中 `public, max-age=31536000, immutable`、弱 `ETag`、`gzip` 压缩；带 `If-None-Match` 返回 `304 Not Modified` | ✅ PASS |
| 4 | 静态安全屏蔽、路径穿越与跨站 Origin 拦截 | `/screenbot.html`、`/%2e%2e/etc/passwd` 返 `404` + `no-store` + `nosniff`；跨站 `Origin` 登录返 `403 invalid_origin` | ✅ PASS |
| 5 | 反代 HTTPS / Caddy Secret / Tailscale 实测（第 2 轮 daemon 10 场景） | `BOTSEAT_ACCESS_MODE=https` 缺省 XFP 同 host HTTPS 登录 `200`；短 secret（<32 字节）忽略返 `403`、长 secret `200`；公网伪造 XFH 返 `403` | ✅ PASS |
| 6 | 托管 Web 免地址登录 | 桌面浏览器打开 `/` 自动跳过服务器地址与本地部署页，直接展示账号密码表单 | ✅ PASS |
| 7 | 真实登录 + Bootstrap + 实时 SSE 事件流 | 登录后写入 `botseat:web-auth-token`（len=43），`/api/v0/events` SSE 连接 `200` 建立，`server5xx=0`、`pageErrors=0` | ✅ PASS |
| 8 | 内容寻址资产上传与二进制下载回环 | `POST /api/v0/assets` 上传真实 PDF 返 `201` 与 `sha256`，`GET /api/v0/assets/{sha256}` 字节逐位一致 | ✅ PASS |
| 9 | 真实频道消息发送与 `clientId` 幂等去重 | 相同 `clientId` 两次 `POST /api/v0/channels/{id}/messages` 均返 `202 Accepted` 且返回同一消息 ID，`/history` 仅落库 `1` 条 | ✅ PASS |
| 10 | 真机 Chromium `PDF.js` Worker 与 `<canvas>` 像素渲染 | 点击消息内 PDF 附件，`pdf.worker.min-*.mjs` 返回 `200` 加载成功，`<canvas>` 实测尺寸 `300×200`，采样区绘制有效像素 `10,000/10,000`，零 `workerSrc` 报错 | ✅ PASS |
| 11 | 跨标签页登出同步 + 移动端 `375×812` 实测布局 | Tab 2 清除 token 后 Tab 1 立即退回登录页；移动 `375×812` 下横向无溢出（`overflow=false`）、侧栏与右侧活动抽屉默认收起、展开按钮 `44×44px`、输入框 `font-size: 16px`、遮罩 `z=25` < 抽屉 `z=30`、导航项高度 `>= 44px` 且点击后自动关闭抽屉 | ✅ PASS |

> **本轮真实浏览器 E2E 拦截并现场修复的 2 处移动端缺陷**：
> 1. `apps/desktop/src/stores/workspace.ts`：`inspectorOpen` 原默认 `true`，在 `< 1024px` 窄屏首次打开时 `inspector-mobile-drawer` 遮挡整个主画布；已修复为 `(max-width: 1023px)` 默认收起并补齐 `phase-6.test.tsx` 防回归断言。
> 2. `apps/desktop/src/app/WorkspaceShell.tsx`：`< 640px` 顶部栏右侧按钮过多导致挤压覆盖「展开侧边栏」按钮；已按断点收起非必要长徽章与快捷按钮至活动抽屉标签，实测 `375×812` 零遮挡、零横向溢出。

---

## 三、`FP-083` ～ `FP-089`、`FP-100` 逐项验收结论

| 对账编号 | 代码与自动化门禁 | 真实环境 / 端到端实测 | 尚待外部真机 / CI 首跑补录项 | 当前状态 |
| --- | --- | --- | --- | --- |
| `FP-083`（Tauri v2 壳与液态玻璃） | ✅ 阶段 0/1/6 全部通过，59/59 Rust 单测 + 预算脚本全绿 | ✅ 本机 macOS 液态玻璃 / 实色降级实测调优完成；`tauri.conf.json` 校验通过 | ⏳ macOS 26/27 & Windows 11 正式签名公证包首次 CI 构建、`spctl`/`stapler` 实跑及冷启动/空载内存采点（Linux AppImage 预算记录为 `<= 85 MB`） | 🟡 代码完成，待首次签名 CI 采点 |
| `FP-084`（核心工作区与双语 i18n） | ✅ 阶段 2 两轮独立复核通过；企业零模型 DOM、i18n 对称、快捷键与通知单测全绿 | ✅ 真实 `botseat-daemon` 登录/SSE/对话/资产/设置联通 | ⏳ 真实 `computer` 沙箱 VNC 实时画面与实时语音麦克风实机联调 | 🟡 代码完成，待沙箱音视频实机联调 |
| `FP-085`（富媒体预览与耐用发送队列） | ✅ 阶段 3 两轮独立复核通过；`durable_send` 双槽原子与 `phase-3` 全绿 | ✅ 真 Chromium PDF.js Worker 真实字节渲染 + 真实后端 `clientId` 幂等去重实测通过 | ⏳ 桌面端断网强杀重启恢复真实后端补发实机走查 | 🟡 代码完成，待桌面端断网强杀实机走查 |
| `FP-086`（`ScreenBot` 截屏听写浮窗） | ✅ 阶段 4 两轮独立复核通过；主线程 `NSPanel`、被动 `CGEventTap`、20ms 命中检测与听写单测全绿 | ⏳ 依赖真机输入监控/录屏权限 | ⏳ macOS 26/27/15 与 Windows 11 真机双修饰键截屏→重拍→听写→投递走查 | 🟡 代码完成，待双端真机走查 |
| `FP-087`（悬浮 `BotDock` 与拖拽投放） | ✅ 阶段 4 两轮独立复核通过；多屏钳制、8ms 拖拽、原生菜单与 `O_NOFOLLOW`/魔数嗅探单测全绿 | ⏳ 依赖双端真机跨应用拖拽环境 | ⏳ macOS（含照片 `NSFilePromiseReceiver` 延迟兑现）与 Windows 11 真机跨应用拖拽与定时隐藏走查 | 🟡 代码完成，待双端真机走查 |
| `FP-088`（本地部署/托盘/OAuth/自更新） | ✅ 阶段 5 两轮独立复核通过；已用真实 `target/debug/botseat` CLI 二进制复测参数与 JSON 契约 | ✅ 真实 CLI `resources set`/`proxy set`/`compose` 校验通过 | ⏳ 一键下载 CLI 与 `cli-release.yml` 发布源格式最终对齐；托盘/系统代理/自更新签名包实机演练 | 🟡 代码完成，待 CLI 发布源与签名包演练 |
| `FP-089`（服务端托管 Web 与移动端） | ✅ 阶段 6 两轮独立复核 + N1–N5/N7 全收口；`web_static`/`auth_request`/PG17 `auth_integration` 与 `phase-6` 全绿 | ✅ 真实 `botseat-daemon` + PG17 + Chromium（`1366×860` & `375×812`）11/11 全通 + `worker.Dockerfile --target web-build` 13.4 MB 通过 | ⏳ 完整含 Rust release 的 `docker build -f docker/worker.Dockerfile .` 与物理 iOS Safari / Android Chrome 真机走查 | 🟡 代码与仿真 E2E 全通，待物理机与全镜像构建 |
| `FP-100`（Tailscale / `link-favicons` / `open-asset`） | ✅ 阶段 5 两轮独立复核通过；SSRF/私网/危险扩展名/命令注入拦截单测全绿 | ✅ 本机 `tailscale` 结构化 JSON 解析与安全拦截通过 | ⏳ macOS / Windows 真机「用其他应用打开」与 Tailscale 局域网/远程实机联调 | 🟡 代码完成，待双端真机走查 |

---

## 四、总结判定

- **开发与自动化验证结论**：`Spec 012` 阶段 0 ～ 阶段 6.3 全部代码实现已完成并合入 `main`，全部自动化测试（Rust 113+ 项、PG17 集成 14 项、前端 Vitest 78 项）、体积与依赖预算脚本以及真实 `botseat-daemon` + PG17 + Chromium 11/11 端到端实测均 **100% 通过**。
- **正式结项前剩余外部实机条件**：上表第三列所列物理真机走查（macOS 26/27、Windows 11、iOS Safari、Android Chrome）及首次带正式签名/公证密钥的 CI 发版演练完成后，即可将 `tasks.md` 中 `5.1–5.5` 与 `6.1–6.4` 正式勾选为 `DONE` 闭环。
