#!/usr/bin/env bash
# The peer engine for the web app: crates/outis-web → web/wasm (ignored by
# git). Needs wasm-pack (`cargo install wasm-pack`).
set -euo pipefail
cd "$(dirname "$0")/.."
wasm-pack build crates/outis-web --target web --release --out-dir ../../web/wasm --out-name outis "$@"
