//! The Android player engine: Media3 ExoPlayer in the Kotlin host
//! (`clients/rune/android/src/ExoHost.kt`), presenting through its own `SurfaceView` under a
//! translucent RuneView — MediaCodec decodes straight to the hardware plane with no GPU copy,
//! no AHB hand-off and no per-frame Rune present (the `overlay()` mode in backend.rs). It is the
//! sole Android decoder on phones and TVs; there is no engine switch or fallback.
//!
//! Plumbing: this struct is the `Backend` the screens already talk to. Each pane slot (0..4) has
//! its own Kotlin ExoHost and generation; opening posts to the Android main thread (ExoPlayer is
//! main-thread only) through the JNI statics in android.rs; state comes back as a cached
//! pipe-separated snapshot line the host republishes from its player listener (see `Snapshot`),
//! so UI-thread reads are cheap volatile-string parses.
//! Pictures never enter Rune: `surface()` returns a dummy `NativeSurface` that is never pushed
//! to, and the player screen skips its `native_surface` quad in overlay mode (ui.rs), keeping
//! its root transparent so the SurfaceView shows through. Subtitles are drawn by
//! Rune (text, which Subtitles.kt hands over as it comes up: `subtitles_shown`) and by Media3's
//! `SubtitleView` inside the host (pictures, over the video surface and under RuneView).
//!
//! Deliberate limits (none affect basic playback):
//! - The audio fingerprint tap (`tap_state`/`tap_read`) keeps the trait default (empty), so
//!   fingerprint-based intro/credits detection does not collect samples under exo. That matches
//!   Android mpv today, which never implemented the tap either (trait default there too);
//!   ranges core already detected (`/api/skips`) still drive the skip buttons.
//! - Fill preference is wired through `Backend::set_fill` (ZOOM crop vs FIT letterbox in the
//!   host's AspectRatioFrameLayout, initial value from `prefs.fill` in the open request).
//! - Volume above 1.0 (the 0..2 boost range) clamps to 1.0: ExoPlayer's volume ceiling is 1.0.
//! - `forced` comes from Media3's `Format.selectionFlags` (host wire field 8); `original`
//!   has no Media3 equivalent and stays false.
//! - Error text is English-only in the Kotlin host (the Rune APK has no string resources for
//!   player errors yet); the leading HTTP code is kept ("5XX: 503") so poll's busy-provider
//!   retry detection works unchanged.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rune::{NativeSurface, Waker};

use crate::backend::{self, Backend, Place, Reading, Track};
use crate::subs::{self, Cue, How, Subtitles};

/// User-Agent sent for every exo load (the Rune backend carries no per-source UA today, and
/// the server's /api/direct redirect target accepts the default).
use crate::remote::USER_AGENT;

/// Pane slots on Android: one Kotlin ExoHost per lane, matching `JaskActivity.EXO_SLOTS`.
const SLOTS: usize = backend::LANES as usize;

/// One generation counter for every slot: a generation is never reused, so a snapshot or subtitle line
/// from another slot (or an older opener on the same slot) can never match. Each `Exo` carries its slot.
static NEXT_GEN: AtomicI32 = AtomicI32::new(1);
/// The item the app stopped under, per slot, which frame-rate matching must then not start.
static STOPPED_GENS: [AtomicI32; SLOTS] = [const { AtomicI32::new(0) }; SLOTS];
/// Frame rates found so far, by address, so opening one again changes the display at once.
static KNOWN_RATES: Mutex<Vec<(String, f32)>> = Mutex::new(Vec::new());

/// Per-slot opener and subtitle state. `generation` is the slot's latest open (0 = none), so a snapshot or subtitle
/// line from a closed or superseded opener is ignored and the text belongs to one pane only. `redraw` wakes that
/// pane's app.
struct SlotSubs {
    generation: i32,
    script: Option<Arc<subs::Script>>,
    cues: Vec<Cue>,
    redraw: Option<Waker>,
}

impl SlotSubs {
    const EMPTY: SlotSubs = SlotSubs { generation: 0, script: None, cues: Vec::new(), redraw: None };
}

static SUBS: Mutex<[SlotSubs; SLOTS]> = Mutex::new([const { SlotSubs::EMPTY }; SLOTS]);

fn lock_subs() -> MutexGuard<'static, [SlotSubs; SLOTS]> { SUBS.lock().unwrap_or_else(|e| e.into_inner()) }

/// Registers `generation` as the slot's latest opener and its waker, dropping any old opener's subtitle state. Returns
/// whether the slot was free and whether no other slot was open, checked under one lock so two first opens cannot
/// both look fresh.
fn open_slot(slot: u8, generation: i32, redraw: Option<Waker>) -> (bool, bool) {
    let mut subs = lock_subs();
    let idx = usize::from(slot);
    let sole = subs.iter().enumerate().all(|(i, s)| i == idx || s.generation == 0);
    let Some(s) = subs.get_mut(idx) else { return (false, false); };
    let fresh = s.generation == 0;
    *s = SlotSubs { generation, script: None, cues: Vec::new(), redraw };
    (fresh, sole)
}

/// Clears the slot when `generation` is still its latest opener; returns whether no slot has an opener left, calling
/// `on_last` while the state is still locked so a new pane cannot open between the check and the host being told.
fn release_slot(slot: u8, generation: i32, on_last: impl FnOnce()) -> Option<bool> {
    let mut subs = lock_subs();
    let s = subs.get_mut(usize::from(slot))?;
    if s.generation != generation { return None; }
    *s = SlotSubs::EMPTY;
    let none = subs.iter().all(|s| s.generation == 0);
    if none { on_last(); }
    Some(none)
}

/// Whether `slot` is the only slot with an open generation: display rate matching only runs then.
fn sole_open(slot: u8) -> bool {
    let subs = lock_subs();
    subs.iter().enumerate().all(|(i, s)| i == usize::from(slot) || s.generation == 0)
}

/// A snapshot line read from `slot`, parsed only while `slot`'s opener is still `generation`: a line from another
/// slot or another opener reads as the waiting default.
fn snapshot_for(slot: u8, generation: i32, line: &str) -> Snapshot {
    let current = {
        let subs = lock_subs();
        generation != 0 && subs.get(usize::from(slot)).is_some_and(|s| s.generation == generation)
    };
    if !current { return Snapshot::default(); }
    Snapshot::parse(line, generation)
}

/// Pauses every slot's open pane (the app stopped: home, screen off, PiP closed). No-op when no slot has an opener.
/// Called from outside.rs `gone`.
pub(crate) fn pause_now() {
    let gens: Vec<(u8, i32)> = {
        let subs = lock_subs();
        subs.iter().enumerate().filter_map(|(i, s)| (s.generation != 0).then_some((i as u8, s.generation))).collect()
    };
    if gens.is_empty() { return; }
    for (slot, generation) in gens {
        STOPPED_GENS[usize::from(slot)].store(generation, Ordering::Release);
        crate::android::exo_set_playing_slot(slot, generation, false);
    }
    // It may be ended from here on, so keep what it has of the film now.
    std::thread::spawn(crate::film::keep_all);
}

/// A seek target clamped for the checkpoint and the host seek (seconds): finite, never negative.
/// Seek-to-zero is a real target (restart), so 0.0 stays 0.0 rather than reading as "no seek".
fn clamp_seek(to: f64) -> f64 {
    if to.is_finite() { to.max(0.0) } else { 0.0 }
}

/// Whether an in-flight seek has landed, per a host snapshot: the reported position reached the
/// target (within a second, for keyframe/reporting jitter), or the wait expired (the seek
/// failed or the live edge refused it, so normal checkpoint following resumes).
fn seek_resolved(target_ms: i64, pos_ms: i64, expired: bool) -> bool {
    expired || (pos_ms - target_ms).abs() <= 1000
}

/// Whether a snapshot with no rendered first frame is nevertheless loaded because the item is
/// audio-only: ExoPlayer is READY and playing (or wants to play), an audio track exists, and
/// no video track does, so no frame will ever arrive. Track rows are the primary evidence;
/// with none published yet, READY + playing + no video size + an audio codec says the same.
fn audio_only_loaded(s: &Snapshot, has_audio: bool, has_video: bool) -> bool {
    if s.state != 3 || !(s.is_playing || s.play_when_ready) { return false; }
    (has_audio && !has_video) || (!has_video && s.video_w == 0 && !s.audio_codec.is_empty())
}

/// The frame rate `Reading.fps` reports: the container-declared rate when the host knows it
/// (stable, and what Stream info should show), else the measured rate.
fn reading_fps(declared_milli: i32, measured_milli: i32) -> f64 {
    if declared_milli > 0 { declared_milli as f64 / 1000.0 } else { measured_milli as f64 / 1000.0 }
}

