# syntax=docker/dockerfile:1.7
# Single-container BotSeat `worker` image (Spec 004 `FP-017` + 2026-12-22 Plan B1)
# - Combines botseat-worker-init (PID 1) + botseat-daemon (server + worker + 83-table migrations)
# - Includes optional embedded PostgreSQL 17 (postgres, initdb, pg_ctl, pg_isready, pg_dump, psql)
# - Includes lightweight Bun runtime + `/app/pi-model-bridge` (lazy on-demand Unix socket in
#   personal space; ZERO processes / ZERO memory in enterprise space)
# - Enterprise / external DB mode starts ZERO embedded PostgreSQL processes (0 procs, 0 MB)
# - Measured full image size: ~480-520 MB uncompressed (509 MB measured on Alpine 3.21:
#   botseat-daemon 9.8 MB + botseat-worker-init 0.5 MB + UPX Bun 47.6 MB +
#   `@mariozechner/pi-ai@0.73.1` node_modules 138.1 MB + embedded PG17 + ffmpeg + poppler-utils
#   ~313 MB; expanded from the base Spec 004 160-200 MB footprint to bundle Plan B1 `pi-ai`,
#   whitelisted `ffmpeg` audio decode, and `pdftotext` PDF extraction); `--role=all` idle RSS < 40 MB

FROM rust:1.93-alpine AS builder
WORKDIR /src

RUN apk add --no-cache musl-dev gcc pkgconfig opus-dev

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p botseat-daemon --bin botseat-daemon --bin botseat-worker-init && \
    strip /src/target/release/botseat-daemon /src/target/release/botseat-worker-init

FROM oven/bun:1.5.0-alpine AS bun-runtime
WORKDIR /app/pi-model-bridge
COPY services/pi-model-bridge/package.json services/pi-model-bridge/bun.lock ./
RUN bun install --frozen-lockfile --production && \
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
        tzdata \
        libstdc++ \
        libgcc \
        opus \
        ffmpeg \
        poppler-utils \
        postgresql17 \
        postgresql17-client && \
    rm -rf /usr/share/doc /usr/share/man /var/cache/apk/* && \
    mkdir -p /data/postgres /data/assets /run/postgresql /run/botseat /app/pi-model-bridge && \
    chmod 700 /run/botseat && \
    chown -R postgres:postgres /data/postgres /run/postgresql

COPY --from=bun-runtime /usr/local/bin/bun /usr/local/bin/bun
COPY --from=bun-runtime /app/pi-model-bridge/node_modules /app/pi-model-bridge/node_modules
COPY --from=builder /src/target/release/botseat-worker-init /usr/local/bin/botseat-worker-init
COPY --from=builder /src/target/release/botseat-daemon /usr/local/bin/botseat-daemon
COPY services/pi-model-bridge/package.json services/pi-model-bridge/index.ts /app/pi-model-bridge/

ENV BOTSEAT_SERVER_HOST=0.0.0.0 \
    BOTSEAT_PORT=8787 \
    BOTSEAT_ASSET_DIR=/data/assets \
    BOTSEAT_DAEMON_ROLE=all \
    BOTSEAT_SANDBOX_PROVIDER=docker \
    BOTSEAT_PI_BRIDGE_SOCKET=/run/botseat/pi-bridge.sock \
    PGDATA=/data/postgres \
    PATH="/usr/libexec/postgresql17:/usr/local/bin:/usr/bin:/bin"

EXPOSE 8787
STOPSIGNAL SIGTERM

ENTRYPOINT ["/usr/local/bin/botseat-worker-init"]
