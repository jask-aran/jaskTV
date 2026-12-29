#!/usr/bin/env bash
# both.sh: builds the phone's app and installs it, then the TV's and installs it if the TV is asleep and plays nothing
. "$(dirname "$(readlink -f "$0")")/env.sh"
cd $ROOT; A=$ADB; PH=$PHONE; T=$TV
game(){ gaming && { echo "game running, stopped"; exit; }; }
one(){ game; local f=.local/android/jasktv-rune-$1.apk was=$(stat -c %Y .local/android/jasktv-rune-$1.apk 2>/dev/null || echo 0); mkdir -p .local/android; tools/dev/apk.sh $1 | grep -E "exit|^error" -A4 | head -12; [ "$(stat -c %Y $f)" -gt $was ]; }
if one arm64-v8a; then
 $A -s $PH shell 'dumpsys media_session | grep -A12 app.jasktv.rune | grep -c "state=PlaybackState {state=3"' </dev/null | tr -d '\r' | grep -q '^0' && $A -s $PH install -r "$(winpath $PWD/.local/android/jasktv-rune-arm64-v8a.apk)" </dev/null | tail -1 || echo "phone: not installed, it is playing or away"; echo "PHONE DONE $(date +%H:%M)"; fi
if one armeabi-v7a; then
 $A -s $T shell 'dumpsys power 2>/dev/null | grep -m1 mWakefulness=; dumpsys media_session | grep -c "state=PlaybackState {state=3"' </dev/null | tr -d ' \r\n' | grep -q "mWakefulness=Asleep0" && $A -s $T install -r "$(winpath $PWD/.local/android/jasktv-rune-armeabi-v7a.apk)" </dev/null | tail -1 || echo "TV: not installed, it is awake or playing"; bash tools/dev/tvdark.sh new 1; echo "TV DONE $(date +%H:%M)"; fi