/// A codec name a person can read in Stream info, from Media3's `codecs` string (e.g.
/// `hvc1.1.6.L93.B0`, `avc1.640028`, `av01.0.05M.08`) or its mime type when that is all there
/// is (`video/hevc`, `audio/mp4a-latm`). Unknown codecs keep their upper-cased raw name.
fn pretty_codec(raw: &str) -> String {
    let u = raw.trim().to_uppercase();
    if u.contains("HEVC") || u.contains("HVC1") {
        "HEVC".into()
    } else if u.contains("AV01") {
        "AV1".into()
    } else if u.contains("AVC") || u.contains("H264") || u.contains("H.264") {
        "H.264".into()
    } else if u.contains("MP4A") {
        "AAC".into()
    } else if u.contains("EC-3") || u.contains("EAC3") {
        "E-AC-3".into()
    } else if u.contains("AC-3") {
        "AC-3".into()
    } else if u.contains("OPUS") {
        "Opus".into()
    } else if u.contains("VORBIS") {
        "Vorbis".into()
    } else if u.contains("FLAC") {
        "FLAC".into()
    } else if u.contains("MP3") {
        "MP3".into()
    } else if let Some((_, rest)) = u.split_once('/') {
        rest.to_string()
    } else {
        u
    }
}

/// One parsed host snapshot. Wire format (Kotlin `ExoHost.publishSnapshot`, `|`-separated,
/// strings sanitised of `|`/newlines by the host):
/// `generation|posMs|durMs|bufMs|state|isPlaying|playWhenReady|firstFrame|videoW|videoH|hdr|rendered|
/// dropped|fpsMilli|declaredFpsMilli|speedMilli|bytesLoaded|vBitrate|aBitrate|errorCode|
/// errorText|videoCodec|audioCodec|ramBytes|ramLimit|black|heldFrom|heldTo|refusedWith`
/// `state` is Media3 `Player.STATE_*` (1 idle, 2 buffering, 3 ready, 4 ended); `hdr` is
/// 0 SDR, 1 HDR10/PQ, 2 HLG. `live` is false for the "waiting for my generation" default
/// snapshot (the host still shows a previous item, or none, under this opener's generation).
#[derive(Clone)]
#[allow(dead_code)] // play_when_ready/error_code are parsed for completeness/diagnostics, not yet read
struct Snapshot {
    live: bool,
    pos_ms: i64,
    dur_ms: i64,
    buf_ms: i64,
    state: i32,
    is_playing: bool,
    play_when_ready: bool,
    first_frame: bool,
    video_w: i32,
    video_h: i32,
    hdr: i32,
    rendered: i64,
    dropped: i64,
    fps_milli: i32,
    declared_fps_milli: i32,
    speed_milli: i32,
    bytes_loaded: i64,
    video_bitrate: i64,
    audio_bitrate: i64,
    error_code: i32,
    error_text: String,
    video_codec: String,
    audio_codec: String,
    /// What the film holds in memory, ahead and behind, and the most it may.
    ram: i64,
    ram_limit: i64,
    /// Nothing but one colour since a live stream opened.
    black: bool,
    /// Of a live stream in memory, from when to when it is held (ms, as `pos_ms`).
    held_from: i64,
    held_to: i64,
    /// The status its last request was refused with, while it goes on asking by itself; 0 once one is answered.
    refused: i32,
}

impl Default for Snapshot {
    fn default() -> Snapshot {
        Snapshot {
            live: false, pos_ms: 0, dur_ms: -1, buf_ms: 0, state: 1,
            is_playing: false, play_when_ready: false, first_frame: false,
            video_w: 0, video_h: 0, hdr: 0, rendered: 0, dropped: 0,
            fps_milli: 0, declared_fps_milli: 0, speed_milli: 1000,
            bytes_loaded: 0, video_bitrate: 0, audio_bitrate: 0,
            error_code: 0, error_text: String::new(), video_codec: String::new(), audio_codec: String::new(), ram: 0, ram_limit: 0, black: false, held_from: 0, held_to: 0, refused: 0,
        }
    }
}

impl Snapshot {
    fn parse(line: &str, generation: i32) -> Snapshot {
        let f: Vec<&str> = line.split('|').collect();
        let get = |i: usize| f.get(i).copied().unwrap_or("");
        let num = |i: usize| get(i).trim().parse::<i64>().unwrap_or(0);
        let flag = |i: usize| get(i).trim() == "1";
        let s_gen = get(0).trim().parse::<i32>().unwrap_or(-1);
        let mut s = Snapshot {
            live: s_gen == generation,
            pos_ms: num(1),
            dur_ms: num(2),
            buf_ms: num(3),
            state: num(4) as i32,
            is_playing: flag(5),
            play_when_ready: flag(6),
            first_frame: flag(7),
            video_w: num(8) as i32,
            video_h: num(9) as i32,
            hdr: num(10) as i32,
            rendered: num(11),
            dropped: num(12),
            fps_milli: num(13) as i32,
            declared_fps_milli: num(14) as i32,
            speed_milli: num(15) as i32,
            bytes_loaded: num(16),
            video_bitrate: num(17),
            audio_bitrate: num(18),
            error_code: num(19) as i32,
            error_text: get(20).trim().to_string(),
            video_codec: get(21).trim().to_string(),
            audio_codec: get(22).trim().to_string(),
            ram: num(23),
            ram_limit: num(24),
            black: flag(25),
            held_from: num(26),
            held_to: num(27),
            refused: num(28) as i32,
            ..Default::default()
        };
        if !s.live {
            // Another generation's numbers must never leak into this opener's readings.
            let live = s.live;
            s = Snapshot::default();
            s.live = live;
        }
        if s.speed_milli <= 0 { s.speed_milli = 1000; }
        s
    }

    fn fps(&self) -> f64 { self.fps_milli as f64 / 1000.0 }
}

/// One row of the host's track list (wire format in android.rs `exo_tracks_slot`): Media3 group and
/// in-group indices plus the UI row. Opacity to the screens: the flat position in the full list
/// is the `Track.index` they hand back to `select_audio`/`select_subtitle` (same convention as
/// mpv's track-list ids).
#[derive(Clone)]
struct TrackRow {
    kind: i32,
    group: i32,
    index: i32,
    selected: bool,
    supported: bool,
    lang: String,
    label: String,
    /// Media3 `Format.selectionFlags` (host field 8, absent in older lines: 0).
    flags: i32,
    picture: bool,
}

fn parse_tracks(text: &str) -> Vec<TrackRow> {
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split('|').collect();
        if f.len() < 7 { continue; }
        let num = |i: usize| f.get(i).copied().unwrap_or("").trim().parse::<i32>().unwrap_or(0);
        let kind = num(0);
        if !(0..=2).contains(&kind) { continue; }
        out.push(TrackRow {
            kind,
            group: num(1),
            index: num(2),
            selected: f.get(3).copied().unwrap_or("").trim() == "1",
            supported: f.get(4).copied().unwrap_or("").trim() == "1",
            lang: f.get(5).copied().unwrap_or("").trim().to_string(),
            label: f.get(6).copied().unwrap_or("").trim().to_string(),
            flags: num(7),
            picture: num(8) == 1,
        });
    }
    out
}

/// Whether `url` (a server `/api/direct?k=<media key>` URL) is a live stream. The backend
/// carries no is-live flag (mpv detects it from the stream), so exo reads the media key's
/// prefix back off the URL the callers already built (`live|` percent-encoded).
fn url_is_live(url: &str) -> bool {
    let Some((_, k)) = url.split_once("k=") else { return false };
    k.starts_with("live%7C") || k.starts_with("live%7c") || k.starts_with("live|")
}

/// The frame rate a container declares, else the measured one, snapped to a standard rate
/// (the same table Android's frame-rate matching uses).
fn snap_fps(f: f64) -> Option<f32> {
    const RATES: [f64; 10] = [23.976, 24.0, 25.0, 29.97, 30.0, 47.952, 48.0, 50.0, 59.94, 60.0];
    let best = RATES.iter().copied().min_by(|a, b| (a - f).abs().total_cmp(&(b - f).abs()))?;
    ((best - f).abs() / best < 0.015).then_some(best as f32)
}

/// Whether a first picture has been waited for long enough, `open` seconds after it was asked for and `quiet` since
/// anything came of it. A live stream has others to go to, and one that will play has mostly begun within three.
fn too_slow(live: bool, open: f64, quiet: f64) -> bool { open > 20.0 || live && (open > 15.0 || open > 8.0 && quiet > 4.0) }

/// A provider's word that its one connection is taken: waiting helps, and another of its streams doesn't.
fn taken(status: i32) -> bool { u16::try_from(status).is_ok_and(jasktv_core::codes::taken) }

/// The styles of the ASS tracks met lately, by their numbers in Subtitles.kt.
static SCRIPTS: Mutex<Vec<(i32, Arc<subs::Script>)>> = Mutex::new(Vec::new());

