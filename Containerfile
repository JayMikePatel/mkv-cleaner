# Multi-stage --release Rust build on Alpine to avoid host NVMe target/ bloat
FROM docker.io/library/rust:1.99.1-alpine AS builder

RUN apk add --no-cache musl-dev pkgconfig perl make

WORKDIR /build

# Cache dependency compilation
COPY Cargo.toml ./
RUN mkdir -p src && echo 'fn main() {}' > src/main.rs && \
    cargo build --release && \
    rm -rf src

ARG GIT_SHA=unknown
ENV GIT_SHA=${GIT_SHA}

# Build the actual binary
COPY build.rs ./
COPY src ./src
RUN touch src/main.rs && cargo build --release

# Minimal runtime image with mkvmerge (MKVToolNix) and ffmpeg (audio-only compat fallback)
FROM docker.io/library/alpine:3.21

RUN apk add --no-cache \
    mkvtoolnix \
    ffmpeg \
    ca-certificates \
    tzdata

COPY --from=builder /build/target/release/mkv-cleaner /usr/local/bin/mkv-cleaner

ARG APP_VERSION=0.2.0
ARG GIT_SHA=unknown

LABEL org.opencontainers.image.title="mkv-cleaner" \
      org.opencontainers.image.version="${APP_VERSION}" \
      org.opencontainers.image.revision="${GIT_SHA}"

RUN mkdir -p /data /tank/media

ENV RUST_LOG=mkv_cleaner=info \
    LISTEN_ADDR=0.0.0.0:8787 \
    MEDIA_ROOT=/tank/media \
    DB_PATH=/data/mkv-cleaner.db \
    DRY_RUN=true \
    MAX_STREAMS=32 \
    CLEAN_SCOPE=needed \
    ADD_COMPAT_AUDIO=true \
    PREFER_ORIGINAL_AUDIO=false \
    WEBHOOK_DELAY_SECS=15 \
    CATCHUP_INTERVAL_HOURS=24 \
    SONARR_URL=http://host.containers.internal:8989 \
    RADARR_URL=http://host.containers.internal:7878 \
    JELLYFIN_URL=http://host.containers.internal:8096

EXPOSE 8787

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/mkv-cleaner", "--healthcheck"]

ENTRYPOINT ["/usr/local/bin/mkv-cleaner"]
CMD ["--serve"]
