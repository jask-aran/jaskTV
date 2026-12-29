#!/usr/bin/env bash
# waits.sh phone|tv [clear]: how long a title's page and a film's first picture took, from the app's own log. `clear` first, then
# somebody uses the app as always (this sends no keys and plays nothing), then without `clear` for the times. On a computer the
# same lines are in the app's log: waits.sh <file>.
. "$(dirname "$(readlink -f "$0")")/env.sh"
case $1 in phone) S=$PHONE;; tv) S=$TV;; *) S=; [ -f "$1" ] || { sed -n 2,4p "$0"; exit 1; };; esac
[ "$2" = clear ] && { $ADB -s "$S" logcat -c </dev/null && echo "cleared: open a few titles, play one, then run this again without clear"; exit; }
if [ -n "$S" ]; then $ADB -s "$S" logcat -d </dev/null; else cat "$1"; fi | tr -d '\r' | python3 -c '
import re, statistics, sys
got = {}
for line in sys.stdin:
    if m := re.search(r"jasktv: (title page|first picture) (\d+) ms after .*\((.*)\)", line): got.setdefault(f"{m[1]}, {m[3]}", []).append(int(m[2]))
for k, v in sorted(got.items()): print(f"{k:34} {len(v):3} times  middle {statistics.median(v):6.0f} ms  worst {max(v):6} ms")
if not got: print("nothing yet: no title was opened and nothing played since the log was cleared")'
