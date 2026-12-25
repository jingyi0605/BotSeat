# Spec 012 验收实测结果记录（`acceptance-result.md`）

- **复测归档日期**：`2026-12-25`
- **工作分支与基线**：`spec/012-remaining`（基于 `main`，已合并 `01418fb` `lifecycle.rs` 修复与 `5ff40a6` 矩阵同步）
- **实测环境**：macOS `27.2.1`（Build `26B131`，Apple Silicon `arm64`）、Docker Engine `29.9.2` / Compose `5.6.1`（一次性临时 `postgres:17-alpine` 容器）、`botseat` CLI 与 `botseat-daemon`（经 `~/.cache/botseat-agents/build.sh` 共享产物）、Playwright Chromium（`chromium-1243`，桌面 `1366×860` 与移动 `375×812`）、Rust `1.93.0`、Node `26` / `pnpm@10.7.1`

---

## 一、本轮新增收口改动（2026-12-25）

1. **Task 5.1（闭环 C1 — 对齐 `Spec 003.1` Sigstore 发布契约）**：
   - 新增 `apps/desktop/src-tauri/src/sigstore.rs`（复用 `crates/botseat-cli/assets/sigstore_trusted_root.json` 单一事实源与 `ring`），校验 Fulcio X.509 链、GitHub Actions OIDC Issuer、仓库 SAN URI 前缀及 Rekor SET + `hashedrekord` 绑定；
   - 更新 `apps/desktop/src-tauri/src/downloader.rs` 与 `apps/desktop/src-tauri/src/local_deploy/mod.rs`：默认发布源对齐 `https://github.com/jingyi0605/BotSeat/releases/download`（`jingyi0605/BotSeat`），默认采用无密钥 `SHA256SUMS` + `SHA256SUMS.sigstore.json` 验签（若编译期显式注入 `BOTSEAT_RELEASE_PUBKEY_HEX` 则走 Ed25519），补齐 `canonical_engine_asset_names()` 对齐 `Spec 003.1` 托管引擎资产并新增完整 Mock HTTP Sigstore 断点续传/防篡改单测。
2. **Task 5.2（托盘 `<= 1.5s` 并行同步）**：
   - 将 `apps/desktop/src-tauri/src/tray.rs` 的 `TRAY_SYNC_TIMEOUT_MS` 从 `5000ms` 收紧至 `1500ms`，并使用 `tokio::join!` 并行查询 `botseat status --json` 与 `botseat autostart status --json`，结合实测暖态 `botseat status --json` 耗时 `378.1ms / 398.5ms` 满足 `<= 1.5s` 指标。
3. **Task 6.1 / 6.3（恢复 `/app/web < 15 MB` 与首屏 JS gzip `< 250 KB` 预算）**：
   - 修复合并后续 Spec 后前端产物膨胀至 `17,600 KiB`、首屏 JS gzip 膨胀至 `> 585 KiB` 的回归：将 `RichMarkdown.tsx` 从 `shiki/bundle/web` 改为 `shiki/core` + `shiki/engine/javascript` + 实际使用的 2 套主题与 36 种主流语言按需加载；在 `AuthGate.tsx`、`SignInFlow.tsx`、`WorkspaceShell.tsx`、`EntryChrome.tsx` 与 `vite.config.ts` 中拆分 `ui-core` / `radix-overlays` 并懒加载二级视图与重型弹窗，将 `apps/desktop/dist` 压回 **`14,740 KiB`（`< 15 MB`）**、首屏入口 JS gzip 压回 **`232.23 KiB`（`< 250 KB`）**。

---

## 二、自动化门禁与体积预算实测结果（2026-12-25）

