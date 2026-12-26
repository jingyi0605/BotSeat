<div align="center">

<img src="apps/desktop/src/assets/botseat-app-icon.png" alt="BotSeat" width="88" height="88" />

# BotSeat

**A locally self-hosted Grok Bot alternative written in pure Rust — supporting personal deployment as well as enterprise-grade large-scale batch deployment and control!**

Give every AI teammate its own seat and its own computer.  
Deploy locally in 1–2 containers for personal use, or connect to **BotSeat Hub** for centralized model governance, permissions, and lifecycle control across an entire organization.

[English](README.md) · [简体中文](README.zh-CN.md)

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Core-Rust-orange.svg)](Cargo.toml)
[![Desktop: Tauri v2](https://img.shields.io/badge/Desktop-Tauri%20v2-24C8DB.svg)](apps/desktop)
[![Mobile: Flutter](https://img.shields.io/badge/Mobile-Flutter-02569B.svg)](apps/mobile)
[![Enterprise Ready](https://img.shields.io/badge/Scale-Personal%20%26%20Enterprise-6C5CE7.svg)](#enterprise-scale-deployment--unified-management)

[Quick Start](#quick-start) · [Why BotSeat](#why-botseat) · [Enterprise Management](#enterprise-scale-deployment--unified-management) · [Sandboxes](#bring-your-own-sandbox) · [Models](#bring-your-own-model) · [Integrations](#integrations--mcp) · [Architecture](#architecture)

</div>

---

**BotSeat** is a clean-room, **MIT-licensed Rust** replacement for **Grok Bot** that you can run completely on your own hardware — with **native support for enterprise-scale deployment and unified management**.

Unlike closed cloud-only agents or heavyweight Node/Electron clones that break down once a team grows past a few users, BotSeat combines a **fast 13-crate Rust core** (1–2 containers, embedded PostgreSQL 17, Tauri v2 desktop, Flutter mobile) with **production enterprise governance**: centralized model routing and quotas, single-owner bot isolation, two-phase employee offboarding handover, cross-employee delegation with outbound sanitization, and default-deny plugin/MCP policy enforcement.

<!--
  Launch visuals placeholder:
  Drop 4 real screenshots (or a 30s demo GIF/MP4) into docs/assets/ and uncomment:
  <p align="center">
    <img src="docs/assets/hero-desktop.png" alt="BotSeat desktop with live virtual computer and decision card" width="100%" />
  </p>
-->

## Why BotSeat

| Dimension | Closed Cloud Agents (e.g. Grok Bot) | Typical Node/Electron OSS Clones | **BotSeat (Rust + MIT)** |
| --- | --- | --- | --- |
| **Runtime & Footprint** | Closed cloud only | Heavy Node/TS + Electron RAM overhead | **Native Rust core + Tauri v2 + Flutter** — 1 static CLI, 1–2 containers, optional embedded PG17 |
| **Data & Secret Sovereignty** | Vendor-hosted | Often injects keys into agent containers | **100% self-hosted**; LLM keys & OAuth tokens stay strictly in `worker` and never enter sandboxes |
| **Enterprise Unified Management** | Limited or locked to vendor tier | Personal/small-team focus; shadow-AI risk | **Full Enterprise Space & Hub protocol** — unified model gateway, quotas, default-deny plugins, offboarding handover |
| **Sandboxes & Hardware Fit** | Cloud-locked | Forces heavy local VMs or one runtime | **8 Sandbox Modes** — 0-VM (`--sandbox=none` on 2C4G VPS), Docker, OS sandbox, macOS `local-vm`, E2B, Daytona, Boat, Alibaba Wuying |
| **Human-in-the-Loop UX** | Chat-stream noise | Chat-stream noise | **Attention-first Decision Cards** + **Live Screen Take Over** + **Verifiable Outcomes** with graded evidence |
| **Ecosystem Reach** | Western SaaS focus | Western SaaS focus | **Global + APAC Native** — 42+ built-in connectors (Slack, WhatsApp, GitHub, Feishu, DingTalk, WeCom, NAS, Bitwarden) + **MCP, OpenAPI 3.x, Composio, Pipedream** |

## Enterprise-Scale Deployment & Unified Management

BotSeat uses **one unified client** (Desktop, Hosted Web, and Mobile) that runs standalone in **Personal Space** and connects seamlessly to **BotSeat Hub** when you check *"Connect to Enterprise"* — delivering organization-wide governance without sacrificing developer ergonomics:

- **Unified Model Governance & Zero Shadow AI**: In Enterprise Space, all 16 model capability slots (chat, voice, image, routines, background tools) route exclusively through BotSeat Hub. Employee clients hide personal model settings, block unauthorized provider writes (`403`), show read-only personal token usage, and **fail closed** on Hub disconnect (never silently falling back to personal servers or personal API keys).
- **Single-Owner Isolation & Two-Phase Offboarding Handover**: Every bot has exactly one owner — teams share role templates and delegate tasks rather than sharing raw bot memory or credentials. When an employee leaves, enterprise bots transfer cleanly through a two-phase handover protocol (`freeze → export → stage-import → activate → finalize / rollback`) with incremented `ownership_epoch`, revoking old sessions while strictly excluding personal bots, private chats, and personal credentials.
- **Cross-Employee Collaboration & Outbound Sanitization**: Browse the enterprise directory and bound channels, delegate verifiable Outcomes across colleagues with `OriginChain` scope ceilings and auto-accept rules, and protect sensitive workspaces with automatic outbound payload sanitization so private chats, screens, and secrets never leak across boundaries.
- **Centralized Templates, Skills & Default-Deny Plugin Policy**: Distribute audited role templates, Outcome workflow templates, and enterprise skills. Enterprise Plugin Center enforces **default-deny** permissions synchronized with Hub, runtime install/execution checks, SHA-256-verified private `.zip` plugin packages, and intranet HTTP-MCP connectors.
- **Cryptographic Identity & Clean Licensing Boundary**: Authenticates enterprise reverse-proxy requests with Ed25519 signatures (with `keyId` rotation) and shadow sessions, skips embedded PG17 and local model bridges automatically in enterprise mode for lean horizontal scaling, and keeps the BotSeat repository 100% **MIT-licensed** and standalone from private Hub control planes.

## Personal Workspace & Core Capabilities

- **Live Computer & One-Click Take Over** — Every bot gets an isolated Linux desktop with a real browser, PTY shell, and workspace. Watch its screen live via low-latency VNC/RFB, pause, or click **Take Over** to type/login yourself.
- **Attention-First Decision Cards & Verifiable Outcomes** — Bots work quietly in the background, interrupt only when human sign-off or a sensitive write approval is needed (`Allow once` / `Always allow` / `Reject`), and deliver evidence-backed Outcomes with inline ECharts, Mermaid diagrams, KaTeX, PDF/Office previews, and sandboxed HTML rendering.
- **Multi-Bot Group Relay & Persistent Memory** — Coordinate specialized bots in group rooms, schedule 24/7 routines, run background shells with completion wakeups, and consolidate long-term memory automatically ("dreaming").
- **Real-Time Voice & Host Bridge** — Talk to your bots in real time via Gemini Live or on-demand local offline voice (`voice-local`, zero idle processes), plus optional user-confirmed **Host Bridge** control for your local machine screen and macOS Messages/Contacts.
- **Native Clients Everywhere** —
  - **Hosted Web** served directly from `worker` (`http://127.0.0.1:8787`) — zero client install required.
  - **Desktop App (Tauri v2)** for macOS (native macOS 26 Liquid Glass `NSGlassEffectView` with automatic fallback), Windows, and Linux — including the **BotDock** floating drag-and-drop widget.
  - **Mobile App (Flutter + Rust Core)** for iOS & Android with Liquid Glass UI.

## Quick Start

### 1. One-Line Install (macOS & Linux)

```bash
curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh
```

<details>
<summary>Windows (PowerShell) &amp; Prerelease / Beta Channel</summary>

**Windows PowerShell:**
```powershell
irm https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.ps1 | iex
```

**Install the latest beta prerelease (before `v0.1.0` stable):**
```bash
BOTSEAT_UPDATE_CHANNEL=beta curl -fsSL https://raw.githubusercontent.com/jingyi0605/BotSeat/main/scripts/release/install.sh | sh
```

</details>

The installer verifies `SHA256SUMS`, installs the single static `botseat` CLI, and launches the interactive setup wizard. Once ready, open **`http://127.0.0.1:8787`** in your browser or connect the Desktop / Mobile app.

### 2. Choose Your Footprint

```bash
# Lightweight mode (single `worker` container, 0 VMs — runs smoothly on a 2C4G VPS)
botseat install --sandbox none

# Full local virtual desktop (`worker` + `computer` 2-container stack, default)
botseat install --sandbox docker

# macOS 26+ Apple Silicon native container runtime (no Docker Desktop needed)
botseat install --sandbox local-vm

# Cloud sandbox mode (single `worker` container + on-demand cloud desktops)
botseat install --sandbox e2b        # also supports: daytona | boat | wuying
```

### 3. Run Locally with Docker Compose (From Source)

```bash
git clone https://github.com/jingyi0605/BotSeat.git
cd BotSeat/docker
docker compose up -d --build
```

Then open **`http://127.0.0.1:8787`** in your browser.

<details>
<summary>Essential CLI Commands</summary>

```bash
botseat setup            # Interactive configuration wizard
botseat status           # Health & service snapshot
botseat doctor           # Deep diagnostics (host, containers, DB, sandbox, inference)
botseat provider         # Manage personal AI model providers & OAuth logins
botseat tailscale        # Expose privately over Tailscale Serve HTTPS
botseat update           # Verified background update with automatic rollback
botseat logs             # Redacted service logs
```

</details>

## Bring Your Own Sandbox

BotSeat decouples the agent brain (`worker`) from execution environments through a unified `SandboxDriver` trait:

| Mode | Containers | Best For |
| --- | --- | --- |
| `none` | `worker` only (1) | Chat, memory, outcomes, MCP/OpenAPI/SaaS tools, voice, and 2C4G VPS hosting |
| `docker` *(default)* | `worker` + `computer` (2) | Full self-hosted Linux virtual desktop with Chromium, PTY shell, and live VNC |
| `os-sandbox` | `worker` only (1) | Lightweight OS-native process/filesystem isolation without Docker |
| `local-vm` | `worker` + Apple `container` | macOS 26+ Apple Silicon native Linux micro-VMs without Docker Desktop |
| `e2b` / `daytona` / `boat` / `wuying` | `worker` only (1) | Pay-as-you-go cloud sandboxes with idle auto-suspend (ideal on Windows without WSL/Hyper-V) |

## Bring Your Own Model

In Personal Space, choose from **7 built-in providers + 43 declarative presets** (API keys, subscription OAuth, and local inference); in Enterprise Space, models are centrally provisioned and governed by BotSeat Hub:

- **Global Frontier & Subscriptions**: OpenAI (API + Codex OAuth), Anthropic (API + Claude Code OAuth), Google Gemini & Google AI Ultra, xAI, Mistral, Groq, OpenRouter, Together AI, Fireworks, OpenCode Zen.
- **China & APAC Native**: DeepSeek, Qwen (Global & China), Kimi / Moonshot, Zhipu GLM / Z.ai, MiniMax, StepFun, Xiaomi MiMo, Volcengine Ark, Baidu Qianfan, Tencent Cloud TokenHub, Huawei Cloud MaaS, SiliconFlow.
- **Local & Self-Hosted**: Ollama, vLLM, LM Studio, or any OpenAI / Anthropic / Google-compatible endpoint.

## Integrations & MCP

BotSeat combines **42+ native connectors** with platform-scale tool ecosystems:

- **Messaging & Notifications**: WhatsApp, Signal, Slack, Discord, Telegram, Email (IMAP/SMTP), Feishu / Lark, DingTalk (Bot & Workspace), WeCom, Bark, Gotify, ntfy, PushPlus, ServerChan.
- **Cloud Drives & NAS**: Google Drive, OneDrive, Dropbox, Box, Aliyun Drive, Baidu Netdisk, AList, S3, Synology NAS, fnOS NAS, Nextcloud, WebDAV, SMB, NFS.
- **Dev, Productivity & Credentials**: GitHub, Google Calendar, Notion, SiYuan, AMap, Home Assistant, **1Password**, **Bitwarden** (zero-leak browser credential autofill), Codex Host, DSH Web, T3 Code.
- **Platform Leverage**:
  - **Standard MCP** (stdio & remote Streamable HTTP / SSE, including intranet enterprise MCP)
  - **Zero-code OpenAPI 3.x** (paste any JSON/YAML spec to generate SSRF-protected tools)
  - **Composio & Pipedream Connect** (unlock thousands of SaaS apps without writing custom OAuth)
  - **Smart `LazyToolCatalog`** — automatically folds large tool catalogs into on-demand search/load/execute meta-tools so adding dozens of integrations never bloats your LLM context window.

## Security by Design

- **Zero Secrets in Sandboxes**: LLM API keys, OAuth refresh tokens, and search keys remain inside `worker` and are never injected into the `computer` sandbox.
- **Read-Allow / Write-Ask Defaults**: Read-only tools run autonomously; mutating actions and external outbound messages default to **Ask** approval cards (configurable per tool, and centrally enforced in Enterprise Space).
- **Verified Supply Chain**: Release binaries and compose manifests ship with unified `SHA256SUMS` and keyless Cosign `.sigstore.json` verification bundles.
- **Private-First Networking**: Binds to `127.0.0.1` by default, with optional Caddy HTTPS (`--profile https`) or private **Tailscale Serve** integration.

## Architecture

BotSeat is organized as a clean, unidirectional **13-crate Rust workspace** plus native Tauri v2 and Flutter clients:

```text
botseat-rs/
├── crates/
│   ├── botseat-core          # Pure domain models, tool contracts, provider presets (zero IO)
│   ├── botseat-db            # PostgreSQL 17 schema & native SQL migrations (embedded or external)
│   ├── botseat-server        # Axum HTTP/WS API, Ed25519 Hub auth, hosted Web static serving
│   ├── botseat-worker        # Agent loop, routines, memory consolidation, outcome verification
│   ├── botseat-daemon        # Unified worker binary (Server + Worker + Migrate + on-demand voice)
│   ├── botseat-computer      # Virtual Linux desktop control plane (PTY, CDP browser, X11/VNC)
│   ├── botseat-os-sandbox    # Cross-platform OS-native lightweight sandbox
│   ├── botseat-host-bridge   # Optional user-confirmed host screen & macOS Messages/Contacts bridge
│   ├── botseat-messaging     # Unified LLM gateway, OAuth pools, voice, web & image tools
│   ├── botseat-plugins       # 42+ native connectors, MCP runtime, OpenAPI 3.x, LazyToolCatalog
│   ├── botseat-cli           # Single static binary deployment & operations CLI
│   ├── botseat-sigstore      # Keyless Cosign bundle & SHA-256 verification
│   └── botseat-mobile-ffi    # Rust FFI bridge (flutter_rust_bridge) for iOS & Android
├── apps/
│   ├── desktop/              # Tauri v2 + React 19 Desktop & Hosted Web frontend
│   └── mobile/               # Flutter + Rust Core cross-platform mobile client
└── deploy/                   # Canonical 1–2 container Docker Compose manifests
```

<details>
<summary>Building from Source &amp; Contributor Docs</summary>

**Prerequisites**: Rust 1.86+ (see `rust-toolchain.toml`), Docker (for containerized computer / PG17 tests), pnpm 10+ (for Desktop/Web), Flutter 3.27+ (for Mobile).

```bash
# Check Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Build Desktop / Hosted Web frontend
pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop build
```

- Contributor rules: [AGENTS.md](AGENTS.md)
- Personal & Enterprise Hub Architecture Boundary (ZH): [docs/development/20261215-BotSeat与Hub双仓协作规范.md](docs/development/20261215-BotSeat与Hub双仓协作规范.md)
- Plugin Developer Handbook (ZH): [docs/插件开发手册/README.md](docs/插件开发手册/README.md)
- Architecture Specs (ZH): [specs/001-BotSeat-Rust轻量化重写总体规划/README.md](specs/001-BotSeat-Rust轻量化重写总体规划/README.md)

</details>

## License

BotSeat is open-source software licensed under the [MIT License](LICENSE).  
Third-party component notices are listed in [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES).
