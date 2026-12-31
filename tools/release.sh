#!/usr/bin/env bash
# Gives zedTV to everyone: sets the version, commits, tags and pushes main. GitHub then builds the five apps and gives them out
# (.github/workflows/release.yml), and the installed ones find it (clients/rune/src/updates.rs).
#   tools/release.sh 1.1.0         the Release channel, and the website's downloads
#   tools/release.sh 1.1.0-dev.1   the Dev channel only (and the website, while there is no full release)
set -euo pipefail
cd "$(dirname "$0")/.."
v=${1:-}
[[ $v =~ ^[0-9]+\.[0-9]+\.[0-9]+(-dev\.[0-9]+)?$ ]] || { sed -n '4,5s/^# *//p' "$0"; exit 2; }
[ "$(git branch --show-current)" = main ] && [ -z "$(git status --porcelain)" ] || { echo "only from main, with everything committed" >&2; exit 1; }
git rev-parse -q --verify "refs/tags/v$v" >/dev/null && { echo "v$v is taken" >&2; exit 1; }
tools/dev/version.sh "$v"
git commit -qam "Version $v"; git tag "v$v"; git push -q origin main "v$v"
echo "$v is being built: gh run watch -R jask-aran/jaskTV"
