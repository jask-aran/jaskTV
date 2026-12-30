#!/usr/bin/env bash
# version.sh 1.1.0: writes the app's version where it's kept. Android only takes a higher versionCode as an update, so that goes up by one.
set -euo pipefail
cd "$(dirname "$0")/../.."; v=${1:?a version}; m=clients/rune/android/AndroidManifest.xml
n=$(sed -n 's/.*android:versionCode="\([0-9]*\)".*/\1/p' $m)
sed -i "0,/^version = \".*\"/s//version = \"$v\"/" clients/rune/Cargo.toml
sed -i "s/android:versionCode=\"$n\"/android:versionCode=\"$((n+1))\"/; s/android:versionName=\"[^\"]*\"/android:versionName=\"$v\"/" $m
sed -i "/^name = \"jasktv\"$/{n;s/^version = \".*\"/version = \"$v\"/}" clients/rune/native/rune.lock
