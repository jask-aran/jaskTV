#!/usr/bin/env bash
# apptests.sh: the app's own tests as a computer, a phone and a TV
. "$(dirname "$(readlink -f "$0")")/env.sh"
cd $ROOT/.local/rune-src && rsync -a --delete --exclude target --exclude Cargo.toml --exclude Cargo.lock $ROOT/clients/rune/ examples/jasktv/ && export CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0; L=$LOGS
cargo +1.99.1 test -p jasktv --lib --no-run > $L/t-build.log 2>&1 || { grep -E "^error" -A6 $L/t-build.log | head -20; echo "ALL DONE build failed"; exit 1; }
t(){ env $2 cargo +1.99.1 test -p jasktv --lib > $L/t-$1.log 2>&1; echo "$1 exit $?"; }
t pc A=1 & t phone JASKTV_PHONE=1 & t tv JASKTV_TV=1 & wait
grep -E "test result|^test .*FAILED|panicked at" $L/t-pc.log $L/t-phone.log $L/t-tv.log | sed 's|.*/t-||' | cut -c1-170; echo ALL DONE
