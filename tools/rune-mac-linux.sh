#!/usr/bin/env bash
# Builds the Mac app (clients/rune, Apple Silicon) on Linux, no Mac: .local/mac-linux/zedTV.app and zedTV-mac.zip.
# tools/rune-mac.sh is the same build on macOS. Here Zig is the C compiler and linker for aarch64-apple-darwin, Apple's
# SDK (the stubs of its frameworks) comes from nixpkgs' apple-sdk, libmpv and what it needs are Homebrew's official arm64
# bottles (sha256 checked), and Linux stand-ins do the Mac-only steps: llvm's install-name-tool and otool instead of
# dylibbundler, libicns and ImageMagick instead of iconutil and sips, rcodesign instead of codesign, zip instead of ditto.
# Everything is fetched into nix's store or under .local/mac-linux; nothing is installed.
#
#   tools/rune-mac-linux.sh      QUICK=1 compiles the app and core in pieces, for a trial
#
# The OpenSubtitles key is optional: JASKTV_OPENSUBTITLES_KEY, else .local/opensubtitles-key if there is one.
# Nobody has opened the result on a Mac: tools/mac/verify.py is what it is checked with here.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD; target=aarch64-apple-darwin; out=$repo/.local/mac-linux; rune=$repo/.local/rune-mac-linux
if [ -z "${JASKTV_OPENSUBTITLES_KEY:-}" ] && [ -f .local/opensubtitles-key ]; then JASKTV_OPENSUBTITLES_KEY=$(tr -d '[:space:]' < .local/opensubtitles-key); export JASKTV_OPENSUBTITLES_KEY; fi
mkdir -p "$out" "$repo/.local"
nb() { nix build --no-link --print-out-paths "$@"; }

