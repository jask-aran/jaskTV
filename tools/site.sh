#!/usr/bin/env bash
# The website (site/). `tools/site.sh` shows it at http://localhost:8791, without clubs' badges; `tools/site.sh deploy` puts it on
# jasktv.jask-aran.com, as the Worker jasktv-site: files, which Cloudflare serves free however many visit, and a little code
# (site/server/index.js). Build the app that draws its screens first, with `tools/rune.sh demo`.
# At http://localhost:8791/?check the story at the top counts its ghosts: gestures that do nothing, changes nobody made (site/check.js).
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f site/app/app.js ] || { echo "no preview built yet: tools/rune.sh demo" >&2; exit 1; }
grep -q scene_open site/app/app.js || { echo "the preview is older than the page: tools/rune.sh demo" >&2; exit 1; }
# The front page is at /, everything else under /site/: the account server has the rest of the name.
out=build/site; rm -rf "$out"; mkdir -p "$out/site"
cp site/index.html "$out/"
if [ "${1:-}" != deploy ]; then
  rm -r "$out/site" "$out/index.html"; ln -s "$PWD/site" "$out/site"; ln -s "$PWD/site/index.html" "$out/index.html"
  exec python3 -m http.server "${1:-8791}" --bind 127.0.0.1 -d "$out"
fi
[ site/app/app_bg.wasm.br -nt site/app/app_bg.wasm ] || node -e 'const z=require("zlib"),f=require("fs"),c=z.constants,b=f.readFileSync("site/app/app_bg.wasm");f.writeFileSync("site/app/app_bg.wasm.br",z.brotliCompressSync(b,{params:{[c.BROTLI_PARAM_QUALITY]:11,[c.BROTLI_PARAM_LGWIN]:24,[c.BROTLI_PARAM_SIZE_HINT]:b.length}}))'
[ site/devices/first-desktop.webp -nt site/app/app_bg.wasm ] || node tools/site-stills.mjs
node tools/site-seasons.mjs || echo "the seasons are as they were: this PC's server didn't answer" >&2
rsync -a --exclude index.html --exclude _headers --exclude wrangler.jsonc --exclude server --exclude check.js site/ "$out/site/"
cp site/_headers "$out/"
# The site as it was before 2026-12-30, at /legacy to compare with: a copy of what was live, kept out of the repository.
if [ -d .local/site-legacy ]; then rsync -a --exclude index.html .local/site-legacy/ "$out/site/legacy/"; cp .local/site-legacy/index.html "$out/legacy.html"; fi
# The apps to download from here, in pieces: Cloudflare takes no file over 25 MiB. They're kept in .local/site-get.
for name in $(grep -oE '/site/get/[A-Za-z0-9_-]+\.zip' site/index.html | sort -u | xargs -n1 basename); do
  [ -f ".local/site-get/$name" ] || { echo "the page offers $name, which isn't in .local/site-get" >&2; exit 1; }
done
for from in $(find .local/site-get -type f 2>/dev/null); do name=$(basename "$from")
  mkdir -p "$out/site/get"; split -b 20M -d -a 1 "$from" "$out/site/get/$name."
  echo "{\"pieces\":$(ls "$out/site/get/$name".[0-9] | wc -l),\"size\":$(stat -c %s "$from")}" > "$out/site/get/$name.json"
done
big=$(find "$out" -size +25M); [ -z "$big" ] || { echo "over Cloudflare's 25 MiB a file: $big" >&2; exit 1; }
cd site && exec npx --yes wrangler@4 deploy --config wrangler.jsonc
