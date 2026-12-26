# Spec 012 验收实测结果记录（`acceptance-result.md`）

- **复测归档日期**：`2026-12-26`（含独立复核第 1 轮整改与第 2 轮最终收口全量复测）
- **工作分支与基线**：`spec/012-remaining`（基于 `main`，已合并 `01418fb` `lifecycle.rs` 修复与 `5ff40a6` 矩阵同步）
- **实测环境**：macOS `27.2.1`（Build `26B131`，Apple Silicon `arm64`）、Docker Engine `29.9.2` / Compose `5.6.1`（一次性临时 `postgres:17-alpine` 容器）、`botseat` CLI 与 `botseat-daemon`（经 `~/.cache/botseat-agents/build.sh` 共享产物）、Playwright Chromium（`chromium-1243`，桌面 `1366×860` 与移动 `375×812`）、Rust `1.93.0`、Node `26` / `pnpm@10.7.1`

---

## 一、本轮收口与第 1 轮独立复核整改（2026-12-25）

1. **Task 5.1（闭环 C1 + 复核 Findings #1–#5 — 共享 `botseat-sigstore` 与严格验签）**：
   - 抽离零网络/零数据库依赖的共享 crate `crates/botseat-sigstore`（单一嵌入 `crates/botseat-cli/assets/sigstore_trusted_root.json`），删除重复的 `apps/desktop/src-tauri/src/sigstore.rs`，由 `botseat-cli` 与 `apps/desktop/src-tauri` 共同消费；
   - 解析 X.509 `Validity`（`UTCTime 0x17` / `GeneralizedTime 0x18`）与 `trusted_root.json` 的 `validFor.{start,end}`（Fulcio CA 与 Rekor 公钥），强制 Rekor `integratedTime` 落于叶子/链证书有效期及匹配 CA/Rekor 密钥 `validFor` 窗口内（拦截过期证书与 `2022-12-31` 退役 Fulcio CA）；
   - 将 SAN URI 校验从前缀收紧为精确工作流与标签身份 `https://github.com/{repo}/.github/workflows/cli-release.yml@refs/tags/{tag}`，阻断跨版本回放（如 `v0.1.0` 包用于 `v0.2.0`）与非发布工作流身份；
   - 加固 Rekor/X.509 校验：校验 `kind == "hashedrekord"`、`spec.data.hash.algorithm == "sha256"`、`spec.signature.content == messageSignature.signature`、`messageDigest.algorithm == "SHA2_256"`、`decode_pem_cert` 防倒置越界 panic、拒绝 `signatureValue` 后尾部 DER 字节、校验 `tbs.signature == outer signatureAlgorithm`、强制叶子 `ExtendedKeyUsage` 含 `codeSigning` 并校验 `BasicConstraints` `pathLenConstraint`；
   - 修复 `apps/desktop/src-tauri/src/downloader.rs`：独立 Sigstore 分支（`sha256sums_url` 为 `None`）改为对原始下载字节验签（不再对十六进制摘要串验签）；`parse_sha256sums_entry` 对格式异常行改用 `continue` 并剥离 `./` 与 `*` 前缀；移除未调用的死代码 `canonical_engine_asset_names()`（托管引擎资产由 `botseat` CLI 侧 `crates/botseat-cli/src/release/assets.rs` 负责下载与验签）。