# Tools, from nix's store.
zig=$(nb nixpkgs#zig); zigbuild=$(nb nixpkgs#cargo-zigbuild); lld=$(nb nixpkgs#llvmPackages.lld); llvm=$(nb nixpkgs#llvmPackages.llvm)/bin
rcodesign=$(nb nixpkgs#rcodesign)/bin/rcodesign; icns=$(nb nixpkgs#libicns)/bin/png2icns; magick=$(nb nixpkgs#imagemagick)/bin/magick
# Apple's SDK for macOS 15.5 (frameworks as .tbd stubs): substituted from cache.nixos.org, not built.
sdkpkg=$(nb --system aarch64-darwin nixpkgs#legacyPackages.aarch64-darwin.apple-sdk_15)
export SDKROOT=$sdkpkg/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk
[ -d "$SDKROOT/System/Library/Frameworks/AppKit.framework" ] || { echo "no AppKit stubs in $SDKROOT" >&2; exit 1; }

# libmpv and what it needs: Homebrew's arm64 bottles for the oldest macOS offered (BOTTLE=arm64_sequoia, macOS 15).
export MPV_DIR=${MPV_DIR:-$out/brew}
[ -f "$MPV_DIR/lib/libmpv.dylib" ] || LLVM_OTOOL=$llvm/llvm-otool python3 -I tools/mac/brew-fetch.py "$out/brew" mpv
[ -f "$MPV_DIR/lib/libmpv.dylib" ] || { echo "no libmpv.dylib in $MPV_DIR/lib" >&2; exit 1; }
# The oldest macOS libmpv (and so the app) runs on: the highest minimum of the dylibs it is bundled with.
minos=$("$llvm/llvm-otool" -l "$(readlink -f "$MPV_DIR/lib/libmpv.dylib")" | sed -n 's/^ *minos //p' | head -1)
export MACOSX_DEPLOYMENT_TARGET=$minos

# A Rune checkout of its own, made again when a patch changes.
want=$(cat clients/rune/native/*.patch | sha256sum | cut -d' ' -f1)
if [ "$want" != "$(cat "$rune/.git/jasktv-patches" 2>/dev/null || true)" ]; then
  tools/dev/rune-src.sh "$rune"
  echo "$want" > "$rune/.git/jasktv-patches"
fi
cp clients/rune/native/rune.lock "$rune/Cargo.lock"
rsync -a --delete --exclude target clients/rune/ "$rune/examples/jasktv/"
sed -i "s|path = \"../../rust/core\"|path = \"$repo/rust/core\"|" "$rune/examples/jasktv/Cargo.toml"

# The linker is LLVM's ld64.lld (rustc calls it by the name ld.sh, so it passes ld's own arguments). Zig as the linker would not
# take them ("unknown clang option: -platform_version"); Zig compiles the C code (ring, sqlite) through cargo-zigbuild.
wrap=$out/tools; mkdir -p "$wrap"
# nixpkgs' SDK leaves out libiconv's stub (it ships libiconv itself, for builds on a Mac), and macOS has /usr/lib/libiconv.2.dylib.
# A stub of our own: the public symbols of Apple's libiconv-115 (what nixpkgs builds from Apple's source), same install name.
stubs=$out/stubs; mkdir -p "$stubs"
cat > "$stubs/libiconv.tbd" <<TBD
--- !tapi-tbd
tbd-version:     4
targets:         [ arm64-macos ]
install-name:    '/usr/lib/libiconv.2.dylib'
current-version: 7
compatibility-version: 7
exports:
  - targets:         [ arm64-macos ]
    symbols:         [ _iconv, _iconv_canonicalize, _iconv_close, _iconv_open, _iconv_open_into, _iconvctl, _iconvlist,
                       _libiconv_set_relocation_prefix ]
...
TBD
cat > "$wrap/ld.sh" <<EOF
#!/usr/bin/env bash
exec $lld/bin/ld64.lld -syslibroot $SDKROOT -F $SDKROOT/System/Library/Frameworks -L $stubs -L $SDKROOT/usr/lib "\$@"
EOF
chmod +x "$wrap/ld.sh"
rustup target list --installed --toolchain 1.99.1 | grep -qx $target || rustup target add $target --toolchain 1.99.1

quick=(); [ -n "${QUICK:-}" ] && quick=(--config profile.release.package.jasktv.codegen-units=16 --config profile.release.package.jasktv-core.codegen-units=16)
export PATH=$zig/bin:$zigbuild/bin:$PATH CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="-C linker=$wrap/ld.sh"
(cd "$rune" && flock "$repo/.local/build.lock" nice cargo +1.99.1 zigbuild --release -j 4 -p jasktv --target $target ${quick[@]+"${quick[@]}"})
built=$rune/target/$target/release
[ -x "$built/jasktv" ] || { echo "cargo built no jasktv in $built" >&2; exit 1; }

# zedTV.app (the same layout and Info.plist as tools/rune-mac.sh, with the minimum macOS from the libraries).
app=$out/zedTV.app
rm -rf "$app" "$out/zedTV-mac.zip" "$out/zedTV.iconset"; mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$app/Contents/Frameworks"
cp "$built/jasktv" "$app/Contents/MacOS/zedTV"
cat > "$app/Contents/Info.plist" <<PLIST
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
  <key>LSMinimumSystemVersion</key><string>$minos</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.entertainment</string>
</dict></plist>
PLIST
# The icon: site/icon.png enlarged to the sizes png2icns writes (it is the only picture of it here).
set_dir=$out/zedTV.iconset; mkdir -p "$set_dir"; pngs=()
for s in 16 32 128 256 512; do "$magick" site/icon.png -filter Lanczos -resize ${s}x${s} "$set_dir/$s.png"; pngs+=("$set_dir/$s.png"); done
"$icns" "$app/Contents/Resources/zedTV.icns" "${pngs[@]}" >/dev/null; rm -rf "$set_dir"

# libmpv and every dylib it needs, beside the program, with the paths in them pointed there.
python3 -I tools/mac/bundle.py "$app" "$MPV_DIR" "$llvm"
# arm64 Macs refuse code with a broken signature, and changing the paths broke them: every dylib again, the app last.
for f in "$app"/Contents/Frameworks/*.dylib; do "$rcodesign" sign "$f" >/dev/null 2>&1 || { echo "cannot sign $f" >&2; exit 1; }; done
"$rcodesign" sign "$app" >/dev/null 2>&1 || { echo "cannot sign $app" >&2; exit 1; }
(cd "$out" && zip -qry zedTV-mac.zip zedTV.app)
python3 -I tools/mac/verify.py "$app" "$SDKROOT" "$llvm" "$rcodesign" "$stubs"
echo "Built $app and $out/zedTV-mac.zip ($(du -h "$out/zedTV-mac.zip" | cut -f1)), for macOS $minos or newer, Apple Silicon. Ad hoc signed: open it with right-click, Open."
