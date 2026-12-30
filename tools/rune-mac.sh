#!/usr/bin/env bash
# Builds the Mac app (clients/rune, Apple Silicon) on macOS: .local/mac/zedTV.app and zedTV-mac.zip.
# Runs on macOS with bash 3.2 and BSD tools. Needs: rustup (Rust 1.99.1), git, and Homebrew's mpv and dylibbundler.
#
#   tools/rune-mac.sh      MPV_DIR=/opt/homebrew (where lib/libmpv.dylib is) is the default
#
# The OpenSubtitles key is optional: JASKTV_OPENSUBTITLES_KEY, else .local/opensubtitles-key if there is one.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD
rev=$(sed -n 's/^rune_rev=${RUNE_REV:-\(.*\)}$/\1/p' tools/rune.sh)
[ -n "$rev" ] || { echo "no pinned revision found in tools/rune.sh" >&2; exit 1; }
export MPV_DIR=${MPV_DIR:-/opt/homebrew}
[ -f "$MPV_DIR/lib/libmpv.dylib" ] || { echo "no libmpv.dylib in $MPV_DIR/lib (brew install mpv)" >&2; exit 1; }
if [ -z "${JASKTV_OPENSUBTITLES_KEY:-}" ] && [ -f .local/opensubtitles-key ]; then JASKTV_OPENSUBTITLES_KEY=$(tr -d '[:space:]' < .local/opensubtitles-key); export JASKTV_OPENSUBTITLES_KEY; fi

# The pinned Rune with every patch of clients/rune/native, in name order.
rune=${RUNE_DIR:-$repo/.local/rune-mac}
[ -d "$rune/.git" ] || { mkdir -p "$(dirname "$rune")"; git clone -q --no-checkout "${RUNE_FROM:-https://github.com/anomalyco/rune}" "$rune"; }
(
  cd "$rune"
  git checkout -q -f "$rev"; git clean -fdq crates
  for p in "$repo"/clients/rune/native/*.patch; do
    git apply --ignore-space-change "$p" || { echo "$(basename "$p") doesn't apply" >&2; exit 1; }
  done
)
mkdir -p "$rune/examples/jasktv"
rsync -a --delete --exclude target "$repo/clients/rune/" "$rune/examples/jasktv/"
sed -i.bak "s|path = \"../../rust/core\"|path = \"$repo/rust/core\"|" "$rune/examples/jasktv/Cargo.toml"; rm -f "$rune/examples/jasktv/Cargo.toml.bak"
grep -q '"examples/jasktv"' "$rune/Cargo.toml" || sed -i.bak 's|    "examples/hello",|    "examples/hello",\
    "examples/jasktv",|' "$rune/Cargo.toml"
rm -f "$rune/Cargo.toml.bak"
cp clients/rune/native/rune.lock "$rune/Cargo.lock"

target=aarch64-apple-darwin
rustup target list --installed 2>/dev/null | grep -qx "$target" || rustup target add "$target" || true
(cd "$rune" && cargo build --release -p jasktv --target "$target")
built=$rune/target/$target/release
[ -x "$built/jasktv" ] || { echo "cargo built no jasktv in $built" >&2; exit 1; }

# zedTV.app
out=$repo/.local/mac; app=$out/zedTV.app
rm -rf "$out"; mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$built/jasktv" "$app/Contents/MacOS/zedTV"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>zedTV</string>
  <key>CFBundleDisplayName</key><string>zedTV</string>
  <key>CFBundleIdentifier</key><string>app.jasktv.mac</string>
  <key>CFBundleExecutable</key><string>zedTV</string>
  <key>CFBundleIconFile</key><string>zedTV</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$(sed -n 's/^version = "\(.*\)"/\1/p' clients/rune/Cargo.toml | head -1)</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.entertainment</string>
</dict></plist>
PLIST
# The icon: site/icon.png at every size an .icns holds (enlarged where it is smaller; it is the only picture of it here).
set_dir=$out/zedTV.iconset; mkdir -p "$set_dir"
for s in 16 32 128 256 512; do
  sips -z $s $s site/icon.png --out "$set_dir/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) site/icon.png --out "$set_dir/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$set_dir" -o "$app/Contents/Resources/zedTV.icns"; rm -rf "$set_dir"

# libmpv and every dylib it needs, beside the program, with the paths in them pointed there.
dylibbundler -od -b -x "$app/Contents/MacOS/zedTV" -d "$app/Contents/Frameworks" -p @executable_path/../Frameworks/ -s "$MPV_DIR/lib" >/dev/null
codesign --force --deep -s - "$app"
ditto -c -k --sequesterRsrc --keepParent "$app" "$out/zedTV-mac.zip"
echo "Built $app and $out/zedTV-mac.zip ($(du -h "$out/zedTV-mac.zip" | cut -f1)). Ad hoc signed: open it with right-click, Open."
