#!/usr/bin/env bash
# The account's own builds, for its own devices (the Canary channel, clients/rune/src/updates.rs), given out as they are made:
# builds what is committed on main and puts it where this computer gives it out. Nothing of it goes to GitHub.
#   tools/canary.sh                    for Windows, Android phones and the Fire TV
#   tools/canary.sh windows            only that one (also: phone, tv); the others keep the build they have
#   tools/canary.sh --test ...         runs the app's tests first, for when that hasn't been done
# Where they go is CANARY_DIR (default /srv/zedtv-nightly); the list is signed with .local/canary.key, which the account's
# settings hold as well.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."; repo=$PWD; to=${CANARY_DIR:-/srv/zedtv-nightly}; src=$to/src; key=$repo/.local/canary.key
set +u; [ -r /etc/set-environment ] && . /etc/set-environment; set -u
test=; [ "${1:-}" = --test ] && { test=1; shift; }
[ $# -gt 0 ] || set -- windows phone tv
[ -s "$key" ] || { (umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$key"); }
mkdir -p "$to/www"; commit=$(git rev-parse main)
# A copy of what is committed, so that what is being worked on meanwhile isn't in it. The checkouts and keys are the project's.
[ -d "$src/.git" ] || git clone -q "$repo" "$src"
exec 8> "$repo/.local/canary.lock"; flock 8
git -C "$src" fetch -q "$repo" main && git -C "$src" reset -q --hard "$commit"
[ -e "$src/.local" ] || ln -s "$repo/.local" "$src/.local"
export JASKTV_CANARY; JASKTV_CANARY=$(date +%Y%m%d%H%M); export QUICK=1
log=$repo/.local/canary.log; : > "$log"; cd "$src"
if [ -n "$test" ]; then
  tools/dev/apptests.sh >> "$log" 2>&1 < /dev/null
  tail -1 "$log" | grep -q '^ALL DONE$' && ! tail -12 "$log" | grep -q FAILED || { echo "its tests fail: $log" >&2; exit 1; }
fi
exec 9> "$repo/.local/build.lock"; flock 9
new=$to/www/$JASKTV_CANARY; mkdir -p "$new"

# Each is there for its devices as soon as it is built.
give() {
  python3 -I - "$to/www" "$JASKTV_CANARY" "$commit" "$key" "$1" <<'P'
import hashlib, hmac, json, os, sys
www, build, commit, key, name = sys.argv[1:]
path = f"{www}/{build}/{name}"
try: files = json.load(open(f"{www}/canary.json"))["files"]
except FileNotFoundError: files = []
with open(path, "rb") as f: sha256 = hashlib.file_digest(f, "sha256").hexdigest()
files = [f for f in files if f["name"] != name] + [{"name": name, "build": build, "commit": commit, "size": os.path.getsize(path), "sha256": sha256}]
said = json.dumps({"files": sorted(files, key=lambda f: f["name"])}).encode()
sig = hmac.new(open(key, "rb").read().strip(), said, "sha256").hexdigest().encode()
for file, data in (("canary.json", said), ("canary.sig", sig)):
    with open(f"{www}/{file}.new", "wb") as f: f.write(data)
for file in ("canary.json", "canary.sig"): os.replace(f"{www}/{file}.new", f"{www}/{file}")
P
  echo "$(date +%H:%M) $1 of ${commit:0:8} is there"
}
for what in "$@"; do
  case $what in
    windows)
      tools/rune-win-linux.sh >> "$log" 2>&1 < /dev/null; nix shell nixpkgs#nsis nixpkgs#zip -c tools/win-setup.sh >> "$log" 2>&1
      cp .local/windows/zedTV-Setup.exe .local/windows/zedTV-windows.zip "$new/"; give zedTV-Setup.exe; give zedTV-windows.zip ;;
    phone | tv)
      [ $what = phone ] && a=arm64-v8a n=64bit || a=armeabi-v7a n=32bit
      tools/rune-android.sh --abi $a >> "$log" 2>&1 < /dev/null; cp .local/android/jasktv-rune-$a.apk "$new/zedTV-android-$n.apk"; give zedTV-android-$n.apk ;;
    *) echo "windows, phone or tv, not $what" >&2; exit 2 ;;
  esac
done
# What no device is offered any more goes.
for d in "$to"/www/20*; do grep -q "\"build\": \"${d##*/}\"" "$to/www/canary.json" || rm -rf -- "$d"; done