| 校验项 | 实测结果 | 预算 / 要求 | 结论 |
| --- | --- | --- | --- |
| `apps/desktop/src-tauri`: `cargo fmt --check` | exit 0 | 零格式差异 | ✅ 通过 |
| `apps/desktop/src-tauri`: `cargo clippy --all-targets -- -D warnings` | 0 warnings | 零警告 | ✅ 通过 |
| `apps/desktop/src-tauri`: `cargo test --lib` | **82 passed, 0 failed, 4 ignored**（含 `sigstore` 2/2、`downloader` 3/3、`local_deploy` 8/8、`tray` 3/3、`plugin_oauth` 4/4、`deep_link` 2/2、`updater` 3/3、`tailscale` 3/3、`link_favicons` 3/3、`open_asset` 3/3 含 macOS LaunchServices 枚举） | 100% 通过 | ✅ 通过 |
| `cargo test -p botseat-server --lib web_static` | **3/3 通过** | 100% 通过 | ✅ 通过 |
| `cargo test -p botseat-server --lib auth_request` | **2/2 通过** | 100% 通过 | ✅ 通过 |
| `bash scripts/test-db.sh -p botseat-server --test auth_integration`（临时 PG17） | **3/3 通过** | 100% 通过 | ✅ 通过 |
| `cargo test -p botseat-cli --lib` | **44/44 通过** | 100% 通过 | ✅ 通过 |
| `plutil -lint apps/desktop/src-tauri/{Info,Entitlements}.plist` | 均返回 `OK` | 语法合法 | ✅ 通过 |
| `pnpm --dir apps/desktop run build`（含 `tsc --noEmit`） | exit 0（10.24s） | 0 类型/构建错误 | ✅ 通过 |
| 前端 Vitest 回归（`phase-5`、`phase-6`、`smooth-streaming`、`rich-streaming`、`html-preview`） | **57/57 通过**（5.85s） | 100% 通过 | ✅ 通过 |
| `apps/desktop/dist` 总体积 | **14,740 KiB（≈ 14.39 MiB）** | `< 15,360 KiB（15 MB）` | ✅ 通过 |
| 主入口首屏 JS（gzip） | **237,800 bytes（≈ 232.23 KiB）** | `< 256,000 bytes（250 KB）` | ✅ 通过 |
| `dist/index.html` 重型懒加载预加载检查 | **0 泄漏** | 0 重型库预加载 | ✅ 通过 |
| `docker build --target web-build -f docker/worker.Dockerfile .` | **成功，`/app/web` = `14,744 KiB`，零桌面二进制** | `< 15 MB` 且零桌面二进制 | ✅ 通过 |
| 实机 `botseat` CLI 探测（macOS 27.2.1） | `botseat 0.1.0`；`status --json` 暖态 `378.1ms / 398.5ms`（`< 1.5s`）；`engine status` 识别 Docker `29.9.2` / Compose `5.6.1`；`scutil --proxy` 实测正常 | 契约一致且 `<= 1.5s` | ✅ 通过 |
| `scripts/desktop/check-budgets.sh` 第 4 步依赖边界扫描 | 0 循环依赖、0 核心包重复；**发现 23 处跨 feature 导入**（`main` 上后续 Spec 引入，非本轮新增） | 0 违规 | ⚠️ 预存跨 feature 回归（已如实登记，未绕过） |
| 备注：其他非 Spec 012 预存检查 | `botseat-plugins/src/mcp_client.rs:1334` 在 clippy 中报预存 `PersistentConnectorSpec` 缺字段；`auth-and-events.test.tsx` 存在预存 `api.listOutcomes` mock 缺失与 `GoalDetail.tsx` 预存硬编码 CJK | 非 Spec 012 改动范围 | ℹ️ 已登记供主干/独立复核跟踪 |

---

## 三、真实 `botseat-daemon` + 临时 PG17 + Playwright Chromium 端到端实测结果（2026-12-25）

在一次性临时 `postgres:17-alpine` 容器与真实 `botseat-daemon --role server`（挂载 `BOTSEAT_WEB_ROOT=apps/desktop/dist`）环境下，使用真实无头 Playwright Chromium 跑通 **10/10 全链路场景**（`pageErrors=0`、`server5xx=0`）：

