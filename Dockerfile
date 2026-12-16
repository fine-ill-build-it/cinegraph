# syntax=docker/dockerfile:1

# Stage 0: Grab the Bun binary for fast lockfile installs & Vite builds
FROM oven/bun:1-slim AS bun-bin

# Stage 1: Typecheck (vue-tsc via Node) and build Vue 3 + Tailwind CSS v4 static SPA
FROM node:26-slim AS frontend-builder
COPY --from=bun-bin /usr/local/bin/bun /usr/local/bin/bun
WORKDIR /app/frontend
COPY frontend/package.json frontend/bun.lock ./
RUN bun install --frozen-lockfile
COPY frontend/ ./
RUN bun run build

# Stage 2: Build native Rust release binary with embedded SPA & bundled SQLite
# Pin Debian 13 (Trixie) to match the distroless cc-debian13 runtime glibc cleanly.
FROM rust:1.100-slim-trixie AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY migrations/ ./migrations/
COPY canons/ ./canons/
COPY data/critics_registry.json ./data/critics_registry.json
COPY data/transfers.json ./data/transfers.json
COPY src/ ./src/
COPY --from=frontend-builder /app/frontend/dist ./frontend/dist
RUN cargo build --release --locked \
    && chmod 0555 /app/target/release/cinegraph \
    && mkdir -p /stage/app/data /stage/app/config /stage/app/canons \
    && chmod 0750 /stage/app/data /stage/app/config /stage/app/canons \
    && chown -R 10001:10001 /stage/app

# Stage 3: Minimal hardened Distroless runtime (zero shell, zero apt/pam/util-linux)
FROM gcr.io/distroless/cc-debian13:nonroot AS runtime

LABEL org.opencontainers.image.title="CineGraph" \
      org.opencontainers.image.description="Self-hosted movie discovery, multi-source ratings, critic calibration & library intelligence for Radarr, Scryer, Jellyfin, Plex, and Emby." \
      org.opencontainers.image.source="https://github.com/fine-ill-build-it/cinegraph" \
      org.opencontainers.image.licenses="MIT"

WORKDIR /app
COPY --from=rust-builder --chown=10001:10001 /stage/app /app
COPY --from=rust-builder --chown=0:0 /app/target/release/cinegraph /usr/local/bin/cinegraph

USER 10001:10001

ENV CINEGRAPH_HOST=0.0.0.0 \
    CINEGRAPH_PORT=7878 \
    CINEGRAPH_DB_PATH=/app/data/cinegraph.db \
    CINEGRAPH_CONFIG=/app/config/config.toml \
    CINEGRAPH_CANONS_DIR=/app/canons

EXPOSE 7878

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/cinegraph", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/cinegraph"]
CMD ["serve"]
