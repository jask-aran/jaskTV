#!/usr/bin/env python3 -I
"""bundle.py APP BREW_DIR LLVM_BIN: the Linux stand-in for dylibbundler. Copies every Homebrew dylib the program in
APP/Contents/MacOS (and what those need, again and again) into APP/Contents/Frameworks, and points the load commands
there with llvm-install-name-tool. Anything that is not a system path (/usr/lib, /System) and not found is an error."""
import os, re, shutil, subprocess, sys

app, brew, llvm = (os.path.abspath(a) for a in sys.argv[1:4])
fw = f"{app}/Contents/Frameworks"; exe = f"{app}/Contents/MacOS/jaskTV"
os.makedirs(fw, exist_ok=True)
NEW = "@executable_path/../Frameworks/"

def deps(path):
    out = subprocess.run([f"{llvm}/llvm-otool", "-L", path], capture_output=True, text=True, check=True).stdout
    return [l.strip().split(" (compat")[0] for l in out.splitlines()[1:]]

def resolve(dep, owner):
    m = re.match(r"@@HOMEBREW_PREFIX@@/opt/(.*)", dep)
    if m: return os.path.realpath(f"{brew}/opt/{m.group(1)}")
    m = re.match(r"@@HOMEBREW_CELLAR@@/([^/]+)/[^/]+/(.*)", dep)  # the keg is opt/<formula> here
    if m: return os.path.realpath(f"{brew}/opt/{m.group(1)}/{m.group(2)}")
    if dep.startswith("@loader_path/"): return os.path.realpath(os.path.join(os.path.dirname(owner), dep[13:]))
    return None

done, todo, problems = set(), [exe], []
while todo:
    f = todo.pop(); real = os.path.realpath(f)
    if real in done: continue
    done.add(real)
    for d in deps(f):
        if d.startswith(("/usr/lib/", "/System/")): continue
        base = os.path.basename(d)
        if d.startswith(NEW): continue
        src = resolve(d, real if f != exe else exe)
        if src is None and d.startswith("@rpath/"):
            # the Homebrew bottles' own libraries sit in one folder per formula
            src = next((os.path.realpath(os.path.join(r, base)) for r, _, fs in os.walk(f"{brew}/opt") if base in fs), None)
        if src is None or not os.path.exists(src): problems.append(f"{os.path.basename(f)}: cannot find {d}"); continue
        target = f"{fw}/{base}"
        if not os.path.exists(target):
            shutil.copy2(src, target); os.chmod(target, 0o644)
            subprocess.run([f"{llvm}/llvm-install-name-tool", "-id", NEW + base, target], check=True)
            todo.append(target)
        subprocess.run([f"{llvm}/llvm-install-name-tool", "-change", d, NEW + base, f], check=True)
if problems: sys.exit("\n".join(problems))
print(f"bundled {len(os.listdir(fw))} dylibs")
