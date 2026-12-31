//! The player engine behind one interface, so each platform plays with whatever is fastest there. The screens and the
//! app state only ever hold a `dyn Backend`; `open` picks the engine. On Windows that is FFmpeg playing the file itself
//! (video.rs: D3D11VA, else NVDEC, else threaded software decoding); on Android it is Media3 ExoPlayer
//! (exo.rs), the sole Android decoder. Nothing in the screens changes. The browser has no engine here
//! and plays the server's stream with rune::Player.
//!
//! An engine shows its pictures through the Rune `NativeSurface` it returns from `surface` (shared textures, hardware
//! buffers or CPU planes, whatever the platform's surface takes), and reports everything the player screen reads.
//! All of it is called from the UI thread and must not block: an engine opens, seeks and decodes on threads of its
//! own and wakes the app (the `Waker` passed to `open`) when something changes.

use std::sync::Arc;
use std::time::Duration;

use rune::{NativeSurface, Waker};

use crate::subs::{How, Subtitles};

/// The local time `seconds` from now ("9:41 PM"), for the player's clock and "Ends at".
#[cfg(windows)]
pub use crate::video::wall_time;
#[cfg(target_os = "android")]
pub use crate::android::wall_time;
#[cfg(any(target_os = "macos", feature = "mpv"))]
pub use crate::mac::wall_time;

/// Read-ahead and frame counts, sampled once a second for the stats panel.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub bytes: i64, pub read_to: f64, pub fps: f64, pub shown: u64, pub dropped: u64,
    pub network_bytes: Option<i64>, pub cached_bytes: i64, pub cache_size: i64,
    /// Seconds of contiguous media on disk ahead of the demuxer's position (0: no disk cache).
    pub disk_ahead: f64,
    /// Compressed audio and video packet bytes currently queued in RAM.
    pub ram_bytes: Option<i64>,
    /// The most of them there will be.
    pub ram_limit: i64,
    /// Seconds of the film in memory past `read_to` (film.rs).
    pub ahead: f64,
    pub place: Place,
}

/// Where the file being played is.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Place {
    #[default]
    Internet,
    /// On this device: always there, all of it.
    Here,
    /// The user's own server, on the home network, or reached over the internet from elsewhere.
    Home,
    Away,
}

impl Place {
    pub fn own(self) -> bool { self != Place::Internet }
    pub fn label(self) -> &'static str {
        match self {
            Place::Internet => "Internet",
            Place::Here => "On this device",
            Place::Home => "Your media server · home network",
            Place::Away => "Your media server · over the internet",
        }
    }
}

/// The media key of a server address ("…/api/direct?k=movie%7C…"), as it is written there.
pub fn media_key(url: &str) -> Option<&str> { url.split_once("k=").map(|(_, key)| key.split('&').next().unwrap_or("")) }

/// The address to play: where core's `/api/direct` leads, kept as it is when that says to play from it, and where the
/// file is. The real address matters: its ending says whether it is a playlist of pieces. Asking takes no connection
/// to the provider for longer than core needs to follow its redirect.
///
/// An error for a live stream core won't lead to, which an engine would only ask for again: "HTTP 409" while another
/// device has the playlist's stream, or "HTTP 404" with nothing on it, and what core found ("HTTP 404: clip").
pub fn find(url: &str) -> Result<(String, Place), String> {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| ureq::Agent::config_builder().max_redirects(0).http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(if cfg!(target_os = "android") { 5 } else { 10 }))).build().into());
    // Anything else is the file already, and asking for it would take the provider's one connection.
    if !url.contains("/api/direct?") { return Ok((url.to_string(), Place::Internet)); }
    let Ok(r) = agent.get(&format!("{url}&resolve=1")).call() else { return Ok((url.to_string(), Place::Internet)) };
    let header = |name: &str| r.headers().get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    let status = r.status().as_u16();
    if matches!(status, 404 | 409) && media_key(url).is_some_and(|k| k.starts_with("live%7C")) {
        return Err(header("x-why").map_or_else(|| format!("HTTP {status}"), |why| format!("HTTP {status}: {why}")));
    }
    if r.status().is_redirection() {
        let to = normalize_redirect(url, header("location"));
        let here = to.strip_prefix(crate::net::base().as_str()).is_some_and(|rest| rest.starts_with("/media/"));
        return Ok((to, if here { Place::Here } else { Place::Internet }));
    }
    Ok((url.to_string(), match header("x-place") { Some("home") => Place::Home, Some("away") => Place::Away, _ => Place::Internet }))
}

