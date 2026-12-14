"""Rune's web-build.sh renames each wasm-bindgen snippets/<crate>-<id>/ folder to a content hash and rewrites every
"./snippets/<id>/..." string in app.js, including the keys of the imports object handed to the .wasm, whose imports
still use wasm-bindgen's original names, so the page fails with "module is not an object or function". This puts the
original names back on those keys only (the `import ... from` lines keep pointing at the renamed folders)."""
import pathlib, re, sys

web = pathlib.Path(sys.argv[1])
js = web / "app.js"
wasm_names = set(re.findall(rb"snippets/([a-z][a-z-]*-[0-9a-f]{16})", (web / "app_bg.wasm").read_bytes()))
old_by_crate = {n.decode().rsplit("-", 1)[0]: n.decode() for n in wasm_names}
text = js.read_text(encoding="utf-8")

def key(m):
    new = m.group(1)
    old = old_by_crate.get(new.rsplit("-", 1)[0], new)
    return f'"./snippets/{old}/{m.group(2)}": {m.group(3)}'

fixed = re.sub(r'"\./snippets/([a-z][a-z-]*-[0-9a-f]{16})/([^"]+)": (import\d+)', key, text)
if fixed != text:
    js.write_text(fixed, encoding="utf-8", newline="\n")
    print("rune-web-fix: import keys back to", ", ".join(sorted(old_by_crate.values())))