2. **Task 5.2（托盘 `<= 1.5s` 并行同步 + 复核 Findings #6、#10、#11、#12）**：
   - `tray.rs`：`TRAY_SYNC_TIMEOUT_MS = 1500` + `tokio::join!` 并行查询状态与自启；新增 `AtomicU64` 刷新代次防过期慢刷新覆盖新状态；`open_logs_directory` 在后台线程 `wait()` 回收子进程；退出菜单文案反映 `stop_service_on_quit`，且在 `LocalDeployManager::is_busy()` 期间禁用 `start`/`stop`/`restart`/`toggle-autostart`；
   - `local_deploy/mod.rs`：`terminate_process_tree` 改为 `async`（`tokio::time::sleep` / `tokio::process::Command` + 超时后有界 `child.wait().await`）不再阻塞 Tokio worker；`EnginePreflightSnapshot` 新增宿主物理内存（`total_memory_bytes`）与目标卷可用磁盘（`free_disk_bytes`）；
   - `LocalDeployWizard.tsx`：对齐 `crates/botseat-cli/src/commands/bootstrap.rs` 真实 9 阶段 NDJSON（`detect`/`engine`/`release`/`configure`/`database`/`pull`/`start`/`health`/`owner` 并兼容别名），展示 RAM/可用磁盘，并在选择 Docker/external/managed 时传 `includeContainerEngines = true` 展示容器引擎状态。
3. **Task 5.3（复核 Finding #13 — 自更新后 CLI 版本核对）**：
   - 新增 `local_deploy_cli_reconcile_status` 与 `local_deploy_reconcile_cli` 命令及 `UpdatesSection.tsx` 同步提示，检测到独立 `botseat` CLI 与桌面端版本不一致时经 `VerifiedDownloader` 安全校验换版（完整签名桌面自更新触发链路仍 `BLOCKED` 于签名密钥）。
4. **Task 5.4（复核 Finding #14 — `link_favicons` 回退与负缓存）**：
   - `link_favicons.rs` 在 `/favicon.ico` 失败时在同等 SSRF/DNS 固定/禁代理/限跳限长保护下回退抓取页面 HTML 解析 `<link rel="icon">` / `<link rel="shortcut icon">`，并新增 15 分钟负结果 TTL 缓存避免反复请求失效站点。
5. **Task 6.1 / 6.2 / 6.3（复核 Findings #7、#8、#9、#15）**：
   - `crates/botseat-server/src/auth/routes.rs`：`POST /api/auth/sign-out` 补齐 `validate_effective_origin`（含 `ConnectInfo` peer IP），并在 PG17 `auth_integration` 验证跨站 `Origin` 返 `403 invalid_origin` 且不吊销会话、同源返 `200` 级联吊销；
   - `RichMarkdown.tsx`：将 `SHIKI_LANG_LOADERS` 改为 `{ id, load }` 规范语言 ID 映射（修复 `terraform -> hcl`、`bash/sh/shell/zsh -> shellscript`），按 `entry.id` 判重避免重复加载，初始化失败重置 `shikiHighlighterPromise = null`，并新增覆盖全部 52 个语言键的 Vitest 测试；
   - 新增 `ChunkErrorBoundary.tsx`（含 `lazyWithRetry`），包裹 `main.tsx` 根节点以及 `AuthGate.tsx`、`SignInFlow.tsx`、`WorkspaceShell.tsx` 全部 10 处 `React.lazy` 边界，并新增动态 `import()` 失败恢复测试；
   - 保持 `apps/desktop/dist` 体积 **`14,748 KiB`（`< 15 MB`）** 与首屏入口 JS gzip **`237,523 bytes`（`231.96 KiB < 250 KB`）**、零重型库预加载；将可复现端到端脚本与实测日志提交为 [`docs/verify-hosted-web-e2e.mjs`](verify-hosted-web-e2e.mjs) 与 [`docs/verify-hosted-web-e2e-run.txt`](verify-hosted-web-e2e-run.txt)。