| # | 端到端验收场景 | 实测证据 | 结论 |
| --- | --- | --- | --- |
| 1 | 临时 PG17 + `botseat-daemon` 启动与 `/health` 就绪 | `PG17:61110`、`daemon:61125` 健康检查 `200` | ✅ PASS |
| 2 | Task 6.1 `web_static` 静态缓存、HEAD、gzip 与 ETag/304 | `GET /` 返 `200` + `no-cache` + `nosniff` + `ETag`；`HEAD /` 空响应体；`/assets/main-BGpWce-7.js` 返 `public, max-age=31536000, immutable` + `gzip` + `If-None-Match` 返 `304` | ✅ PASS |
| 3 | Task 6.1 `web_static` 安全屏蔽与防穿越 | `/screenbot.html`、`/botdock.html`、`/manifest.json`、`/screen-control-confirm.html`、`/%2e%2e/etc/passwd` 全返 `404` + `no-store` + `nosniff` | ✅ PASS |
| 4 | Task 6.1 `effectiveOrigin` 防伪造校验 | 携带伪造 `Origin` + `X-Forwarded-Host` + `x-botseat-server-origin` 登录返 `403 invalid_origin`；同源登录返 `200` | ✅ PASS |
| 5 | **Task 5.3 桌面端插件 OAuth 回环 → 服务端 PKCE 换码（闭环 C3）** | 安装 `notion` 插件并调用 `POST /api/plugin-connections/{id}/authenticate`（传入 `127.0.0.1:<port>/callback` 与统一 `state`，确认返回 PKCE `S256`）→ 回环回调收码 → `POST /authenticate/callback` 成功切换为 `status=ready` | ✅ PASS |
| 6 | Task 6.2 托管 Web 免地址登录、明文 HTTP UUID 与 `localStorage` | 浏览器访问 `http://127.0.0.1:61125` 直接呈现账号密码登录表单（跳过地址页与本地部署向导），明文 HTTP `crypto.randomUUID()` 正常，`botseat:web-auth-token`（len=43）落盘 | ✅ PASS |
| 7 | Task 6.2 & `FP-085` 真 PDF 资产上传与 `clientId` 幂等去重 | `POST /api/v0/assets` 上传真实 PDF 返 `201`（`sha256=98c078927031...`）；同 `clientId` 连发 2 次均返 `202`，`/history` 仅落库 `1` 条 | ✅ PASS |
| 8 | Task 6.2 & `FP-085` 真 Chromium `PDF.js` Worker 与 `<canvas>` 渲染 | 点击消息内 `spec012-sample.pdf` 附件芯片，`pdf.worker` 返 `200`，`<canvas>` 实测 `600×400` 且中心区域绘制有效非白像素 | ✅ PASS |
| 9 | Task 6.2 跨标签页登出同步 | Tab 2 清除 `botseat:web-auth-token` 后 Tab 1 立即退回登录页 | ✅ PASS |
| 10 | Task 6.2 移动浏览器 `375×812` `dvh`/安全区/抽屉热区实测 | `viewport-fit=cover` + `interactive-widget=resizes-content` 就位、`overflow=false`、`vpHeight=812px`、侧栏与右侧抽屉默认收起、展开按钮 `44×44px`、遮罩 `z=25 < 抽屉 z=30`、点击遮罩正常关闭 | ✅ PASS |

---

## 四、BLOCKED 与未验证项清单（供独立复核）

### BLOCKED（外部凭据 / 发布基础设施阻塞）
1. **Task 6.3 — macOS Developer ID 签名与 Apple Notarization 公证**：当前环境缺少 `APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID`，无法产出正式签名 `.app`/`.dmg` 或执行 `xcrun notarytool` / `xcrun stapler validate` / `spctl -a -vv`。
2. **Task 5.3（C4）& Task 6.3 — `tauri-plugin-updater` 签名更新包与 CDN 发布**：缺少 `TAURI_SIGNING_PRIVATE_KEY`、`TAURI_UPDATER_PUBKEY` 及 `releases.botseat.dev` 对象存储凭据，无法签发测试更新包执行实机验签下载与自更新重启。
3. **Task 6.3 — 跨平台正式包体积与运行态采点**：Windows NSIS `.exe`、Linux `.AppImage` 及 macOS 正式签名 `.dmg`（`<= 25 MB` 预算）与正式包冷启动 `< 500 ms` / 空载内存 `80–150 MB` 实测采点需在具备上述密钥的 CI 与多平台真机完成（本机 16 GB 内存受限，未执行重型本地 DMG 打包）。

### 未验证项（需交互式桌面 GUI / 物理多端硬件）
1. **Task 5.2**：交互式完整本地一键部署→卸载破坏性闭环（避免改写本机 `~/.botseat` 与 Docker 宿主状态）、macOS 菜单栏 GUI 托盘交互点击、Windows 11 WSL2 托管引擎与 `WM_QUERYENDSESSION` 关机放行实机验证。
2. **Task 5.4**：本机未安装 `/Applications/Tailscale.app`（`/usr/local/bin/tailscale` 指向缺失路径），需在已登录 Tailscale 的真机实测 `enable`/`disable` 与私有 HTTPS；需交互式真机验证「用其他应用打开」GUI 弹窗（`native_open_and_reveal` 默认 ignored）及 Windows `ShellExecuteW`。
3. **Task 6.1**：完整 4 阶段（含 Rust release 交叉编译）`docker build -f docker/worker.Dockerfile .` 全镜像构建（`web-build` 阶段已实测通过）。
4. **Task 6.2**：物理 iOS Safari 与 Android Chrome 真机走查（灵动岛/底部手势条与系统原生软键盘弹起；Chromium `375×812` 移动仿真已实测通过）。
5. **跨 Spec 阶段 1–4 历史遗留真机走查**：macOS 26/27 & Windows 11 正式签名包液态玻璃零崩溃、`ScreenBot` 全局快捷键、`BotDock` 跨应用 File Promise 拖拽、桌面端断网强杀重启补发、真实 `computer` 容器 VNC 与实时语音麦克风联调。

