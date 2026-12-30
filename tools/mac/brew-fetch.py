#!/usr/bin/env python3 -I
"""brew-fetch.py OUTDIR [formula...]: downloads Homebrew's official arm64 bottles (formula + what its dylibs need) from
ghcr.io, checks each sha256 against formulae.brew.sh, and unpacks them as OUTDIR/opt/<formula> (the layout of
/opt/homebrew, so MPV_DIR=OUTDIR has lib/libmpv.dylib). Downloads are data, never run. The oldest macOS Homebrew offers
a bottle for is the one used (BOTTLE, default arm64_sequoia)."""
import hashlib, json, os, re, subprocess, sys, tarfile, urllib.request

out = os.path.abspath(sys.argv[1]); want = sys.argv[2:] or ["mpv"]
tag = os.environ.get("BOTTLE", "arm64_sequoia")
otool = os.environ.get("LLVM_OTOOL", "llvm-otool")
os.makedirs(out + "/opt", exist_ok=True); os.makedirs(out + "/dl", exist_ok=True)

def get(url, headers=None):
    r = urllib.request.Request(url, headers=headers or {})
    return urllib.request.urlopen(r, timeout=120).read()

done = {}
def fetch(name):
    if name in done: return
    info = json.loads(get(f"https://formulae.brew.sh/api/formula/{name}.json"))
    f = info["bottle"]["stable"]["files"].get(tag)
    if not f: sys.exit(f"{name} has no {tag} bottle")
    repo = "homebrew/core/" + name.replace("@", "/").replace("+", "x") if False else None
    # ghcr.io path: homebrew/core/<name> with @ -> /; the URL in the API is the exact one.
    url = f["url"]; sha = f["sha256"]
    path = f"{out}/dl/{name}.tar.gz"
    if not (os.path.exists(path) and hashlib.sha256(open(path, "rb").read()).hexdigest() == sha):
        repo = re.match(r"https://ghcr.io/v2/(.*)/blobs/", url).group(1)
        tok = json.loads(get(f"https://ghcr.io/token?service=ghcr.io&scope=repository:{repo}:pull"))["token"]
        data = get(url, {"Authorization": "Bearer " + tok})
        if hashlib.sha256(data).hexdigest() != sha: sys.exit(f"{name}: sha256 differs from the API's {sha}")
        open(path, "wb").write(data)
    print(f"{name} {info['versions']['stable']} sha256 ok {sha[:12]}", flush=True)
    keg = f"{out}/opt/{name}"
    if not os.path.isdir(keg):
        tmp = f"{out}/dl/x-{name}"; os.makedirs(tmp, exist_ok=True)
        with tarfile.open(path) as t:
            for m in t.getmembers():
                if m.name.startswith("/") or ".." in m.name.split("/"): sys.exit("unsafe path in " + name)
            t.extractall(tmp, filter="tar")
        ver = os.listdir(f"{tmp}/{name}")[0]
        os.replace(f"{tmp}/{name}/{ver}", keg)
    done[name] = keg
    # every dylib the formula ships: which other formulae's dylibs it asks for
    for root, _, files in os.walk(keg):
        for fn in files:
            p = os.path.join(root, fn)
            if os.path.islink(p) or not fn.endswith((".dylib", ".so")): continue
            for l in subprocess.run([otool, "-L", p], capture_output=True, text=True).stdout.splitlines()[1:]:
                m = re.search(r"@@HOMEBREW_(?:PREFIX|CELLAR)@@/(?:opt|Cellar)/([^/]+)/", l.strip())
                if m and m.group(1) != name: fetch(m.group(1))

for w in want: fetch(w)
# MPV_DIR/lib/libmpv.dylib
os.makedirs(out + "/lib", exist_ok=True)
for w in want:
    for fn in os.listdir(f"{out}/opt/{w}/lib"):
        if fn.endswith(".dylib") and not os.path.lexists(f"{out}/lib/{fn}"): os.symlink(f"../opt/{w}/lib/{fn}", f"{out}/lib/{fn}")
print("formulae:", " ".join(sorted(done)))
