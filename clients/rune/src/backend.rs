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

/// The local time `seconds` from now ("9:41 PM"), for the player's clock and "Ends at".
#[cfg(windows)]
pub use crate::video::wall_time;
#[cfg(target_os = "android")]
pub use crate::android::wall_time;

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
}

/// A track in the file, for the track pickers. `kind` is 0 video, 1 audio, 2 subtitles; `index` is what
/// `select_audio` and `select_subtitle` take.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub index: i32,
    pub kind: i32,
    pub label: String,
    /// Subtitles the engine turns into text for `subtitle_at` (picture subtitles are drawn by the engine, or not).
    pub text_subtitle: bool,
    pub english: bool,
    pub original: bool,
    pub forced: bool,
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
    fn playing(&self) -> bool;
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

    fn tracks(&self) -> Arc<[Track]>;
    /// The `index` of the playing audio track, -1 for none.
    fn audio_track(&self) -> i32;
    fn select_audio(&self, index: i32);
    /// The `index` of the shown subtitle track, -1 for none.
    fn subtitle_track(&self) -> i32;
    /// -1 turns subtitles off.
    fn select_subtitle(&self, index: i32);
    /// The text subtitle showing at `at` seconds.
    fn subtitle_at(&self, at: f64) -> Option<String>;

    /// "4K HDR" and the like, for the player's badge.
    fn badge(&self) -> Option<String>;
    fn reading(&self) -> Option<Reading>;
    /// Label and value rows for the stats panel (`fps`: the measured picture rate).
    fn facts(&self, fps: f64) -> Vec<(&'static str, String)>;
}

/// Starts playing `url` (a server URL that redirects to the file, or the file) at `start` seconds, after `delay` (a
/// provider that was busy may need a moment to let go of the last connection), with this platform's engine.
pub fn open(url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Box<dyn Backend> {
    #[cfg(windows)]
    return Box::new(crate::video::Video::open_after(url, start, waker, prefs, delay));
    #[cfg(target_os = "android")]
    {
        // Media3 ExoPlayer is the sole Android decoder. The Kotlin host is always packaged;
        // host-build failures are reported through the Exo snapshot and fail the item there.
        return Box::new(crate::exo::Exo::open_after(url, start, waker, prefs, delay));
    }
}
