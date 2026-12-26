# Spec 012 验收检查清单（`acceptance-checklist.md`）

本文档对照 `Spec 012：Tauri v2 桌面端（macOS 26 液态玻璃）与托管 Web` 的 `requirements.md`、`design.md` §7.4 验证映射表与 `docs/ipc-and-ui-contracts.md`，列出覆盖 `FP-083`～`FP-089`、`FP-100` 的全量黑盒与自动化验收项（2026-12-25 复测更新）。

---

## 一、需求与功能对账总表（`design.md` §7.4）

| 序号 | 需求 / 对账编号 | 验收维度 | 关键验证项 | 验收方式 |
| --- | --- | --- | --- | --- |
| 1 | 需求 1（`FP-083`） | Tauri v2 轻量宿主与液态玻璃混合架构 | `dev.botseat.desktop` 标识、`Info.plist`/`Entitlements.plist`（`plutil -lint` 通过）、macOS 26+ `NSGlassEffectView` / macOS 14-15 `NSVisualEffectView` / Windows 11 Mica-Acrylic、运行态液态玻璃关闭开关、旧版 Electron 可重入数据迁移、跨平台发布与公证流水线 | Rust 单测 + 预算检查 + 真机（macOS 26/27、15、Windows 11）+ 签名公证 CI（BLOCKED） |
| 2 | 需求 2（`FP-084`） | 极简前端核心业务界面与中英文全量 i18n | 连接已有服务器/连接企业/Demo 三入口、企业空间零模型配置 DOM（仅本人只读 Token 用量）、对话/Outcome/决策收件箱/例行任务/资料空间/插件中心/设置中心、VNC 一次性 Ticket、实时语音、快捷键冲突拦截、5 秒通知节流、中英文词条 100% 键名对称 | Vitest 单测 + 真实 `botseat-daemon` + Chromium E2E |
| 3 | 需求 3（`FP-085`） | 全格式懒加载富媒体与双槽原子耐用发送队列 | Markdown/CJK、KaTeX（行内+块级）、Mermaid、Shiki（`shiki/core` + JS 引擎按需语言分包）、PDF 本地 `pdf.worker.min.mjs` + 常驻 `<canvas>` 渲染、Excel/CSV/TSV、DOCX、图片/音视频与预览侧追问；单消息 20 附件 / 25 MiB / 200 MiB 校验；Rust `.a.json`/`.b.json` 双槽原子写盘 + scope 隔离 Staging + `clientId` 幂等去重 | Rust `durable_send` 单测 + Vitest + 真 Chromium PDF 渲染与真实后端幂等 E2E |
| 4 | 需求 4（`FP-086`） | `ScreenBot` 全局截屏问答与听写浮窗 | macOS 双修饰键和弦 + `Fn`（被动 `CGEventTap` + 轮询降级）、Win/Linux `Ctrl+Shift+2`、指针显示器真实截屏、PNG 超限降级 JPEG 92%、非激活全屏穿透 `NSPanel` + 20ms 命中检测、300ms 防抖 / 1650ms 入场保护、重拍保草稿、听写 `/api/v0/transcriptions`、2 分钟闲置释放与 `accountEpoch` 撤销 | Rust `screenbot` 单测 + macOS/Windows 真机走查 |
| 5 | 需求 5（`FP-087`） | 悬浮 `BotDock` 常驻小窗与全局跨应用拖拽 | 无账号隔离三态表面（`dock`/`invitation`/`composer`）、未读/裁决/评审三色徽标、左右屏锚点反向延展与多屏钳制、8ms 光标拖拽记忆、原生双语右键定时隐藏（`5m`/`30m`/`1h`/`today`）、全局拖拽监测（`O_NOFOLLOW` + 魔数嗅探 + 原始二进制粘贴）与普通聊天/目标模式投递 | Rust `botdock` 单测 + macOS/Windows 真机走查 |
| 6 | 需求 6（`FP-088`） | 本地部署、托盘、断点下载、代理、OAuth 与自更新 | `VerifiedDownloader` 对齐 `Spec 003.1` GitHub Releases + 无密钥 Sigstore `.sigstore.json`（保留 Ed25519 兼容）、一键安装/本地服务启停/资源配额/代理 stdin 脱敏、托盘 `<= 1.5s` 并行刷新与首次隐藏提示、系统代理检测、插件 OAuth 2.1 回环回调与服务端 PKCE 换码（C3 已实测通过）、`stable`/`beta` 双轨自更新与 64,000 字符发布说明截断 | Rust 单测 + 真实 `botseat` CLI 实测 + 真实 `botseat-daemon` + PG17 OAuth E2E + 签名自更新（C4 BLOCKED） |
| 7 | 需求 7（`FP-089`） | 服务端托管 Web、`effectiveOrigin` 与移动端适配 | `web_static.rs` 鉴权前挂载（保留路径放行、桌面浮窗 HTML/`manifest.json`/穿越/出界软链返 404 + `no-store` + `nosniff`、分级 `Cache-Control`、全异步 + ETag/304 + gzip）、`auth_request.rs`（直连 / Caddy ≥32 字节 secret / `proxy` / `https` / `tailscale` 私网校验 / 跨站 403）、`worker.Dockerfile` `web-build` `< 15 MB`、托管 Web 免地址登录 + 跨标签登出 + 非安全 HTTP polyfill 与麦克风引导 + 移动端 `100dvh`/安全区/`>= 44×44px` 触控热区/抽屉自动收起 | Rust 单元 & PG17 集成 + `docker build --target web-build` + 真实 `botseat-daemon` + Chromium（桌面+移动 `375×812`）E2E + 物理 iOS/Android 走查 |
| 8 | 需求 8（`FP-100`） | 桌面辅助能力 | Tailscale CLI 管理 IPC（禁用 Funnel、仅本机校验）、`link-favicons` 严格 SSRF 防护与缓存、`open-asset` 危险扩展名/路径穿越/命令注入拦截与 macOS LaunchServices 处理器枚举 | Rust 单测 + 前端接线 + macOS/Windows 真机走查 |

