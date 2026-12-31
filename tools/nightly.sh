#!/usr/bin/env bash
# The account's own builds, for its own devices (the Nightly channel, clients/rune/src/updates.rs): tests what is committed, builds
# it for Windows, Android phones and the Fire TV, and puts it where this computer gives it out. Nothing of it goes to GitHub.
#   tools/nightly.sh          when there's something new since the last one
#   tools/nightly.sh --now    also when there isn't
# Where they go is NIGHTLY_DIR (default /srv/zedtv-nightly); the list is signed with .local/nightly.key, which the account's
# settings hold as well.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."; repo=$PWD; to=${NIGHTLY_DIR:-/srv/zedtv-nightly}; src=$to/src; key=$repo/.local/nightly.key
set +u; [ -r /etc/set-environment ] && . /etc/set-environment; set -u
[ -s "$key" ] || { (umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$key"); }
commit=$(git rev-parse main)
[ "${1:-}" = --now ] || [ "$commit" != "$(cat "$to/www/built" 2>/dev/null || true)" ] || { echo "nothing new since ${commit:0:8}"; exit 0; }
# A copy of what is committed, so that what is being worked on meanwhile isn't in it. The checkouts and keys are the project's.
[ -d "$src/.git" ] || git clone -q "$repo" "$src"
git -C "$src" fetch -q "$repo" main && git -C "$src" reset -q --hard "$commit"
[ -e "$src/.local" ] || ln -s "$repo/.local" "$src/.local"
export JASKTV_NIGHTLY; JASKTV_NIGHTLY=$(date +%Y%m%d%H%M); export QUICK=1
log=$repo/.local/nightly.log; : > "$log"; new=$to/www/$JASKTV_NIGHTLY; cd "$src"
"$src/tools/dev/apptests.sh" >> "$log" 2>&1 < /dev/null; tail -1 "$log" | grep -q '^ALL DONE$' && ! tail -12 "$log" | grep -q 'FAILED' || { echo "its tests fail: $log" >&2; exit 1; }
exec 9> "$repo/.local/build.lock"; flock 9
mkdir -p "$new"; trap 'rm -rf "$new"' ERR
tools/rune-win-linux.sh >> "$log" 2>&1 < /dev/null; nix shell nixpkgs#nsis nixpkgs#zip -c tools/win-setup.sh >> "$log" 2>&1
cp .local/windows/zedTV-windows.zip .local/windows/zedTV-Setup.exe "$new/"
for a in "arm64-v8a 64bit" "armeabi-v7a 32bit"; do
  set -- $a; tools/rune-android.sh --abi "$1" 9>&- >> "$log" 2>&1 < /dev/null; cp ".local/android/jasktv-rune-$1.apk" "$new/zedTV-android-$2.apk"
done
python3 -I - "$new" "$JASKTV_NIGHTLY" "$commit" "$key" "$to/www" <<'P'
import hashlib, hmac, json, os, sys
new, build, commit, key, www = sys.argv[1:]
files = [{"name": f, "size": os.path.getsize(f"{new}/{f}"), "sha256": hashlib.file_digest(open(f"{new}/{f}", "rb"), "sha256").hexdigest()} for f in sorted(os.listdir(new))]
said = json.dumps({"build": build, "commit": commit, "files": files}).encode()
sig = hmac.new(open(key, "rb").read().strip(), said, "sha256").hexdigest().encode()
for name, data in (("nightly.json", said), ("nightly.sig", sig), ("built", commit.encode())):
    open(f"{www}/{name}.new", "wb").write(data)
for name in ("nightly.json", "nightly.sig", "built"): os.replace(f"{www}/{name}.new", f"{www}/{name}")
P
# The last three stay.
ls -d "$to"/www/20* | sort | head -n -3 | xargs -r rm -rf --
echo "nightly $JASKTV_NIGHTLY of ${commit:0:8}: $(ls "$new" | tr '\n' ' ')"