/// `Location` acceptance for `find`: absolute http/https/rtsp kept (what the engines speak), root-relative resolved
/// against the server base, anything else (empty, other schemes) rejected in favour of the original address.
fn normalize_redirect(original: &str, location: Option<&str>) -> String {
    let Some(loc) = location.filter(|l| !l.is_empty()) else { return original.to_string() };
    if loc.starts_with("http://") || loc.starts_with("https://") || loc.starts_with("rtsp://") {
        loc.to_string()
    } else if loc.starts_with('/') {
        crate::net::located(loc)
    } else {
        original.to_string()
    }
}

/// Of the memory the user gives a film, what the player's own queues of read packets take: the rest is film.rs's.
pub const QUEUES: u64 = 48 << 20;

/// The packet queues' share of a film's `memory_mb`: the fixed `QUEUES`, but never more than half of a small share
/// (a Multiview pane), so queues and film together stay inside what the pane was given.
pub fn queues(memory_mb: u32) -> u64 { QUEUES.min((u64::from(memory_mb) << 20) / 2) }

/// What film.rs may keep of `memory_mb`: all of it but the queues.
pub fn film_share(memory_mb: u32) -> u64 { (u64::from(memory_mb) << 20) - queues(memory_mb) }

/// What one Android ExoHost's own PlayerMemory may hold for a pane with `memory_mb` MB in all, in bytes:
/// `(alone, beside)`. Beside a film or live stream Rust keeps, the player's queues take the same share as `queues`;
/// alone, when Rust holds nothing, twice that, never more than the pane's share. Rust's cache plus ExoHost stays
/// inside `memory_mb`, so Multiview's total remains a real limit on the TV.
pub fn exo_memory(memory_mb: u32) -> (u64, u64) {
    let beside = queues(memory_mb);
    let total = u64::from(memory_mb) << 20;
    ((beside * 2).min(total), beside)
}

/// The film to read `url` through, when it is one: not live, not a playlist of pieces, not a file on this device.
/// `prefs` says how much memory it gets.
pub fn film(url: &str, resolved: &str, place: Place, memory_mb: u32, delay: Duration) -> Option<crate::film::Film> {
    let key = media_key(url).filter(|k| !k.starts_with("live%7C"))?;
    let path = resolved.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    if place == Place::Here || !resolved.starts_with("http") || path.ends_with(".m3u8") || path.ends_with(".mpd") { return None; }
    let film = crate::film::Film::open(key, url, resolved, film_share(memory_mb), delay);
    // Your own server is there whenever it is asked, so a minute of it is plenty.
    if place.own() { film.set_ahead(60.0); }
    Some(film)
}

/// Whether `url` can begin from what was kept of it, so where it is needn't be found out first.
pub fn kept(url: &str) -> bool { media_key(url).is_some_and(|k| !k.starts_with("own%3A") && !crate::film::between(k) && crate::film::kept(k)) }

/// A track in the file, for the track pickers. `kind` is 0 video, 1 audio, 2 subtitles; `index` is what
/// `select_audio` and `select_subtitle` take.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub index: i32,
    pub kind: i32,
    pub label: String,
    /// This device can show it.
    pub readable: bool,
    /// Subtitles that are pictures: they can be moved and scaled, and have no text to style.
    pub picture: bool,
    pub english: bool,
    pub original: bool,
    pub forced: bool,
}

