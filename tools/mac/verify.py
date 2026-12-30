#!/usr/bin/env python3 -I
"""verify.py APP SDK LLVM_BIN RCODESIGN [EXTRA_STUB_DIR...]: checks a Mac app without a Mac. Prints one line per check, exits 1 if one fails.
 1 every Mach-O is arm64   2 every load command is a system path or a file in the bundle
 3 no undefined symbol that neither a bundled dylib nor the SDK's stubs (.tbd) provide
 4 the minimum macOS of each binary is at most LSMinimumSystemVersion (and the highest one equals it)
 5 signatures verify (rcodesign)   6 Info.plist parses, and the program it names exists."""
import os, plistlib, re, subprocess, sys

app, sdk, llvm, rcs = (os.path.abspath(a) for a in sys.argv[1:5]); extra = [os.path.abspath(a) for a in sys.argv[5:]]
bad = []
def run(*a): return subprocess.run(a, capture_output=True, text=True).stdout
def check(name, problems):
    print(("ok   " if not problems else "FAIL ") + name)
    for p in problems[:25]: print("       " + p)
    if problems: bad.append(name)

macho = []
for r, _, fs in os.walk(app):
    for f in fs:
        p = os.path.join(r, f)
        if os.path.islink(p): continue
        if open(p, "rb").read(4) in (b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe"): macho.append(p)
rel = lambda p: os.path.relpath(p, app)
print(f"{len(macho)} Mach-O files in the app")

# 1
check("every Mach-O is arm64", [rel(p) for p in macho if "ARM64" not in run(f"{llvm}/llvm-otool", "-hv", p) or "X86_64" in run(f"{llvm}/llvm-otool", "-hv", p)])
# 2
p2 = []; names = {os.path.basename(p) for p in macho if "/Frameworks/" in p}
for p in macho:
    for l in run(f"{llvm}/llvm-otool", "-L", p).splitlines()[1:]:
        d = l.strip().split(" (compat")[0]
        if d.startswith(("/usr/lib/", "/System/Library/")): continue
        if d.startswith("@executable_path/../Frameworks/") and d.split("/")[-1] in names: continue
        p2.append(f"{rel(p)}: {d}")
check("every load command is /usr/lib, /System or a file in the bundle", p2)
# 3
defined = {}; needs = {}; swift = set(); fromlib = {}; weakdyn = set()
for p in macho:
    for l in run(f"{llvm}/llvm-nm", "-g", "--defined-only", p).splitlines():
        s = l.split()
        if len(s) == 3: defined.setdefault(s[2], set()).add(p)
    for l in run(f"{llvm}/llvm-nm", "-m", "-u", p).splitlines():
        m = re.match(r"\s*\(undefined\) (.*?)external (\S+)(?: \(from ([^)]*)\))?", l)
        if m:
            needs.setdefault(m.group(2), set()).add(rel(p))
            fromlib[m.group(2)] = m.group(3) or ""
            if "weak" in m.group(1) and "dynamically looked up" in l: weakdyn.add(m.group(2))
            if (m.group(3) or "").startswith("libswift"): swift.add(m.group(2))
missing = {s for s in needs if s not in defined and s not in swift and s not in weakdyn}
sdk_syms = set()
if missing:
    want = set(missing)
    for s in list(missing):  # an Objective-C class is written as "Name" in objc-classes
        for pre in ("_OBJC_CLASS_$_", "_OBJC_METACLASS_$_", "_OBJC_EHTYPE_$_"):
            if s.startswith(pre): want.add(s[len(pre):])
    tok = re.compile(r"[A-Za-z0-9_$.@]+")
    for r, _, fs in (x for d in [sdk] + extra for x in os.walk(d)):
        for f in fs:
            if not f.endswith(".tbd"): continue
            for t in tok.findall(open(os.path.join(r, f), errors="replace").read()):
                if t in want: sdk_syms.add(t)
# nixpkgs' SDK deletes the stubs of libraries that Homebrew-style builds bring along (bzip2, expat, libc++, zlib, libxml2 ...).
# They are /usr/lib/ libraries every Mac has (the load commands were checked above); their symbols can't be checked here.
have = {f.split(".")[0] for d in [sdk + "/usr/lib"] + extra for f in (os.listdir(d) if os.path.isdir(d) else []) if f.endswith(".tbd")}
PRE = ("_OBJC_CLASS_$_", "_OBJC_METACLASS_$_", "_OBJC_EHTYPE_$_")
found = lambda s: s in sdk_syms or any(s.startswith(pre) and s[len(pre):] in sdk_syms for pre in PRE)
frames = {f[:-10] for f in os.listdir(sdk + "/System/Library/Frameworks")}
nostub = {s for s in missing if not found(s) and fromlib.get(s) and fromlib[s] not in have and fromlib[s] not in frames}
print(f"     {len(nostub)} come from /usr/lib libraries whose stubs nixpkgs' SDK lacks ({', '.join(sorted({fromlib[s] for s in nostub}))}): not checked")
missing -= nostub
p3 = []
for s in sorted(missing):
    if found(s): continue
    p3.append(f"{s}  (used by {', '.join(sorted(needs[s]))})")
print(f"     {len(swift)} are Swift runtime symbols libmpv takes from the OS's /usr/lib/swift (nixpkgs' SDK drops those stubs): not checked")
print(f"     {len(weakdyn)} are weak and looked up when used (optional, absent on older macOS): not checked")
print(f"     {len(needs)} undefined symbols: {len(needs) - len(missing) - len(swift) - len(weakdyn)} from bundled dylibs, {len(missing) - len(p3)} from the SDK's stubs")
check("no undefined symbol that no bundled dylib or SDK stub provides", p3)
# 4
plist = plistlib.load(open(f"{app}/Contents/Info.plist", "rb"))
lsmin = tuple(int(x) for x in plist["LSMinimumSystemVersion"].split("."))
mins = {}
for p in macho:
    t = run(f"{llvm}/llvm-otool", "-l", p)
    m = re.search(r"LC_BUILD_VERSION.*?minos (\S+)", t, re.S) or re.search(r"LC_VERSION_MIN_MACOSX.*?version (\S+)", t, re.S)
    mins[rel(p)] = tuple(int(x) for x in m.group(1).split(".")) if m else None
p4 = [f"{k}: {'none' if v is None else v}" for k, v in mins.items() if v is None or v > lsmin]
hi = max((v for v in mins.values() if v), default=None)
if hi != lsmin: p4.append(f"the highest minimum is {hi} but LSMinimumSystemVersion is {lsmin}")
check(f"minimum macOS of every binary <= LSMinimumSystemVersion {plist['LSMinimumSystemVersion']} (highest is {'.'.join(map(str, hi))})", p4)
# 5: rcodesign's own `verify` fails on its own ad hoc signatures ("CMS error: missing further values"; it says it is buggy), so
# the signature is checked here: LC_CODE_SIGNATURE is inside the file, and every CodeDirectory's page hashes are those of the
# file's bytes (the thing the kernel checks on arm64), and the program's Info.plist hash is that of the plist.
import hashlib, struct
def codesig_problems(p):
    d = open(p, "rb").read()
    ncmds, = struct.unpack_from("<I", d, 16); off = 32; sig = None
    for _ in range(ncmds):
        cmd, size = struct.unpack_from("<II", d, off)
        if cmd == 0x1d: sig = struct.unpack_from("<II", d, off + 8)
        off += size
    if not sig: return "no LC_CODE_SIGNATURE"
    so, ss = sig
    if so + ss > len(d): return "signature runs past the end of the file"
    magic, length, count = struct.unpack_from(">III", d, so)
    if magic != 0xfade0cc0: return "no SuperBlob"
    n = 0
    for i in range(count):
        slot, boff = struct.unpack_from(">II", d, so + 12 + 8 * i)
        if slot != 0 and not 0x1000 <= slot < 0x1005: continue
        cd = so + boff
        (m, _l, ver, flags, hoff, ioff, nspecial, ncode, limit, hsize, htype, _plat, pshift) = struct.unpack_from(">IIIIIIIIIBBBB", d, cd)
        if m != 0xfade0c02: return "no CodeDirectory"
        if limit != so: return f"codeLimit {limit} is not where the signature starts ({so})"
        algo = {1: hashlib.sha1, 2: hashlib.sha256, 3: hashlib.sha256, 4: hashlib.sha384}[htype]
        page = 1 << pshift
        for k in range(ncode):
            h = d[cd + hoff + k * hsize: cd + hoff + (k + 1) * hsize]
            if algo(d[k * page: min((k + 1) * page, limit)]).digest()[:hsize] != h: return f"page {k} does not match its hash"
        if p == f"{app}/Contents/MacOS/{plist['CFBundleExecutable']}" and nspecial >= 1 and htype == 2:
            h = d[cd + hoff - hsize: cd + hoff]
            if h != hashlib.sha256(open(f"{app}/Contents/Info.plist", "rb").read()).digest(): return "Info.plist hash in the signature is not that of the file"
        n += 1
    return None if n else "no CodeDirectory"
p5 = [f"{rel(p)}: {r}" for p in macho if (r := codesig_problems(p))]
r = subprocess.run([rcs, "print-signature-info", app], capture_output=True, text=True)
if r.returncode or "CodeResources" not in r.stdout: p5.append("rcodesign cannot read the bundle's signature, or it has no CodeResources")
check("every signature is intact (page hashes, Info.plist hash; rcodesign's own verify is broken)", p5)
# 6
p6 = []
if not os.access(f"{app}/Contents/MacOS/{plist['CFBundleExecutable']}", os.X_OK): p6.append("CFBundleExecutable is missing or not executable")
if not os.path.exists(f"{app}/Contents/Resources/{plist['CFBundleIconFile']}.icns"): p6.append("icon missing")
check("Info.plist is valid and names a real program and icon", p6)
sys.exit(1 if bad else 0)