pub(crate) fn subtitle_script(id: i32, head: &str) {
    let mut all = SCRIPTS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|s| s.0 != id);
    // A file with more ASS tracks than this has them in one style.
    if all.len() >= 64 { all.remove(0); }
    all.push((id, Arc::new(subs::Script::of(head))));
}

/// They come when they are to be up (the renderer in Subtitles.kt has the timing), so there is no asking for a time.
pub(crate) fn subtitles_shown(generation: i32, at: f64, lines: &str) {
    let (mut script, mut cues) = (None, Vec::new());
    for (id, event) in lines.lines().filter_map(|l| l.split_once('\t')) {
        let id = id.parse::<i32>().unwrap_or(0);
        if id != 0 && script.is_none() { script = SCRIPTS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|s| s.0 == id).map(|s| s.1.clone()); }
        cues.push(Cue { from: at, to: f64::INFINITY, event: event.to_string() });
    }
    if generation == 0 {
        // Muting the chosen pane clears the text everywhere; each open pane is woken to repaint. The open generations
        // stay, so snapshots keep coming while no subtitle is up.
        let wake: Vec<Waker> = {
            let mut subs = lock_subs();
            for s in subs.iter_mut() { s.script = None; s.cues.clear(); }
            subs.iter().filter_map(|s| s.redraw.clone()).collect()
        };
        for w in wake { w(); }
        return;
    }
    let wake = {
        let mut subs = lock_subs();
        // Only the slot whose current opener is `generation` may show text; a stale pane's line is ignored.
        let Some(slot) = subs.iter().position(|s| s.generation == generation) else { return; };
        let up = &mut subs[slot];
        // The same line may come again with a later time. It is the same line.
        if up.script == script && up.cues.iter().map(|c| &c.event).eq(cues.iter().map(|c: &Cue| &c.event)) { return; }
        up.script = script;
        up.cues = cues;
        up.redraw.clone()
    };
    if let Some(w) = wake { w(); }
}

pub struct Exo {
    /// Never pushed to (the picture lives in the host's SurfaceView); kept for the trait.
    surface: NativeSurface,
    /// Pane slot (0..`backend::LANES`): the Kotlin ExoHost, SurfaceView and subtitle state this player owns.
    slot: u8,
    generation: i32,
    start: f64,
    opened_at: Instant,
    is_live: bool,
    /// What had been read when that last changed (-1 before ExoPlayer has it).
    came: Mutex<(i64, Instant)>,
    closed: Arc<AtomicBool>,
    want_playing: Arc<AtomicBool>,
    /// This pane's volume, and whether it is the chosen (audible) pane. Only the chosen pane asks for audio focus.
    volume: Arc<AtomicU32>,
    audible: Arc<AtomicBool>,
    /// The display is being matched to the file: black with the loading ring, nothing playing that can be seen or heard.
    matching: Arc<AtomicBool>,
    /// Where playback starts once it is (`f64` bits): the opening position, or wherever was sought to meanwhile.
    begin_at: Arc<AtomicU64>,
    early: Arc<Mutex<Option<String>>>,
    snap_cache: Mutex<(Instant, Arc<Snapshot>)>,
    tracks_cache: Mutex<(Instant, Arc<[TrackRow]>)>,
    checkpoint_bits: AtomicU64,
    /// The seek target while a seek is in flight (ms + when issued): snapshots keep reporting
    /// the pre-seek position until it lands, and checkpoint must not follow those (see `snap`).
    pending_seek: Mutex<Option<(i64, Instant)>>,
    /// Since when it has been waiting for more of the file, with a picture already up.
    waiting_since: Mutex<Option<Instant>>,
    /// The film in memory, and where it is from, once the open thread knows.
    film: Arc<Mutex<(Option<Arc<crate::film::Film>>, Place)>>,
    /// Playback memory in MB for (non-mobile, mobile data), shared with the open thread and rebalanced in place.
    memory: Arc<Mutex<(u32, u32)>>,
    /// The live stream in memory.
    live: Arc<Mutex<Option<Arc<crate::live_store::LiveStore>>>>,
    /// What the host was last told of subtitles.
    how: Mutex<Option<How>>,
    /// The subtitles to begin with (`Prefs::subtitles`), until they have been chosen.
    begin_with: AtomicI32,
}

impl Exo {
    /// Opens in pane slot `lane` (0..`backend::LANES`): each slot has its own Kotlin ExoHost, SurfaceView and
    /// generation fence. Generations never repeat across slots, so snapshots and subtitles cannot cross panes.
    pub fn open_after_lane(lane: u8, url: String, start: f64, waker: Option<Waker>, prefs: crate::prefs::Prefs, delay: Duration) -> Exo {
        let lane = lane.min(backend::LANES - 1);
        let generation = NEXT_GEN.fetch_add(1, Ordering::AcqRel);
        let (fresh, sole) = open_slot(lane, generation, waker.clone());
        // A plain single open starts filling the frame again; a retry or a pane joining others keeps the bounds it had.
        if lane == 0 && fresh && sole { crate::android::exo_reset_bounds(lane); }
        // Lane 0 is the single player or the first pane, so it starts audible; extra lanes wait for `set_audible`.
        let sound = Arc::new(AtomicBool::new(lane == 0));
        let me = Exo {
            surface: NativeSurface::new(),
            slot: lane,
            generation,
            start,
            opened_at: Instant::now() + delay,
            is_live: url_is_live(&url),
            came: Mutex::new((-1, Instant::now() + delay)),
            closed: Arc::new(AtomicBool::new(false)),
            want_playing: Arc::new(AtomicBool::new(true)),
            volume: Arc::new(AtomicU32::new(prefs.volume.to_bits())),
            audible: sound.clone(),
            // Only a TV with one pane changes its display's rate (JaskActivity.matchFrameRate).
            matching: Arc::new(AtomicBool::new(prefs.match_frame_rate && crate::ui::tv_layout() && sole)),
            begin_at: Arc::new(AtomicU64::new(start.to_bits())),
            early: Arc::default(),
            snap_cache: Mutex::new((Instant::now() - Duration::from_secs(1), Arc::new(Snapshot::default()))),
            tracks_cache: Mutex::new((Instant::now() - Duration::from_secs(1), Arc::from(Vec::<TrackRow>::new()))),
            checkpoint_bits: AtomicU64::new(start.to_bits()),
            pending_seek: Mutex::new(None),
            waiting_since: Mutex::new(None),
            film: Arc::default(),
            live: Arc::default(),
            how: Mutex::new(None),
            begin_with: AtomicI32::new(i32::from(prefs.subtitles)),
            memory: Arc::new(Mutex::new((prefs.film_memory(false), prefs.film_memory(true)))),
        };
        let (film, memory, live) = (me.film.clone(), me.memory.clone(), me.live.clone());
        let (early, closed, want) = (me.early.clone(), me.closed.clone(), me.want_playing.clone());
        let (volume, audible, matching, begin_at) = (me.volume.clone(), me.audible.clone(), me.matching.clone(), me.begin_at.clone());
        crate::android::exo_set_memory_slot(lane, *me.memory.lock().unwrap());
        let audio_lang: &'static str = if prefs.audio_language == 1 { "en" } else { "" };
        let subs_mode = i32::from(prefs.subtitles);
        let fill = prefs.fill;
        std::thread::Builder::new().name("exo-open".into()).spawn(move || {
            std::thread::sleep(delay);
            if closed.load(Ordering::Acquire) { return; }
            let is_live = url_is_live(&url);
            let give_up = |why: String| {
                matching.store(false, Ordering::Release);
                *early.lock().unwrap() = Some(why);
                if let Some(w) = &waker { w(); }
            };
            // Find the real address first: HLS and DASH are told by its ending. is_live keys off the original. What was
            // kept of a film is enough to start on without, and leads to the rest by itself.
            let (resolved, place) = if backend::kept(&url) { (url.clone(), Place::Internet) } else {
                match backend::find(&url) { Ok(found) => found, Err(why) => return give_up(why) }
            };
            // The probe can take seconds: re-check closed/drop before opening anything, so a
            // user who already backed out never gets resurrected audio/overlay. (The Kotlin
            // tombstone covers the remaining race where close posts first anyway.)
            if closed.load(Ordering::Acquire) { return; }
            let used = *memory.lock().unwrap();
            let opening = backend::film(&url, &resolved, place, used.0, Duration::ZERO).map(Arc::new);
            if let Some(opening) = &opening { crate::android::play_film(&resolved, opening, used); }
            *film.lock().unwrap() = (opening, place);
            let latest = *memory.lock().unwrap();
            if latest != used {
                if let Some(opening) = film.lock().unwrap().0.clone() { crate::android::set_film_memory(&opening, latest); }
            }
            if closed.load(Ordering::Acquire) { film.lock().unwrap().0 = None; crate::android::drop_films(); return; }
            // A live stream in pieces is kept as it comes, to go back in. Its list is asked for once either way; one that
            // can't be kept is ExoPlayer's to read, and to say what's wrong with.
            let mut address = resolved.clone();
            let mut pieces = None;
            if is_live && resolved.split('?').next().is_some_and(|p| p.ends_with(".m3u8")) {
                let used = *memory.lock().unwrap();
                let store = Arc::new(crate::live_store::LiveStore::open(&resolved, USER_AGENT, backend::film_share(used.0)));
                *live.lock().unwrap() = Some(store.clone());
                let ready = store.ready(Duration::from_secs(8));
                if ready { address = crate::android::play_live(&store, used); } else { *live.lock().unwrap() = None; }
                let latest = *memory.lock().unwrap();
                if ready && latest != used { crate::android::set_live_memory(&store, latest); }
                if closed.load(Ordering::Acquire) { *live.lock().unwrap() = None; crate::android::drop_films(); return; }
                // Still being asked: ExoPlayer would ask over a second connection, which the provider may not allow.
                if !ready && store.unanswered() { return give_up("5XX: open timed out".into()); }
                if ready { pieces = Some(Arc::downgrade(&store)); }
            }
            let opened = crate::android::exo_open_slot(
                lane, generation, &address, USER_AGENT, (start.max(0.0) * 1000.0) as i64,
                is_live, audio_lang, subs_mode, "", fill, audible.load(Ordering::Acquire),
                f32::from_bits(volume.load(Ordering::Relaxed)).clamp(0.0, 1.0),
            );
            match opened {
                Ok(()) => {
                    crate::android::exo_set_audible(lane, generation, audible.load(Ordering::Acquire), f32::from_bits(volume.load(Ordering::Relaxed)).clamp(0.0, 1.0));
                    // A pause issued while the probe/open was in flight (UI toggle, `pause_now`
                    // on backgrounding) predates the host's playWhenReady=true: replay the stored
                    // intent (true on a fresh open) so it is honored rather than discarded.
                    // While the display is matched it only loads.
                    let held = matching.load(Ordering::Acquire);
                    // Nor when the app was left meanwhile: the host dropped that pause, not knowing this stream yet.
                    let left = STOPPED_GENS[usize::from(lane)].load(Ordering::Acquire) == generation;
                    crate::android::exo_set_playing_slot(lane, generation, want.load(Ordering::Acquire) && !held && !left);
                    if held {
                        if sole_open(lane) {
                            match_frame_rate(&Matching { slot: lane, generation, url: &url, live: is_live, pieces, closed: &closed, want: &want, volume: &volume, audible: &audible, begin_at: &begin_at });
                        }
                        matching.store(false, Ordering::Release);
                        if !closed.load(Ordering::Acquire) && want.load(Ordering::Acquire) && STOPPED_GENS[usize::from(lane)].load(Ordering::Acquire) != generation {
                            crate::android::exo_set_playing_slot(lane, generation, true);
                        }
                        if !closed.load(Ordering::Acquire) {
                            crate::android::exo_set_audible(lane, generation, audible.load(Ordering::Acquire), f32::from_bits(volume.load(Ordering::Relaxed)).clamp(0.0, 1.0));
                        }
                    }
                }
                Err(e) => { matching.store(false, Ordering::Release); *early.lock().unwrap() = Some(crate::tf!("os.exoUnavailable", "error" => e)); }
            }
            if let Some(w) = waker { w(); }
        }).ok();
        me
    }

