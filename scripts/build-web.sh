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
(cd tools/icons/generated && cp favicon-light.svg favicon-dark.svg favicon-32.png apple-touch-icon.png ../../../web/pkg/)
ls -l web/pkg