6. **独立复核第 2 轮收口（6 项 Minor 整改，2026-12-26）**：
   - `link_favicons.rs`：缺少 `rel` 的前置 `<link>` 标签改为 `continue` 不再中断图标发现；缓存目录加固为 `0o700`、`.meta.json`/`.miss.json` 均以 `0o600` 原子写入，且 `.miss.json` 仅保存静态 `errorCode`（不落盘原始上游错误信息或域名/URL）；
   - `local_deploy/mod.rs`：`cli_version_needs_reconcile` 改为完整 SemVer 解析并仅在 `installed < expected` 时提示升级（永不静默降级用户已手动 `botseat update` 的新版 CLI）；`parse_cli_version_output` 严格要求可选 `v` 后首字符为 ASCII 数字（正确解析 `"botseat version 0.1.0"` 并拒斥异常文本）；
   - `downloader.rs`：新增 `normalize_release_tag` 统一规范单前导 `v` 标签（`"0.1.0"` 与 `"v0.1.0"` 指向一致的 `/v0.1.0/` 发布 URL 与 Sigstore 身份），`manifest_digest` 改用恒定时间 `ct_eq` 比对；
   - `apps/desktop/src-tauri/Cargo.toml` & `Cargo.lock`：移除未直接使用的 `ring = "0.17"` 依赖，并同步更新 `docs/acceptance-checklist.md` 指向 `crates/botseat-sigstore` 及最新预算数据；
   - `ChatView.tsx`、`RichMarkdown.tsx`、`AttachmentPreviewModal.tsx`：将其余 6 处次级 `React.lazy` 全部切为 `lazyWithRetry`，确保点击重试真正重新发起动态 `import()`。

---

## 二、自动化门禁与体积预算实测结果（2026-12-25 第 1 轮整改复测）

| 校验项 | 实测结果 | 预算 / 要求 | 结论 |
| --- | --- | --- | --- |
| `cargo fmt --all -- --check` + `(cd apps/desktop/src-tauri && cargo fmt --check)` | exit 0 | 零格式差异 | ✅ 通过 |
| `cargo clippy -p botseat-sigstore -p botseat-cli --all-targets -- -D warnings` | 0 warnings | 零警告 | ✅ 通过 |
| `cargo clippy -p botseat-server --lib -- -D warnings` | 0 warnings | 零警告 | ✅ 通过 |
| `apps/desktop/src-tauri`: `cargo clippy --all-targets -- -D warnings` | 0 warnings | 零警告 | ✅ 通过 |
| `cargo test -p botseat-sigstore --all-targets` | **4/4 通过**（有效期/退役 CA/Rekor `validFor`/跨版本回放/非发布工作流/Rekor 与 X.509 加固负例） | 100% 通过 | ✅ 通过 |
| `cargo test -p botseat-cli --lib release::verify` | **2/2 通过** | 100% 通过 | ✅ 通过 |
| `apps/desktop/src-tauri`: `cargo test --lib -- --skip host_screen` | **82 passed, 0 failed, 4 ignored, 2 filtered out**（`downloader` 5/5、`local_deploy` 9/9、`tray` 3/3、`link_favicons` 4/4、`plugin_oauth` 4/4、`deep_link` 2/2、`updater` 3/3、`tailscale` 3/3、`open_asset` 3/3 全绿；被过滤的 2 例为预存无显示会话 `host_screen` 显示器枚举失败测试） | 本 Spec 相关 100% 通过 | ⚠️ 含 2 例预存 `host_screen` 无头显示器失败（见已知遗留） |
| `BOTSEAT_AUTO_PRUNE_TARGET=0 bash scripts/test-db.sh -p botseat-server --test auth_integration`（临时 PG17） | **3/3 通过**（含 `POST /api/auth/sign-out` 跨站 `403 invalid_origin` 与同源 `200`） | 100% 通过 | ✅ 通过 |
| `plutil -lint apps/desktop/src-tauri/{Info,Entitlements}.plist` | 均返回 `OK` | 语法合法 | ✅ 通过 |
| `pnpm --dir apps/desktop exec tsc --noEmit` + `pnpm --dir apps/desktop run build` | exit 0（8.30s） | 0 类型/构建错误 | ✅ 通过 |
| 前端 Vitest 回归（`phase-5` 9/9、`phase-6` 8/8、`rich-streaming` 9/9，含 52 语言 Shiki 与 `ChunkErrorBoundary` 重试） | **26/26 通过** | 100% 通过 | ✅ 通过 |
| `apps/desktop/dist` 总体积 | **14,748 KiB（≈ 14.40 MiB）** | `< 15,360 KiB（15 MB）` | ✅ 通过 |
| 主入口首屏 JS（gzip，含 `index.html` 全部 modulepreload） | **237,523 bytes（≈ 231.96 KiB）** | `< 256,000 bytes（250 KB）` | ✅ 通过 |
| `dist/index.html` 重型懒加载预加载检查 | **0 泄漏** | 0 重型库预加载 | ✅ 通过 |
| `docker build --target web-build -f docker/worker.Dockerfile .` | **通过，`/app/web` = `14,744 KiB`，零桌面二进制** | `< 15 MB` 且零桌面二进制 | ✅ 通过 |
| 实机 `botseat` CLI 探测（macOS 27.2.1） | `botseat 0.1.0`；`status --json` 暖态 `378.1ms / 398.5ms`（`< 1.5s`）；`engine status` 识别 Docker `29.9.2` / Compose `5.6.1`；`scutil --proxy` 正常 | 契约一致且 `<= 1.5s` | ✅ 通过 |

