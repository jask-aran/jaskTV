#!/usr/bin/env bash
. "$(dirname "$(readlink -f "$0")")/env.sh"
needs_windows; cd $ROOT
gaming && { echo gaming; exit 1; }
QUICK=1 TAIL=60 tools/rune.sh > .local/startup/build.log 2>&1; echo "desktop exit $?" >> .local/startup/pc.log; tail -1 .local/startup/pc.log; grep -E "^error|^warning: unused" -A7 .local/startup/build.log | head -60