    /// Chooses the subtitles to begin with, once the tracks are known, as the Windows engine does. ExoPlayer has begun
    /// with some of the language by then, which are mostly the same ones.
    fn begin(&self) {
        let mode = self.begin_with.load(Ordering::Relaxed);
        if mode < 0 { return; }
        let tracks = self.tracks();
        let spoken = self.audio_track();
        if tracks.is_empty() || spoken < 0 && tracks.iter().any(|t| t.kind == 1) { return; }
        self.begin_with.store(-1, Ordering::Relaxed);
        if mode == 0 { return; }
        let to = backend::first_subtitles(&tracks, mode as u8, tracks.iter().any(|t| t.index == spoken && t.english));
        if to != self.subtitle_track() { self.select_subtitle(to); }
    }

    /// The host snapshot for this opener's generation, re-read over JNI at most every 100 ms
    /// (the host itself republishes at 5 Hz; the cache only bounds UI-thread JNI traffic).
    /// A snapshot from another generation reads as the waiting default (see `Snapshot`).
    /// The cache hit applies to waiting snapshots too: while opening, poll runs at 16 ms and
    /// asks many times per tick, and an uncached waiting snapshot re-read over JNI on every
    /// ask (hundreds a second) bought nothing — detecting the host's first live line up to
    /// 100 ms later is invisible under the opening spinner. Shared as an `Arc` so the many
    /// per-poll reads (`time`/`playing`/`ended`/…) clone a refcount, not the snapshot's
    /// three strings.
    fn snap(&self) -> Arc<Snapshot> {
        {
            let (at, s) = &*self.snap_cache.lock().unwrap();
            if at.elapsed() < Duration::from_millis(100) { return s.clone(); }
        }
        let line = crate::android::exo_snapshot_slot(self.slot);
        let s = snapshot_for(self.slot, self.generation, &line);
        {
            let mut came = self.came.lock().unwrap();
            let now = if s.live { s.bytes_loaded } else { -1 };
            if came.0 != now { *came = (now, Instant::now()); }
        }
        if s.live {
            // Checkpoint follows the shown position, except while a seek is in flight: the host
            // still reports the pre-seek position until the seek lands, and overwriting the seek
            // target with it would resurrect the old position — fatally for seek-to-zero, whose
            // pos_ms==0 snapshots never re-overwrite. Resolved on landing or after 3 s.
            let mut accept = true;
            {
                let mut pending = self.pending_seek.lock().unwrap();
                if let Some((target_ms, at)) = *pending {
                    if seek_resolved(target_ms, s.pos_ms, at.elapsed() >= Duration::from_secs(3)) {
                        *pending = None;
                    } else {
                        accept = false;
                    }
                }
            }
            if accept && s.pos_ms > 0 {
                self.checkpoint_bits.store((s.pos_ms as f64 / 1000.0).to_bits(), Ordering::Relaxed);
            }
        }
        let s = Arc::new(s);
        *self.snap_cache.lock().unwrap() = (Instant::now(), s.clone());
        s
    }

    /// The host's track rows, re-read over JNI at most every second (the host republishes on
    /// track changes; pickers appear within a second, poll wakes drive the refresh).
    fn rows(&self) -> Arc<[TrackRow]> {
        {
            let (at, rows) = &*self.tracks_cache.lock().unwrap();
            if at.elapsed() < Duration::from_secs(1) { return rows.clone(); }
        }
        let rows: Arc<[TrackRow]> = Arc::from(parse_tracks(&crate::android::exo_tracks_slot(self.slot)));
        *self.tracks_cache.lock().unwrap() = (Instant::now(), rows.clone());
        rows
    }
}

impl Exo {
    /// No picture yet (or no sound yet, for a file that is only sound).
    fn awaiting_picture(&self) -> bool {
        let s = self.snap();
        if !s.error_text.is_empty() || s.first_frame { return false; }
        // Heard with the app out of sight there is nowhere to draw one, and there won't be until it is back.
        if s.state == 3 && crate::outside::away() { return false; }
        // Audio-only items never render a first frame: READY and playing with audio (and no
        // video track/size) is loaded, or poll would spin to the 20 s open timeout and
        // busy-retry a stream that has been playing all along.
        let rows = self.rows();
        let has_audio = rows.iter().any(|r| r.kind == 1);
        let has_video = rows.iter().any(|r| r.kind == 0);
        !audio_only_loaded(&s, has_audio, has_video)
    }

    /// Where playback will begin, while the display is matched; frames measured meanwhile are played again.
    fn beginning(&self) -> Option<f64> {
        self.matching.load(Ordering::Acquire).then(|| f64::from_bits(self.begin_at.load(Ordering::Relaxed)))
    }
}

impl Drop for Exo {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        // Generation- and slot-fenced in the host: a newer open that already landed wins over this close.
        crate::android::exo_close_slot(self.slot, self.generation);
        self.film.lock().unwrap().0 = None;
        *self.live.lock().unwrap() = None;
        let _ = STOPPED_GENS[usize::from(self.slot)].compare_exchange(self.generation, 0, Ordering::AcqRel, Ordering::Relaxed);
        // Only the slot's latest opener clears its subtitles and, when the last pane goes, every pane's bounds.
        let _ = release_slot(self.slot, self.generation, crate::android::exo_close_all);
        crate::android::drop_films();
    }
}

