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
wasm-bindgen --target web --out-dir web/pkg "$wasm"
mkdir -p web/test/types
mv web/pkg/*.d.ts web/test/types/
# The declaration moved out of the bundle. Drop wasm-bindgen's link to it and the following blank line.
js=web/pkg/oxnote_web.js
if [ "$(head -n 1 "$js")" = '/* @ts-self-types="./oxnote_web.d.ts" */' ]; then
  tail -n +3 "$js" > "$js.tmp"
  mv "$js.tmp" "$js"
fi
cargo run --locked -q -p xtask -- web-texts web/pkg/texts.js ${pseudo:+--pseudo}
cargo run --locked -q -p oxnote-ui --example web -- web/pkg
(cd tools/icons/generated && cp favicon-light.svg favicon-dark.svg favicon-32.png apple-touch-icon.png ../../../web/pkg/)
cp crates/oxnote-canvas/fonts/NotoSans-Regular.ttf crates/oxnote-canvas/fonts/OFL.txt web/pkg/
ls -l web/pkg