### 已知预存开放项（非本分支引入，未宣称已修复）
1. **`scripts/desktop/check-budgets.sh` 第 4 步依赖边界扫描**：0 循环依赖、0 核心包重复；存在 **23 处预存跨 feature 导入**（`main` 上后续 Spec 引入，未在 Spec 012 中修改或绕过）。
2. **`apps/desktop/src-tauri` 2 例预存 `host_screen` 显示器测试**：`host_screen::macos::tests::macos_native_displays_windows_permissions_and_optional_capture` 与 `host_screen::tests::platform_lists_displays_and_checks_permissions_without_panicking` 在当前无活跃显示会话下因 `CGGetActiveDisplayList failed (err=0, count=0)` 失败（预存问题，非本轮引入）。
3. **勘误说明**：初版验收记录第 40 行曾误将 `botseat-plugins/src/mcp_client.rs:1334` 的 clippy 报错归因于 `main`；经核查该报错并不存在于 `main` 或 `spec/012-remaining` 分支，系并行 worktree（`spec/010.8-slack`）共用 `shared-target` 缓存所致，现已更正。

---

## 三、真实 `botseat-daemon` + 临时 PG17 + Playwright Chromium 端到端实测结果（2026-12-25）

可复现脚本已提交至 [`docs/verify-hosted-web-e2e.mjs`](verify-hosted-web-e2e.mjs)，实测完整日志见 [`docs/verify-hosted-web-e2e-run.txt`](verify-hosted-web-e2e-run.txt)。运行 `node specs/012-Tauri桌面端液态玻璃与托管Web/docs/verify-hosted-web-e2e.mjs` 实测 **10/10 全链路通过**（`pageErrors=0`、`server5xx=0`）：