/// What `match_frame_rate` needs of the item being opened.
struct Matching<'a> {
    slot: u8, generation: i32, url: &'a str, live: bool,
    /// A live stream's own pieces, as they come.
    pieces: Option<std::sync::Weak<crate::live_store::LiveStore>>,
    closed: &'a AtomicBool, want: &'a AtomicBool, volume: &'a AtomicU32, audible: &'a AtomicBool, begin_at: &'a AtomicU64,
}

/// Frame-rate matching on a TV ("Match frame rate"): gives the display a rate that suits the file before any of it is
/// seen, so it never plays and then goes black. The host finds the rate in the file as it loads (ExoHost `LoadRate`),
/// so the display changes while the first seconds are still buffering, and a display that suits already costs nothing.
/// A stream that can't be read that way (HLS) plays unseen and silent for the two seconds measuring its frames takes,
/// then starts again from where it began. Runs on the open thread; the caller starts playback after it.
/// Live TV never does: its rate is read from the first piece as that comes, and without one it starts half a second after
/// its first picture, whatever the display is at.
fn match_frame_rate(m: &Matching) {
    let known = KNOWN_RATES.lock().unwrap().iter().find(|(u, _)| u == m.url).map(|(_, fps)| *fps);
    let mut measuring = false;
    let fps = known.or_else(|| {
        let mut ready = 0;
        loop {
            if m.closed.load(Ordering::Acquire) || !sole_open(m.slot) { return None; }
            if let Some(fps) = m.pieces.as_ref().and_then(|p| p.upgrade()).and_then(|p| p.frame_rate()) { return Some(fps); }
            let line = crate::android::exo_snapshot_slot(m.slot);
            match rate_step(&snapshot_for(m.slot, m.generation, &line), ready, m.live) {
                RateStep::Known(fps) => return Some(fps),
                RateStep::GiveUp => return None,
                RateStep::Loading => ready = 0,
                RateStep::Ready { play } => {
                    ready += 1;
                    if play && !measuring {
                        // Paused by the user, or the app has stopped: nothing to measure, and nothing to hide.
                        if !m.want.load(Ordering::Acquire) || STOPPED_GENS[usize::from(m.slot)].load(Ordering::Acquire) == m.generation { return None; }
                        measuring = true;
                        crate::android::exo_set_volume_slot(m.slot, m.generation, 0.0);
                        crate::android::exo_set_playing_slot(m.slot, m.generation, true);
                    }
                }
            }
            std::thread::sleep(RATE_POLL);
        }
    });
    if let (Some(fps), None) = (fps, known) {
        let mut rates = KNOWN_RATES.lock().unwrap();
        if rates.len() >= 200 { rates.remove(0); }
        rates.push((m.url.to_string(), fps));
    }
    if m.closed.load(Ordering::Acquire) { return; }
    if let Some(fps) = fps {
        let switching = crate::android::match_frame_rate(fps);
        eprintln!("jasktv: exo match_frame_rate fps={fps:.3} remembered={} measured={measuring} switching={switching}", known.is_some());
        // The TV re-syncs its input after the change; anything played before then is lost.
        if switching { std::thread::sleep(Duration::from_millis(1500)); }
    }
    if measuring && !m.closed.load(Ordering::Acquire) {
        if !m.live { crate::android::exo_seek_ms_slot(m.slot, m.generation, (f64::from_bits(m.begin_at.load(Ordering::Relaxed)).max(0.0) * 1000.0) as i64); }
        crate::android::exo_set_audible(m.slot, m.generation, m.audible.load(Ordering::Acquire), f32::from_bits(m.volume.load(Ordering::Relaxed)).clamp(0.0, 1.0));
    }
}

const RATE_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, PartialEq)]
enum RateStep {
    Known(f32),
    /// Still opening or buffering, for as long as that takes.
    Loading,
    /// Buffered enough to play, but no rate yet; `play` once loading has had its chance to give one.
    Ready { play: bool },
    GiveUp,
}

/// Where finding the file's rate has got to, `ready` steps after it was buffered enough to play.
fn rate_step(s: &Snapshot, ready: u32, live: bool) -> RateStep {
    if !s.error_text.is_empty() { return RateStep::GiveUp; }
    // The declared one is this file's own from the moment it is there; the measured one from its first picture.
    let milli = if s.declared_fps_milli > 0 { s.declared_fps_milli } else if s.first_frame { s.fps_milli } else { 0 };
    if milli > 0 { return snap_fps(milli as f64 / 1000.0).map_or(RateStep::GiveUp, RateStep::Known); }
    if s.state == 4 { return RateStep::GiveUp; }
    // Whether it says it is ready or not: what keeps it from playing is for whoever watches it play to find out.
    if live {
        return if s.state != 3 && !s.first_frame { RateStep::Loading } else if ready >= 10 { RateStep::GiveUp } else { RateStep::Ready { play: false } };
    }
    // Held paused, a stream whose Dolby sound goes to the TV as it is may never say that it is ready: a picture and three
    // seconds after it are enough. (Two that waited for each other showed a ring for good.)
    let enough = s.first_frame && s.buf_ms - s.pos_ms >= 3_000;
    if s.state != 3 && !enough { return RateStep::Loading; }
    // Sound alone, or four seconds of playing with nothing to go on: leave the display as it is.
    if (s.video_w == 0 && s.video_codec.is_empty()) || ready >= 90 { return RateStep::GiveUp; }
    RateStep::Ready { play: ready >= 10 }
}

impl Exo {
    /// One sound in Multiview: only the chosen pane asks for audio focus and plays at `volume`; the rest stay
    /// silent at zero. The volume is kept while silent so later changes reach the chosen pane only.
    pub fn set_audible(&self, on: bool, volume: f32) {
        self.audible.store(on, Ordering::Release);
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        if !self.matching.load(Ordering::Acquire) {
            crate::android::exo_set_audible(self.slot, self.generation, on, volume.clamp(0.0, 1.0));
        }
    }
}

impl Backend for Exo {
    fn surface(&self) -> &NativeSurface { &self.surface }

    fn overlay(&self) -> bool { true }

    fn set_memory(&self, memory: (u32, u32)) {
        *self.memory.lock().unwrap() = memory;
        crate::android::exo_set_memory_slot(self.slot, memory);
        let film = self.film.lock().unwrap().0.clone();
        if let Some(film) = film { crate::android::set_film_memory(&film, memory); }
        let live = self.live.lock().unwrap().clone();
        if let Some(store) = live { crate::android::set_live_memory(&store, memory); }
    }

    fn failed(&self) -> Option<String> {
        if let Some(e) = self.early.lock().unwrap().clone() { return Some(e); }
        let s = self.snap();
        if !s.error_text.is_empty() { return Some(s.error_text.clone()); }
        // It goes on being asked for, and nothing says so: that isn't a stream that doesn't answer.
        let refused = self.live.lock().unwrap().as_ref().map(|l| i32::from(l.refused_with())).filter(|code| *code != 0).unwrap_or(s.refused);
        (taken(refused) && self.open_timed_out()).then(|| format!("5XX: {refused}"))
    }

    fn engine_unsupported(&self) -> bool {
        // Media3 PlaybackException codes the host publishes when no HTTP status applies:
        // 2003 invalid-http-content-type, 3001 parsing-container-malformed,
        // 3002 parsing-manifest-malformed, 3003 parsing-container-unsupported,
        // 3004 parsing-manifest-unsupported, 4001 decoder-init-failed,
        // 4002 decoder-query-failed, 4003 decoding-failed,
        // 4004 decoding-format-exceeds-capabilities, 4005 decoding-format-unsupported.
        // HTTP errors keep their status here instead, so busy detection is unaffected.
        // (4001 also covers host-build failure, published with this code by the Kotlin side.)
        matches!(self.snap().error_code, 2003 | 3001 | 3002 | 3003 | 3004 | 4001 | 4002 | 4003 | 4004 | 4005)
    }

    fn loading(&self) -> bool {
        (self.matching.load(Ordering::Acquire) && self.failed().is_none()) || self.awaiting_picture()
    }

    fn black(&self) -> bool { self.snap().black }

    fn held(&self) -> Option<(f64, f64)> {
        let s = self.snap();
        (s.live && s.held_to > s.held_from).then(|| (s.held_from as f64 / 1000.0, s.held_to as f64 / 1000.0))
    }

    fn open_timed_out(&self) -> bool {
        self.awaiting_picture() && too_slow(self.is_live, self.opened_at.elapsed().as_secs_f64(), self.came.lock().unwrap().1.elapsed().as_secs_f64())
    }

    fn stalled(&self) -> bool {
        let s = self.snap();
        let mut since = self.waiting_since.lock().unwrap();
        if s.state != 2 || !s.first_frame || !s.play_when_ready || !s.error_text.is_empty() { *since = None; return false; }
        // A skip within what is in memory passes through here too, too briefly to flash a ring for.
        since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(500)
    }

