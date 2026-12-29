#!/usr/bin/env bash
# Everything for the jaskTV website build, in this one folder: delete it and nothing is left.
set -euo pipefail
cd /home/claude/jasktv-build
export CARGO_HOME=$PWD/cargo RUSTUP_HOME=$PWD/rustup PATH=$PWD/cargo/bin:$PATH
mkdir -p src && tar xzf src.tgz -C src
( curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain 1.99.1 -t wasm32-unknown-unknown > rustup.log 2>&1; echo "rust: $(rustc --version)" ) &
r=$!
( mkdir -p rune && cd rune && git init -q . && git fetch -q --depth 1 https://github.com/anomalyco/rune 6e57ad774e94b3409cd24ba138678b43e7e9ff5a && git checkout -q FETCH_HEAD
  for p in ../src/clients/rune/native/*.patch; do git apply --ignore-space-change "$p"; done; echo "rune: $(git rev-parse --short HEAD) with $(ls ../src/clients/rune/native/*.patch | wc -l) patches" ) &
g=$!
v=$(python3 -c 'import tomllib;print(next(p["version"] for p in tomllib.load(open("rune.lock","rb"))["package"] if p["name"]=="wasm-bindgen"))')
mkdir -p cargo/bin; curl -sSfL "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$v/wasm-bindgen-$v-x86_64-unknown-linux-musl.tar.gz" | tar xz -C cargo/bin --strip-components=1; wasm-bindgen --version
wait $r; wait $g
sed -i '/targets\|components/d' rune/rust-toolchain.toml
mkdir -p rune/examples/jasktv && rsync -a --delete src/clients/rune/ rune/examples/jasktv/
sed -i "s|path = \"../../rust/core\"|path = \"$PWD/src/rust/core\"|" rune/examples/jasktv/Cargo.toml
grep -q '"examples/jasktv"' rune/Cargo.toml || sed -i 's|    "examples/hello",|    "examples/hello",\n    "examples/jasktv",|' rune/Cargo.toml
cp rune.lock rune/Cargo.lock
du -sh . | cut -f1; df -h / | tail -1
