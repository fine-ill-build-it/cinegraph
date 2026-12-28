# syntax=docker/dockerfile:1

# Stage 0: Grab the Bun binary for fast lockfile installs & Vite builds
FROM oven/bun:1-slim@sha256:87bb0c95059d336a4f0eeb75385e4035a6027e7323ac0d91587c2fa83e44123d AS bun-bin

# Stage 1: Typecheck (vue-tsc via Node) and build Vue 3 + Tailwind CSS v4 static SPA
FROM node:26-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS frontend-builder
COPY --from=bun-bin /usr/local/bin/bun /usr/local/bin/bun
WORKDIR /app/frontend
COPY frontend/package.json frontend/bun.lock ./
RUN bun install --frozen-lockfile
COPY frontend/ ./
RUN bun run build

# Stage 2: Build native Rust release binary with embedded SPA & bundled SQLite
# Pin Debian 13 (Trixie) to match the distroless cc-debian13 runtime glibc cleanly.
FROM rust:1.100-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY migrations/ ./migrations/
COPY canons/ ./canons/
COPY data/critics_registry.json ./data/critics_registry.json
COPY data/transfers.json ./data/transfers.json
COPY src/ ./src/
COPY --from=frontend-builder /app/frontend/dist ./frontend/dist
RUN RUSTFLAGS="-C relocation-model=pic -C link-arg=-Wl,-z,relro,-z,now" \
    cargo build --release --locked \
    && chmod 0555 /app/target/release/cinegraph \
    && mkdir -p /stage/app/data /stage/app/config /stage/app/canons \
    && chmod 0750 /stage/app/data /stage/app/config /stage/app/canons \
    && chown -R 10001:10001 /stage/app

# Stage 3: Minimal hardened Distroless runtime (zero shell, zero apt/pam/util-linux)
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd AS runtime

LABEL org.opencontainers.image.title="CineGraph" \
      org.opencontainers.image.description="Self-hosted movie discovery, multi-source ratings, critic calibration & library intelligence for Radarr, Scryer, Jellyfin, Plex, and Emby." \
      org.opencontainers.image.source="https://github.com/fine-ill-build-it/cinegraph" \
      org.opencontainers.image.licenses="MIT"

WORKDIR /app
COPY --from=rust-builder --chown=10001:10001 /stage/app /app
COPY --from=rust-builder --chown=0:0 /app/target/release/cinegraph /usr/local/bin/cinegraph

USER 10001:10001

ENV CINEGRAPH_HOST=0.0.0.0 \
    CINEGRAPH_PORT=7424 \
    CINEGRAPH_DB_PATH=/app/data/cinegraph.db \
    CINEGRAPH_CONFIG=/app/config/config.toml \
    CINEGRAPH_CANONS_DIR=/app/canons

EXPOSE 7424

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/cinegraph", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/cinegraph"]
CMD ["serve"]
