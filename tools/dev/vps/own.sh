#!/usr/bin/env bash
# own.sh [test filter]: checks and tests jaskTV's torrent engine on the VPS.
. "$(dirname "$(readlink -f "$0")")/../env.sh"
B=/home/claude/jasktv-build; rsync -a --delete --chown=claude:claude $ROOT/rust/ $VPS:$B/src-next/rust/ --exclude target --exclude dist --exclude .cargo
ssh -o BatchMode=yes $VPS "cd $B; rm -f own.log; cat > vps-own.sh <<'X'
cd /home/claude/jasktv-build; export CARGO_HOME=\$PWD/cargo RUSTUP_HOME=\$PWD/rustup PATH=\$PWD/cargo/bin:\$PATH CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_OPT_LEVEL=2 RUST_BACKTRACE=1
cd src-next/rust; t=\$SECONDS; timeout 90 cargo test -p jasktv-torrent --target-dir /home/claude/jasktv-build/own-target -- --nocapture $1; echo \"exit \$? after \$((SECONDS-t))s\"
X
systemd-run --quiet --collect --unit=jasktv-own --uid=claude --gid=claude -p WorkingDirectory=$B -p MemoryMax=3G -p CPUWeight=20 -p Nice=10 -p StandardOutput=file:$B/own.log -p StandardError=file:$B/own.log bash vps-own.sh; for i in \$(seq 100); do grep -qs '^exit' own.log && break; sleep 1; done; grep -E '^(error|warning)' -A9 own.log | grep -v 'tiny_http' | head -${2:-130}; sed -n '/Running/,\$p' own.log | cut -c1-220 | head -70; tail -1 own.log"
