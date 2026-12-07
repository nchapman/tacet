# syntax=docker/dockerfile:1

# Stage 1: Build the embedded React/Vite web client natively on the host platform.
FROM --platform=$BUILDPLATFORM node:24-slim AS web-builder

WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci

COPY web/ ./
RUN npm run build

# Stage 2: Base Rust + cargo-chef toolchain for the target architecture (Debian 13 Trixie).
FROM lukemathwalker/cargo-chef:latest-rust-slim-trixie AS chef

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential ca-certificates pkg-config cmake \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src

# Stage 3: Compute the dependency recipe (stable across src/ and web/ edits).
FROM chef AS planner

COPY Cargo.toml Cargo.lock ./
COPY src/ ./src/
RUN cargo chef prepare --recipe-path recipe.json

# Stage 4: Cook external dependencies in a cacheable layer, then build tacet.
FROM chef AS rust-builder

COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY src/ ./src/
COPY --from=web-builder /src/web/dist ./web/dist

RUN cargo build --release --locked \
    && strip target/release/tacet \
    && cp target/release/tacet /out-tacet

# Stage 4b: Bake the default recommendation model into a cacheable image layer.
# Depends only on docker/model-manifest.json + model-bake.py (not the Rust build), so this
# ~552 MB download stays cached across application code changes. The app loads it read-only
# via TACET_REC_BAKED_DIR; debug-selected larger variants download into the data volume.
FROM --platform=$BUILDPLATFORM python:3.13-slim-trixie AS model-baker
COPY docker/model-manifest.json docker/model-bake.py /tmp/
RUN python3 /tmp/model-bake.py /tmp/model-manifest.json /baked

# Stage 4c: Build FFmpeg 9.1 statically from source. Debian Trixie's apt ffmpeg is
# frozen at 7.1.x for the release's lifetime, but FFmpeg 9.1 rewrote the native AAC
# encoder around Apple's NMR coder — now the highest-quality AAC-LC option, ahead of
# libfdk_aac (which is non-free and can't ship in a redistributable image anyway).
# FFmpeg's own libraries are linked statically; the codec libraries (opus, soxr, lame)
# resolve against Trixie's runtime packages installed in the final stage below.
FROM debian:trixie-slim AS ffmpeg-builder
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl nasm pkg-config xz-utils \
        libopus-dev libsoxr-dev libmp3lame-dev \
    && rm -rf /var/lib/apt/lists/*
ARG FFMPEG_VERSION=9.1
ARG FFMPEG_SHA256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
RUN curl -fsSL "https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz" -o /tmp/ff.tar.xz \
    && echo "${FFMPEG_SHA256}  /tmp/ff.tar.xz" | sha256sum -c - \
    && tar xJf /tmp/ff.tar.xz -C /usr/src \
    && cd "/usr/src/ffmpeg-${FFMPEG_VERSION}" \
    && ./configure \
        --disable-shared --enable-static \
        --disable-doc --disable-debug \
        --enable-libopus --enable-libsoxr --enable-libmp3lame \
    && make -j"$(nproc)" \
    && cp ./ffmpeg /usr/local/bin/ffmpeg

# Stage 5: Minimal Debian Trixie runtime image with CA certs, timezone data, FFmpeg, and non-root user.
FROM debian:trixie-slim

ARG OCI_SOURCE="https://github.com/nchapman/tacet"
LABEL org.opencontainers.image.title="tacet" \
      org.opencontainers.image.description="Headless UPnP/DLNA control point and multi-zone bit-perfect hi-res audio server" \
      org.opencontainers.image.source="${OCI_SOURCE}"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl gosu tzdata \
        libopus0 libsoxr0 libmp3lame0 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1000 tacet \
    && useradd -u 1000 -g tacet -d /data -s /usr/sbin/nologin tacet \
    && mkdir -p /data /music \
    && chown -R tacet:tacet /data /music

COPY --from=rust-builder /out-tacet /usr/local/bin/tacet
COPY --from=model-baker /baked /opt/tacet/bundles
COPY --from=ffmpeg-builder /usr/local/bin/ffmpeg /usr/local/bin/ffmpeg
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod +x /usr/local/bin/docker-entrypoint.sh

ENV TACET_PORT=4320 \
    TACET_DATA_DIR=/data \
    TACET_MUSIC_DIR=/music \
    TACET_REC_BAKED_DIR=/opt/tacet/bundles

VOLUME ["/data", "/music"]
EXPOSE 4320

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${TACET_PORT:-4320}/api/health" >/dev/null || exit 1

ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
