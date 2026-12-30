#!/usr/bin/env bash
# vps-run.sh check | build [web-build flags]: compiles in this folder, and stops before the disk is full.
cd /home/claude/jasktv-build
export CARGO_HOME=$PWD/cargo RUSTUP_HOME=$PWD/rustup PATH=$PWD/cargo/bin:$PATH CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never CARGO_PROFILE_DEV_DEBUG=0
( while sleep 5; do [ "$(df --output=avail -m / | tail -1)" -lt 700 ] && { echo "STOPPED: disk nearly full"; pkill -u claude -x cargo; pkill -u claude -x rustc; exit; }; done ) & guard=$!
trap 'kill $guard 2>/dev/null' EXIT
rsync -a --delete src/clients/rune/ rune/examples/jasktv/ && sed -i "s|path = \"../../rust/core\"|path = \"$PWD/src/rust/core\"|" rune/examples/jasktv/Cargo.toml
cd rune; mode=$1; shift; t=$SECONDS
if [ "$mode" = linux ]; then cargo check -p jasktv --lib --features mpv --profile test "$@"
elif [ "$mode" = check ]; then cargo check -p jasktv --lib --target wasm32-unknown-unknown --features demo "$@"
else scripts/web-build.sh jasktv --no-html --features demo --out "$PWD/target/jasktv-demo" "$@"; fi
c=$?; echo "exit $c after $((SECONDS-t))s"; df -h / | tail -1; du -sh target | cut -f1; exit $c
