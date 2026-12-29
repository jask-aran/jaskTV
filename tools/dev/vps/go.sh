#!/usr/bin/env bash
# Sends the app's code as it is here, checks it and, if that passes, builds it.
. "$(dirname "$(readlink -f "$0")")/../env.sh"
S=$ROOT/tools/dev/vps; cd $ROOT
[ -n "${STAGED:-}" ] || rsync -a --delete --chown=claude:claude clients/rune/ $VPS:/home/claude/jasktv-build/src/clients/rune/ --exclude target || exit 1
bash $S/vps.sh check check > $S/check.out 2>&1; if ! grep -q "^exit 0" $S/check.out; then grep -A14 "^error" $S/check.out | cut -c1-200 | head -120; exit 1; fi
echo "check passed: $(grep '^exit' $S/check.out)"; [ "${1:-}" = only ] && exit 0
bash $S/vps.sh build build --size > $S/build.out 2>&1; tail -30 $S/build.out | cut -c1-200
grep -q "^exit 0" $S/build.out || ssh -o BatchMode=yes $VPS 'grep -q "^exit 0" /home/claude/jasktv-build/build.log' || { echo "THE BUILD DID NOT RUN OR FAILED"; exit 1; }
