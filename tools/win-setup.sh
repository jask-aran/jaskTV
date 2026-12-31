#!/usr/bin/env bash
# The Windows app as people get it, from what tools/rune-win-linux.sh built: zedTV-Setup.exe, and zedTV-windows.zip with the same
# files, which the installed app updates itself from. Needs makensis (nix shell nixpkgs#nsis) and zip.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$PWD/.local/windows; ff=${FFMPEG_DIR:-$PWD/.local/ffmpeg-win}
v=$(sed -n 's/^version = "\(.*\)"/\1/p' clients/rune/Cargo.toml | head -1)
rm -rf "$out/zedTV" "$out"/zedTV-*; mkdir -p "$out/zedTV"
cp "$out/jasktv-rune.exe" "$out/zedTV/zedTV.exe"; cp "$out/jasktv-rune.dll" "$out/zedTV/zedTV.dll"
for d in avformat-62 avcodec-62 avutil-60 swresample-6 avfilter-11 swscale-9; do cp "$ff/bin/$d.dll" "$out/zedTV/"; done
(cd "$out" && zip -qr zedTV-windows.zip zedTV)
# 1.2.0-dev.3 as the four numbers Windows wants.
n=${v%%-*}; case $v in *-dev.*) n=$n.${v##*.} ;; *) n=$n.0 ;; esac
makensis -V2 -WX "-DVERSION=$v" "-DNUMBERS=$n" "-DOUT=$out/zedTV-Setup.exe" "-DFILES=$out/zedTV" "-DICON=$PWD/clients/rune/assets/jasktv.ico" tools/installer.nsi
echo "Built $out/zedTV-Setup.exe ($(du -h "$out/zedTV-Setup.exe" | cut -f1)) and zedTV-windows.zip, version $v"
