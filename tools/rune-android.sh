#!/usr/bin/env bash
# Builds the Rune client (clients/rune) as an Android / Android TV APK, on Linux, without Gradle. Like tools/rune.sh,
# the client is built inside a Rune checkout (copied in as examples/jasktv) so it shares Rune's patches and profile.
# The player on Android is Media3 ExoPlayer (clients/rune/src/exo.rs + android/src/ExoHost.kt); the APK also
# carries libjasktv_rune.so, the Media3/OkHttp jars and ZXing.
#
#   tools/rune-android.sh [--abi arm64-v8a|armeabi-v7a|x86_64] [--debug] [--tooling]
# --tooling (or RUNE_TOOLING=1) compiles Rune's live-inspect tooling in (jasktv/tooling) and names the APK
# jasktv-rune-<abi>-tooling.apk; activate on device via `adb shell setprop debug.jasktv.inspect localabstract:rune-inspect`.
#
# Needs: ANDROID_HOME (platform, build-tools 35+, NDK), kotlinc, java, Rust with the Android target, unzip/zip.
# RUNE (Rune checkout, default .local/rune-android-6e57ad7), RUNE_REV (revision to build; defaults to the Windows build revision).
# The APK lands in .local/android/.
# Media3/ExoPlayer 1.5.0 for the Kotlin ExoPlayer host is cached in .local/media3-cache (Gradle cache first,
# then downloaded: androidx.* from Google Maven, the rest from Maven Central) and dexed into the APK.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD
# Android strings and the typed Strings helper, generated from clients/rune/i18n/android; a missing translation stops here.
python3 clients/rune/android/gen_strings.py
abi=arm64-v8a; profile=release; cargo_profile=(--release)
cargo_features=(); tooling_suffix=
if [ "${RUNE_TOOLING:-0}" = "1" ]; then cargo_features=(--features tooling); tooling_suffix=-tooling; fi
while [ $# -gt 0 ]; do
  case "$1" in
    --abi) abi=$2; shift ;;
    --abi=*) abi=${1#--abi=} ;;
    --debug) profile=debug; cargo_profile=() ;;
    --tooling) cargo_features=(--features tooling); tooling_suffix=-tooling ;;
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

rune=${RUNE:-$repo/.local/rune-android-6e57ad7}
rune_rev=${RUNE_REV:-6e57ad774e94b3409cd24ba138678b43e7e9ff5a}
if [ ! -d "$rune/.git" ]; then
  git clone https://github.com/anomalyco/rune "$rune"
  git -C "$rune" checkout "$rune_rev"
  cp clients/rune/native/rune.lock "$rune/Cargo.lock"
fi
if [ "$(git -C "$rune" rev-parse HEAD)" != "$(git -C "$rune" rev-parse "$rune_rev")" ]; then
  echo "Rune checkout is not at $rune_rev; choose the matching checkout or explicitly set RUNE_REV" >&2
  exit 1
