#!/usr/bin/env bash
# Builds the Rune client (clients/rune) on Windows, inside a Rune checkout so it shares Rune's patches, profile and
# compiled crates: the client is copied in as examples/jasktv. `tools/rune.sh` builds the Windows app and copies it to
# C:\Users\jaska\jaskTV-build\jasktv-rune.exe; `tools/rune.sh web` builds the WebAssembly app into the server's web/
# folder (served at http://localhost:7000/web/).
set -euo pipefail
cd "$(dirname "$0")/.."
rune=/mnt/c/Users/jaska/jaskTV-build/rune
win_rune='C:\Users\jaska\jaskTV-build\rune'
mkdir -p "$rune/examples/jasktv"
rsync -a --delete clients/rune/ "$rune/examples/jasktv/" --exclude target
grep -q '"examples/jasktv"' "$rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$rune/Cargo.toml"
if [ "${1:-}" = web ]; then
  # The web build runs in WSL, from the Rune checkout in .local/rune (same pinned revision as the Windows one), with
  # Rune's own scripts/web-build.sh (wasm-bindgen, its index.html), into the server's web/ folder.
  local_rune=.local/rune
  mkdir -p "$local_rune/examples/jasktv"
  rsync -a --delete clients/rune/ "$local_rune/examples/jasktv/" --exclude target
  grep -q '"examples/jasktv"' "$local_rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$local_rune/Cargo.toml"
  out=/mnt/c/Users/jaska/jaskTV-build/core/web
  (cd "$local_rune" && CARGO_BUILD_JOBS=${JOBS:-6} scripts/web-build.sh jasktv --out "$PWD/target/jasktv-web" "${@:2}") || exit 1
  python3 tools/rune-web-fix.py "$local_rune/target/jasktv-web" || exit 1
  mkdir -p "$out" && rsync -a --delete "$local_rune/target/jasktv-web/" "$out/" && echo "web client in $out (http://localhost:7000/web/)"
  exit 0
fi
# `tools/rune.sh tooling` builds with Rune's agent tooling (--snap, --window-script, --trace) as jasktv-rune-tooling.exe.
features=""; name=jasktv-rune
[ "${1:-}" = tooling ] && features="--features tooling" && name=jasktv-rune-tooling
(cd /mnt/c && cmd.exe /c "cd /d $win_rune && %USERPROFILE%\.cargo\bin\cargo.exe build --release -p jasktv $features 2>&1") | grep -vE "^\s+Compiling|^\s+Checking" | tail -${TAIL:-60} || true
cp "$rune/target/release/jasktv.exe" "/mnt/c/Users/jaska/jaskTV-build/$name.exe" 2>/dev/null && echo "copied to jaskTV-build/$name.exe"
