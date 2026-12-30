#!/usr/bin/env bash
# apptests.sh: the app's own tests as a computer, a phone and a TV; with a player engine (mpv) where nix has one, as
# much of the playing isn't built without
. "$(dirname "$(readlink -f "$0")")/env.sh"
# One build at a time, and never someone else's: worktrees sharing this target folder look up to date to each other, so the
# crates' first files are marked as changed.
exec 9> $ROOT/.local/build.lock; flock 9
cd $ROOT/.local/rune-src && rsync -a --delete --exclude target --exclude Cargo.toml --exclude Cargo.lock $ROOT/clients/rune/ examples/jasktv/ && sed "s|path = \"../../rust/core\"|path = \"$ROOT/rust/core\"|" $ROOT/clients/rune/Cargo.toml > examples/jasktv/Cargo.toml && touch examples/jasktv/build.rs examples/jasktv/src/lib.rs $ROOT/rust/{core,engine,torrent}/src/lib.rs && export CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0; L=$LOGS
# What the tests rely on: a day that begins at midnight UTC, and a film for the player.
export TZ=UTC; film=$ROOT/.local/macplayer.mkv
[ -f "$film" ] || ffmpeg -v error -f lavfi -i testsrc2=s=1280x720:r=24:d=40 -f lavfi -i sine=d=40 -c:v libx264 -preset ultrafast -c:a aac "$film"
export JASKTV_TEST_FILM=$film
# `bare`: without an engine, where some tests play on a stand-in for one.
F=(); if [ "${1:-}" != bare ] && command -v nix > /dev/null; then export MPV_DIR=$(nix build --no-link --print-out-paths 'nixpkgs#mpv-unwrapped^out'); F=(--features mpv); export LD_LIBRARY_PATH=$MPV_DIR/lib; fi
cargo +1.99.1 --config "$DEV/test-profile.toml" test -p jasktv --lib "${F[@]}" --no-run > $L/t-build.log 2>&1 || { grep -E "^error" -A6 $L/t-build.log | head -20; echo "ALL DONE build failed"; exit 1; }
t(){ env $2 cargo +1.99.1 --config "$DEV/test-profile.toml" test -p jasktv --lib "${F[@]}" > $L/t-$1.log 2>&1; echo "$1 exit $?"; }
t pc A=1 & t phone JASKTV_PHONE=1 & t tv JASKTV_TV=1 & wait
grep -E "test result|^test .*FAILED|panicked at" $L/t-pc.log $L/t-phone.log $L/t-tv.log | sed 's|.*/t-||' | cut -c1-170; echo ALL DONE
