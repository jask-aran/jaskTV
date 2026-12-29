#!/usr/bin/env bash
# tvdark.sh <label> <runs>: Fire TV with its screen off: start times up to the core's first answer (nothing is drawn in the dark), memory 45 s in, CPU at rest.
# No keys, no playback; stops when the TV wakes or plays.
. "$(dirname "$(readlink -f "$0")")/env.sh"
A=$ADB; T=$TV; P=app.jasktv.rune; D=$LOGS/tv
s(){ timeout 20 $A -s $T shell "$1" 2>/dev/null </dev/null | tr -d '\r'; }
dark(){ s 'dumpsys power 2>/dev/null | grep -m1 mWakefulness=; dumpsys media_session | grep -c "state=PlaybackState {state=3"' | tr -d ' \n' | grep -q "mWakefulness=Asleep0" || { echo "STOP: the TV is awake or playing"; exit 1; }; }
for i in $(seq $2); do dark; s "am force-stop $P; sleep 1; logcat -c; am start -n $P/.JaskActivity" >/dev/null; sleep 44; dark
 pid=$(s "pidof $P"); s "logcat -d --pid=$pid" > $D/$1-$i.log; s "dumpsys meminfo $P" > $D/mem-$1-$i.txt
 echo "$1 $i $(grep -ho 'main [0-9].*' $D/$1-$i.log | head -1 | cut -c1-110) | crash lines $(grep -ciE 'FATAL|panicked' $D/$1-$i.log)"
 echo "   $(awk '/Native Heap  /{n=$3} /^ *TOTAL  /{t=$2} /Graphics:/{g=$2} /TOTAL PSS/{t=$3} END{printf "native heap %.0f MB, whole app %.0f MB, graphics %.0f MB",n/1024,t/1024,g/1024}' $D/mem-$1-$i.txt)"
 a=$(s "cat /proc/$pid/stat" | awk '{print $14+$15}'); sleep 8; b=$(s "cat /proc/$pid/stat" | awk '{print $14+$15}'); echo "   8 s at rest: $(( (b-a)*10 )) ms of CPU"; done
s "am force-stop $P"; echo DONE
