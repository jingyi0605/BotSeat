# syntax=docker/dockerfile:1.7
# Single-container BotSeat `computer` sandbox execution plane (Spec 007 `FP-046`, 2026-12-22 revision)
# - Pure Rust PID 1 `botseat-box-init` + `botseat-computer` (:8790) + `botseat-installs`
# - ZERO sidecar helper containers (no `computer-memory-init`, no `*-init`)
# - ZERO Node/Bun/Python runtime scripts required for BotSeat bootstrap or browser CDP control
# - All LLM API keys and OAuth tokens stay strictly in `worker`; never enter this container

ARG COMPUTER_BASE=computer-base

FROM rust:1.93-bookworm AS deps-manifests
WORKDIR /manifests

COPY Cargo.toml Cargo.lock ./
COPY crates/botseat-hub-protocol/Cargo.toml crates/botseat-hub-protocol/Cargo.toml
COPY crates/botseat-core/Cargo.toml crates/botseat-core/Cargo.toml
COPY crates/botseat-sigstore/Cargo.toml crates/botseat-sigstore/Cargo.toml
COPY crates/botseat-os-sandbox/Cargo.toml crates/botseat-os-sandbox/Cargo.toml
COPY crates/botseat-db/Cargo.toml crates/botseat-db/Cargo.toml
COPY crates/botseat-cli/Cargo.toml crates/botseat-cli/Cargo.toml
COPY crates/botseat-server/Cargo.toml crates/botseat-server/Cargo.toml
COPY crates/botseat-worker/Cargo.toml crates/botseat-worker/Cargo.toml
COPY crates/botseat-daemon/Cargo.toml crates/botseat-daemon/Cargo.toml
COPY crates/botseat-computer/Cargo.toml crates/botseat-computer/Cargo.toml
COPY crates/botseat-messaging/Cargo.toml crates/botseat-messaging/Cargo.toml
COPY crates/botseat-plugins/Cargo.toml crates/botseat-plugins/Cargo.toml
COPY crates/botseat-host-bridge/Cargo.toml crates/botseat-host-bridge/Cargo.toml
COPY crates/botseat-mobile-ffi/Cargo.toml crates/botseat-mobile-ffi/Cargo.toml

# Normalize internal workspace crate versions so release version bumps (`0.1.0-beta.X`)
# produce byte-identical manifests and never invalidate the `deps` compilation layer.
RUN set -eu; \
    awk ' \
      /^\[workspace\.package\]/ { sec="pkg"; print; next } \
      /^\[workspace\.dependencies\]/ { sec="deps"; print; next } \
      /^\[/ { sec=""; print; next } \
      sec=="pkg" && /^version[[:space:]]*=/ { sub(/"[^"]*"/, "\"0.0.0-deps\""); print; next } \
      sec=="deps" && /^botseat-[a-z0-9_-]+[[:space:]]*=[[:space:]]*\{/ { sub(/version[[:space:]]*=[[:space:]]*"[^"]*"/, "version = \"0.0.0-deps\""); print; next } \
      { print } \
    ' Cargo.toml > Cargo.toml.norm && mv Cargo.toml.norm Cargo.toml; \
    awk ' \
      /^name = "botseat-[a-z0-9_-]+"$/ { pending=1; print; next } \
      pending && /^version = "/ { sub(/"[^"]*"/, "\"0.0.0-deps\""); pending=0; print; next } \
      { pending=0; print } \
    ' Cargo.lock > Cargo.lock.norm && mv Cargo.lock.norm Cargo.lock

FROM rust:1.93-bookworm AS deps
WORKDIR /src

COPY --from=deps-manifests /manifests/ ./

