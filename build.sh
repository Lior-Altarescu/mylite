#!/bin/sh
set -eu
cargo build --locked --release --target wasm32-unknown-unknown
wasm-bindgen --target nodejs --out-dir pkg "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/mylite.wasm"
wasm-bindgen --target web --out-dir web "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/mylite.wasm"
