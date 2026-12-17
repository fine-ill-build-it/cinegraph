#!/bin/sh
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 CineGraph contributors
set -eu

ROOT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT_DIR"

echo "==> Building Vue 3 frontend (Bun + Vite)..."
(
    cd "$ROOT_DIR/frontend"
    if [ ! -d node_modules ]; then
        bun install
    fi
    bun run build
)
touch "$ROOT_DIR/frontend/dist/.gitkeep"

echo "==> Building release Rust binary with embedded UI..."
cargo build --release

BIN_PATH="$ROOT_DIR/target/release/cinegraph"
echo "==> Build complete: $BIN_PATH"
ls -lh "$BIN_PATH"
