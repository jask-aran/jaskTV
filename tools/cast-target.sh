#!/usr/bin/env bash
# Builds tools/cast-target (a TV that takes a cast, for trying jaskTV's casting without a Chromecast) on Windows, with the JDK
# and SDK that tools/winbuild.sh uses. `tools/cast-target.sh <adb serial>` installs and opens it there too.
set -euo pipefail
cd "$(dirname "$0")/.."
W=/mnt/c/Users/jaska/jaskTV-build; D='C:\Users\jaska\jaskTV-build'; A=/mnt/c/Users/jaska/AppData/Local/Android/Sdk/platform-tools/adb.exe
mkdir -p $W/cast-target; rsync -a --delete --exclude build --exclude .gradle --exclude .kotlin --exclude local.properties tools/cast-target/ $W/cast-target/
echo 'sdk.dir=C\:\\Users\\jaska\\AppData\\Local\\Android\\Sdk' > $W/cast-target/local.properties
printf '@echo off\r\nset "JAVA_HOME=%s\\toolchain\\jdk-21.0.13+9"\r\nset "ANDROID_USER_HOME=%s\\android-home\\.android"\r\ncall "%s\\tree\\gradlew.bat" -p "%s\\cast-target" assembleRelease --max-workers=4 -q\r\n' "$D" "$D" "$D" "$D" > $W/cast-target.bat
(cd /mnt/c && cmd.exe /c "$D\\cast-target.bat" </dev/null 2>&1 | tr -d '\r'; exit ${PIPESTATUS[0]})
apk=$W/cast-target/build/outputs/apk/release/cast-target-release.apk; ls -la $apk
if [ -n "${1:-}" ]; then
  $A -s "$1" install -r "$(wslpath -w $apk)" | tr -d '\r'
  $A -s "$1" shell am start -n app.jasktv.cast/app.jasktv.casttarget.Main | tr -d '\r'
fi
