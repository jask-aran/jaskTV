#!/usr/bin/env bash
# Builds the Linux app (clients/rune): .local/linux/zedTV-linux.AppImage, one file with libmpv and what it needs inside.
# It runs on systems with a glibc as new as the one it is built on, or newer, so releases are built on Ubuntu 22.04 (release.yml).
#
#   tools/rune-linux.sh      needs libmpv-dev, libxkbcommon-x11-0 and libxcb-xkb1, and Rust 1.99.1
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
# These work together with parts of the system that aren't in here (the keyboard's X11 half, the graphics card's drivers), and an
# older one of ours beside those crashes at a key or finds no driver. So they are the system's, and ours only where it has none.
mkdir -p "$app/apprun-hooks"; leave=()
libs=/usr/lib/x86_64-linux-gnu
own() { # folder, then its libraries: the first says whether the system has them
  local to=$app/usr/own/$1 l; shift; mkdir -p "$to"
  for l in "$@"; do cp -L "$libs/$l" "$to/"; leave+=(--exclude-library "$l"); done
}
own xkb libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1
own va libva.so.2 libva-drm.so.2 libva-x11.so.2 libva-wayland.so.2
own vulkan libvulkan.so.1
cat > "$app/apprun-hooks/system.sh" <<'HOOK'
here=${APPDIR:-$this_dir}
has() { for d in /usr/lib/x86_64-linux-gnu /lib/x86_64-linux-gnu /usr/lib64 /lib64 /usr/lib /lib; do [ -e "$d/$1" ] && return 0; done; return 1; }
for l in xkb:libxkbcommon.so.0 xkb:libxkbcommon-x11.so.0 va:libva.so.2 vulkan:libvulkan.so.1; do
  has "${l#*:}" || case ":${LD_LIBRARY_PATH:-}:" in *":$here/usr/own/${l%%:*}:"*) ;; *) export LD_LIBRARY_PATH="$here/usr/own/${l%%:*}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ;; esac
done
# Each system keeps its video decoder's drivers elsewhere, which matters to our libva only.
has libva.so.2 || export LIBVA_DRIVERS_PATH="${LIBVA_DRIVERS_PATH:-/usr/lib/x86_64-linux-gnu/dri:/usr/lib64/dri-nonfree:/usr/lib64/dri-freeworld:/usr/lib64/dri:/usr/lib/dri}"
HOOK
export APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 LDAI_OUTPUT=$out/zedTV-linux.AppImage
(cd "$out" && ./linuxdeploy-x86_64.AppImage --appdir "$app" --executable "$app/usr/bin/zedTV" --desktop-file app.jasktv.desktop --icon-file app.jasktv.png "${leave[@]}" --output appimage)
[ -s "$out/zedTV-linux.AppImage" ] || { echo "no AppImage was made" >&2; exit 1; }
for l in "$app"/usr/own/*/*; do [ ! -e "$app/usr/lib/${l##*/}" ] || { echo "${l##*/} was packed as ours" >&2; exit 1; }; done
missing=$(find "$app/usr" -type f \( -name '*.so*' -o -name zedTV \) -exec ldd {} + 2>/dev/null | grep 'not found' | sort -u || true)
[ -z "$missing" ] || { echo "it needs what isn't there:"; echo "$missing"; exit 1; } >&2
# The same app as a package that Ubuntu, Debian and Mint install with a double click. An installed one updates itself from it.
pkg=$out/deb; rm -rf "$pkg" "$out/zedTV-linux.deb"; mkdir -p "$pkg/DEBIAN" "$pkg/opt" "$pkg/usr/bin" "$pkg/usr/share/applications" "$pkg/usr/share/icons/hicolor/256x256/apps"
cp -a "$app" "$pkg/opt/zedTV"
printf '#!/bin/sh\nexec /opt/zedTV/AppRun "$@"\n' > "$pkg/usr/bin/zedtv"; chmod 755 "$pkg/usr/bin/zedtv"
sed 's/^Exec=.*/Exec=zedtv %u/' "$out/app.jasktv.desktop" > "$pkg/usr/share/applications/app.jasktv.desktop"
cp "$out/app.jasktv.png" "$pkg/usr/share/icons/hicolor/256x256/apps/"
v=$(sed -n 's/^version = "\(.*\)"/\1/p' clients/rune/Cargo.toml | head -1)
# A dev version comes before its own: "~" sorts that way in a package.
printf 'Package: zedtv\nVersion: %s\nArchitecture: amd64\nMaintainer: zedTV <https://zedtv.jask-aran.com>\nInstalled-Size: %s\nDepends: libc6 (>= 2.35)\nSection: video\nPriority: optional\nHomepage: https://zedtv.jask-aran.com\nDescription: Movies, shows and live TV\n' "${v/-/\~}" "$(du -sk "$pkg/opt" | cut -f1)" > "$pkg/DEBIAN/control"
chmod -R u+rwX,go+rX,go-w "$pkg"
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$out/zedTV-linux.deb" >/dev/null
echo "Built $out/zedTV-linux.AppImage and zedTV-linux.deb ($(du -h "$out/zedTV-linux.AppImage" | cut -f1)), for glibc $(ldd --version | sed -n '1s/.* //p') or newer."