/// The subtitles to begin with, by the Settings choice (`Prefs::subtitles`): -1 for none.
pub fn first_subtitles(tracks: &[Track], mode: u8, english_spoken: bool) -> i32 {
    let all: Vec<_> = tracks.iter().filter(|t| t.kind == 2 && t.readable).map(|t| (t.index, t.english, t.forced, t.label.as_str())).collect();
    crate::subs::to_begin_with(&all, mode, english_spoken)
}

pub trait Backend {
    /// Where the engine puts its pictures; the player screen shows it.
    fn surface(&self) -> &NativeSurface;

    /// Width over height to show the picture at when that isn't the shape of its own size: a file whose pixels aren't
    /// square, as on DVDs. `None` for the rest, and for an engine that shapes its picture itself (ExoPlayer).
    fn shown_aspect(&self) -> Option<f32> { None }

    /// True when the engine presents its picture outside Rune's GPU (Android ExoPlayer: a
    /// `SurfaceView` under a translucent RuneView). The player screen then paints no
    /// `native_surface` quad and keeps its root transparent, so the hardware surface shows
    /// through and Rune draws only the controls over it. Default false (FFmpeg draws into
    /// `surface()`).
    fn overlay(&self) -> bool { false }

    /// True when the engine failed the stream with an unrecoverable unsupported-class error
    /// (Android ExoPlayer: container/manifest/decoder). Poll shows the error directly rather
    /// than retrying or trying another engine.
    fn engine_unsupported(&self) -> bool { false }

    /// Width over height of the picture as it comes, once known, for an engine that shapes it itself.
    fn picture_aspect(&self) -> Option<f32> { None }

    /// The Settings fill preference: true crops to fill, false letterboxes. Default no-op for
    /// engines without a fill mode; exo maps it to its layout resize mode (ZOOM/FIT).
    fn set_fill(&self, _fill: bool) {}

    /// Why it can't play, once it can't.
    fn failed(&self) -> Option<String>;
    /// Until the first picture after opening.
    fn loading(&self) -> bool;
    /// Still opening (no first picture) long after the open started: the open thread is stalled
    /// rather than failed, so `failed()` alone would spin forever. Default: never.
    fn open_timed_out(&self) -> bool { false }
    /// Stopped mid-film for more to arrive, for long enough to say so.
    fn stalled(&self) -> bool { false }
    fn ended(&self) -> bool;
    /// From when to when a live stream can be gone about in, in the time [`Backend::time`] tells. None: it can't be.
    fn held(&self) -> Option<(f64, f64)> { None }
    /// A live stream whose pictures have all been one colour since it opened, for long enough to say so.
    fn black(&self) -> bool { false }
    fn playing(&self) -> bool;
    /// It plays, or would if it had something to play.
    fn going(&self) -> bool { self.playing() }
    /// Seconds into the file, as shown (the picture on screen, not the read-ahead).
    fn time(&self) -> f64;
    /// The last reliable playback position, which may differ from a stalled playback clock.
    fn checkpoint(&self) -> f64 { self.time() }
    /// Named chapters or other markers from the opened stream.
    fn skips(&self) -> (Option<[f64; 2]>, Option<[f64; 2]>) { (None, None) }
    /// The fingerprint tap: decoded audio (8 kHz mono s16) from this engine's own playback, as a
    /// generation counter (bumps on seek/track change), sample totals in the generation, first-frame
    /// media PTS (< 0 until a frame arrives), and copy-outs.
    fn tap_state(&self) -> (u32, u64, u64, f64) { (0, 0, 0, -1.0) }
    fn tap_read(&self, _from: u64, _max: usize) -> Vec<i16> { Vec::new() }
    fn tap32_read(&self, _from: u64, _max: usize) -> Vec<i16> { Vec::new() }
    /// Seconds, 0 while unknown (and for live streams).
    fn duration(&self) -> f64;
    fn speed(&self) -> f64;

