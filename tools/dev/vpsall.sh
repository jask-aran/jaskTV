#!/usr/bin/env bash
. "$(dirname "$(readlink -f "$0")")/env.sh"
cd $ROOT; B=/home/claude/jasktv-build; H=$VPS
rsync -a --delete --chown=claude:claude --exclude target --exclude dist --exclude .cargo -e 'ssh -o BatchMode=yes' rust/ $H:$B/src/rust/ && rsync -a --delete --chown=claude:claude --exclude target -e 'ssh -o BatchMode=yes' clients/rune/ $H:$B/src/clients/rune/ && ssh -o BatchMode=yes $H bash -s < tools/dev/vps/both.sh 2>&1 | tail -900
