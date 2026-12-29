#!/usr/bin/env bash
# relaunch.sh look | go : the user's own app. Allowed (2026-12-29) whenever nothing is playing in it or from it.
# look: a picture of its window (shots/lib/userapp.png) and how many files it is sending. go: ends it and starts it again.
. "$(dirname "$(readlink -f "$0")")/env.sh"
needs_windows; B="$WINW"
# Not a test copy of mine (go.sh), which runs from the same folder.
TRIAL=$(tr -dc 0-9 < $WIN/trial.pid 2>/dev/null); TRIAL=${TRIAL:-0}
ID=$(timeout 15 $PS -NoProfile -Command "(Get-Process jasktv-rune -ErrorAction SilentlyContinue | Where-Object { \$_.Path -eq '$B\jasktv-rune.exe' -and \$_.Id -ne $TRIAL } | Select-Object -First 1).Id" </dev/null | tr -d '\r\n ')
case $1 in
 look) echo "id ${ID:-none}"; [ -n "$ID" ] && timeout 25 $PS -NoProfile -ExecutionPolicy Bypass -File "$B\\lib-go.ps1" -do shot -id $ID -name userapp </dev/null | tr -d '\r';;
 go) timeout 25 $PS -NoProfile -Command "if ('$ID') { Stop-Process -Id ${ID:-0} -Force; Wait-Process -Id ${ID:-0} -Timeout 10 -ErrorAction SilentlyContinue }; Start-Process explorer.exe '$B\jasktv-rune.exe'; Start-Sleep 3; Get-Process jasktv-rune | ForEach-Object { \"\$(\$_.Id) \$(\$_.StartTime.ToString('HH:mm:ss')) \$(\$_.MainWindowTitle)\" }" </dev/null | tr -d '\r';;
esac
