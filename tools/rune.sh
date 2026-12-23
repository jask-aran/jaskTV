#!/usr/bin/env bash
# Builds the Rune client (clients/rune) on Windows, inside a Rune checkout so it shares Rune's patches, profile and
# compiled crates: the client is copied in as examples/jasktv. `tools/rune.sh` builds the Windows app and copies it to
# C:\Users\jaska\jaskTV-build\jasktv-rune.exe; `tools/rune.sh web` builds the WebAssembly app into the server's web/
# folder (served at http://localhost:7000/web/).
set -euo pipefail
cd "$(dirname "$0")/.."
# Desktop Rune checkout: default C:\Users\jaska\jaskTV-build\rune. RUNE_DESKTOP_DIR (a WSL
# absolute path, e.g. /mnt/c/Users/jaska/jaskTV-build/rune-fresh) builds in a separate checkout
# instead, leaving the default untouched; created fresh at the pinned rev when it has no .git.
rune=/mnt/c/Users/jaska/jaskTV-build/rune
win_rune='C:\Users\jaska\jaskTV-build\rune'
if [ -n "${RUNE_DESKTOP_DIR:-}" ]; then
  case "$RUNE_DESKTOP_DIR" in
    /*) ;;
    *) echo "rune.sh: RUNE_DESKTOP_DIR must be a WSL absolute path, got: $RUNE_DESKTOP_DIR" >&2; exit 1 ;;
  esac
  rune=${RUNE_DESKTOP_DIR%/}
  win_rune=$(wslpath -w "$rune")
  desktop_rev=${RUNE_REV:-f2b66bcd8f27051660dc11547e3e9b281a5669c8}
  if [ ! -d "$rune/.git" ]; then
    mkdir -p "$(dirname "$rune")"
    git clone https://github.com/anomalyco/rune "$rune"
    git -C "$rune" checkout "$desktop_rev"
  fi
  if ! git -C "$rune" cat-file -e "$desktop_rev^{commit}" 2>/dev/null; then
    git -C "$rune" fetch origin "$desktop_rev"
  fi
  if [ "$(git -C "$rune" rev-parse HEAD)" != "$(git -C "$rune" rev-parse "$desktop_rev^{commit}")" ]; then
    echo "rune.sh: $rune is not at pinned rev $desktop_rev; check out that rev there yourself (this script will not reset it)." >&2
    exit 1
  fi
fi
# rust/ mirror beside the checkout (the copied Cargo.toml reaches it as ../../../jasktv-rust/core).
rust_dir="$(dirname "$rune")/jasktv-rust"
mkdir -p "$rune/examples/jasktv"
rsync -a --delete clients/rune/ "$rune/examples/jasktv/" --exclude target
# Rune patches jaskTV needs (10-bit P010 on DX12), applied once.
git -C "$rune" apply --reverse --check --ignore-space-change "$PWD/clients/rune/native/rune-dx12-p010.patch" 2>/dev/null || git -C "$rune" apply --ignore-space-change "$PWD/clients/rune/native/rune-dx12-p010.patch"
# (and HDR video reusing its picture planes, push_bytes_with_recycler_and_peak_nits).
git -C "$rune" apply --reverse --check --ignore-space-change "$PWD/clients/rune/native/rune-bytes-recycler-peak.patch" 2>/dev/null || git -C "$rune" apply --ignore-space-change "$PWD/clients/rune/native/rune-bytes-recycler-peak.patch"
# (and same-radius root backdrop blurs sharing one union capture/pyramid when the conservative planner gate reduces work).
# (and focus reveal glides into view on the scroll spring instead of jumping; the horizontal
# follow-on glides strip reveals instead of jumping). The follow-on is checked first: once it
# is applied, the base patch no longer reverse-checks on its own (their reveal.rs hunks
# overlap). A successful follow-on reverse-check is not by itself proof the base landed in the
# files the follow-on never touches (rune-el scroll/reveal.rs, input/focus/keys.rs), so those
# base-only files get their own exclusion reverse-check (shared runtime reveal.rs is covered
# by follow-on hunk contexts that include the base-modified lines; requests_tests.rs only
# proves the tail of the base tests; reverse-checks prove hunk regions, not whole files) and
# a partial stack fails loudly instead of building. Otherwise base goes on first (if needed),
# then the follow-on; a partial or changed stack fails the apply and stops the build.
if git -C "$rune" apply --reverse --check --ignore-space-change "$PWD/clients/rune/native/rune-focus-horizontal-reveal.patch" 2>/dev/null; then
  if ! git -C "$rune" apply --reverse --check --ignore-space-change \
      --exclude='crates/rune-runtime/src/runtime/scroll/reveal.rs' \
      --exclude='crates/rune/src/runtime/scroll/requests_tests.rs' \
      "$PWD/clients/rune/native/rune-focus-reveal-glide.patch" 2>/dev/null; then
    echo "rune.sh: focus reveal follow-on is applied but the base patch is missing or changed in crates/rune-el/src/runtime/scroll/reveal.rs / crates/rune-runtime/src/runtime/input/focus/keys.rs; refusing to build a partial stack. Reset $rune to the pinned rev and rebuild." >&2
    exit 1
  fi
  echo "focus reveal patches already applied (horizontal follow-on present, base-only files verified)"
else
  git -C "$rune" apply --reverse --check --ignore-space-change "$PWD/clients/rune/native/rune-focus-reveal-glide.patch" 2>/dev/null || git -C "$rune" apply --ignore-space-change "$PWD/clients/rune/native/rune-focus-reveal-glide.patch"
  git -C "$rune" apply --ignore-space-change "$PWD/clients/rune/native/rune-focus-horizontal-reveal.patch"
fi
# Extra patches shared with the Android builds, after the focus stack. Reverse-check skip when already
# applied; a missing patch file is an error, not a silent skip (stale checkout/copy).
apply_rune_patch() { # $1 = Rune checkout, $2 = patch name (clients/rune/native/<name>.patch)
  local dir=$1 name=$2 patch="$PWD/clients/rune/native/$2.patch"
  [ -f "$patch" ] || { echo "rune.sh: missing patch $patch (needed for $dir); restore clients/rune/native/$name.patch" >&2; return 1; }
  if git -C "$dir" apply --reverse --check --ignore-space-change "$patch" 2>/dev/null; then
    echo "patch already applied: $name"
  else
    git -C "$dir" apply --ignore-space-change "$patch" || { echo "rune.sh: failed to apply $name to $dir; if it is partially applied, reset the checkout to the pinned rev and rebuild." >&2; return 1; }
    echo "patch applied: $name"
  fi
}
apply_rune_patch "$rune" rune-shared-backdrop || exit 1
# The client runs core inside itself (rust/core): a copy of rust/ beside the Rune checkout, which the copied
# Cargo.toml points at (its own workspace, so core keeps its settings).
rsync -a --delete rust/ "$rust_dir/" --exclude target --exclude dist
sed -i 's|path = "../../rust/core"|path = "../../../jasktv-rust/core"|' "$rune/examples/jasktv/Cargo.toml"
grep -q '"examples/jasktv"' "$rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$rune/Cargo.toml"
if [ "${1:-}" = web ]; then
  # The web build runs in WSL, from the Rune checkout in .local/rune at the same pinned revision as
  # the Windows/Android checkouts, with Rune's own scripts/web-build.sh (wasm-bindgen, its
  # index.html), into the server's web/ folder. The focus-reveal patch is the same shared patch.
  local_rune=.local/rune
  web_rev=${RUNE_REV:-f2b66bcd8f27051660dc11547e3e9b281a5669c8}
  if [ ! -d "$local_rune/.git" ]; then
    git clone https://github.com/anomalyco/rune "$local_rune"
    git -C "$local_rune" checkout "$web_rev"
  fi
  if ! git -C "$local_rune" cat-file -e "$web_rev^{commit}" 2>/dev/null; then
    git -C "$local_rune" fetch origin "$web_rev"
  fi
  if [ "$(git -C "$local_rune" rev-parse HEAD)" != "$(git -C "$local_rune" rev-parse "$web_rev")" ]; then
    git -C "$local_rune" checkout -f "$web_rev"
  fi
  # Same stack check as the desktop site above (follow-on first, then base-only files verified).
  if git -C "$local_rune" apply --reverse --check --ignore-space-change "$PWD/clients/rune/native/rune-focus-horizontal-reveal.patch" 2>/dev/null; then
    if ! git -C "$local_rune" apply --reverse --check --ignore-space-change \
        --exclude='crates/rune-runtime/src/runtime/scroll/reveal.rs' \
        --exclude='crates/rune/src/runtime/scroll/requests_tests.rs' \
        "$PWD/clients/rune/native/rune-focus-reveal-glide.patch" 2>/dev/null; then
      echo "rune.sh: focus reveal follow-on is applied but the base patch is missing or changed in crates/rune-el/src/runtime/scroll/reveal.rs / crates/rune-runtime/src/runtime/input/focus/keys.rs; refusing to build a partial stack. Reset $local_rune to the pinned rev and rebuild." >&2
      exit 1
    fi
    echo "focus reveal patches already applied (horizontal follow-on present, base-only files verified)"
  else
    git -C "$local_rune" apply --reverse --check --ignore-space-change "$PWD/clients/rune/native/rune-focus-reveal-glide.patch" 2>/dev/null || git -C "$local_rune" apply --ignore-space-change "$PWD/clients/rune/native/rune-focus-reveal-glide.patch"
    git -C "$local_rune" apply --ignore-space-change "$PWD/clients/rune/native/rune-focus-horizontal-reveal.patch"
  fi
  apply_rune_patch "$local_rune" rune-shared-backdrop || exit 1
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
