#!/usr/bin/env bash
# Builds the Rune client (clients/rune) on Windows, inside a Rune checkout so it shares Rune's patches, profile and
# compiled crates: the client is copied in as examples/jasktv. `tools/rune.sh` builds the Windows app and copies it to
# C:\Users\jaska\jaskTV-build\jasktv-rune.exe (and jasktv-rune.dll, the app itself); `tools/rune.sh web` builds the WebAssembly app into the server's web/
# folder (served at http://localhost:7000/web/); `tools/rune.sh demo` builds the website's preview into site/app.
set -euo pipefail
cd "$(dirname "$0")/.."
# Every platform is on the same Rune with the same patches (clients/rune/native, in name order; Android's build
# is tools/rune-android-win.ps1). The desktop checkout is C:\Users\jaska\jaskTV-build\rune-6e57ad7, or RUNE_DESKTOP_DIR
# (a WSL absolute path); it is made when missing. This script owns it: when a patch changes, its crates are put back to
# the pinned revision and every patch goes on again.
rune_rev=${RUNE_REV:-6e57ad774e94b3409cd24ba138678b43e7e9ff5a}
rune=${RUNE_DESKTOP_DIR:-/mnt/c/Users/jaska/jaskTV-build/rune-6e57ad7}
rune=${rune%/}
case "$rune" in /*) ;; *) echo "rune.sh: RUNE_DESKTOP_DIR must be a WSL absolute path, got: $rune" >&2; exit 1 ;; esac
win_rune=$(wslpath -w "$(dirname "$rune")")\\$(basename "$rune")
prepare_rune() { # $1 = checkout: at the pinned revision, with every patch on
  local dir=$1 want have p
  if [ ! -d "$dir/.git" ]; then
    mkdir -p "$(dirname "$dir")"
    git clone --no-checkout https://github.com/anomalyco/rune "$dir"
    git -C "$dir" checkout -q "$rune_rev"
  fi
  if [ "$(git -C "$dir" rev-parse HEAD)" != "$rune_rev" ]; then
    echo "rune.sh: $dir is not at pinned rev $rune_rev; check out that rev there yourself (this script will not move it)." >&2
    return 1
  fi
  want=$(cat clients/rune/native/*.patch | sha256sum | cut -d' ' -f1)
  have=$(cat "$dir/.git/jasktv-patches" 2>/dev/null || true)
  [ "$want" = "$have" ] && return 0
  rm -f "$dir/.git/jasktv-patches"
  git -C "$dir" checkout -q -- crates
  git -C "$dir" clean -fdq crates
  for p in clients/rune/native/*.patch; do
    git -C "$dir" apply --ignore-space-change "$PWD/$p" || { echo "rune.sh: $p doesn't apply to $dir" >&2; return 1; }
  done
  echo "$want" > "$dir/.git/jasktv-patches"
  echo "patches applied to $dir"
}
# The browser builds: `web`, and `demo`, the website's preview (site/app/), which shows made-up films and channels.
browser=; case "${1:-}" in web|demo) browser=$1 ;; esac
if [ -z "$browser" ]; then prepare_rune "$rune" || exit 1; fi
# The app's key for OpenSubtitles, which stays out of the source. Without it a build has no "Find more subtitles".
if [ -z "${JASKTV_OPENSUBTITLES_KEY:-}" ] && [ -f .local/opensubtitles-key ]; then JASKTV_OPENSUBTITLES_KEY=$(tr -d '[:space:]' < .local/opensubtitles-key); export JASKTV_OPENSUBTITLES_KEY; fi
# Windows' cargo sees it too.
case ":${WSLENV:-}:" in *:JASKTV_OPENSUBTITLES_KEY:*) ;; *) export WSLENV="${WSLENV:+$WSLENV:}JASKTV_OPENSUBTITLES_KEY" ;; esac
# rust/ mirror beside the checkout (the copied Cargo.toml reaches it as ../../../jasktv-rust/core).
rust_dir="$(dirname "$rune")/jasktv-rust"
if [ -z "$browser" ]; then
  mkdir -p "$rune/examples/jasktv"
  rsync -a --checksum --no-times --delete clients/rune/ "$rune/examples/jasktv/" --exclude target
  # The client runs core inside itself (rust/core): a copy of rust/ beside the Rune checkout, which the copied
  # Cargo.toml points at (its own workspace, so core keeps its settings).
  rsync -a --checksum --no-times --delete rust/ "$rust_dir/" --exclude target --exclude dist
  sed -i 's|path = "../../rust/core"|path = "../../../jasktv-rust/core"|' "$rune/examples/jasktv/Cargo.toml"
  grep -q '"examples/jasktv"' "$rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$rune/Cargo.toml"
fi
if [ -n "$browser" ]; then
  # The web build runs in WSL, in its own checkout of the same Rune, with Rune's own scripts/web-build.sh
  # (wasm-bindgen, its index.html), into the server's web/ folder.
  local_rune=${RUNE_WEB_DIR:-.local/rune-6e57ad7}
  prepare_rune "$local_rune" || exit 1
  mkdir -p "$local_rune/examples/jasktv"
  rsync -a --delete clients/rune/ "$local_rune/examples/jasktv/" --exclude target
  sed -i "s|path = \"../../rust/core\"|path = \"$PWD/rust/core\"|" "$local_rune/examples/jasktv/Cargo.toml"
  grep -q '"examples/jasktv"' "$local_rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$local_rune/Cargo.toml"
  if [ "$browser" = demo ]; then
    built="$PWD/$local_rune/target/jasktv-demo"
    (cd "$local_rune" && CARGO_BUILD_JOBS=${JOBS:-6} scripts/web-build.sh jasktv --no-html --features demo --size --out "$built" "${@:2}") || exit 1
    python3 tools/rune-web-fix.py "$built" || exit 1
    mkdir -p site/app && rsync -a --delete --exclude '.*' --exclude '*.d.ts' "$built/" site/app/ && echo "preview in site/app: tools/site.sh shows it"
    exit 0
  fi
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
# `tools/rune.sh heapprof`: who holds the memory (clients/rune/src/heapprof.rs).
[ "${1:-}" = heapprof ] && features="--features heapprof" && name=jasktv-rune-heapprof
# `DECKARD=1 tools/rune.sh` also builds the player's second engine on Deckard's FFmpeg fork (built once with
# tools/deckard-ffmpeg.ps1), and jpbench.exe, which times both engines on one file. The app still starts on the stock
# FFmpeg; JASKTV_FFMPEG=deckard switches it.
deckard_win='C:\Users\jaska\jaskTV-build\ffmpeg\deckard-9.1-p9.2'; deckard=/mnt/c/Users/jaska/jaskTV-build/ffmpeg/deckard-9.1-p9.2
deckard_env=""
if [ -n "${DECKARD:-}" ]; then
  [ -f "$deckard/bin/avcodec-63.dll" ] || { echo "No Deckard FFmpeg in $deckard: run tools\\deckard-ffmpeg.ps1 on Windows first."; exit 1; }
  deckard_env="set DECKARD_FFMPEG_DIR=$deckard_win&& "
fi
# QUICK=1 compiles the app and core in pieces side by side, for trying something out. A release goes without it.
quick=""; [ -n "${QUICK:-}" ] && quick="--config profile.release.package.jasktv.codegen-units=16 --config profile.release.package.jasktv-core.codegen-units=16"
(cd /mnt/c && cmd.exe /c "cd /d $win_rune && set CARGO_PROFILE_RELEASE_OPT_LEVEL=3&& $deckard_env%USERPROFILE%\.cargo\bin\cargo.exe build --release -p jasktv $quick $features 2>&1") | tail -${TAIL:-60}
# A successful build is put in place for the next time the app is opened. The running copy is left alone and no window opens:
# this PC is in use. (Windows lets a file in use be renamed, not replaced.) RUNE_RELAUNCH=1 closes it and opens the new one,
# only when the person at the PC asks for that. RUNE_NO_RELAUNCH=1 leaves the installed files as they are too.
if [ -n "${RUNE_NO_RELAUNCH:-}" ]; then
  echo "built $rune/target/release/jasktv.exe; leaving the installed client untouched"
  exit 0
fi
if [ "$rune/target/release/jasktv_rune.dll" -nt "/mnt/c/Users/jaska/jaskTV-build/$name.dll" ]; then
  if [ -n "${RUNE_RELAUNCH:-}" ]; then
    # Remember the window's size/position (and maximized state) so the relaunch reopens where the
    # old instance closed, not at the default placement mid-episode.
    geom=$(powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(wslpath -w "$PWD/tools/winwindow.ps1")" -Name "$name" -Get 2>/dev/null | tr -d '\r' || true)
    (cd /mnt/c && powershell.exe -NoProfile -Command "if (Get-Process $name -ErrorAction SilentlyContinue) { Stop-Process -Name $name; Start-Sleep 1 }")
  fi
  # The exe is a small door to the app, which is the library of the same name beside it (clients/rune/src/main.rs).
  out=/mnt/c/Users/jaska/jaskTV-build
  rm -f "$out/$name.old.dll" "$out/$name.old.exe" 2>/dev/null || true
  # A copy still running from an earlier swap keeps its files: another name then.
  old=old; [ -e "$out/$name.old.dll" ] && old=old-$(date +%s)
  if [ -e "$out/$name.dll" ]; then mv "$out/$name.dll" "$out/$name.$old.dll"; fi
  if [ -e "$out/$name.exe" ]; then mv "$out/$name.exe" "$out/$name.$old.exe"; fi
  cp "$rune/target/release/jasktv_rune.dll" "$out/$name.dll"
  cp "$rune/target/release/jasktv.exe" "$out/$name.exe"
  echo "copied to jaskTV-build/$name.exe and $name.dll"
  if [ -n "${RUNE_RELAUNCH:-}" ]; then
    (cd /mnt/c && powershell.exe -NoProfile -Command "Start-Process 'C:\Users\jaska\jaskTV-build\\$name.exe' -WorkingDirectory 'C:\Users\jaska\jaskTV-build'")
    if [ -n "${geom:-}" ]; then powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(wslpath -w "$PWD/tools/winwindow.ps1")" -Name "$name" -Set "$geom" >/dev/null 2>&1 || true; fi
    echo "relaunched $name"
  else
    echo "in place: opens with the new version next time"
  fi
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
