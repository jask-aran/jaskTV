# Operator rules

The user ships a lot of code but is not a professional software engineer. They read prose closely and diffs shallowly. Put risk in words: what behaviour changed, what you verified and how, and what is still unproven.

Keep “ran it, output below” and “not run, expected X” apart. Quote failures exactly. If you have not read an API, flag or config key in this repository or its documentation, say you are guessing.

Use the real code and design names. When the user describes a component, state its real name and code name once, then use those names. When a name does not exist or code and design disagree, say so and suggest one. Use plain words elsewhere.

## Working practice
- Keep credentials, stream URLs and private provider data in ignored `.local/` (mode 700, secrets 600). Never put secrets in documentation, source, logs or commits, and never print them to the session. This repository is public: no device addresses or serials either.
- Project Markdown is README.md, AGENTS.md and the ignored DETAILS.md (devices, secrets, how things work inside, state of the work). Don't create others; keep this file short. **Read DETAILS.md before the first build, install or test on a device.**
- Work on `main` in focused local commits; push only when asked. No leftover branches, worktrees or untracked files.
- The provider allows one stream and counts a closed one for about 5 minutes. Don't open, look at or test streams while someone may be watching. `/api/live/on`, a film's page and its Sources make core ask the provider too.

## What is what

| Path | What |
|---|---|
| `clients/rune/` | **The app** (Rust, on the Rune UI library): Windows, Linux, Mac, Android phone, Fire TV, browser preview |
| `clients/rune/android/` | Its Android side (Kotlin, ExoPlayer/Media3 1.5.0) |
| `clients/rune/native/` | The Windows player (`jp.c`, on FFmpeg) and our 54 patches to Rune |
| `rust/core`, `rust/engine`, `rust/torrent` | What every app runs inside: its API, playlists, live TV, sync, home server; shared logic; torrent engine |
| `rust/server`, `rust/tray` | The same core as a server without a screen |
| `site/` | The website, with the app running in it |
| `tools/`, `tools/dev/` | Builds; everyday scripts for building, testing, installing and photographing |

Rune is pinned at `6e57ad774e94b3409cd24ba138678b43e7e9ff5a` (github.com/anomalyco/rune). Each build makes its own checkout, puts every patch on in name order and copies the app in as `examples/jasktv`. Never edit Rune in a checkout: change or add a patch.

The first app (Kotlin, Compose) was removed on 2026-12-30: `git show compose-final:app/...` reads it. 

## Builds: Linux or Windows

| What | Where | Command | Result |
|---|---|---|---|
| Core and engine tests | Linux | `cd rust && cargo +1.99.1 test -p jasktv-core -p jasktv-engine --tests` | |
| The app's tests as PC, phone and TV | Linux | `tools/dev/rune-src.sh` once and after a patch changes, then `tools/dev/apptests.sh` | ends in `ALL DONE` |
| Android app | Linux | `tools/rune-android.sh --abi arm64-v8a` (phone), `--abi armeabi-v7a` (Fire TV) | `.local/android/*.apk` |
| Website's preview, the site | Linux | `tools/rune.sh demo`, then `tools/site.sh` (`deploy` publishes) | `site/app/` |
| Server without a screen | Linux | `cd rust && ./build.sh` (its Windows half needs Windows) | `rust/dist/` |
| All checks at once, Windows types included | the VPS | `tools/dev/vc.sh` (about 30 s) | `exit 0` three times |
| Windows app, cross-built | the VPS (Linux, mingw) | `tools/dev/vps/vps-winapp.sh`, run there | `jasktv.exe`, `jasktv_rune.dll` |
| Windows app, cross-built here | Linux (nix, mingw) | `QUICK=1 tools/rune-win-linux.sh` | `.local/windows/jasktv-rune.exe` + `.dll` |
| All five apps, for everyone | GitHub (`release.yml`, on Linux) | `tools/release.sh 1.1.0-dev.1` (Dev channel) or `1.1.0` (everyone); ask first | a public release, which installed apps offer |
| For the user's own devices, as it is made | Linux | `tools/canary.sh [windows phone tv]` | the Canary channel (Settings, About) |  |
| Windows installer | Linux, after `rune-win-linux.sh` | `nix shell nixpkgs#nsis -c tools/win-setup.sh` | `.local/windows/zedTV-Setup.exe` |
| Linux app | GitHub, on Ubuntu 22.04: built here it only runs here | `tools/rune-linux.sh` | `.local/linux/zedTV-linux.AppImage`, `.deb` |
| Mac app (Apple silicon), cross-built here | Linux (nix, zig) | `tools/rune-mac-linux.sh` | `.local/mac-linux/zedTV-mac.zip` |
| Windows app, the usual build | **Windows** | `tools/dev/pc.sh` (`tools/rune.sh`) from WSL | `jaskTV-build\jasktv-rune.exe` + `.dll` |
| Android app on Windows | **Windows** | `tools/dev/apk.sh <abi>` from WSL (`tools/rune-android-win.ps1`) | `.local/android/*.apk` |
| Running, photographing or measuring the Windows app | **Windows** | `tools/dev/{looks,go,lay,relaunch}.sh` | |

- `tools/dev/env.sh` finds out whether Windows is there. On plain Linux `apk.sh` and `both.sh` use the Linux build and the system's `adb`; scripts that need Windows say so and stop.
- `tools/dev/both.sh` builds and installs on the phone, then on the TV if it is asleep and plays nothing.
- One heavy job at a time. Core is compiled into every app: a change in `rust/` needs every app built again.
- `exo.rs` compiles only for Android, so `apptests.sh` skips its tests, and Kotlin is only checked by an Android build.
- `QUICK=1` makes trial builds faster. A release goes without it.
- `JASKTV_PHONE=1` or `JASKTV_TV=1` gives the PC app that layout; `JASKTV_START=<page>` opens a page, with made-up data for some (`devices:remote-tv`, `waits:ended`).

## Devices

- Serials and addresses are in `.local/machine.env` and DETAILS.md. Always pass `-s` to adb. The app is `app.jasktv.rune`, activity `.JaskActivity`; don't install over other packages.
- **Fire TV 4K Max (32-bit, `armeabi-v7a`):** in daily use. Send no keys, play and cast nothing. Install when it is asleep, or when the user says it is free.
- **Phone (`arm64-v8a`):** free to test on while it is unlocked and not in use. Nothing audible; stop if another app is in front.
- **PC:** never a window on the main screen, never take the cursor. The user's own app may be restarted while nothing plays (`tools/dev/relaunch.sh look`, then `go`).
