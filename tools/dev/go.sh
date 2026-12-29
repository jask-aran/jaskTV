#!/usr/bin/env bash
# go.sh start <page> | shot <name> | menu x y | click x y | end   : the test copy on the left screen
. "$(dirname "$(readlink -f "$0")")/env.sh"
needs_windows; G="$WINW\\lib-go.ps1"; P=$WIN/trial.pid
r(){ timeout 40 $PS -NoProfile -ExecutionPolicy Bypass -File "$G" "$@" </dev/null | tr -d '\r'; }
id(){ tr -d '\r\n ' < $P; }
case $1 in seq) r -do seq -id $(id) -name "$2";; start) timeout 40 $PS -NoProfile -ExecutionPolicy Bypass -File "$G" -do start -start "$2" -w ${3:-1500} -h ${4:-950} </dev/null >/dev/null 2>&1;; shot) r -do shot -id $(id) -name "$2";; menu|click|move) r -do $1 -id $(id) -x $2 -y $3;; end) r -do end -id $(id);; esac
