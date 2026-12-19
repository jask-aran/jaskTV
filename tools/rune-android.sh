#!/usr/bin/env bash
# Builds the Rune client (clients/rune) as an Android / Android TV APK, on Linux, without Gradle. Like tools/rune.sh,
# the client is built inside a Rune checkout (copied in as examples/jasktv) so it shares Rune's patches and profile.
# The player on Android is libmpv (clients/rune/src/mpv.rs loads it at run time), so the APK also carries libmpv,
# FFmpeg and libc++_shared from the dev.jdtech.mpv:libmpv AAR (the mpv-android build Findroid uses).
#
#   tools/rune-android.sh [--abi arm64-v8a|armeabi-v7a|x86_64] [--debug]
#
# Needs: ANDROID_HOME (platform, build-tools 35+, NDK), kotlinc, java, Rust with the Android target, unzip/zip.
# RUNE (Rune checkout, default .local/rune-android), RUNE_REV (revision to build; defaults to the Windows build revision), MPV_AAR (a local
# libmpv .aar; downloaded from Maven Central into .local/ when unset). The APK lands in .local/android/.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD
abi=arm64-v8a; profile=release; cargo_profile=(--release)
while [ $# -gt 0 ]; do
  case "$1" in
    --abi) abi=$2; shift ;;
    --abi=*) abi=${1#--abi=} ;;
    --debug) profile=debug; cargo_profile=() ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
case "$abi" in
  arm64-v8a) target=aarch64-linux-android; clang_prefix=aarch64-linux-android ;;
  armeabi-v7a) target=armv7-linux-androideabi; clang_prefix=armv7a-linux-androideabi ;;
  x86_64) target=x86_64-linux-android; clang_prefix=x86_64-linux-android ;;
  *) echo "unsupported ABI: $abi" >&2; exit 2 ;;
esac

rune=${RUNE:-$repo/.local/rune-android}
rune_rev=${RUNE_REV:-f2b66bcd8f27051660dc11547e3e9b281a5669c8}
if [ ! -d "$rune/.git" ]; then
  git clone https://github.com/anomalyco/rune "$rune"
  git -C "$rune" checkout "$rune_rev"
fi
if [ "$(git -C "$rune" rev-parse HEAD)" != "$(git -C "$rune" rev-parse "$rune_rev")" ]; then
  echo "Rune checkout is not at $rune_rev; choose the matching checkout or explicitly set RUNE_REV" >&2
  exit 1
fi
mkdir -p "$rune/examples/jasktv"
rsync -a --delete clients/rune/ "$rune/examples/jasktv/" --exclude target
for p in rune-dx12-p010 rune-bytes-recycler-peak; do
  git -C "$rune" apply --reverse --check "$repo/clients/rune/native/$p.patch" 2>/dev/null || git -C "$rune" apply "$repo/clients/rune/native/$p.patch"
done
sed -i "s|path = \"../../rust/core\"|path = \"$repo/rust/core\"|" "$rune/examples/jasktv/Cargo.toml"
grep -q '"examples/jasktv"' "$rune/Cargo.toml" || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' "$rune/Cargo.toml"

sdk=${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}
ndk=${ANDROID_NDK_HOME:-$(ls -1d "$sdk"/ndk/* | sort -V | tail -n 1)}
ndk_bin=$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
platform=$(ls -1d "$sdk"/platforms/android-* | sort -V | tail -n 1)
build_tools=$(ls -1d "$sdk"/build-tools/* | sort -V | tail -n 1)
min_api=26
cc=$ndk_bin/${clang_prefix}${min_api}-clang
[ -x "$cc" ] || { echo "no NDK clang at $cc" >&2; exit 1; }
target_env=${target//-/_}
export "CC_${target_env}=$cc" "AR_${target_env}=$ndk_bin/llvm-ar" "CXX_${target_env}=$cc++"
export "CARGO_TARGET_$(echo "$target_env" | tr '[:lower:]' '[:upper:]')_LINKER=$cc"

echo "Building jasktv ($target, $profile)..."
(cd "$rune" && cargo build --lib --target "$target" -p jasktv ${cargo_profile[@]+"${cargo_profile[@]}"})
so=$rune/target/$target/$profile/libjasktv_rune.so
python3 "$rune/scripts/check_android_so.py" --so "$so" --clang "$cc" --nm "$ndk_bin/llvm-nm" --readelf "$ndk_bin/llvm-readelf" --require-symbol JNI_OnLoad

# libmpv and what it loads, from the AAR's jni/<abi>/.
aar=${MPV_AAR:-$repo/.local/libmpv-1.1.0.aar}
[ -f "$aar" ] || curl -fL -o "$aar" https://repo1.maven.org/maven2/dev/jdtech/mpv/libmpv/1.1.0/libmpv-1.1.0.aar

out=$repo/.local/android/$abi
rm -rf "$out"; mkdir -p "$out/apk/lib/$abi" "$out/res" "$out/dex"
unzip -q -j -o "$aar" "jni/$abi/*.so" -d "$out/apk/lib/$abi"
rm -f "$out/apk/lib/$abi/libplayer.so" # mpv-android's own JNI glue; this app drives libmpv itself.
"$ndk_bin/llvm-strip" --strip-debug -o "$out/apk/lib/$abi/libjasktv_rune.so" "$so"

"$build_tools/aapt2" compile --dir clients/rune/android/res -o "$out/res/res.zip"
"$build_tools/aapt2" link -I "$platform/android.jar" --manifest clients/rune/android/AndroidManifest.xml \
  "$out/res/res.zip" -o "$out/unaligned.apk"
kotlinc -cp "$platform/android.jar" -jvm-target 11 -d "$out/classes.jar" "$rune"/crates/rune/android/src/main/java/dev/rune/*.kt \
  clients/rune/android/src/*.kt
unzip -l "$out/classes.jar" | grep app/jasktv/rune/JaskActivity.class >/dev/null || { echo "kotlinc did not build JaskActivity" >&2; exit 1; }
stdlib=$(dirname "$(dirname "$(readlink -f "$(command -v kotlinc)")")")/lib/kotlin-stdlib.jar
"$build_tools/d8" --lib "$platform/android.jar" --min-api $min_api --output "$out/dex" "$out/classes.jar" "$stdlib"
cp "$out"/dex/classes*.dex "$out/apk/"
# Native libraries stored, not deflated, so they load straight from the APK on 16 KiB page boundaries.
(cd "$out/apk" && zip -q "$out/unaligned.apk" classes*.dex && zip -q -0 "$out/unaligned.apk" lib/"$abi"/*.so)
"$build_tools/zipalign" -f -P 16 4 "$out/unaligned.apk" "$out/aligned.apk"
keystore=$repo/.local/rune-android-debug.keystore
[ -f "$keystore" ] || keytool -genkeypair -noprompt -keystore "$keystore" -storepass android -keypass android \
  -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=jaskTV Debug" >/dev/null
apk=$repo/.local/android/jasktv-rune-$abi.apk
"$build_tools/apksigner" sign --ks "$keystore" --ks-pass pass:android --key-pass pass:android --out "$apk" "$out/aligned.apk"
echo "Built $apk ($(du -h "$apk" | cut -f1)). Install: adb install -r $apk"
