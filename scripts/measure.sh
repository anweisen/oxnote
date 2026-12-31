#!/bin/sh
# Measures what the interface costs: builds everything from the committed state, runs web/test/measure.js (its head has
# the options) and prints the tables. See docs/research/interface-baseline.md.
#   sh scripts/measure.sh web|desktop [<name>=<commit or path of a build>]... [options of measure.js]
# Without a build: today=HEAD. The first build is the one the others are compared with. Called again with the same words,
# it goes on where it was stopped; WORK keeps the builds, OUT the values.
set -eu
host=${1:?web or desktop}
shift
repo=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-${TMPDIR:-/tmp}/oxnote-measure}
OUT=${OUT:-$repo/target/interface-$host.jsonl}
NODE=${NODE:-node}
export CARGO_TARGET_DIR="$WORK/target" CARGO_BUILD_BUILD_DIR="$WORK/build"
mkdir -p "$WORK" "$(dirname "$OUT")"

# of the commit, in a folder of its own: what lies uncommitted in the checkout is not measured
build() {
  sha=$(git -C "$repo" rev-parse --verify --short=12 "$1^{commit}")
  at="$WORK/$host-$sha"
  if [ ! -e "$at.done" ]; then
    rm -rf "$WORK/src"
    mkdir "$WORK/src"
    git -C "$repo" archive "$sha" | tar x -m -C "$WORK/src"
    if [ "$host" = web ]; then
      (cd "$WORK/src" && sh scripts/build-web.sh) >&2
      rm -rf "$at"
      cp -r "$WORK/src/web" "$at"
    else
      (cd "$WORK/src" && cargo build --locked --release -p oxnote-desktop --features linux-gui) >&2
      cp "$CARGO_TARGET_DIR/release/oxnote-desktop" "$at"
    fi
    touch "$at.done"
  fi
}

given=
report=
n=$#
while [ "$n" -gt 0 ]; do
  word=$1
  shift
  n=$((n - 1))
  case $word in
    --report) report=1 ;;
    [!-]*=*)
      given=1
      if [ ! -e "${word#*=}" ]; then
        build "${word#*=}"
        word="${word%%=*}=$at"
      fi
      ;;
  esac
  set -- "$@" "$word"
done
if [ -z "$report" ]; then
  if [ -z "$given" ]; then
    build HEAD
    set -- "today=$at" "$@"
  fi
  cd "$repo"
  if [ ! -e "$WORK/notebooks.done" ]; then
    rm -rf "$WORK/notebooks"
    cargo run --locked --release -q -p oxnote-store --example hard_notebooks -- "$WORK/notebooks" --large >&2
    touch "$WORK/notebooks.done"
  fi
  set -- --notebooks-in "$WORK/notebooks" "$@"
  if [ "$host" = desktop ]; then
    said=$(cargo test --locked --release -p oxnote-desktop --features linux-gui --test automation --no-run 2>&1) ||
      { echo "$said" >&2; exit 1; }
    set -- --tests "$(echo "$said" | sed -nE 's/.*Executable.*automation.*\((.*)\)$/\1/p' | tail -1)" "$@"
  fi
fi
cd "$repo"
exec "$NODE" web/test/measure.js "$host" --out "$OUT" "$@"