    fn set_playing(&self, play: bool);
    fn seek(&self, to: f64);
    fn set_speed(&self, speed: f64);
    /// The ceiling `set_volume` meaningfully accepts: 2.0 where the engine applies
    /// software gain above unity (Windows FFmpeg), 1.0 where it cannot (Android ExoPlayer
    /// clamps at 1.0). The player clamps persisted volume and the slider to
    /// this, so neither promises boost the engine will not deliver. Default 2.0.
    fn volume_max(&self) -> f32 { 2.0 }
    /// 0 to `volume_max`, 0 for muted.
    fn set_volume(&self, volume: f32);

    /// One sound in Multiview: the chosen pane hears `volume`, every other pane is silent. Engines whose mute keeps
    /// the audio clock running (Windows, Mac/Linux, Android) override it; the rest turn their volume down to zero.
    fn set_audible(&self, on: bool, volume: f32) { self.set_volume(if on { volume } else { 0.0 }); }

    /// Changes the playback memory this backend may hold, in MB for (non-mobile, mobile data), without reopening
    /// its stream. Multiview rebalances every pane whenever the pane count changes.
    fn set_memory(&self, _memory: (u32, u32)) {}

    fn tracks(&self) -> Arc<[Track]>;
    /// The `index` of the playing audio track, -1 for none.
    fn audio_track(&self) -> i32;
    fn select_audio(&self, index: i32);
    /// The `index` of the shown subtitle track, -1 for none.
    fn subtitle_track(&self) -> i32;
    /// -1 turns subtitles off.
    fn select_subtitle(&self, index: i32);
    /// The subtitles up at `at` seconds, but for pictures an engine draws itself.
    fn subtitles(&self, at: f64) -> Subtitles;
    /// In how many seconds of the film they next change, for an engine that is asked. One that isn't wakes the app.
    fn subtitles_change(&self, _at: f64) -> Option<f64> { None }
    /// How much later they are, and what becomes of pictures. Said at every poll, so it costs nothing when it's as before.
    fn set_subtitles(&self, how: How);
    /// Width over height of the picture on screen, which subtitles stand on.
    fn frame_aspect(&self) -> Option<f32> { self.shown_aspect().or_else(|| self.picture_aspect()) }

