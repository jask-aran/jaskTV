#!/usr/bin/env bash
# lay.sh phone|tv <page> "<steps>": a test copy in that layout on the left screen, driven by go.sh steps; pictures in shots/lib
. "$(dirname "$(readlink -f "$0")")/env.sh"
J=$WIN; T=$ROOT/tools/dev; rm -f $J/trial.at
if [ $1 = phone ]; then export JASKTV_PHONE=1; V=JASKTV_PHONE; W="520 1126"; else export JASKTV_TV=1; V=JASKTV_TV; W="960 540"; fi
(WSLENV=$V bash $T/go.sh start $2 $W &); for i in $(seq 20); do [ -s $J/trial.at ] && break; sleep 0.5; done; sleep 1.5; cat $J/trial.at
bash $T/go.sh seq "$3"; bash $T/go.sh end
