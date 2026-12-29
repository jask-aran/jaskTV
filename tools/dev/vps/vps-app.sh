#!/usr/bin/env bash
# Sends the app and core as they are here and checks both the browser and the Windows build of them, on the VPS.
. "$(dirname "$(readlink -f "$0")")/../env.sh"
J=$ROOT; B=/home/claude/jasktv-build
rsync -a --delete --chown=claude:claude $J/rust/ $VPS:$B/src/rust/ --exclude target --exclude dist --exclude .cargo; rsync -a --delete --chown=claude:claude $J/clients/rune/ $VPS:$B/src/clients/rune/ --exclude target
ssh -o BatchMode=yes $VPS "cd $B; while systemctl is-active -q jasktv-win; do sleep 1; done; rm -f win.log check.log; printf 'cd $B; bash vps-run.sh check > check.log 2>&1; touch all.log; bash vps-win.sh > win.log 2>&1' > next.sh; systemd-run --quiet --collect --unit=jasktv-win --uid=claude --gid=claude -p WorkingDirectory=$B -p MemoryMax=9G -p CPUWeight=20 -p Nice=10 bash next.sh; for i in \$(seq 32); do sleep 3; grep -q '^exit' win.log 2>/dev/null && break; done; for l in check win; do echo \"== \$l\"; grep -E '^error|^warning: unused' -A9 \$l.log | head -100; grep -E '^exit' \$l.log; tail -1 \$l.log | cut -c1-140; done"
