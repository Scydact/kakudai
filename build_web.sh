#!/usr/bin/env bash
# Build the browser app: WASM (single thread) into web/pkg.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release -p kakudai-wasm --target wasm32-unknown-unknown
wasm-bindgen --target web --out-dir web/pkg target/wasm32-unknown-unknown/release/kakudai_wasm.wasm
ls -la web/pkg/*.wasm
