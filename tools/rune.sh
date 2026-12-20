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
# Rune patches jaskTV needs (10-bit P010 on DX12), applied once.
git -C "$rune" apply --reverse --check "$PWD/clients/rune/native/rune-dx12-p010.patch" 2>/dev/null || git -C "$rune" apply "$PWD/clients/rune/native/rune-dx12-p010.patch"
# (and HDR video reusing its picture planes, push_bytes_with_recycler_and_peak_nits).
git -C "$rune" apply --reverse --check "$PWD/clients/rune/native/rune-bytes-recycler-peak.patch" 2>/dev/null || git -C "$rune" apply "$PWD/clients/rune/native/rune-bytes-recycler-peak.patch"
# The client runs core inside itself (rust/core): a copy of rust/ beside the Rune checkout, which the copied
# Cargo.toml points at (its own workspace, so core keeps its settings).
rsync -a --delete rust/ /mnt/c/Users/jaska/jaskTV-build/jasktv-rust/ --exclude target --exclude dist
sed -i 's|path = "../../rust/core"|path = "../../../jasktv-rust/core"|' "$rune/examples/jasktv/Cargo.toml"
grep -q '"examples/jasktv"' "$rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$rune/Cargo.toml"
if [ "${1:-}" = web ]; then
  # The web build runs in WSL, from the Rune checkout in .local/rune (same pinned revision as the Windows one), with
  # Rune's own scripts/web-build.sh (wasm-bindgen, its index.html), into the server's web/ folder.
  local_rune=.local/rune
  mkdir -p "$local_rune/examples/jasktv"
  rsync -a --delete clients/rune/ "$local_rune/examples/jasktv/" --exclude target
  sed -i "s|path = \"../../rust/core\"|path = \"$PWD/rust/core\"|" "$local_rune/examples/jasktv/Cargo.toml"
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
[ "${1:-}" = profile ] && features="--features frame-profile" && name=jasktv-rune-profile
# `DECKARD=1 tools/rune.sh` also builds the player's second engine on Deckard's FFmpeg fork (built once with
# tools/deckard-ffmpeg.ps1), and jpbench.exe, which times both engines on one file. The app still starts on the stock
# FFmpeg; JASKTV_FFMPEG=deckard switches it.
deckard_win='C:\Users\jaska\jaskTV-build\ffmpeg\deckard-9.1-p9.2'; deckard=/mnt/c/Users/jaska/jaskTV-build/ffmpeg/deckard-9.1-p9.2
deckard_env=""
if [ -n "${DECKARD:-}" ]; then
  [ -f "$deckard/bin/avcodec-63.dll" ] || { echo "No Deckard FFmpeg in $deckard: run tools\\deckard-ffmpeg.ps1 on Windows first."; exit 1; }
  deckard_env="set DECKARD_FFMPEG_DIR=$deckard_win&& "
fi
(cd /mnt/c && cmd.exe /c "cd /d $win_rune && $deckard_env%USERPROFILE%\.cargo\bin\cargo.exe build --release -p jasktv $features 2>&1") | tail -${TAIL:-60}
# A successful build closes the running copy, replaces it and opens the new one (RUNE_NO_RELAUNCH=1 to skip).
if [ -n "${RUNE_NO_RELAUNCH:-}" ]; then
  echo "built $rune/target/release/jasktv.exe; leaving the running client untouched"
  exit 0
fi
if [ "$rune/target/release/jasktv.exe" -nt "/mnt/c/Users/jaska/jaskTV-build/$name.exe" ]; then
  # Remember the window's size/position (and maximized state) so the relaunch reopens where the
  # old instance closed, not at the default placement mid-episode.
  geom=$(powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(wslpath -w "$PWD/tools/winwindow.ps1")" -Name "$name" -Get 2>/dev/null | tr -d '\r' || true)
  running=$(cd /mnt/c && powershell.exe -NoProfile -Command "if (Get-Process $name -ErrorAction SilentlyContinue) { Stop-Process -Name $name; Start-Sleep 1; 'yes' }" | tr -d '\r')
  cp "$rune/target/release/jasktv.exe" "/mnt/c/Users/jaska/jaskTV-build/$name.exe"
  echo "copied to jaskTV-build/$name.exe"
  (cd /mnt/c && powershell.exe -NoProfile -Command "Start-Process 'C:\Users\jaska\jaskTV-build\\$name.exe' -WorkingDirectory 'C:\Users\jaska\jaskTV-build'")
  if [ -n "${geom:-}" ]; then powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(wslpath -w "$PWD/tools/winwindow.ps1")" -Name "$name" -Set "$geom" >/dev/null 2>&1 || true; fi
  echo "relaunched $name"
fi
# The player's FFmpeg DLLs (see clients/rune/build.rs) beside the exe.
ff=/mnt/c/Users/jaska/jaskTV-build/ffmpeg/ffmpeg-n8.1-latest-win64-gpl-shared-8.1/bin
for d in avformat-62 avcodec-62 avutil-60 swresample-6 avfilter-11 swscale-9; do cmp -s "$ff/$d.dll" "/mnt/c/Users/jaska/jaskTV-build/$d.dll" || cp "$ff/$d.dll" /mnt/c/Users/jaska/jaskTV-build/; done
# Deckard's engine, its FFmpeg DLLs (other names than the stock ones: avcodec-63 …), jpbench and Deckard's licence.
if [ -n "${DECKARD:-}" ]; then
  out=/mnt/c/Users/jaska/jaskTV-build
  for f in "$rune"/target/release/jasktv-jp-deckard.dll "$rune"/target/release/jasktv-jp-stock.dll "$rune"/target/release/jpbench.exe "$deckard"/bin/*.dll; do
    cmp -s "$f" "$out/$(basename "$f")" || cp "$f" "$out/"
  done
  cp "$deckard/COPYING.LGPLv2.1" "$out/deckard-ffmpeg-COPYING.LGPLv2.1.txt"; cp "$deckard/SOURCE.txt" "$out/deckard-ffmpeg-SOURCE.txt"
  echo "Deckard engine ready: set JASKTV_FFMPEG=deckard to play on it; jaskTV-build\\jpbench.exe FILE compares both."
fi
