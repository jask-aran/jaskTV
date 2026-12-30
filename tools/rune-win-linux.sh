#!/usr/bin/env bash
# Builds the Windows app (clients/rune) on Linux with mingw: .local/windows/jasktv-rune.exe and jasktv-rune.dll.
# The usual build is tools/rune.sh, on Windows with Microsoft's compiler; this one is another compiler, so try it there
# before anyone relies on it. It can't put off loading FFmpeg's DLLs (build.rs does that for MSVC only).
#
#   tools/rune-win-linux.sh      QUICK=1 compiles the app and core in pieces, for a trial
#
# Needs nix (the compiler is fetched into its store, nothing is installed), rustup, and FFmpeg's headers and import
# libraries in .local/ffmpeg-win (or FFMPEG_DIR): include/ and lib/ of BtbN's n8.1 win64-gpl-shared build.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD; target=x86_64-pc-windows-gnu; t=x86_64-w64-mingw32; rune=$repo/.local/rune-win-6e57ad7
# The app's key for OpenSubtitles, which stays out of the source. Without it a build has no "Find more subtitles".
if [ -z "${JASKTV_OPENSUBTITLES_KEY:-}" ] && [ -f .local/opensubtitles-key ]; then JASKTV_OPENSUBTITLES_KEY=$(tr -d '[:space:]' < .local/opensubtitles-key); export JASKTV_OPENSUBTITLES_KEY; fi
export FFMPEG_DIR=${FFMPEG_DIR:-$repo/.local/ffmpeg-win}
[ -f "$FFMPEG_DIR/lib/libavcodec.dll.a" ] || { echo "no FFmpeg for Windows in $FFMPEG_DIR" >&2; exit 1; }

# A checkout of its own, made again when a patch changes.
want=$(cat clients/rune/native/*.patch | sha256sum | cut -d' ' -f1)
if [ "$want" != "$(cat "$rune/.git/jasktv-patches" 2>/dev/null || true)" ]; then
  tools/dev/rune-src.sh "$rune"
  [ -f .local/rune.lock ] && cp .local/rune.lock "$rune/Cargo.lock"
  echo "$want" > "$rune/.git/jasktv-patches"
fi
rsync -a --delete --exclude target clients/rune/ "$rune/examples/jasktv/"
sed -i "s|path = \"../../rust/core\"|path = \"$repo/rust/core\"|" "$rune/examples/jasktv/Cargo.toml"

rustup target list --installed | grep -qx $target || rustup target add $target
pkg=nixpkgs#pkgsCross.mingw-msvcrt-x86_64
cc=$(nix build --no-link --print-out-paths "$pkg.stdenv.cc^out")
pthreads=$(nix build --no-link --print-out-paths "$pkg.windows.pthreads^out")
mcf=$(nix build --no-link --print-out-paths "$pkg.windows.mcfgthreads^out")
# Only the static halves, so the app needs no compiler DLL beside it.
libs=$rune/target/static-libs; rm -rf "$libs"; mkdir -p "$libs"
ln -s "$pthreads"/lib/lib{pthread,winpthread}.a "$mcf"/lib/libmcfgthread.a "$libs/"

export PATH=$cc/bin:$PATH CARGO_PROFILE_RELEASE_OPT_LEVEL=3
export CC_x86_64_pc_windows_gnu=$t-gcc CXX_x86_64_pc_windows_gnu=$t-g++ AR_x86_64_pc_windows_gnu=$t-ar
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=$t-gcc
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=$libs -C link-arg=-static-libgcc -C link-arg=-static-libstdc++"
quick=(); [ -n "${QUICK:-}" ] && quick=(--config profile.release.package.jasktv.codegen-units=16 --config profile.release.package.jasktv-core.codegen-units=16)
(cd "$rune" && cargo build --release -p jasktv --target $target ${quick[@]+"${quick[@]}"})

built=$rune/target/$target/release; out=$repo/.local/windows; mkdir -p "$out"
# What it asks Windows for: a DLL of the compiler's here would stop it from starting.
needs=$($t-objdump -p "$built/jasktv.exe" "$built/jasktv_rune.dll" | sed -n 's/.*DLL Name: //p' | sort -u)
if grep -iE '^lib(gcc|stdc|winpthread|mcfgthread)' <<<"$needs"; then echo "the app needs the DLLs above, which Windows doesn't have" >&2; exit 1; fi
cp "$built/jasktv.exe" "$out/jasktv-rune.exe"; cp "$built/jasktv_rune.dll" "$out/jasktv-rune.dll"
echo "Built $out/jasktv-rune.exe and jasktv-rune.dll ($(du -h "$out/jasktv-rune.dll" | cut -f1)). FFmpeg's DLLs go beside them."
