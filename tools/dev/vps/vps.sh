#!/usr/bin/env bash
# vps.sh <name> <vps-run args>: runs it there with its memory capped, log in <name>.log
. "$(dirname "$(readlink -f "$0")")/../env.sh"
n=$1; shift; ssh -o BatchMode=yes -o ServerAliveInterval=20 $VPS "cd /home/claude/jasktv-build && while systemctl is-active -q jasktv-$n || systemctl list-units --all --plain --no-legend jasktv-$n.service | grep -q .; do sleep 1; done; rm -f $n.log && systemd-run --quiet --wait --collect --unit=jasktv-$n --uid=claude --gid=claude -p WorkingDirectory=/home/claude/jasktv-build -p MemoryMax=9G -p CPUWeight=20 -p Nice=10 -p StandardOutput=append:/home/claude/jasktv-build/$n.log -p StandardError=append:/home/claude/jasktv-build/$n.log bash vps-run.sh $*; grep -E '^(error|warning: unused)' -A9 $n.log | head -${LINES_MAX:-150}; tail -4 $n.log"
