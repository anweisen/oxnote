#!/bin/bash
# Measures what the interface costs: builds everything as it is shipped, from the committed state, runs
# web/test/measure.js (its head has the options) and prints the tables. See docs/research/interface-baseline.md.
#   scripts/measure.sh web|desktop [<name>=<commit>]... [options of measure.js]
#   scripts/measure.sh report <file>
# Without a build: today=HEAD. The first build is the one the others are compared with. `<name>=./<path>` and
# `<name>=/<path>` take a build that is there already. Called again with the same words, it goes on where it was stopped;
# WORK keeps the builds, OUT the values.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
NODE=${NODE:-node}
if [ "${1:-}" = report ]; then exec "$NODE" "$repo/web/test/measure.js" "$@"; fi
host=${1:-}
case $host in web | desktop) shift ;; *) echo "measure.sh web|desktop|report ..." >&2; exit 2 ;; esac
WORK=${WORK:-${TMPDIR:-/tmp}/oxnote-measure}
OUT=${OUT:-$repo/target/interface-$host.jsonl}
mkdir -p "$WORK" "$(dirname "$OUT")"
WORK=$(cd "$WORK" && pwd)
exec 8> "$WORK/lock"
flock -n 8 || { echo "$WORK is in use by another measurement" >&2; exit 2; }

# only what a build needs: no profile, flag or language of the caller gets into it
# A program of the checkout in the folder of another commit would be made of that one's crates: cargo compares only times.
clean() {
  env -i PATH="$PATH" HOME="$HOME" ${CARGO_HOME:+CARGO_HOME="$CARGO_HOME"} ${RUSTUP_HOME:+RUSTUP_HOME="$RUSTUP_HOME"} \
    ${CARGO_NET_OFFLINE:+CARGO_NET_OFFLINE="$CARGO_NET_OFFLINE"} \
    CARGO_TARGET_DIR="$WORK/target${tools:+-tools}" CARGO_BUILD_BUILD_DIR="$WORK/build${tools:+-tools}" "$@" 8>&-
}
sum() { (cd "$1" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum | cut -c1-64); }

# The commit in a source folder of its own; the finished build is there at once or not at all, with the sum of its files.
build() {
  local sha at src
  sha=$(git -C "$repo" rev-parse --verify --quiet --short=12 "$1^{commit}") || { echo "no commit $1" >&2; exit 2; }
  at=$WORK/$host-$sha
  if [ ! -d "$at" ] || [ "$(sum "$at")" != "$(cat "$at.sum" 2> /dev/null)" ]; then
    src=$WORK/src-$sha
    rm -rf "$at" "$at.sum" "$at.new" "$src"
    mkdir "$src" "$at.new"
    git -C "$repo" archive "$sha" | tar x -m -C "$src"
    if [ "$host" = web ]; then
      (cd "$src" && clean sh scripts/build-web.sh) >&2
      cp -r "$src/web/." "$at.new"
      rm -r "$at.new/test"
    else
      (cd "$src" && clean cargo build --locked --release -p oxnote-desktop --features linux-gui) >&2
      cp "$WORK/target/release/oxnote-desktop" "$at.new"
    fi
    rm -rf "$src"
    sum "$at.new" > "$at.sum"
    mv "$at.new" "$at"
  fi
  built=$at
  if [ "$host" = desktop ]; then built=$at/oxnote-desktop; fi
}

args=()
builds=0
tools=
while [ $# -gt 0 ]; do
  case $1 in
    --*) args+=("$1" "${2:?$1 needs a value}"); shift ;;
    *=./* | *=/*) args+=("$1"); builds=1 ;;
    *=*) build "${1#*=}"; args+=("${1%%=*}=$built"); builds=1 ;;
    *) echo "unknown: $1" >&2; exit 2 ;;
  esac
  shift
done
if [ "$builds" = 0 ]; then
  build HEAD
  args+=("today=$built")
fi

# the notebooks and the test program are those of the checkout, made anew each time: the same source gives the same files
cd "$repo"
tools=1
rm -rf "$WORK/notebooks"
clean cargo run --locked --release -q -p oxnote-store --example hard_notebooks -- "$WORK/notebooks" --large >&2
args+=(--notebooks-in "$WORK/notebooks")
if [ "$host" = desktop ]; then
  clean cargo test --locked --release -p oxnote-desktop --features linux-gui --test automation --no-run \
    > "$WORK/tests.log" 2>&1 || { cat "$WORK/tests.log" >&2; exit 1; }
  tests=$(sed -nE 's/.*Executable.*automation.*\((.*)\)$/\1/p' "$WORK/tests.log" | tail -1)
  cp "$tests" "$WORK/automation"
  args+=(--tests "$WORK/automation")
fi
exec "$NODE" web/test/measure.js "$host" --out "$OUT" "${args[@]}"
