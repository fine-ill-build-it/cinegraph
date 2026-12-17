#!/bin/sh
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 CineGraph contributors
set -eu

ROOT_DIR=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT_DIR"

echo "==> Frontend typecheck & build..."
(
    cd "$ROOT_DIR/frontend"
    if [ ! -d node_modules ]; then
        bun install
    fi
    bun run typecheck
    bun run build
)

echo "==> Rust formatting check..."
cargo fmt --all -- --check

echo "==> Rust clippy (-D warnings)..."
cargo clippy --all-targets -- -D warnings

echo "==> Rust tests..."
cargo test

echo "==> All checks passed."
