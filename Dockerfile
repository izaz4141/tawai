# Stage 1: Build Flutter web
FROM dart:stable AS flutter-build

WORKDIR /app

COPY .fvmrc ./

RUN apt-get update && \
    apt-get install -y --no-install-recommends build-essential && \
    rm -rf /var/lib/apt/lists/*

# Install FVM and allow it to run as root
ENV FVM_ALLOW_ROOT=true
RUN dart pub global activate fvm

# Configure PATH to access FVM and the Flutter SDK it manages
ENV PATH="/root/.pub-cache/bin:/root/fvm/default/bin:${PATH}"
RUN fvm install

# Install Rust for rinf gen
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
ENV PATH="/root/.cargo/bin:${PATH}"

COPY pubspec*.yaml ./
RUN fvm flutter pub get

COPY Cargo.toml Cargo.lock ./
COPY native ./native
RUN cargo install rinf_cli --version 8.7.2 && rinf gen

COPY lib ./lib
COPY web ./web
COPY assets ./assets
COPY analysis_options.yaml ./
RUN fvm flutter build web --wasm
COPY pubspec.yaml ./assets/docs/pubspec.yaml

# Stage 2: Build Rust server
FROM rust:alpine AS rust-build

WORKDIR /app

RUN apk add --no-cache \
    build-base \
    pkgconf \
    openssl-dev \
    perl \
    make \
    curl \
    clang-dev \
    clang-libclang

RUN apk add --no-cache \
    --repository=http://dl-cdn.alpinelinux.org/alpine/edge/community \
    ffmpeg8-dev

COPY Cargo.toml Cargo.lock ./
COPY native ./native
COPY assets ./assets

# Disable static linking for both the host build scripts and all targets
ENV RUSTFLAGS="-C target-feature=-crt-static"
ENV CARGO_HOST_RUSTFLAGS="-C target-feature=-crt-static"

RUN cargo build --release -p tawai-server && \
    strip /app/target/release/tawai-server

# Stage 3: Final image
FROM alpine:latest

WORKDIR /app

RUN apk add --no-cache \
    bash \
    nginx \
    ca-certificates \
    gettext \
    su-exec \
    curl \
    gcompat \
    tzdata

RUN apk add --no-cache \
    --repository=http://dl-cdn.alpinelinux.org/alpine/edge/community \
    ffmpeg8

RUN addgroup -g 1000 tawai && \
    adduser -u 1000 -G tawai -D -s /bin/bash tawai && \
    mkdir -p /home/tawai/config /home/tawai/downloads /home/tawai/logs /home/tawai/data && \
    mkdir -p /var/lib/nginx /var/log/nginx /var/cache/nginx /etc/nginx && \
    chown -R tawai:tawai /home/tawai /var/lib/nginx /var/log/nginx /var/cache/nginx /etc/nginx

COPY --from=flutter-build --chown=tawai:tawai /app/build/web ./web
COPY --from=flutter-build --chown=tawai:tawai /app/assets ./assets
COPY --from=rust-build --chown=tawai:tawai /app/target/release/tawai-server /usr/local/bin/tawai-server

COPY --chown=tawai:tawai nginx.conf /etc/nginx/nginx.conf.template

COPY --chown=tawai:tawai entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh

HEALTHCHECK --interval=60s --timeout=10s --start-period=10s --retries=3 \
    CMD curl -f -s http://localhost:8181/api/tawai/system/status || exit 1

    EXPOSE 3000 8181

USER tawai
ENTRYPOINT ["/entrypoint.sh"]
