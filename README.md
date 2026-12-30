# zedTV

Your movies, shows and live channels in one app, on your computer, phone and TV.

![zedTV on a TV, a laptop and a phone](.github/zedtv.webp)

**[Try it in your browser, or download it, at zedtv.jask-aran.com](https://zedtv.jask-aran.com)**

- **One library.** Your playlists, Stremio add-ons, Jellyfin and your own folders, side by side. One search finds it wherever it is.
- **Live TV and sport.** A guide, your teams' games first, and the channels showing each one.
- **Every device.** Stop on the TV and carry on from your phone, which is also a remote.
- **Yours.** What you watch and your logins are encrypted before they leave your devices, and an account is optional.

zedTV comes with no movies or channels of its own: you bring yours.

## Get it

| | |
|---|---|
| **Windows** | Unzip it anywhere and open `zedTV.exe` |
| **Mac** | Apple silicon, macOS 15 or newer. The first time, allow it in System Settings, Privacy & Security |
| **Android phone** | Open the APK and allow installing it |
| **Fire TV, Android TV** | In the Downloader app, enter `zedtv.jask-aran.com/app` |

It's early: every version so far is a development version. The first release with all of these isn't out yet; the website has the Mac and TV apps today.

## Build it

It's written in Rust on [Rune](https://github.com/anomalyco/rune). Every app builds on Linux:

```sh
tools/rune-android.sh --abi arm64-v8a     # phone; armeabi-v7a for a Fire TV
tools/rune-win-linux.sh                   # Windows
tools/rune-mac-linux.sh                   # Mac
```

`clients/rune` is the app, `rust/` what runs inside it, `site/` the website. [AGENTS.md](AGENTS.md) has the rest.

## Thanks

GPL-3.0-or-later (`LICENSE`), derived from [OpenTV Mobile](https://github.com/opentv-mobile/opentv-mobile). Titles and pictures come from TMDB; zedTV uses the TMDB API but is not endorsed or certified by TMDB. More about anime from [AniList](https://anilist.co) and [anime-lists](https://github.com/Fribb/anime-lists) ([Open Database License](https://opendatacommons.org/licenses/odbl/1-0/)). Subtitles from [OpenSubtitles.com](https://opensubtitles.com). The older app, in Kotlin, is at the tag [`compose-final`](https://github.com/jask-aran/jaskTV/tree/compose-final).
