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
  out=/mnt/c/Users/jaska/jaskTV-build/core/web
  (cd /mnt/c && cmd.exe /c "cd /d $win_rune && %USERPROFILE%\.cargo\bin\cargo.exe build --release --lib --target wasm32-unknown-unknown -p jasktv 2>&1") | grep -E "^(error|warning: unused)|^\s+-->|Finished" || true
  echo "wasm built; run wasm-bindgen next"
  exit 0
fi
(cd /mnt/c && cmd.exe /c "cd /d $win_rune && %USERPROFILE%\.cargo\bin\cargo.exe build --release -p jasktv 2>&1") | grep -vE "^\s+Compiling|^\s+Checking" | tail -${TAIL:-60}
cp "$rune/target/release/jasktv.exe" /mnt/c/Users/jaska/jaskTV-build/jasktv-rune.exe 2>/dev/null && echo "copied to jaskTV-build/jasktv-rune.exe"
