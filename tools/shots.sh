#!/usr/bin/env bash
# Draws app screens to PNG without a device or window:
#   tools/shots.sh [filter,…]        Android (TV, phone, tablet) e.g. tools/shots.sh mytv-tv,browse
#   tools/shots.sh desktop [filter]  Windows desktop app, with the data in jaskTV-build\desktop-home
# Builds and runs on Windows (tools/winbuild.sh). PNGs land in app/build/shots/<screen>-<device>.png
# and desktop/build/shots/desktop-<screen>.png. Android screens are the fixture composables listed in
# app/src/test/java/app/opentv/shots/ShotList.kt.
set -e
ROOT=$(git -C "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" rev-parse --show-toplevel)
WIN=/mnt/c/Users/jaska/jaskTV-build
if [ "$1" = desktop ]; then
  rm -rf "$ROOT/desktop/build/shots" "$WIN/tree/desktop/build/shots"
  "$ROOT/tools/winbuild.sh" :desktop:shots -Pshots="${2:-}" -PjasktvHome='C:\Users\jaska\jaskTV-build\desktop-home' -q
  ls -d "$ROOT"/desktop/build/shots/*
else
  rm -rf "$ROOT/app/build/shots" "$WIN/tree/app/build/shots"
  "$ROOT/tools/winbuild.sh" :app:testDebugUnitTest --tests 'app.opentv.shots.Shots' -Pshots="${1:-}" -q
  ls -d "$ROOT"/app/build/shots/*
fi
