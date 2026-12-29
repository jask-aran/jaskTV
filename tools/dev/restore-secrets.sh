#!/usr/bin/env bash
# restore-secrets.sh [--check|--all]: puts back the private files the builds and tests read in .local/, from the `secret` store.
# Never replaces a file that is there. --all adds the ones nothing reads: better left in the store, and read with `secret run`.
# --check only compares: "same", "DIFFERENT" or "missing".
. "$(dirname "$(readlink -f "$0")")/env.sh"; set -euo pipefail; umask 077
files=(
  JASKTV_ADMIN_TOKEN=admin-token.txt
  JASKTV_TMDB_API_KEY=tmdb-api-key
  JASKTV_PROVIDER_JSON=provider.json
  JASKTV_RUNE_KEYSTORE_BASE64=rune-android-debug.keystore
)
[ "${1:-}" != --all ] || files+=(
  JASKTV_ACCOUNT_KEY_SECRET=account-key-secret.txt
  JASKTV_NIGHTMAIL_API_KEY=nightmail-api-key.txt
  JASKTV_JELLYFIN_JSON=jellyfin-credentials.json
  JASKTV_KEYSTORE_BASE64=release/jasktv-release.jks
  JASKTV_RELEASE_PASSWORDS=release/jasktv-release-passwords.txt
)
for f in "${files[@]}"; do
  export NAME=${f%%=*} FILE=$ROOT/.local/${f#*=} CHECK=${1:-}; [ "$CHECK" != --all ] || CHECK=
  secret run "$NAME" -- bash -c '
    get() { case $NAME in *_BASE64) printf %s "${!NAME}" | base64 -d ;; *) printf %s "${!NAME}" ;; esac; }
    show=${FILE##*/.local/}
    if [ -e "$FILE" ]; then
      # A text file may lack the last line break.
      case $NAME in *_BASE64) a=$(get | sha256sum); b=$(sha256sum < "$FILE") ;; *) a=$(get); b=$(cat "$FILE") ;; esac
      [ "$a" = "$b" ] && echo "same       $show" || echo "DIFFERENT  $show"
    elif [ -n "$CHECK" ]; then echo "missing    $show"
    else mkdir -p "$(dirname "$FILE")"; get > "$FILE"; echo "restored   $show"; fi'
done
