#!/bin/sh
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 CineGraph contributors
set -eu

ROOT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT_DIR"

mkdir -p frontend/dist
touch frontend/dist/.gitkeep

cleanup() {
    if [ -n "${BACKEND_PID:-}" ]; then
        kill "$BACKEND_PID" 2>/dev/null || true
    fi
    if [ -n "${FRONTEND_PID:-}" ]; then
        kill "$FRONTEND_PID" 2>/dev/null || true
    fi
}
trap cleanup INT TERM EXIT

echo "Starting CineGraph Rust backend on http://127.0.0.1:7424 ..."
RUST_LOG="${RUST_LOG:-cinegraph=debug,tower_http=info}" cargo run -- serve &
BACKEND_PID=$!

echo "Starting CineGraph Vite dev server (Bun) on http://127.0.0.1:5173 ..."
(
    cd "$ROOT_DIR/frontend"
    if [ ! -d node_modules ]; then
        bun install
    fi
    bun run dev
) &
FRONTEND_PID=$!

wait