---

## 五、建议同步至 `feature-parity-matrix.md` 的状态变更草案（`FP-083`～`FP-089`、`FP-100`）

> 按协作红线，本分支 **未直接修改** `specs/001-BotSeat-Rust轻量化重写总体规划/docs/feature-parity-matrix.md`。待独立复核通过并合入 `main` 时，建议按以下内容更新矩阵对应行（所有含 `BLOCKED` 签名凭据或物理真机待验项的条目均保持 `IN_PROGRESS`，不虚标 `DONE`）：

| 对账编号 | 建议状态 | 建议更新的「落地与进展说明」 |
| --- | --- | --- |
| `FP-083` | `IN_PROGRESS` | 阶段 1 代码与 `plutil -lint` / `apps/desktop/src-tauri` 82/82 单测全绿，`/app/web` 压回 `14.39 MiB`（`< 15 MB`）、首屏 JS gzip `232.23 KiB`（`< 250 KB`）；阶段 6.3 **BLOCKED** 于 Apple Developer ID 签名/公证凭据与跨平台 CI 正式包体积/冷启动/内存采点，另有 `main` 预存 23 处跨 feature 导入待治理 |
| `FP-084` | `IN_PROGRESS` | 阶段 2 代码与核心前端测试通过，真实 `botseat-daemon` + PG17 登录/SSE/对话/资产链路联通；尚待真实 `computer` 沙箱 VNC 与实时语音麦克风实机联调 |
| `FP-085` | `IN_PROGRESS` | 阶段 3 按需预览（含 `shiki/core` 按需语言优化）与 Rust 双槽耐用发送队列通过；真实 `botseat-daemon` + PG17 + Chromium 已验证真 `PDF.js` Worker + `<canvas>` 像素渲染与 `clientId` 幂等去重；尚待桌面端断网强杀重启补发实机走查 |
| `FP-086` | `IN_PROGRESS` | 阶段 4.1 Rust `screenbot` 单测与代码复核通过；尚待 macOS 26/27 与 Windows 11 签名包真机全局快捷键与听写走查 |
| `FP-087` | `IN_PROGRESS` | 阶段 4.2 Rust `botdock` 单测与代码复核通过；尚待 macOS（含照片 `NSFilePromiseReceiver`）与 Windows 11 真机跨应用拖拽走查 |
| `FP-088` | `IN_PROGRESS` | Task 5.1 **DONE**（已对齐 `Spec 003.1` GitHub Releases + 无密钥 Sigstore `.sigstore.json` 验签，闭环 C1）；Task 5.2 已收紧托盘 `<= 1.5s` 并行刷新并实测本机 `botseat` CLI 暖态 `378ms`/`398ms`；Task 5.3 已通过真实 `botseat-daemon` + PG17 端到端闭环 C3（桌面 OAuth 回环 → 服务端 PKCE 换码），但 C4 **BLOCKED** 于 `TAURI_SIGNING_PRIVATE_KEY` 更新器签名密钥与 CDN 凭据；交互式部署与 Windows WSL2 仍待真机走查 |
| `FP-089` | `IN_PROGRESS` | `web_static` 3/3、`auth_request` 2/2、PG17 `auth_integration` 3/3、`phase-6` 8/8、`docker build --target web-build`（`14,744 KiB < 15 MB`）及真实 `botseat-daemon` + PG17 + Chromium `1366×860`/`375×812` 10/10 全链路通过；尚待完整 4 阶段 `worker.Dockerfile` CI 构建与物理 iOS Safari / Android Chrome 真机走查 |
| `FP-100` | `IN_PROGRESS` | `tailscale` 3/3、`link_favicons` 3/3、`open_asset` 3/3（含 macOS LaunchServices 真实处理器枚举）与本机 `botseat tailscale status --json` 实测通过；尚待已登录 Tailscale tailnet、交互式 GUI 打开文档及 Windows `ShellExecuteW` 真机走查 |
