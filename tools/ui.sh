#!/usr/bin/env bash
# One step from an edit to looking at it on a device: builds the perf debug app (app.jasktv.debug,
# -PjaskPerf), installs it, opens it on a destination and saves a screenshot.
#   tools/ui.sh [phone|tv-emu|phone-emu|<serial>] [movies|shows|live|library]
# Screenshot: .local/shots/ui-<device>-<destination>.png. Never targets the Fire TV unless its serial
# is passed explicitly (it is in daily use; install only when the user says it's free).
set -e
ROOT=$(git -C "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" rev-parse --show-toplevel)
ADB=/mnt/c/Users/jaska/AppData/Local/Android/Sdk/platform-tools/adb.exe
TARGET=${1:-phone}; DEST=${2:-movies}
case "$TARGET" in
  phone) SERIAL=$("$ADB" devices | tr -d '\r' | awk '/R5CY13T1GKJ/ && $2=="device" {print $1; exit}') ;;
  tv-emu) SERIAL=emulator-5554 ;;
  phone-emu) SERIAL=emulator-5556 ;;
  *) SERIAL=$TARGET ;;
esac
[ -n "$SERIAL" ] || { echo "ui: no '$TARGET' device connected" >&2; exit 1; }
"$ROOT/tools/winbuild.sh" :app:assembleDebug -PjaskPerf -q
"$ADB" -s "$SERIAL" install -r "$(wslpath -w "$ROOT/app/build/outputs/apk/debug/app-debug.apk")" | tr -d '\r' | tail -1
"$ADB" -s "$SERIAL" shell am start -S -n app.jasktv.debug/app.opentv.MainActivity --es jaskStart "$DEST" >/dev/null
sleep 4
mkdir -p "$ROOT/.local/shots"
OUT="$ROOT/.local/shots/ui-$TARGET-$DEST.png"
"$ADB" -s "$SERIAL" exec-out screencap -p > "$OUT"
echo "$OUT"
