# env.sh: what every script here needs to know of this computer. Read by them, not run. A computer that differs, and its
# devices' addresses (this repository is public), go in .local/machine.env, which is read last.
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd); DEV=$ROOT/tools/dev; LOGS=$ROOT/.local/startup
WINUSER=/mnt/c/Users/jaska          # the Windows account's folder, seen from WSL
[ -f "$ROOT/.local/machine.env" ] && . "$ROOT/.local/machine.env"
WIN=${WIN:-$WINUSER/jaskTV-build}   # where Windows builds and runs the app
WINW=$(wslpath -w "$WIN" 2>/dev/null || echo "$WIN")
# Windows is reached through WSL. On plain Linux (NixOS) ONWIN is empty: adb is the system's, and what needs Windows says so.
ONWIN=; [ -d "$WINUSER" ] && command -v wslpath >/dev/null && ONWIN=1
if [ -z "${ADB:-}" ]; then if [ -n "$ONWIN" ]; then ADB=$WINUSER/AppData/Local/Android/Sdk/platform-tools/adb.exe; else ADB=adb; fi; fi
winpath() { if [ -n "$ONWIN" ]; then wslpath -w "$1"; else echo "$1"; fi; }   # a path as adb and PowerShell take it
needs_windows() { [ -n "$ONWIN" ] || { echo "$(basename "$0") needs Windows (see DETAILS.md)" >&2; exit 1; }; }
PHONE=${PHONE:-}; TV=${TV:-}        # adb serials
VPS=${VPS:-jask-vps}                # ssh host of the check server
PS=/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe
mkdir -p "$LOGS"
gaming() { [ -n "$ONWIN" ] && /mnt/c/Windows/System32/tasklist.exe /FO CSV /NH </dev/null | grep -qi '^"cs2'; }
# The PowerShell helpers run from the Windows side.
[ -n "$ONWIN" ] && [ -d "$WIN" ] && for f in "$DEV"/win/*.ps1; do cmp -s "$f" "$WIN/$(basename "$f")" || cp "$f" "$WIN/"; done; true
