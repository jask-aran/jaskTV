B=/home/claude/jasktv-build; cd $B; rm -f win.log check.log core.log linux.log
find /tmp -maxdepth 1 -name "jasktv-*" -mmin +20 -exec rm -rf {} + 2>/dev/null
r() { systemd-run --quiet --collect --uid=claude --gid=claude -p WorkingDirectory=$B -p MemoryMax=5G -p LimitNOFILE=16384 -p CPUWeight=20 -p Nice=10 "$@"; }
r --unit=jasktv-win bash -c 'bash vps-run.sh check > check.log 2>&1; touch all.log; bash vps-run.sh linux > linux.log 2>&1; bash vps-win.sh > win.log 2>&1'; r --unit=jasktv-core -p StandardOutput=file:$B/core.log -p StandardError=file:$B/core.log bash vps-core.sh
for i in $(seq 100); do sleep 3; grep -q '^exit' win.log 2>/dev/null && grep -q '^exit' core.log && break; done
for l in check linux win core; do echo "== $l"; grep -E '^error' -A12 $l.log | head -60; grep -E 'test result|FAILED|panicked|^exit' -A3 $l.log | tail -40; done
