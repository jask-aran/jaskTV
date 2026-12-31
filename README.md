# zedTV

**[Try it in your browser at zedtv.jask-aran.com](https://zedtv.jask-aran.com)**

Your movies, shows and live channels in one app, on your computer, phone and TV.

![zedTV on a TV, a laptop and a phone](.github/zedtv.webp)

- **One library.** Your playlists, Stremio add-ons, Jellyfin and your own folders, side by side. One search finds it wherever it is.
- **Live TV and sport.** A guide, your teams' games first, and the channels showing each one.
- **Every device.** Stop on the TV and carry on from your phone, which is also a remote.
- **Yours.** What you watch and your logins are encrypted before they leave your devices, and an account is optional.

zedTV comes with no movies or channels of its own: you bring yours.

## Download

**[Windows](https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-Setup.exe)** · **[Mac](https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-mac.dmg)** · **[Linux](https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-linux.deb)** (Ubuntu, Debian and Mint; [any other](https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-linux.AppImage)) · **[Android, 64-bit](https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-android-64bit.apk)** (phones and tablets) · **[Android, 32-bit](https://github.com/jask-aran/jaskTV/releases/latest/download/zedTV-android-32bit.apk)** (Fire TV and most Google TVs) · [All versions](https://github.com/jask-aran/jaskTV/releases)

On a TV, enter `zedtv.jask-aran.com/app` in the Downloader app. If it won’t install, the TV is a 64-bit one: `/app64`. The Mac app needs Apple silicon and macOS 15, and the first time you allow it in System Settings, Privacy & Security.

## Features

| | zedTV | Tuvora | Stremio | Jellyfin | Plex | TiviMate |
|---|:-:|:-:|:-:|:-:|:-:|:-:|
| **Live TV from an IPTV playlist** | ✅ | ✅ | 🟡 Add-on | ✅ | ❌ Tuner only | ✅ |
| **Recording** | 🟡 Soon | ✅ | ❌ | ✅ | 🟡 Paid | 🟡 Paid |
| **Multiview** | 🟡 Soon | 🟡 TV only | ❌ | ? | ? | 🟡 Paid |
| **Add-ons for movies and shows** | ✅ | 🟡 Not in store builds | ✅ | 🟡 Plugins | ❌ | ❌ |
| **Torrent streaming** | ✅ | ? | ✅ | 🟡 Plugin | ❌ | ❌ |
| **Your own folders** | ✅ | ? | ✅ | ✅ | ✅ | ❌ |
| **Jellyfin, Emby or Plex as a source** | 🟡 Jellyfin | 🟡 Jellyfin, Emby | ❌ | ? | ? | ❌ |
| **Sports view** | ✅ | 🟡 Claimed | ❌ | 🟡 Plugin | 🟡 A guide row | ❌ |
| **Watch together** | 🟡 Soon | ? | 🟡 Paid | 🟡 Not on TV | ✅ | ❌ |
| **Profiles and parental PIN** | ✅ | 🟡 Profiles | 🟡 3 free, 6 paid | ✅ | ✅ | 🟡 PIN paid |
| **Downloads** | ✅ | ? | 🟡 Paid | 🟡 Phones | 🟡 Paid | ❌ |
| **Skip intro** | ✅ | ? | 🟡 Paid | 🟡 Plugin | 🟡 Paid | ❌ |
| **Free with no paywall** | ✅ | ✅ | 🟡 Paid perks | ✅ | ❌ | ❌ |

“?” is where we couldn’t find out. As of December 2026.

## Where it runs

| | zedTV | Tuvora | Stremio | Jellyfin | Plex | Nuvio |
|---|:-:|:-:|:-:|:-:|:-:|:-:|
| **Android phone** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Android / Google TV** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Fire TV (Fire OS)** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Windows** | ✅ | ✅ | ✅ | 🟡 Pre-release | ✅ | 🟡 Beta |
| **macOS** | ✅ | ✅ | ✅ | 🟡 Pre-release | ✅ | 🟡 Beta |
| **iPhone / iPad** | 🟡 Soon | 🟡 TestFlight | 🟡 Sideload | ✅ | ✅ | 🟡 Sideload |
| **Apple TV** | 🟡 Soon | 🟡 TestFlight | 🟡 Sideload | 🟡 Beta | ✅ | ❌ |
| **Linux** | ✅ | 🟡 Beta | ✅ | ✅ | ✅ | 🟡 Beta |
| **Samsung / LG TVs** | 🟡 Soon | ❌ | ✅ | ✅ | ✅ | 🟡 Installer |
| **Roku / consoles** | ❌ | ❌ | ❌ | ✅ | ✅ | ❌ |

As of December 2026.

## Build it

It's written in Rust on [Rune](https://github.com/anomalyco/rune). Every app builds on Linux:

```sh
tools/rune-android.sh --abi arm64-v8a     # phone; armeabi-v7a for a Fire TV
tools/rune-win-linux.sh                   # Windows
tools/rune-mac-linux.sh                   # Mac
tools/rune-linux.sh                       # Linux
```

`clients/rune` is the app, `rust/` what runs inside it, `site/` the website. [AGENTS.md](AGENTS.md) has the rest.

## Thanks

GPL-3.0-or-later (`LICENSE`), derived from [OpenTV Mobile](https://github.com/opentv-mobile/opentv-mobile). Titles and pictures come from TMDB; zedTV uses the TMDB API but is not endorsed or certified by TMDB. More about anime from [AniList](https://anilist.co) and [anime-lists](https://github.com/Fribb/anime-lists) ([Open Database License](https://opendatacommons.org/licenses/odbl/1-0/)). Subtitles from [OpenSubtitles.com](https://opensubtitles.com). The older app, in Kotlin, is at the tag [`compose-final`](https://github.com/jask-aran/jaskTV/tree/compose-final).
