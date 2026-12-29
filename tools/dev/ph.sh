#!/usr/bin/env bash
# ph.sh "<step>; ...": drives the phone while it is unlocked and shows jaskTV or its home screen. tap x,y (of the 540-wide picture) | key N | text T | sleep S | shot name
. "$(dirname "$(readlink -f "$0")")/env.sh"
A=$ADB; P=$PHONE; S=$ROOT/.local/shots
IFS=';' read -ra all <<<"$1"
for s in "${all[@]}"; do read -r what a <<<"$s"
 f=$($A -s $P shell 'dumpsys window 2>/dev/null | grep -m1 mCurrentFocus' </dev/null | tr -d '\r'); case "$f" in *jasktv*|*launcher*) ;; *) echo "stopped, something else is in front: ${f##* }"; exit 1;; esac
 case $what in
  tap) x=${a%,*}; y=${a#*,}; $A -s $P shell input tap $((x*1440/540)) $((y*1440/540)) </dev/null;;
  swipe) read -r x1 y1 x2 y2 <<<"${a//,/ }"; $A -s $P shell input swipe $((x1*8/3)) $((y1*8/3)) $((x2*8/3)) $((y2*8/3)) 300 </dev/null;;
  key) $A -s $P shell input keyevent $a </dev/null;; text) $A -s $P shell input text "$a" </dev/null;; sleep) sleep $a;;
  shot) $A -s $P exec-out screencap -p </dev/null > $S/$a.full.png; python3 -c "
from PIL import Image; i=Image.open('$S/$a.full.png').convert('RGB'); i.resize((540,round(i.height*540/i.width))).save('$S/$a.png')"; rm $S/$a.full.png;;
 esac; done