| # | 端到端验收场景 | 实测证据（摘自 `verify-hosted-web-e2e-run.txt`） | 结论 |
| --- | --- | --- | --- |
| 1 | 临时 PG17 + `botseat-daemon` 启动与 `/health` 就绪 | `PG17:55888`、`daemon:55896` 健康检查 `200` | ✅ PASS |
| 2 | Task 6.1 `web_static` 静态缓存、HEAD、gzip 与 ETag/304 | `GET /` 返 `200` + `no-cache` + `nosniff` + `ETag`；`HEAD /` 空响应体；`/assets/main-D4envxhQ.js` 返 `immutable` + `gzip` + `If-None-Match` 返 `304` | ✅ PASS |
| 3 | Task 6.1 `web_static` 安全屏蔽与防穿越 | `/screenbot.html`、`/botdock.html`、`/manifest.json`、`/screen-control-confirm.html`、`/%2e%2e/etc/passwd` 全返 `404` + `no-store` + `nosniff` | ✅ PASS |
| 4 | Task 6.1 `effectiveOrigin` 防伪造校验（登录 + 登出） | 伪造 `Origin` + `X-Forwarded-Host` + `x-botseat-server-origin` 登录返 `403 invalid_origin`；跨站 `POST /api/auth/sign-out` 返 `403 invalid_origin`；同源登录返 `200` | ✅ PASS |
| 5 | **Task 5.3 桌面端插件 OAuth 回环 → 服务端 PKCE 换码（闭环 C3）** | 安装 `notion` 插件并调用 `POST /api/plugin-connections/{id}/authenticate`（`127.0.0.1:55930/callback` + 统一 `state` + PKCE `S256`）→ 回环回调收码 → `POST /authenticate/callback` 切换为 `status=ready` | ✅ PASS |
| 6 | Task 6.2 托管 Web 免地址登录、明文 HTTP UUID 与 `localStorage` | 访问 `http://127.0.0.1:55896` 直接呈现账号密码登录表单，明文 HTTP `crypto.randomUUID()` 正常，`botseat:web-auth-token`（len=43）落盘 | ✅ PASS |
| 7 | Task 6.2 & `FP-085` 真 PDF 资产上传与 `clientId` 幂等去重 | `POST /api/v0/assets` 上传真实 PDF 返 `201`（`sha256=98c078927031...`）；同 `clientId` 连发 2 次均返 `202`，`/history` 仅落库 `1` 条 | ✅ PASS |
| 8 | Task 6.2 & `FP-085` 真 Chromium `PDF.js` Worker 与 `<canvas>` 渲染 | 点击消息内 `spec012-sample.pdf` 附件芯片，`pdf.worker` 返 `200`，`<canvas>` 实测 `600×400` 且中心区域绘制有效非白像素 | ✅ PASS |
| 9 | Task 6.2 跨标签页登出同步 | Tab 2 清除 `botseat:web-auth-token` 后 Tab 1 立即退回登录页 | ✅ PASS |
| 10 | Task 6.2 移动浏览器 `375×812` `dvh`/安全区/抽屉热区实测 | `viewport-fit=cover` + `interactive-widget=resizes-content` 就位、`overflow=false`、`vpHeight=812px`、侧栏与右侧抽屉默认收起、展开按钮 `44×44px`、遮罩 `z=25 < 抽屉 z=30`、点击遮罩正常关闭 | ✅ PASS |

---

## 四、BLOCKED 与未验证项清单（供独立复核）

