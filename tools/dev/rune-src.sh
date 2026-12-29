#!/usr/bin/env bash
# rune-src.sh [folder]: makes the Rune checkout apptests.sh compiles in (.local/rune-src): the pinned revision with every
# patch of clients/rune/native, and the app as examples/jasktv. Needed once, and again after a patch changes.
. "$(dirname "$(readlink -f "$0")")/env.sh"; set -euo pipefail
dir=${1:-$ROOT/.local/rune-src}; rev=$(sed -n 's/^rune_rev=${RUNE_REV:-\(.*\)}$/\1/p' "$ROOT/tools/rune.sh")
[ -n "$rev" ] || { echo "no pinned revision found in tools/rune.sh" >&2; exit 1; }
[ -d "$dir/.git" ] || git clone -q --no-checkout "${RUNE_FROM:-https://github.com/anomalyco/rune}" "$dir"
cd "$dir"; git checkout -q -f "$rev"; git clean -fdq crates
for p in "$ROOT"/clients/rune/native/*.patch; do git apply --ignore-space-change "$p" || { echo "$(basename "$p") doesn't apply" >&2; exit 1; }; done
mkdir -p examples/jasktv; rsync -a --delete --exclude target "$ROOT/clients/rune/" examples/jasktv/
sed -i "s|path = \"../../rust/core\"|path = \"$ROOT/rust/core\"|" examples/jasktv/Cargo.toml
grep -q '"examples/jasktv"' Cargo.toml || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' Cargo.toml
echo "ready: $dir at $(git rev-parse --short HEAD) with $(ls "$ROOT"/clients/rune/native/*.patch | wc -l) patches"
