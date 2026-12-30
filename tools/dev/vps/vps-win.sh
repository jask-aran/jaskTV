cd /home/claude/jasktv-build; export CARGO_HOME=$PWD/cargo RUSTUP_HOME=$PWD/rustup PATH=$PWD/cargo/bin:$PATH CARGO_BUILD_JOBS=4 CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never CARGO_PROFILE_DEV_DEBUG=0
while [ ! -f all.log ]; do sleep 2; done
t=$SECONDS
if [ ! -x zig/zig ]; then mkdir -p zig && curl -fsSL https://ziglang.org/download/0.13.0/zig-linux-x86_64-0.13.0.tar.xz | tar xJ -C zig --strip-components=1 || exit 1; fi
printf '#!/bin/bash\na=(); for x in "$@"; do case "$x" in --target=*) ;; *) a+=("$x");; esac; done\nexec /home/claude/jasktv-build/zig/zig cc -target x86_64-windows-gnu "${a[@]}"\n' > zig/wcc; printf '#!/bin/bash\nexec /home/claude/jasktv-build/zig/zig ar "$@"\n' > zig/war; chmod +x zig/wcc zig/war
export CC_x86_64_pc_windows_gnu=$PWD/zig/wcc AR_x86_64_pc_windows_gnu=$PWD/zig/war CXX_x86_64_pc_windows_gnu=$PWD/zig/wcc
rustup target add x86_64-pc-windows-gnu
rsync -a --delete src/clients/rune/ rune/examples/jasktv/ && sed -i "s|path = \"../../rust/core\"|path = \"$PWD/src/rust/core\"|" rune/examples/jasktv/Cargo.toml
# Type checking only: the player's C part and the icon are left out.
printf 'fn main() { let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()); rune_i18n::codegen::generate_with(std::path::Path::new("i18n"), &out, rune_i18n::codegen::Options::new().with_icu(true).with_later(false)).unwrap(); println!("cargo::rustc-check-cfg=cfg(engine)"); println!("cargo::rustc-check-cfg=cfg(linked)"); println!("cargo:rustc-cfg=engine"); println!("cargo:rustc-cfg=linked"); }\n' > rune/examples/jasktv/build.rs
cd rune; cargo check -p jasktv --lib --target x86_64-pc-windows-gnu && cargo check -p jasktv --lib --profile test --target x86_64-pc-windows-gnu; echo "exit $? after $((SECONDS-t))s"