### BLOCKED（外部凭据 / 发布基础设施阻塞）
1. **Task 6.3 — macOS Developer ID 签名与 Apple Notarization 公证**：当前环境缺少 `APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID`，无法产出正式签名 `.app`/`.dmg` 或执行 `xcrun notarytool` / `xcrun stapler validate` / `spctl -a -vv`。
2. **Task 5.3（C4）& Task 6.3 — `tauri-plugin-updater` 签名更新包与 CDN 发布（含真实签名自更新重启后触发 CLI 版本核对）**：缺少 `TAURI_SIGNING_PRIVATE_KEY`、`TAURI_UPDATER_PUBKEY` 及 `releases.botseat.dev` 对象存储凭据，无法签发测试更新包执行实机验签下载与自更新重启（CLI 版本比对与经 `VerifiedDownloader` 同步逻辑已完成单测与前端单测）。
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
| `FP-083` | `IN_PROGRESS` | 阶段 1 代码与 `plutil -lint` / `apps/desktop/src-tauri` 82 项非 `host_screen` 单测全绿，`/app/web` 压回 `14.40 MiB`（`< 15 MB`）、首屏 JS gzip `231.96 KiB`（`< 250 KB`），`ChunkErrorBoundary` + `lazyWithRetry` 覆盖全部懒加载入口；阶段 6.3 **BLOCKED** 于 Apple Developer ID 签名/公证凭据与跨平台 CI 正式包体积/冷启动/内存采点；存在 23 处预存跨 feature 导入与 2 例预存无头 `host_screen` 测试待治理 |
| `FP-084` | `IN_PROGRESS` | 阶段 2 代码与核心前端测试通过，真实 `botseat-daemon` + PG17 登录/SSE/对话/资产链路联通；尚待真实 `computer` 沙箱 VNC 与实时语音麦克风实机联调 |
| `FP-085` | `IN_PROGRESS` | 阶段 3 按需预览（`shiki/core` 52 个语言键全通过）与 Rust 双槽耐用发送队列通过；真实 `botseat-daemon` + PG17 + Chromium 已验证真 `PDF.js` Worker + `<canvas>` 像素渲染与 `clientId` 幂等去重；尚待桌面端断网强杀重启补发实机走查 |
| `FP-086` | `IN_PROGRESS` | 阶段 4.1 Rust `screenbot` 单测与代码复核通过；尚待 macOS 26/27 与 Windows 11 签名包真机全局快捷键与听写走查 |
| `FP-087` | `IN_PROGRESS` | 阶段 4.2 Rust `botdock` 单测与代码复核通过；尚待 macOS（含照片 `NSFilePromiseReceiver`）与 Windows 11 真机跨应用拖拽走查 |
| `FP-088` | `IN_PROGRESS` | Task 5.1 **DONE**（已抽离共享 `crates/botseat-sigstore` 强制有效期/退役 CA/精确 `cli-release.yml@refs/tags/<ver>` 身份/Rekor 与 X.509 加固，修复独立分支原始字节验签）；Task 5.2 已完成异步进程树终止、托盘代次防乱序、忙碌态禁用、退出文案同步、RAM/磁盘/容器引擎预检及 9 阶段 CLI NDJSON 对齐；Task 5.3 已闭环 C3（桌面 OAuth 回环 → 服务端 PKCE）并实现 CLI 版本核对同步，但 C4 **BLOCKED** 于 `TAURI_SIGNING_PRIVATE_KEY` 更新器签名密钥与 CDN 凭据；交互式部署与 Windows WSL2 仍待真机走查 |
| `FP-089` | `IN_PROGRESS` | `web_static`、`auth_request`、PG17 `auth_integration` 3/3（含 `POST /api/auth/sign-out` 跨站 `403 invalid_origin`）、`phase-6` 8/8、`docker build --target web-build` 及可复现脚本 `docs/verify-hosted-web-e2e.mjs` 10/10 全链路通过；尚待完整 4 阶段 `worker.Dockerfile` CI 构建与物理 iOS Safari / Android Chrome 真机走查 |
| `FP-100` | `IN_PROGRESS` | `tailscale` 3/3、`link_favicons` 4/4（含 SSRF 保护的 `<link rel="icon">` HTML 发现、跳过无 `rel` 前置 `<link>`、`0o700`/`0o600` 缓存权限隔离与仅静态错误码 15 分钟负缓存）、`open_asset` 3/3（含 macOS LaunchServices 真实处理器枚举）与本机 `botseat tailscale status --json` 实测通过；尚待已登录 Tailscale tailnet、交互式 GUI 打开文档及 Windows `ShellExecuteW` 真机走查 |

---

## 六、并行分支合并重叠文件说明（供合入 `main` 统筹）

- 与 `.wt/spec010-8` 重叠：`Cargo.lock`、`Cargo.toml`、`apps/desktop/src/i18n/{en-US,zh-CN}.ts`
- 与 `.wt/spec013-2` 重叠：`apps/desktop/src-tauri/src/lib.rs`、`apps/desktop/src/lib/host-bridge.ts`
- 与 `.wt/spec014-rest` 重叠：`Cargo.lock`
