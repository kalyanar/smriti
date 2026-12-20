#!/bin/sh
# Builds smriti.wasm next to the Worker. Run by `wrangler deploy` and `wrangler dev` (wrangler.toml [build]).
# SMRITI_WASM_FROM=<file> uses a wasm built elsewhere (a release asset, or a build run under a build queue).
set -e
cd "$(dirname "$0")"
if [ -n "${SMRITI_WASM_FROM:-}" ]; then cp "$SMRITI_WASM_FROM" smriti.wasm; exit 0; fi
cargo build --release --target wasm32-unknown-unknown -p smriti-cloud
cp "${CARGO_TARGET_DIR:-../../target}/wasm32-unknown-unknown/release/smriti_cloud.wasm" smriti.wasm