    fn ended(&self) -> bool { self.snap().state == 4 }

    fn playing(&self) -> bool { self.snap().is_playing }

    fn going(&self) -> bool {
        let s = self.snap();
        // Ready and still not playing though it was asked to: a phone call or the like has the sound for now.
        s.is_playing || (s.error_text.is_empty() && STOPPED_GENS[usize::from(self.slot)].load(Ordering::Acquire) != self.generation
            && if s.state == 2 { s.play_when_ready } else { s.state < 2 && self.want_playing.load(Ordering::Acquire) })
    }

    fn time(&self) -> f64 {
        if let Some(at) = self.beginning() { return at; }
        let s = self.snap();
        // While a skip is on its way it is where the next one counts from: two quick presses go twice as far.
        if let Some((to, _)) = *self.pending_seek.lock().unwrap() { return to as f64 / 1000.0; }
        if s.live { s.pos_ms.max(0) as f64 / 1000.0 } else { self.start }
    }

    fn checkpoint(&self) -> f64 {
        if let Some(at) = self.beginning() { return at; }
        let at = f64::from_bits(self.checkpoint_bits.load(Ordering::Relaxed));
        at.is_finite().then_some(at).unwrap_or(self.start)
    }

    fn duration(&self) -> f64 {
        let s = self.snap();
        if s.live && s.dur_ms > 0 { s.dur_ms as f64 / 1000.0 } else { 0.0 }
    }

    fn speed(&self) -> f64 {
        let s = self.snap();
        let v = s.speed_milli as f64 / 1000.0;
        if v > 0.0 { v } else { 1.0 }
    }

    fn set_playing(&self, play: bool) {
        self.want_playing.store(play, Ordering::Release);
        if play { let _ = STOPPED_GENS[usize::from(self.slot)].compare_exchange(self.generation, 0, Ordering::AcqRel, Ordering::Relaxed); }
        // The host applies this on its main thread and publishes a new snapshot later; update the cache now so
        // the panel and an open room asking at once see the state that was asked for, not the old one.
        {
            let mut cache = self.snap_cache.lock().unwrap();
            // Update even a waiting snapshot so a play or pause asked while it opens reads back at once.
            let mut s = (*cache.1).clone();
            s.is_playing = play;
            s.play_when_ready = play;
            // Playing again after the end: the host's next snapshot will say where it is, not ended.
            if play && s.state == 4 { s.state = 3; }
            cache.1 = Arc::new(s);
            cache.0 = Instant::now();
        }
        // While the display is matched the open thread holds the file, and goes by `want_playing` after.
        if !self.matching.load(Ordering::Acquire) { crate::android::exo_set_playing_slot(self.slot, self.generation, play); }
    }

    fn seek(&self, to: f64) {
        // The checkpoint moves to the target now (like mpv's hold): the shown position is about
        // to follow it, and a stop/error in between must resume at the target, not before it.
        let to = clamp_seek(to);
        self.begin_at.store(to.to_bits(), Ordering::Relaxed);
        self.checkpoint_bits.store(to.to_bits(), Ordering::Relaxed);
        *self.pending_seek.lock().unwrap() = Some(((to * 1000.0) as i64, Instant::now()));
        crate::android::exo_seek_ms_slot(self.slot, self.generation, (to * 1000.0) as i64);
    }

    fn set_speed(&self, speed: f64) {
        if speed > 0.0 { crate::android::exo_set_speed_slot(self.slot, self.generation, speed as f32); }
    }

    fn picture_aspect(&self) -> Option<f32> {
        let s = self.snap();
        (s.live && s.video_w > 0 && s.video_h > 0).then(|| s.video_w as f32 / s.video_h as f32)
    }

    fn set_fill(&self, fill: bool) {
        crate::android::exo_set_fill_slot(self.slot, self.generation, fill);
    }

    fn volume_max(&self) -> f32 { 1.0 }

    fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
        // ExoPlayer's ceiling is 1.0; the 0..2 boost range above it is Windows-FFmpeg-only (see module doc).
        // A silent pane keeps the value for later but must not be heard until it is chosen.
        if self.audible.load(Ordering::Acquire) && !self.matching.load(Ordering::Acquire) {
            crate::android::exo_set_volume_slot(self.slot, self.generation, volume.clamp(0.0, 1.0));
        }
    }

    fn set_audible(&self, on: bool, volume: f32) { Exo::set_audible(self, on, volume); }

    fn tracks(&self) -> Arc<[Track]> {
        self.rows().iter().enumerate().map(|(index, r)| {
            // C.SELECTION_FLAG_FORCED (2) from the host's selectionFlags field.
            let forced = r.flags & 2 != 0;
            let label = if r.kind == 2 { subs::track_name(&r.lang, &r.label, forced) } else { r.label.clone() };
            Track {
                index: index as i32,
                kind: r.kind,
                label,
                // One Media3 can't show is no choice, rather than a choice that shows nothing.
                readable: r.kind != 2 || r.supported,
                picture: r.picture,
                english: subs::language_name(&r.lang) == Some("English"),
                original: false,
                forced,
            }
        }).collect()
    }

    fn audio_track(&self) -> i32 {
        self.rows().iter().position(|r| r.kind == 1 && r.selected).map(|i| i as i32).unwrap_or(-1)
    }

    fn select_audio(&self, index: i32) {
        if index < 0 { return; }
        if let Some(r) = self.rows().get(index as usize).filter(|r| r.kind == 1) {
            crate::android::exo_select_track_slot(self.slot, self.generation, 1, r.group, r.index);
        }
    }

    fn subtitle_track(&self) -> i32 {
        self.rows().iter().position(|r| r.kind == 2 && r.selected).map(|i| i as i32).unwrap_or(-1)
    }

    fn select_subtitle(&self, index: i32) {
        self.begin_with.store(-1, Ordering::Relaxed);
        if index < 0 {
            crate::android::exo_select_track_slot(self.slot, self.generation, 2, -1, -1);
            return;
        }
        if let Some(r) = self.rows().get(index as usize).filter(|r| r.kind == 2) {
            crate::android::exo_select_track_slot(self.slot, self.generation, 2, r.group, r.index);
        }
    }

    fn subtitles(&self, _at: f64) -> Subtitles {
        let track = self.subtitle_track();
        if track < 0 { return Default::default(); }
        let language = self.rows().get(track as usize).map(|r| r.lang.clone()).unwrap_or_default();
        let subs = lock_subs();
        let Some(up) = subs.get(usize::from(self.slot)) else { return Default::default(); };
        if up.generation != self.generation { return Default::default(); }
        Subtitles { language, script: up.script.clone(), cues: up.cues.clone(), picture: None }
    }

    fn set_subtitles(&self, how: How) {
        // The host takes nothing for a stream it hasn't got yet.
        if !self.snap().live { return; }
        self.begin();
        let mut told = self.how.lock().unwrap();
        if *told == Some(how) { return; }
        crate::android::exo_set_subtitles_slot(self.slot, self.generation, how);
        *told = Some(how);
    }

    fn badge(&self) -> Option<String> {
        let s = self.snap();
        if !s.live || s.video_h <= 0 { return None; }
        // Same classification as mpv's badge (mpv.rs), including portrait: a tall frame
        // (1080x1920) reads 4K by height, a wide one by width.
        let res = if s.video_w >= 3200 || s.video_h >= 1800 {
            "4K"
        } else if s.video_h >= 1000 {
            "FHD"
        } else if s.video_h >= 700 {
            "HD"
        } else {
            "SD"
        };
        let suffix = match s.hdr { 1 => " HDR", 2 => " HLG", _ => "" };
        Some(format!("{res}{suffix}"))
    }

    fn reading(&self) -> Option<Reading> {
        let s = self.snap();
        if !s.live { return None; }
        let (film, place) = { let f = self.film.lock().unwrap(); (f.0.as_ref().map(|f| f.stats()), f.1) };
        Some(Reading {
            network_bytes: film.map(|f| f.network as i64),
            ahead: film.map_or(0.0, |f| f.ahead),
            place,
            bytes: s.bytes_loaded,
            read_to: s.buf_ms.max(0) as f64 / 1000.0,
            // Declared rate first (stable; what Stream info shows via facts' fps argument):
            // the bitrate sampler reads bytes/read_to only, so this cannot skew it.
            fps: reading_fps(s.declared_fps_milli, s.fps_milli),
            shown: s.rendered.max(0) as u64,
            dropped: s.dropped.max(0) as u64,
            ram_bytes: (s.ram_limit > 0).then_some(s.ram + film.map_or(0, |f| f.held as i64)),
            ram_limit: film.map_or(s.ram_limit, |f| (f.limit + f.limit.min(backend::QUEUES)) as i64),
            ..Default::default()
        })
    }

    fn facts(&self, fps: f64) -> Vec<(&'static str, String)> {
        let s = self.snap();
        if !s.live { return vec![]; }
        let mut out = vec![(crate::t!("Resolution"), format!("{}×{}{}", s.video_w, s.video_h,
            if fps > 0.0 { format!(" · {} fps", (fps * 1000.0).round() / 1000.0) } else { String::new() }))];
        if !s.video_codec.is_empty() { out.push((crate::t!("Video"), pretty_codec(&s.video_codec))); }
        out.push((crate::t!("Dynamic range"), match s.hdr {
            1 => "HDR10 (PQ)".to_string(),
            2 => "HLG".to_string(),
            _ => "SDR".to_string(),
        }));
        if !s.audio_codec.is_empty() { out.push((crate::t!("Audio"), pretty_codec(&s.audio_codec))); }
        let bitrate = s.video_bitrate + s.audio_bitrate;
        if bitrate > 0 { out.push((crate::t!("Bitrate"), format!("{:.1} Mb/s", bitrate as f64 / 1e6))); }
        // Short enough for the phone stats grid's two-line row; no "Drawn at" row (the exo
        // picture is not drawn into Rune at a UI size, unlike mpv's capped AHB buffers).
        out.push((crate::t!("Decoder"), "ExoPlayer · MediaCodec (zero copy)".to_string()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{RateStep, Snapshot, rate_step, taken, too_slow, audio_only_loaded, clamp_seek, parse_tracks, pretty_codec, reading_fps, seek_resolved, url_is_live};
    use super::{NEXT_GEN, lock_subs, open_slot, release_slot, snapshot_for, subtitles_shown};

    /// Serialises tests that use the process-wide open-slot and subtitle state.
    static SLOT_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_rate_is_found_before_anything_shows() {
        let shot = |state, first_frame, fps_milli, declared_fps_milli| Snapshot { live: true, state, first_frame, fps_milli, declared_fps_milli, video_w: 3840, ..Snapshot::default() };
        // Still buffering, however long that takes, is not a reason to stop.
        assert_eq!(rate_step(&shot(2, false, 0, 0), 0, false), RateStep::Loading);
        // Read from the file as it loads: known before it is ready to play.
        assert_eq!(rate_step(&shot(2, false, 0, 23_976), 0, false), RateStep::Known(23.976));
        // Ready without one: a moment more for loading, then play unseen to measure it, and in the end give up.
        assert_eq!(rate_step(&shot(3, true, 0, 0), 0, false), RateStep::Ready { play: false });
        assert_eq!(rate_step(&shot(3, true, 0, 0), 10, false), RateStep::Ready { play: true });
        assert_eq!(rate_step(&shot(3, true, 25_010, 0), 40, false), RateStep::Known(25.0));
        assert_eq!(rate_step(&shot(3, true, 0, 0), 90, false), RateStep::GiveUp);
        // Never ready, though there is a picture and enough after it: as if it were.
        let held = |ahead: i64| Snapshot { pos_ms: 40_320, buf_ms: 40_320 + ahead, ..shot(2, true, 0, 0) };
        assert_eq!(rate_step(&held(1_000), 0, false), RateStep::Loading);
        assert_eq!(rate_step(&held(19_200), 0, false), RateStep::Ready { play: false });
        assert_eq!(rate_step(&held(19_200), 10, false), RateStep::Ready { play: true });
        assert_eq!(rate_step(&held(19_200), 90, false), RateStep::GiveUp);
        // Another file's measured rate, before this one's first picture.
        assert_eq!(rate_step(&shot(2, false, 25_000, 0), 0, false), RateStep::Loading);
        // Sound alone, and a file that failed.
        assert_eq!(rate_step(&Snapshot { live: true, state: 3, ..Snapshot::default() }, 0, false), RateStep::GiveUp);
        assert_eq!(rate_step(&Snapshot { error_text: "no".into(), ..shot(2, false, 0, 0) }, 0, false), RateStep::GiveUp);
    }

    /// Matching the display must not hold live TV up: never played unseen, and let go half a second after its first picture.
    #[test]
    fn a_live_stream_isnt_held_for_its_rate() {
        let shot = |state, first_frame, fps_milli| Snapshot { live: true, state, first_frame, fps_milli, video_w: 1920, ..Snapshot::default() };
        assert_eq!(rate_step(&shot(2, false, 0), 0, true), RateStep::Loading);
        // Little after the picture, and never ready (2026-12-29): this one was held for good.
        assert_eq!(rate_step(&shot(2, true, 0), 0, true), RateStep::Ready { play: false });
        for state in [2, 3] { assert_eq!(rate_step(&shot(state, true, 0), 10, true), RateStep::GiveUp); }
        assert_eq!(rate_step(&shot(3, true, 50_000), 0, true), RateStep::Known(50.0));
    }

    #[test]
    fn a_live_stream_is_given_up_in_seconds() {
        assert!(!too_slow(true, 7.0, 7.0) && too_slow(true, 8.5, 5.0), "nothing comes");
        assert!(!too_slow(true, 14.0, 0.5) && too_slow(true, 15.5, 0.5), "much comes, and no picture of it");
        assert!(!too_slow(false, 19.0, 19.0) && too_slow(false, 21.0, 0.0), "a film has the time it had");
        assert!(taken(509) && taken(429) && taken(460) && !taken(403) && !taken(404) && !taken(0));
    }

    #[test]
    fn snapshot_parses_host_line_and_fences_generation() {
        let line = "7|61000|5400000|65000|3|1|1|1|3840|2160|1|1200|3|23976|23976|1000|987654321|45000000|192000|0||av01|ac-3";
        let s = Snapshot::parse(line, 7);
        assert!(s.live);
        assert_eq!(s.pos_ms, 61_000);
        assert_eq!(s.dur_ms, 5_400_000);
        assert_eq!(s.state, 3);
        assert!(s.is_playing && s.first_frame);
        assert_eq!(s.video_w, 3840);
        assert_eq!(s.hdr, 1);
        assert_eq!(s.bytes_loaded, 987_654_321);
        assert_eq!(s.video_codec, "av01");
        // Another generation's line must not leak numbers into this opener.
        let stale = Snapshot::parse(line, 8);
        assert!(!stale.live);
        assert_eq!(stale.pos_ms, 0);
        assert_eq!(stale.state, 1);
        assert_eq!(stale.speed_milli, 1000);
        // Empty/garbled reads as waiting, never as a live zero position.
        let none = Snapshot::parse("", 7);
        assert!(!none.live);
        assert_eq!(none.error_text, "");
    }

    #[test]
    fn tracks_parse_skips_garbled_lines() {
        // Field 4 is supported, field 8 selectionFlags (2 = forced here); a line
        // without field 8 (older host) parses flags as 0.
        let text = "1|0|0|1|1|en|English\n2|0|1|0|0|en|English (SDH)|2\ngarbage\n9|0|0|0|1||x";
        let rows = parse_tracks(text);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, 1);
        assert!(rows[0].selected);
        assert!(rows[0].supported);
        assert_eq!(rows[0].flags, 0);
        assert_eq!(rows[1].kind, 2);
        assert_eq!(rows[1].label, "English (SDH)");
        assert!(!rows[1].supported);
        assert_eq!(rows[1].flags & 2, 2);
    }

    #[test]
    fn live_detected_from_media_key_in_url() {
        assert!(url_is_live("http://127.0.0.1:9/api/direct?k=live%7C123"));
        assert!(url_is_live("http://x/api/direct?k=live|123"));
        assert!(!url_is_live("http://x/api/direct?k=movie%7C123"));
        assert!(!url_is_live("http://x/api/direct"));
    }

    #[test]
    fn seek_target_clamps_but_keeps_zero() {
        // Seek-to-zero (restart) is a real target: it must stay 0, not read as "no seek".
        assert_eq!(clamp_seek(0.0), 0.0);
        assert_eq!(clamp_seek(12.5), 12.5);
        assert_eq!(clamp_seek(-3.0), 0.0);
        assert_eq!(clamp_seek(f64::NAN), 0.0);
        assert_eq!(clamp_seek(f64::INFINITY), 0.0);
    }

    #[test]
    fn pending_seek_resolves_on_landing_or_expiry() {
        // Lands when the host position reaches the target (within jitter), incl. zero.
        assert!(seek_resolved(0, 0, false));
        assert!(seek_resolved(0, 500, false));
        assert!(seek_resolved(60_000, 59_500, false));
        // Pre-seek positions (the host reporting where playback was) do not resolve it.
        assert!(!seek_resolved(0, 45_000, false));
        assert!(!seek_resolved(60_000, 12_000, false));
        // Expiry resolves regardless: a refused seek must not freeze the checkpoint forever.
        assert!(seek_resolved(60_000, 12_000, true));
    }

    #[test]
    fn audio_only_ready_counts_as_loaded() {
        let mut s = Snapshot { state: 3, is_playing: true, play_when_ready: true, audio_codec: "mp4a.40.2".into(), ..Default::default() };
        // Rows say audio-only: loaded even though no frame ever renders.
        assert!(audio_only_loaded(&s, true, false));
        // Rows not published yet: READY + playing + no video size + audio codec suffices.
        assert!(audio_only_loaded(&s, false, false));
        // A video track exists: still waiting for its first frame.
        assert!(!audio_only_loaded(&s, true, true));
        // Buffering is not loaded, and neither is paused-at-open audio (mpv spins there too).
        s.state = 2;
        assert!(!audio_only_loaded(&s, true, false));
        s.state = 3;
        s.is_playing = false;
        s.play_when_ready = false;
        assert!(!audio_only_loaded(&s, true, false));
        // No audio codec known yet and no rows: cannot tell, keep loading.
        s.is_playing = true;
        s.audio_codec.clear();
        assert!(!audio_only_loaded(&s, false, false));
    }

    #[test]
    fn reading_fps_prefers_declared() {
        assert_eq!(reading_fps(23_976, 24_000), 23.976);
        assert_eq!(reading_fps(0, 59_940), 59.94);
        assert_eq!(reading_fps(-1, 25_000), 25.0);
    }

    #[test]
    fn codec_names_read_pretty() {
        assert_eq!(pretty_codec("hvc1.1.6.L93.B0"), "HEVC");
        assert_eq!(pretty_codec("video/hevc"), "HEVC");
        assert_eq!(pretty_codec("avc1.640028"), "H.264");
        assert_eq!(pretty_codec("av01.0.05M.08"), "AV1");
        assert_eq!(pretty_codec("mp4a.40.2"), "AAC");
        assert_eq!(pretty_codec("audio/mp4a-latm"), "AAC");
        assert_eq!(pretty_codec("ec-3"), "E-AC-3");
        assert_eq!(pretty_codec("ac-3"), "AC-3");
        assert_eq!(pretty_codec("opus"), "Opus");
        assert_eq!(pretty_codec("vp09.00.10.08"), "VP09.00.10.08");
    }

    #[test]
    fn a_second_slot_is_fresh_but_never_sole_and_an_unknown_slot_changes_nothing() {
        let _serial = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let a = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let b = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let c = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let d = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        assert_eq!(open_slot(0, a, None), (true, true));
        // An out-of-range slot opens nothing and leaves the open pane in place.
        assert_eq!(open_slot(super::SLOTS as u8, b, None), (false, false));
        // Replacing the only open pane's generation is not fresh and stays sole.
        assert_eq!(open_slot(0, c, None), (false, true));
        // A second slot is fresh but never sole, so frame-rate matching stays off.
        assert_eq!(open_slot(1, d, None), (true, false));
        assert_eq!(open_slot(1, b, None), (false, false));
        let _ = release_slot(1, b, || {});
        let _ = release_slot(0, c, || {});
    }

    #[test]
    fn a_snapshot_from_another_slot_or_older_opener_is_never_live() {
        let _serial = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let a = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let b = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        assert_eq!(open_slot(0, a, None), (true, true));
        assert_eq!(open_slot(1, b, None), (true, false));
        let line = |g: i32, pos: i64| format!("{g}|{pos}|0|0|3|1|1|1|1920|1080|0|10|0|25000|25000|1000|0|0|0|0||h264|aac");
        let (la, lb) = (line(a, 1000), line(b, 2000));
        assert!(snapshot_for(0, a, &la).live && snapshot_for(0, a, &la).pos_ms == 1000);
        assert!(snapshot_for(1, b, &lb).live && snapshot_for(1, b, &lb).pos_ms == 2000);
        // Another slot's line, or its generation on this slot, reads as the waiting default.
        assert!(!snapshot_for(0, a, &lb).live);
        assert_eq!(snapshot_for(0, a, &lb).pos_ms, 0);
        assert!(!snapshot_for(1, b, &la).live);
        assert!(!snapshot_for(0, b, &lb).live);
        assert!(!snapshot_for(1, a, &la).live);
        // A decoder failure (4001) published for one slot's pane never reaches another pane's reading.
        let bad_b = format!("{b}|0|-1|0|1|0|0|0|0|0|0|0|0|0|0|1000|0|0|0|4001|no decoder||");
        assert_eq!(snapshot_for(1, b, &bad_b).error_code, 4001);
        assert!(!snapshot_for(0, a, &bad_b).live);
        assert_eq!(snapshot_for(0, a, &bad_b).error_code, 0);
        // A newer opener on one slot fences only that slot's older opener; the slot still open is not fresh.
        let c = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        assert_eq!(open_slot(1, c, None), (false, false));
        assert!(!snapshot_for(1, b, &lb).live);
        assert!(snapshot_for(0, a, &la).live);
        // The last pane to close is the one that tells the host to forget the panes; a stale close does nothing.
        let mut forgotten = false;
        assert_eq!(release_slot(1, c, || panic!("not the last pane")), Some(false));
        assert_eq!(release_slot(1, b, || panic!("stale generation")), None);
        assert_eq!(release_slot(0, a, || forgotten = true), Some(true));
        assert!(forgotten);
        assert_eq!(release_slot(0, a, || panic!("already closed")), None);
        assert!(!snapshot_for(0, a, &la).live);
        // After a close the slot is fresh again, so the next single open there may fill the frame anew.
        let d = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        assert_eq!(open_slot(0, d, None), (true, true));
        let _ = release_slot(0, d, || {});
    }

    #[test]
    fn subtitles_belong_to_one_slot_and_clearing_keeps_its_open_generation() {
        let _serial = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let a = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let b = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        open_slot(0, a, None);
        open_slot(1, b, None);
        let line = |g: i32| format!("{g}|0|0|0|3|1|1|1|1920|1080|0|1|0|25000|25000|1000|0|0|0|0||h264|aac");
        let events = |slot: usize| -> Vec<String> { lock_subs()[slot].cues.iter().map(|c| c.event.clone()).collect() };
        subtitles_shown(a, 1.0, "0\tfirst");
        subtitles_shown(b, 2.0, "0\tsecond");
        assert_eq!(events(0), vec!["first".to_string()]);
        assert_eq!(events(1), vec!["second".to_string()]);
        // A line from a closed or superseded generation changes neither slot.
        let stale = NEXT_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        subtitles_shown(stale, 3.0, "0\tstale");
        assert_eq!(events(0), vec!["first".to_string()]);
        assert_eq!(events(1), vec!["second".to_string()]);
        // Muting clears the text but keeps each slot's open generation, so snapshots still read as live.
        subtitles_shown(0, 0.0, "");
        assert!(events(0).is_empty() && events(1).is_empty());
        assert!(snapshot_for(0, a, &line(a)).live && snapshot_for(1, b, &line(b)).live);
        let _ = release_slot(1, b, || {});
        let _ = release_slot(0, a, || {});
    }

    #[test]
    fn set_memory_gives_the_exo_host_its_share_counted_inside_the_pane() {
        use super::{Exo, TrackRow};
        use std::sync::{Arc, Mutex};
        use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64};
        use std::time::Instant;
        use rune::NativeSurface;
        let _serial = SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let exo = Exo {
            surface: NativeSurface::new(), slot: 2, generation: 1, start: 0.0, opened_at: Instant::now(), is_live: false,
            came: Mutex::new((-1, Instant::now())), closed: Arc::default(), want_playing: Arc::default(),
            volume: Arc::new(AtomicU32::new(0)), audible: Arc::default(), matching: Arc::default(),
            begin_at: Arc::new(AtomicU64::new(0)), early: Arc::default(),
            snap_cache: Mutex::new((Instant::now(), Arc::new(Snapshot::default()))),
            tracks_cache: Mutex::new((Instant::now(), Arc::from(Vec::<TrackRow>::new()))),
            checkpoint_bits: AtomicU64::new(0), pending_seek: Mutex::new(None), waiting_since: Mutex::new(None),
            film: Arc::default(), memory: Arc::new(Mutex::new((128, 96))), live: Arc::default(),
            how: Mutex::new(None), begin_with: AtomicI32::new(0),
        };
        let before = crate::android::test_exo_memory_calls().len();
        <Exo as crate::backend::Backend>::set_memory(&exo, (32, 24));
        let calls = crate::android::test_exo_memory_calls();
        assert_eq!(calls.len(), before + 1);
        assert_eq!(calls.last(), Some(&(2, 32 << 20, 16 << 20, 32 << 20, 24 << 20, 12 << 20, 24 << 20)),
            "the host gets the pane's share: 32/16 MB on Wi-Fi and 24/12 MB on mobile");
        std::mem::forget(exo);
    }
}
