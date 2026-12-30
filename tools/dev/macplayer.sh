#!/usr/bin/env bash
# macplayer.sh: the Mac app's player (mac.rs, libmpv) played for real on Linux, with a made-up film from a made-up provider.
# What it can't show: a Mac's own video decoder, sound and window. Uses the checkout and the build of apptests.sh.
. "$(dirname "$(readlink -f "$0")")/env.sh"
film=$ROOT/.local/macplayer.mkv
[ -f "$film" ] || ffmpeg -v error -f lavfi -i testsrc2=s=1280x720:r=24:d=40 -f lavfi -i sine=d=40 -c:v libx264 -preset ultrafast -c:a aac "$film"
exec 9> $ROOT/.local/build.lock; flock 9
cd $ROOT/.local/rune-src && rsync -a --delete --exclude target --exclude Cargo.toml --exclude Cargo.lock $ROOT/clients/rune/ examples/jasktv/ && touch examples/jasktv/src/lib.rs
grep -q '^mpv = ' examples/jasktv/Cargo.toml || sed -i 's/^demo = \[\]$/&\nmpv = []/' examples/jasktv/Cargo.toml
export MPV_DIR=$(nix build --no-link --print-out-paths 'nixpkgs#mpv-unwrapped^out') CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 JASKTV_TEST_FILM=$film
export LD_LIBRARY_PATH=$MPV_DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
cargo +1.99.1 --config "$DEV/test-profile.toml" test -p jasktv --lib --features mpv mac::tests -- --nocapture > $LOGS/t-macplayer.log 2>&1; e=$?
grep -E "^error|^MAC|panicked|test result|: at " -A5 $LOGS/t-macplayer.log | head -60 | cut -c1-200; exit $e
