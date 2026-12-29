# The Windows app itself (jasktv.exe + jasktv_rune.dll), built on the VPS with mingw from mingw/ and FFmpeg's headers from ffmpeg/.
cd /home/claude/jasktv-build; B=$PWD; T=x86_64-w64-mingw32; mkdir -p wbin
for t in gcc g++; do printf '#!/bin/bash\nexec %s/mingw/usr/bin/%s-%s-win32 "$@"\n' $B $T $t > wbin/$T-$t; done
for t in ar windres dlltool ld as ranlib nm objdump strip; do ln -sf $B/mingw/usr/bin/$T-$t wbin/$T-$t; done; chmod +x wbin/$T-gcc wbin/$T-g++
export CARGO_HOME=$B/cargo RUSTUP_HOME=$B/rustup PATH=$B/wbin:$B/cargo/bin:$PATH CARGO_BUILD_JOBS=4 CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0
export CC_x86_64_pc_windows_gnu=$T-gcc CXX_x86_64_pc_windows_gnu=$T-g++ AR_x86_64_pc_windows_gnu=$T-ar CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=$T-gcc FFMPEG_DIR=$B/ffmpeg
export LD_LIBRARY_PATH=$(echo $B/mingw/usr/lib/x86_64-linux-gnu) CARGO_PROFILE_RELEASE_OPT_LEVEL=3 CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C link-arg=-static-libgcc -C link-arg=-static-libstdc++"
t=$SECONDS; rsync -a --delete src/clients/rune/ rune/examples/jasktv/ && sed -i "s|path = \"../../rust/core\"|path = \"$B/src/rust/core\"|" rune/examples/jasktv/Cargo.toml
cd rune; cargo build --release -p jasktv --target x86_64-pc-windows-gnu --config profile.release.package.jasktv.codegen-units=16 --config profile.release.package.jasktv-core.codegen-units=16; c=$?
ls -la target/x86_64-pc-windows-gnu/release/*.{exe,dll} 2>/dev/null; df -h / | tail -1; echo "exit $c after $((SECONDS-t))s"
