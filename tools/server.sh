#!/usr/bin/env bash
# The server loop: builds the jaskTV server for Windows, stages it beside the running server on this PC, and has it
# update itself through its dashboard (no administrator). Waits until it answers again. Nothing runs in WSL.
set -euo pipefail
cd "$(dirname "$0")/../rust"
win_target='C:\Users\jaska\jaskTV-build\jasktv-core-target'
win_src=/mnt/c/Users/jaska/jaskTV-build/jasktv-rust-src
core=/mnt/c/Users/jaska/jaskTV-build/core
mkdir -p "$win_src" && rsync -a --checksum --no-times --delete --exclude target --exclude dist Cargo.toml Cargo.lock engine core server tray vendor "$win_src/"
(cd /mnt/c && cmd.exe /c "cd /d $(wslpath -w "$win_src") && set CARGO_TARGET_DIR=$win_target&& %USERPROFILE%\.cargo\bin\cargo.exe build --release --quiet -p jasktv-server -p jasktv-tray")
cp "$(wslpath -u "$win_target")/release/jasktv-core.exe" "$core/jasktv-core-update.exe"
# The tray runs as you, so it's swapped directly: close it, replace it, start it again.
if ! cmp -s "$(wslpath -u "$win_target")/release/jasktv-tray.exe" "$core/jasktv-tray.exe"; then
  taskkill.exe /IM jasktv-tray.exe /F >/dev/null 2>&1 || true; sleep 1
  cp "$(wslpath -u "$win_target")/release/jasktv-tray.exe" "$core/jasktv-tray.exe"
  (cd "$core" && exec setsid cmd.exe /c start "" jasktv-tray.exe </dev/null >/dev/null 2>&1 &)
fi
before=$(stat -c %Y "$core/jasktv-core.exe")
# The access secret goes to curl on standard input, never on a command line.
auth() { python3 -c 'import json,sys; print("header = \"Authorization: Bearer " + json.load(open(sys.argv[1]))["access_secret"] + "\"")' "$core/jasktv-core-state.json"; }
auth | curl -s -f -K - -o /dev/null -X POST localhost:7000/admin/update --data '' || { echo "the server isn't answering on localhost:7000"; exit 1; }
for _ in $(seq 60); do
  sleep 1
  if [ "$(stat -c %Y "$core/jasktv-core.exe")" != "$before" ] && curl -sf localhost:7000/health >/dev/null; then
    echo "updated: $(curl -s localhost:7000/health)"; exit 0
  fi
done
echo "the server didn't come back within a minute: see $core/core.log"; exit 1
