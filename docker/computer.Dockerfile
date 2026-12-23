# syntax=docker/dockerfile:1.7
# Single-container BotSeat `computer` sandbox execution plane (Spec 007 `FP-046`, 2026-12-22 revision)
# - Pure Rust PID 1 `botseat-box-init` + `botseat-computer` (:8790) + `botseat-installs`
# - ZERO sidecar helper containers (no `computer-memory-init`, no `*-init`)
# - ZERO Node/Bun/Python runtime scripts required for BotSeat bootstrap or browser CDP control
# - All LLM API keys and OAuth tokens stay strictly in `worker`; never enter this container

FROM rust:1.93-bookworm AS builder
WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release -p botseat-computer \
        --bin botseat-box-init \
        --bin botseat-computer \
        --bin botseat-installs && \
    strip /src/target/release/botseat-box-init \
          /src/target/release/botseat-computer \
          /src/target/release/botseat-installs

FROM debian:bookworm-slim AS runtime

ARG BOTSEAT_BUILD_ID=botseat-computer-0.1.0
ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        tzdata \
        sudo \
        xvfb \
        openbox \
        x11vnc \
        xdotool \
        xclip \
        scrot \
        ffmpeg \
        imagemagick \
        chromium \
        nftables \
        iproute2 \
        iptables \
        procps && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd -g 1000 box && \
    useradd -m -u 1000 -g 1000 -s /bin/bash box && \
    mkdir -p /usr/lib/botseat /usr/share/botseat /workspace /workspace/slides \
             /home/box/.botseat /home/box/sand-data /home/box/box-store \
             /usr/local/var/lib/botseat/apt/archives/partial \
             /usr/local/var/lib/botseat/apt/lists/partial && \
    dpkg-query -W -f='${Package}\n' | sort -u > /usr/share/botseat/apt-baseline && \
    find /etc/apt/sources.list /etc/apt/sources.list.d -type f 2>/dev/null | sort > /usr/share/botseat/apt-sources-baseline && \
    printf '%s\n' "${BOTSEAT_BUILD_ID}" > /usr/lib/botseat/build-id

COPY --from=builder /src/target/release/botseat-box-init /usr/lib/botseat/botseat-box-init
COPY --from=builder /src/target/release/botseat-computer /usr/lib/botseat/botseat-computer
COPY --from=builder /src/target/release/botseat-installs /usr/lib/botseat/botseat-installs
COPY docker/apt-keep-installs.conf /etc/apt/apt.conf.d/99-botseat-keep-installs
COPY docker/dpkg-keep-installs.cfg /etc/dpkg/dpkg.cfg.d/99-botseat-keep-installs

RUN ln -sf /usr/lib/botseat/botseat-installs /usr/bin/botseat-installs && \
    chmod 0755 /usr/lib/botseat/botseat-box-init \
               /usr/lib/botseat/botseat-computer \
               /usr/lib/botseat/botseat-installs

ENV BOTSEAT_COMPUTER_PORT=8790 \
    BOTSEAT_AGENT_UID=1000 \
    BOTSEAT_AGENT_GID=1000 \
    BOTSEAT_WORKSPACE_ROOT=/workspace \
    BOTSEAT_COMPUTER_STATE_DIR=/home/box/.botseat \
    BOTSEAT_BOX_STORE_ROOT=/home/box/box-store

EXPOSE 8790
STOPSIGNAL SIGTERM

ENTRYPOINT ["/usr/lib/botseat/botseat-box-init"]
