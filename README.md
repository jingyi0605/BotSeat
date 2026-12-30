<div align="center">

<img src="apps/desktop/src/assets/botseat-app-icon.png" alt="BotSeat" width="96" height="96" />

# BotSeat

**A locally self-hosted Grok Bot alternative written in pure Rust — supporting personal deployment as well as enterprise-grade large-scale batch deployment and control!**

Give every AI teammate its own seat and its own computer — on your hardware, under your rules.

[![GitHub stars](https://img.shields.io/github/stars/jingyi0605/BotSeat?style=flat&logo=github)](https://github.com/jingyi0605/BotSeat/stargazers)
[![Release](https://img.shields.io/github/v/release/jingyi0605/BotSeat?include_prereleases&sort=semver)](https://github.com/jingyi0605/BotSeat/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg?logo=rust)](https://www.rust-lang.org)

[Quick Start](#quick-start) · [Features](#what-you-get) · [Plugin Marketplace](#plugin-marketplace--open-ecosystem) · [For teams](#for-teams-and-it) · [简体中文](README.zh-CN.md)

</div>

<p align="center">
  <img src="docs/assets/readme/en/hero.png" alt="BotSeat desktop: a bot reports on a project and waits for your OK before sending an email, with its own screen shown on the side" width="100%" />
</p>

## What you get

### Its own computer

Each bot gets a real desktop and browser. Watch its screen live; click **Take Over** anytime to sign in yourself.

<p align="center">
  <img src="docs/assets/readme/en/computer.png" alt="Watching a bot's live screen as it reaches a QR-code sign-in, with the Take Over button in the corner" width="100%" />
</p>

### Decisions, not noise

Bots work quietly in the background and pop a Decision Card only when you need to approve or decide.

<p align="center">
  <img src="docs/assets/readme/en/decisions.png" alt="Decision Cards in a group chat: each bot waits for your approval before anything goes out" width="100%" />
</p>

### Finished work, not transcripts

Get finished work with charts, sources, and file previews — not endless chat logs.

<p align="center">
  <img src="docs/assets/readme/en/outcomes.png" alt="A finished usage summary with a daily table, a bar chart, and key takeaways" width="100%" />
</p>

### A team of bots

Bots share a group room, hand off tasks, and run scheduled routines around the clock.

<p align="center">
  <img src="docs/assets/readme/en/team.png" alt="Several bots splitting one shared goal in a group chat, with scheduled tasks on the side" width="100%" />
</p>

### Enterprise with one switch

Tick "Connect to Enterprise" and IT manages models, spending, approved tools, and offboarding.

<p align="center">
  <img src="docs/assets/readme/en/enterprise.png" alt="Tools & Permissions managed centrally by the company Hub: read-only enterprise policy controls" width="100%" />
</p>

### On every screen

Use it in your browser, on desktop (macOS, Windows, Linux), or on mobile (iOS, Android).

<p align="center">
  <img src="docs/assets/readme/en/everywhere.png" alt="BotSeat on desktop and phone, plus the always-on floating dock" width="100%" />
</p>

## For you, and for your company

| For you | For your company |
| --- | --- |
| Runs on a small VPS or your own Mac/PC | Same app for everyone — no separate client to roll out |
| Model keys stay on your server, never on the bot's computer | IT picks the models and controls spending |
| Use any model: cloud API, subscription, or fully local | Work bots move cleanly to a successor when someone leaves |
| Talk by voice or from the chat apps you already use | Only IT-approved plugins and tools run |

## Why BotSeat

- **Tiny Rust core** — 1 container on a small 2C4G VPS, or 2 containers with a full local desktop.
- **You stay in the loop** — watch it work, take over anytime, approve only what matters.
- **Your data stays home** — fully self-hosted and private by default; you choose where model calls go.
- **One person or a whole company** — the same app works solo or under central IT control.
- **Open ecosystem** — MIT licensed, 50+ model providers, 45 built-in plugins, and 119,000+ open MCP apps.

## Quick Start

**macOS / Linux**

```bash
curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh
```

Verifies SHA-256 checksums and Sigstore signatures · [Read install.sh](scripts/release/install.sh)

> **Version selection:** with no stable release published yet, the installer automatically falls back to the latest beta. The `install.sh` attached to each GitHub Release installs exactly that release (`curl -fsSL https://github.com/jingyi0605/BotSeat/releases/download/<tag>/install.sh | sh`). Set `BOTSEAT_VERSION=<tag>` or `BOTSEAT_UPDATE_CHANNEL=stable|beta` on the `sh` side of the pipe to override.

The installer starts a short setup wizard and reports each step. When it finishes, it prints the access URL, next steps, and common commands; open the URL shown (default **http://127.0.0.1:8787**) or connect the desktop or mobile app. Every run writes a full log to `~/.botseat/logs/install-*.log`.

<details>
<summary><b>Small VPS (no desktop, 1 container)</b></summary>

Great for chat, memory, routines, voice, and app integrations on a 2C4G server:

```bash
curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh -s -- --sandbox none
```

Already installed? Run `botseat install --sandbox none`.

</details>

<details>
<summary><b>Windows (PowerShell)</b></summary>

```powershell
irm https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.ps1 | iex
```

For the beta, run `$env:BOTSEAT_UPDATE_CHANNEL="beta"` first. No WSL or Hyper-V? Use a cloud sandbox (below).

</details>

<details>
<summary><b>Cloud sandboxes (E2B, Daytona, Boat, Alibaba Cloud Wuying)</b></summary>

Run only the brain locally and rent the bot's computer on demand; it sleeps when idle:

```bash
botseat install --sandbox e2b      # or: daytona | boat | wuying
```

</details>

<details>
<summary><b>Docker Compose from source</b></summary>

```bash
curl -fsSL https://github.com/jingyi0605/BotSeat/archive/refs/heads/main.tar.gz | tar xz
cd BotSeat-main/docker
docker compose up -d --build
```

Then open **http://127.0.0.1:8787**.

</details>

## Plugin Marketplace & Open Ecosystem

**50+ model providers · 45 built-in plugins · 119,000+ open MCP apps · Standard plugin protocol**

### 45 built-in plugins, ready to use

Connect messaging, cloud drives, NAS, calendars, and password managers right from Plugin Center.

<p align="center">
  <img src="docs/assets/readme/en/plugins-featured.png" alt="BotSeat Plugin Center showing built-in plugins across messaging, collaboration, notifications, storage, and security" width="100%" />
</p>

### 119,000+ open apps via MCP

Search and install with guided setup from MCP Registry (100,000+), ModelScope (13,600+), Pipedream (3,200+), Composio (2,300+), and GitHub Community.

<p align="center">
  <img src="docs/assets/readme/en/plugins-marketplace.png" alt="BotSeat Online Marketplace aggregating 119,182+ open apps from MCP Registry, ModelScope, GitHub Community, Pipedream, and Composio" width="100%" />
</p>

- **Models:** OpenAI, Anthropic, Google Gemini, xAI, Mistral, OpenRouter, DeepSeek, Qwen, Kimi, Zhipu GLM, MiniMax — or local with Ollama, vLLM, LM Studio.
- **Built-in plugins (45):** WeChat iLink, WhatsApp, Signal, Slack, Discord, Telegram, Email, Feishu / Lark, DingTalk, WeCom, Google Drive, OneDrive, Dropbox, S3, Synology, fnOS NAS, Nextcloud, Aliyun Drive, GitHub, Notion, Home Assistant, 1Password, Bitwarden, and more.
- **119,000+ open apps via MCP:** Search and install directly inside Plugin Center from MCP Registry, ModelScope, Pipedream, Composio, or any OpenAPI spec and custom MCP server.
- **Build & register custom plugins (no PR required):** Write a standard-protocol plugin using MCP (remote HTTP or local package), OpenAPI, or Markdown skills — or scaffold one inside **Plugin Center → Develop Plugin** (also compatible with `.cursor-plugin`). Put a `plugin.json` in your public GitHub repo and add the **`botseat-plugin`** topic, and BotSeat Plugin Center automatically discovers and lists it within minutes under your GitHub name (private/team plugin source URLs are also supported). See the [Plugin Developer Handbook](docs/插件开发手册/README.md) and [Auto-Listing Guide](docs/插件开发手册/04-发布与插件市场自动收录指南.md).

## For teams and IT

1. **Same app, one switch** — employees tick "Connect to Enterprise"; no separate client to roll out.
2. **IT controls models & spend** — models and keys are managed centrally; employees can't add personal keys and see read-only personal usage.
3. **One-step offboarding** — transfer work bots cleanly to a successor while keeping personal bots and private chats strictly separate.
4. **Approved tools only** — plugins and MCP servers stay blocked until IT approves them, including internal company tools.

BotSeat — CLI, server, desktop, mobile, and Enterprise Space client mode — is **MIT open source**. **BotSeat Hub**, the enterprise control plane it connects to, is a commercial product; ask about it in [GitHub Issues](https://github.com/jingyi0605/BotSeat/issues).

## Safe by default

- **Keys never leave the server** — model keys and logins are never handed to the bot's computer.
- **Reads freely, asks before acting** — sending messages or changing things needs your OK unless you allow it.
- **Private network first** — listens only on your machine by default; share privately with Tailscale when you want.

<details>
<summary><b>Architecture, building from source & contributing</b></summary>

BotSeat is a Rust workspace (`crates/`) with a Tauri v2 + React desktop / hosted web app (`apps/desktop`) and a Flutter mobile app (`apps/mobile`).

**Prerequisites:** Rust (see `rust-toolchain.toml`), Docker, pnpm 10+, Flutter 3.27+ for mobile.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop build
```

- Contributor rules: [AGENTS.md](AGENTS.md)
- Plugin developer handbook (Chinese): [docs/插件开发手册/README.md](docs/插件开发手册/README.md)
- BotSeat ↔ Hub repository boundary (Chinese): [docs/development/20261215-BotSeat与Hub双仓协作规范.md](docs/development/20261215-BotSeat与Hub双仓协作规范.md)

</details>

## License

[MIT](LICENSE) · Third-party notices: [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES)