    /// "4K HDR" and the like, for the player's badge.
    fn badge(&self) -> Option<String>;
    fn reading(&self) -> Option<Reading>;
    /// Label and value rows for the stats panel (`fps`: the measured picture rate).
    fn facts(&self, fps: f64) -> Vec<(&'static str, String)>;
}

/// Pane slots a Multiview can play at once: lane 0 is the single player, lanes 1 to 3 the extra panes. Engines lease
/// one lane each, so a new stream in the same lane waits for the old one while other lanes open at once.
pub const LANES: u8 = 4;

/// Keeps a pane slot in 0..LANES, so an engine's per-lane lease is never indexed outside it.
fn clamped(lane: u8) -> u8 { lane.min(LANES - 1) }

/// The engine on this platform, opening on `lane` (already in range).
fn engine(lane: u8, url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Box<dyn Backend> {
    #[cfg(windows)]
    return Box::new(crate::video::Video::open_after_lane(lane, url, start, waker, prefs, delay));
    #[cfg(any(target_os = "macos", feature = "mpv"))]
    return Box::new(crate::mac::Mac::open_after_lane(lane, url, start, waker, prefs, delay));
    #[cfg(target_os = "android")]
    {
        // Media3 ExoPlayer is the sole Android decoder. The Kotlin host is always packaged;
        // host-build failures are reported through the Exo snapshot and fail the item there.
        return Box::new(crate::exo::Exo::open_after_lane(lane, url, start, waker, prefs, delay));
    }
}

/// Clamps the lane, then hands it to the engine. Apart so tests can see the lane an engine is given without opening one.
fn opened(lane: u8, url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration,
    open: impl FnOnce(u8, String, f64, Option<Waker>, crate::prefs::Prefs, Duration) -> Box<dyn Backend>) -> Box<dyn Backend> {
    open(clamped(lane), url, start, waker, prefs, delay)
}

/// Starts playing `url` in pane slot `lane` (0..LANES), as [`open`] does for the first player.
pub fn open_lane(lane: u8, url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Box<dyn Backend> {
    opened(lane, url, start, waker, prefs, delay, engine)
}

/// Starts playing `url` (a server URL that redirects to the file, or the file) at `start` seconds, after `delay` (a
/// provider that was busy may need a moment to let go of the last connection), with this platform's engine.
pub fn open(url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Box<dyn Backend> {
    open_lane(0, url, start, waker, prefs, delay)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backend that only listens to volume, to see what `set_audible` asks of an engine without one of its own.
    struct Ear { surface: NativeSurface, heard: std::sync::Mutex<Vec<f32>> }
    impl Ear {
        fn new() -> Ear { Ear { surface: NativeSurface::new(), heard: std::sync::Mutex::new(Vec::new()) } }
        fn heard(&self) -> Vec<f32> { self.heard.lock().unwrap().clone() }
    }
    impl Backend for Ear {
        fn surface(&self) -> &NativeSurface { &self.surface }
        fn failed(&self) -> Option<String> { None }
        fn loading(&self) -> bool { false }
        fn ended(&self) -> bool { true }
        fn playing(&self) -> bool { false }
        fn time(&self) -> f64 { 0.0 }
        fn duration(&self) -> f64 { 0.0 }
        fn speed(&self) -> f64 { 1.0 }
        fn set_playing(&self, _play: bool) {}
        fn seek(&self, _to: f64) {}
        fn set_speed(&self, _speed: f64) {}
        fn set_volume(&self, volume: f32) { self.heard.lock().unwrap().push(volume); }
        fn tracks(&self) -> Arc<[Track]> { Vec::new().into() }
        fn audio_track(&self) -> i32 { -1 }
        fn select_audio(&self, _index: i32) {}
        fn subtitle_track(&self) -> i32 { -1 }
        fn select_subtitle(&self, _index: i32) {}
        fn subtitles(&self, _at: f64) -> Subtitles { Subtitles::default() }
        fn set_subtitles(&self, _how: How) {}
        fn badge(&self) -> Option<String> { None }
        fn reading(&self) -> Option<Reading> { None }
        fn facts(&self, _fps: f64) -> Vec<(&'static str, String)> { Vec::new() }
    }

    #[test]
    fn a_silent_pane_gets_no_volume_and_hearing_it_again_gets_what_was_asked_for() {
        let ear = Ear::new();
        ear.set_audible(false, 0.8);
        ear.set_audible(true, 0.8);
        ear.set_audible(false, 0.8);
        ear.set_audible(true, 0.35);
        // Silence is 0.0 even with a user volume; coming back gives that volume, neither lost nor boosted.
        assert_eq!(ear.heard(), vec![0.0, 0.8, 0.0, 0.35]);
    }

    #[test]
    fn a_lane_past_the_last_one_is_kept_in_range() {
        assert_eq!(LANES, 4);
        for lane in 0..=255u8 { assert_eq!(clamped(lane), lane.min(LANES - 1)); }
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        for lane in [0, 3, 4, 9, 255] {
            let got = seen.clone();
            let _ = opened(lane, String::new(), 0.0, None, Default::default(), Duration::ZERO, move |lane, _, _, _, _, _| {
                got.lock().unwrap().push(lane);
                Box::new(Ear::new())
            });
        }
        assert_eq!(*seen.lock().unwrap(), vec![0, 3, 3, 3, 3]);
    }

    #[test]
    fn the_single_player_opens_on_lane_zero_as_before() {
        // `open` hands lane 0 to `opened`: the same slot, the same call as before lanes existed.
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let got = seen.clone();
        let _ = opened(0, "http://127.0.0.1/x".into(), 0.0, None, Default::default(), Duration::ZERO, move |lane, _, _, _, _, _| {
            got.lock().unwrap().push(lane);
            Box::new(Ear::new())
        });
        assert_eq!(*seen.lock().unwrap(), vec![0]);
    }

    #[test]
    fn redirect_location_normalization() {
        let orig = "http://127.0.0.1:7000/api/direct?k=live%7C1";
        // Absolute provider URLs keep their extension (the whole point for HLS/DASH).
        assert_eq!(normalize_redirect(orig, Some("https://cdn.example/x.m3u8")),
            "https://cdn.example/x.m3u8");
        assert_eq!(normalize_redirect(orig, Some("http://cdn.example/x.mpd")),
            "http://cdn.example/x.mpd");
        assert_eq!(normalize_redirect(orig, Some("rtsp://cam/live")), "rtsp://cam/live");
        // Root-relative goes against the server base (own: files).
        let rel = normalize_redirect(orig, Some("/media/7/file.mkv"));
        assert!(rel.ends_with("/media/7/file.mkv") && rel != orig);
        // Core already put the token on: it isn't put on twice.
        let own = normalize_redirect(orig, Some("/s/token/media/7/file.mkv"));
        assert!(own.starts_with("http://") && own.ends_with("/s/token/media/7/file.mkv") && own.matches("/s/").count() == 1);
        // Missing/empty/other-scheme Locations keep the original URL.
        assert_eq!(normalize_redirect(orig, None), orig);
        assert_eq!(normalize_redirect(orig, Some("")), orig);
        assert_eq!(normalize_redirect(orig, Some("ftp://x/y")), orig);
        assert_eq!(normalize_redirect(orig, Some("relative/path")), orig);
    }

    #[test]
    fn an_exo_host_share_fits_inside_the_rust_cache_and_pane_budget() {
        // Default single-player budgets restore the old 96 MB alone / 48 MB beside caps.
        for mb in [100u32, 128, 150, 256, 300, 448, 768, 2048] {
            let (alone, beside) = exo_memory(mb);
            assert_eq!((alone, beside), ((96u64 << 20).min(u64::from(mb) << 20), 48u64 << 20), "{mb}");
        }
        // A TV Multiview pane: 32 MB Wi-Fi, 24 MB mobile. Film/live in Rust plus ExoPlayer fit the share, and alone fits it too.
        let mib = |n: u64| n << 20;
        for (mb, film, alone, beside) in [
            (32u32, mib(16), mib(32), mib(16)), (24, mib(12), mib(24), mib(12)), (42, mib(21), mib(42), mib(21)),
            // An odd share halves exactly in bytes: 12.5 MB each for Rust and ExoPlayer.
            (25, 13_107_200, mib(25), 13_107_200),
        ] {
            let (a, b) = exo_memory(mb);
            let share = mib(u64::from(mb));
            assert_eq!((a, b), (alone, beside), "{mb}");
            assert_eq!(film_share(mb), film, "{mb}: Rust takes the rest of the share");
            assert!(a <= share && film_share(mb) + b <= share, "{mb}: ExoPlayer inside the pane");
            assert!(b <= a, "{mb}");
        }
        // Four panes on the low-memory TV: Rust caches and all four ExoHosts together stay within the TV total.
        let total = crate::multiview::TV_MULTIVIEW_MB;
        let mut sum = 0u64;
        for _ in 0..4 {
            let share = total / 4;
            let (_, beside) = exo_memory(share);
            sum += film_share(share) + beside;
        }
        assert!(sum <= u64::from(total) << 20, "{sum} over the TV total");
    }
}