---

## 二、质量与性能预算红线清单

- [x] `/app/web`（`apps/desktop/dist`）总体积 `< 15 MB`（`15,360 KiB`）—— 2026-12-25 实测 **`14,748 KiB`（Docker `web-build` 实测 `14,744 KiB`）**
- [x] 主入口首屏 JS（gzip）`< 250 KB`（`256,000 bytes`）—— 2026-12-25 实测 **`237,523 bytes`（`231.96 KiB`）**
- [x] `dist/index.html` 零重型懒加载库预加载（无 `katex` / `mermaid` / `shiki` / `pdf` / `xlsx` / `mammoth` / `rfb` / `demo-adapter`）
- [x] 零循环依赖、零重复核心运行时包（`react` / `react-dom` / `lucide-react` / `zod`）
- [ ] 零跨 feature 违规依赖 —— **未通过（预存回归）**：`main` 上后续 Spec（`memory`/`storage`/`voice`/`activity`/`plugins`）新增 23 处跨 feature 导入，需独立治理
- [x] 静态资源传输层启用 `gzip` 与弱 `ETag` / `304 Not Modified`（真实 `botseat-daemon` 实测通过）
- [ ] **BLOCKED**：macOS `.dmg` 与 Windows NSIS `.exe` 正式签名安装包体积 `<= 25 MB`（Linux `.AppImage` 预算 `<= 85 MB`），待具备签名密钥的 CI 流水线验证
- [ ] **BLOCKED**：macOS 公证核验：`spctl -a -vv --type execute` 与 `xcrun stapler validate`（`.app` + `.dmg`，缺少 Apple Developer ID 证书与公证凭据）
- [ ] **BLOCKED**：桌面端正式签名包冷启动 `< 500 ms` 与空载内存 `80–150 MB` 实测采点（待正式打包环境与多平台真机补录）

---

## 三、外部与跨 Spec 边界检查

- **CLI 与托管引擎发布源对齐（阶段 5 C1 — 已闭环）**：共享 crate `crates/botseat-sigstore` 与 `apps/desktop/src-tauri/src/downloader.rs` 已对齐 `Spec 003.1`（`.github/workflows/cli-release.yml`）的 GitHub Releases 路径（`https://github.com/jingyi0605/BotSeat/releases/download`）、平台 CLI 资产命名、精确标签身份（`cli-release.yml@refs/tags/<ver>`）、证书/可信根有效期窗口及无密钥 Sigstore `SHA256SUMS.sigstore.json` 验签（共享 `crates/botseat-cli/assets/sigstore_trusted_root.json`；托管引擎资产由 `botseat` CLI 侧 `crates/botseat-cli/src/release/assets.rs` 下载验签）。
- **桌面端插件 OAuth 服务端换码（阶段 5 C3 — 已闭环）**：已通过真实 `botseat-daemon` + 临时 PG17 端到端验证 `POST /api/plugin-connections/{id}/authenticate`（接收桌面回环 `redirectUri` 与统一 `state`、下发 PKCE `S256`）→ `127.0.0.1:<port>/callback` → `POST /api/plugin-connections/{id}/authenticate/callback` → `status=ready`。
- **桌面端自更新签名发布（阶段 5 C4 — BLOCKED）**：待配置 `TAURI_SIGNING_PRIVATE_KEY`、`TAURI_UPDATER_PUBKEY` 及 `releases.botseat.dev` CDN 发布凭据后完成签名更新包安装重启演练。
- **对接 `Spec 013`（本机控屏）**：桌面端 `ws_viewer_screen_stream` 已统一走 `resolve_request_origin`，企业空间已强制返回 `screen_space_unsupported`。
- **对接 `Spec 014`（Flutter 跨平台移动端）**：托管 Web 仅负责桌面与移动浏览器响应式访问，不承载原生推送与移动 App 壳层。
