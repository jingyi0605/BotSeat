# syntax=docker/dockerfile:1.7
# Single-container BotSeat `worker` image (Spec 004 `FP-017` + 2026-12-22 Plan B1 + Spec 010.5 `FP-101` + Spec 012 `FP-089`)
# - Combines botseat-worker-init (PID 1) + botseat-daemon (server + worker + 83-table migrations + built-in connector subcommand)
# - Bundles static hosted Web UI (`/app/web`, < 25 MB) built cleanly from `apps/desktop` (ZERO desktop Rust binaries)
# - Includes optional embedded PostgreSQL 17 (postgres, initdb, pg_ctl, pg_isready, pg_dump, psql)
# - Includes lightweight Bun runtime + `/app/pi-model-bridge` (lazy on-demand Unix socket in
#   personal space; ZERO processes / ZERO memory in enterprise space)
# - Stays on slim `alpine:3.21` with ZERO pre-installed WhatsApp/`wacli` binaries: WhatsApp's pinned
#   `wacli v0.26.0` + minimal Debian `libc6` loader (~3.5 MB) are downloaded and SHA-256-verified on
#   demand into `/data/plugin-state/_runtime/` ONLY when a user installs the WhatsApp plugin.
# - Enterprise / external DB mode starts ZERO embedded PostgreSQL processes (0 procs, 0 MB)

FROM rust:1.93-alpine AS builder
WORKDIR /src
ARG TARGETARCH

RUN apk add --no-cache musl-dev gcc pkgconfig opus-dev

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=cargo-target-worker-${TARGETARCH},target=/src/target,sharing=locked \
    RUSTFLAGS="-C target-feature=-crt-static" \
        cargo build --release -p botseat-daemon --bin botseat-daemon --bin botseat-worker-init && \
    mkdir -p /out && \
    cp /src/target/release/botseat-daemon /out/botseat-daemon && \
    cp /src/target/release/botseat-worker-init /out/botseat-worker-init && \
    strip /out/botseat-daemon /out/botseat-worker-init

FROM node:22-alpine AS web-build
WORKDIR /src/apps/desktop

RUN corepack enable && corepack prepare pnpm@10.12.1 --activate

COPY apps/desktop/package.json apps/desktop/pnpm-lock.yaml ./
RUN --mount=type=cache,id=pnpm-store,target=/root/.local/share/pnpm/store,sharing=locked \
    pnpm install --frozen-lockfile

COPY apps/desktop/index.html apps/desktop/screenbot.html apps/desktop/botdock.html apps/desktop/screen-control-overlay.html apps/desktop/screen-control-confirm.html ./
COPY apps/desktop/vite.config.ts apps/desktop/tsconfig.json ./
COPY apps/desktop/src ./src

RUN pnpm exec vite build && \
    rm -f dist/screenbot.html dist/botdock.html dist/screen-control-overlay.html dist/screen-control-confirm.html dist/manifest.json && \
    du -sk dist && \
    [ "$(du -sk dist | awk '{print $1}')" -lt 25600 ]

FROM oven/bun:1.5.0-alpine AS bun-runtime
WORKDIR /app/pi-model-bridge
COPY services/pi-model-bridge/package.json services/pi-model-bridge/bun.lock ./
RUN --mount=type=cache,id=bun-cache,target=/root/.bun/install/cache,sharing=locked \
    bun install --frozen-lockfile --production && \
    apk add --no-cache upx && \
    upx --lzma /usr/local/bin/bun && \
    /usr/local/bin/bun --version && \
    [ "$(/usr/local/bin/bun -e 'console.log(1+1)')" = "2" ]

FROM alpine:3.21 AS runtime

# Install PostgreSQL 17 server + client (keeps postgres, initdb, pg_ctl, pg_isready, pg_dump, psql),
# CA certificates, tzdata, libstdc++/libgcc (Bun musl), ffmpeg (safe pipe audio decode),
# and poppler-utils (`pdftotext` for builtin PDF web fetch).
RUN apk add --no-cache \
        ca-certificates \
        curl \
        tzdata \
        libstdc++ \
        libgcc \
        opus \
        ffmpeg \
        poppler-utils \
        postgresql17 \
        postgresql17-client && \
    rm -rf /usr/share/doc /usr/share/man /var/cache/apk/* && \
    mkdir -p /data/postgres /data/assets /data/plugin-state /data/plugin-media \
             /voice-models /run/postgresql /run/botseat /app/pi-model-bridge /app/web \
             /usr/share/botseat/licenses/whatsapp \
             /usr/share/botseat/licenses/signal && \
    chmod 700 /run/botseat /data/plugin-state && \
    chown -R postgres:postgres /data/postgres /run/postgresql

COPY --from=bun-runtime /usr/local/bin/bun /usr/local/bin/bun
COPY --from=bun-runtime /app/pi-model-bridge/node_modules /app/pi-model-bridge/node_modules
COPY --from=builder /out/botseat-worker-init /usr/local/bin/botseat-worker-init
COPY --from=builder /out/botseat-daemon /usr/local/bin/botseat-daemon
COPY --from=web-build /src/apps/desktop/dist /app/web
COPY services/pi-model-bridge/package.json services/pi-model-bridge/index.ts /app/pi-model-bridge/
COPY crates/botseat-plugins/plugins/whatsapp/LICENSE /usr/share/botseat/licenses/whatsapp/LICENSE
COPY crates/botseat-plugins/plugins/whatsapp/NOTICE.md /usr/share/botseat/licenses/whatsapp/NOTICE.md
COPY crates/botseat-plugins/plugins/whatsapp/THIRD-PARTY-NOTICES.txt /usr/share/botseat/licenses/whatsapp/THIRD-PARTY-NOTICES.txt
COPY crates/botseat-plugins/plugins/whatsapp/release.json /usr/share/botseat/licenses/whatsapp/release.json
COPY crates/botseat-plugins/plugins/signal/NOTICE.md /usr/share/botseat/licenses/signal/NOTICE.md
COPY crates/botseat-plugins/plugins/signal/THIRD-PARTY-NOTICES.md /usr/share/botseat/licenses/signal/THIRD-PARTY-NOTICES.md
COPY crates/botseat-plugins/plugins/signal/release.json /usr/share/botseat/licenses/signal/release.json

ENV BOTSEAT_SERVER_HOST=0.0.0.0 \
    BOTSEAT_PORT=8787 \
    BOTSEAT_ASSET_DIR=/data/assets \
    BOTSEAT_PLUGIN_STATE_DIR=/data/plugin-state \
    WHATSAPP_MEDIA_ROOT=/data/plugin-media \
    BOTSEAT_WEB_ROOT=/app/web \
    BOTSEAT_DAEMON_ROLE=all \
    BOTSEAT_SANDBOX_PROVIDER=docker \
    BOTSEAT_PI_BRIDGE_SOCKET=/run/botseat/pi-bridge.sock \
    PGDATA=/data/postgres \
    PATH="/usr/libexec/postgresql17:/usr/local/bin:/usr/bin:/bin"

EXPOSE 8787
STOPSIGNAL SIGTERM

ENTRYPOINT ["/usr/local/bin/botseat-worker-init"]
