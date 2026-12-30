#!/usr/bin/env bash
# Gives zedTV to everyone, by way of GitHub (.github/workflows/release.yml builds all four apps there).
#   tools/release.sh make 2.0.0-dev.1      sets the version, commits, tags and pushes main: the apps end up in a draft release
#   tools/release.sh publish 2.0.0-dev.1   makes that draft public, and the newest: the website's buttons lead to it
# One channel for now, dev: every release is one. All are signed with the one key, so a release channel can come later.
set -euo pipefail
cd "$(dirname "$0")/.."
R=jask-aran/jaskTV; what=${1:-}; v=${2:-}
[[ $v =~ ^[0-9]+\.[0-9]+\.[0-9]+(-dev\.[0-9]+)?$ ]] || { sed -n '2,5s/^# \{0,1\}//p' "$0"; exit 2; }
case $what in
  make)
    [ "$(git branch --show-current)" = main ] && [ -z "$(git status --porcelain)" ] || { echo "only from main, with everything committed" >&2; exit 1; }
    git rev-parse -q --verify "refs/tags/v$v" >/dev/null && { echo "v$v is taken" >&2; exit 1; }
    old=$(sed -n 's/^version = "\(.*\)"/\1/p' clients/rune/Cargo.toml | head -1)
    # Android only takes a higher number as an update.
    n=$(sed -n 's/.*android:versionCode="\([0-9]*\)".*/\1/p' clients/rune/android/AndroidManifest.xml)
    sed -i "0,/^version = \".*\"/s//version = \"$v\"/" clients/rune/Cargo.toml
    sed -i "s/android:versionCode=\"$n\"/android:versionCode=\"$((n+1))\"/; s/android:versionName=\"[^\"]*\"/android:versionName=\"$v\"/" clients/rune/android/AndroidManifest.xml
    python3 - "$v" <<'P'
import re,sys
p="clients/rune/native/rune.lock"; t=open(p).read(); t,n=re.subn(r'(name = "jasktv"\nversion = ")[^"]*',lambda m:m[1]+sys.argv[1],t); assert n==1; open(p,"w").write(t)
P
    git commit -qam "Version $v"; git tag "v$v"; git push origin main "v$v"
    echo "$old -> $v. Building: gh run watch -R $R   Then: tools/release.sh publish $v" ;;
  publish)
    files=$(gh release view "v$v" -R $R --json assets -q '.assets[].name')
    for f in zedTV-android.apk zedTV-firetv.apk zedTV-mac.zip zedTV-windows.zip; do grep -qx "$f" <<<"$files" || { echo "v$v has no $f" >&2; exit 1; }; done
    gh release edit "v$v" -R $R --draft=false --latest; echo "public: https://github.com/$R/releases/tag/v$v" ;;
  *) echo "make or publish" >&2; exit 2 ;;
esac
