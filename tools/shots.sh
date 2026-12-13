#!/usr/bin/env bash
# Render the TV screens to PNG on the JVM (no emulator). Output: app/build/outputs/roborazzi/*.png
# Usage: tools/shots.sh [extra gradle args]   e.g. tools/shots.sh --tests '*TvScreenshotTest.moviesHome'
set -euo pipefail
cd "$(dirname "$0")/.."
./gradlew :app:recordRoborazziDebug --console=plain "$@"
ls -la app/build/outputs/roborazzi/
