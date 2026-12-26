<div align="center">

<img src="apps/desktop/src/assets/botseat-app-icon.png" alt="BotSeat" width="96" height="96" />

# BotSeat

**纯 Rust 编写的本地自托管 Grok Bot 替代方案 —— 支持个人部署，更支持企业级大规模批量部署与管控！**

给每个 AI 员工一个工位、一台自己的电脑 —— 跑在你的机器上，按你的规矩办事。

[![GitHub stars](https://img.shields.io/github/stars/jingyi0605/BotSeat?style=flat&logo=github)](https://github.com/jingyi0605/BotSeat/stargazers)
[![Release](https://img.shields.io/github/v/release/jingyi0605/BotSeat?include_prereleases&sort=semver)](https://github.com/jingyi0605/BotSeat/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg?logo=rust)](https://www.rust-lang.org)

[快速开始](#快速开始) · [能做什么](#能做什么) · [插件市场与开放生态](#插件市场与开放生态) · [企业管控](#给团队和-it) · [English](README.md)

</div>

<p align="center">
  <img src="docs/assets/readme/zh/hero.png" alt="BotSeat 桌面端：AI 员工汇报项目进度，发邮件前先等你点头，右侧能看到它自己的屏幕" width="100%" />
</p>

## 能做什么

<table>
<tr>
<td width="50%" valign="top">

### 自带一台电脑

每个 AI 员工都有真桌面、真浏览器。屏幕实时可看，扫码登录这类事随时点「接管」自己来。

<img src="docs/assets/readme/zh/computer.png" alt="实时查看 AI 员工的屏幕，遇到扫码登录可点右上角「接管控制」" width="100%" />

</td>
<td width="50%" valign="top">

### 只在要紧时打扰你

平时在后台安静干活，只有需要你批准或拍板时，才弹出一张决策卡片。

<img src="docs/assets/readme/zh/decisions.png" alt="群聊里的决策卡片：每个 AI 员工对外发送前都先等你批准" width="100%" />

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 交成果，不交聊天记录

交回来的是带图表、带出处、能直接预览的成果，不用翻几百条对话找答案。

<img src="docs/assets/readme/zh/outcomes.png" alt="交回来的用量汇总：每日明细表、柱状图和要点结论" width="100%" />

</td>
<td width="50%" valign="top">

### 一群 AI 员工协作

拉个群让它们分工接力，再排上定时任务，7×24 小时不停工。

<img src="docs/assets/readme/zh/team.png" alt="多个 AI 员工在群聊里分工推进同一个目标，右侧排着定时任务" width="100%" />

</td>
</tr>
<tr>
<td width="50%" valign="top">

### 一键接入企业

勾选「连接到企业」，模型、费用、可用工具和离职交接全由 IT 统一管。

<img src="docs/assets/readme/zh/enterprise.png" alt="由企业统一托管的「工具与审批」：只读展示，每个工具设为放行、询问或禁止" width="100%" />

</td>
<td width="50%" valign="top">

### 哪块屏幕都能用

浏览器打开就用，也有桌面端（macOS / Windows / Linux）和手机端（iOS / Android）。

<img src="docs/assets/readme/zh/everywhere.png" alt="BotSeat 桌面端、手机端，以及常驻桌面的悬浮坞" width="100%" />

</td>
</tr>
</table>

## 对你，对公司

| 对你 | 对公司 |
| --- | --- |
| 一台小 VPS 或自己的电脑就能跑 | 全员用同一个 App，不用另外推客户端 |
| 模型密钥只放在你的服务器上，不进 AI 员工的电脑 | IT 统一选模型、管费用 |
| 云端 API、会员订阅、本地模型随便接 | 员工离职，工作用的 AI 员工干净交给接班人 |
| 能语音聊，也能在飞书、钉钉里直接找它 | 只有 IT 批准的插件和工具才能用 |

## 为什么选 BotSeat

- **Rust 内核，够轻** —— 2C4G 小 VPS 上 1 个容器就能跑；要完整桌面，也只要 2 个容器。
- **你始终说了算** —— 看着它干，随时接管，只审批真正要紧的事。
- **数据留在自己家** —— 完全自托管，默认只在本机访问；每次模型调用发往哪里由你决定。
- **一个人能用，一家公司也能用** —— 同一个 App，个人自用或交给 IT 统一管控都行。
- **开源、生态大** —— MIT 协议，50+ 模型服务商、45 个内置插件，一键直连全网 11.9 万+ 开放 MCP 应用。

## 快速开始

**macOS / Linux**

```bash
curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh
```

自动校验 SHA-256 与 Sigstore 签名 · [查看 install.sh](scripts/release/install.sh)

> **Beta 版**：`v0.1.0` 正式版发布前，请用这行安装最新预览版：`curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | BOTSEAT_UPDATE_CHANNEL=beta sh`

安装脚本会带你走一遍简单的设置向导。完成后打开 **http://127.0.0.1:8787**，或者用桌面端、手机端连接。

<details>
<summary><b>小 VPS（不要桌面，只跑 1 个容器）</b></summary>

聊天、记忆、定时任务、语音、各类应用集成都能用，2C4G 服务器足够：

```bash
curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh -s -- --sandbox none
```

已经装好了？运行 `botseat install --sandbox none` 即可切换。

</details>

<details>
<summary><b>Windows（PowerShell）</b></summary>

```powershell
irm https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.ps1 | iex
```

想装 Beta 版，先运行 `$env:BOTSEAT_UPDATE_CHANNEL="beta"`。没有 WSL 或 Hyper-V？用下面的云沙箱。

</details>

<details>
<summary><b>云沙箱（阿里云无影、E2B、Daytona、Boat）</b></summary>

本地只跑“大脑”，AI 员工的电脑按需租用，闲置自动休眠：

```bash
botseat install --sandbox wuying   # 也可以：e2b | daytona | boat
```

</details>

<details>
<summary><b>从源码用 Docker Compose 启动</b></summary>

```bash
curl -fsSL https://github.com/jingyi0605/BotSeat/archive/refs/heads/main.tar.gz | tar xz
cd BotSeat-main/docker
docker compose up -d --build
```

然后打开 **http://127.0.0.1:8787**。

</details>

## 插件市场与开放生态

**50+ 模型服务商 · 45 个内置插件 · 119,000+ 全网开放 MCP 应用 · 标准插件开放协议**

<table>
<tr>
<td width="50%" valign="top">

### 45 个内置插件，开箱即用

在插件中心一键安装并配对即时通讯、网盘 NAS、办公协作、消息推送与账号安全工具。

<img src="docs/assets/readme/plugins-featured.jpg" alt="BotSeat 插件中心精选推荐：内置 45 个开箱即用插件，覆盖即时通讯、办公协作、文件存储与账号安全" width="100%" />

</td>
<td width="50%" valign="top">

### 通过 MCP 接入全网 11.9 万+ 开放应用

在线市场聚合 MCP Registry（10 万+）、魔搭社区（1.3 万+）、Pipedream（3,200+）、Composio（2,300+）与 GitHub 社区，搜到即装。

<img src="docs/assets/readme/plugins-marketplace.jpg" alt="BotSeat 在线市场：聚合 MCP Registry、魔搭社区、Pipedream、Composio 与 GitHub 社区共 119,182+ 开放应用" width="100%" />

</td>
</tr>
</table>

- **模型支持**：DeepSeek、通义千问、Kimi、智谱 GLM、MiniMax、阶跃星辰、火山方舟、硅基流动，以及 OpenAI、Anthropic、Gemini、xAI；本地可接 Ollama、vLLM、LM Studio。
- **内置插件（45 个）**：微信 iLink、飞书、钉钉、企业微信、WhatsApp、Signal、Slack、Telegram、邮件、阿里云盘、百度网盘、飞牛 NAS、群晖、Nextcloud、S3、AList、思源笔记、高德地图、GitHub、Notion、Home Assistant、1Password、Bitwarden 等。
- **全网十万+ 开放 MCP 应用**：在插件中心直接搜索并按指引安装全网 119,000+ 开放应用，也支持任意自定义 MCP 服务与 OpenAPI 接口文档。
- **标准协议自定义插件，免 PR 注册到 BotSeat 插件中心**：支持用标准 MCP（远程 HTTP 或本地打包）、OpenAPI 或纯 Markdown 技能编写自定义插件，也可在桌面端 **插件中心 → 开发插件** 一键生成模板并测试（兼容 `.cursor-plugin`）。将带标准 `plugin.json` 的插件放到公开 GitHub 仓库并打上 **`botseat-plugin`** Topic 标签，几分钟内即可自动收录到 BotSeat 插件中心，署你自己的 GitHub 名称并支持用户一键安装（也支持添加团队私有插件源）。详见 [插件开发手册](docs/插件开发手册/README.md) 与 [插件市场自动收录指南](docs/插件开发手册/04-发布与插件市场自动收录指南.md)。

## 给团队和 IT

1. **同一个 App，一个开关** —— 员工勾选「连接到企业」即可，不用另外推一套客户端。
2. **模型和费用 IT 说了算** —— 模型和密钥统一管理；员工不能自己加密钥，只能查看本人用量。
3. **离职交接一步到位** —— 工作用的 AI 员工干净移交给接班人，个人 AI 员工和私聊严格隔开。
4. **只用批准过的工具** —— 插件和 MCP 服务默认禁用，IT 批准后才能用，公司内网工具也一样。

BotSeat 本身（命令行、服务端、桌面端、手机端，以及企业空间客户端模式）**全部 MIT 开源**；它所连接的企业管控台 **BotSeat Hub** 是商业产品，咨询请走 [GitHub Issues](https://github.com/jingyi0605/BotSeat/issues)。

## 默认就安全

- **密钥不出服务器** —— 模型密钥和登录凭据从不交给 AI 员工的电脑。
- **看随便看，动手先问** —— 发消息、改东西默认要你点头，除非你设为自动允许。
- **默认只在本机** —— 只监听本机地址；想在外面用，可以通过 Tailscale 私密访问。

<details>
<summary><b>架构、源码构建与参与贡献</b></summary>

BotSeat 由 Rust workspace（`crates/`）、Tauri v2 + React 桌面端 / 托管 Web（`apps/desktop`）和 Flutter 手机端（`apps/mobile`）组成。

**环境要求**：Rust（见 `rust-toolchain.toml`）、Docker、pnpm 10+；手机端另需 Flutter 3.27+。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop build
```

- 贡献规范：[AGENTS.md](AGENTS.md)
- 插件开发手册：[docs/插件开发手册/README.md](docs/插件开发手册/README.md)
- BotSeat 与 Hub 双仓协作规范：[docs/development/20261215-BotSeat与Hub双仓协作规范.md](docs/development/20261215-BotSeat与Hub双仓协作规范.md)

</details>

## 许可证

[MIT](LICENSE) · 第三方声明：[THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES)
