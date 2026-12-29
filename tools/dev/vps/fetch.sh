#!/usr/bin/env bash
# Brings the app the VPS built into site/app.
. "$(dirname "$(readlink -f "$0")")/../env.sh"
set -euo pipefail; cd $ROOT; t=.local/vps-build/built; mkdir -p $t
rsync -a --delete --bwlimit=6000 -z $VPS:/home/claude/jasktv-build/rune/target/jasktv-demo/ $t/
python3 tools/rune-web-fix.py $t; grep -q scene_open $t/app.js; rsync -a --delete --exclude '.*' --exclude '*.d.ts' $t/ site/app/; echo "site/app is the VPS's build of $(date -r $t/app_bg.wasm '+%H:%M')"
