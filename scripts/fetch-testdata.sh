#!/bin/sh
# Downloads OneNote sample files that cannot be vendored into testdata/fetched/ (gitignored).
#   joplin/  onenote.rs's copy of Joplin's fixtures (AGPL-3.0-or-later, so not redistributed here)
#   large/   with --large: onenote.rs's 113 MB and 161 MB sections (MPL-2.0, too big for git)
# Integration tests skip whatever is missing.
set -eu

ONENOTE_RS_REPO=https://github.com/msiemens/onenote.rs.git
ONENOTE_RS_COMMIT=0f4c8417c8b0c1773096ca241918910157abbfe3
SAMPLES=crates/parser/tests/samples

root=$(cd "$(dirname "$0")/.." && pwd)
dest="$root/testdata/fetched"
large=0
[ "${1:-}" = "--large" ] && large=1

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

git -C "$tmp" init -q
git -C "$tmp" remote add origin "$ONENOTE_RS_REPO"
git -C "$tmp" config core.quotePath false
git -C "$tmp" sparse-checkout set --no-cone "/$SAMPLES/joplin/" "/$SAMPLES/Large*"
if [ "$large" = 0 ]; then
  git -C "$tmp" sparse-checkout set --no-cone "/$SAMPLES/joplin/"
fi
git -C "$tmp" fetch -q --depth 1 origin "$ONENOTE_RS_COMMIT"
git -C "$tmp" checkout -q FETCH_HEAD

mkdir -p "$dest"
rm -rf "$dest/joplin"
cp -R "$tmp/$SAMPLES/joplin" "$dest/joplin"
if [ "$large" = 1 ]; then
  mkdir -p "$dest/large"
  cp "$tmp/$SAMPLES/Large Desktop.one" "$tmp/$SAMPLES/Large OneDrive.one" "$dest/large/"
fi
printf 'onenote.rs %s\n' "$ONENOTE_RS_COMMIT" > "$dest/SOURCE"
echo "fetched into $dest"
