#!/bin/sh
# Builds the web viewer into web/pkg (serve web/ with any static file server).
# Needs wasm-bindgen-cli matching the wasm-bindgen version in Cargo.lock:
#   cargo install wasm-bindgen-cli --version <version> --locked
set -eu
cd "$(dirname "$0")/.."
profile=${PROFILE:-web}
cargo build --locked -p oxnote-web --target wasm32-unknown-unknown --profile "$profile"
dir=$profile
[ "$profile" = dev ] && dir=debug
wasm-bindgen --target web --no-typescript --out-dir web/pkg "target/wasm32-unknown-unknown/$dir/oxnote_web.wasm"
cp tools/icons/generated/logo-light.svg tools/icons/generated/logo-dark.svg web/pkg/
ls -l web/pkg