# Precompile all third-party crates for `botseat-computer` into a persistent image layer.
RUN set -eu; \
    for dir in crates/*; do \
        mkdir -p "$dir/src"; \
        case "$dir" in \
            crates/botseat-daemon) \
                mkdir -p "$dir/src/bin"; \
                printf 'fn main() {}\n' > "$dir/src/main.rs"; \
                printf 'fn main() {}\n' > "$dir/src/bin/worker_init.rs"; \
                ;; \
            crates/botseat-cli) \
                printf '\n' > "$dir/src/lib.rs"; \
                printf 'fn main() {}\n' > "$dir/src/main.rs"; \
                ;; \
            crates/botseat-computer) \
                mkdir -p "$dir/src/bin"; \
                printf '\n' > "$dir/src/lib.rs"; \
                printf 'fn main() {}\n' > "$dir/src/main.rs"; \
                printf 'fn main() {}\n' > "$dir/src/bin/botseat-box-init.rs"; \
                printf 'fn main() {}\n' > "$dir/src/bin/botseat-installs.rs"; \
                printf 'fn main() {}\n' > "$dir/src/bin/control-chaos-worker.rs"; \
                ;; \
            crates/botseat-plugins) \
                mkdir -p "$dir/src/bin"; \
                printf '\n' > "$dir/src/lib.rs"; \
                printf 'fn main() {}\n' > "$dir/src/bin/botseat-connector.rs"; \
                ;; \
            *) \
                printf '\n' > "$dir/src/lib.rs"; \
                ;; \
        esac; \
    done; \
    cargo build --release --locked -p botseat-computer \
        --bin botseat-box-init \
        --bin botseat-computer \
        --bin botseat-installs; \
    rm -rf target/release/.fingerprint/botseat-* \
           target/release/deps/libbotseat_* \
           target/release/deps/botseat_* \
           target/release/build/botseat-* \
           target/release/botseat-box-init \
           target/release/botseat-computer \
           target/release/botseat-installs \
           crates/botseat-hub-protocol/src \
           crates/botseat-core/src \
           crates/botseat-computer/src

FROM deps AS builder

# Restore real release Cargo.toml / Cargo.lock and copy only the protocol, core, and
# `botseat-computer` so edits to server/worker/db/plugins/cli/mobile never invalidate
# the computer image or its `image-inputs.mjs` content hash.
COPY Cargo.toml Cargo.lock ./
COPY crates/botseat-hub-protocol ./crates/botseat-hub-protocol
COPY crates/botseat-core ./crates/botseat-core
COPY crates/botseat-computer ./crates/botseat-computer

RUN cargo build --release --offline --locked -p botseat-computer \
        --bin botseat-box-init \
        --bin botseat-computer \
        --bin botseat-installs && \
    mkdir -p /out && \
    cp /src/target/release/botseat-box-init /out/botseat-box-init && \
    cp /src/target/release/botseat-computer /out/botseat-computer && \
    cp /src/target/release/botseat-installs /out/botseat-installs && \
    strip /out/botseat-box-init \
          /out/botseat-computer \
          /out/botseat-installs

FROM debian:bookworm-slim AS computer-base

# Bump this revision to refresh mutable Debian/Python transitive packages.
ARG COMPUTER_BASE_REVISION=2026-12
ARG TARGETARCH
ENV DEBIAN_FRONTEND=noninteractive

RUN --mount=type=cache,id=apt-${TARGETARCH},target=/var/cache/apt,sharing=locked \
    --mount=type=cache,id=apt-lists-${TARGETARCH},target=/var/lib/apt/lists,sharing=locked \
    rm -f /etc/apt/apt.conf.d/docker-clean && \
    apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        wget \
        tzdata \
        sudo \
        git \
        jq \
        ripgrep \
        file \
        unzip \
        zip \
        dbus-x11 \
        adwaita-icon-theme \
        fonts-dejavu-core \
        fonts-liberation \
        fonts-noto-core \
        fonts-noto-cjk \
        fonts-noto-color-emoji \
        fonts-wqy-zenhei \
        fonts-wqy-microhei \
        xvfb \
        x11-xserver-utils \
        xfwm4 \
        xfdesktop4 \
        xfce4-panel \
        xfce4-settings \
        xfce4-terminal \
        xfconf \
        thunar \
        mousepad \
        openbox \
        x11vnc \
        xdotool \
        xclip \
        xdg-utils \
        scrot \
        ffmpeg \
        imagemagick \
        chromium \
        libreoffice-writer \
        libreoffice-calc \
        libreoffice-impress \
        libreoffice-draw \
        poppler-utils \
        tesseract-ocr \
        tesseract-ocr-eng \
        python3 \
        python3-pip \
        python3-venv \
        python3-openpyxl \
        python3-reportlab \
        python-is-python3 \
        nodejs \
        npm \
        nftables \
        iproute2 \
        iptables \
        procps && \
    pip install --no-cache-dir --break-system-packages --target /usr/lib/botseat/python \
        python-pptx python-docx xlsxwriter pillow pandas && \
    printf '%s\n' 'import sys; sys.path.insert(min([i for i, d in enumerate(sys.path) if d.startswith("/usr/local/lib/python") or d == sys.modules["site"].USER_SITE] + [len(sys.path)]), "/usr/lib/botseat/python")' \
        > /usr/lib/python3/dist-packages/botseat.pth && \
    groupadd -g 1000 box && \
    useradd -m -u 1000 -g 1000 -s /bin/bash box && \
    mkdir -p /usr/lib/botseat /usr/share/botseat /usr/share/botseat-desktop \
             /workspace /workspace/slides \
             /home/box/.botseat /home/box/sand-data /home/box/box-store && \
    convert -size 1280x800 'gradient:#35383c-#151719' /tmp/botseat-wallpaper-base.png && \
    convert -size 1280x800 xc:none \
        -fill none \
        -stroke 'rgba(220,222,224,0.20)' \
        -strokewidth 150 \
        -draw "path 'M -180,930 C 260,610 600,770 760,470 C 900,205 1040,130 1430,-80'" \
        -blur 0x22 \
        /tmp/botseat-wallpaper-ribbon.png && \
    composite /tmp/botseat-wallpaper-ribbon.png /tmp/botseat-wallpaper-base.png \
        /usr/share/botseat-desktop/wallpaper.png && \
    rm -f /tmp/botseat-wallpaper-base.png /tmp/botseat-wallpaper-ribbon.png

FROM ${COMPUTER_BASE} AS runtime

ARG BOTSEAT_BUILD_ID=

COPY --from=builder /out/botseat-box-init /usr/lib/botseat/botseat-box-init
COPY --from=builder /out/botseat-computer /usr/lib/botseat/botseat-computer
COPY --from=builder /out/botseat-installs /usr/lib/botseat/botseat-installs
COPY docker/desktop /usr/share/botseat-desktop
COPY docker/fonts/64-botseat-cjk-aliases.conf /etc/fonts/conf.d/64-botseat-cjk-aliases.conf
COPY docker/botseat-screen-launch /usr/lib/botseat/botseat-screen-launch
COPY docker/apt-keep-installs.conf /etc/apt/apt.conf.d/90botseat-keep-installs
COPY docker/dpkg-keep-installs.cfg /etc/dpkg/dpkg.cfg.d/botseat-keep-installs

# Keep image tools ahead of `/usr/local` in PATH across sudo and login shells so bots'
# installs in `/usr/local` never shadow core system binaries, and preserve corporate
# proxy / custom CA / package mirror env vars across `sudo`.
RUN printf '%s\n' \
        'Defaults secure_path="/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/sbin:/usr/local/bin"' \
        'Defaults env_keep += "HTTP_PROXY HTTPS_PROXY NO_PROXY ALL_PROXY http_proxy https_proxy no_proxy all_proxy SSL_CERT_FILE SSL_CERT_DIR REQUESTS_CA_BUNDLE PIP_CERT NODE_EXTRA_CA_CERTS PIP_INDEX_URL PIP_EXTRA_INDEX_URL PIP_TRUSTED_HOST UV_DEFAULT_INDEX UV_INDEX_URL NPM_CONFIG_REGISTRY"' \
        > /etc/sudoers.d/botseat-paths && \
    chmod 0440 /etc/sudoers.d/botseat-paths && \
    sed -i \
        -e 's#PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"#PATH="/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/sbin:/usr/local/bin"#' \
        -e 's#PATH="/usr/local/bin:/usr/bin:/bin:/usr/local/games:/usr/games"#PATH="/usr/bin:/bin:/usr/local/bin:/usr/local/games:/usr/games"#' \
        /etc/profile && \
    sed -i -E \
        -e 's#^(ENV_SUPATH[[:space:]]+PATH=).*#\1/usr/sbin:/usr/bin:/sbin:/bin:/usr/local/sbin:/usr/local/bin#' \
        -e 's#^(ENV_PATH[[:space:]]+PATH=).*#\1/usr/bin:/bin:/usr/local/bin:/usr/local/games:/usr/games#' \
        /etc/login.defs && \
    ln -sf /usr/lib/botseat/botseat-installs /usr/bin/botseat-installs && \
    ln -sf /usr/lib/botseat/botseat-screen-launch /usr/bin/botseat-screen-launch && \
    chown -R box:box /usr/share/botseat-desktop && \
    chmod 0755 /usr/lib/botseat/botseat-box-init \
               /usr/lib/botseat/botseat-computer \
               /usr/lib/botseat/botseat-installs \
               /usr/lib/botseat/botseat-screen-launch && \
    dpkg-query -W -f='${Package}\n' | sort -u > /usr/share/botseat/apt-baseline && \
    find /etc/apt/sources.list /etc/apt/sources.list.d /etc/apt/keyrings /etc/apt/trusted.gpg \
         /etc/apt/trusted.gpg.d /etc/apt/preferences.d /usr/share/keyrings \
         -type f 2>/dev/null | sort > /usr/share/botseat/apt-sources-baseline && \
    if find /usr/local -mindepth 1 ! -type d ! -path /usr/local/man | grep .; then \
        echo "ERROR: image must ship no files in /usr/local (mounted as persistent volume at runtime)" >&2; \
        exit 1; \
    fi && \
    if [ -n "${BOTSEAT_BUILD_ID}" ]; then \
        printf '%s\n' "${BOTSEAT_BUILD_ID}" > /usr/lib/botseat/build-id; \
    else \
        cat /proc/sys/kernel/random/uuid > /usr/lib/botseat/build-id; \
    fi

ENV BOTSEAT_COMPUTER_PORT=8790 \
    BOTSEAT_AGENT_UID=1000 \
    BOTSEAT_AGENT_GID=1000 \
    BOTSEAT_WORKSPACE_ROOT=/workspace \
    BOTSEAT_COMPUTER_STATE_DIR=/home/box/.botseat \
    BOTSEAT_BOX_STORE_ROOT=/home/box/box-store

EXPOSE 8790
STOPSIGNAL SIGTERM

ENTRYPOINT ["/usr/lib/botseat/botseat-box-init"]
