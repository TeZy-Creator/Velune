#!/usr/bin/env bash
# Builds the browser viewport into ui/pkg. Needs: rustup target wasm32-unknown-unknown, wasm-bindgen-cli 0.2.131.
set -euo pipefail
cd "$(dirname "$0")/.."
RUSTFLAGS="-C target-feature=+simd128" cargo build --profile wasm --target wasm32-unknown-unknown -p velune-render --lib
target=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's/\\\\/\//g')
wasm-bindgen --target web --out-dir ui/pkg --no-typescript "$target/wasm32-unknown-unknown/wasm/velune_render.wasm"
