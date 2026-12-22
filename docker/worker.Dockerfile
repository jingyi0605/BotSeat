# syntax=docker/dockerfile:1.7
# Single-container BotSeat `worker` image (Spec 004 `FP-017`)
# - Combines botseat-worker-init (PID 1) + botseat-daemon (server + worker + 83-table migrations)
# - Includes optional embedded PostgreSQL 17 (postgres, initdb, pg_ctl, pg_isready, pg_dump, psql)
# - Enterprise / external DB mode starts ZERO embedded PostgreSQL processes (0 procs, 0 MB)
# - Target image size: 110-140 MB; `--role=all` idle RSS < 40 MB

FROM rust:1.93-alpine AS builder
WORKDIR /src

RUN apk add --no-cache musl-dev gcc pkgconfig

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p botseat-daemon --bin botseat-daemon --bin botseat-worker-init && \
    strip /src/target/release/botseat-daemon /src/target/release/botseat-worker-init

FROM alpine:3.21 AS runtime

# Install PostgreSQL 17 server + client (keeps postgres, initdb, pg_ctl, pg_isready, pg_dump, psql),
# CA certificates, and trim unnecessary docs/man/contrib/unused PG binaries to hit 110-140 MB target.
RUN apk add --no-cache \
        ca-certificates \
        tzdata \
        postgresql17 \
        postgresql17-client && \
    rm -rf /usr/share/doc /usr/share/man /var/cache/apk/* && \
    mkdir -p /data/postgres /data/assets /run/postgresql && \
    chown -R postgres:postgres /data/postgres /run/postgresql

COPY --from=builder /src/target/release/botseat-worker-init /usr/local/bin/botseat-worker-init
COPY --from=builder /src/target/release/botseat-daemon /usr/local/bin/botseat-daemon

ENV BOTSEAT_SERVER_HOST=0.0.0.0 \
    BOTSEAT_PORT=8787 \
    BOTSEAT_ASSET_DIR=/data/assets \
    BOTSEAT_DAEMON_ROLE=all \
    PGDATA=/data/postgres \
    PATH="/usr/libexec/postgresql17:/usr/local/bin:/usr/bin:/bin"

EXPOSE 8787
STOPSIGNAL SIGTERM

ENTRYPOINT ["/usr/local/bin/botseat-worker-init"]
