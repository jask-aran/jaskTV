#!/usr/bin/env bash
# Builds the Linux app (clients/rune): .local/linux/zedTV-linux.AppImage, one file with libmpv and what it needs inside.
# It runs on systems with a glibc as new as the one it is built on, or newer, so releases are built on Ubuntu 22.04 (release.yml).
#
#   tools/rune-linux.sh      needs libmpv-dev, and Rust 1.99.1
#
# The OpenSubtitles key is optional: JASKTV_OPENSUBTITLES_KEY, else .local/opensubtitles-key if there is one.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD; out=$repo/.local/linux; rune=$repo/.local/rune-linux
if [ -z "${JASKTV_OPENSUBTITLES_KEY:-}" ] && [ -f .local/opensubtitles-key ]; then JASKTV_OPENSUBTITLES_KEY=$(tr -d '[:space:]' < .local/opensubtitles-key); export JASKTV_OPENSUBTITLES_KEY; fi
mkdir -p "$out"

# What packs it, checked against what it was when it was chosen.
tool() {
  [ -f "$out/$1" ] || curl -fsSL --retry 5 --retry-all-errors -o "$out/$1" "$2"
  echo "$3  $out/$1" | sha256sum -c --quiet - || { rm -f "$out/$1"; echo "$1 isn't the file it was" >&2; exit 1; }
  chmod +x "$out/$1"
}
D=https://github.com/linuxdeploy
tool linuxdeploy-x86_64.AppImage $D/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d

# A Rune checkout of its own, made again when a patch changes.
want=$(cat clients/rune/native/*.patch | sha256sum | cut -d' ' -f1)
if [ "$want" != "$(cat "$rune/.git/jasktv-patches" 2>/dev/null || true)" ]; then
  tools/dev/rune-src.sh "$rune"
  echo "$want" > "$rune/.git/jasktv-patches"
fi
cp clients/rune/native/rune.lock "$rune/Cargo.lock"
rsync -a --delete --exclude target clients/rune/ "$rune/examples/jasktv/"
sed -i "s|path = \"../../rust/core\"|path = \"$repo/rust/core\"|" "$rune/examples/jasktv/Cargo.toml"
quick=(); [ -n "${QUICK:-}" ] && quick=(--config profile.release.package.jasktv.codegen-units=16 --config profile.release.package.jasktv-core.codegen-units=16)
(cd "$rune" && flock "$repo/.local/build.lock" nice cargo +1.99.1 build --release -j 4 -p jasktv --bin jasktv --features mpv ${quick[@]+"${quick[@]}"})

app=$out/AppDir; rm -rf "$app" "$out"/zedTV*.AppImage; mkdir -p "$app/usr/bin"
cp "$rune/target/release/jasktv" "$app/usr/bin/zedTV"
cp clients/rune/assets/icon-256.png "$out/app.jasktv.png"
printf '[Desktop Entry]\nType=Application\nName=zedTV\nComment=Movies, shows and live TV\nExec=zedTV\nIcon=app.jasktv\nStartupWMClass=app.jasktv\nCategories=AudioVideo;Video;Player;TV;\n' > "$out/app.jasktv.desktop"
# The graphics card's video decoder is the system's own, and each keeps it elsewhere.
mkdir -p "$app/apprun-hooks"
echo 'export LIBVA_DRIVERS_PATH="${LIBVA_DRIVERS_PATH:-/usr/lib/x86_64-linux-gnu/dri:/usr/lib64/dri-nonfree:/usr/lib64/dri-freeworld:/usr/lib64/dri:/usr/lib/dri:/run/opengl-driver/lib/dri}"' > "$app/apprun-hooks/video.sh"
export APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 LDAI_OUTPUT=$out/zedTV-linux.AppImage
(cd "$out" && ./linuxdeploy-x86_64.AppImage --appdir "$app" --executable "$app/usr/bin/zedTV" --desktop-file app.jasktv.desktop --icon-file app.jasktv.png --output appimage)
[ -s "$out/zedTV-linux.AppImage" ] || { echo "no AppImage was made" >&2; exit 1; }
missing=$(find "$app/usr" -type f \( -name '*.so*' -o -name zedTV \) -exec ldd {} + 2>/dev/null | grep 'not found' | sort -u || true)
[ -z "$missing" ] || { echo "it needs what isn't there:"; echo "$missing"; exit 1; } >&2
echo "Built $out/zedTV-linux.AppImage ($(du -h "$out/zedTV-linux.AppImage" | cut -f1)), for glibc $(ldd --version | sed -n '1s/.* //p') or newer."