fi
# The app's key for OpenSubtitles, which stays out of the source. Without it a build has no "Find more subtitles".
if [ -z "${JASKTV_OPENSUBTITLES_KEY:-}" ] && [ -f "$repo/.local/opensubtitles-key" ]; then JASKTV_OPENSUBTITLES_KEY=$(tr -d '[:space:]' < "$repo/.local/opensubtitles-key"); export JASKTV_OPENSUBTITLES_KEY; fi
mkdir -p "$rune/examples/jasktv"
rsync -a --delete clients/rune/ "$rune/examples/jasktv/" --exclude target
# Patches are applied idempotently via a per-patch content-hash marker
# (.jasktv-patches/applied/<name>.sha256): a matching marker skips without any check.
# The reverse-check heuristic alone breaks when a later patch overlaps an earlier
# patch's files (powervr-swapchain under present-bounded), and a mismatched marker
# is an error, never a silent skip.
marker_dir="$rune/.jasktv-patches/applied"
mkdir -p "$marker_dir"
for patch in "$repo"/clients/rune/native/*.patch; do
  p=$(basename "$patch" .patch)
  hash=$(sha256sum "$patch" | cut -d' ' -f1)
  marker="$marker_dir/$p.sha256"
  if [ -f "$marker" ]; then
    if [ "$(cat "$marker")" = "$hash" ]; then
      echo "[rune-android] patch already applied: $p"
      continue
    fi
    echo "[rune-android] patch $p changed since it was applied (marker hashes to $(cat "$marker"), current patch to $hash). Reset the Rune checkout at $rune to the pinned rev, delete $marker_dir, and rebuild so every patch re-applies in order." >&2
    exit 1
  fi
  if git -C "$rune" apply --reverse --check --ignore-space-change "$patch" 2>/dev/null; then
    printf '%s\n' "$hash" > "$marker"
    echo "[rune-android] patch already applied: $p"
  else
    git -C "$rune" apply --ignore-space-change "$patch"
    printf '%s\n' "$hash" > "$marker"
    echo "[rune-android] patch applied: $p"
  fi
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

echo "Building jasktv ($target, $profile$tooling_suffix)..."
(cd "$rune" && cargo build --lib --target "$target" -p jasktv ${cargo_profile[@]+"${cargo_profile[@]}"} ${cargo_features[@]+"${cargo_features[@]}"})
so=$rune/target/$target/$profile/libjasktv_rune.so
python3 "$rune/scripts/check_android_so.py" --so "$so" --clang "$cc" --nm "$ndk_bin/llvm-nm" --readelf "$ndk_bin/llvm-readelf" --require-symbol JNI_OnLoad

# ZXing core (QR decoding inside RuneQrScanner, dexed into the APK below).
zxing=${ZXING_JAR:-$repo/.local/zxing-core-3.5.3.jar}
[ -f "$zxing" ] || curl -fL -o "$zxing" https://repo1.maven.org/maven2/com/google/zxing/core/3.5.3/core-3.5.3.jar

out=$repo/.local/android/$abi
rm -rf "$out"; mkdir -p "$out/apk/lib/$abi" "$out/res" "$out/dex"
"$ndk_bin/llvm-strip" --strip-debug -o "$out/apk/lib/$abi/libjasktv_rune.so" "$so"

# Media3/ExoPlayer 1.5.0 (+ OkHttp data source) for the Kotlin ExoPlayer host. Same pinned set as
# tools/rune-android-win.ps1: the media3 artifacts the first app used (tag compose-final, gradle/libs.versions.toml
# media3=1.5.0, app/build.gradle.kts) plus their POM runtime transitives at the versions Media3 1.5.0
# asks for - not Gradle-upgraded versions. androidx.* is on Google Maven only (repo1.maven.org returns
# 404 for androidx.media3); OkHttp/Okio/Guava come from Maven Central.
# Deliberately NOT included: media3-session + androidx.media (unused; their colliding resource
# tables fail aapt2 link), com.google.guava:listenablefuture (the 9999 stub / 1.0 jar duplicates
# ListenableFuture, which guava-33.3.1-android.jar already carries - a d8 duplicate-class error), and
# lifecycle-runtime/lifecycle-common (androidx.core runtime transitives; the core classes media3 uses -
# NotificationCompat, ContextCompat, ViewCompat - do not need them, d8 may warn about them).
media3_cache=$repo/.local/media3-cache
mkdir -p "$media3_cache/x"
media_jars=(); media_res_dirs=()
resolve_dep() { # $1 = <group path>/<artifact>/<version>/<file>, $2 = maven base; result in dep_path
  local file=${1##*/} gdir="$HOME/.gradle/caches/modules-2/files-2.1/${1%/*}"
  dep_path=$media3_cache/$file
  [ -f "$dep_path" ] && return 0
  if [ -d "$gdir" ]; then
    local hit=
    hit=$(find "$gdir" -name "$file" -print -quit)
    if [ -n "$hit" ]; then echo "[rune-android] caching $file from Gradle cache $hit"; cp "$hit" "$dep_path"; return 0; fi
  fi
  echo "[rune-android] downloading $file from $2/$1"
  curl -fL -o "$dep_path" "$2/$1" || { echo "failed to download $file from $2/$1" >&2; exit 1; }
}
extract_aar() { # $1 = AAR path, $2 = AAR file name; appends classes.jar (+ res dir if any) to the media lists
  local dir=$media3_cache/x/${2%.aar}
  if [ ! -f "$dir/.ok" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    unzip -q -p "$1" classes.jar > "$dir/classes.jar" || { echo "no classes.jar in $1" >&2; exit 1; }
    unzip -q -o "$1" 'res/*' -d "$dir" || true # many AARs carry no res/
    touch "$dir/.ok"
  fi
  media_jars+=("$dir/classes.jar")
  if [ -d "$dir/res" ] && [ -n "$(find "$dir/res" -type f -print -quit)" ]; then media_res_dirs+=("$dir/res"); fi
}
google_maven=https://maven.google.com
central_maven=https://repo1.maven.org/maven2
for rel in \
  androidx/media3/media3-common/1.5.0/media3-common-1.5.0.aar \
  androidx/media3/media3-container/1.5.0/media3-container-1.5.0.aar \
  androidx/media3/media3-database/1.5.0/media3-database-1.5.0.aar \
  androidx/media3/media3-datasource/1.5.0/media3-datasource-1.5.0.aar \
  androidx/media3/media3-datasource-okhttp/1.5.0/media3-datasource-okhttp-1.5.0.aar \
  androidx/media3/media3-decoder/1.5.0/media3-decoder-1.5.0.aar \
  androidx/media3/media3-exoplayer/1.5.0/media3-exoplayer-1.5.0.aar \
  androidx/media3/media3-exoplayer-dash/1.5.0/media3-exoplayer-dash-1.5.0.aar \
  androidx/media3/media3-exoplayer-hls/1.5.0/media3-exoplayer-hls-1.5.0.aar \
  androidx/media3/media3-exoplayer-rtsp/1.5.0/media3-exoplayer-rtsp-1.5.0.aar \
  androidx/media3/media3-extractor/1.5.0/media3-extractor-1.5.0.aar \
  androidx/media3/media3-ui/1.5.0/media3-ui-1.5.0.aar \
  androidx/core/core/1.8.0/core-1.8.0.aar \
  androidx/recyclerview/recyclerview/1.3.0/recyclerview-1.3.0.aar \
  androidx/customview/customview/1.0.0/customview-1.0.0.aar \
  androidx/customview/customview-poolingcontainer/1.0.0/customview-poolingcontainer-1.0.0.aar \
  androidx/exifinterface/exifinterface/1.3.6/exifinterface-1.3.6.aar \
  androidx/annotation/annotation-experimental/1.3.1/annotation-experimental-1.3.1.aar \
  androidx/versionedparcelable/versionedparcelable/1.1.1/versionedparcelable-1.1.1.aar; do
  resolve_dep "$rel" "$google_maven"; extract_aar "$dep_path" "${rel##*/}"
done
for rel in \
  androidx/annotation/annotation-jvm/1.6.0/annotation-jvm-1.6.0.jar \
  androidx/collection/collection/1.2.0/collection-1.2.0.jar \
  androidx/concurrent/concurrent-futures/1.0.0/concurrent-futures-1.0.0.jar; do
  resolve_dep "$rel" "$google_maven"; media_jars+=("$dep_path")
done
for rel in \
  com/google/guava/guava/33.3.1-android/guava-33.3.1-android.jar \
  com/google/guava/failureaccess/1.0.2/failureaccess-1.0.2.jar \
  com/squareup/okhttp3/okhttp/4.12.0/okhttp-4.12.0.jar \
  com/squareup/okio/okio-jvm/3.6.0/okio-jvm-3.6.0.jar; do
  resolve_dep "$rel" "$central_maven"; media_jars+=("$dep_path")
done

"$build_tools/aapt2" compile --dir clients/rune/android/res -o "$out/res/res.zip"
lib_res_zips=(); lib_res_idx=0
for res_dir in ${media_res_dirs[@]+"${media_res_dirs[@]}"}; do
  lib_res_idx=$((lib_res_idx+1)); lib_zip=$out/res/media3-lib-$lib_res_idx.zip
  "$build_tools/aapt2" compile --dir "$res_dir" -o "$lib_zip"
  lib_res_zips+=("$lib_zip")
done
# Library manifests declare no components (package, minSdkVersion 21 - below this app's $min_api - and
# ACCESS_NETWORK_STATE, already in the app manifest), so there is no manifest merge; resources only.
# --extra-packages also generates R.java under each library package: AAR classes.jar files reference
# their own R$styleable/R$layout (PlayerView inflates media3-ui layouts), which would otherwise be missing.
rm -rf "$out/rgen"
mkdir -p "$out/rgen"
"$build_tools/aapt2" link -I "$platform/android.jar" --manifest clients/rune/android/AndroidManifest.xml \
  --java "$out/rgen" \
  --extra-packages androidx.core \
  --extra-packages androidx.media3.exoplayer \
  --extra-packages androidx.media3.ui \
  --extra-packages androidx.customview \
  --extra-packages androidx.recyclerview \
  ${lib_res_zips[@]+"${lib_res_zips[@]}"} "$out/res/res.zip" -o "$out/unaligned.apk"
command -v javac >/dev/null || { echo "javac not found on PATH (needed to compile the aapt2-generated R.java for Media3)" >&2; exit 1; }
command -v jar >/dev/null || { echo "jar not found on PATH (needed to package the aapt2-generated R classes for Media3)" >&2; exit 1; }
mapfile -t r_files < <(find "$out/rgen" -name 'R.java')
[ "${#r_files[@]}" -gt 0 ] || { echo "aapt2 link produced no R.java under $out/rgen" >&2; exit 1; }
rm -rf "$out/r-classes"
mkdir -p "$out/r-classes"
javac --release 8 -d "$out/r-classes" "${r_files[@]}" # --release 8 keeps the class files old enough for d8
jar cf "$out/r.jar" -C "$out/r-classes" .
media_jars+=("$out/r.jar")
media_cp=$(printf '%s:' "${media_jars[@]}"); media_cp=${media_cp%:}
kotlinc -cp "$platform/android.jar:$zxing:$media_cp" -jvm-target 11 -d "$out/classes.jar" "$rune"/crates/rune/android/src/main/java/dev/rune/*.kt \
  clients/rune/android/src/*.kt
unzip -l "$out/classes.jar" | grep app/jasktv/rune/JaskActivity.class >/dev/null || { echo "kotlinc did not build JaskActivity" >&2; exit 1; }
stdlib=$(dirname "$(dirname "$(readlink -f "$(command -v kotlinc)")")")/lib/kotlin-stdlib.jar
"$build_tools/d8" --lib "$platform/android.jar" --min-api $min_api --output "$out/dex" "$out/classes.jar" "$stdlib" "$zxing" "${media_jars[@]}"
cp "$out"/dex/classes*.dex "$out/apk/"
# Stored, not deflated, as the Windows build does: native libraries load straight from the APK on 16 KiB page boundaries, and
# a device that hasn't prepared the app's bytecode doesn't unpack all of it at every start (0.6 s on the Fire TV).
(cd "$out/apk" && zip -q -0 "$out/unaligned.apk" classes*.dex lib/"$abi"/*.so)
"$build_tools/zipalign" -f -P 16 4 "$out/unaligned.apk" "$out/aligned.apk"
keystore=$repo/.local/rune-android-debug.keystore
[ -f "$keystore" ] || keytool -genkeypair -noprompt -keystore "$keystore" -storepass android -keypass android \
  -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=jaskTV Debug" >/dev/null
apk=$repo/.local/android/jasktv-rune-$abi$tooling_suffix.apk
"$build_tools/apksigner" sign --ks "$keystore" --ks-pass pass:android --key-pass pass:android --out "$apk" "$out/aligned.apk"
echo "Built $apk ($(du -h "$apk" | cut -f1)). Install: adb install -r $apk"
