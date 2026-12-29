#!/usr/bin/env bash
# looks.sh "<name>|pc,phone or tv|<JASKTV_START>[|WxH]" ...: opens a test copy on each page in turn and photographs it (shots/lib/<name>.png)
. "$(dirname "$(readlink -f "$0")")/env.sh"
J=$WIN; T=$ROOT/tools/dev
for x in "$@"; do IFS='|' read name layout page size <<<"$x"; rm -f $J/trial.at; unset JASKTV_PHONE JASKTV_TV WSLENV
 case $layout in phone) export JASKTV_PHONE=1 WSLENV=JASKTV_PHONE; W="520 1126";; tv) export JASKTV_TV=1 WSLENV=JASKTV_TV; W="960 540";; *) W="1400 860";; esac
 [ -n "$size" ] && W="${size%x*} ${size#*x}"
 (bash $T/go.sh start "$page" $W &); for i in $(seq 24); do [ -s $J/trial.at ] && break; sleep 0.4; done; sleep 2.6; bash $T/go.sh shot $name >/dev/null; bash $T/go.sh end >/dev/null; done
