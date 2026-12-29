cd /home/claude/jasktv-build; export CARGO_HOME=$PWD/cargo RUSTUP_HOME=$PWD/rustup PATH=$PWD/cargo/bin:$PATH CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
t=$SECONDS; cd src/rust; cargo test --target-dir /home/claude/jasktv-build/core-target -p jasktv-core -p jasktv-engine --lib; echo "exit $? after $((SECONDS-t))s"
