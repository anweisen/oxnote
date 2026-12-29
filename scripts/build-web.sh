#!/bin/sh
# Builds the web viewer into web/pkg (serve web/ with any static file server).
# PSEUDO=1 adds the pseudo-language for layout tests (the setting "language": "pseudo").
# Needs wasm-bindgen-cli matching the wasm-bindgen version in Cargo.lock:
#   cargo install wasm-bindgen-cli --version <version> --locked
set -eu
cd "$(dirname "$0")/.."
profile=${PROFILE:-web}
pseudo=
if [ "${PSEUDO:-}" = 1 ]; then pseudo=1; fi
cargo build --locked -p oxnote-web --target wasm32-unknown-unknown --profile "$profile" ${pseudo:+--features pseudo}
dir=$profile
[ "$profile" = dev ] && dir=debug
wasm=${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/$dir/oxnote_web.wasm
wasm-bindgen --target web --no-typescript --out-dir web/pkg "$wasm"
cargo run --locked -q -p xtask -- web-texts web/pkg/texts.js ${pseudo:+--pseudo}
(cd tools/icons/generated && cp favicon-light.svg favicon-dark.svg favicon-32.png apple-touch-icon.png ../../../web/pkg/)
cp crates/oxnote-canvas/fonts/NotoSans-Regular.ttf crates/oxnote-canvas/fonts/OFL.txt web/pkg/
ls -l web/pkg
