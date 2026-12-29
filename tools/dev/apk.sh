#!/usr/bin/env bash
# apk.sh <abi>: Windows APK build, below-normal priority
. "$(dirname "$(readlink -f "$0")")/env.sh"
L=$LOGS/apk-$1.log; cd $ROOT
if [ -z "$ONWIN" ]; then tools/rune-android.sh --abi "$1" > $L 2>&1; echo "apk $1 exit $?"; grep -aE "^error|FAILED" -A6 $L | head -40 | cut -c1-200; exit; fi
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "[System.Diagnostics.Process]::GetCurrentProcess().PriorityClass='BelowNormal'; & '$(wslpath -w $ROOT/tools/rune-android-win.ps1)' -Abi $1 ${QUICK:+-Quick} -Repo '$(wslpath -w $ROOT)'; exit \$LASTEXITCODE" 2>&1 | tr -d '\r' > $L; echo "apk $1 exit ${PIPESTATUS[0]}"; grep -aE '^error|Fail|rune-android-win:|FAILED' -A6 $L | head -40 | cut -c1-200; tail -3 $L | cut -c1-200
