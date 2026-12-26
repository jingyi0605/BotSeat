<div align="center">

<img src="apps/desktop/src/assets/botseat-app-icon.png" alt="BotSeat" width="88" height="88" />

# BotSeat

**纯 Rust 编写的本地自托管 Grok Bot 替代方案 —— 支持个人部署，更支持企业级大规模批量部署与管控！**

给每个数字员工一个独立工位和一台属于它的真电脑。  
个人场景 1～2 个容器开箱即用；企业场景无缝接入 **BotSeat Hub**，实现全员模型治理、权限管控、跨员委派与离职交接。

[English](README.md) · [简体中文](README.zh-CN.md)

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Core-Rust-orange.svg)](Cargo.toml)
[![Desktop: Tauri v2](https://img.shields.io/badge/Desktop-Tauri%20v2-24C8DB.svg)](apps/desktop)
[![Mobile: Flutter](https://img.shields.io/badge/Mobile-Flutter-02569B.svg)](apps/mobile)
[![Enterprise Ready](https://img.shields.io/badge/Scale-Personal%20%26%20Enterprise-6C5CE7.svg)](#企业级大规模部署与统一管理)

[快速开始](#快速开始) · [核心差异](#为什么选择-botseat) · [企业级管控](#企业级大规模部署与统一管理) · [沙箱矩阵](#沙箱自选byo-sandbox) · [模型支持](#模型自选byo-model) · [插件与 MCP](#插件与-mcp-生态) · [架构总览](#架构总览)

</div>

---

**BotSeat** 是一款基于 **Rust** 从零编写、**MIT 协议**开源的 **Grok Bot 本地自托管替代方案**，原生兼顾**个人私有化工作台**与**企业级大规模部署和统一管理**。

与闭源云端 Agent 或臃肿的 Node/Electron 开源平替不同，BotSeat 用 **13 个分层 Rust Crate + Tauri v2 桌面端 + Flutter 移动端**把单机部署压缩到 **1～2 个容器**（个人模式内置 PostgreSQL 17），同时在协议与内核层完整打通了企业级治理能力：统一模型网关与用量计量、机器人单所有者隔离、员工离职两阶段交接、跨员工委派与出站脱敏，以及默认拒绝的企业插件/MCP 管控。

<!--
  发布前请将真实截图或 30 秒操作录屏放入 docs/assets/ 并取消注释：
  <p align="center">
    <img src="docs/assets/hero-desktop-zh.png" alt="BotSeat 桌面端实时看屏与决策卡片" width="100%" />
  </p>
-->

## 为什么选择 BotSeat

| 对比维度 | 闭源云端产品（如 Grok Bot） | 常见 Node / Electron 开源平替 | **BotSeat（Rust + MIT）** |
| --- | --- | --- | --- |
| **架构与资源占用** | 闭源黑盒云服务 | Node/TS + Electron 内存与镜像臃肿 | **纯 Rust 核心 + Tauri v2 + Flutter** —— 单静态 CLI、1～2 容器、可选内嵌 PG17 |
| **数据与密钥主权** | 托管在厂商云端 | 常将密钥直接注入沙箱容器 | **100% 本地自托管**；模型密钥与 OAuth 凭据严守 `worker`，永不进沙箱 |
| **企业级大规模管控** | 绑定商业云且不可私有化 | 仅面向个人/小团队，缺少企业治理 | **完整企业空间与 Hub 协议** —— 统一模型治理、配额计量、默认拒绝插件、离职交接 |
| **沙箱与硬件适配** | 强绑定单一云环境 | 逼迫本机跑沉重虚拟机 | **8 种沙箱模式** —— 零虚拟机（`--sandbox=none`，2C4G 可跑）、Docker、OS 沙箱、macOS `local-vm`、阿里云无影 / E2B / Daytona / Boat |
| **交互与交付体验** | 聊天长流刷屏 | 聊天长流刷屏 | **注意力优先的决策卡片** + **实时看屏一键接管** + **带分级依据的可验证交付（Outcome）** |
| **生态覆盖** | 偏重欧美 SaaS | 偏重欧美 SaaS | **全球 + 本土双生态** —— 42+ 内置连接器（飞书、钉钉、企微、阿里云盘、飞牛/群晖 NAS、Slack、WhatsApp、GitHub、Bitwarden）+ **MCP / OpenAPI 3.x / Composio / Pipedream** |

## 企业级大规模部署与统一管理

BotSeat 使用**同一套全端客户端**（桌面端、托管 Web、移动端）：个人场景直连本地 Server，在地址页勾选「连接到企业」即可接入 **BotSeat Hub**，在组织范围内实现安全、可控、可审计的大规模数字员工落地：

- **统一模型治理，杜绝影子 AI**：进入企业空间后，对话、语音、生图、定时任务与后台工具等全量 16 个能力槽统一经由 Hub 模型网关调度；员工端自动隐藏所有自定义模型配置并拦截写操作（`403`），仅展示本人只读 Token 用量；与 Hub 断连时严格 **Fail-Closed** 暂停受影响任务，绝不静默回退到个人服务器或个人密钥。
- **单所有者隔离与两阶段离职交接**：每个数字员工同一时间仅归属一位所有者，团队通过共享角色模板与任务委派协作，而非共用上下文或凭据。员工离职时，通过标准两阶段交接协议（`freeze → export → stage-import → activate → finalize / rollback`）递增 `ownership_epoch` 将企业机器人平滑移交新所有者，立即阻断前任旧会话，并严格排除个人机器人、私聊与私人凭据。
- **跨员工协同委派与出站脱敏**：在桌面端直接浏览同事目录与企业频道，发起/接收/验收跨员工 Outcome 委派，支持 `OriginChain` 转派范围上限与自动接单规则；内置出站脱敏器确保仅共享获准的协作摘要与交付依据，不泄露个人对话、屏幕与凭据。
- **企业模板、技能与默认拒绝插件治理**：由 Hub 审核并下发角色模板、Outcome 工作流模板与企业技能；企业插件中心执行**默认拒绝（Default-Deny）**准入策略，支持安装与运行时实时校验、SHA-256 校验的企业私有 `.zip` 插件包以及内网 HTTP-MCP 集成。
- **加密鉴权与干净的开源边界**：企业反向代理采用单前缀 Ed25519 签名校验（支持 `keyId` 轮转）与 Shadow Session；企业模式自动零启内嵌 PG17 与本地模型桥以便水平扩展；BotSeat 本身保持 **100% MIT 开源独立发布**，不混入私有管控台代码。

## 个人工作台与核心能力

- **实时看屏 & 一键接管（Take Over）**：每个数字员工拥有独立 Linux 桌面、真实浏览器、PTY 终端与工作区。通过低延迟 VNC/RFB 实时围观工作画面，需要扫码登录或微调时一键接管键盘鼠标。
- **注意力优先的决策卡片与可验证交付**：后台静默执行，仅在需要人工拍板或敏感写操作审批时弹出决策卡（`仅本次允许 / 以后自动允许 / 拒绝`）；交付成果自带分级依据，对话内原生渲染 ECharts 图表、Mermaid、KaTeX、PDF/Office 预览与沙箱 HTML。
- **多 Bot 群聊接力 & 持久记忆**：多个角色型数字员工在群聊中分工接力，支持 7×24 定时例行任务、后台 Shell 异步唤醒，以及自动化记忆巩固（Dreaming）。
- **实时语音控屏 & 本机桥接**：支持 Gemini Live 实时语音及按需懒启动的本地离线语音（`voice-local`，空闲 0 进程）；可选开启经用户明确授权的 **Host Bridge** 协助操作本机屏幕或 macOS 信息/通讯录。
- **全端原生体验**：
  - **同源托管 Web**：部署完打开 `http://127.0.0.1:8787` 即用，零客户端安装门槛。
  - **Tauri v2 桌面端**：支持 macOS（原生 macOS 26 `NSGlassEffectView` 液态玻璃，老系统自动降级）、Windows、Linux，内置 **BotDock 浮窗**随手拖拽文件派活。
  - **Flutter + Rust Core 移动端**：跨平台 iOS & Android 客户端，同样具备液态玻璃视觉质感。

## 快速开始

### 1. 一行命令安装（macOS / Linux）

```bash
curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh
```

<details>
<summary>Windows (PowerShell) 及 Beta 预览版通道</summary>

**Windows PowerShell：**
```powershell
irm https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.ps1 | iex
```

**安装最新 Beta 预览版（`v0.1.0` 正式版发布前）：**
```bash
BOTSEAT_UPDATE_CHANNEL=beta curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh
```

</details>

安装脚本会自动校验 `SHA256SUMS`，安装单静态 `botseat` CLI 并引导完成初始化配置。启动完成后，浏览器打开 **`http://127.0.0.1:8787`**，或直接使用桌面端 / 移动端连接。

### 2. 按需选择部署形态

```bash
# 轻量零沙箱模式（仅 1 个 worker 容器，2C4G 服务器即可流畅运行）
botseat install --sandbox none

# 标准本地双容器模式（worker + computer 完整虚拟电脑，默认）
botseat install --sandbox docker

# macOS 26+ Apple Silicon 原生 container 运行时（免装 Docker Desktop）
botseat install --sandbox local-vm

# 云沙箱模式（单 worker 容器 + 按需唤醒云端虚拟电脑，Windows 免装 WSL/Hyper-V）
botseat install --sandbox wuying     # 同时支持：e2b | daytona | boat
```

### 3. 从源码使用 Docker Compose 本地体验

```bash
git clone https://github.com/jingyi0605/BotSeat.git
cd BotSeat/docker
docker compose up -d --build
```

启动完成后打开 **`http://127.0.0.1:8787`** 即可体验。

<details>
<summary>常用运维命令</summary>

```bash
botseat setup            # 交互式配置向导
botseat status           # 查看服务运行与健康状态
botseat doctor           # 深度体检（宿主机、容器、PG17、沙箱、模型连通性）
botseat provider         # 管理个人空间模型服务商与 OAuth 订阅登录
botseat tailscale        # 一键配置 Tailscale Serve 私有 HTTPS 访问
botseat update           # 后台静默校验升级（失败自动回滚）
botseat logs             # 查看自动脱敏后的运行日志
```

</details>

## 沙箱自选（BYO Sandbox）

BotSeat 通过统一的 `SandboxDriver` 抽象将大脑（`worker`）与执行环境彻底解耦：

| 模式 | 容器数量 | 适用场景 |
| --- | --- | --- |
| `none` | 仅 `worker`（1） | 对话、记忆、Outcome 交付、MCP/OpenAPI/SaaS 工具、语音，2C4G 小服务器轻松运行 |
| `docker` *（默认）* | `worker` + `computer`（2） | 完整自托管 Linux 虚拟桌面（内置 Chromium、PTY 终端与实时 VNC 控屏） |
| `os-sandbox` | 仅 `worker`（1） | 免 Docker 的跨平台 OS 原生轻量进程/文件隔离沙箱 |
| `local-vm` | `worker` + Apple `container` | macOS 26+ Apple Silicon 原生轻量 Linux 虚拟电脑（免 Docker Desktop） |
| `wuying` / `e2b` / `daytona` / `boat` | 仅 `worker`（1） | 按需唤醒、空闲自动休眠的云沙箱（Windows 免装 WSL2 / Hyper-V 也能用完整桌面） |

## 模型自选（BYO Model）

个人空间内置 **7 大核心服务商 + 43 套声明式预设**（支持 API Key、订阅 OAuth 与本地私有模型）；企业空间由 BotSeat Hub 统一供应与计量：

- **国产与亚太模型**：DeepSeek、通义千问 Qwen（国内/国际）、Kimi / Moonshot、智谱 GLM / Z.ai、MiniMax、阶跃星辰 StepFun、小米 MiMo、火山方舟 Volcengine Ark、百度千帆、腾讯云 TokenHub、华为云 MaaS、硅基流动 SiliconFlow。
- **国际前沿与订阅直连**：OpenAI（API + Codex OAuth）、Anthropic（API + Claude Code OAuth）、Google Gemini & Google AI Ultra、xAI、Mistral、Groq、OpenRouter、Together AI、Fireworks、OpenCode Zen。
- **本地私有部署**：Ollama、vLLM、LM Studio 及任意兼容 OpenAI / Anthropic / Google 协议的自定义网关。

## 插件与 MCP 生态

**42+ 内置连接器** 叠加平台级扩展能力：

- **消息与通知**：飞书、钉钉（机器人 + 工作区）、企业微信、WhatsApp、Signal、Slack、Discord、Telegram、邮件（IMAP/SMTP）、Bark、Gotify、ntfy、PushPlus、Server酱。
- **网盘与私有 NAS**：阿里云盘、百度网盘、AList、飞牛 NAS（fnOS）、群晖 NAS（Synology）、Nextcloud、Google Drive、OneDrive、Dropbox、Box、S3、WebDAV、SMB、NFS。
- **开发、办公与凭据安全**：GitHub、Google Calendar、Notion、思源笔记（SiYuan）、高德地图、Home Assistant、**Bitwarden**、**1Password**（零明文泄露浏览器自动填充）、Codex Host、DSH Web、T3 Code。
- **平台级工具杠杆**：
  - **标准 MCP**：原生支持本地 stdio、远程 Streamable HTTP / SSE 与企业内网 HTTP-MCP；
  - **零代码 OpenAPI 3.x**：导入任意 JSON/YAML 接口文档即可生成带 SSRF 防护的受控工具；
  - **Composio & Pipedream Connect**：一行配置解锁数千款 SaaS 应用；
  - **智能延迟工具目录（`LazyToolCatalog`）**：工具数量超过阈值时自动折叠为按需检索/加载元工具，装再多插件也不会撑爆上下文。

## 安全与工程边界

- **密钥永不进沙箱**：LLM API Key、OAuth 刷新令牌与搜索密钥只存在 `worker` 中，隔离于执行沙箱之外。
- **读放行、写审批**：只读工具默认自动执行，写操作与对外消息发送默认弹出审批卡片（支持按单个工具粒度自定义放行或拦截，企业空间由 Hub 统一约束）。
- **可验证供应链**：所有发布产物附带统一 `SHA256SUMS` 与 Cosign 无密钥 `.sigstore.json` 签名校验包。
- **默认本地隐私优先**：默认仅监听 `127.0.0.1`，公网暴露可按需开启 Caddy 自动 HTTPS（`--profile https`）或私有 **Tailscale Serve**。

## 架构总览

BotSeat 采用单向分层的 **13 个 Rust Crate Workspace** + Tauri v2 桌面端 + Flutter 移动端：

```text
botseat-rs/
├── crates/
│   ├── botseat-core          # 纯领域模型、工具契约与服务商预设（零 IO / 零外部依赖）
│   ├── botseat-db            # PostgreSQL 17 表结构与原生 SQL 迁移（支持内嵌与外置）
│   ├── botseat-server        # Axum HTTP/WS 服务、Ed25519 Hub 鉴权与同源托管 Web 静态服务
│   ├── botseat-worker        # Agent 编排循环、定时例行任务、记忆巩固与交付验收
│   ├── botseat-daemon        # 合并主进程（Server + Worker + Migrate + 按需语音）
│   ├── botseat-computer      # 虚拟电脑控制面（PTY、CDP 浏览器、X11/VNC 原子控屏）
│   ├── botseat-os-sandbox    # 跨平台 OS 原生轻量沙箱
│   ├── botseat-host-bridge   # 可选受控本机屏幕与 macOS 信息/通讯录桥接
│   ├── botseat-messaging     # 统一 LLM 网关、OAuth 号池、语音、网页与生图工具
│   ├── botseat-plugins       # 42+ 原生连接器、MCP 运行时、OpenAPI 3.x、LazyToolCatalog
│   ├── botseat-cli           # 单静态二进制部署与全生命周期运维 CLI
│   ├── botseat-sigstore      # Cosign 无密钥签名与 SHA-256 校验
│   └── botseat-mobile-ffi    # 移动端 Rust 核心 FFI 桥接（flutter_rust_bridge）
├── apps/
│   ├── desktop/              # Tauri v2 + React 19 桌面端与同源托管 Web
│   └── mobile/               # Flutter + Rust Core 跨平台 iOS / Android 客户端
└── deploy/                   # 标准 1～2 容器 Docker Compose 编排清单
```

<details>
<summary>源码构建与开发者文档</summary>

**环境要求**：Rust 1.86+（见 `rust-toolchain.toml`）、Docker、pnpm 10+（桌面/Web 端）、Flutter 3.27+（移动端）。

```bash
# Rust 工作区校验
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 构建桌面端 / 托管 Web 前端
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop build
```

- 开发规范：[AGENTS.md](AGENTS.md)
- 个人端与企业 Hub 协作边界：[docs/development/20261215-BotSeat与Hub双仓协作规范.md](docs/development/20261215-BotSeat与Hub双仓协作规范.md)
- 插件开发手册：[docs/插件开发手册/README.md](docs/插件开发手册/README.md)
- 总体规划（Spec 001）：[specs/001-BotSeat-Rust轻量化重写总体规划/README.md](specs/001-BotSeat-Rust轻量化重写总体规划/README.md)

</details>

## 许可证

本项目采用 [MIT](LICENSE) 许可证开源发布。第三方组件声明见 [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES)。
